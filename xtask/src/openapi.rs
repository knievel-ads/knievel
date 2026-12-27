//! OpenAPI spec generator + drift gate
//! (`TESTING.md` § 6.3, § 12.7).
//!
//! `cargo xtask openapi` regenerates `openapi.yaml` from the
//! binary's spec.
//! `cargo xtask openapi --check` fails CI if the committed file
//! differs.

use std::fs;
use std::path::Path;

use crate::error::XtaskError;

const SPEC_PATH: &str = "openapi.yaml";

pub fn run(check: bool) -> Result<(), XtaskError> {
    let spec = knievel::openapi_spec_yaml();
    let path = Path::new(SPEC_PATH);

    if check {
        let on_disk = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(XtaskError::Check(format!(
                    "{SPEC_PATH} does not exist; regenerate via `cargo xtask openapi`"
                )));
            }
            Err(e) => {
                return Err(e).map_err(|e| XtaskError::step(format!("reading {SPEC_PATH}"), e))
            }
        };
        if on_disk == spec {
            println!(
                "xtask openapi --check: {} matches binary spec ({} bytes)",
                SPEC_PATH,
                spec.len()
            );
            Ok(())
        } else {
            eprintln!("{SPEC_PATH} drift detected. Regenerate with: cargo xtask openapi");
            Err(XtaskError::Check(format!("{SPEC_PATH} is out of date")))
        }
    } else {
        fs::write(path, &spec).map_err(|e| XtaskError::step(format!("writing {SPEC_PATH}"), e))?;
        println!("xtask openapi: wrote {} ({} bytes)", SPEC_PATH, spec.len());
        Ok(())
    }
}
