//! Versioned preview edits. The revision covers the original bytes, including BOM
//! and line endings. A stale editor may read the new version, never overwrite it.
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path, sync::Mutex};

static SAVE: Mutex<()> = Mutex::new(());
pub const CONFLICT: &str = "PREVIEW_CONFLICT";

fn revision(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn format_of(bytes: &[u8]) -> (&'static Encoding, usize) {
    if let Some(bom) = Encoding::for_bom(bytes) {
        return bom;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return (UTF_8, 0);
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    (detector.guess(None, true), 0)
}

fn decode(bytes: &[u8]) -> Result<String, String> {
    let (encoding, bom) = format_of(bytes);
    let (text, errors) = encoding.decode_without_bom_handling(&bytes[bom..]);
    if errors || text.contains('\0') {
        return Err("无法安全解码此文件，请用外部编辑器打开".into());
    }
    Ok(text.into_owned())
}

pub fn read(path: &Path) -> Result<(String, String), String> {
    let bytes = fs::read(path).map_err(|e| format!("读取文件失败: {e}"))?;
    let text = decode(&bytes)?;
    let text = if text.contains("\r\n") {
        text.replace("\r\n", "\n")
    } else {
        text
    };
    Ok((text, revision(&bytes)))
}

pub fn page(
    path: &Path,
    start: usize,
    count: usize,
    expected: &str,
) -> Result<Vec<String>, String> {
    if !path.is_file() {
        return Err(CONFLICT.into());
    }
    let (text, current) = read(path)?;
    if current != expected {
        return Err(CONFLICT.into());
    }
    // Match the initial preview, including a final empty line. Do not allocate a
    // vector for every line in the file just to return one page.
    Ok(text
        .split('\n')
        .skip(start)
        .take(count.clamp(1, 10_000))
        .map(str::to_owned)
        .collect())
}

fn encode(original: &[u8], content: &str) -> Result<Vec<u8>, String> {
    let (encoding, bom) = format_of(original);
    let old = decode(original)?;
    let mut original_lines = old.split_inclusive('\n');
    let crlf = old.find('\n').is_some_and(|i| old[..i].ends_with('\r'));
    let mut text = String::with_capacity(content.len());
    for line in content.split_inclusive('\n') {
        if let Some(body) = line.strip_suffix('\n') {
            text.push_str(body.strip_suffix('\r').unwrap_or(body));
            let use_crlf = original_lines
                .next()
                .filter(|s| s.ends_with('\n'))
                .map_or(crlf, |s| s.ends_with("\r\n"));
            text.push_str(if use_crlf { "\r\n" } else { "\n" });
        } else {
            text.push_str(line);
        }
    }
    let mut encoded = original[..bom].to_vec();
    if encoding == UTF_16LE || encoding == UTF_16BE {
        for unit in text.encode_utf16() {
            let pair = if encoding == UTF_16LE {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            };
            encoded.extend_from_slice(&pair);
        }
    } else {
        let (bytes, _, errors) = encoding.encode(&text);
        if errors {
            return Err(format!(
                "原文件编码 {} 不支持新内容，请另存为 UTF-8",
                encoding.name()
            ));
        }
        encoded.extend_from_slice(&bytes);
    }
    Ok(encoded)
}

pub fn save(path: &Path, content: &str, expected: &str) -> Result<String, String> {
    let _guard = SAVE.lock().map_err(|_| "保存服务不可用")?;
    let target = fs::canonicalize(path).map_err(|_| CONFLICT)?;
    let meta = fs::metadata(&target).map_err(|_| CONFLICT)?;
    if !meta.is_file() || meta.permissions().readonly() {
        return Err("目标不是可写文件".into());
    }
    let original = fs::read(&target).map_err(|e| e.to_string())?;
    if revision(&original) != expected {
        return Err(CONFLICT.into());
    }
    let bytes = encode(&original, content)?;
    if bytes == original {
        return Ok(expected.to_owned());
    }
    let mut tmp = tempfile::NamedTempFile::new_in(target.parent().ok_or(CONFLICT)?)
        .map_err(|e| e.to_string())?;
    tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    tmp.as_file()
        .set_permissions(meta.permissions())
        .map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    // Re-check after encoding and staging, immediately before the atomic replacement.
    if fs::canonicalize(path).ok().as_ref() != Some(&target)
        || fs::read(&target).map_err(|_| CONFLICT)? != original
    {
        return Err(CONFLICT.into());
    }
    tmp.persist(target)
        .map_err(|e| format!("写入失败: {}", e.error))?;
    Ok(revision(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_or_deleted_file_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.txt");
        fs::write(&path, "one\r\ntwo\r\n").unwrap();
        let (text, rev) = read(&path).unwrap();
        assert_eq!(text, "one\ntwo\n");
        fs::write(&path, "one\r\nexternal\r\n").unwrap();
        assert_eq!(save(&path, "edit\ntwo\n", &rev).unwrap_err(), CONFLICT);
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\r\nexternal\r\n");
        fs::remove_file(&path).unwrap();
        assert_eq!(save(&path, "edit", &rev).unwrap_err(), CONFLICT);
        assert!(!path.exists());
    }

    #[test]
    fn paged_read_respects_the_initial_version_including_a_trailing_empty_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.txt");
        let content = "line\r\n".repeat(3000) + "尾行\r\n";
        fs::write(&path, &content).unwrap();
        let (_, rev) = read(&path).unwrap();
        assert_eq!(page(&path, 3000, 5, &rev).unwrap(), ["尾行", ""]);
        assert_eq!(page(&path, 2999, 1, &rev).unwrap(), ["line"]);
        fs::write(&path, content.replace("\r\n", "\n")).unwrap();
        assert_eq!(page(&path, 3000, 5, &rev).unwrap_err(), CONFLICT);
    }

    #[test]
    fn consecutive_edits_keep_bom_and_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        for old in [
            b"\xef\xbb\xbfA\r\nB\r\n".as_slice(),
            b"A\r\nB\r\n",
            b"\xff\xfeA\0\r\0\n\0B\0\r\0\n\0",
        ] {
            let path = dir.path().join("sample.txt");
            fs::write(&path, old).unwrap();
            let (text, rev) = read(&path).unwrap();
            assert_eq!(text, "A\nB\n");
            let next = save(&path, "C\nB\n", &rev).unwrap();
            assert_eq!(
                fs::read(&path).unwrap(),
                old.iter()
                    .map(|&b| if b == b'A' { b'C' } else { b })
                    .collect::<Vec<_>>()
            );
            assert_eq!(save(&path, "later", &rev).unwrap_err(), CONFLICT);
            assert_eq!(save(&path, &text, &next).unwrap(), rev);
            assert_eq!(fs::read(&path).unwrap(), old);
        }
    }
}
