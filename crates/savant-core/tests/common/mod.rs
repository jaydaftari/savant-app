#![allow(dead_code, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use savant_core::{Access, ClientDef, Drive, VPath};
use tempfile::TempDir;

/// A drive with the Work and Startup vaults the tests file things in, besides Personal.
pub fn new_drive() -> (TempDir, Drive) {
    let dir = tempfile::tempdir().unwrap();
    let drive = Drive::init(&dir.path().join("Savant")).unwrap();
    drive.add_vault("Work").unwrap();
    drive.add_vault("Startup").unwrap();
    (dir, drive)
}

pub fn p(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}

pub fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// Registers an AI app with the given folders and returns its access.
pub fn app(drive: &Drive, id: &str, allow: &[&str], deny: &[&str]) -> Access {
    let mut config = drive.config().unwrap();
    config.clients.retain(|c| c.id != id);
    config.clients.push(ClientDef {
        id: id.into(),
        name: id.into(),
        allow: allow.iter().map(|s| (*s).to_owned()).collect(),
        deny: deny.iter().map(|s| (*s).to_owned()).collect(),
        ..Default::default()
    });
    drive.save_config(&config).unwrap();
    Access::for_client(&drive.config().unwrap(), id).unwrap()
}

/// A minimal one-page PDF whose page shows `text` in Helvetica.
pub fn pdf_with_text(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
    );
    out
}

/// Writes a .zip at `dir/name` holding `files` (path in the zip, contents) and returns its path.
pub fn zip(dir: &Path, name: &str, files: &[(&str, &[u8])]) -> std::path::PathBuf {
    use std::io::Write;
    let path = dir.join(name);
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    for (entry, body) in files {
        zip.start_file(*entry, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap();
    path
}

/// The text of a file in the drive.
pub fn read(drive: &Drive, path: &str) -> String {
    fs::read_to_string(drive.os_path(&p(path))).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Every file under a folder of the drive, as drive paths, sorted.
pub fn files_under(drive: &Drive, folder: &str) -> Vec<String> {
    let opts = savant_core::tools::FindOptions { path: p(folder), ..Default::default() };
    let mut out: Vec<String> = savant_core::tools::find(drive, &Access::Owner, &opts)
        .unwrap()
        .entries
        .into_iter()
        .filter(|e| e.kind == savant_core::tools::Kind::File)
        .map(|e| e.path.to_string())
        .collect();
    out.sort();
    out
}
