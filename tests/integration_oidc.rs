use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use poem::test::TestClient;
use poem::EndpointExt;
use std::time::{Duration, Instant};
use testcontainers::core::{CopyDataSource, IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, CopyTargetOptions, GenericImage, ImageExt};
use testlib::Result;

const KEYCLOAK_IMAGE: &str = "quay.io/keycloak/keycloak";
const KEYCLOAK_TAG: &str = "25.0";
const REALM_JSON: &[u8] = include_bytes!("fixtures/keycloak-realm.json");
const REALM_NAME: &str = "knievel-test";
const CLIENT_ID: &str = "knievel-test-client";
const TEST_USER: &str = "testuser";
const TEST_PASS: &str = "testpass";
const AUDIENCE: &str = "knievel";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keycloak_minted_jwt_round_trips_through_whoami() -> Result<()> {
    if !docker_reachable().await {
        eprintln!(
            "integration_oidc: skipping — Docker not reachable. \
             This test self-skips in sandboxed environments per \
             CLAUDE.md 'Sandbox limitations'."
        );
        return Ok(());
    }

    let kc = start_keycloak().await?;
    let issuer = kc.issuer_url();
    eprintln!("integration_oidc: keycloak issuer = {issuer}");

    let jwt = mint_password_grant_token(&issuer, CLIENT_ID, TEST_USER, TEST_PASS, AUDIENCE)
        .await
        .map_err(|e| format!("minting Keycloak access token: {e}"))?;
    eprintln!(
        "integration_oidc: minted jwt header={} (len={})",
        jwt.split('.').next().unwrap_or(""),
        jwt.len()
    );

    let cli = TestClient::new(build_app_with_issuer(&issuer));

    let resp = cli
        .get("/v1/whoami")
        .header("Authorization", format!("Bearer {jwt}"))
        .send()
        .await;
    resp.assert_status_is_ok();
    let body: serde_json::Value = resp.json().await.value().deserialize();
    assert_eq!(
        body["scope"], "org",
        "scope must come from the hardcoded knievel-claim in the realm fixture"
    );
    assert_eq!(
        body["org_id"], "scientist-com-pr",
        "org_id must come from the hardcoded knievel-claim — \
         drift here means the realm fixture has diverged from \
         infra/terraform/keycloak/client-knievel-pr.tf"
    );
    assert_eq!(
        body["role"], "editor",
        "role must round-trip from the claim"
    );
    assert_eq!(
        body["token_type"], "jwt",
        "token_type=jwt proves verify_bearer dispatched to JwtVerifier::verify, \
         not the opaque path"
    );
    let actor_id = body["actor_id"]
        .as_str()
        .expect("actor_id is a string")
        .to_string();
    assert!(
        actor_id.starts_with("jwt:"),
        "actor_id must be prefixed with `jwt:` for JWT principals; got {actor_id}"
    );

    let forged = forge_signature(&jwt);
    assert_ne!(forged, jwt, "forge must change the token");
    let resp = cli
        .get("/v1/whoami")
        .header("Authorization", format!("Bearer {forged}"))
        .send()
        .await;
    resp.assert_status(poem::http::StatusCode::UNAUTHORIZED);

    let unknown = mint_token_from_unrelated_key(&issuer, AUDIENCE)?;
    let resp = cli
        .get("/v1/whoami")
        .header("Authorization", format!("Bearer {unknown}"))
        .send()
        .await;
    resp.assert_status(poem::http::StatusCode::UNAUTHORIZED);

    Ok(())
}

async fn docker_reachable() -> bool {
    let probe = tokio::task::spawn_blocking(|| {
        std::process::Command::new("docker")
            .arg("info")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    });
    match tokio::time::timeout(Duration::from_secs(5), probe).await {
        Ok(Ok(Ok(status))) => status.success(),
        _ => false,
    }
}

struct KeycloakHandle {
    _container: ContainerAsync<GenericImage>,
    issuer: String,
}

impl KeycloakHandle {
    fn issuer_url(&self) -> String {
        self.issuer.clone()
    }
}

async fn start_keycloak() -> Result<KeycloakHandle> {
    let image = GenericImage::new(KEYCLOAK_IMAGE, KEYCLOAK_TAG)
        .with_exposed_port(8080.tcp())
        // Keycloak logs that it started before the realm import ends, so this waits for the
        // realm's own discovery document.
        .with_wait_for(WaitFor::message_on_stdout("Listening on:"))
        .with_wait_for(WaitFor::message_on_stdout("started in"))
        .with_env_var("KC_BOOTSTRAP_ADMIN_USERNAME", "admin")
        .with_env_var("KC_BOOTSTRAP_ADMIN_PASSWORD", "admin")
        .with_env_var("KC_HTTP_ENABLED", "true")
        .with_env_var("KC_HOSTNAME_STRICT", "false")
        .with_env_var("KC_HOSTNAME_STRICT_HTTPS", "false")
        .with_env_var("KC_LOG_LEVEL", "INFO")
        .with_cmd(["start-dev", "--import-realm"])
        .with_copy_to(
            CopyTargetOptions::new("/opt/keycloak/data/import/realm.json"),
            CopyDataSource::Data(REALM_JSON.to_vec()),
        )
        .with_startup_timeout(Duration::from_secs(120));

    let container = image
        .start()
        .await
        .map_err(|e| format!("starting Keycloak container: {e}"))?;
    let host_port = container
        .get_host_port_ipv4(8080.tcp())
        .await
        .map_err(|e| format!("resolving Keycloak host port: {e}"))?;
    let issuer = format!("http://127.0.0.1:{host_port}/realms/{REALM_NAME}");

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    let discovery = format!("{issuer}/.well-known/openid-configuration");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut last_err: Option<String> = None;
    loop {
        if Instant::now() >= deadline {
            return Err(format!(
                "Keycloak realm `{REALM_NAME}` not ready within 60s; last={:?}",
                last_err
            )
            .into());
        }
        match http.get(&discovery).send().await {
            Ok(r) if r.status().is_success() => break,
            Ok(r) => last_err = Some(format!("status={}", r.status())),
            Err(e) => last_err = Some(e.to_string()),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Ok(KeycloakHandle {
        _container: container,
        issuer,
    })
}

async fn mint_password_grant_token(
    issuer: &str,
    client_id: &str,
    username: &str,
    password: &str,
    scope_audience: &str,
) -> Result<String> {
    let token_url = format!("{issuer}/protocol/openid-connect/token");
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;

    // The optional `knievel` scope brings in the mapper that sets `aud=knievel`.
    let resp = http
        .post(&token_url)
        .form(&[
            ("grant_type", "password"),
            ("client_id", client_id),
            ("username", username),
            ("password", password),
            ("scope", &format!("openid {scope_audience}")),
        ])
        .send()
        .await
        .map_err(|e| format!("POST token endpoint: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("token endpoint returned {status}: {text}").into());
    }
    let body: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parsing token endpoint JSON: {e}"))?;
    let token = body
        .get("access_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("token endpoint response missing access_token: {text}"))?;
    Ok(token.to_string())
}

fn build_app_with_issuer(issuer: &str) -> impl poem::Endpoint {
    let issuer_cfg = knievel::config::JwtIssuerConfig {
        issuer: issuer.to_string(),
        audience: AUDIENCE.to_string(),
        algorithms: vec!["RS256".into(), "ES256".into()],
        jwks_url: String::new(),
        claim: "knievel".into(),
        claim_mapping: Default::default(),
    };
    let verifier = knievel::auth::jwt::JwtVerifier::new(vec![issuer_cfg]);
    let state = knievel::state::AppState::new().with_jwt_verifier(verifier);
    knievel::server::routes().data(state)
}

fn forge_signature(token: &str) -> String {
    let mut parts: Vec<&str> = token.splitn(3, '.').collect();
    assert_eq!(parts.len(), 3, "expected three-segment JWT");
    let mut sig = URL_SAFE_NO_PAD
        .decode(parts[2])
        .expect("signature segment is base64url");
    if !sig.is_empty() {
        sig[0] ^= 0xFF;
    } else {
        sig.push(0x42);
    }
    let new_sig = URL_SAFE_NO_PAD.encode(&sig);
    parts[2] = &new_sig;
    format!("{}.{}.{}", parts[0], parts[1], parts[2])
}

fn mint_token_from_unrelated_key(issuer: &str, audience: &str) -> Result<String> {
    use jsonwebtoken::{encode, EncodingKey, Header};

    // A test-only key that is never registered with Keycloak, in PKCS#1 DER because `use_pem` is
    // off.
    const TEST_RSA_DER: &[u8] = include_bytes!("fixtures/integration_oidc_unrelated_key.der");

    let key = EncodingKey::from_rsa_der(TEST_RSA_DER);

    let mut header = Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some("integration-oidc-unrelated-key".into());

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let claims = serde_json::json!({
        "iss": issuer,
        "aud": audience,
        "sub": "forged-user",
        "exp": now + 600,
        "iat": now,
        "knievel": {
            "scope": "org",
            "org_id": "scientist-com-pr",
            "role": "editor"
        }
    });

    let token = encode(&header, &claims, &key).map_err(|e| format!("encoding forged JWT: {e}"))?;
    Ok(token)
}
