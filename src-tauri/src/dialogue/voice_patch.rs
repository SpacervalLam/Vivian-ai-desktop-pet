//! Rare post-flush voice correction. Preserve all unrelated JSONL bytes,
//! including malformed records. Caller holds history_io through cache publication.
use serde::{de::DeserializeOwned, Serialize};
use std::{fs, io, path::Path};

pub(super) struct Update<T> {
    pub entry: T,
    pub offset: u64,
    pub before: u64,
    pub after: u64,
    pub written: bool,
}

pub(super) fn rewrite<T: DeserializeOwned + Serialize>(
    file: &Path,
    id: &str,
    matches: impl Fn(&T) -> bool,
    patch: impl FnOnce(&mut T),
) -> io::Result<Option<Update<T>>> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut end = bytes.len();
    while end > 0 {
        if bytes[end - 1] == b'\n' { end -= 1; }
        let start = bytes[..end].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        let line = &bytes[start..end];
        if std::str::from_utf8(line).is_ok_and(|s| s.contains(id) || s.contains('\\')) {
            if let Ok(mut entry) = serde_json::from_slice::<T>(line) {
                if matches(&entry) {
                    patch(&mut entry);
                    let replacement = serde_json::to_vec(&entry)?;
                    let written = replacement != line;
                    if written {
                        crate::utils::fs::atomic_write_parts(file, &[&bytes[..start], &replacement, &bytes[end..]])?;
                    }
                    return Ok(Some(Update {
                        entry, offset: start as u64, before: bytes.len() as u64,
                        after: (bytes.len() - line.len() + replacement.len()) as u64, written,
                    }));
                }
            }
        }
        end = start;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn corrected_offsets_survive_growth_shrink_and_out_of_order_timestamps() {
        use super::super::jsonl_index::{file_modified, HistoryIndex};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history.jsonl");
        fs::write(&file, concat!(
            "{\"id\":\"before\",\"timestamp\":4}\n",
            "{\"id\":\"A\",\"timestamp\":2}\n",
            "{\"id\":\"after\",\"timestamp\":1}\n",
        )).unwrap();
        let mut index = HistoryIndex::restore(&file);
        for path in ["a deliberately much longer path.wav", "A.wav"] {
            let stamp = file_modified(&file);
            let update = rewrite(&file, "A", |e: &Value| e["id"] == "A",
                |e| e["audio"] = json!(path)).unwrap().unwrap();
            assert!(index.voice_rewritten(&file, "A", update.offset,
                (update.before, stamp), update.after));
            for rows in [&index, &HistoryIndex::restore(&file)] {
                let (page, _, _) = rows.page::<Value>(&file, &[], 0, 3, true).unwrap();
                assert_eq!(page[0]["id"], "after");
                assert_eq!(page[1]["audio"], path);
                assert_eq!(page[2]["id"], "before");
            }
            assert!(!index.voice_rewritten(&file, "A", update.offset,
                (update.before, stamp), update.after));
        }
    }

    #[test]
    fn delayed_voice_targets_its_original_entry_even_after_a_later_reply() {
        let sandbox = tempfile::tempdir().unwrap();
        let file = sandbox.path().join("history.jsonl");
        let before = b"bad\r\n{\"id\":\"A\",\"session\":1}\n{\"id\":\"B\",\"session\":1}\n";
        fs::write(&file, before).unwrap();
        let apply = |session: u32| rewrite(&file, "A", |e: &Value| e["id"] == "A" && e["session"] == session,
            |e| e["audio"] = json!("A.wav")).unwrap();
        assert!(apply(2).is_none());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(apply(1).unwrap().entry["audio"], "A.wav");
        let once = fs::read_to_string(&file).unwrap();
        assert!(once.starts_with("bad\r\n"));
        assert!(once.ends_with("{\"id\":\"B\",\"session\":1}\n"));
        assert!(!apply(1).unwrap().written);
        assert_eq!(fs::read_to_string(&file).unwrap(), once);
        fs::write(&file, "").unwrap();
        assert!(apply(1).is_none());
        assert!(fs::read(&file).unwrap().is_empty());
    }
}
