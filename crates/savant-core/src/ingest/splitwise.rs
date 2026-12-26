//! Splitwise, from a group's or a friend's "Export as spreadsheet" (`<group>_<date>_export.csv`,
//! one file per group or friend):
//!
//! ```text
//! /personal/splitwise/me/Trip to Lisbon/2026-03.md    every expense and settle-up, by day
//! /personal/splitwise/me/Trip to Lisbon/Balances.md   where everyone stands, per currency
//!
//! - **Dinner** · 100.00 EUR · Dining out · Ana Ruiz -33.33 · Ben Okafor +66.67 · Cleo Park -33.34
//! ```
//!
//! A file has the date, description, category, cost and currency of each expense, then a column per
//! member with what they paid less what they owe (positive: they're owed). Column names follow the
//! account's language, so the first five are read by position. Blank rows separate the parts, and a
//! "Total balance" row per currency ends it. The export has no ids, times or notes: an expense is
//! known by its day, description, amounts and shares.

use std::collections::{BTreeMap, HashMap};

use chrono::NaiveDate;
use serde_json::json;

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::{self, Archive};
use crate::ingest::doc::{Doc, csv_rows, md_path, one_line, put_doc};
use crate::ingest::ledger::Ledger;
use crate::ingest::money::parse_amount;
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result, naming};

pub const INFO: Connector = Connector {
    id: "splitwise",
    name: "Splitwise",
    category: Category::Money,
    service: "splitwise",
    brings: "Every shared expense and settle-up, with everyone's share, and where each group stands.",
    steps: &[
        "On splitwise.com open a group (or a friend), click the gear icon, and choose Export as spreadsheet. In the app: open it, scroll the menu at the top, and tap Export.",
        "Do this for each group and friend you want, put the .csv files in one folder, and import that folder.",
    ],
    url: Some("https://secure.splitwise.com/"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("expense", "expenses"),
};

/// Settle-ups' category, in the languages Splitwise writes it.
const PAYMENT: &[&str] = &["payment", "zahlung", "pago", "paiement", "pagamento", "betaling", "płatność"];

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut groups = Vec::new();
    for name in export.matching(|n| n.ends_with(".csv")) {
        let rows = csv_rows(&export.read_text(name)?);
        if let Some(group) = read_group(archive::file_name(name), &rows) {
            groups.push(group);
        }
    }
    if groups.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a Splitwise export: pick the …_export.csv from a group's Export as spreadsheet"
                .into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    for group in groups {
        let folder = base.join(&naming::sanitize(&group.name, 120))?;
        let mut ledger = Ledger::new(format!("splitwise {} {account} {}", target.vault, group.name));
        let mut seen: HashMap<String, usize> = HashMap::new();
        for e in &group.expenses {
            let mut line =
                format!("**{}** · {} {}", one_line(&e.description).replace('*', ""), money(e.cost), e.currency);
            if let Some(category) = e.category.as_deref().filter(|c| !c.is_empty()) {
                let payment = PAYMENT.contains(&category.to_lowercase().as_str());
                line.push_str(&format!(" · {}", if payment { "settle-up".to_owned() } else { one_line(category) }));
            }
            for (member, share) in &e.shares {
                if share.abs() >= 0.005 {
                    line.push_str(&format!(" · {} {}", one_line(member), signed(*share)));
                }
            }
            // Two identical expenses on one day are two expenses.
            let base_key = format!("{}|{}|{}|{line}", e.day, e.cost, e.currency);
            let n = seen.entry(base_key.clone()).or_insert(0);
            *n += 1;
            ledger.add_day(e.day, format!("{base_key}#{n}"), line);
        }
        ledger.write(drive, &folder, &format!("Splitwise — {}", group.name), INFO.name, &mut report)?;
        if !group.totals.is_empty() {
            let mut body = String::from("What each person is owed (+) or owes (−), as of the export.\n");
            for (currency, shares) in &group.totals {
                body.push_str(&format!("\n## {currency}\n\n"));
                for (member, total) in shares {
                    body.push_str(&format!("- **{}** {} {currency}\n", one_line(member), signed(*total)));
                }
            }
            let doc = Doc {
                fields: vec![("service", json!("splitwise")), ("group", json!(group.name))],
                title: format!("{} — balances", group.name),
                body,
            };
            put_doc(drive, &md_path(&folder, "Balances")?, &doc, None, &mut report)?;
        }
    }
    Ok(report)
}

struct Expense {
    day: NaiveDate,
    description: String,
    category: Option<String>,
    cost: f64,
    currency: String,
    shares: Vec<(String, f64)>,
}

struct Group {
    name: String,
    expenses: Vec<Expense>,
    /// Currency → each member's total.
    totals: BTreeMap<String, Vec<(String, f64)>>,
}

/// A group's export: `None` when the file isn't one. Its shape tells it: a header of five columns
/// and a column per member, rows dated YYYY-MM-DD with a cost and a three-letter currency.
fn read_group(file: &str, rows: &[Vec<String>]) -> Option<Group> {
    let header = rows.first()?;
    if header.len() < 6 {
        return None;
    }
    let members: Vec<String> = header[5..].iter().map(|m| m.trim().to_owned()).collect();
    let mut expenses = Vec::new();
    let mut totals: BTreeMap<String, Vec<(String, f64)>> = BTreeMap::new();
    for row in &rows[1..] {
        let cell = |i: usize| row.get(i).map(|c| c.trim()).unwrap_or_default();
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let Ok(day) = NaiveDate::parse_from_str(cell(0), "%Y-%m-%d") else { continue };
        let currency = cell(4).to_owned();
        if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let shares: Vec<(String, f64)> = members
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((m.clone(), parse_amount(cell(5 + i)).map(|(n, _)| n)?)))
            .collect();
        // "Total balance": no category and no cost.
        if cell(2).is_empty() && cell(3).is_empty() {
            totals.insert(currency, shares);
            continue;
        }
        let Some((cost, _)) = parse_amount(cell(3)) else { continue };
        expenses.push(Expense {
            day,
            description: cell(1).to_owned(),
            category: Some(cell(2).to_owned()),
            cost,
            currency,
            shares,
        });
    }
    if expenses.is_empty() && totals.is_empty() {
        return None;
    }
    Some(Group { name: group_name(file), expenses, totals })
}

/// "trip_to_lisbon_2026-07-01_export.csv" → "trip to lisbon".
fn group_name(file: &str) -> String {
    let stem = file.strip_suffix(".csv").unwrap_or(file);
    let stem = stem.strip_suffix("_export").unwrap_or(stem);
    let stem = match stem.rsplit_once('_') {
        Some((before, date)) if NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok() => before,
        _ => stem,
    };
    let name = stem.replace('_', " ").trim().to_owned();
    if name.is_empty() { "Group".to_owned() } else { name }
}

fn money(x: f64) -> String {
    format!("{x:.2}")
}

fn signed(x: f64) -> String {
    if x < 0.0 { format!("-{:.2}", -x) } else { format!("+{x:.2}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_names_come_from_the_file_name() {
        assert_eq!(group_name("london_2022_2026-07-01_export.csv"), "london 2022");
        assert_eq!(group_name("ana-r-and-ben-o_2026-07-01_export.csv"), "ana-r-and-ben-o");
        assert_eq!(group_name("_2026-07-01_export.csv"), "Group");
    }
}
