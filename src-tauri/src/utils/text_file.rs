/// 判断文件扩展名属于哪种类型
pub(crate) fn classify_file_extension(ext: &str) -> &'static str {
    let ext_lower = ext.to_lowercase();
    // 图片
    const IMAGE_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
    if IMAGE_EXTS.contains(&ext_lower.as_str()) {
        return "image";
    }
    // PDF
    if ext_lower == "pdf" {
        return "pdf";
    }
    // 纯文本 / 代码 / 数据格式
    const TEXT_EXTS: &[&str] = &[
        "txt",
        "md",
        "markdown",
        "log",
        "csv",
        "tsv",
        "rtf",
        // 代码
        "rs",
        "py",
        "js",
        "ts",
        "tsx",
        "jsx",
        "mjs",
        "cjs",
        "go",
        "java",
        "c",
        "cpp",
        "cc",
        "cxx",
        "h",
        "hpp",
        "hxx",
        "cs",
        "rb",
        "php",
        "swift",
        "kt",
        "kts",
        "scala",
        "sc",
        "sh",
        "bash",
        "zsh",
        "fish",
        "ps1",
        "bat",
        "cmd",
        "sql",
        "r",
        "lua",
        "pl",
        "vim",
        "el",
        "clj",
        "cljs",
        "ex",
        "exs",
        "erl",
        "hs",
        "ml",
        "mli",
        "fs",
        "fsx",
        "vb",
        "dart",
        "groovy",
        "gradle",
        "makefile",
        "mk",
        "cmake",
        "dockerfile",
        "gitignore",
        "env",
        // 数据
        "json",
        "yaml",
        "yml",
        "xml",
        "toml",
        "ini",
        "conf",
        "cfg",
        "properties",
        "gradle",
        "lock",
        // 网页
        "html",
        "htm",
        "css",
        "scss",
        "sass",
        "less",
        "svg",
    ];
    if TEXT_EXTS.contains(&ext_lower.as_str()) {
        return "text";
    }
    "unsupported"
}

/// 用编码检测读取文本文件（兼容 GBK / Shift-JIS 等非 UTF-8 编码）
pub(crate) fn read_text_with_encoding_detection(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("读取文件失败: {}", e))?;
    // Move the UTF-8 buffer directly into the result on the common path.
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return Ok(text),
        Err(invalid) => invalid.into_bytes(),
    };
    // 非 UTF-8：用 chardetng 检测编码后解码
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(&bytes, true);
    let encoding = detector.guess(None, true);
    let (decoded, _, had_errors) = encoding.decode(&bytes);
    if had_errors {
        tracing::warn!(
            "[extract_file_text] 编码检测可能有误: {:?}",
            encoding.name()
        );
    }
    Ok(decoded.into_owned())
}

#[cfg(test)]
mod tests {
    use super::read_text_with_encoding_detection as read;

    #[test]
    fn attachment_kinds_are_shared_by_chat_and_work() {
        for (ext, expected) in [
            ("PDF", "pdf"),
            ("Png", "image"),
            ("tsx", "text"),
            ("exe", "unsupported"),
        ] {
            assert_eq!(super::classify_file_extension(ext), expected);
        }
    }

    #[test]
    fn utf8_and_legacy_text_survive_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.txt");
        assert!(read(&path).is_err());
        for text in ["", "hello 收藏 📎", "one\r\ntwo"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(read(&path).unwrap(), text);
        }
        let text = "测试中文文件的编码识别，请保留所有文字内容和标点符号。".repeat(4);
        let (bytes, _, errors) = encoding_rs::GBK.encode(&text);
        assert!(!errors);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(read(&path).unwrap(), text);
    }
}
