//! Venmo, from its monthly statements (`VenmoStatement_May_2026.csv`, one per month you download):
//!
//! ```text
//! /personal/venmo/@alex/transactions/2026-05.md
//! ```
//!
//! A statement opens with the account (`Account Statement - (@alex)`), then the table, the
//! balances and a disclaimer; only rows with Venmo's numeric id are transactions. Amounts are from
//! your side (`+ $25.00` came to you). Times are UTC (a statement runs from the first to the last
//! of the month in UTC). Older statements (no title lines, a "Username" column) and business
//! profiles' (`Transaction ID`, `Date` and `Time (UTC)`) are read too: columns are found by name.

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::doc::csv_rows;
use crate::ingest::money::{self, Row, Txn, field, never_happened, parse_amount, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "venmo",
    name: "Venmo",
    category: Category::Money,
    service: "venmo",
    brings: "Every payment, charge and transfer, with who it was with and the note.",
    steps: &[
        "On venmo.com, sign in and open Statements.",
        "Choose a month and Download CSV; repeat for each month you want (put them in one folder).",
        "Import the VenmoStatement_….csv files, or the folder they're in.",
    ],
    url: Some("https://account.venmo.com/statement"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("transaction", "transactions"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut statements = Vec::new();
    let mut handle = None;
    for name in export.matching(|n| n.ends_with(".csv")) {
        let text = export.read_text(name)?;
        let mut rows = table(&text, &["id", "datetime", "amount (total)"]);
        if rows.is_empty() {
            rows = table(&text, &["transaction id", "time (utc)", "amount (total)"]);
        }
        if rows.is_empty() {
            continue;
        }
        handle = handle.or_else(|| handle_in(&text));
        statements.push(rows);
    }
    if statements.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Venmo statement: pick the VenmoStatement_….csv files from Statements → Download CSV"
                .into(),
        ));
    }
    let account = target.account(handle);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut txns = Vec::new();
    let mut skipped = 0;
    for row in statements.into_iter().flatten() {
        // Balance rows, the disclaimer and the crypto summary have no id. Business statements
        // quote theirs ("""4227540155463193069""").
        let Some(id) = field(&row, &["id", "transaction id"])
            .map(|id| id.trim_matches('"'))
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let status = field(&row, &["status"]).unwrap_or_default();
        if never_happened(status) {
            continue;
        }
        let at = utc_time(&row);
        let (Some(at), Some((amount, currency))) = (at, field(&row, &["amount (total)"]).and_then(parse_amount)) else {
            skipped += 1;
            continue;
        };
        let (from, to) = (field(&row, &["from"]), field(&row, &["to"]));
        // The other side: who paid you, or who you paid; a transfer to your bank goes to the bank.
        let counterparty = if amount < 0.0 { to.or_else(|| field(&row, &["destination"])) } else { from };
        txns.push(Txn {
            at: Some(at),
            amount,
            currency: currency.unwrap_or_else(|| "USD".into()),
            counterparty: counterparty.map(str::to_owned),
            note: field(&row, &["note"]).map(str::to_owned),
            kind: field(&row, &["type"]).map(str::to_owned),
            status: (!status.is_empty()).then(|| status.to_owned()),
            fee: field(&row, &["amount (fee)"]).and_then(parse_amount).map(|(fee, _)| fee.abs()),
            id: Some(id.to_owned()),
            ..Txn::default()
        });
    }
    let key = format!("venmo {} {account}", target.vault);
    money::write(drive, &base.join("transactions")?, &key, "Venmo transactions", INFO.name, &txns, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} transactions without a readable date or amount were skipped"));
    }
    Ok(report)
}

/// When it happened: "2026-05-10T12:14:13" (UTC), or a business statement's "05/10/2026" and
/// "12:14:13" (UTC).
fn utc_time(row: &Row) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Some(t) = field(row, &["datetime"]) {
        return NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok().map(|t| t.and_utc());
    }
    let day = NaiveDate::parse_from_str(field(row, &["date"])?, "%m/%d/%Y").ok()?;
    let time = NaiveTime::parse_from_str(field(row, &["time (utc)"])?, "%H:%M:%S").ok()?;
    Some(day.and_time(time).and_utc())
}

/// "@alex" from the statement's first line, "Account Statement - (@alex) " (older ones add the
/// dates: "- April 30th to June 1st 2024").
fn handle_in(text: &str) -> Option<String> {
    let first = csv_rows(text).into_iter().next()?.into_iter().next()?;
    let inside = first.split_once('(')?.1.split_once(')')?.0.trim().to_owned();
    (inside.len() > 1 && !inside.contains(' ')).then_some(inside)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_handle_comes_from_the_first_line() {
        assert_eq!(handle_in("Account Statement - (@alex-m) ,,,\nAccount Activity,,\n").as_deref(), Some("@alex-m"));
        assert_eq!(
            handle_in("Account Statement - (@alex-m) - April 30th to June 1st 2024 ,,\n").as_deref(),
            Some("@alex-m")
        );
        assert_eq!(handle_in("ID,Datetime\n"), None);
    }
}
