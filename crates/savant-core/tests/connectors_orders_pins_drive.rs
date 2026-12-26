#![allow(clippy::unwrap_used)]

//! DoorDash, Pinterest and Google Drive from Takeout, end to end, with made-up data in the shapes
//! the real exports use.

mod common;

use common::{files_under, new_drive, read, zip};
use savant_core::connectors;
use savant_core::tools::{self, GrepOptions};
use savant_core::{Access, VPath};

const ORDERS: &str = "\u{feff}ITEM,CATEGORY,STORE_NAME,UNIT_PRICE,QUANTITY,SUBTOTAL,CREATED_AT,DELIVERY_TIME,DELIVERY_ADDRESS
Crunchwrap Supreme,Specialties,Taco Bell,5.49,2,10.98,2026-05-12 02:31:12.402000000,2026-05-12 03:06:40.939000000,\"123 Main St, Springfield, IL 62701, USA\"
Baja Blast,Drinks,Taco Bell,2.79,1,2.79,2026-05-12 02:31:12.402000000,2026-05-12 03:06:40.939000000,\"123 Main St, Springfield, IL 62701, USA\"
Pad Thai,Noodles,Thai Basil,14.50,1,14.50,2026-05-20 23:10:00.000000000,,\"123 Main St, Springfield, IL 62701, USA\"
";

#[test]
fn doordash_items_become_orders() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "data_archive.zip",
        &[
            ("consumer_order_details.csv", ORDERS.as_bytes()),
            ("consumer_profile_details.csv", b"FIRST_NAME,LAST_NAME,EMAIL\nAlex,Morgan,alex@example.com\n"),
        ],
    );
    let report = connectors::import(&drive, "doordash", &export, "personal", None).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(files_under(&drive, "/personal/doordash"), ["/personal/doordash/alex@example.com/orders/2026-05.md"]);
    let month = read(&drive, "/personal/doordash/alex@example.com/orders/2026-05.md");
    assert!(
        month.contains("**Taco Bell** · 13.77 USD in items · 2× Crunchwrap Supreme, 1× Baja Blast · delivered "),
        "{month}"
    );
    assert!(month.contains("to 123 Main St, Springfield, IL 62701, USA"), "{month}");
    assert!(month.contains("**Thai Basil** · 14.50 USD in items · 1× Pad Thai"), "{month}");
    assert_eq!(month.matches("**Taco Bell**").count(), 1, "one order, not one line per item: {month}");
}

const PIN_PAGE: &str = r#"<!DOCTYPE html><html><head><title>Subject Access Request Data</title></head><body>
<h1>Pins</h1>
<h2>Pin</h2><p>Title: Lisbon tile patterns</p><p>Board: Trip ideas</p>
<p>Link: <a href="https://www.pinterest.com/pin/123456789012/">https://www.pinterest.com/pin/123456789012/</a></p>
<p>Board link: <a href="https://www.pinterest.com/alexm/trip-ideas/">trip-ideas</a></p>
</body></html>"#;

const SEARCH_PAGE: &str = r#"<html><head><title>Subject Access Request Data</title></head><body>
<h1>Search history</h1><p>Query: tiny house plans</p><p>No data</p></body></html>"#;

#[test]
fn pinterest_pages_become_searchable_sections() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "pinterest.zip",
        &[
            ("pinterest/pins/0001.html", PIN_PAGE.as_bytes()),
            ("pinterest/search_history/0001.html", SEARCH_PAGE.as_bytes()),
            ("pinterest/notes.txt", b"not a page"),
        ],
    );
    connectors::import(&drive, "pinterest", &export, "personal", None).unwrap();
    assert_eq!(
        files_under(&drive, "/personal/pinterest"),
        ["/personal/pinterest/me/Pins.md", "/personal/pinterest/me/Search history.md"]
    );
    let pins = read(&drive, "/personal/pinterest/me/Pins.md");
    assert!(pins.contains("Lisbon tile patterns") && pins.contains("Trip ideas"), "{pins}");
    assert!(pins.contains("## Pins\n\n- https://www.pinterest.com/pin/123456789012/"), "{pins}");
    assert!(pins.contains("## Boards\n\n- https://www.pinterest.com/alexm/trip-ideas/"), "{pins}");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("tiny house")).unwrap();
    assert_eq!(found.files_matched, 1);
}

#[test]
fn drive_from_takeout_keeps_folders_dates_and_comments() {
    let (dir, drive) = new_drive();
    let export = zip(
        dir.path(),
        "takeout-20261003T045601Z-1-001.zip",
        &[
            ("Takeout/Drive/Projects/Plan.txt", b"Launch the beta in October."),
            (
                "Takeout/Drive/Projects/Plan.txt-info.json",
                br#"{"starred":true,"content_last_modified":"2026-03-04T10:00:00Z","created":"2026-03-01T09:00:00.556Z","title":"Plan.txt","mime_type":"text/plain"}"#,
            ),
            ("Takeout/Drive/Projects/Plan.txt-comments.html", b"<html><body><p>Sarah: can we move it to September?</p></body></html>"),
            ("Takeout/Drive/Projects-info.json", br#"{"title":"Projects","mime_type":"application/vnd.google-apps.folder"}"#),
            ("Takeout/Drive/Workspaces.json", b"{}"),
            ("Takeout/archive_browser.html", b"<html></html>"),
        ],
    );
    let report = connectors::import(&drive, "google-drive", &export, "personal", Some("alex@gmail.com")).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(
        files_under(&drive, "/personal/drive"),
        [
            "/personal/drive/alex@gmail.com/Projects/Plan.txt",
            "/personal/drive/alex@gmail.com/Projects/Plan.txt-comments.html"
        ]
    );
    let stat =
        tools::stat(&drive, &Access::Owner, &VPath::parse("/personal/drive/alex@gmail.com/Projects/Plan.txt").unwrap())
            .unwrap();
    assert!(stat.modified.unwrap().starts_with("2026-03-04"), "the date Drive says it last changed");
    let found = tools::grep(&drive, &Access::Owner, &GrepOptions::new("September")).unwrap();
    assert_eq!(found.files_matched, 1, "comments are searchable");
    // Again: nothing new.
    let again = connectors::import(&drive, "google-drive", &export, "personal", Some("alex@gmail.com")).unwrap();
    assert_eq!(again.added + again.updated, 0, "{again:?}");
}

#[test]
fn something_else_is_refused_plainly() {
    let (dir, drive) = new_drive();
    let export = zip(dir.path(), "other.zip", &[("random.csv", b"a,b\n1,2\n")]);
    for id in ["doordash", "pinterest", "google-drive"] {
        let err = connectors::import(&drive, id, &export, "personal", None).unwrap_err();
        assert!(err.to_string().contains("doesn't look like"), "{id}: {err}");
    }
}
