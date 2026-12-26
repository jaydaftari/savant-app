//! Apple's on-device engines, for Savant on macOS: Vision reads the text in pictures and scanned
//! PDFs, ImageIO turns any photo macOS can open (HEIC, RAW…) into a JPEG an AI app can look at,
//! and Speech writes down what's said in recordings. Nothing leaves the Mac.
//!
//! This is the one crate allowed `unsafe`, to call Apple's frameworks; every unsafe block says why
//! it's sound. On other systems each function says it isn't available.

use std::path::Path;
use std::time::Duration;

#[cfg(target_os = "macos")]
mod mac;

/// Whether these engines exist on this computer.
pub const AVAILABLE: bool = cfg!(target_os = "macos");

#[cfg(not(target_os = "macos"))]
const UNAVAILABLE: &str = "this needs macOS";

/// The text in a picture (any format macOS opens: JPEG, PNG, HEIC, TIFF…), a line per line of
/// text, in reading order. Empty when there's none.
pub fn picture_text(bytes: &[u8]) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    return mac::picture_text(bytes);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        Err(UNAVAILABLE.into())
    }
}

/// The text of a PDF's pages read as pictures (for scans, which have no text inside), at most
/// `max_pages` of them, a blank line between pages.
pub fn pdf_page_text(pdf: &[u8], max_pages: usize) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    return mac::pdf_page_text(pdf, max_pages);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (pdf, max_pages);
        Err(UNAVAILABLE.into())
    }
}

/// A JPEG of the picture at `path`, turned the right way up and at most `max_side` pixels on its
/// longest side.
pub fn jpeg(path: &Path, max_side: u32) -> Result<Vec<u8>, String> {
    #[cfg(target_os = "macos")]
    return mac::jpeg(path, max_side);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_side);
        Err(UNAVAILABLE.into())
    }
}

/// Whether the user let Savant use speech recognition (System Settings → Privacy & Security →
/// Speech Recognition). Only the desktop app can ask.
pub fn speech_allowed() -> bool {
    #[cfg(target_os = "macos")]
    return mac::speech_allowed();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Whether the user hasn't been asked yet about speech recognition (macOS asks only once: after a
/// no, only System Settings can change it).
pub fn speech_undecided() -> bool {
    #[cfg(target_os = "macos")]
    return mac::speech_undecided();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Asks the user (once; macOS remembers the answer) to let Savant use speech recognition, and
/// waits up to `timeout` for the answer. Only an app whose Info.plist explains why
/// (`NSSpeechRecognitionUsageDescription`) may ask: macOS stops any other program that does.
pub fn ask_speech_permission(timeout: Duration) -> bool {
    #[cfg(target_os = "macos")]
    return mac::ask_speech_permission(timeout);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = timeout;
        false
    }
}

/// What's said in the recording at `path` (audio, or a video's sound), recognised on this Mac only.
/// `None` when speech recognition isn't allowed or can't run on this Mac without a server.
pub fn transcript(path: &Path, timeout: Duration) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    return mac::transcript(path, timeout);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, timeout);
        Ok(None)
    }
}
