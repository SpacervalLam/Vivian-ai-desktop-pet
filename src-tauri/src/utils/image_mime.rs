//! Shared signature checks. A short RIFF prefix is not a WebP header.
pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// Local artwork and uploads also accept Windows bitmaps.
pub(crate) fn local_image_mime(bytes: &[u8]) -> Option<&'static str> {
    image_mime(bytes).or_else(|| bytes.starts_with(b"BM").then_some("image/bmp"))
}

/// Legacy avatar/chat callers require a MIME type even when the header is unknown.
pub(crate) fn detect_image_mime(bytes: &[u8]) -> &'static str {
    local_image_mime(bytes).unwrap_or("image/png")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_or_unrelated_riff_headers_cannot_be_webp() {
        let header = b"RIFF\x08\x00\x00\x00WEBP";
        for end in 0..header.len() {
            assert_eq!(local_image_mime(&header[..end]), None);
            assert_eq!(detect_image_mime(&header[..end]), "image/png");
        }
        assert_eq!(image_mime(b"RIFF\x08\x00\x00\x00WAVE"), None);
        assert_eq!(image_mime(header), Some("image/webp"));
    }

    #[test]
    fn local_and_web_formats_keep_their_distinct_allowlists() {
        for (header, mime) in [
            (b"\x89PNG\r\n\x1a\n".as_slice(), "image/png"),
            (&[0xff, 0xd8, 0xff], "image/jpeg"),
            (b"GIF87a", "image/gif"),
            (b"GIF89a", "image/gif"),
        ] {
            assert_eq!(image_mime(header), Some(mime));
            assert_eq!(detect_image_mime(header), mime);
        }
        assert_eq!(image_mime(b"BM..."), None);
        assert_eq!(local_image_mime(b"BM..."), Some("image/bmp"));
        assert_eq!(image_mime(b"GIF8"), None);
        assert_eq!(local_image_mime(b"unknown"), None);
    }
}
