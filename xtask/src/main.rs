use std::path::PathBuf;
use std::process::ExitCode;

use crate::error::XtaskError;
use clap::{Parser, Subcommand};
use knievel::error::error_chain;

mod bench_all;
mod bench_env;
mod build_image;
mod check_api_doc;
mod check_cross_tenant;
mod check_doc_fences;
mod check_snake_case;
mod error;
mod lint_migrations;
mod openapi;
mod release_preflight;
mod release_tag;
mod test_shape;
mod ui_client;

#[derive(Parser)]
#[command(
    name = "xtask",
    about = "Repo-internal CLI: linters, codegen, drift checks"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Lint migration files for tenant-isolation gate (REQUIREMENTS.md §7.1.1).
    LintMigrations {
        /// Directory to scan for `.sql` migration files.
        #[arg(long, default_value = "migrations")]
        path: PathBuf,
    },
    /// Verify every project-scoped endpoint has a paired cross-tenant test (TESTING.md §6.5).
    CheckCrossTenant,
    /// Generate or check the OpenAPI spec against the binary.
    Openapi {
        /// Fail if the committed `openapi.yaml` differs from the binary's spec.
        #[arg(long)]
        check: bool,
    },
    /// Verify test files follow the slicing naming convention (TESTING.md §12.5).
    TestShape,
    /// Parse every fenced code block in `.md` files (DOCUMENTATION_PLAN.md §11.2).
    CheckDocFences,
    /// Verify every OpenAPI operation has a row in API.md (DOCUMENTATION_PLAN.md §11.2).
    CheckApiDoc,
    /// Verify every JSON property name + query parameter in `openapi.yaml` is snake_case.
    CheckSnakeCase,
    /// Read-only validation of a canonical tag and all release metadata.
    ReleasePreflight {
        /// Canonical release tag, e.g. `v0.1.37`.
        tag: String,
        /// Fully fetched main ref used for the ancestry check.
        #[arg(long, default_value = "origin/main")]
        main_ref: String,
    },
    /// Prepare a release branch; never tags or pushes.
    ReleaseTag {
        /// Target version without `v`, e.g. `0.1.37`.
        version: String,
        /// Skip the local pre-flight gate run (CI still runs them on the PR).
        #[arg(long)]
        skip_gates: bool,
        /// Commit the generated files locally on the release branch.
        #[arg(long)]
        commit: bool,
    },
    /// Generate or check the admin-UI typed client (web/admin/src/api/generated.ts).
    UiClient {
        /// Fail if the committed client differs from a fresh codegen.
        #[arg(long)]
        check: bool,
    },
    /// Local-dev wrapper: build the admin UI bundle, then `docker build .`.
    BuildImage {
        /// Skip the UI build; substitutes an empty dist/ so the Dockerfile's
        /// COPY succeeds without a Node toolchain (headless-API images).
        #[arg(long)]
        skip_ui: bool,
        /// Image tag (default `knievel:dev`).
        #[arg(long, default_value = "knievel:dev")]
        tag: String,
    },
    /// Emit a host fingerprint as JSON (CPU, mem, kernel, governor, etc.).
    /// Phase 5.9 — captured into `bench/results/v<X>.json` under `env`.
    BenchEnv,
    /// Run the full Phase 5.9 decision benchmark suite (criterion + iai +
    /// dhat) and write `bench/results/v<MAJ>.<MIN>.{md,json}` from the
    /// workspace's current version. Cloud-session orchestrator; not CI.
    BenchAll {
        /// Optional previous version to diff against (e.g. `0.1`). Reads
        /// `bench/results/v<against>.json` and prints a regression table.
        #[arg(long)]
        against: Option<String>,
        /// Skip iai-callgrind (use when valgrind isn't installed locally).
        #[arg(long)]
        skip_iai: bool,
        /// Skip the dhat heap profile.
        #[arg(long)]
        skip_dhat: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse().cmd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {}", error_chain(&error));
            ExitCode::FAILURE
        }
    }
}

fn run(cmd: Cmd) -> Result<(), XtaskError> {
    match cmd {
        Cmd::LintMigrations { path } => lint_migrations::run(path),
        Cmd::CheckCrossTenant => check_cross_tenant::run(),
        Cmd::Openapi { check } => openapi::run(check),
        Cmd::TestShape => test_shape::run(),
        Cmd::CheckDocFences => check_doc_fences::run(),
        Cmd::CheckApiDoc => check_api_doc::run(),
        Cmd::CheckSnakeCase => check_snake_case::run(),
        Cmd::ReleasePreflight { tag, main_ref } => {
            release_preflight::run(release_preflight::Args { tag, main_ref })
        }
        Cmd::ReleaseTag {
            version,
            skip_gates,
            commit,
        } => release_tag::run(release_tag::Args {
            version,
            skip_gates,
            commit,
        }),
        Cmd::UiClient { check } => ui_client::run(check),
        Cmd::BuildImage { skip_ui, tag } => build_image::run(build_image::Args { skip_ui, tag }),
        Cmd::BenchEnv => bench_env::run(),
        Cmd::BenchAll {
            against,
            skip_iai,
            skip_dhat,
        } => bench_all::run(bench_all::Args {
            against,
            skip_iai,
            skip_dhat,
        }),
    }
}
