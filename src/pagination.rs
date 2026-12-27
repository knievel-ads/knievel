use base64::Engine;
use serde::Deserialize;

pub const DEFAULT_LIMIT: i64 = 50;
pub const MAX_LIMIT: i64 = 500;

#[derive(Debug, Deserialize)]
struct CursorState {
    kind: String,
    last_id: i64,
}

#[derive(Debug)]
pub enum PaginationError {
    InvalidLimit(String),
    InvalidCursor(String),
    CursorEncoding(base64::DecodeError),
    CursorShape(serde_json::Error),
}

impl PaginationError {
    pub fn code(&self) -> &'static str {
        match self {
            PaginationError::InvalidLimit(_) => "invalid_limit",
            PaginationError::CursorEncoding(_)
            | PaginationError::CursorShape(_)
            | PaginationError::InvalidCursor(_) => "invalid_cursor",
        }
    }
    pub fn message(&self) -> &str {
        match self {
            PaginationError::InvalidLimit(s) | PaginationError::InvalidCursor(s) => s,
            PaginationError::CursorEncoding(_) => "not valid base64url",
            PaginationError::CursorShape(_) => "not a knievel cursor",
        }
    }
}

pub fn resolve(
    limit: Option<i64>,
    cursor: Option<&str>,
    expected_kind: &str,
) -> Result<Resolved, PaginationError> {
    let effective_limit = match limit {
        None => DEFAULT_LIMIT,
        Some(n) if n < 1 => {
            return Err(PaginationError::InvalidLimit("limit must be >= 1".into()));
        }
        Some(n) if n > MAX_LIMIT => {
            return Err(PaginationError::InvalidLimit(format!(
                "limit must be <= {MAX_LIMIT}"
            )));
        }
        Some(n) => n,
    };

    let after_id = match cursor {
        None => None,
        Some(s) => Some(decode(s, expected_kind)?.last_id),
    };

    Ok(Resolved {
        after_id,
        effective_limit,
        bumped_limit: effective_limit + 1,
    })
}

#[derive(Debug)]
pub struct Resolved {
    pub after_id: Option<i64>,
    pub effective_limit: i64,
    // One row past the page tells whether there is another page.
    pub bumped_limit: i64,
}

pub fn next_cursor<T>(
    rows: &[T],
    resolved: &Resolved,
    expected_kind: &str,
    last_id_of: impl Fn(&T) -> i64,
) -> Option<String> {
    if (rows.len() as i64) <= resolved.effective_limit {
        return None;
    }
    let last = &rows[(resolved.effective_limit - 1) as usize];
    Some(encode(&CursorState {
        kind: expected_kind.into(),
        last_id: last_id_of(last),
    }))
}

fn encode(state: &CursorState) -> String {
    let json = serde_json::json!({ "kind": state.kind, "last_id": state.last_id }).to_string();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
}

fn decode(raw: &str, expected_kind: &str) -> Result<CursorState, PaginationError> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw.as_bytes())
        .map_err(PaginationError::CursorEncoding)?;
    let state: CursorState =
        serde_json::from_slice(&bytes).map_err(PaginationError::CursorShape)?;
    if state.kind != expected_kind {
        return Err(PaginationError::InvalidCursor(format!(
            "cursor kind {:?} does not match endpoint {:?}",
            state.kind, expected_kind
        )));
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_cursor() {
        let s = encode(&CursorState {
            kind: "advertisers".into(),
            last_id: 12345,
        });
        let back = decode(&s, "advertisers").unwrap();
        assert_eq!(back.last_id, 12345);
        assert_eq!(back.kind, "advertisers");
    }

    #[test]
    fn cursor_kind_mismatch_rejected() {
        let s = encode(&CursorState {
            kind: "advertisers".into(),
            last_id: 99,
        });
        let e = decode(&s, "campaigns").unwrap_err();
        assert_eq!(e.code(), "invalid_cursor");
        assert!(e.message().contains("advertisers"));
        assert!(e.message().contains("campaigns"));
    }

    #[test]
    fn corrupt_cursor_rejected() {
        let e = decode("not-base64-!!!", "advertisers").unwrap_err();
        assert_eq!(e.code(), "invalid_cursor");
    }

    #[test]
    fn cursor_payload_shape_rejected() {
        let bad = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"hello");
        let e = decode(&bad, "advertisers").unwrap_err();
        assert_eq!(e.code(), "invalid_cursor");
    }

    #[test]
    fn limit_defaults() {
        let r = resolve(None, None, "advertisers").unwrap();
        assert_eq!(r.effective_limit, DEFAULT_LIMIT);
        assert_eq!(r.bumped_limit, DEFAULT_LIMIT + 1);
        assert!(r.after_id.is_none());
    }

    #[test]
    fn limit_zero_rejected() {
        let e = resolve(Some(0), None, "advertisers").unwrap_err();
        assert_eq!(e.code(), "invalid_limit");
    }

    #[test]
    fn limit_negative_rejected() {
        let e = resolve(Some(-1), None, "advertisers").unwrap_err();
        assert_eq!(e.code(), "invalid_limit");
    }

    #[test]
    fn limit_overcap_rejected() {
        let e = resolve(Some(MAX_LIMIT + 1), None, "advertisers").unwrap_err();
        assert_eq!(e.code(), "invalid_limit");
    }

    #[test]
    fn limit_at_cap_accepted() {
        let r = resolve(Some(MAX_LIMIT), None, "advertisers").unwrap();
        assert_eq!(r.effective_limit, MAX_LIMIT);
    }

    #[test]
    fn cursor_round_trip_through_resolve() {
        let c = encode(&CursorState {
            kind: "advertisers".into(),
            last_id: 42,
        });
        let r = resolve(Some(10), Some(&c), "advertisers").unwrap();
        assert_eq!(r.after_id, Some(42));
        assert_eq!(r.effective_limit, 10);
    }

    #[test]
    fn next_cursor_when_more_rows() {
        let rows = vec![10_i64, 9, 8, 7, 6, 5];
        let r = Resolved {
            after_id: None,
            effective_limit: 5,
            bumped_limit: 6,
        };
        let c = next_cursor(&rows, &r, "advertisers", |x| *x).expect("more pages");
        let decoded = decode(&c, "advertisers").unwrap();
        assert_eq!(decoded.last_id, 6);
    }

    #[test]
    fn next_cursor_when_exact_page() {
        let rows = vec![10_i64, 9, 8, 7, 6];
        let r = Resolved {
            after_id: None,
            effective_limit: 5,
            bumped_limit: 6,
        };
        assert!(next_cursor(&rows, &r, "advertisers", |x| *x).is_none());
    }

    #[test]
    fn next_cursor_when_partial_page() {
        let rows = vec![10_i64, 9, 8];
        let r = Resolved {
            after_id: None,
            effective_limit: 5,
            bumped_limit: 6,
        };
        assert!(next_cursor(&rows, &r, "advertisers", |x| *x).is_none());
    }
}
