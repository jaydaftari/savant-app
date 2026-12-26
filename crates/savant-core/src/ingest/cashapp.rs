//! Cash App, from the activity export (`cash_app_report_<id>.csv`):
//!
//! ```text
//! /personal/cash-app/me/transactions/2026-05.md
//! ```
//!
//! Payments to and from people, deposits, cash-outs, card purchases, stock and bitcoin trades. Rows
//! that moved no money (sign-in notices), failed ones, and pending ones are left out: a pending
//! order comes back in a later export, done, with another time and note, and would be filed twice.
//! The export rarely has an id, so a transaction is known by its time, amount, kind and note.

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::money::{self, Txn, field, never_happened, parse_amount, table, time_with_zone};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "cash-app",
    name: "Cash App",
    category: Category::Money,
    service: "cash-app",
    brings: "Every payment, deposit, cash-out, card purchase and trade in your activity.",
    steps: &[
        "On cash.app, sign in and open Activity (or Statements), then choose Export CSV.",
        "Import the cash_app_report_….csv it downloads.",
    ],
    url: Some("https://cash.app/account/activity"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("transaction", "transactions"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut txns = Vec::new();
    let mut recognised = false;
    let mut skipped = 0;
    for name in export.matching(|n| n.ends_with(".csv")) {
        let rows = table(&export.read_text(name)?, &["transaction type", "net amount", "name of sender/receiver"]);
        if rows.is_empty() {
            continue;
        }
        recognised = true;
        for row in rows {
            let kind = field(&row, &["transaction type"]).unwrap_or_default();
            let status = field(&row, &["status"]).unwrap_or_default();
            let pending = matches!(status.to_uppercase().as_str(), "WAITING_ON_EXTERNAL" | "PENDING");
            if never_happened(status) || pending || kind.eq_ignore_ascii_case("account notifications") {
                continue;
            }
            let (Some(at), Some((amount, currency))) =
                (field(&row, &["date"]).and_then(time_with_zone), field(&row, &["amount"]).and_then(parse_amount))
            else {
                skipped += 1;
                continue;
            };
            let asset = field(&row, &["asset type"]);
            if amount == 0.0 && asset.is_none() {
                continue;
            }
            // Stock sales come without a kind.
            let kind = match (kind.is_empty(), asset) {
                (true, Some(asset)) if amount > 0.0 => format!("{asset} sale"),
                _ => kind.to_owned(),
            };
            let note = field(&row, &["notes"]).map(str::to_owned);
            txns.push(Txn {
                at: Some(at),
                amount,
                currency: field(&row, &["currency"]).map(str::to_owned).or(currency).unwrap_or_else(|| "USD".into()),
                counterparty: field(&row, &["name of sender/receiver"]).map(str::to_owned),
                note,
                kind: (!kind.is_empty()).then_some(kind),
                status: (!status.is_empty()).then(|| status.to_owned()),
                fee: field(&row, &["fee"]).and_then(parse_amount).map(|(fee, _)| fee.abs()),
                id: field(&row, &["transaction id"]).map(|id| id.trim_start_matches('#').to_owned()),
                ..Txn::default()
            });
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a Cash App export: pick the cash_app_report_….csv from Activity → Export CSV"
                .into(),
        ));
    }
    let key = format!("cash-app {} {account}", target.vault);
    money::write(drive, &base.join("transactions")?, &key, "Cash App transactions", INFO.name, &txns, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} rows without a readable date or amount were skipped"));
    }
    Ok(report)
}
