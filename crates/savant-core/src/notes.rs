//! Notes and files AI apps add to the drive — the one way anything other than an import writes to
//! it. An app may only add new files under the one place its owner gave it (`savant client notes`,
//! or the vault picked in the app): Markdown notes, and files it made or was given (a PDF, a
//! picture, a spreadsheet). Inside that place the app picks the folder; without one, a note goes in
//! a dated folder. It can never change, move or delete anything, so even an app tricked by
//! something it read can't touch the originals; at worst it adds a file.
//!
//! ```text
//! /mcp-data/preferences/Favourite toy.md      (the app chose "preferences")
//! /personal/notes/chatgpt/2026/10/14 Trip ideas.md
//! ```

use std::fs;
use std::io::Write;

use crate::{Access, Drive, Error, Result, VPath, frontmatter, live, naming};

const MAX_TITLE_CHARS: usize = 120;

/// Where AI app `client` may add notes and files: the folder set with `savant client notes` first,
/// then the vaults it may write to. Nothing is written: this is for checking before anything is
/// sent.
pub fn places(drive: &Drive, client: &str) -> Result<Vec<VPath>> {
    let config = drive.config()?;
    let def = config.client(client).ok_or_else(|| Error::UnknownClient(client.to_owned()))?;
    // Only where it may read too: a revoke, a deny or a vault switched off stops writes as well.
    let access = Access::for_client(&config, client)?;
    let readable = |p: &VPath| def.revoked_allow.is_none() && access.can_read(p);
    let places: Vec<VPath> = def.notes.iter().chain(&def.write).map(|p| VPath::parse(p)).collect::<Result<Vec<_>>>()?;
    let places: Vec<VPath> = places.into_iter().filter(readable).collect();
    if places.is_empty() {
        return Err(Error::NotAllowed(format!(
            "{} can't add notes or files to this drive. Its owner can give it read and write access to a vault in Savant, or run `savant client notes {} /personal/notes/{}`.",
            def.name, def.id, def.id
        )));
    }
    if let Some(place) = places.iter().find(|p| p.is_root() || config.vault(&p.parts()[0]).is_none()) {
        return Err(Error::NotAllowed(format!("{}'s place for notes, {place}, isn't inside a vault", def.name)));
    }
    Ok(places)
}

/// Where an app's new file goes, and whether its name starts with the day: the folder the app
/// chose (a full path inside one of its `places`, or a path inside the first), or today's folder
/// in the first (`<place>/YYYY/MM`). Made if it isn't there.
fn destination(
    drive: &Drive,
    client: &str,
    places: &[VPath],
    chosen: Option<&str>,
    now: &chrono::DateTime<chrono::Local>,
) -> Result<(VPath, bool)> {
    drive.ensure_open()?;
    let chosen = chosen.unwrap_or_default().trim();
    let all: Vec<String> = places.iter().map(ToString::to_string).collect();
    let not_here = || Error::NotAllowed(format!("{chosen} isn't a place this app may add to: {}", all.join(", ")));
    let parts: Vec<&str> = chosen.split(['/', '\\']).map(str::trim).filter(|p| !p.is_empty()).collect();
    let (place, rest) = if chosen.starts_with(['/', '\\']) {
        let inside = |p: &&VPath| p.parts().len() <= parts.len() && p.parts().iter().zip(&parts).all(|(a, b)| a == b);
        let Some(place) = places.iter().find(inside) else {
            return Err(not_here());
        };
        (place, &parts[place.parts().len()..])
    } else {
        (&places[0], &parts[..])
    };
    let (day, dated) = if rest.is_empty() {
        (place.join(&now.format("%Y").to_string())?.join(&now.format("%m").to_string())?, true)
    } else {
        // Plain folder names only: nothing hidden, nothing that climbs out.
        if rest.len() > 8 || rest.iter().any(|p| p.starts_with('.')) {
            return Err(Error::NotAllowed(format!("{chosen:?} isn't a folder that can be used")));
        }
        let mut at = place.clone();
        for part in rest {
            at = at.join(&naming::sanitize(part, 80))?;
        }
        (at, false)
    };
    // Not into what's hidden from it (a deny, Excluded from AI): refused like a place it may not
    // add to. It can learn that a name it guessed is off-limits, never what's in it.
    let access = Access::for_client(&drive.config()?, client)?;
    if !access.can_read_in(drive, &day) {
        return Err(not_here());
    }
    // Checked as the names really on disk too: another spelling the disk takes for a hidden
    // folder's name must lead nowhere.
    if let Some(real) = crate::tools::resolve(drive, &day)
        && real != day
        && !access.can_read_in(drive, &real)
    {
        return Err(not_here());
    }
    // An account or folder read live belongs to where it's read from: nothing is written into one.
    if live::mount_of(drive, &day).is_some() {
        return Err(Error::NotAllowed(format!("{day} is read live, so nothing can be added there")));
    }
    // Every folder on the way must be a real one: a link could lead outside the drive.
    let mut on_the_way = drive.root().to_path_buf();
    for part in day.parts() {
        on_the_way.push(part);
        match fs::symlink_metadata(&on_the_way) {
            Ok(meta) if !meta.is_dir() => {
                return Err(Error::NotAllowed(format!("{day} isn't a plain folder, so nothing can be added there")));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    fs::create_dir_all(drive.os_path(&day))?;
    // Each folder on the way is really there by that name, not merged into one the disk takes it
    // for (a name only the disk sees as the same, like a Windows short name).
    if crate::tools::resolve(drive, &day).is_none() {
        return Err(not_here());
    }
    Ok((day, dated))
}

/// Writes `bytes` as a new file in `day`, named `<stem><ext>`, or `<stem> (2)<ext>` and so on when
/// that's taken: an existing file is never opened, let alone replaced. Names hidden from `client`
/// are passed over whether or not something is there: where a file lands never shows whether a
/// hidden file exists (only, at most, that the name is off-limits).
fn write_new(drive: &Drive, client: &str, day: &VPath, stem: &str, ext: &str, bytes: &[u8]) -> Result<VPath> {
    let access = Access::for_client(&drive.config()?, client)?;
    for n in 1..=100 {
        let name = if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") };
        let path = day.join(&name)?;
        if !access.can_read_in(drive, &path) {
            continue;
        }
        match fs::OpenOptions::new().write(true).create_new(true).open(drive.os_path(&path)) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                file.sync_all()?;
                return Ok(path);
            }
            // Taken: the next number. Unless what's there goes by another name the disk takes for
            // this one: refused, so no other spelling can probe what's there.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if crate::tools::listed_name(&drive.os_path(day), &name).is_none() {
                    return Err(Error::NotAllowed(format!("{name:?} can't be used as a file name here")));
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::NotAllowed(format!("too many files called {stem:?} today")))
}

/// Adds a note from AI app `client` and returns where it went. Never replaces anything: a second
/// note with the same title the same day gets a number.
pub fn add_note(drive: &Drive, client: &str, title: &str, text: &str, folder: Option<&str>) -> Result<VPath> {
    let places = places(drive, client)?;
    let config = drive.config()?;
    let def = config.client(client).ok_or_else(|| Error::UnknownClient(client.to_owned()))?;
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(MAX_TITLE_CHARS).collect();
    let title = if title.is_empty() { "Note".to_owned() } else { title };

    let now = chrono::Local::now();
    let (day, dated) = destination(drive, client, &places, folder, &now)?;
    let base = naming::sanitize(&if dated { format!("{} {title}", now.format("%d")) } else { title.clone() }, 140);
    let body = format!(
        "{}\n# {title}\n\n{}\n",
        frontmatter::render(&[
            ("from", def.name.clone().into()),
            ("app", def.id.clone().into()),
            ("added", now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false).into()),
            ("title", title.clone().into()),
        ]),
        text.trim_end()
    );
    write_new(drive, client, &day, &base, ".md", body.as_bytes())
}

/// Adds a file from AI app `client` — one it made or was given, of any kind — and returns where it
/// went: the folder it chose, or `<folder>/YYYY/MM/DD <name>`, with a number when that's taken. A file that plainly isn't
/// what its name says (a "PDF" that isn't one) is refused, so a garbled upload isn't kept as if
/// it were the document.
pub fn add_file(drive: &Drive, client: &str, name: &str, bytes: &[u8], folder: Option<&str>) -> Result<VPath> {
    let places = places(drive, client)?;
    let name = file_name(name)?;
    check_content(&name, bytes)?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (name.clone(), String::new()),
    };
    let now = chrono::Local::now();
    let (day, dated) = destination(drive, client, &places, folder, &now)?;
    let stem = if dated { format!("{} {stem}", now.format("%d")) } else { stem };
    let stem = naming::sanitize(&stem, 140usize.saturating_sub(ext.len()));
    let path = write_new(drive, client, &day, &stem, &ext, bytes)?;
    // Readable at once, like an imported file: its text extracted (a PDF's, a Word file's), and a
    // photo indexed for photo search when that's on. The file is kept even if that fails.
    let mut report = crate::ingest::Report::default();
    let _ = crate::ingest::index_text(drive, &path, &mut report);
    Ok(path)
}

/// A file's name as an AI app gives it, made safe: no folders, no hidden files, one line.
fn file_name(name: &str) -> Result<String> {
    // Only the last part of a path ("/mnt/data/resume.pdf" is "resume.pdf").
    let last = name.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    let last = last.trim_start_matches('.').trim();
    if last.is_empty() {
        return Err(Error::Import(format!(
            "{name:?} isn't a usable file name: give one with its extension, like \"Resume.pdf\""
        )));
    }
    Ok(naming::sanitize(last, 140))
}

/// Refuses an empty file, and one whose start plainly isn't what its extension says.
fn check_content(name: &str, bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Err(Error::Import(format!("{name} is empty, so it wasn't saved")));
    }
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let starts = |magic: &[u8]| bytes.starts_with(magic);
    let (kind, ok) = match ext.as_str() {
        // A PDF may have a little before its header.
        "pdf" => ("a PDF", bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-")),
        "png" => ("a PNG picture", starts(b"\x89PNG\r\n\x1a\n")),
        "jpg" | "jpeg" => ("a JPEG picture", starts(&[0xFF, 0xD8, 0xFF])),
        "gif" => ("a GIF picture", starts(b"GIF87a") || starts(b"GIF89a")),
        "webp" => ("a WebP picture", starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP")),
        "zip" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" | "epub" | "pages" | "numbers" | "key" => {
            ("that kind of file", starts(b"PK\x03\x04") || starts(b"PK\x05\x06"))
        }
        _ => return Ok(()),
    };
    if ok {
        Ok(())
    } else {
        Err(Error::Import(format!(
            "{name} isn't {kind}: its content doesn't start the way one does, so it may have been garbled on the way. Nothing was saved."
        )))
    }
}
