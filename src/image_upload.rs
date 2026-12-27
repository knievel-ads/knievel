pub const MAX_BYTES: usize = 40 * 1024 * 1024;

// SVG is left out because it can carry script.
pub const ALLOWED_MIME: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
    "image/avif",
];

pub fn sniff_mime(buf: &[u8]) -> Option<&'static str> {
    if buf.len() < 12 {
        return None;
    }
    if buf[0] == 0xFF && buf[1] == 0xD8 && buf[2] == 0xFF {
        return Some("image/jpeg");
    }
    if &buf[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if &buf[0..6] == b"GIF87a" || &buf[0..6] == b"GIF89a" {
        return Some("image/gif");
    }
    if &buf[0..4] == b"RIFF" && &buf[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if &buf[4..8] == b"ftyp" && &buf[8..12] == b"avif" {
        return Some("image/avif");
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
pub enum UploadError {
    PayloadTooLarge,
    UnsupportedMediaType,
    DisallowedMime,
}

impl UploadError {
    pub fn http_status(&self) -> u16 {
        match self {
            UploadError::PayloadTooLarge => 413,
            UploadError::UnsupportedMediaType => 415,
            UploadError::DisallowedMime => 415,
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            UploadError::PayloadTooLarge => "payload_too_large",
            UploadError::UnsupportedMediaType => "unsupported_media_type",
            UploadError::DisallowedMime => "disallowed_mime",
        }
    }
}

pub struct InMemoryStore {
    objects: std::sync::Mutex<std::collections::HashMap<String, (String, Vec<u8>)>>,
}

impl Default for InMemoryStore {
    fn default() -> Self {
        Self {
            objects: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl InMemoryStore {
    pub fn put(&self, key: &str, mime: &str, bytes: &[u8]) -> String {
        let mut g = self
            .objects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.insert(key.into(), (mime.into(), bytes.to_vec()));
        format!("memory://{key}")
    }
}

pub fn storage_key(project_id: &str, creative_id: i64, uuid: &str, mime: &str) -> String {
    let ext = match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/avif" => "avif",
        _ => "bin",
    };
    format!("projects/{project_id}/creatives/{creative_id}/{uuid}.{ext}")
}

pub fn validate(declared_mime: Option<&str>, body: &[u8]) -> Result<&'static str, UploadError> {
    if body.len() > MAX_BYTES {
        return Err(UploadError::PayloadTooLarge);
    }
    let sniffed = sniff_mime(body).ok_or(UploadError::UnsupportedMediaType)?;
    if !ALLOWED_MIME.contains(&sniffed) {
        return Err(UploadError::DisallowedMime);
    }
    if let Some(declared) = declared_mime {
        if declared != sniffed {
            return Err(UploadError::UnsupportedMediaType);
        }
    }
    Ok(sniffed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg_bytes() -> Vec<u8> {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
        v.resize(64, 0);
        v
    }
    fn png_bytes() -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.resize(64, 0);
        v
    }
    fn gif_bytes() -> Vec<u8> {
        let mut v = b"GIF89a".to_vec();
        v.resize(64, 0);
        v
    }
    fn webp_bytes() -> Vec<u8> {
        let mut v = b"RIFF\0\0\0\0WEBPVP8 ".to_vec();
        v.resize(64, 0);
        v
    }
    fn avif_bytes() -> Vec<u8> {
        let mut v = vec![0; 4];
        v.extend_from_slice(b"ftyp");
        v.extend_from_slice(b"avif");
        v.resize(64, 0);
        v
    }
    fn svg_bytes() -> Vec<u8> {
        b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()
    }

    #[test]
    fn sniffs_each_allowed_format() {
        assert_eq!(sniff_mime(&jpeg_bytes()), Some("image/jpeg"));
        assert_eq!(sniff_mime(&png_bytes()), Some("image/png"));
        assert_eq!(sniff_mime(&gif_bytes()), Some("image/gif"));
        assert_eq!(sniff_mime(&webp_bytes()), Some("image/webp"));
        assert_eq!(sniff_mime(&avif_bytes()), Some("image/avif"));
    }

    #[test]
    fn svg_is_rejected() {
        let body = svg_bytes();
        let r = validate(Some("image/svg+xml"), &body);
        assert!(matches!(r, Err(UploadError::UnsupportedMediaType)));
    }

    #[test]
    fn declared_mismatch_is_415() {
        let body = png_bytes();
        let r = validate(Some("image/jpeg"), &body);
        assert_eq!(r, Err(UploadError::UnsupportedMediaType));
    }

    #[test]
    fn validate_happy_path_returns_canonical() {
        let body = jpeg_bytes();
        let m = validate(Some("image/jpeg"), &body).unwrap();
        assert_eq!(m, "image/jpeg");
    }

    #[test]
    fn payload_too_large_rejected() {
        let body = vec![0xFFu8; MAX_BYTES + 1];
        let r = validate(Some("image/jpeg"), &body);
        assert_eq!(r, Err(UploadError::PayloadTooLarge));
    }

    #[test]
    fn storage_key_format() {
        let k = storage_key("pj_a", 42, "u1", "image/png");
        assert_eq!(k, "projects/pj_a/creatives/42/u1.png");
    }

    #[test]
    fn in_memory_store_put_round_trip() {
        let s = InMemoryStore::default();
        let url = s.put("k1", "image/png", b"data");
        assert_eq!(url, "memory://k1");
    }

    #[test]
    fn http_status_mapping() {
        assert_eq!(UploadError::PayloadTooLarge.http_status(), 413);
        assert_eq!(UploadError::UnsupportedMediaType.http_status(), 415);
        assert_eq!(UploadError::DisallowedMime.http_status(), 415);
    }
}
