use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;

use crate::auth::{Principal, Role, Scope};
use crate::config::{ClaimMappingConfig, ClaimMappingRule, JwtIssuerConfig};

#[derive(Debug, PartialEq, Eq)]
pub enum JwtError {
    Malformed,
    AlgorithmRejected,
    MissingKid,
    Signature,
    Issuer,
    Audience,
    Expired,
    ClaimMissing,
    ClaimMalformed,
}

#[derive(Clone, Debug)]
pub struct IssuerPolicy {
    pub issuer: String,
    pub audience: String,
    pub algorithms: Vec<String>,
    pub jwks_url: Option<String>,
    pub claim: String,
    pub claim_mapping: ClaimMappingConfig,
}

pub fn default_algorithms() -> Vec<String> {
    vec!["RS256".into(), "ES256".into(), "PS256".into()]
}

#[derive(Clone, Default)]
pub struct JwksCache {
    inner: Arc<RwLock<HashMap<String, CachedJwks>>>,
}

#[derive(Clone, Debug)]
struct CachedJwks {
    fetched_at_secs: u64,
    keys: Vec<JsonWebKey>,
}

impl JwksCache {
    pub fn new() -> Self {
        Self::default()
    }
    pub const TTL: Duration = Duration::from_secs(60 * 60);

    pub fn get(&self, issuer: &str) -> Option<Vec<JsonWebKey>> {
        let g = self.inner.read().ok()?;
        let entry = g.get(issuer)?;
        let now = now_secs();
        if now.saturating_sub(entry.fetched_at_secs) > Self::TTL.as_secs() {
            return None;
        }
        Some(entry.keys.clone())
    }

    pub fn insert(&self, issuer: &str, keys: Vec<JsonWebKey>) {
        let now = now_secs();
        if let Ok(mut g) = self.inner.write() {
            g.insert(
                issuer.into(),
                CachedJwks {
                    fetched_at_secs: now,
                    keys,
                },
            );
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct JsonWebKey {
    pub kid: String,
    pub kty: String,
    pub alg: Option<String>,
    pub n: Option<String>,
    pub e: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct JwtHeader {
    pub alg: String,
    pub kid: Option<String>,
    pub typ: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StandardClaims {
    pub iss: String,
    pub aud: serde_json::Value,
    #[serde(default)]
    pub exp: Option<i64>,
    #[serde(default)]
    pub nbf: Option<i64>,
    #[serde(default)]
    pub iat: Option<i64>,
    pub sub: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct KnievelClaim {
    pub scope: String,
    pub org_id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub role: String,
}

pub fn validate(
    token: &str,
    policies: &[IssuerPolicy],
    now_secs: i64,
) -> Result<Principal, JwtError> {
    let parts: Vec<&str> = token.splitn(3, '.').collect();
    if parts.len() != 3 {
        return Err(JwtError::Malformed);
    }
    let header_bytes = URL_SAFE_NO_PAD.decode(parts[0]).map_err(malformed)?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).map_err(malformed)?;
    let header: JwtHeader = serde_json::from_slice(&header_bytes).map_err(malformed)?;

    // `alg: none` and `HS*` are refused before the issuer lookup, so no issuer policy can let an
    // unsigned token in.
    let alg_lower = header.alg.to_ascii_lowercase();
    if alg_lower == "none" {
        return Err(JwtError::AlgorithmRejected);
    }
    if alg_lower.starts_with("hs") {
        return Err(JwtError::AlgorithmRejected);
    }
    if header.kid.is_none() {
        return Err(JwtError::MissingKid);
    }

    let standard: StandardClaims = serde_json::from_slice(&payload_bytes).map_err(malformed)?;
    let policy = policies
        .iter()
        .find(|p| p.issuer == standard.iss)
        .ok_or(JwtError::Issuer)?;

    if !policy.algorithms.contains(&header.alg) {
        return Err(JwtError::AlgorithmRejected);
    }
    if !audience_contains(&standard.aud, &policy.audience) {
        return Err(JwtError::Audience);
    }
    let skew = 30;
    if let Some(exp) = standard.exp {
        if now_secs - skew > exp {
            return Err(JwtError::Expired);
        }
    }
    if let Some(nbf) = standard.nbf {
        if now_secs + skew < nbf {
            return Err(JwtError::Expired);
        }
    }
    if let Some(iat) = standard.iat {
        if now_secs + skew < iat {
            return Err(JwtError::Expired);
        }
    }

    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes).map_err(malformed)?;
    match payload.get(&policy.claim) {
        Some(raw_claim) => {
            let claim: KnievelClaim =
                serde_json::from_value(raw_claim.clone()).map_err(claim_malformed)?;
            principal_from_knievel_claim(claim, standard.sub.as_deref())
        }
        None if !policy.claim_mapping.rules.is_empty() => principal_from_claim_mapping(
            &payload,
            &policy.claim_mapping.rules,
            standard.sub.as_deref(),
        ),
        None => Err(JwtError::ClaimMissing),
    }
}

fn audience_contains(aud: &serde_json::Value, want: &str) -> bool {
    match aud {
        serde_json::Value::String(s) => s == want,
        serde_json::Value::Array(items) => items
            .iter()
            .any(|v| v.as_str().map(|s| s == want).unwrap_or(false)),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::Object(_) => false,
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn principal_from_knievel_claim(
    claim: KnievelClaim,
    sub: Option<&str>,
) -> Result<Principal, JwtError> {
    let scope = match claim.scope.as_str() {
        "org" => Scope::Org,
        "project" => Scope::Project,
        _ => return Err(JwtError::ClaimMalformed),
    };
    let role: Role = claim.role.parse().map_err(claim_malformed)?;
    Ok(Principal {
        actor_id: format!("jwt:{}", sub.unwrap_or_default()),
        org_id: claim.org_id,
        project_id: claim.project_id,
        scope,
        role,
        token_type: crate::auth::TokenType::Jwt,
    })
}

fn principal_from_claim_mapping(
    claims: &serde_json::Value,
    rules: &[ClaimMappingRule],
    sub: Option<&str>,
) -> Result<Principal, JwtError> {
    let rule = rules
        .iter()
        .find(|r| {
            r.match_claims
                .iter()
                .all(|(k, v)| claims.get(k).and_then(|c| c.as_str()) == Some(v.as_str()))
        })
        .ok_or(JwtError::ClaimMissing)?;
    let scope = match rule.principal.scope.as_str() {
        "org" => Scope::Org,
        "project" => Scope::Project,
        _ => return Err(JwtError::ClaimMalformed),
    };
    let role: Role = rule.principal.role.parse().map_err(claim_malformed)?;
    Ok(Principal {
        actor_id: format!("jwt:{}", sub.unwrap_or_default()),
        org_id: rule.principal.org_id.clone(),
        project_id: rule.principal.project_id.clone(),
        scope,
        role,
        token_type: crate::auth::TokenType::Jwt,
    })
}

#[derive(Clone)]
pub struct JwtVerifier {
    inner: Arc<JwtVerifierInner>,
}

impl Default for JwtVerifier {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

struct JwtVerifierInner {
    policies: Vec<JwtIssuerConfig>,
    cache: JwksCache,
    http: reqwest::Client,
}

#[derive(Debug, thiserror::Error)]
enum JwksError {
    #[error("OIDC discovery failed")]
    Discovery(#[source] reqwest::Error),
    #[error("OIDC discovery document has no jwks_uri")]
    NoJwksUri,
    #[error("JWKS fetch failed")]
    Fetch(#[source] reqwest::Error),
    #[error("JWKS document has no keys")]
    NoKeys,
    #[error("JWKS keys are malformed")]
    Parse(#[source] serde_json::Error),
    #[error("JWKS has no key with this kid")]
    KeyNotFound,
}

fn malformed(cause: impl Error) -> JwtError {
    tracing::debug!(error = %cause, "JWT is malformed");
    JwtError::Malformed
}

fn claim_malformed(cause: impl Error) -> JwtError {
    tracing::debug!(error = %cause, "JWT authorization claim is malformed");
    JwtError::ClaimMalformed
}

impl JwtVerifier {
    pub fn new(policies: Vec<JwtIssuerConfig>) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(JwtVerifierInner {
                policies,
                cache: JwksCache::new(),
                http,
            }),
        }
    }

    pub fn is_enabled(&self) -> bool {
        !self.inner.policies.is_empty()
    }

    pub fn policies(&self) -> &[JwtIssuerConfig] {
        &self.inner.policies
    }

    pub async fn verify(&self, token: &str) -> Result<Principal, JwtError> {
        let header = jsonwebtoken::decode_header(token).map_err(malformed)?;
        if matches!(
            header.alg,
            Algorithm::HS256 | Algorithm::HS384 | Algorithm::HS512
        ) {
            return Err(JwtError::AlgorithmRejected);
        }
        let kid = header.kid.as_deref().ok_or(JwtError::MissingKid)?;

        let parts: Vec<&str> = token.splitn(3, '.').collect();
        if parts.len() != 3 {
            return Err(JwtError::Malformed);
        }
        let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).map_err(malformed)?;
        let standard: StandardClaims = serde_json::from_slice(&payload_bytes).map_err(malformed)?;
        let policy = self
            .inner
            .policies
            .iter()
            .find(|p| p.issuer == standard.iss)
            .ok_or(JwtError::Issuer)?;

        let alg_str = format!("{:?}", header.alg);
        if !policy.algorithms.iter().any(|a| a == &alg_str) {
            return Err(JwtError::AlgorithmRejected);
        }

        let jwk = self
            .lookup_jwk(&policy.issuer, &policy.jwks_url, kid)
            .await
            .map_err(|err| {
                tracing::warn!(?err, issuer = %policy.issuer, "JWKS lookup failed");
                JwtError::Signature
            })?;

        let key = build_decoding_key(&jwk).ok_or(JwtError::Signature)?;

        let mut validation = Validation::new(header.alg);
        validation.set_issuer(&[&policy.issuer]);
        validation.set_audience(&[&policy.audience]);
        validation.leeway = 30;
        let token_data = jsonwebtoken::decode::<serde_json::Value>(token, &key, &validation)
            .map_err(|err| {
                use jsonwebtoken::errors::ErrorKind::*;
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "jsonwebtoken adds error kinds without notice, and each refuses the token"
                )]
                match err.kind() {
                    InvalidAudience => JwtError::Audience,
                    InvalidIssuer => JwtError::Issuer,
                    ExpiredSignature | ImmatureSignature => JwtError::Expired,
                    InvalidSignature | RsaFailedSigning | InvalidAlgorithm => JwtError::Signature,
                    _ => {
                        tracing::debug!(?err, "JWT decode failed");
                        JwtError::Signature
                    }
                }
            })?;

        match token_data.claims.get(&policy.claim) {
            Some(raw_claim) => {
                let claim: KnievelClaim =
                    serde_json::from_value(raw_claim.clone()).map_err(claim_malformed)?;
                principal_from_knievel_claim(claim, standard.sub.as_deref())
            }
            None if !policy.claim_mapping.rules.is_empty() => principal_from_claim_mapping(
                &token_data.claims,
                &policy.claim_mapping.rules,
                standard.sub.as_deref(),
            ),
            None => Err(JwtError::ClaimMissing),
        }
    }

    async fn lookup_jwk(
        &self,
        issuer: &str,
        configured_jwks_url: &str,
        kid: &str,
    ) -> Result<JsonWebKey, JwksError> {
        if let Some(keys) = self.inner.cache.get(issuer) {
            if let Some(k) = keys.iter().find(|k| k.kid == kid).cloned() {
                return Ok(k);
            }
        }
        let keys = self.fetch_jwks(issuer, configured_jwks_url).await?;
        let k = keys
            .iter()
            .find(|k| k.kid == kid)
            .cloned()
            .ok_or(JwksError::KeyNotFound)?;
        self.inner.cache.insert(issuer, keys);
        Ok(k)
    }

    async fn fetch_jwks(
        &self,
        issuer: &str,
        configured_jwks_url: &str,
    ) -> Result<Vec<JsonWebKey>, JwksError> {
        let jwks_url = if !configured_jwks_url.is_empty() {
            configured_jwks_url.to_string()
        } else {
            let trimmed = issuer.trim_end_matches('/');
            let cfg_url = format!("{trimmed}/.well-known/openid-configuration");
            let cfg: serde_json::Value = self
                .inner
                .http
                .get(&cfg_url)
                .send()
                .await
                .map_err(JwksError::Discovery)?
                .error_for_status()
                .map_err(JwksError::Discovery)?
                .json()
                .await
                .map_err(JwksError::Discovery)?;
            cfg.get("jwks_uri")
                .and_then(|v| v.as_str())
                .ok_or(JwksError::NoJwksUri)?
                .to_string()
        };

        let body: serde_json::Value = self
            .inner
            .http
            .get(&jwks_url)
            .send()
            .await
            .map_err(JwksError::Fetch)?
            .error_for_status()
            .map_err(JwksError::Fetch)?
            .json()
            .await
            .map_err(JwksError::Fetch)?;
        let keys_raw = body.get("keys").cloned().ok_or(JwksError::NoKeys)?;
        serde_json::from_value(keys_raw).map_err(JwksError::Parse)
    }
}

fn build_decoding_key(jwk: &JsonWebKey) -> Option<DecodingKey> {
    match jwk.kty.as_str() {
        "RSA" => {
            let n = jwk.n.as_deref()?;
            let e = jwk.e.as_deref()?;
            DecodingKey::from_rsa_components(n, e).ok()
        }
        // `default_algorithms` allows `ES256`, but EC keys aren't decoded here, so a token signed
        // with one is refused.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_token(header: serde_json::Value, payload: serde_json::Value) -> String {
        let h = URL_SAFE_NO_PAD.encode(header.to_string());
        let p = URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("{h}.{p}.")
    }

    fn policy() -> IssuerPolicy {
        IssuerPolicy {
            issuer: "https://issuer.test".into(),
            audience: "knievel".into(),
            algorithms: default_algorithms(),
            jwks_url: None,
            claim: "knievel".into(),
            claim_mapping: ClaimMappingConfig::default(),
        }
    }

    fn policy_with_sa_mapping() -> IssuerPolicy {
        let mut match_claims = std::collections::BTreeMap::new();
        match_claims.insert(
            "sub".to_string(),
            "system:serviceaccount:rx-prod:rx-rails".to_string(),
        );
        IssuerPolicy {
            issuer: "https://kubernetes.default.svc.cluster.local".into(),
            audience: "knievel".into(),
            algorithms: default_algorithms(),
            jwks_url: None,
            claim: "knievel".into(),
            claim_mapping: ClaimMappingConfig {
                rules: vec![ClaimMappingRule {
                    match_claims,
                    principal: crate::config::ClaimPrincipal {
                        scope: "org".into(),
                        org_id: "scientist-com-prod".into(),
                        project_id: None,
                        role: "editor".into(),
                    },
                }],
            },
        }
    }

    #[test]
    fn rejects_alg_none() {
        let t = make_token(
            serde_json::json!({"alg": "none", "kid": "k1"}),
            serde_json::json!({}),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::AlgorithmRejected)
        ));
    }

    #[test]
    fn rejects_hs256() {
        let t = make_token(
            serde_json::json!({"alg": "HS256", "kid": "k1"}),
            serde_json::json!({}),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::AlgorithmRejected)
        ));
    }

    #[test]
    fn rejects_missing_kid() {
        let t = make_token(
            serde_json::json!({"alg": "RS256"}),
            serde_json::json!({"iss": "x", "aud": "y"}),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::MissingKid)
        ));
    }

    #[test]
    fn rejects_unknown_issuer() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({"iss": "https://other.test", "aud": "knievel"}),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::Issuer)
        ));
    }

    #[test]
    fn rejects_wrong_audience() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({"iss": "https://issuer.test", "aud": "not-knievel"}),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::Audience)
        ));
    }

    #[test]
    fn audience_array_membership() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://issuer.test",
                "aud": ["other", "knievel"],
                "knievel": {"scope": "org", "org_id": "o", "role": "editor"}
            }),
        );
        let p = validate(&t, &[policy()], 0).unwrap();
        assert_eq!(p.org_id, "o");
        assert_eq!(p.role, Role::Editor);
    }

    #[test]
    fn rejects_expired_with_clock_skew() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://issuer.test",
                "aud": "knievel",
                "exp": 100,
                "knievel": {"scope": "org", "org_id": "o", "role": "editor"}
            }),
        );
        assert!(matches!(
            validate(&t, &[policy()], 200),
            Err(JwtError::Expired)
        ));
        let p = validate(&t, &[policy()], 110).unwrap();
        assert_eq!(p.role, Role::Editor);
    }

    #[test]
    fn rejects_missing_claim() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://issuer.test",
                "aud": "knievel",
            }),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::ClaimMissing)
        ));
    }

    #[test]
    fn rejects_malformed_claim() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://issuer.test",
                "aud": "knievel",
                "knievel": {"scope": "bogus", "org_id": "o", "role": "editor"}
            }),
        );
        assert!(matches!(
            validate(&t, &[policy()], 0),
            Err(JwtError::ClaimMalformed)
        ));
    }

    #[test]
    fn happy_path_yields_principal() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://issuer.test",
                "aud": "knievel",
                "sub": "user-1",
                "knievel": {
                    "scope": "project",
                    "org_id": "o",
                    "project_id": "pj_1",
                    "role": "admin"
                }
            }),
        );
        let p = validate(&t, &[policy()], 0).unwrap();
        assert_eq!(p.actor_id, "jwt:user-1");
        assert_eq!(p.org_id, "o");
        assert_eq!(p.project_id.as_deref(), Some("pj_1"));
        assert_eq!(p.scope, Scope::Project);
        assert_eq!(p.role, Role::Admin);
    }

    #[test]
    fn claim_mapping_synthesizes_principal_from_sub() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://kubernetes.default.svc.cluster.local",
                "aud": "knievel",
                "sub": "system:serviceaccount:rx-prod:rx-rails"
            }),
        );
        let p = validate(&t, &[policy_with_sa_mapping()], 0).unwrap();
        assert_eq!(p.org_id, "scientist-com-prod");
        assert_eq!(p.scope, Scope::Org);
        assert_eq!(p.role, Role::Editor);
        assert_eq!(p.project_id, None);
        assert_eq!(p.actor_id, "jwt:system:serviceaccount:rx-prod:rx-rails");
    }

    #[test]
    fn claim_mapping_no_matching_rule_is_claim_missing() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://kubernetes.default.svc.cluster.local",
                "aud": "knievel",
                "sub": "system:serviceaccount:other-ns:stranger"
            }),
        );
        assert!(matches!(
            validate(&t, &[policy_with_sa_mapping()], 0),
            Err(JwtError::ClaimMissing)
        ));
    }

    #[test]
    fn verbatim_knievel_claim_takes_precedence_over_mapping() {
        let t = make_token(
            serde_json::json!({"alg": "RS256", "kid": "k1"}),
            serde_json::json!({
                "iss": "https://kubernetes.default.svc.cluster.local",
                "aud": "knievel",
                "sub": "system:serviceaccount:rx-prod:rx-rails",
                "knievel": {"scope": "project", "org_id": "o", "project_id": "pj_9", "role": "admin"}
            }),
        );
        let p = validate(&t, &[policy_with_sa_mapping()], 0).unwrap();
        assert_eq!(p.org_id, "o");
        assert_eq!(p.project_id.as_deref(), Some("pj_9"));
        assert_eq!(p.role, Role::Admin);
    }

    #[test]
    fn jwks_cache_round_trip() {
        let c = JwksCache::new();
        assert!(c.get("iss").is_none());
        c.insert(
            "iss",
            vec![JsonWebKey {
                kid: "k1".into(),
                kty: "RSA".into(),
                alg: Some("RS256".into()),
                n: None,
                e: None,
            }],
        );
        let keys = c.get("iss").unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].kid, "k1");
    }
}
