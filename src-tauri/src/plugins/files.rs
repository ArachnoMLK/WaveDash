//! Plugin file access: read-only, in ONE folder chosen by the user, no subfolders,
//! no symbolic links, only the extensions declared in the manifest.
use crate::util::{ext_of, real_path};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// `dir`: the folder chosen by the user. `extra`: folder managed by WaveDash for imported files (optional).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FolderAccess { pub dir: PathBuf, pub extra: Option<PathBuf>, pub extensions: Vec<String> }
#[derive(Debug, Serialize)]
pub struct FileEntry { pub name: String, pub size: u64, pub mtime: i64 }

const MAX_LISTED: usize = 20_000;
const MAX_SCANNED: usize = 50_000;

impl FolderAccess {
    fn ext_ok(&self, name: &str) -> bool { self.extensions.is_empty() || self.extensions.contains(&ext_of(name)) }
    fn dirs(&self) -> impl Iterator<Item = &Path> { std::iter::once(self.dir.as_path()).chain(self.extra.as_deref().filter(|e| e.exists())) }

    /// The most recent files. Sorting covers the whole folder: cutting before sorting would return files picked by
    /// alphabetical order, not the latest. With the same name, the chosen folder wins over the imported files.
    pub fn list(&self) -> std::io::Result<Vec<FileEntry>> { self.list_max(MAX_LISTED) }
    fn list_max(&self, max: usize) -> std::io::Result<Vec<FileEntry>> {
        let (mut out, mut seen, mut scanned) = (vec![], HashSet::new(), 0);
        for dir in self.dirs() {
            for e in std::fs::read_dir(dir)?.flatten() {
                let Ok(name) = e.file_name().into_string() else { continue };
                if !self.ext_ok(&name) || seen.contains(&name) { continue }
                scanned += 1;
                if scanned > MAX_SCANNED { break }
                let Ok(m) = std::fs::symlink_metadata(e.path()) else { continue };   // file gone or unreadable: ignored
                if !m.is_file() || m.is_symlink() { continue }
                let mtime = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| ((d.as_nanos() + 500_000) / 1_000_000) as i64).unwrap_or(0);
                seen.insert(name.clone());
                out.push(FileEntry { name, size: m.len(), mtime });
            }
        }
        out.sort_by_key(|f| std::cmp::Reverse(f.mtime));
        out.truncate(max);
        Ok(out)
    }

    /// Full path of an allowed file, in the chosen folder or the imports; any name that is not a plain file name is rejected.
    pub fn find(&self, name: &str) -> Result<PathBuf, &'static str> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['\0', '/', '\\', ':']) { return Err("invalid file name") }
        if !self.ext_ok(name) { return Err("extension not allowed") }
        for dir in self.dirs() {
            let full = dir.join(name);
            let Ok(m) = std::fs::symlink_metadata(&full) else { continue };
            return if m.is_file() && !m.is_symlink() { Ok(full) } else { Err("file not allowed") };
        }
        Err("file not found")
    }

    pub fn read(&self, name: &str, max: u64) -> Result<Vec<u8>, &'static str> {
        let full = self.find(name)?;
        if std::fs::metadata(&full).map_err(|_| "file not found")?.len() > max { return Err("file too large") }
        // The file must really be in that folder (trailing dots, short names… resolved by Windows).
        let inside = || Some(real_path(full.parent()?).ok()? == real_path(real_path(&full).ok()?.parent()?).ok()?);
        if inside() != Some(true) { return Err("path not allowed") }
        std::fs::read(&full).map_err(|_| "file not found")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::temp_dir;
    use std::time::Duration;
    fn put(dir: &Path, name: &str, data: &[u8], secs: u64) {
        std::fs::write(dir.join(name), data).unwrap();
        std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    }
    fn setup() -> FolderAccess {
        let (dir, extra) = (temp_dir(), temp_dir());
        for i in 0..5 { put(&dir, &format!("g{i}.replay"), format!("game {i}").as_bytes(), 1000 + i) }
        put(&dir, "notes.txt", b"x", 5000);
        std::fs::create_dir(dir.join("subfolder.replay")).unwrap();
        put(&extra, "import.replay", b"imported", 2000);
        put(&extra, "g0.replay", b"doublon", 3000);
        put(&dir, "gros.replay", &[0; 2000], 10);
        FolderAccess { dir, extra: Some(extra), extensions: vec![".replay".into()] }
    }
    #[test]
    fn list_declared_extensions_newest_first_imports_added() {
        let a = setup();
        let names = |l: Vec<FileEntry>| l.into_iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names(a.list().unwrap()), ["import.replay", "g4.replay", "g3.replay", "g2.replay", "g1.replay", "g0.replay", "gros.replay"]);
        assert_eq!(a.list().unwrap()[0].mtime, 2_000_000);
        assert_eq!(names(FolderAccess { extra: None, ..a }.list_max(2).unwrap()), ["g4.replay", "g3.replay"]);
    }
    #[test]
    fn read_only_a_plain_file_name() {
        let a = setup();
        assert_eq!(a.read("g1.replay", 1000).unwrap(), b"game 1");
        assert_eq!(a.read("g0.replay", 1000).unwrap(), b"game 0");   // the chosen folder wins
        assert_eq!(a.read("import.replay", 1000).unwrap(), b"imported");
        for n in ["../g1.replay", "..\\g1.replay", "x/g1.replay", "C:g1.replay", "g1.replay:flux", "notes.txt", "", ".", "..", "g1.replay\0", "absent.replay", "subfolder.replay", "gros.replay"] {
            assert!(a.read(n, 1000).is_err(), "{n:?}");
        }
        std::fs::write(a.dir.join("a"), "main").unwrap();
        let _ = std::fs::write(a.dir.join("a:cache.replay"), "hidden");
        assert!(a.read("a:cache.replay", 1000).is_err());
    }
}
