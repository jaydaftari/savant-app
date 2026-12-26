//! Reading "compound files", the container of Office 97–2003 documents and Outlook messages: a
//! small file system in one file, with sectors chained by an allocation table, a directory tree,
//! and small streams packed in a "mini stream". Forgiving, like Office itself: files other writers
//! make (TextEdit's Word export among them) bend the rules in ways that don't matter for reading.

use super::MAX_EXTRACT_BYTES;

const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// Sector numbers at or above this mean "end of chain", "free" or "table sector".
const LAST_SECTOR: u32 = 0xFFFF_FFFA;
const NO_ENTRY: u32 = 0xFFFF_FFFF;

pub(super) struct Compound<'a> {
    bytes: &'a [u8],
    sector_shift: u32,
    mini_cutoff: u64,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    mini_stream: Vec<u8>,
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    /// 1 storage, 2 stream, 5 the root.
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    size: u64,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

impl<'a> Compound<'a> {
    pub(super) fn open(bytes: &'a [u8]) -> Option<Self> {
        if bytes.get(..8)? != SIGNATURE {
            return None;
        }
        let sector_shift = u32::from(u16_at(bytes, 0x1E)?);
        if !(7..=16).contains(&sector_shift) {
            return None;
        }
        let mut file = Compound {
            bytes,
            sector_shift,
            mini_cutoff: u64::from(u32_at(bytes, 0x38)?),
            fat: Vec::new(),
            mini_fat: Vec::new(),
            mini_stream: Vec::new(),
            entries: Vec::new(),
        };
        // Which sectors hold the allocation table: 109 listed in the header, the rest in a chain
        // of DIFAT sectors.
        let mut table_sectors: Vec<u32> = (0..109).filter_map(|n| u32_at(bytes, 0x4C + n * 4)).collect();
        let mut difat = u32_at(bytes, 0x44)?;
        let per_sector = file.sector_len() / 4;
        let mut guard = 0;
        while difat < LAST_SECTOR && guard < 10_000 {
            let sector = file.sector(difat)?;
            table_sectors.extend((0..per_sector - 1).filter_map(|n| u32_at(sector, n * 4)));
            difat = u32_at(sector, (per_sector - 1) * 4)?;
            guard += 1;
        }
        for sector in table_sectors.into_iter().filter(|&s| s < LAST_SECTOR) {
            if let Some(sector) = file.sector(sector) {
                file.fat.extend(sector.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)));
            }
        }
        let directory = file.chain(u32_at(bytes, 0x30)?, u64::MAX);
        let wide_sizes = sector_shift > 9;
        file.entries = directory.as_chunks::<128>().0.iter().map(|e| entry(e, wide_sizes)).collect();
        let mini_fat = file.chain(u32_at(bytes, 0x3C)?, u64::MAX);
        file.mini_fat = mini_fat.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        let root = file.entries.first()?;
        file.mini_stream = file.chain(root.start, root.size);
        Some(file)
    }

    fn sector_len(&self) -> usize {
        1 << self.sector_shift
    }

    fn sector(&self, n: u32) -> Option<&'a [u8]> {
        let len = self.sector_len();
        let at = (usize::try_from(n).ok()? + 1).checked_mul(len)?;
        self.bytes.get(at..at + len).or_else(|| self.bytes.get(at..))
    }

    /// The bytes of the chain of sectors from `start`, at most `size` (and the extract limit).
    fn chain(&self, start: u32, size: u64) -> Vec<u8> {
        let limit = usize::try_from(size.min(MAX_EXTRACT_BYTES)).unwrap_or(0);
        let mut out = Vec::new();
        let mut sector = start;
        let mut steps = 0;
        while sector < LAST_SECTOR && out.len() < limit && steps <= self.fat.len() {
            let Some(bytes) = self.sector(sector) else {
                break;
            };
            out.extend_from_slice(bytes);
            sector = self.fat.get(sector as usize).copied().unwrap_or(NO_ENTRY);
            steps += 1;
        }
        out.truncate(limit);
        out
    }

    /// The bytes of a small stream, kept in 64-byte pieces in the mini stream.
    fn mini_chain(&self, start: u32, size: u64) -> Vec<u8> {
        let limit = usize::try_from(size.min(MAX_EXTRACT_BYTES)).unwrap_or(0);
        let mut out = Vec::new();
        let mut sector = start;
        let mut steps = 0;
        while sector < LAST_SECTOR && out.len() < limit && steps <= self.mini_fat.len() {
            let at = (sector as usize) * 64;
            let Some(bytes) = self.mini_stream.get(at..at + 64).or_else(|| self.mini_stream.get(at..)) else {
                break;
            };
            out.extend_from_slice(bytes);
            sector = self.mini_fat.get(sector as usize).copied().unwrap_or(NO_ENTRY);
            steps += 1;
        }
        out.truncate(limit);
        out
    }

    /// The entries directly inside the storage (or root) at index `parent`.
    fn children(&self, parent: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut pending = vec![self.entries.get(parent).map_or(NO_ENTRY, |e| e.child)];
        while let Some(n) = pending.pop() {
            let Some(entry) = self.entries.get(n as usize) else {
                continue;
            };
            // A damaged tree could loop: each entry at most once.
            if found.contains(&(n as usize)) || found.len() > self.entries.len() {
                continue;
            }
            found.push(n as usize);
            pending.push(entry.left);
            pending.push(entry.right);
        }
        found
    }

    fn find(&self, path: &str) -> Option<usize> {
        let mut at = 0;
        for name in path.split('/').filter(|n| !n.is_empty()) {
            at = self.children(at).into_iter().find(|&n| self.entries[n].name.eq_ignore_ascii_case(name))?;
        }
        Some(at)
    }

    pub(super) fn exists(&self, path: &str) -> bool {
        self.find(path).is_some()
    }

    /// A stream's bytes, by its path (`/WordDocument`, `/__attach…/__substg1.0_3707001F`).
    pub(super) fn stream(&self, path: &str) -> Option<Vec<u8>> {
        let entry = &self.entries[self.find(path)?];
        if entry.kind != 2 {
            return None;
        }
        Some(if entry.size < self.mini_cutoff {
            self.mini_chain(entry.start, entry.size)
        } else {
            self.chain(entry.start, entry.size)
        })
    }

    /// The names of the storages (folders) at the top.
    pub(super) fn top_storages(&self) -> Vec<String> {
        self.children(0)
            .into_iter()
            .filter(|&n| self.entries[n].kind == 1)
            .map(|n| self.entries[n].name.clone())
            .collect()
    }
}

/// A directory entry. Sizes are 64-bit only in files with 4 KB sectors; older files may leave
/// junk in the high half.
fn entry(bytes: &[u8], wide_sizes: bool) -> Entry {
    let len = usize::from(u16_at(bytes, 0x40).unwrap_or(0)).min(64);
    let units: Vec<u16> = bytes[..len].as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
    let low = u64::from(u32_at(bytes, 0x78).unwrap_or(0));
    let high = u64::from(u32_at(bytes, 0x7C).unwrap_or(0));
    Entry {
        name: String::from_utf16_lossy(&units).trim_end_matches('\0').to_owned(),
        kind: bytes[0x42],
        left: u32_at(bytes, 0x44).unwrap_or(NO_ENTRY),
        right: u32_at(bytes, 0x48).unwrap_or(NO_ENTRY),
        child: u32_at(bytes, 0x4C).unwrap_or(NO_ENTRY),
        start: u32_at(bytes, 0x74).unwrap_or(NO_ENTRY),
        size: if wide_sizes { high << 32 | low } else { low },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn compound_files_give_their_small_and_large_streams() {
        let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).expect("create");
        file.create_stream("/Small").expect("stream").write_all(b"tiny").expect("write");
        let big: Vec<u8> = (0..20_000u32).map(|n| (n % 251) as u8).collect();
        file.create_storage("/Folder").expect("storage");
        file.create_stream("/Folder/Big").expect("stream").write_all(&big).expect("write");
        file.flush().expect("flush");
        let bytes = file.into_inner().into_inner();

        let read = Compound::open(&bytes).expect("opens");
        assert_eq!(read.stream("/Small").as_deref(), Some(&b"tiny"[..]));
        assert_eq!(read.stream("/folder/big"), Some(big));
        assert!(read.exists("/Folder") && !read.exists("/Missing"));
        assert_eq!(read.top_storages(), ["Folder"]);
        assert!(Compound::open(b"not a compound file").is_none());
    }
}
