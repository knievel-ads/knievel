use std::path::PathBuf;

use crate::cli::seed_demo::{self, SeedError};

pub struct CreateOrgArgs {
    pub database_url: String,
    pub external_id: String,
    pub name: String,
    pub token: Option<String>,
    pub write_token_to: Option<PathBuf>,
}

pub struct CreateOrgOutput {
    pub org_id: String,
    pub token: String,
    pub org_was_new: bool,
}

pub async fn create_org(args: CreateOrgArgs) -> Result<CreateOrgOutput, SeedError> {
    let pool = seed_demo::connect(&args.database_url).await?;

    let (org_id, org_was_new) = seed_demo::upsert_org(&pool, &args.external_id, &args.name).await?;

    let token = seed_demo::upsert_token(
        &pool,
        &org_id,
        args.token.as_deref(),
        "create-org bootstrap",
    )
    .await?;

    if let Some(path) = args.write_token_to.as_deref() {
        seed_demo::write_token_file(path, &token)?;
    }

    Ok(CreateOrgOutput {
        org_id,
        token,
        org_was_new,
    })
}
