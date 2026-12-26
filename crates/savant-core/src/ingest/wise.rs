//! Wise, from its balance statements (`statement_<id>_<CURRENCY>_<from>_<to>.csv`, one per
//! currency) or the transfer history export:
//!
//! ```text
//! /personal/wise/me/transactions/2026-05.md
//! ```
//!
//! Statements give each movement in the balance's currency, signed, with the merchant or the other
//! person, at your local time; the transfer history gives each transfer with its direction, in
//! UTC. Moving money between your own balances (conversions, jars), cancelled transfers and released
//! card holds are left out. Wise reuses an id for a refund and its purchase, so a line is known by
//! its id, currency, amount and day; a transfer by its id alone, so the same transfer from both
//! exports is filed once.

use chrono::{NaiveDate, NaiveDateTime};

/// Statement kinds that only move money between your own balances.
const OWN_BALANCES: &[&str] = &["CONVERSION", "INCOMING_CROSS_BALANCE", "OUTGOING_CROSS_BALANCE"];

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::money::{self, Row, Txn, field, local, never_happened, parse_amount, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "wise",
    name: "Wise",
    category: Category::Money,
    service: "wise",
    brings: "Card spending, transfers and money received, in every currency you hold.",
    steps: &[
        "In Wise open a balance → Statements (or Account → Statements and reports), pick the dates and CSV, and download.",
        "Download one statement per currency into a folder, or export your transfer history.",
        "Import the .csv files, or the folder they're in.",
    ],
    url: Some("https://wise.com/balances/statements"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("transaction", "transactions"),
};

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut statements: Vec<Vec<Row>> = Vec::new();
    let mut histories: Vec<Vec<Row>> = Vec::new();
    let mut translated = false;
    for name in export.matching(|n| n.ends_with(".csv")) {
        let text = export.read_text(name)?;
        let statement = table(&text, &["transferwise id", "amount", "currency"]);
        if !statement.is_empty() {
            statements.push(statement);
            continue;
        }
        let history = table(&text, &["id", "direction", "source amount (after fees)"]);
        if !history.is_empty() {
            histories.push(history);
        } else if !table(&text, &["id", "status", "richtung"]).is_empty() {
            translated = true;
        }
    }
    if statements.is_empty() && histories.is_empty() && translated {
        return Err(Error::Import(
            "this transfer history has its column names in another language: set Wise's language to English, export again, and import that".into(),
        ));
    }
    if statements.is_empty() && histories.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Wise export: pick a balance statement (statement_….csv) or your transfer history .csv"
                .into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut txns = Vec::new();
    let mut skipped = 0;

    // The history first: where both exports have a transfer, the statement's fuller line is kept.
    for row in histories.into_iter().flatten() {
        let status = field(&row, &["status"]).unwrap_or_default();
        let direction = field(&row, &["direction"]).unwrap_or_default().to_uppercase();
        if never_happened(status) || direction == "NEUTRAL" {
            continue;
        }
        let out = direction == "OUT";
        let (amount_col, currency_col, other, fee_col) = if out {
            ("source amount (after fees)", "source currency", "target name", "source fee amount")
        } else {
            ("target amount (after fees)", "target currency", "source name", "target fee amount")
        };
        let at = field(&row, &["finished on", "created on"])
            .and_then(|t| NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S").ok())
            .map(|t| t.and_utc());
        let (Some(at), Some((amount, _))) = (at, field(&row, &[amount_col]).and_then(parse_amount)) else {
            skipped += 1;
            continue;
        };
        // A released card hold: a "refund" of nothing.
        if amount == 0.0 {
            continue;
        }
        txns.push(Txn {
            at: Some(at),
            amount: if out { -amount.abs() } else { amount.abs() },
            currency: field(&row, &[currency_col]).unwrap_or_default().to_owned(),
            counterparty: field(&row, &[other]).map(str::to_owned),
            note: field(&row, &["reference", "note"]).map(str::to_owned),
            kind: Some(if status.eq_ignore_ascii_case("refunded") { "refund".into() } else { "transfer".into() }),
            status: (!status.is_empty() && !status.eq_ignore_ascii_case("refunded")).then(|| status.to_owned()),
            fee: field(&row, &[fee_col]).and_then(parse_amount).map(|(fee, _)| fee.abs()),
            id: field(&row, &["id"]).map(|id| match id.starts_with("TRANSFER-") {
                true => id.to_owned(),
                false => format!("{id} {} {amount}", if out { "out" } else { "in" }),
            }),
            ..Txn::default()
        });
    }

    for row in statements.into_iter().flatten() {
        let Some((amount, _)) = field(&row, &["amount"]).and_then(parse_amount) else {
            skipped += 1;
            continue;
        };
        let at = field(&row, &["date time"]).and_then(|t| {
            let t = t.split('.').next().unwrap_or(t);
            NaiveDateTime::parse_from_str(t, "%d-%m-%Y %H:%M:%S").ok().and_then(local)
        });
        let day = field(&row, &["date"]).and_then(|d| NaiveDate::parse_from_str(d, "%d-%m-%Y").ok());
        if at.is_none() && day.is_none() {
            skipped += 1;
            continue;
        }
        let id = field(&row, &["transferwise id"]);
        let details = field(&row, &["transaction details type"]).unwrap_or_default().to_uppercase();
        // Conversions and jar moves: `BALANCE-…` (cashback is `BALANCE_CASHBACK-…`).
        if OWN_BALANCES.contains(&details.as_str()) || id.is_some_and(|id| id.starts_with("BALANCE-")) {
            continue;
        }
        let counterparty =
            if amount < 0.0 { field(&row, &["merchant", "payee name"]) } else { field(&row, &["payer name"]) };
        let note = field(&row, &["payment reference", "note"])
            .or_else(|| if counterparty.is_none() { field(&row, &["description"]) } else { None });
        let kind = field(&row, &["transaction details type"])
            .map(str::to_owned)
            .or_else(|| id.and_then(|id| id.split_once('-')).map(|(prefix, _)| prefix.to_owned()));
        let currency = field(&row, &["currency"]).unwrap_or_default().to_owned();
        let id = id.map(|id| match id.starts_with("TRANSFER-") {
            true => id.to_owned(),
            false => format!("{id} {currency} {amount} {}", day.map(|d| d.to_string()).unwrap_or_default()),
        });
        txns.push(Txn {
            at,
            day,
            amount,
            currency,
            counterparty: counterparty.map(str::to_owned),
            note: note.map(str::to_owned),
            kind,
            fee: field(&row, &["total fees"]).and_then(parse_amount).map(|(fee, _)| fee.abs()),
            id,
            ..Txn::default()
        });
    }

    let key = format!("wise {} {account}", target.vault);
    money::write(drive, &base.join("transactions")?, &key, "Wise transactions", INFO.name, &txns, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} rows without a readable date or amount were skipped"));
    }
    Ok(report)
}
