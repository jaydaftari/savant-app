//! PayPal, from any of its downloads:
//!
//! - the activity download (`Download.CSV` from Reports → Activity download: Date, Time, TimeZone,
//!   Name, Type, Status, Currency, Gross, Fee, Net… Balance Impact);
//! - the monthly or custom statement (`MSR-….CSV`: Date, Time, Time Zone, Description, Currency,
//!   "Gross ", "Fee ", Net…);
//! - the simpler personal download (Date, Time, TimeZone, Name, Type, Status, Currency, Amount,
//!   Fees, Total…).
//!
//! ```text
//! /personal/paypal/me/transactions/2026-05.md
//! ```
//!
//! Column names follow the account's language (English, German, Spanish, French, Italian and
//! Dutch are known), dates and numbers its country ("5/12/2026", "12.05.2026", "1.234,56"), so the
//! date order is read from the dates themselves. Older German and French files aren't UTF-8.
//!
//! One purchase can be several rows: the payment, money pulled in from a card or bank to fund it,
//! and a currency conversion. Only the payment is money spent, so funding, conversions,
//! authorizations, holds and memo rows are left out. A time zone given by name
//! ("America/Los_Angeles") is taken as this computer's; an abbreviation ("PDT") is used as is.

use chrono::{NaiveTime, TimeZone};

use crate::connectors::{Category, Connector, Target};
use crate::ingest::archive::Archive;
use crate::ingest::dates::{date_order, parse_day, zone_offset};
use crate::ingest::doc::csv_rows;
use crate::ingest::money::{self, Row, Txn, field, local, never_happened, parse_amount};
use crate::ingest::{Report, source_folder};
use crate::{Drive, Error, Result};

pub const INFO: Connector = Connector {
    id: "paypal",
    name: "PayPal",
    category: Category::Money,
    service: "paypal",
    brings: "Every payment you sent and received, with who it was with and what it was for.",
    steps: &[
        "On paypal.com go to paypal.com/reports/dlog (Activity → Statements → Activity report).",
        "Choose All transactions, up to 12 months, and CSV; download each year you want into one folder.",
        "Import the Download.CSV files (or a statement's MSR-….CSV), or the folder they're in.",
    ],
    url: Some("https://www.paypal.com/reports/dlog"),
    accepts: &["csv", "zip"],
    live: None,
    default_vault: "personal",
    unit: ("transaction", "transactions"),
};

/// Column names in the languages PayPal writes them, as the English name they stand for.
const HEADERS: &[(&str, &[&str])] = &[
    ("date", &["date", "datum", "fecha", "data"]),
    ("time", &["time", "uhrzeit", "hora", "heure", "orario", "tijd"]),
    ("time zone", &["time zone", "timezone", "zeitzone", "zona horaria", "fuseau horaire", "fuso orario", "tijdzone"]),
    ("name", &["name", "nombre", "nom", "nome", "naam"]),
    ("type", &["type", "typ", "tipo"]),
    ("description", &["description", "beschreibung", "descripción", "omschrijving"]),
    ("status", &["status", "état", "stato", "estado"]),
    ("currency", &["currency", "währung", "divisa", "devise", "valuta", "moneda"]),
    ("gross", &["gross", "brutto", "bruto", "avant commission", "lordo"]),
    ("fee", &["fee", "gebühr", "entgelt", "comisión", "commission", "tariffa", "kosten", "fees"]),
    ("net", &["net", "netto", "neto"]),
    ("amount", &["amount", "importe", "betrag", "montant", "importo", "bedrag"]),
    ("total", &["total"]),
    (
        "transaction id",
        &[
            "transaction id",
            "transaktionscode",
            "id. de transacción",
            "numéro de transaction",
            "codice transazione",
            "transactiereferentie",
        ],
    ),
    ("item title", &["item title", "artikelbezeichnung", "titre de l'objet", "titolo oggetto"]),
    ("subject", &["subject", "betreff", "objet", "oggetto"]),
    ("note", &["note", "hinweis", "nota"]),
    (
        "from email address",
        &[
            "from email address",
            "absender e-mail-adresse",
            "correo electrónico del remitente",
            "de l'adresse email",
            "indirizzo email mittente",
            "van e-mailadres",
        ],
    ),
    (
        "to email address",
        &["to email address", "empfänger e-mail-adresse", "à l'adresse email", "indirizzo email destinatario"],
    ),
    ("balance impact", &["balance impact", "auswirkung auf guthaben", "impact sur le solde", "impatto sul saldo"]),
];

/// Kinds of rows that aren't money spent or received (in the languages PayPal writes them).
const NOT_MONEY_MOVING: &[&str] = &[
    // Currency conversions.
    "currency conversion",
    "währungsumrechnung",
    "conversión de divisas",
    "conversion de devise",
    "conversione",
    "valutaomrekening",
    // Authorizations and holds.
    "authorization",
    "autorisierung",
    "autorización",
    "autorisation",
    "autorizzazione",
    "account hold",
    "einbehaltung",
    "retención",
    // Money pulled from a card or bank to pay for something, and refunds going back to the card.
    "card deposit",
    "bank deposit",
    "credit card deposit",
    "card withdrawal",
    "bankgutschrift",
    "kartengutschrift",
    // Shopping cart lines repeat their payment.
    "shopping cart",
];

pub fn import(drive: &Drive, export: &Archive, target: &Target<'_>) -> Result<Report> {
    let mut files: Vec<Vec<Row>> = Vec::new();
    for name in export.matching(|n| n.ends_with(".csv")) {
        let rows = rows_in(&text_of(&export.read(name)?));
        if !rows.is_empty() {
            files.push(rows);
        }
    }
    if files.is_empty() {
        return Err(Error::Import(
            "this doesn't look like a PayPal download: pick the Download.CSV from paypal.com/reports/dlog".into(),
        ));
    }
    let account = target.account(None);
    let base = source_folder(drive, target.vault, INFO.service, &account)?;
    let mut report = Report::default();
    let mut txns = Vec::new();
    let mut skipped = 0;
    for rows in files {
        let order = date_order(rows.iter().filter_map(|r| field(r, &["date"])));
        for row in rows {
            let kind = field(&row, &["type", "description"]).unwrap_or_default();
            let status = field(&row, &["status"]).unwrap_or_default();
            let lower = kind.to_lowercase();
            if field(&row, &["balance impact"]).is_some_and(|b| b.eq_ignore_ascii_case("memo"))
                || NOT_MONEY_MOVING.iter().any(|k| lower.contains(k))
                || never_happened(status)
            {
                continue;
            }
            let day = field(&row, &["date"]).and_then(|d| parse_day(d, order));
            let time = field(&row, &["time"]).and_then(|t| NaiveTime::parse_from_str(t, "%H:%M:%S").ok());
            let zone = field(&row, &["time zone"]).and_then(zone_offset);
            let at = day.zip(time).map(|(d, t)| d.and_time(t)).and_then(|naive| match zone {
                Some(offset) => offset.from_local_datetime(&naive).single().map(|t| t.to_utc()),
                None => local(naive),
            });
            let (Some(at), Some((amount, _))) = (at, field(&row, &["gross", "amount"]).and_then(parse_amount)) else {
                skipped += 1;
                continue;
            };
            let counterparty = field(&row, &["name"]).or_else(|| {
                if amount < 0.0 { field(&row, &["to email address"]) } else { field(&row, &["from email address"]) }
            });
            let currency = field(&row, &["currency"]).unwrap_or("USD").to_owned();
            // An id can be shared (a cart's lines, a withdrawal and its reversal).
            let id = field(&row, &["transaction id"]).map(|id| format!("{id} {lower} {currency} {amount}"));
            txns.push(Txn {
                at: Some(at),
                amount,
                currency,
                counterparty: counterparty.map(str::to_owned),
                note: field(&row, &["item title", "subject", "note"]).map(str::to_owned),
                kind: (!kind.is_empty()).then(|| kind.to_owned()),
                status: (!status.is_empty()).then(|| status.to_owned()),
                fee: field(&row, &["fee"]).and_then(parse_amount).map(|(fee, _)| fee.abs()),
                id,
                ..Txn::default()
            });
        }
    }
    let key = format!("paypal {} {account}", target.vault);
    money::write(drive, &base.join("transactions")?, &key, "PayPal transactions", INFO.name, &txns, &mut report)?;
    if skipped > 0 {
        report.warnings.push(format!("{skipped} rows without a readable date or amount were skipped"));
    }
    Ok(report)
}

/// The file's text: UTF-8, or (older German and French downloads) Latin-1.
fn text_of(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// The rows of a PayPal download, with column names in English whatever language they came in.
/// Empty when it isn't one: it needs a date, a time and an amount (gross or amount).
fn rows_in(text: &str) -> Vec<Row> {
    let rows = csv_rows(text);
    let english = |cell: &str| -> String {
        let cell = cell.trim().to_lowercase();
        HEADERS
            .iter()
            .find(|(_, names)| names.contains(&cell.as_str()))
            .map_or(cell, |(english, _)| (*english).to_owned())
    };
    let Some(start) = rows.iter().position(|row| {
        let names: Vec<String> = row.iter().map(|c| english(c)).collect();
        let has = |n: &str| names.iter().any(|c| c == n);
        has("date") && has("time") && (has("gross") || has("amount") && has("total"))
    }) else {
        return Vec::new();
    };
    let header: Vec<String> = rows[start].iter().map(|h| english(h)).collect();
    rows[start + 1..]
        .iter()
        .map(|row| {
            let mut out = Row::new();
            for (name, value) in header.iter().zip(row) {
                // A repeated column ("Invoice Number" twice) keeps its first value.
                out.entry(name.clone()).or_insert_with(|| value.trim().to_owned());
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_headers_read_as_english_ones() {
        let rows = rows_in(
            "\"Datum\",\"Uhrzeit\",\"Zeitzone\",\"Name\",\"Typ\",\"Brutto\",\"Gebühr\"\n\"13.05.2026\",\"08:00:00\",\"MESZ\",\"Anna\",\"Handyzahlung\",\"-5,00\",\"0,00\"\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(field(&rows[0], &["gross"]), Some("-5,00"));
        assert_eq!(field(&rows[0], &["type"]), Some("Handyzahlung"));
        assert_eq!(text_of(b"W\xE4hrung"), "Währung");
    }
}
