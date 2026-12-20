//! Minimal, cautious ZIP reader: reads only in memory, never extracts to disk.
//! Protections: archive and entry size capped (anti "zip bomb"), suspicious names rejected, CRC checked.
use std::collections::HashMap;
use std::io::Read;

#[derive(Clone, Copy)]
pub struct Limits { pub archive: usize, pub entries: usize, pub entry_bytes: usize }
pub const LIMITS: Limits = Limits { archive: 5 * 1024 * 1024, entries: 100, entry_bytes: 1024 * 1024 };

pub fn crc32(b: &[u8]) -> u32 { let mut c = flate2::Crc::new(); c.update(b); c.sum() }
fn u16le(b: &[u8], o: usize) -> Option<usize> { Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as usize) }
fn u32le(b: &[u8], o: usize) -> Option<usize> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize) }

/// Returns the decompressed content of the entries for which `wanted(name)` is true.
pub fn read_zip(b: &[u8], wanted: impl Fn(&str) -> bool, l: Limits) -> Result<HashMap<String, Vec<u8>>, &'static str> {
    if b.len() > l.archive { return Err("archive_too_large") }
    if b.len() < 22 { return Err("not_a_zip") }
    // End of the archive (EOCD), searched backwards.
    let last = b.len() - 22;
    let eocd = (last.saturating_sub(65_535)..=last).rev().find(|&i| u32le(b, i) == Some(0x0605_4b50)).ok_or("not_a_zip")?;
    const CORRUPT: &str = "corrupt";
    let (count, dir) = (u16le(b, eocd + 10).ok_or(CORRUPT)?, u32le(b, eocd + 16).ok_or(CORRUPT)?);
    if count > l.entries { return Err("too_many_entries") }
    if dir == 0xffff_ffff { return Err("zip64_unsupported") }

    let mut out = HashMap::new();
    let mut o = dir;
    for _ in 0..count {
        if u32le(b, o) != Some(0x0201_4b50) || o + 46 > b.len() { return Err(CORRUPT) }
        let h16 = |at: usize| u16le(b, o + at).unwrap_or(0);
        let h32 = |at: usize| u32le(b, o + at).unwrap_or(0);
        let (flags, method, crc, csize, size, nlen, local) = (h16(8), h16(10), h32(16), h32(20), h32(24), h16(28), h32(42));
        let next = o + 46 + nlen + h16(30) + h16(32);
        let name = String::from_utf8_lossy(b.get(o + 46..o + 46 + nlen).ok_or(CORRUPT)?).into_owned();
        o = next;

        // Rejected names: absolute paths, parent folder traversal, backslash, null byte.
        if name.contains(['\0', '\\']) || name.starts_with('/') || name.split('/').any(|p| p == "..") { return Err("unsafe_name") }
        if name.ends_with('/') || !wanted(&name) { continue }
        if out.contains_key(&name) { return Err("duplicate_entry") }
        if flags & 1 != 0 { return Err("encrypted") }
        if size > l.entry_bytes { return Err("entry_too_large") }
        if u32le(b, local) != Some(0x0403_4b50) { return Err(CORRUPT) }
        let start = local + 30 + u16le(b, local + 26).ok_or(CORRUPT)? + u16le(b, local + 28).ok_or(CORRUPT)?;
        let raw = b.get(start..start + csize).ok_or(CORRUPT)?;
        let data = match method {
            0 => raw.to_vec(),
            8 => {
                let mut v = vec![];
                flate2::read::DeflateDecoder::new(raw).take(l.entry_bytes as u64 + 1).read_to_end(&mut v).map_err(|_| CORRUPT)?;
                if v.len() > l.entry_bytes { return Err("entry_too_large") }
                v
            }
            _ => return Err("unsupported_method"),
        };
        if data.len() != size || crc32(&data) as usize != crc { return Err(CORRUPT) }
        out.insert(name, data);
    }
    Ok(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;
    pub struct Entry { name: String, data: Vec<u8>, stored: bool, flags: u16, crc: Option<u32>, size: Option<u32> }
    pub fn e(name: &str, data: &[u8]) -> Entry { Entry { name: name.into(), data: data.into(), stored: false, flags: 0, crc: None, size: None } }
    /// Small ZIP writer to build normal and booby-trapped archives.
    pub fn zip(entries: &[Entry]) -> Vec<u8> {
        let (mut locals, mut central) = (vec![], vec![]);
        for x in entries {
            let body = if x.stored { x.data.clone() } else { let mut c = flate2::write::DeflateEncoder::new(vec![], flate2::Compression::default()); c.write_all(&x.data).unwrap(); c.finish().unwrap() };
            let (method, offset) = (if x.stored { 0u16 } else { 8 }, locals.len() as u32);
            let common = |v: &mut Vec<u8>| {
                v.extend([20, 0]); v.extend(x.flags.to_le_bytes()); v.extend(method.to_le_bytes()); v.extend([0; 4]);
                v.extend(x.crc.unwrap_or_else(|| crc32(&x.data)).to_le_bytes()); v.extend((body.len() as u32).to_le_bytes());
                v.extend(x.size.unwrap_or(x.data.len() as u32).to_le_bytes()); v.extend((x.name.len() as u16).to_le_bytes()); v.extend([0; 2]);
            };
            locals.extend(0x0403_4b50u32.to_le_bytes()); common(&mut locals); locals.extend(x.name.as_bytes()); locals.extend(&body);
            central.extend(0x0201_4b50u32.to_le_bytes()); central.extend([20, 0]); common(&mut central); central.extend([0; 10]); central.extend(offset.to_le_bytes()); central.extend(x.name.as_bytes());
        }
        let (offset, size, n) = (locals.len() as u32, central.len() as u32, entries.len() as u16);
        locals.extend(central);
        locals.extend(0x0605_4b50u32.to_le_bytes()); locals.extend([0; 4]); locals.extend(n.to_le_bytes()); locals.extend(n.to_le_bytes());
        locals.extend(size.to_le_bytes()); locals.extend(offset.to_le_bytes()); locals.extend([0; 2]);
        locals
    }
    fn err(b: &[u8]) -> &'static str { read_zip(b, |_| true, LIMITS).err().unwrap_or("ok") }

    #[test]
    fn normal_archive_compressed_or_not() {
        let m = read_zip(&zip(&[e("manifest.json", b"{\"a\":1}"), Entry { stored: true, ..e("main.js", b"var x") }]), |_| true, LIMITS).unwrap();
        assert_eq!((&m["manifest.json"][..], &m["main.js"][..]), (&b"{\"a\":1}"[..], &b"var x"[..]));
        assert_eq!(read_zip(&zip(&[e("a", b"1"), e("b", b"2")]), |n| n == "b", LIMITS).unwrap().into_keys().collect::<Vec<_>>(), ["b"]);
    }
    #[test]
    fn booby_trapped_archives_rejected() {
        for n in ["../evil.js", "/abs.js", "a\\b.js"] { assert_eq!(err(&zip(&[e(n, b"x")])), "unsafe_name") }
        assert_eq!(err(&zip(&[e("a.js", b"x"), e("a.js", b"y")])), "duplicate_entry");
        assert_eq!(err(&zip(&[Entry { flags: 1, ..e("a.js", b"x") }])), "encrypted");
        assert_eq!(err(&zip(&[Entry { crc: Some(1234), ..e("a.js", b"x") }])), "corrupt");
        assert_eq!(err(&zip(&[Entry { size: Some(1), ..e("a.js", b"xyz") }])), "corrupt");
        assert_eq!(err(&zip(&[Entry { stored: true, ..e("a.js", b"x") }])[5..]), "corrupt");
        // Bomb: 50 MB of zeros announced as 10 bytes, and an oversized entry announced honestly.
        assert_eq!(err(&zip(&[Entry { size: Some(10), ..e("bomb", &vec![0; 50 << 20]) }])), "entry_too_large");
        assert_eq!(err(&zip(&[e("big", &vec![0; 2 << 20])])), "entry_too_large");
        assert_eq!(err(&zip(&(0..101).map(|i| e(&format!("f{i}"), b"x")).collect::<Vec<_>>())), "too_many_entries");
        assert_eq!(err(&vec![0; 6 << 20]), "archive_too_large");
        assert_eq!(err(b"not a zip at all, just fairly long text"), "not_a_zip");
    }
}
