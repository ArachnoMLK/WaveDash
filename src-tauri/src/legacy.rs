//! Versions before 2.0 ran in Electron: the interface kept a few preferences (filters, tabs, Studio choices) in its own
//! storage. They are read once, from a copy, and handed to the new interface.
use crate::util::dirs;
use rusty_leveldb::{LdbIterator, Options, DB};
use std::collections::BTreeMap;

const PREFIX: &[u8] = b"_file://\x00";

/// Text of Chromium's local storage: 1 + Latin-1 bytes, or 0 + UTF-16.
fn text(b: &[u8]) -> Option<String> {
    match b.split_first()? {
        (1, t) => Some(t.iter().map(|c| *c as char).collect()),
        (0, t) => String::from_utf16(&t.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).ok(),
        _ => None,
    }
}

pub fn local_storage() -> BTreeMap<String, String> {
    let src = dirs().data.join("Local Storage").join("leveldb");
    let tmp = std::env::temp_dir().join(format!("wavedash-storage-{}", crate::util::random_hex(4)));
    let read = || -> Option<BTreeMap<String, String>> {
        let files = std::fs::read_dir(&src).ok()?;
        std::fs::create_dir_all(&tmp).ok()?;
        for f in files.flatten().filter(|f| f.file_name() != "LOCK") { let _ = std::fs::copy(f.path(), tmp.join(f.file_name())); }
        let mut db = DB::open(&tmp, Options { create_if_missing: false, ..Options::default() }).ok()?;
        let mut it = db.new_iter().ok()?;
        let mut out = BTreeMap::new();
        while let Some((k, v)) = it.next() {
            if let (Some(k), Some(v)) = (k.strip_prefix(PREFIX).and_then(text), text(&v)) { out.insert(k, v); }
        }
        Some(out)
    };
    let r = read().unwrap_or_default();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

#[cfg(test)]
mod tests {
    #[test]
    fn texts() {
        assert_eq!(super::text(b"\x01caf\xe9").as_deref(), Some("café"));
        assert_eq!(super::text(&[0, b'a', 0, 0x42, 0x30]).as_deref(), Some("aあ"));
        assert_eq!(super::text(b""), None);
    }
}
