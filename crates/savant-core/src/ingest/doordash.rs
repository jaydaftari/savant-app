//! DoorDash, from the data archive (Account → Manage Account → Request Archive), whose
//! `consumer_order_details.csv` has a row per item ordered:
//!
//! ```text
//! /personal/doordash/me/orders/2026-05.md
//!
//! - 19:42 · **Taco Bell** · 13.77 USD in items · 2× Crunchwrap Supreme, 1× Baja Blast · delivered 20:06 · to 123 Main St
//! ```
//!
//! The archive has no order number, fees, tip or total: an order is the items with the same store
//! and order time, and its amount is what the items came to. Times are UTC, as in DoorDash's other
//! exports.

use std::collections::BTreeMap;

use chrono::{DateTime, Local, NaiveDateTime, Utc};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::one_line;
use crate::ingest::ledger::Ledger;
use crate::ingest::money::{field, parse_amount, table};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "doordash",
    name: "DoorDash",
    category: Category::Shopping,
    service: "doordash",
    brings: "Every order: the restaurant or store, what you got, and when.",
    steps: &[
        "In the DoorDash app open Account → Manage Account, verify it's you, and choose Request Archive (or go to doordash.com/consumer/privacy/manage_account).",
        "Download the .zip from the email DoorDash sends (it can take a few hours), and import it.",
    ],
    url: Some("https://www.doordash.com/consumer/privacy/manage_account"),
    accepts: &["zip", "csv"],
    live: None,
    default_vault: "personal",
    unit: ("order", "orders"),
};

#[derive(Default)]
struct Order {
    store: String,
    items: Vec<String>,
    total: f64,
    delivered: Option<DateTime<Utc>>,
    address: Option<String>,
}

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut orders: BTreeMap<(DateTime<Utc>, String), Order> = BTreeMap::new();
    let mut recognised = false;
    let mut skipped = 0;
    for name in export.matching(|n| n.ends_with(".csv")) {
        let rows = table(&export.read_text(name)?, &["item", "store_name", "created_at"]);
        if rows.is_empty() {
            continue;
        }
        recognised = true;
        for row in rows {
            let (Some(at), Some(store)) = (field(&row, &["created_at"]).and_then(utc), field(&row, &["store_name"]))
            else {
                skipped += 1;
                continue;
            };
            let order = orders
                .entry((at, store.to_owned()))
                .or_insert_with(|| Order { store: store.to_owned(), ..Order::default() });
            let quantity = field(&row, &["quantity"]).and_then(|q| q.parse::<f64>().ok()).unwrap_or(1.0);
            if let Some(item) = field(&row, &["item"]).map(one_line) {
                let count = if quantity.fract() == 0.0 { format!("{}", quantity as i64) } else { quantity.to_string() };
                order.items.push(format!("{count}× {item}"));
            }
            let subtotal = field(&row, &["subtotal"])
                .and_then(parse_amount)
                .map(|(a, _)| a)
                .or_else(|| field(&row, &["unit_price"]).and_then(parse_amount).map(|(price, _)| price * quantity));
            order.total += subtotal.unwrap_or(0.0);
            order.delivered = order.delivered.or_else(|| field(&row, &["delivery_time"]).and_then(utc));
            order.address = order.address.take().or_else(|| field(&row, &["delivery_address"]).map(one_line));
        }
    }
    if !recognised {
        return Err(Error::Import(
            "this doesn't look like a DoorDash data archive: pick the .zip from Manage Account → Request Archive (it has consumer_order_details.csv)".into(),
        ));
    }
    let email = export
        .matching(|n| archive::file_name(n).contains("consumer_profile") && n.ends_with(".csv"))
        .first()
        .and_then(|n| export.read_text(n).ok())
        .and_then(|text| table(&text, &["email"]).first().and_then(|r| field(r, &["email"]).map(str::to_owned)))
        .filter(|e| e.contains('@'));
    let account = target.account(email);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut ledger = Ledger::new(format!("doordash {} {account} orders", target.vault));
    for ((at, store), order) in &orders {
        let mut line = format!("**{}** · {:.2} USD in items", one_line(&order.store).replace('*', ""), order.total);
        if !order.items.is_empty() {
            line.push_str(&format!(" · {}", order.items.join(", ")));
        }
        if let Some(delivered) = order.delivered {
            line.push_str(&format!(" · delivered {}", delivered.with_timezone(&Local).format("%H:%M")));
        }
        if let Some(address) = &order.address {
            line.push_str(&format!(" · to {address}"));
        }
        ledger.add(*at, format!("{}|{store}", at.timestamp()), line);
    }
    let mut report = Report::default();
    ledger.write(drive, &base.join("orders")?, "DoorDash orders", INFO.name, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} items without a readable store or time were skipped"));
    }
    Ok(report)
}

/// "2023-11-19 05:31:12.402000000" (UTC).
fn utc(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim().trim_end_matches(" UTC").trim_end_matches('Z');
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f"))
        .ok()
        .map(|t| t.and_utc())
}
