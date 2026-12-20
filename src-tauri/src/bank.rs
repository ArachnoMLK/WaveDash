//! Player bank: export and import of .wdbank files, the exchange format of the test phase.
//! A .wdbank file is gzipped JSON holding only extracted records (never replay files); every row is validated again on import.
use crate::db;
use crate::plugins::format::{is_plugin_id, sanitize_player_record, PlayerRecord};
use crate::util::{clip, now_ms, APP_VERSION};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::Path;

const FORMAT: &str = "wdbank";
const MAX_FILE: u64 = 64 << 20;
const MAX_JSON: u64 = 512 << 20;

/// Writes every local record (what this PC read itself) to a .wdbank file. Imported records are not re-exported.
pub fn export(path: &Path) -> std::io::Result<usize> {
    let sources = db::bank_records_of("local");
    let rows = sources.iter().map(|(_, r)| r.len()).sum();
    let sources: Vec<Value> = sources.iter().map(|(s, r)| json!({ "source": s, "rows": r.iter().map(PlayerRecord::json).collect::<Vec<_>>() })).collect();
    let mut z = flate2::write::GzEncoder::new(std::fs::File::create(path)?, flate2::Compression::default());
    z.write_all(json!({ "format": FORMAT, "version": 1, "app": APP_VERSION, "exportedAt": now_ms(), "sources": sources }).to_string().as_bytes())?;
    z.finish()?;
    Ok(rows)
}

/// Reads a .wdbank file and merges its records; a game already known is not duplicated.
pub fn import(path: &Path) -> Value {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (mut added, mut known, mut rejected) = (0i64, 0i64, 0i64);
    let error = (|| {
        let f = std::fs::File::open(path).map_err(|_| "format")?;
        if f.metadata().map_err(|_| "format")?.len() > MAX_FILE { return Err("too_large") }
        let mut text = String::new();
        flate2::read::MultiGzDecoder::new(f).take(MAX_JSON).read_to_string(&mut text).map_err(|_| "format")?;
        let doc: Value = serde_json::from_str(&text).map_err(|_| "format")?;
        let sources = doc["sources"].as_array().filter(|_| doc["format"] == FORMAT && doc["version"] == 1).ok_or("format")?;
        for s in sources {
            let (Some(source), Some(raw)) = (s["source"].as_str().filter(|x| is_plugin_id(x)), s["rows"].as_array()) else { continue };
            let now = now_ms();
            let rows: Vec<PlayerRecord> = raw.iter().filter_map(|r| sanitize_player_record(r, now)).collect();
            rejected += (raw.len() - rows.len()) as i64;
            let new = db::save_player_records(source, &rows, &format!("import:{}", clip(&file, 80)));
            added += new;
            known += rows.len() as i64 - new;
        }
        Ok(())
    })();
    let mut out = json!({ "file": file, "added": added, "known": known, "rejected": rejected });
    if let Err(e) = error { out["error"] = Value::from(e) }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_then_import_on_another_pc() {
        let t = db::tests::fresh();
        let rec = |g: &str| sanitize_player_record(&json!({ "key": "p1", "name": "A", "game": g, "ts": 1000, "data": { "L": 3 } }), now_ms()).unwrap();
        db::save_player_records("wavedash.x", &[rec("g1"), rec("g2")], "local");
        let p = t.dir.join("friend.wdbank");
        assert_eq!(export(&p).unwrap(), 2);
        let keep = crate::testing::temp_dir().join("friend.wdbank");
        std::fs::copy(&p, &keep).unwrap();
        drop(t);
        let t = db::tests::fresh();
        db::save_player_records("wavedash.x", &[rec("g1")], "local");
        assert_eq!(import(&keep), json!({ "file": "friend.wdbank", "added": 1, "known": 1, "rejected": 0 }));
        assert_eq!(export(&t.dir.join("again.wdbank")).unwrap(), 1);   // an imported record is not exported again
        assert_eq!(db::forget_bank_origin("import:friend.wdbank"), 1);
        std::fs::write(t.dir.join("bad.wdbank"), "x").unwrap();
        assert_eq!(import(&t.dir.join("bad.wdbank"))["error"], "format");
    }
}
