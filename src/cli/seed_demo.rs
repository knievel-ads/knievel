use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::auth::opaque::{self, OpaqueError};
use crate::db;
use crate::error::DbError;
use crate::taxonomy;

#[derive(Debug, thiserror::Error)]
pub enum SeedError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error("invalid --token")]
    InvalidToken(#[source] OpaqueError),
    #[error("--token must be org-scoped (kvl_<env>_org_<id>_<secret>)")]
    TokenScope,
    #[error("hashing token secret")]
    HashToken(#[source] OpaqueError),
    #[error("writing token file {}", path.display())]
    WriteToken {
        path: PathBuf,
        source: std::io::Error,
    },
}

pub struct SeedDemoArgs {
    pub database_url: String,
    pub org_external_id: String,
    pub project_external_id: String,
    pub token: Option<String>,
    pub write_token_to: Option<PathBuf>,
}

pub struct SeedDemoOutput {
    pub org_id: String,
    pub project_id: String,
    pub advertiser_id: i64,
    pub campaign_id: i64,
    pub flight_id: i64,
    pub ad_id: i64,
    pub creative_id: i64,
    pub site_id: i64,
    pub zone_id: i64,
    pub priority_id: i64,
    pub ad_type_id: i64,
    pub token: String,
}

pub async fn run(args: SeedDemoArgs) -> Result<SeedDemoOutput, SeedError> {
    let pool = connect(&args.database_url).await?;

    let (org_id, _) = upsert_org(&pool, &args.org_external_id, "Demo Org").await?;
    let (project_id, project_was_new) =
        upsert_project(&pool, &org_id, &args.project_external_id).await?;
    // `upsert_project` commits on its own, so a crash before this point leaves a project without
    // taxonomy that `project_was_new` alone would never repair.
    if project_was_new || !taxonomy_seeded(&pool, &org_id, &project_id).await? {
        let mut tx = db::begin_bound(&pool, &org_id, Some(&project_id)).await?;
        taxonomy::seed_default_taxonomy(&mut tx, &org_id, &project_id)
            .await
            .map_err(|e| DbError::during("seeding default taxonomy", e))?;
        tx.commit().await?;
    }

    let (priority_id, ad_type_id) = lookup_default_taxonomy(&pool, &org_id, &project_id).await?;
    let advertiser_id = upsert_advertiser(&pool, &org_id, &project_id).await?;
    let campaign_id = upsert_campaign(&pool, &org_id, &project_id, advertiser_id).await?;
    let flight_id = upsert_flight(
        &pool,
        &org_id,
        &project_id,
        campaign_id,
        priority_id,
        ad_type_id,
    )
    .await?;
    let creative_id = upsert_creative(&pool, &org_id, &project_id, advertiser_id).await?;
    let ad_id = upsert_ad(&pool, &org_id, &project_id, flight_id, creative_id).await?;
    let site_id = upsert_site(&pool, &org_id, &project_id).await?;
    let zone_id = upsert_zone(&pool, &org_id, &project_id, site_id).await?;

    let token = upsert_token(&pool, &org_id, args.token.as_deref(), "seed-demo bootstrap").await?;

    if let Some(path) = args.write_token_to.as_deref() {
        write_token_file(path, &token)?;
    }

    Ok(SeedDemoOutput {
        org_id,
        project_id,
        advertiser_id,
        campaign_id,
        flight_id,
        ad_id,
        creative_id,
        site_id,
        zone_id,
        priority_id,
        ad_type_id,
        token,
    })
}

pub(crate) async fn connect(url: &str) -> Result<PgPool, SeedError> {
    PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET search_path TO knievel, public")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(url)
        .await
        .map_err(|e| DbError::during("connecting to Postgres", e).into())
}

// RLS hides `organizations` until `knievel.org_id` is bound, so the id is derived from
// `external_id` instead of looked up.
pub(crate) async fn upsert_org(
    pool: &PgPool,
    external_id: &str,
    display_name: &str,
) -> Result<(String, bool), SeedError> {
    let id = derive_org_id(external_id);
    let mut tx = db::begin_bound(pool, &id, None).await?;
    let was_new: bool = sqlx::query_scalar(
        "INSERT INTO knievel.organizations (id, external_id, name)
         VALUES ($1, $2, $3)
         ON CONFLICT (id) DO UPDATE
           SET name = knievel.organizations.name
         RETURNING (xmax = 0)",
    )
    .bind(&id)
    .bind(external_id)
    .bind(display_name)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("upsert org", e))?;
    tx.commit().await?;
    Ok((id, was_new))
}

async fn upsert_project(
    pool: &PgPool,
    org_id: &str,
    external_id: &str,
) -> Result<(String, bool), SeedError> {
    let mut tx = db::begin_bound(pool, org_id, None).await?;
    if let Some(id) = sqlx::query_scalar::<_, String>(
        "SELECT id FROM knievel.projects WHERE org_id = $1 AND external_id = $2",
    )
    .bind(org_id)
    .bind(external_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DbError::during("lookup project", e))?
    {
        tx.commit().await?;
        return Ok((id, false));
    }

    let id = derive_project_id(org_id, external_id);
    sqlx::query(
        "INSERT INTO knievel.projects (id, org_id, external_id, name)
         VALUES ($1, $2, $3, 'Demo Project')",
    )
    .bind(&id)
    .bind(org_id)
    .bind(external_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| DbError::during("insert project", e))?;
    tx.commit().await?;
    Ok((id, true))
}

pub(crate) fn derive_org_id(external_id: &str) -> String {
    let h = Sha256::digest(external_id.as_bytes());
    format!("org_{}", &hex::encode(h)[..12])
}

fn derive_project_id(org_id: &str, external_id: &str) -> String {
    let mut h = Sha256::new();
    h.update(org_id.as_bytes());
    h.update(b"/");
    h.update(external_id.as_bytes());
    format!("pj_{}", &hex::encode(h.finalize())[..12])
}

async fn lookup_default_taxonomy(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<(i64, i64), SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    let priority_id: i64 = sqlx::query_scalar(
        "SELECT id FROM knievel.priorities
         WHERE project_id = $1 AND name = 'Standard'",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("lookup Standard priority", e))?;
    let ad_type_id: i64 = sqlx::query_scalar(
        "SELECT id FROM knievel.ad_types
         WHERE project_id = $1 AND name = 'Medium Rectangle'",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("lookup Medium Rectangle ad type", e))?;
    tx.commit().await?;
    Ok((priority_id, ad_type_id))
}

async fn taxonomy_seeded(pool: &PgPool, org_id: &str, project_id: &str) -> Result<bool, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    let seeded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM knievel.priorities WHERE project_id = $1)",
    )
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| DbError::during("check taxonomy seeded", e))?;
    tx.commit().await?;
    Ok(seeded)
}

async fn upsert_advertiser(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.advertisers
         WHERE project_id = $1 AND external_id = 'demo-advertiser'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.advertisers (org_id, project_id, external_id, name)
         VALUES ($1, $2, 'demo-advertiser', 'Demo Advertiser') RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_campaign(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    advertiser_id: i64,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.campaigns
         WHERE project_id = $1 AND external_id = 'demo-campaign'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.campaigns
            (org_id, project_id, advertiser_id, external_id, name)
         VALUES ($1, $2, $3, 'demo-campaign', 'Demo Campaign')
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(advertiser_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_flight(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    campaign_id: i64,
    priority_id: i64,
    ad_type_id: i64,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.flights
         WHERE project_id = $1 AND external_id = 'demo-flight'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.flights
            (org_id, project_id, campaign_id, external_id, name,
             priority_id, ad_types)
         VALUES ($1, $2, $3, 'demo-flight', 'Demo Flight',
                 $4, ARRAY[$5]::bigint[])
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(campaign_id)
    .bind(priority_id)
    .bind(ad_type_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_creative(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    advertiser_id: i64,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.creatives
         WHERE project_id = $1 AND external_id = 'demo-creative'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.creatives
            (org_id, project_id, advertiser_id, external_id, name,
             kind, image_url, width, height, alt, click_through_url)
         VALUES ($1, $2, $3, 'demo-creative', 'Demo Creative',
                 'image',
                 'https://demo.example.com/banner-300x250.png',
                 300, 250, 'Demo banner',
                 'https://demo.example.com/landing')
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(advertiser_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_ad(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    flight_id: i64,
    creative_id: i64,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.ads
         WHERE project_id = $1 AND external_id = 'demo-ad'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.ads
            (org_id, project_id, flight_id, creative_id,
             external_id, weight)
         VALUES ($1, $2, $3, $4, 'demo-ad', 100)
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(flight_id)
    .bind(creative_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_site(pool: &PgPool, org_id: &str, project_id: &str) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.sites
         WHERE project_id = $1 AND external_id = 'demo-site'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.sites
            (org_id, project_id, external_id, name, url)
         VALUES ($1, $2, 'demo-site', 'Demo Site',
                 'https://demo.example.com')
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

async fn upsert_zone(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    site_id: i64,
) -> Result<i64, SeedError> {
    let mut tx = db::begin_bound(pool, org_id, Some(project_id)).await?;
    if let Some(id) = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM knievel.zones
         WHERE project_id = $1 AND external_id = 'demo-zone'",
    )
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?
    {
        tx.commit().await?;
        return Ok(id);
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO knievel.zones
            (org_id, project_id, site_id, external_id, name)
         VALUES ($1, $2, $3, 'demo-zone', 'Demo Zone')
         RETURNING id",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(site_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

pub(crate) async fn upsert_token(
    pool: &PgPool,
    org_id: &str,
    supplied: Option<&str>,
    display_name: &str,
) -> Result<String, SeedError> {
    let plaintext = match supplied {
        Some(t) => t.to_string(),
        None => {
            let id_short = random_hex(6);
            let secret = random_hex(16);
            format!("kvl_dev_org_{id_short}_{secret}")
        }
    };
    let parsed = opaque::parse(&plaintext).map_err(SeedError::InvalidToken)?;
    if parsed.scope != "org" {
        return Err(SeedError::TokenScope);
    }
    let db_id = parsed.db_id();
    let hash = opaque::hash(parsed.secret).map_err(SeedError::HashToken)?;

    let mut tx = db::begin_bound(pool, org_id, None).await?;
    sqlx::query(
        "INSERT INTO knievel.api_tokens
            (id, org_id, scope, role, name, secret_hash)
         VALUES ($1, $2, 'org', 'org-admin', $3, $4)
         ON CONFLICT (id) DO UPDATE
           SET secret_hash = EXCLUDED.secret_hash,
               revoked_at  = NULL",
    )
    .bind(&db_id)
    .bind(org_id)
    .bind(display_name)
    .bind(&hash)
    .execute(&mut *tx)
    .await
    .map_err(|e| DbError::during("upsert api_token", e))?;
    tx.commit().await?;
    Ok(plaintext)
}

pub(crate) fn write_token_file(path: &Path, token: &str) -> Result<(), SeedError> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let written = opts
        .open(path)
        .and_then(|mut file| writeln!(file, "{token}"));
    written.map_err(|source| SeedError::WriteToken {
        path: path.to_path_buf(),
        source,
    })
}

pub(crate) fn random_hex(bytes: usize) -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut buf = vec![0u8; bytes];
    let mut rng = OsRng;
    rng.fill_bytes(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}
