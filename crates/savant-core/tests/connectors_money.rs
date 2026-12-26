#![allow(clippy::unwrap_used)]

//! Payment apps end to end: the export a person downloads (made-up rows in the real shapes),
//! through `connectors::import`, to monthly transaction histories that can be searched and added up.

mod common;

use common::{files_under, new_drive, read, write, zip};
use savant_core::connectors;
use savant_core::tally::{self, GroupBy, TallyOptions};
use savant_core::{Access, VPath};

fn sum(drive: &savant_core::Drive, folder: &str, pattern: &str) -> Option<f64> {
    let opts = TallyOptions {
        path: VPath::parse(folder).unwrap(),
        unit: Some(tally::Unit::Lines),
        sum: Some(pattern.into()),
        ..Default::default()
    };
    tally::tally(drive, &Access::Owner, &opts).unwrap().sum
}

const CASH_APP: &str = "\
\"Date\",\"Transaction ID\",\"Transaction Type\",\"Currency\",\"Amount\",\"Fee\",\"Net Amount\",\"Asset Type\",\"Asset Price\",\"Asset Amount\",\"Status\",\"Notes\",\"Name of sender/receiver\",\"Account\"
\"2026-05-12 16:18:23 EDT\",\"r3t9kz9\",\"P2P\",\"USD\",\"$10.00\",\"$0.00\",\"$10.00\",\"\",\"\",\"\",\"COMPLETE\",\"Pizza night\",\"jane doe\",\"Cash Balance\"
\"2026-05-13 07:51:40 EDT\",\"\",\"Bitcoin Buy\",\"USD\",\"-$4.90\",\"-$0.10\",\"-$5.00\",\"BTC\",\"$64,191.63\",\"0.00007633\",\"COMPLETE\",\"purchase of BTC 0.00007633\",\"\",\"Cash Balance\"
\"2026-05-14 13:17:10 EDT\",\"\",\"\",\"USD\",\"$8.00\",\"$0.00\",\"$8.00\",\"HOOD\",\"$106.87\",\"0.07485\",\"COMPLETE\",\"$8 Sale of Robinhood Markets\",\"\",\"Cash Balance\"
\"2026-05-15 09:04:41 EDT\",\"\",\"Account Notifications\",\"USD\",\"$0.00\",\"\",\"$0.00\",\"\",\"\",\"\",\"COMPLETE\",\"New device login\",\"\",\"Cash Balance\"
\"2026-05-16 10:00:00 EDT\",\"\",\"P2P\",\"USD\",\"-$1,250.00\",\"$0.00\",\"-$1,250.00\",\"\",\"\",\"\",\"COMPLETE\",\"Rent\",\"Sam Landlord\",\"Visa debit 3333\"
\"2026-05-17 10:00:00 EDT\",\"\",\"P2P\",\"USD\",\"-$20.00\",\"$0.00\",\"-$20.00\",\"\",\"\",\"\",\"FAILED\",\"Oops\",\"Sam Landlord\",\"Cash Balance\"
\"2026-05-18 00:00:00 EDT\",\"\",\"Stock Buy\",\"USD\",\"-$10.00\",\"$0.00\",\"-$10.00\",\"MSFT\",\"\",\"\",\"WAITING_ON_EXTERNAL\",\"Scheduled $10 Purchase of Microsoft\",\"\",\"Cash Balance\"
";

#[test]
fn a_cash_app_report_becomes_monthly_transactions() {
    let (dir, drive) = new_drive();
    write(dir.path(), "cash_app_report_1782441067984.csv", CASH_APP.as_bytes());
    let report =
        connectors::import(&drive, "cash-app", &dir.path().join("cash_app_report_1782441067984.csv"), "personal", None)
            .unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(files_under(&drive, "/personal/cash-app"), ["/personal/cash-app/me/transactions/2026-05.md"]);
    let month = read(&drive, "/personal/cash-app/me/transactions/2026-05.md");
    assert!(month.contains("**+10.00 USD** from **jane doe** · Pizza night · p2p"), "{month}");
    assert!(month.contains("**-1250.00 USD** to **Sam Landlord** · Rent"), "{month}");
    assert!(month.contains("**+8.00 USD** · $8 Sale of Robinhood Markets · hood sale"), "{month}");
    assert!(month.contains("fee 0.10 USD"), "{month}");
    assert!(!month.contains("New device login") && !month.contains("Oops"), "no notices, no failed payments: {month}");
    assert!(!month.contains("Scheduled"), "a pending order comes back done in the next export: {month}");
    // Money in and out adds up.
    let net = sum(&drive, "/personal/cash-app", r"\*\*([-+][0-9.]+) USD\*\*");
    assert_eq!(net, Some(10.0 - 4.9 + 8.0 - 1250.0));
    // Importing again files nothing twice.
    connectors::import(&drive, "cash-app", &dir.path().join("cash_app_report_1782441067984.csv"), "personal", None)
        .unwrap();
    assert_eq!(read(&drive, "/personal/cash-app/me/transactions/2026-05.md"), month);
}

const VENMO: &str = "Account Statement - (@alex-m) ,,,,,,,,,,,,,,,,,,,,,\r
Account Activity,,,,,,,,,,,,,,,,,,,,,\r
,ID,Datetime,Type,Status,Note,From,To,Amount (total),Amount (tip),Amount (tax),Amount (fee),Tax Rate,Tax Exempt,Funding Source,Destination,Beginning Balance,Ending Balance,Statement Period Venmo Fees,Terminal Location,Year to Date Venmo Fees,Disclaimer\r
,,,,,,,,,,,,,,,,$37.00,,,,,\r
,4307711714936882858,2026-05-10T12:14:13,Payment,Complete,⛳ golf,Mike Smith,Alex Morgan,+ $25.00,,0,,0,,,Venmo balance,,,,Venmo,,\r
,4307711714936882859,2026-05-11T19:42:00,Payment,Complete,Dinner 🍕,Alex Morgan,Sarah Chen,- $12.50,,0,,0,,Venmo balance,,,,,Venmo,,\r
,4301111111111111111,2026-05-12T09:01:55,Standard Transfer,Issued,,,,\"- $1,200.00\",,,,,,,\"ZIONS BANCORPORATION, NA *1234\",,,,Venmo,,\r
,,,,,,,,,,,,,,,,,\"$3,445.00\",$0.00,,$0.00,\"In case of errors or questions about your
        electronic transfers:
        - Telephone us at 855-812-4430\"\r
";

#[test]
fn venmo_statements_file_under_the_handle_from_your_side() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("venmo");
    write(&src, "VenmoStatement_May_2026.csv", VENMO.as_bytes());
    let report = connectors::import(&drive, "venmo", &src, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let month = read(&drive, "/personal/venmo/@alex-m/transactions/2026-05.md");
    assert!(month.contains("**+25.00 USD** from **Mike Smith** · ⛳ golf · payment"), "{month}");
    assert!(month.contains("**-12.50 USD** to **Sarah Chen** · Dinner 🍕 · payment"), "{month}");
    assert!(month.contains("**-1200.00 USD** to **ZIONS BANCORPORATION, NA 1234** · standard transfer"), "{month}");
    assert!(!month.contains("errors or questions"), "the disclaimer isn't a transaction: {month}");
}

const VENMO_BUSINESS: &str = "\
Transaction ID,Date,Time (UTC),Type,Status,Note,From,To,Amount (total),Amount (tip),Amount (tax),Amount (net),Amount (fee),Tax Rate,Tax Exempt,Funding Source,Destination,Beginning Balance,Ending Balance,Statement Period Venmo Fees,Terminal Location,Year to Date Venmo Fees,Disclaimer
\"\"\"4227540155463193069\"\"\",05/20/2026,23:30:00,Payment,Complete,Cupcakes,Jo Park,Bake Sale Club,+ $18.00,0,0,+ $17.50,$0.50,0,FALSE,(None),Venmo balance,0,0,0,Venmo,0,
";

#[test]
fn venmo_times_are_utc_and_business_statements_read_too() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("venmo");
    write(&src, "business-statement.csv", VENMO_BUSINESS.as_bytes());
    connectors::import(&drive, "venmo", &src, "personal", Some("bake-sale")).unwrap();
    let month = read(&drive, "/personal/venmo/bake-sale/transactions/2026-05.md");
    assert!(month.contains("**+18.00 USD** from **Jo Park** · Cupcakes · payment · fee 0.50 USD"), "{month}");
    // 23:30 UTC on the 20th, shown in this computer's time.
    let local = chrono::NaiveDate::from_ymd_opt(2026, 5, 20)
        .unwrap()
        .and_hms_opt(23, 30, 0)
        .unwrap()
        .and_utc()
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();
    assert!(month.contains(&format!("- {local} · **+18.00 USD**")), "{month}");
}

const PAYPAL_STATEMENT: &str = "\
\"Date\",\"Time\",\"Time Zone\",\"Description\",\"Currency\",\"Gross\",\"Fee\",\"Net\",\"Balance\",\"Transaction ID\",\"From Email Address\",\"Name\",\"Bank Name\",\"Bank Account\",\"Shipping and Handling Amount\",\"Sales Tax\",\"Invoice ID\",\"Reference Txn ID\"
\"5/1/2026\",\"11:53:09\",\"America/Los_Angeles\",\"Mobile Payment\",\"USD\",\"-42.00\",\"0.00\",\"-42.00\",\"958.00\",\"6A750991PP4138816\",\"\",\"Corner Bookshop\",\"\",\"\",\"0.00\",\"0.00\",\"\",\"\"
\"5/14/2026\",\"21:15:11\",\"America/Los_Angeles\",\"General Withdrawal - Bank Account\",\"EUR\",\"-1,058.09\",\"0.00\",\"-1,058.09\",\"-1,057.34\",\"TID1\",\"\",\"\",\"Bank A\",\"6491\",\"0.00\",\"0.00\",\"\",\"\"
\"5/14/2026\",\"21:15:11\",\"America/Los_Angeles\",\"General Currency Conversion\",\"EUR\",\"1,058.09\",\"0.00\",\"1,058.09\",\"0.75\",\"TID2\",\"\",\"\",\"\",\"\",\"0.00\",\"0.00\",\"\",\"TID1\"
";

const PAYPAL_GERMAN: &str = "\
\"Datum\",\"x\"
\"Date\",\"Time\",\"TimeZone\",\"Name\",\"Type\",\"Status\",\"Currency\",\"Gross\",\"Fee\",\"Net\",\"From Email Address\",\"To Email Address\",\"Transaction ID\",\"Item Title\",\"Balance Impact\"
\"13.05.2026\",\"08:00:00\",\"CEST\",\"Anna Schmidt\",\"Payment Received\",\"Completed\",\"EUR\",\"620,00\",\"-9,30\",\"610,70\",\"anna@example.de\",\"alex@example.com\",\"9X1\",\"Used bike\",\"Credit\"
\"13.05.2026\",\"09:00:00\",\"CEST\",\"Shop\",\"General Authorization\",\"Pending\",\"EUR\",\"-5,00\",\"0,00\",\"-5,00\",\"\",\"\",\"9X2\",\"\",\"Memo\"
";

const PAYPAL_SIMPLE: &str = "\u{feff}\"Date\",\"Time\",\"TimeZone\",\"Name\",\"Type\",\"Status\",\"Currency\",\"Amount\",\"Fees\",\"Total\",\"Exchange Rate\",\"Receipt ID\",\"Balance\",\"Transaction ID\",\"Item Title\"
\"15/05/2026\",\"12:51:06\",\"PST\",\"Comité Português para a UNICEF\",\"Express Checkout Payment\",\"Completed\",\"EUR\",\"-100,00\",\"0,00\",\"-100,00\",,\"\",\"-100,00\",\"20D090764X613404W\",\"\"
\"15/05/2026\",\"12:51:06\",\"PST\",\"\",\"General Card Deposit\",\"Completed\",\"GBP\",\"93,41\",\"0,00\",\"93,41\",,\"\",\"93,41\",\"28067640E04115922\",\"\"
\"15/05/2026\",\"12:51:06\",\"PST\",\"\",\"General Currency Conversion\",\"Completed\",\"GBP\",\"-93,41\",\"0,00\",\"-93,41\",1.070585590648533,\"\",\"0,00\",\"3UK18508LX265420R\",\"\"
";

const PAYPAL_GERMAN_DLOG: &[u8] = b"\"Datum\",\"Uhrzeit\",\"Zeitzone\",\"Name\",\"Typ\",\"Status\",\"W\xE4hrung\",\"Brutto\",\"Geb\xFChr\",\"Netto\",\"Transaktionscode\",\"Auswirkung auf Guthaben\"
\"18.05.2026\",\"10:00:00\",\"MESZ\",\"B\xE4ckerei Krause\",\"Handyzahlung\",\"Abgeschlossen\",\"EUR\",\"-7,40\",\"0,00\",\"-7,40\",\"7AB\",\"Soll\"
\"18.05.2026\",\"10:00:00\",\"MESZ\",\"\",\"Bankgutschrift auf PayPal-Konto \",\"Ausstehend\",\"EUR\",\"7,40\",\"0,00\",\"7,40\",\"7AC\",\"Haben\"
";

#[test]
fn paypal_reads_the_simple_download_and_older_german_files() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("paypal");
    write(&src, "paypal-six-month-report.csv", PAYPAL_SIMPLE.as_bytes());
    write(&src, "Download.CSV", PAYPAL_GERMAN_DLOG);
    let report = connectors::import(&drive, "paypal", &src, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let month = read(&drive, "/personal/paypal/me/transactions/2026-05.md");
    assert!(
        month.contains("**-100.00 EUR** to **Comité Português para a UNICEF** · express checkout payment"),
        "{month}"
    );
    assert!(month.contains("**-7.40 EUR** to **Bäckerei Krause** · handyzahlung"), "{month}");
    // The card and bank money that paid for them isn't spending too.
    assert!(!month.contains("93.41") && !month.contains("+7.40"), "{month}");
}

#[test]
fn paypal_reads_both_downloads_and_leaves_conversions_out() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("paypal");
    write(&src, "MSR-202605.CSV", PAYPAL_STATEMENT.as_bytes());
    write(&src, "Download.CSV", PAYPAL_GERMAN.as_bytes());
    let report = connectors::import(&drive, "paypal", &src, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let month = read(&drive, "/personal/paypal/me/transactions/2026-05.md");
    assert!(month.contains("**-42.00 USD** to **Corner Bookshop** · mobile payment"), "{month}");
    assert!(month.contains("**-1058.09 EUR** · general withdrawal - bank account"), "{month}");
    assert!(!month.contains("+1058.09"), "the conversion's other half is left out: {month}");
    assert!(
        month.contains("**+620.00 EUR** from **Anna Schmidt** · Used bike · payment received · fee 9.30 EUR"),
        "{month}"
    );
    assert!(!month.contains("-5.00 EUR"), "authorizations aren't money moving: {month}");
    // Day first in the German file, month first in the American one.
    assert!(month.contains("## Wednesday 13 May") && month.contains("## Friday 1 May"), "{month}");
}

const WISE_STATEMENT: &str = "\
\"TransferWise ID\",Date,\"Date Time\",Amount,Currency,Description,\"Payment Reference\",\"Running Balance\",\"Exchange From\",\"Exchange To\",\"Exchange Rate\",\"Payer Name\",\"Payee Name\",\"Payee Account Number\",Merchant,\"Card Last Four Digits\",\"Card Holder Full Name\",Attachment,Note,\"Total fees\",\"Exchange To Amount\",\"Transaction Type\",\"Transaction Details Type\"
CARD-2001,20-05-2026,\"20-05-2026 14:30:25.123\",-35.50,EUR,\"Card transaction of 150.00 PLN issued by Restaurant New York\",,2000.00,EUR,PLN,4.22535,,,,\"Restaurant New York\",1234,\"Alex Morgan\",,,0.10,150.00,DEBIT,CARD
TRANSFER-2234567890,21-05-2026,\"21-05-2026 11:30:45.678\",500.00,EUR,\"Received money from Jane Doe with reference Freelance payment\",Freelance payment,2500.00,,,,\"Jane Doe\",,,,,,,,0.00,,CREDIT,DEPOSIT
CARD-2001,25-05-2026,\"25-05-2026 09:00:00.000\",35.50,EUR,\"Card transaction refund\",,2035.50,,,,,,,\"Restaurant New York\",1234,\"Alex Morgan\",,,0.00,,CREDIT,CARD
BALANCE-3012848488,26-05-2026,\"26-05-2026 17:22:40.348\",211.27,EUR,\"Converted 200.00 CHF to 211.27 EUR\",,2246.77,CHF,EUR,1.05877,,,,,,,,,0.00,211.27,CREDIT,CONVERSION
";

const WISE_HISTORY: &str = "\
ID,Status,Direction,Created on,Finished on,Source fee amount,Source fee currency,Target fee amount,Target fee currency,Source name,Source amount (after fees),Source currency,Target name,Target amount (after fees),Target currency,Exchange rate,Reference,Batch,Created by,Category,Note
T-1,COMPLETED,OUT,2026-05-22 10:00:00,2026-05-22 10:05:00,1.20,USD,,,Alex Morgan,98.80,USD,Maria Lopez,90.10,EUR,0.912,Concert tickets,,Alex Morgan,,
T-2,CANCELLED,OUT,2026-05-23 10:00:00,,0,USD,,,Alex Morgan,10.00,USD,Nobody,9.10,EUR,0.91,,,Alex Morgan,,
T-3,COMPLETED,NEUTRAL,2026-05-24 10:00:00,2026-05-24 10:00:00,0,USD,,,Alex Morgan,100.00,USD,Alex Morgan,91.00,EUR,0.91,,,Alex Morgan,,
CARD_TRANSACTION-9,REFUNDED,OUT,2026-05-25 10:00:00,2026-05-25 10:00:00,,,,,Alex Morgan,0.00,USD,Hotel,0.00,USD,1.0,,,Alex Morgan,,
TRANSFER-2234567890,COMPLETED,IN,2026-05-21 11:30:45,2026-05-21 11:30:45,0.00,EUR,,,Jane Doe,500.00,EUR,Alex Morgan,500.00,EUR,1.0,Freelance payment,,Alex Morgan,,
";

#[test]
fn wise_reads_statements_and_transfer_history() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("wise");
    write(&src, "statement_12345_EUR_2026-05-01_2026-05-31.csv", WISE_STATEMENT.as_bytes());
    write(&src, "transfer-history.csv", WISE_HISTORY.as_bytes());
    let report = connectors::import(&drive, "wise", &src, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let month = read(&drive, "/personal/wise/me/transactions/2026-05.md");
    assert!(month.contains("**-35.50 EUR** to **Restaurant New York** · card · fee 0.10 EUR"), "{month}");
    assert!(month.contains("**+500.00 EUR** from **Jane Doe** · Freelance payment · deposit"), "{month}");
    assert!(month.contains("**-98.80 USD** to **Maria Lopez** · Concert tickets · transfer · fee 1.20 USD"), "{month}");
    assert!(!month.contains("Nobody") && !month.contains("+100.00") && !month.contains("-100.00"), "{month}");
    // A refund keeps its purchase; conversions and released holds aren't money in or out.
    assert!(month.contains("**+35.50 EUR** from") || month.contains("**+35.50 EUR** ·"), "{month}");
    assert!(month.contains("**-35.50 EUR**"), "{month}");
    assert!(!month.contains("211.27") && !month.contains("Hotel"), "{month}");
    // The same transfer from both exports is filed once.
    assert_eq!(month.matches("+500.00 EUR").count(), 1, "{month}");
}

#[test]
fn a_translated_wise_history_says_what_to_do() {
    let (dir, drive) = new_drive();
    write(
        dir.path(),
        "transaction-history.csv",
        "ID,Status,Richtung,\"Erstellt am\"\nT-1,COMPLETED,OUT,2026-05-22\n".as_bytes(),
    );
    let err =
        connectors::import(&drive, "wise", &dir.path().join("transaction-history.csv"), "personal", None).unwrap_err();
    assert!(err.to_string().contains("set Wise's language to English"), "{err}");
}

const PAY_TRANSACTIONS: &str = "Time,Transaction ID,Description,Product,Payment method,Status,Amount\r
\"May 12, 2026, 9:14\u{202f}AM\",SOP.1234-5678-9012-34567..4,2 TB (Google One),Google One,\"Visa\u{2006}••••\u{2006}1234\",Complete,USD\u{a0}9.99\r
\"May 20, 2026, 9:14\u{202f}AM\",GPA.3333-4444,Some App,Google Play Apps,\"Visa •••• 1234,Mastercard •••• 9876\",Refunded,USD\u{a0}0.00\r
\"May 21, 2026, 9:14\u{202f}PM\",GPA.5555-6666,Other App,Google Play Apps,Visa •••• 1234,Cancelled,USD\u{a0}2.99\r
";

const PAY_SENDS: &str = "\
Time,Transaction ID,Description,Memo,Payment method,Status,Amount
\"May 13, 2026, 6:00\u{202f}PM\",P2P-1,Sent to Priya,Movie tickets,Visa •••• 1234,Completed,USD\u{a0}15.00
\"May 14, 2026, 6:00\u{202f}PM\",P2P-2,Received from Dev,Lunch,,Completed,USD\u{a0}9.00
\"May 15, 2026, 6:00\u{202f}PM\",P2P-3,Request from Dev,Coffee,,Pending,USD\u{a0}4.00
";

const PAY_ACTIVITY: &str = r#"[
  { "header": "Google Pay", "title": "Paid ₹250.00 to Swiggy using Bank Account XXXXXX1234", "time": "2026-05-16T12:00:00.000Z", "products": ["Google Pay"], "details": [{ "name": "Details: Completed" }] },
  { "header": "Google Pay", "title": "Used Google Pay in DoorDash - Food Delivery", "time": "2026-05-18T23:58:30.123Z", "products": ["Google Pay"], "details": [{ "name": "Estimated amount: $20.49" }] },
  { "header": "Google Pay", "title": "Used Google Pay to attempt contactless payment at a place", "time": "2026-05-19T10:00:00Z", "products": ["Google Pay"] },
  { "header": "Google Pay", "title": "Paid ₹99.00 to Zomato", "time": "2026-05-17T12:00:00.000Z", "products": ["Google Pay"], "details": [{ "name": "Details: Failed" }] }
]"#;

#[test]
fn google_pay_comes_in_on_its_own_or_with_a_takeout() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20260601T000000Z-001.zip",
        &[
            ("Takeout/Google Pay/Google transactions/transactions_123.csv", PAY_TRANSACTIONS.as_bytes()),
            (
                "Takeout/Google Pay/Money remittances and requests/Money remittances and requests.csv",
                PAY_SENDS.as_bytes(),
            ),
            ("Takeout/My Activity/Google Pay/My Activity.json", PAY_ACTIVITY.as_bytes()),
            ("Takeout/Profile/Profile.json", br#"{ "emails": [{ "value": "alex@gmail.com", "primary": true }] }"#),
        ],
    );
    let report = connectors::import(&drive, "takeout", &export, "personal", None).unwrap();
    assert!(report.info.iter().any(|i| i.contains("Google Pay")), "{:?}", report.info);
    let month = read(&drive, "/personal/google-pay/alex@gmail.com/transactions/2026-05.md");
    assert!(month.contains("**-9.99 USD** to **Google One** · 2 TB (Google One) · purchase"), "{month}");
    assert!(!month.contains("Some App") && !month.contains("Other App"), "refunded and cancelled: {month}");
    assert!(month.contains("**-20.49 USD** to **DoorDash - Food Delivery** · estimated amount"), "{month}");
    assert!(!month.contains("contactless"), "a tap without an amount: {month}");
    assert!(month.contains("**-15.00 USD** to **Priya** · Movie tickets"), "{month}");
    assert!(month.contains("**+9.00 USD** from **Dev** · Lunch"), "{month}");
    assert!(month.contains("**-250.00 INR** to **Swiggy**"), "{month}");
    assert!(
        !month.contains("Coffee") && !month.contains("Zomato"),
        "requests and failed payments aren't money moving: {month}"
    );

    // On its own, with who most received money from you.
    let (dir2, drive2) = new_drive();
    let alone = zip(
        dir2.path(),
        "pay.zip",
        &[("Takeout/Google Pay/Envois et demandes d_argent/Envois.csv", PAY_SENDS.as_bytes())],
    );
    connectors::import(&drive2, "google-pay", &alone, "personal", Some("alex@gmail.com")).unwrap();
    let opts = TallyOptions {
        path: VPath::parse("/personal/google-pay").unwrap(),
        by: Some(GroupBy::Match),
        pattern: Some(r"(?:to|from) \*\*([^*]+)\*\*".into()),
        regex: true,
        ..Default::default()
    };
    let people = tally::tally(&drive2, &Access::Owner, &opts).unwrap();
    assert_eq!(people.distinct, 2, "{:?}", people.groups);
}

#[test]
fn a_file_from_another_app_is_refused_plainly() {
    let (dir, drive) = new_drive();
    write(dir.path(), "random.csv", b"a,b\n1,2\n");
    for id in ["cash-app", "venmo", "paypal", "wise", "google-pay", "splitwise"] {
        let err = connectors::import(&drive, id, &dir.path().join("random.csv"), "personal", None).unwrap_err();
        assert!(err.to_string().contains("doesn't look like"), "{id}: {err}");
    }
}

const SPLITWISE: &str = "Date,Description,Category,Cost,Currency,Ana Ruiz,Ben Okafor,Cleo Park
,,,,,,,
2026-03-02,Groceries,General,90.00,USD,60.00,-30.00,-30.00
2026-03-02,Coffee,Dining out,6.00,USD,4.00,-2.00,-2.00
2026-03-02,Coffee,Dining out,6.00,USD,4.00,-2.00,-2.00
2026-03-04,Dinner,Dining out,100.00,EUR,-33.33,66.67,-33.34
2026-03-09,Ben O. paid Ana R.,Payment,30.00,USD,-30.00,30.00,0.00
,,,,,,,
2026-10-14,Total balance, , ,USD,38.00,-4.00,-34.00
2026-10-14,Total balance, , ,EUR,-33.33,66.67,-33.34
,,,,,,,
";

const SPLITWISE_DE: &str = "Datum,Beschreibung,Kategorie,Kosten,Währung,Ana Ruiz,Lena Vogel
2026-04-01,Miete,Haushalt,1200.00,EUR,600.00,-600.00
2026-04-03,Lena V. hat Ana R. bezahlt,Zahlung,600.00,EUR,-600.00,600.00
2026-10-14,Gesamtbilanz, , ,EUR,0.00,0.00
";

#[test]
fn splitwise_group_exports_become_expenses_and_balances() {
    let (dir, drive) = new_drive();
    let src = dir.path().join("splitwise");
    write(&src, "trip_to_lisbon_2026-10-14_export.csv", SPLITWISE.as_bytes());
    write(&src, "wg_berlin_2026-10-14_export.csv", SPLITWISE_DE.as_bytes());
    let report = connectors::import(&drive, "splitwise", &src, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let march = read(&drive, "/personal/splitwise/me/trip to lisbon/2026-03.md");
    assert!(
        march.contains("**Groceries** · 90.00 USD · General · Ana Ruiz +60.00 · Ben Okafor -30.00 · Cleo Park -30.00"),
        "{march}"
    );
    assert_eq!(march.matches("**Coffee**").count(), 2, "two coffees are two expenses: {march}");
    assert!(march.contains("**Dinner** · 100.00 EUR · Dining out · Ana Ruiz -33.33 · Ben Okafor +66.67"), "{march}");
    assert!(
        march.contains("**Ben O. paid Ana R.** · 30.00 USD · settle-up · Ana Ruiz -30.00 · Ben Okafor +30.00"),
        "{march}"
    );
    assert!(!march.contains("Total balance"), "{march}");
    let balances = read(&drive, "/personal/splitwise/me/trip to lisbon/Balances.md");
    assert!(
        balances.contains("## USD")
            && balances.contains("- **Ana Ruiz** +38.00 USD")
            && balances.contains("- **Cleo Park** -34.00 USD"),
        "{balances}"
    );
    // A German account's export reads the same.
    let april = read(&drive, "/personal/splitwise/me/wg berlin/2026-04.md");
    assert!(april.contains("**Miete** · 1200.00 EUR · Haushalt · Ana Ruiz +600.00 · Lena Vogel -600.00"), "{april}");
    assert!(april.contains("· settle-up ·"), "{april}");
    // Importing again files nothing twice.
    connectors::import(&drive, "splitwise", &src, "personal", None).unwrap();
    assert_eq!(read(&drive, "/personal/splitwise/me/trip to lisbon/2026-03.md"), march);
}
