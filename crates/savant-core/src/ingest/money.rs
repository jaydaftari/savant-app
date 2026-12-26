//! What payment apps share: money moving in or out, filed as a monthly history of transactions,
//! one line each, the amount first so it can be added up (`tally --sum`):
//!
//! ```text
//! /personal/venmo/alex/transactions/2026-05.md
//!
//! ## Tuesday 12 May
//!
//! - 19:42 · **-12.50 USD** to **Sarah Chen** · Dinner 🍕 · payment
//! - 21:03 · **+40.00 USD** from **Bob Lee** · Rent share · payment
//! ```
//!
//! Money out is negative and money in positive, whatever sign convention the export used.

use std::collections::HashMap;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};

use crate::ingest::Report;
use crate::ingest::dates::zone_offset;
use crate::ingest::doc::{csv_rows, one_line};
use crate::ingest::ledger::Ledger;
use crate::{Drive, Result, VPath};

/// One transaction, as an importer read it.
#[derive(Debug, Clone, Default)]
pub struct Txn {
    /// When it happened; `None` with `day` for exports that give only the day.
    pub at: Option<DateTime<Utc>>,
    pub day: Option<NaiveDate>,
    /// Signed: negative is money out.
    pub amount: f64,
    /// ISO code ("USD") or what the export wrote.
    pub currency: String,
    /// Who it was with: the other person or the merchant.
    pub counterparty: Option<String>,
    /// The note or description.
    pub note: Option<String>,
    /// The export's own kind ("Payment", "Cash Card", "Transfer"…), lowercased.
    pub kind: Option<String>,
    /// Shown unless it's plainly done ("pending", "failed", "refunded"…).
    pub status: Option<String>,
    /// A fee on top, as a positive amount, in `currency`.
    pub fee: Option<f64>,
    /// The export's id for it, which keeps re-imports from filing it twice.
    pub id: Option<String>,
}

impl Txn {
    /// Its line in the history, without the time.
    fn line(&self) -> String {
        let mut line = format!("**{} {}**", signed(self.amount), self.currency);
        if let Some(who) = self.counterparty.as_deref().map(one_line).filter(|w| !w.is_empty()) {
            let word = if self.amount < 0.0 { "to" } else { "from" };
            line.push_str(&format!(" {word} **{}**", who.replace('*', "")));
        }
        if let Some(note) = self.note.as_deref().map(one_line).filter(|n| !n.is_empty()) {
            line.push_str(&format!(" · {note}"));
        }
        if let Some(kind) = self.kind.as_deref().map(one_line).filter(|k| !k.is_empty()) {
            line.push_str(&format!(" · {}", kind.to_lowercase()));
        }
        if let Some(fee) = self.fee.filter(|f| f.abs() >= 0.005) {
            line.push_str(&format!(" · fee {:.2} {}", fee.abs(), self.currency));
        }
        if let Some(status) = self.status.as_deref().map(str::trim).filter(|s| !is_done(s)) {
            line.push_str(&format!(" · {}", status.to_lowercase()));
        }
        line
    }

    /// What makes it unique across imports.
    fn key(&self) -> String {
        match &self.id {
            Some(id) if !id.trim().is_empty() => format!("id|{}", id.trim()),
            _ => format!(
                "{}|{}|{}|{}|{}",
                self.at
                    .map(|t| t.timestamp().to_string())
                    .or_else(|| self.day.map(|d| d.to_string()))
                    .unwrap_or_default(),
                signed(self.amount),
                self.currency,
                self.counterparty.as_deref().unwrap_or_default(),
                self.note.as_deref().unwrap_or_default()
            ),
        }
    }
}

fn is_done(status: &str) -> bool {
    matches!(
        status.to_lowercase().as_str(),
        "" | "complete"
            | "completed"
            | "success"
            | "succeeded"
            | "successful"
            | "paid"
            | "settled"
            | "issued"
            | "posted"
    )
}

/// Whether a status means the money never moved.
pub(crate) fn never_happened(status: &str) -> bool {
    matches!(
        status.trim().to_lowercase().as_str(),
        "failed"
            | "declined"
            | "denied"
            | "cancelled"
            | "canceled"
            | "expired"
            | "rejected"
            | "voided"
            | "reversed_before_settlement"
    )
}

/// A CSV row as `lowercased header → value`, both trimmed.
pub(crate) type Row = HashMap<String, String>;

/// The rows of the first table in `text` whose header row has every one of `needed` (any case).
/// Lines before it (a statement's title, balances) are skipped.
pub(crate) fn table(text: &str, needed: &[&str]) -> Vec<Row> {
    let rows = csv_rows(text);
    let needed: Vec<String> = needed.iter().map(|n| n.to_lowercase()).collect();
    let Some(start) = rows.iter().position(|row| {
        let cells: Vec<String> = row.iter().map(|c| c.trim().to_lowercase()).collect();
        needed.iter().all(|n| cells.contains(n))
    }) else {
        return Vec::new();
    };
    let header: Vec<String> = rows[start].iter().map(|h| h.trim().to_lowercase()).collect();
    rows[start + 1..]
        .iter()
        .map(|row| header.iter().cloned().zip(row.iter().map(|v| v.trim().to_owned())).collect())
        .collect()
}

/// The first of `keys` (lowercased headers) the row has a value for.
pub(crate) fn field<'a>(row: &'a Row, keys: &[&str]) -> Option<&'a str> {
    keys.iter().filter_map(|k| row.get(*k)).map(|v| v.trim()).find(|v| !v.is_empty())
}

/// "2026-06-20 07:51:40 EDT", or without a zone (then it's this computer's time).
pub(crate) fn time_with_zone(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    let (clock, zone) = match text.rsplit_once(' ') {
        Some((clock, zone)) if zone.chars().all(|c| c.is_ascii_alphabetic()) => (clock, Some(zone)),
        _ => (text, None),
    };
    let clock = clock.split('.').next().unwrap_or(clock).replace('T', " ");
    let naive = NaiveDateTime::parse_from_str(&clock, "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(&clock, "%Y-%m-%d %H:%M"))
        .ok()?;
    match zone.and_then(zone_offset) {
        Some(offset) => offset.from_local_datetime(&naive).single().map(|t| t.with_timezone(&Utc)),
        None => local(naive),
    }
}

/// A time with no zone, as this computer's.
pub(crate) fn local(naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    Local.from_local_datetime(&naive).earliest().map(|t| t.with_timezone(&Utc))
}

/// "-12.50", "+40.00".
fn signed(amount: f64) -> String {
    if amount < 0.0 { format!("-{:.2}", -amount) } else { format!("+{amount:.2}") }
}

/// Files transactions under `folder` as monthly documents (merged with earlier imports). Returns
/// how many it read.
pub fn write(
    drive: &Drive,
    folder: &VPath,
    key: &str,
    title: &str,
    service: &str,
    txns: &[Txn],
    report: &mut Report,
) -> Result<usize> {
    let mut ledger = Ledger::new(key.to_owned());
    for txn in txns {
        match (txn.at, txn.day) {
            (Some(at), _) => ledger.add(at, txn.key(), txn.line()),
            (None, Some(day)) => ledger.add_day(day, txn.key(), txn.line()),
            (None, None) => continue,
        }
    }
    let read = ledger.len();
    ledger.write(drive, folder, title, service, report)?;
    Ok(read)
}

/// An amount as exports write it: "$1,234.50", "- $12.50", "+ $5.00", "(12.50)", "1.234,50 €",
/// "USD 12.50", "−3.00" (a real minus sign), "12.50-". Returns the number, signed as written, and
/// the currency it names, if any.
pub fn parse_amount(text: &str) -> Option<(f64, Option<String>)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let negative = text.starts_with('-')
        || text.starts_with('−')
        || text.starts_with('(') && text.ends_with(')')
        || text.ends_with('-')
        || text.contains("- ")
        || text.contains("-$")
        || text.contains("-€")
        || text.contains("-£");
    let currency = currency_in(text);
    let digits: String = text.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).collect();
    if !digits.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    let (comma, dot) = (digits.rfind(','), digits.rfind('.'));
    let plain = match (comma, dot) {
        // Whichever comes last is the decimal point.
        (Some(c), Some(d)) if c > d => digits.replace('.', "").replace(',', "."),
        (Some(_), Some(_)) => digits.replace(',', ""),
        // A lone comma with two digits after it is a decimal comma; otherwise it groups thousands.
        (Some(c), None) if digits.len() - c - 1 <= 2 && digits.matches(',').count() == 1 => digits.replace(',', "."),
        (Some(_), None) => digits.replace(',', ""),
        _ => digits,
    };
    let value: f64 = plain.trim_matches('.').parse().ok()?;
    Some((if negative { -value } else { value }, currency))
}

/// The currency an amount names: a three-letter code, or a symbol.
fn currency_in(text: &str) -> Option<String> {
    let code = text
        .split(|c: char| !c.is_ascii_alphabetic())
        .find(|w| w.len() == 3 && w.chars().all(|c| c.is_ascii_uppercase()))
        .map(str::to_owned);
    code.or_else(|| {
        let symbol = [
            ("US$", "USD"),
            ("C$", "CAD"),
            ("A$", "AUD"),
            ("€", "EUR"),
            ("£", "GBP"),
            ("¥", "JPY"),
            ("₹", "INR"),
            ("$", "USD"),
        ];
        symbol.iter().find(|(s, _)| text.contains(s)).map(|(_, code)| (*code).to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_read_in_every_style_exports_use() {
        assert_eq!(parse_amount("- $12.50"), Some((-12.5, Some("USD".into()))));
        assert_eq!(parse_amount("+ $5.00"), Some((5.0, Some("USD".into()))));
        assert_eq!(parse_amount("$1,234.50"), Some((1234.5, Some("USD".into()))));
        assert_eq!(parse_amount("(12.50)"), Some((-12.5, None)));
        assert_eq!(parse_amount("1.234,50 €"), Some((1234.5, Some("EUR".into()))));
        assert_eq!(parse_amount("USD 12.50"), Some((12.5, Some("USD".into()))));
        assert_eq!(parse_amount("−3.00"), Some((-3.0, None)));
        assert_eq!(parse_amount("-17,5"), Some((-17.5, None)));
        assert_eq!(parse_amount("2,000"), Some((2000.0, None)));
        assert_eq!(parse_amount("n/a"), None);
    }

    #[test]
    fn a_line_reads_who_what_and_how_much() {
        let txn = Txn {
            amount: -12.5,
            currency: "USD".into(),
            counterparty: Some("Sarah *Chen*".into()),
            note: Some("Dinner\n🍕".into()),
            kind: Some("Payment".into()),
            status: Some("Complete".into()),
            fee: Some(0.0),
            ..Txn::default()
        };
        assert_eq!(txn.line(), "**-12.50 USD** to **Sarah Chen** · Dinner 🍕 · payment");
        let refund = Txn { amount: 40.0, currency: "EUR".into(), status: Some("Refunded".into()), ..Txn::default() };
        assert_eq!(refund.line(), "**+40.00 EUR** · refunded");
    }
}
