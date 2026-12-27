use std::time::{SystemTime, UNIX_EPOCH};

use poem::http::{header, StatusCode};
use poem::web::{Data, Path as PoemPath, Query};
use poem::{handler, Response};

use crate::events::{self, Event, EventKind as ChannelEventKind};
use crate::hmac::{self, EventKind, VerifyError, DEFAULT_TTL_SECS};
use crate::snapshot::Snapshot;
use crate::state::AppState;

const TRANSPARENT_GIF: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
    0xFF, 0xFF, 0xFF, 0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
];

#[derive(serde::Deserialize)]
pub struct ImpressionQuery {
    pub fmt: Option<String>,
}

#[handler]
pub async fn impression(
    state: Data<&AppState>,
    PoemPath(signed): PoemPath<String>,
    query: Query<ImpressionQuery>,
) -> Response {
    let want_gif = query.0.fmt.as_deref() == Some("gif");
    let snap = state.0.snapshot.read();
    // A tampered or expired URL still gets the success answer (`API.md` § 4).
    if let Ok((payload, project_id, org_id)) =
        verify_against_snapshot(&snap, &signed, EventKind::Impression)
    {
        emit_event(
            state.0,
            ChannelEventKind::Impression,
            &org_id,
            &project_id,
            &payload,
            snap.config_version,
        );
    }
    if want_gif {
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/gif")
            .body(TRANSPARENT_GIF.to_vec())
    } else {
        Response::builder().status(StatusCode::NO_CONTENT).finish()
    }
}

#[derive(serde::Deserialize)]
pub struct ClickQuery {
    pub u: Option<String>,
}

#[handler]
pub async fn click(
    state: Data<&AppState>,
    PoemPath(signed): PoemPath<String>,
    query: Query<ClickQuery>,
) -> Response {
    let snap = state.0.snapshot.read();
    let (payload, project_id, org_id) =
        match verify_against_snapshot(&snap, &signed, EventKind::Click) {
            Ok(t) => t,
            Err(_) => {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body("bad_signature")
            }
        };

    emit_event(
        state.0,
        ChannelEventKind::Click,
        &org_id,
        &project_id,
        &payload,
        snap.config_version,
    );

    let target = resolve_redirect(&snap, &project_id, payload.ad_id, query.0.u.as_deref());

    Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, target)
        .finish()
}

// `?u=` is ignored because the signed payload doesn't cover it, and following it would be an open
// redirect.
fn resolve_redirect(
    snap: &Snapshot,
    project_id: &str,
    ad_id: i64,
    signed_override: Option<&str>,
) -> String {
    let _ = signed_override;
    snap.projects
        .get(project_id)
        .and_then(|p| p.click_through_urls.get(&ad_id))
        .cloned()
        .unwrap_or_else(|| "/".to_string())
}

fn emit_event(
    state: &AppState,
    kind: ChannelEventKind,
    org_id: &str,
    project_id: &str,
    payload: &hmac::SignaturePayload,
    snapshot_version: i64,
) {
    let Some(sender) = state.events.as_ref() else {
        return;
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let dedup_kind = match kind {
        ChannelEventKind::Impression => hmac::EventKind::Impression,
        ChannelEventKind::Click => hmac::EventKind::Click,
        ChannelEventKind::Decision => return,
    };
    let dedup = hmac::dedup_key(project_id, dedup_kind, &payload.nonce);
    let event = Event {
        ts_ms: now_ms,
        org_id: org_id.to_string(),
        project_id: project_id.to_string(),
        kind,
        placement_id: None,
        site_id: None,
        zone_id: None,
        ad_id: Some(payload.ad_id),
        creative_id: if payload.creative_id == 0 {
            None
        } else {
            Some(payload.creative_id)
        },
        flight_id: None,
        campaign_id: None,
        advertiser_id: None,
        url: None,
        referrer_host: None,
        user_agent_hash: None,
        signature_nonce: Some(payload.nonce.to_vec()),
        dedup_key: Some(dedup.to_vec()),
        snapshot_version: Some(snapshot_version),
    };
    if let Err(events::SendError::ChannelSaturated | events::SendError::FlusherDown) =
        sender.try_send(event)
    {
        tracing::debug!(?kind, "event channel saturated; dropping ping");
    }
}

fn verify_against_snapshot(
    snap: &Snapshot,
    signed: &str,
    kind: EventKind,
) -> Result<(hmac::SignaturePayload, String, String), VerifyError> {
    let project_id = hmac::unverified_project_id(signed).ok_or(VerifyError::Malformed)?;
    let project = snap
        .projects
        .get(&project_id)
        .ok_or(VerifyError::BadSignature)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let payload = hmac::verify(
        signed,
        &project.hmac_secret,
        project.hmac_secret_previous.as_deref(),
        now,
        DEFAULT_TTL_SECS,
    )?;
    let _ = kind;
    Ok((payload, project_id, project.org_id_for_event.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hmac::SignaturePayload;

    #[test]
    fn peek_project_id_round_trips() {
        let p = SignaturePayload {
            project_id: "pj_demo000001".into(),
            ad_id: 1,
            creative_id: 2,
            placement_id_hash: [0u8; 16],
            issued_at_secs: 1_700_000_000,
            nonce: [0u8; 8],
        };
        let signed = hmac::sign(&p, b"secret");
        let pid = hmac::unverified_project_id(&signed).unwrap();
        assert_eq!(pid, "pj_demo000001");
    }

    #[test]
    fn peek_returns_none_on_garbage() {
        assert!(hmac::unverified_project_id("not-a-blob").is_none());
        assert_eq!(
            hmac::unverified_project_id("AAAA.BBBB"),
            Some(String::new())
        );
    }

    #[test]
    fn transparent_gif_is_43_bytes() {
        assert_eq!(TRANSPARENT_GIF.len(), 43);
    }

    fn snap_with_click_through(project_id: &str, ad_id: i64, url: &str) -> Snapshot {
        use crate::snapshot::ProjectSnapshot;
        use std::collections::HashMap;
        use std::sync::Arc;
        let mut click_through_urls = HashMap::new();
        click_through_urls.insert(ad_id, url.to_string());
        let mut projects = HashMap::new();
        projects.insert(
            project_id.to_string(),
            Arc::new(ProjectSnapshot {
                project_id: project_id.into(),
                org_id_for_event: "org_a".into(),
                click_through_urls,
                ..ProjectSnapshot::default()
            }),
        );
        Snapshot {
            config_version: 1,
            projects,
        }
    }

    #[test]
    fn resolve_redirect_returns_creative_url_when_known() {
        let snap = snap_with_click_through("pj_a", 42, "https://acme.example/sale");
        assert_eq!(
            resolve_redirect(&snap, "pj_a", 42, None),
            "https://acme.example/sale"
        );
    }

    #[test]
    fn resolve_redirect_falls_through_when_unknown() {
        let snap = snap_with_click_through("pj_a", 42, "https://acme.example/sale");
        assert_eq!(resolve_redirect(&snap, "pj_a", 99, None), "/");
        assert_eq!(resolve_redirect(&snap, "pj_b", 42, None), "/");
    }

    #[test]
    fn resolve_redirect_ignores_unsigned_override() {
        let snap = snap_with_click_through("pj_a", 42, "https://safe.example");
        assert_eq!(
            resolve_redirect(&snap, "pj_a", 42, Some("https://attacker.example")),
            "https://safe.example"
        );
    }
}
