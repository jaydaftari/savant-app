//! The text of an RTF document (TextEdit, WordPad, older Word): the words without the formatting
//! codes, font and color tables, pictures and other hidden parts.

use encoding_rs::Encoding;

/// Parts of a document that aren't its text.
const HIDDEN: &[&str] = &[
    "fonttbl",
    "colortbl",
    "stylesheet",
    "info",
    "pict",
    "object",
    "fldinst",
    "themedata",
    "colorschememapping",
    "datastore",
    "latentstyles",
    "listtable",
    "listoverridetable",
    "rsidtbl",
    "generator",
    "xmlnstbl",
    "filetbl",
    "revtbl",
    "pgdsctbl",
    "bkmkstart",
    "bkmkend",
    "nonshppict",
    "shpinst",
    "expandedcolortbl",
];

/// The most text one document gives.
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

struct Group {
    hidden: bool,
    /// Characters to skip after a `\u` character (the stand-in for readers without Unicode).
    skip_after_unicode: usize,
}

pub(super) fn text(bytes: &[u8]) -> String {
    let mut out = String::new();
    // Bytes written as \'hh, decoded together (a Japanese character takes two).
    let mut pending: Vec<u8> = Vec::new();
    let mut encoding: &'static Encoding = encoding_rs::WINDOWS_1252;
    let mut groups = vec![Group { hidden: false, skip_after_unicode: 1 }];
    let mut skip = 0usize;
    let mut i = 0;

    let flush = |pending: &mut Vec<u8>, out: &mut String, encoding: &'static Encoding| {
        if !pending.is_empty() {
            out.push_str(&encoding.decode_without_bom_handling(pending).0);
            pending.clear();
        }
    };

    while i < bytes.len() && out.len() < MAX_TEXT_BYTES {
        let hidden = groups.last().is_some_and(|g| g.hidden);
        match bytes[i] {
            b'{' => {
                flush(&mut pending, &mut out, encoding);
                skip = 0;
                let parent = groups.last().map_or(1, |g| g.skip_after_unicode);
                // `{\*\name …}` is a part readers may ignore if they don't know it.
                let ignorable = bytes.get(i + 1..i + 3) == Some(b"\\*");
                groups.push(Group { hidden: hidden || ignorable, skip_after_unicode: parent });
                i += 1;
            }
            b'}' => {
                flush(&mut pending, &mut out, encoding);
                skip = 0;
                if groups.len() > 1 {
                    groups.pop();
                }
                i += 1;
            }
            b'\\' => {
                let (word, param, next) = control(bytes, i + 1);
                i = next;
                if word == "'" {
                    let byte = bytes.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok());
                    if let Some(byte) = byte.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                        i += 2;
                        if skip > 0 {
                            skip -= 1;
                        } else if !hidden {
                            pending.push(byte);
                        }
                    }
                    continue;
                }
                flush(&mut pending, &mut out, encoding);
                if word == "bin" {
                    // Raw bytes follow: never text.
                    i = i.saturating_add(usize::try_from(param.unwrap_or(0).max(0)).unwrap_or(0));
                    continue;
                }
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                match word {
                    "ansicpg" => {
                        if let Some(found) = param.and_then(codepage) {
                            encoding = found;
                        }
                    }
                    "mac" => encoding = encoding_rs::MACINTOSH,
                    "uc" => {
                        if let Some(g) = groups.last_mut() {
                            g.skip_after_unicode = usize::try_from(param.unwrap_or(1).max(0)).unwrap_or(1);
                        }
                    }
                    "u" => {
                        if let Some(n) = param {
                            // Written as a signed 16-bit number: −10 means U+FFF6.
                            let n = if n < 0 { n + 65_536 } else { n };
                            if !hidden && let Some(c) = u32::try_from(n).ok().and_then(char::from_u32) {
                                out.push(c);
                            }
                            skip = groups.last().map_or(1, |g| g.skip_after_unicode);
                        }
                    }
                    word if HIDDEN.contains(&word) => {
                        if let Some(g) = groups.last_mut() {
                            g.hidden = true;
                        }
                    }
                    _ if hidden => {}
                    "par" | "line" | "sect" | "page" | "row" => out.push('\n'),
                    "tab" | "cell" => out.push('\t'),
                    "emdash" => out.push('—'),
                    "endash" => out.push('–'),
                    "bullet" => out.push('•'),
                    "lquote" => out.push('‘'),
                    "rquote" => out.push('’'),
                    "ldblquote" => out.push('“'),
                    "rdblquote" => out.push('”'),
                    "~" => out.push(' '),
                    "_" => out.push('-'),
                    "\\" | "{" | "}" => out.push_str(word),
                    _ => {}
                }
            }
            // Line breaks in the file are only for whoever reads the code.
            b'\r' | b'\n' => i += 1,
            byte => {
                i += 1;
                if skip > 0 {
                    skip -= 1;
                } else if !hidden {
                    if byte < 0x80 {
                        flush(&mut pending, &mut out, encoding);
                        out.push(char::from(byte));
                    } else {
                        pending.push(byte);
                    }
                }
            }
        }
    }
    flush(&mut pending, &mut out, encoding);
    out
}

/// A control word or symbol starting at `i` (just after the backslash): its name, its number if it
/// has one, and where what follows starts (a space ending the word belongs to it).
fn control(bytes: &[u8], i: usize) -> (&str, Option<i64>, usize) {
    let Some(&first) = bytes.get(i) else {
        return ("", None, i);
    };
    if !first.is_ascii_alphabetic() {
        let symbol = std::str::from_utf8(&bytes[i..=i]).unwrap_or("");
        return (symbol, None, i + 1);
    }
    let mut end = i;
    while end < bytes.len() && bytes[end].is_ascii_alphabetic() && end - i < 32 {
        end += 1;
    }
    let word = std::str::from_utf8(&bytes[i..end]).unwrap_or("");
    let mut next = end;
    if bytes.get(next) == Some(&b'-') {
        next += 1;
    }
    while next < bytes.len() && bytes[next].is_ascii_digit() && next - end < 10 {
        next += 1;
    }
    let param = std::str::from_utf8(&bytes[end..next]).ok().and_then(|n| n.parse().ok());
    if bytes.get(next) == Some(&b' ') {
        next += 1;
    }
    (word, param, next)
}

/// The encoding of a Windows code page number.
fn codepage(number: i64) -> Option<&'static Encoding> {
    let label = match number {
        874 => "windows-874",
        932 => "shift_jis",
        936 => "gbk",
        949 => "euc-kr",
        950 => "big5",
        1250..=1258 => return Encoding::for_label(format!("windows-{number}").as_bytes()),
        10000 => "macintosh",
        _ => return None,
    };
    Encoding::for_label(label.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtf_gives_its_words_without_the_codes() {
        let rtf = br#"{\rtf1\ansi\ansicpg1252{\fonttbl\f0\fswiss Helvetica;}{\colortbl;\red255\green0\blue0;}
{\*\generator Cocoa;}\f0\fs24 \cf0 Seed \b round\b0 \par
caf\'e9 \endash  {\field{\*\fldinst HYPERLINK ""}{\fldrslt link}}\tab end\par
\u8364? and \{braces\}}"#;
        assert_eq!(text(rtf), "Seed round\ncafé – link\tend\n€ and {braces}");
    }

    #[test]
    fn rtf_reads_double_byte_code_pages() {
        // 日本 in Shift JIS.
        let rtf = br"{\rtf1\ansi\ansicpg932 \'93\'fa\'96\'7b\par}";
        assert_eq!(text(rtf).trim(), "日本");
    }

    #[test]
    fn rtf_skips_pictures_and_binary_data() {
        let mut rtf = br"{\rtf1 before {\pict\pngblip 89504e47} \bin4 ".to_vec();
        rtf.extend_from_slice(b"\x00\x01{}");
        rtf.extend_from_slice(br" after}");
        assert_eq!(text(&rtf).split_whitespace().collect::<Vec<_>>(), ["before", "after"]);
    }
}
