use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::XtaskError;

const SPEC_PATH: &str = "openapi.yaml";
const CLIENT_PATH: &str = "web/admin/src/api/generated.ts";
const WORKDIR: &str = "web/admin";
const CHECK_OUT: &str = "target/xtask-ui-client-check.ts";

pub fn run(check: bool) -> Result<(), XtaskError> {
    if !Path::new(SPEC_PATH).exists() {
        return Err(XtaskError::Check(format!(
            "{SPEC_PATH} does not exist; regenerate via `cargo xtask openapi`"
        )));
    }

    if check {
        check_drift()
    } else {
        regenerate(PathBuf::from(CLIENT_PATH))?;
        let bytes = fs::metadata(CLIENT_PATH)
            .map_err(|e| XtaskError::step(format!("stat {CLIENT_PATH}"), e))?
            .len();
        println!("xtask ui-client: wrote {CLIENT_PATH} ({bytes} bytes)");
        Ok(())
    }
}

fn check_drift() -> Result<(), XtaskError> {
    let on_disk = match fs::read_to_string(CLIENT_PATH) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(XtaskError::Check(format!(
                "{CLIENT_PATH} does not exist; regenerate via `cargo xtask ui-client`"
            )));
        }
        Err(e) => return Err(e).map_err(|e| XtaskError::step(format!("reading {CLIENT_PATH}"), e)),
    };

    if let Some(parent) = Path::new(CHECK_OUT).parent() {
        fs::create_dir_all(parent).map_err(|e| {
            XtaskError::step(format!("creating {} for drift output", parent.display()), e)
        })?;
    }
    regenerate(PathBuf::from(CHECK_OUT))?;
    let fresh = fs::read_to_string(CHECK_OUT)
        .map_err(|e| XtaskError::step(format!("reading fresh codegen output at {CHECK_OUT}"), e))?;

    if on_disk == fresh {
        println!(
            "xtask ui-client --check: {CLIENT_PATH} matches fresh codegen ({} bytes)",
            on_disk.len()
        );
        Ok(())
    } else {
        eprintln!("{CLIENT_PATH} drift detected. Regenerate with: cargo xtask ui-client");
        Err(XtaskError::Check(format!("{CLIENT_PATH} is out of date")))
    }
}

fn regenerate(out_path: PathBuf) -> Result<(), XtaskError> {
    let abs_out = if out_path.is_absolute() {
        out_path
    } else {
        std::env::current_dir()
            .map_err(|e| XtaskError::step("getting current_dir", e))?
            .join(out_path)
    };
    let abs_out_str = abs_out.to_str().ok_or_else(|| {
        XtaskError::Check(format!(
            "output path is not valid UTF-8: {}",
            abs_out.display()
        ))
    })?;
    let status = Command::new("pnpm")
        .args([
            "exec",
            "openapi-typescript",
            "../../openapi.yaml",
            "-o",
            abs_out_str,
        ])
        .current_dir(WORKDIR)
        .status()
        .map_err(|e| {
            XtaskError::step(
                format!("spawning `pnpm exec openapi-typescript` in {WORKDIR}"),
                e,
            )
        })?;
    if !status.success() {
        return Err(XtaskError::Check(format!(
            "openapi-typescript exited {} — is `pnpm install` up to date in {WORKDIR}?",
            status
        )));
    }
    Ok(())
}
