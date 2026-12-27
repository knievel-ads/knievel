use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::digest::{Digest, Key, KeyInit};
use hmac::{Mac, SimpleHmac};
use sha2::Sha256;

type HmacSha256 = SimpleHmac<Sha256>;

pub const DEFAULT_TTL_SECS: u64 = 24 * 60 * 60;
pub const ROTATION_OVERLAP_SECS: u64 = 8 * 60 * 60;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    Impression,
    Click,
}

impl EventKind {
    pub fn as_byte(self) -> u8 {
        match self {
            EventKind::Impression => 1,
            EventKind::Click => 2,
        }
    }

    pub fn url_letter(self) -> &'static str {
        match self {
            EventKind::Impression => "i",
            EventKind::Click => "c",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignaturePayload {
    pub project_id: String,
    pub ad_id: i64,
    pub creative_id: i64,
    pub placement_id_hash: [u8; 16],
    pub issued_at_secs: u64,
    pub nonce: [u8; 8],
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError {
    Encoding(base64::DecodeError),
    Malformed,
    BadSignature,
    Expired,
}

fn keyed(secret: &[u8]) -> HmacSha256 {
    let mut key = Key::<HmacSha256>::default();
    if secret.len() <= key.len() {
        key[..secret.len()].copy_from_slice(secret);
    } else {
        let digest = Sha256::digest(secret);
        key[..digest.len()].copy_from_slice(&digest);
    }
    <HmacSha256 as KeyInit>::new(&key)
}

fn pack_record(p: &SignaturePayload) -> Vec<u8> {
    // Changing this layout breaks every URL already in flight.
    let pid = p.project_id.as_bytes();
    assert!(pid.len() <= u8::MAX as usize, "project_id too long");
    let mut out = Vec::with_capacity(1 + pid.len() + 8 + 8 + 16 + 8 + 8);
    out.push(pid.len() as u8);
    out.extend_from_slice(pid);
    out.extend_from_slice(&p.ad_id.to_be_bytes());
    out.extend_from_slice(&p.creative_id.to_be_bytes());
    out.extend_from_slice(&p.placement_id_hash);
    out.extend_from_slice(&p.issued_at_secs.to_be_bytes());
    out.extend_from_slice(&p.nonce);
    out
}

fn unpack_record(buf: &[u8]) -> Option<SignaturePayload> {
    let (project_id, rest) = split_project_id(buf)?;
    let (ad_id, rest) = rest.split_first_chunk()?;
    let (creative_id, rest) = rest.split_first_chunk()?;
    let (placement_id_hash, rest) = rest.split_first_chunk()?;
    let (issued_at_secs, rest) = rest.split_first_chunk()?;
    let (nonce, _) = rest.split_first_chunk()?;
    Some(SignaturePayload {
        project_id: project_id.to_string(),
        ad_id: i64::from_be_bytes(*ad_id),
        creative_id: i64::from_be_bytes(*creative_id),
        placement_id_hash: *placement_id_hash,
        issued_at_secs: u64::from_be_bytes(*issued_at_secs),
        nonce: *nonce,
    })
}

// The caller needs the project to find the secret that verifies the record, so nothing here is
// trusted yet.
pub fn unverified_project_id(signed: &str) -> Option<String> {
    let (record, _) = signed.split_once('.')?;
    let record = URL_SAFE_NO_PAD.decode(record).ok()?;
    split_project_id(&record).map(|(project_id, _)| project_id.to_string())
}

fn split_project_id(record: &[u8]) -> Option<(&str, &[u8])> {
    let (&length, rest) = record.split_first()?;
    let (project_id, rest) = rest.split_at_checked(usize::from(length))?;
    Some((std::str::from_utf8(project_id).ok()?, rest))
}

pub fn sign(payload: &SignaturePayload, secret: &[u8]) -> String {
    let record = pack_record(payload);
    let mut mac = keyed(secret);
    mac.update(&record);
    let tag = mac.finalize().into_bytes();
    let r = URL_SAFE_NO_PAD.encode(&record);
    let m = URL_SAFE_NO_PAD.encode(tag);
    format!("{r}.{m}")
}

pub fn verify(
    signed: &str,
    current_secret: &[u8],
    previous_secret: Option<&[u8]>,
    now_secs: u64,
    ttl_secs: u64,
) -> Result<SignaturePayload, VerifyError> {
    let (r_b64, m_b64) = signed.split_once('.').ok_or(VerifyError::Malformed)?;
    let record = URL_SAFE_NO_PAD
        .decode(r_b64)
        .map_err(VerifyError::Encoding)?;
    let mac_bytes = URL_SAFE_NO_PAD
        .decode(m_b64)
        .map_err(VerifyError::Encoding)?;
    let payload = unpack_record(&record).ok_or(VerifyError::Malformed)?;

    let mut ok = mac_matches(&record, &mac_bytes, current_secret);
    if !ok {
        if let Some(prev) = previous_secret {
            ok = mac_matches(&record, &mac_bytes, prev);
        }
    }
    if !ok {
        return Err(VerifyError::BadSignature);
    }

    if now_secs.saturating_sub(payload.issued_at_secs) > ttl_secs {
        return Err(VerifyError::Expired);
    }
    Ok(payload)
}

fn mac_matches(record: &[u8], expected: &[u8], secret: &[u8]) -> bool {
    let mut mac = keyed(secret);
    mac.update(record);
    mac.verify_slice(expected).is_ok()
}

// Keyed on the project id and not the signing secret, so the key survives a secret rotation.
pub fn dedup_key(project_id: &str, kind: EventKind, nonce: &[u8; 8]) -> [u8; 16] {
    let mut mac = keyed(project_id.as_bytes());
    mac.update(&[kind.as_byte()]);
    mac.update(nonce);
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 16];
    out.copy_from_slice(&tag[..16]);
    out
}

pub fn placement_id_hash(project_id: &str, placement_id: &str) -> [u8; 16] {
    let mut mac = keyed(project_id.as_bytes());
    mac.update(placement_id.as_bytes());
    let tag = mac.finalize().into_bytes();
    let mut out = [0u8; 16];
    out.copy_from_slice(&tag[..16]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_of_any_length_signs_as_rfc_2104_says() {
        for length in [0, 1, 63, 64, 65, 200] {
            let secret = vec![7u8; length];
            let mut ours = keyed(&secret);
            let mut reference = <HmacSha256 as Mac>::new_from_slice(&secret).unwrap();
            ours.update(b"record");
            reference.update(b"record");
            assert_eq!(
                ours.finalize().into_bytes(),
                reference.finalize().into_bytes(),
                "key of {length} bytes"
            );
        }
    }

    fn payload() -> SignaturePayload {
        SignaturePayload {
            project_id: "pj_demo000001".into(),
            ad_id: 12_345,
            creative_id: 67_890,
            placement_id_hash: [9u8; 16],
            issued_at_secs: 1_700_000_000,
            nonce: [0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04],
        }
    }

    #[test]
    fn sign_verify_round_trip() {
        let p = payload();
        let secret = b"secret-1";
        let s = sign(&p, secret);
        let now = p.issued_at_secs + 100;
        let parsed = verify(&s, secret, None, now, DEFAULT_TTL_SECS).unwrap();
        assert_eq!(parsed, p);
    }

    #[test]
    fn tampered_signature_rejected() {
        let p = payload();
        let secret = b"secret-1";
        let mut s = sign(&p, secret);
        let last = s.pop().unwrap();
        s.push(if last == 'A' { 'B' } else { 'A' });
        let r = verify(&s, secret, None, p.issued_at_secs + 1, DEFAULT_TTL_SECS);
        assert_eq!(r, Err(VerifyError::BadSignature));
    }

    #[test]
    fn expired_signature_rejected() {
        let p = payload();
        let secret = b"secret-1";
        let s = sign(&p, secret);
        let now = p.issued_at_secs + DEFAULT_TTL_SECS + 1;
        assert_eq!(
            verify(&s, secret, None, now, DEFAULT_TTL_SECS),
            Err(VerifyError::Expired)
        );
    }

    #[test]
    fn rotation_overlap_old_url_verifies_under_previous_secret() {
        let p = payload();
        let old = b"secret-old";
        let new = b"secret-new";
        let s = sign(&p, old);
        let now = p.issued_at_secs + 60;
        let parsed = verify(&s, new, Some(old), now, DEFAULT_TTL_SECS).unwrap();
        assert_eq!(parsed, p);
        let r = verify(&s, new, None, now, DEFAULT_TTL_SECS);
        assert_eq!(r, Err(VerifyError::BadSignature));
    }

    #[test]
    fn dedup_key_stable_across_rotation() {
        let p = payload();
        let pid = &p.project_id;
        let dk1 = dedup_key(pid, EventKind::Impression, &p.nonce);
        let dk2 = dedup_key(pid, EventKind::Impression, &p.nonce);
        assert_eq!(dk1, dk2);
        let dk_click = dedup_key(pid, EventKind::Click, &p.nonce);
        assert_ne!(dk1, dk_click, "kind differentiates dedup slots");
    }

    #[test]
    fn dedup_key_per_project_isolated() {
        let nonce = [1u8; 8];
        let a = dedup_key("pj_a", EventKind::Impression, &nonce);
        let b = dedup_key("pj_b", EventKind::Impression, &nonce);
        assert_ne!(a, b, "different projects must not collide");
    }

    #[test]
    fn placement_id_hash_deterministic() {
        let h1 = placement_id_hash("pj_demo", "header");
        let h2 = placement_id_hash("pj_demo", "header");
        let h3 = placement_id_hash("pj_demo", "footer");
        assert_eq!(h1, h2);
        assert_ne!(h1, h3);
    }

    #[test]
    fn malformed_input_rejected() {
        let secret = b"secret";
        let now = 1_700_000_000;
        assert_eq!(
            verify("not-a-signed-url", secret, None, now, 60),
            Err(VerifyError::Malformed)
        );
        assert_eq!(
            verify("AAAA.BBBB", secret, None, now, 60),
            Err(VerifyError::Malformed)
        );
    }
}
