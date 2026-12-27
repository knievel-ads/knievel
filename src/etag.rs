use poem::http::{header, HeaderMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfMatchError {
    Mismatch,
}

impl IfMatchError {
    pub fn code(self) -> &'static str {
        "precondition_failed"
    }
    pub fn message(self) -> &'static str {
        "If-Match header does not match the current resource etag"
    }
}

pub fn check_if_match(headers: &HeaderMap, current_etag: &str) -> Result<(), IfMatchError> {
    let Some(raw) = headers.get(header::IF_MATCH) else {
        return Ok(());
    };
    let Ok(value) = raw.to_str() else {
        return Err(IfMatchError::Mismatch);
    };
    check_if_match_value(Some(value), current_etag)
}

pub fn check_if_match_value(value: Option<&str>, current_etag: &str) -> Result<(), IfMatchError> {
    let Some(value) = value else {
        return Ok(());
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed == "*" {
        return Ok(());
    }
    for tag in trimmed.split(',') {
        let candidate = tag.trim().trim_matches('"');
        if candidate == current_etag {
            return Ok(());
        }
    }
    Err(IfMatchError::Mismatch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use poem::http::{HeaderMap, HeaderValue};

    #[test]
    fn absent_header_passes() {
        let headers = HeaderMap::new();
        assert!(check_if_match(&headers, "abc123").is_ok());
        assert!(check_if_match_value(None, "abc123").is_ok());
        assert!(check_if_match_value(Some(""), "abc123").is_ok());
    }

    #[test]
    fn matching_etag_passes() {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_MATCH, HeaderValue::from_static("abc123"));
        assert!(check_if_match(&headers, "abc123").is_ok());
    }

    #[test]
    fn mismatched_etag_fails() {
        let mut headers = HeaderMap::new();
        headers.insert(header::IF_MATCH, HeaderValue::from_static("abc123"));
        assert_eq!(
            check_if_match(&headers, "def456"),
            Err(IfMatchError::Mismatch)
        );
    }

    #[test]
    fn wildcard_matches_any_etag() {
        assert!(check_if_match_value(Some("*"), "abc123").is_ok());
        assert!(check_if_match_value(Some("*"), "anything").is_ok());
    }

    #[test]
    fn quoted_form_is_accepted() {
        assert!(check_if_match_value(Some("\"abc123\""), "abc123").is_ok());
    }

    #[test]
    fn comma_separated_list_matches_any() {
        assert!(check_if_match_value(Some("\"old\", \"abc123\""), "abc123").is_ok());
        assert_eq!(
            check_if_match_value(Some("\"old\", \"older\""), "abc123"),
            Err(IfMatchError::Mismatch)
        );
    }

    #[test]
    fn error_carries_public_code_and_message() {
        let e = IfMatchError::Mismatch;
        assert_eq!(e.code(), "precondition_failed");
        assert!(e.message().contains("If-Match"));
    }
}
