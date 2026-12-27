use std::fs;
use std::path::Path;
use std::process::{Command, ExitStatus};

use crate::error::XtaskError;

const UI_DIR: &str = "web/admin";
const DIST_DIR: &str = "web/admin/dist";
const STAGE_DIR: &str = "docker-context";

pub struct Args {
    pub skip_ui: bool,
    pub tag: String,
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    if args.skip_ui {
        // An empty bundle lets the image build without a Node toolchain.
        fs::create_dir_all(DIST_DIR)
            .map_err(|e| XtaskError::step(format!("creating empty {DIST_DIR}"), e))?;
        fs::write(
            Path::new(DIST_DIR).join(".gitkeep"),
            b"# Empty placeholder for headless API builds (cargo xtask build-image --skip-ui).\n",
        )
        .map_err(|e| XtaskError::step(format!("writing {DIST_DIR}/.gitkeep"), e))?;
        println!("xtask build-image: --skip-ui — skipping admin UI build");
    } else {
        run_step(
            "pnpm install",
            "pnpm",
            &["install", "--frozen-lockfile"],
            UI_DIR,
        )?;
        run_step("pnpm build", "pnpm", &["build"], UI_DIR)?;
        println!("xtask build-image: web/admin/dist/ ready");
    }

    run_step(
        "cargo build --release",
        "cargo",
        &[
            "build",
            "--release",
            "--locked",
            "--bin",
            "knievel",
            "--bin",
            "knievel-cli",
        ],
        ".",
    )?;
    let stripped = Command::new("strip")
        .args(["target/release/knievel", "target/release/knievel-cli"])
        .status();
    if !stripped.as_ref().is_ok_and(ExitStatus::success) {
        eprintln!("strip did not run ({stripped:?}); the image keeps its symbols");
    }

    stage_context()?;

    run_step(
        "docker build",
        "docker",
        &["build", "-t", &args.tag, STAGE_DIR],
        ".",
    )?;
    println!("xtask build-image: built {}", args.tag);
    Ok(())
}

fn stage_context() -> Result<(), XtaskError> {
    let stage = Path::new(STAGE_DIR);
    if stage.exists() {
        fs::remove_dir_all(stage)
            .map_err(|e| XtaskError::step(format!("clearing {STAGE_DIR}"), e))?;
    }
    fs::create_dir_all(stage.join("web/admin"))
        .map_err(|e| XtaskError::step(format!("creating {STAGE_DIR}/web/admin"), e))?;

    fs::copy("target/release/knievel", stage.join("knievel"))
        .map_err(|e| XtaskError::step("staging target/release/knievel", e))?;
    fs::copy("target/release/knievel-cli", stage.join("knievel-cli"))
        .map_err(|e| XtaskError::step("staging target/release/knievel-cli", e))?;
    fs::copy("Dockerfile", stage.join("Dockerfile"))
        .map_err(|e| XtaskError::step("staging Dockerfile", e))?;

    let dest_parent = stage.join("web/admin").to_string_lossy().into_owned();
    let status = Command::new("cp")
        .args(["-r", "web/admin/dist", &dest_parent])
        .status()
        .map_err(|e| XtaskError::step("spawning cp", e))?;
    if !status.success() {
        return Err(XtaskError::Check(format!(
            "cp -r web/admin/dist {dest_parent} failed: {status}"
        )));
    }
    println!("xtask build-image: staged context at {STAGE_DIR}/");
    Ok(())
}

fn run_step(label: &str, cmd: &str, args: &[&str], cwd: &str) -> Result<(), XtaskError> {
    println!("xtask build-image: {label} ({cmd} {})", args.join(" "));
    let status = Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(|e| XtaskError::step(format!("spawning `{cmd}` in {cwd}"), e))?;
    if !status.success() {
        return Err(XtaskError::Check(format!("{label} exited {status}")));
    }
    Ok(())
}
