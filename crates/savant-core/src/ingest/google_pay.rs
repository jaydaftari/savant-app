//! Google Pay and Google Wallet, from Google Takeout (on its own, or as part of a full Takeout):
//!
//! ```text
//! /personal/google-pay/alex@gmail.com/transactions/2026-05.md
//! ```
//!
//! Read from `Google transactions/transactions_*.csv` (purchases from Google: Play, YouTube,
//! Google One…), `Money sends and requests.csv` ("Money remittances and requests" outside the US:
//! money to and from people) and Google Pay's activity as JSON (from My Activity: "Paid ₹250.00 to
//! Swiggy", "Used Google Pay in DoorDash" with an estimated amount). The two CSVs are told apart by
//! their columns (purchases have a Product, money to people a Memo), since folder names are
//! translated. Amounts are never signed ("USD 9.99"): which way the money went comes from the
//! description and status. Requests that weren't paid, cancelled and refunded purchases, taps
//! without an amount, and Wallet's passes aren't money moving and are left out.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::dates::activity_time;
use crate::ingest::money::{self, Row, Txn, never_happened, parse_amount, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "google-pay",
    name: "Google Pay & Wallet",
    category: Category::Money,
    service: "google-pay",
    brings: "Purchases from Google, and money sent to and received from people.",
    steps: &[
        "Go to takeout.google.com, choose Google Pay (and Google Wallet if you like), and download it.",
        "Import the takeout-….zip, or the folder it unzips to.",
    ],
    url: Some("https://takeout.google.com/"),
    accepts: &["zip", "csv", "json"],
    live: None,
    default_vault: "personal",
    unit: ("transaction", "transactions"),
};

/// "Paid ₹250.00 to Swiggy using Bank Account XXXX1234", "Received $20.00 from Raj", "Sent €5 to Ana".
static ACTIVITY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(paid|sent|received|added|requested)\s+(.+?)\s+(to|from)\s+(.+?)(?:\s+using\s+.*)?\s*$").ok()
});
/// "Used Google Pay in DoorDash - Food Delivery", "Used Google Pay on example.com".
static USED: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*used google pay (?:in|on|at) (.+?)\s*$").ok());

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let in_pay = |n: &str| {
        let folders = archive::parent(n);
        folders.contains("google pay") || folders.contains("google wallet") || !folders.contains('/')
    };
    let mut txns: Vec<Txn> = Vec::new();
    let mut recognised = false;
    let mut skipped = 0;

    for name in export.matching(|n| n.ends_with(".csv") && in_pay(n)) {
        let rows = table(&export.read_text(name)?, &["amount", "status"]);
        let Some(first) = rows.first() else { continue };
        if !first.keys().any(|k| k.contains("time") || k.contains("date")) {
            continue;
        }
        let money_to_people = first.contains_key("memo");
        let purchases = first.contains_key("product");
        if !money_to_people && !purchases {
            continue;
        }
        recognised = true;
        for row in rows {
            match csv_txn(&row, money_to_people) {
                Some(Some(txn)) => txns.push(txn),
                Some(None) => {}
                None => skipped += 1,
            }
        }
    }

    for name in export.matching(|n| n.ends_with(".json") && in_pay(n) && archive::file_name(n).contains("activ")) {
        let Ok(Value::Array(items)) = export.read_json(name) else { continue };
        recognised = true;
        for item in items {
            let title = item.get("title").and_then(Value::as_str).unwrap_or_default();
            if let Some(txn) = used_google_pay(&item, title) {
                txns.push(txn);
                continue;
            }
            let Some(caps) = ACTIVITY.as_ref().and_then(|re| re.captures(title)) else { continue };
            let verb = caps[1].to_lowercase();
            let Some((amount, currency)) = parse_amount(&caps[2]) else { continue };
            let at = item.get("time").and_then(Value::as_str).and_then(|t| {
                chrono::DateTime::parse_from_rfc3339(t).ok().map(|t| t.to_utc()).or_else(|| activity_time(t))
            });
            let Some(at) = at else {
                skipped += 1;
                continue;
            };
            let details = item.get("details").and_then(Value::as_array).into_iter().flatten();
            let status = details.filter_map(|d| d.get("name").and_then(Value::as_str)).find_map(|d| {
                let d = d.trim_start_matches("Details:").trim();
                (!d.is_empty()).then(|| d.to_owned())
            });
            if verb == "requested" || status.as_deref().is_some_and(never_happened) {
                continue;
            }
            let out = matches!(verb.as_str(), "paid" | "sent" | "added");
            txns.push(Txn {
                at: Some(at),
                amount: if out { -amount.abs() } else { amount.abs() },
                currency: currency.unwrap_or_default(),
                counterparty: Some(caps[4].trim().to_owned()),
                kind: Some(if verb == "added" { "top-up".into() } else { "payment".into() }),
                status,
                ..Txn::default()
            });
        }
    }

    if !recognised {
        return Err(Error::Import(
            "this doesn't look like Google Pay in a Takeout: choose Google Pay on takeout.google.com and pick the .zip"
                .into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let key = format!("google-pay {} {account}", target.vault);
    money::write(
        drive,
        &base.join("transactions")?,
        &key,
        "Google Pay transactions",
        "Google Pay",
        &txns,
        &mut report,
    )?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} entries without a readable date or amount were skipped"));
    }
    Ok(report)
}

/// "Used Google Pay in DoorDash" with "Estimated amount: $20.49": a payment. A tap with no amount
/// (or no merchant: "to attempt contactless payment at a place") says too little to file.
fn used_google_pay(item: &Value, title: &str) -> Option<Txn> {
    let merchant = USED.as_ref()?.captures(title)?.get(1)?.as_str().to_owned();
    let details = item.get("details").and_then(Value::as_array)?;
    let estimate = details.iter().filter_map(|d| d.get("name").and_then(Value::as_str)).find_map(|d| {
        let (label, amount) = d.split_once(':')?;
        label.to_lowercase().contains("amount").then(|| parse_amount(amount)).flatten()
    })?;
    let at = item.get("time").and_then(Value::as_str).and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())?;
    Some(Txn {
        at: Some(at.to_utc()),
        amount: -estimate.0.abs(),
        currency: estimate.1.unwrap_or_default(),
        counterparty: Some(merchant),
        kind: Some("payment".into()),
        note: Some("estimated amount".into()),
        ..Txn::default()
    })
}

/// A row of either CSV: `Some(None)` for one that isn't money moving, `None` for one that can't
/// be read.
fn csv_txn(row: &Row, money_to_people: bool) -> Option<Option<Txn>> {
    let column = |words: &[&str]| -> Option<&str> {
        row.iter().filter(|(k, v)| words.iter().any(|w| k.contains(w)) && !v.is_empty()).map(|(_, v)| v.as_str()).next()
    };
    let description = column(&["description"]).unwrap_or_default();
    let status = column(&["status"]);
    let lower = description.to_lowercase();
    if status.is_some_and(never_happened) || money_to_people && lower.starts_with("request") && !lower.contains("paid")
    {
        return Some(None);
    }
    let time = column(&["time", "date"])?;
    let at = chrono::DateTime::parse_from_rfc3339(time).ok().map(|t| t.to_utc()).or_else(|| activity_time(time))?;
    let (amount, currency) = parse_amount(column(&["amount"])?)?;
    let refund = lower.contains("refund") || status.is_some_and(|s| s.to_lowercase().contains("refund"));
    // A refunded purchase is listed at 0.00: nothing was spent.
    if amount == 0.0 {
        return Some(None);
    }
    let incoming =
        if money_to_people { lower.starts_with("received") || amount > 0.0 && lower.contains("from") } else { refund };
    let amount = if incoming { amount.abs() } else { -amount.abs() };
    let counterparty = if money_to_people {
        description
            .split_once(" to ")
            .or_else(|| description.split_once(" from "))
            .map(|(_, who)| who.trim().to_owned())
    } else {
        column(&["product"]).map(str::to_owned)
    };
    Some(Some(Txn {
        at: Some(at),
        amount,
        currency: currency.unwrap_or_default(),
        counterparty,
        note: if money_to_people { column(&["memo"]).map(str::to_owned) } else { Some(description.to_owned()) },
        kind: Some(if money_to_people { "payment".into() } else { "purchase".into() }),
        status: status.map(str::to_owned),
        id: column(&["transaction id"]).map(str::to_owned),
        ..Txn::default()
    }))
}
