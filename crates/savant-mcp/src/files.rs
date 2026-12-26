//! Files AI apps add to the drive ([`savant_core::notes::add_file`]), and the ways they get here.
//! An MCP call carries only text, so a file comes one of four ways:
//!
//! - as text (a Markdown, CSV, LaTeX or code file), or base64 (a small file of any kind), in the call;
//! - as a file the user attached in ChatGPT, which ChatGPT hands over as a short-lived download link
//!   ([`download`]);
//! - uploaded afterwards to a one-time link ([`upload_link`]): for a file an AI made in its code
//!   sandbox (Claude's), which can run `curl` but can't put a big file in a call. The link works
//!   once, for [`UPLOAD_LINK_LIFE`], and only for the app that asked for it, into its own folder.
//!
//! Links are kept as small files in the drive (`.savant/uploads/<token>.json`), not in memory, so
//! a link handed out by one Savant is honoured by another: Claude Desktop runs its own `savant mcp`,
//! while uploads arrive at the app, which serves the web address ([`web_address`]).

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use savant_core::Drive;
use serde::{Deserialize, Serialize};
use url::Url;

/// How long an upload link works.
pub const UPLOAD_LINK_LIFE: Duration = Duration::from_secs(15 * 60);

/// The biggest file taken over the network (the same as any request to Savant's web server).
pub const MAX_FILE_BYTES: usize = crate::http::MAX_BODY;

#[derive(Serialize, Deserialize)]
struct Pending {
    client: String,
    name: String,
    /// The folder the app asked for, if any.
    #[serde(default)]
    folder: Option<String>,
    /// When the link was made, in seconds since 1970.
    made: u64,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

fn uploads_dir(drive: &Drive) -> PathBuf {
    drive.root().join(".savant").join("uploads")
}

/// A token as upload links carry it (`svu_` and 64 hex digits), so nothing else names a file.
fn valid_token(token: &str) -> bool {
    token.strip_prefix("svu_").is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A one-time upload link for `client` to send a file called `name`: `<base>/upload/<token>`.
pub fn upload_link(
    drive: &Drive,
    base: &str,
    client: &str,
    name: &str,
    folder: Option<&str>,
) -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let token = format!("svu_{token}");
    let dir = uploads_dir(drive);
    std::fs::create_dir_all(&dir)?;
    // Links nobody used go when they expire.
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let stale = std::fs::read(entry.path())
                .ok()
                .and_then(|data| serde_json::from_slice::<Pending>(&data).ok())
                .is_none_or(|p| now().saturating_sub(p.made) >= UPLOAD_LINK_LIFE.as_secs());
            if stale {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let pending =
        Pending { client: client.to_owned(), name: name.to_owned(), folder: folder.map(str::to_owned), made: now() };
    let json = serde_json::to_vec(&pending).map_err(std::io::Error::other)?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join(format!("{token}.json")))?;
    std::io::Write::write_all(&mut file, &json)?;
    Ok(format!("{}/upload/{token}", base.trim_end_matches('/')))
}

/// What an upload link was made for (app, file name, folder asked for), if it's still good. A link
/// works once: whoever removes its file first gets it.
pub(crate) fn take_upload(drive: &Drive, token: &str) -> Option<(String, String, Option<String>)> {
    if !valid_token(token) {
        return None;
    }
    let path = uploads_dir(drive).join(format!("{token}.json"));
    let data = std::fs::read(&path).ok()?;
    std::fs::remove_file(&path).ok()?;
    let p: Pending = serde_json::from_slice(&data).ok()?;
    (now().saturating_sub(p.made) < UPLOAD_LINK_LIFE.as_secs()).then_some((p.client, p.name, p.folder))
}

fn web_file(drive: &Drive) -> PathBuf {
    drive.root().join(".savant").join("web.json")
}

/// The public address web access is open at (`https://…`), while the app has it open: for a
/// Savant reached another way (Claude Desktop's `savant mcp`) to make upload links with.
pub fn web_address(drive: &Drive) -> Option<String> {
    let data = std::fs::read(web_file(drive)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&data).ok()?;
    value["url"].as_str().filter(|u| u.starts_with("https://")).map(str::to_owned)
}

/// Records (or, with `None`, forgets) the address web access is open at.
pub(crate) fn set_web_address(drive: &Drive, url: Option<&str>) {
    let path = web_file(drive);
    match url {
        Some(url) => {
            let _ = std::fs::write(&path, serde_json::json!({ "url": url }).to_string());
        }
        None => {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Where this server is reached from, as the caller sees it (`https://<tunnel address>`), from the
/// request that came in: its Host, and the scheme a tunnel says it used.
pub(crate) fn base_url(headers: &http::HeaderMap) -> Option<String> {
    let host = headers.get(http::header::HOST)?.to_str().ok()?.trim();
    if host.is_empty() || host.contains(['/', ' ', '@']) {
        return None;
    }
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .filter(|p| matches!(*p, "https" | "http"))
        .unwrap_or("http");
    Some(format!("{scheme}://{host}"))
}

/// Base64 as an AI app sends it: standard or URL-safe, with or without padding, line breaks, or a
/// `data:…;base64,` prefix.
pub fn decode_base64(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let text = text.trim();
    let text = match text.strip_prefix("data:") {
        Some(rest) => rest.split_once(',').map(|(_, data)| data).unwrap_or(rest),
        None => text,
    };
    let clean: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let clean = clean.trim_end_matches('=');
    STANDARD_NO_PAD
        .decode(clean)
        .or_else(|_| URL_SAFE_NO_PAD.decode(clean))
        .map_err(|e| format!("the base64 content couldn't be read ({e}); nothing was saved"))
}

/// Downloads a file the user attached in the chat, from the link the AI app gave. Only from the
/// public internet over HTTPS: never from this computer or its local network, whatever the link says.
pub async fn download(link: &str) -> Result<Vec<u8>, String> {
    let url = Url::parse(link.trim()).map_err(|_| "the attached file's link isn't a web address".to_owned())?;
    check_public(&url).await?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if !looks_public(attempt.url()) {
                attempt.error("redirected somewhere private")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client.get(url).send().await.map_err(|e| format!("couldn't download the attached file: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "couldn't download the attached file (the link answered {}); it may have expired",
            response.status()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| format!("the download broke off: {e}"))? {
        if bytes.len() + chunk.len() > MAX_FILE_BYTES {
            return Err("the attached file is too big (at most 256 MB)".to_owned());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// HTTPS, and a host that isn't this computer or a private address (as written: see [`check_public`]
/// for where it actually leads).
fn looks_public(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d.contains('.') && d != "localhost" && !d.ends_with(".localhost") && !d.ends_with(".local")
        }
        Some(url::Host::Ipv4(ip)) => public_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => public_ip(IpAddr::V6(ip)),
        None => false,
    }
}

/// [`looks_public`], and every address the host name leads to is public too.
async fn check_public(url: &Url) -> Result<(), String> {
    if !looks_public(url) {
        return Err("the attached file's link must be a public https:// address".to_owned());
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']).to_owned();
    let addrs = tokio::net::lookup_host((host.as_str(), url.port_or_known_default().unwrap_or(443)))
        .await
        .map_err(|e| format!("couldn't look up {host}: {e}"))?;
    for addr in addrs {
        if !public_ip(addr.ip()) {
            return Err("the attached file's link leads to a private address".to_owned());
        }
    }
    Ok(())
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // shared address space (carrier NAT)
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80) // link-local
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive() -> (tempfile::TempDir, Drive) {
        let dir = tempfile::tempdir().expect("temp dir");
        let drive = Drive::init(&dir.path().join("Savant")).expect("drive");
        (dir, drive)
    }

    #[test]
    fn an_upload_link_works_once_for_the_app_that_asked() {
        let (_dir, drive) = drive();
        let link =
            upload_link(&drive, "https://a.ngrok-free.dev/", "claude", "Resume.pdf", Some("/work/cv")).expect("link");
        assert!(link.starts_with("https://a.ngrok-free.dev/upload/svu_"), "{link}");
        let token = link.rsplit('/').next().unwrap_or_default();
        assert_eq!(
            take_upload(&drive, token),
            Some(("claude".to_owned(), "Resume.pdf".to_owned(), Some("/work/cv".to_owned())))
        );
        assert_eq!(take_upload(&drive, token), None, "only once");
        assert_eq!(take_upload(&drive, "svu_made_up"), None);
        assert_eq!(take_upload(&drive, "../config"), None, "a token never names another file");
    }

    #[test]
    fn the_web_address_is_shared_while_web_access_is_open() {
        let (_dir, drive) = drive();
        assert_eq!(web_address(&drive), None);
        set_web_address(&drive, Some("https://a.ngrok-free.dev"));
        assert_eq!(web_address(&drive).as_deref(), Some("https://a.ngrok-free.dev"));
        set_web_address(&drive, None);
        assert_eq!(web_address(&drive), None);
    }

    #[test]
    fn base64_comes_in_many_shapes() {
        for text in ["JVBERi0=", "JVBERi0", "data:application/pdf;base64,JVBERi0=", "JVBE\nRi0="] {
            assert_eq!(decode_base64(text).ok().as_deref(), Some(&b"%PDF-"[..]), "{text}");
        }
        assert!(decode_base64("not base64 at all!").is_err());
    }

    #[test]
    fn attached_files_come_only_from_the_public_internet() {
        let ok = |s: &str| Url::parse(s).is_ok_and(|u| looks_public(&u));
        assert!(ok("https://files.oaiusercontent.com/file-abc?se=1"));
        for private in [
            "http://files.oaiusercontent.com/x",
            "https://localhost/x",
            "https://127.0.0.1/x",
            "https://10.0.0.5/x",
            "https://192.168.1.1/x",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/x",
            "https://[fd00::1]/x",
            "https://router.local/x",
            "file:///etc/passwd",
        ] {
            assert!(!ok(private), "{private}");
        }
    }

    #[test]
    fn the_base_address_is_the_one_the_caller_used() {
        let mut headers = http::HeaderMap::new();
        headers.insert(http::header::HOST, http::HeaderValue::from_static("a.ngrok-free.dev"));
        headers.insert("x-forwarded-proto", http::HeaderValue::from_static("https"));
        assert_eq!(base_url(&headers).as_deref(), Some("https://a.ngrok-free.dev"));
        headers.remove("x-forwarded-proto");
        headers.insert(http::header::HOST, http::HeaderValue::from_static("127.0.0.1:43822"));
        assert_eq!(base_url(&headers).as_deref(), Some("http://127.0.0.1:43822"));
    }
}
