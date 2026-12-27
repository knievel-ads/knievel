use std::collections::HashSet;
use std::fs;

use crate::error::XtaskError;
use regex::Regex;
use serde_yaml::Value;

fn normalize(parameter: &Regex, path: &str) -> String {
    parameter.replace_all(path, "{}").into_owned()
}

const SPEC_PATH: &str = "openapi.yaml";
const DOC_PATH: &str = "API.md";

pub fn run() -> Result<(), XtaskError> {
    let spec_paths = collect_spec_paths(SPEC_PATH)
        .map_err(|e| XtaskError::step(format!("reading {SPEC_PATH}"), e))?;
    let documented = collect_documented_paths(DOC_PATH)
        .map_err(|e| XtaskError::step(format!("reading {DOC_PATH}"), e))?;

    let parameter = Regex::new(r"\{[^}]*\}")?;
    let documented_norm: HashSet<String> = documented
        .iter()
        .map(|d| normalize(&parameter, d))
        .collect();

    // One way only: `API.md` may describe endpoints that aren't built yet.
    let undocumented: Vec<&String> = spec_paths
        .iter()
        .filter(|p| !documented_norm.contains(&normalize(&parameter, p)))
        .collect();

    let mut errors: Vec<String> = Vec::new();
    for p in &undocumented {
        errors.push(format!("  spec path not documented in {DOC_PATH}: {p}"));
    }

    if errors.is_empty() {
        println!(
            "xtask check-api-doc: {} spec path(s), all documented in {DOC_PATH}",
            spec_paths.len()
        );
        Ok(())
    } else {
        for e in &errors {
            eprintln!("{e}");
        }
        Err(XtaskError::Check(format!(
            "{} doc-coverage error(s)",
            errors.len()
        )))
    }
}

fn collect_spec_paths(path: &str) -> Result<Vec<String>, XtaskError> {
    let raw =
        fs::read_to_string(path).map_err(|e| XtaskError::step(format!("reading {path}"), e))?;
    let value: Value =
        serde_yaml::from_str(&raw).map_err(|e| XtaskError::step(format!("parsing {path}"), e))?;
    let paths = value
        .get("paths")
        .and_then(Value::as_mapping)
        .ok_or_else(|| XtaskError::Check(format!("{path} has no `paths:` mapping")))?;
    let mut out: Vec<String> = paths
        .keys()
        .filter_map(|k| k.as_str().map(str::to_owned))
        .collect();
    out.sort();
    Ok(out)
}

fn collect_documented_paths(path: &str) -> Result<HashSet<String>, XtaskError> {
    let raw =
        fs::read_to_string(path).map_err(|e| XtaskError::step(format!("reading {path}"), e))?;
    let mut documented: HashSet<String> = HashSet::new();
    for line in raw.lines() {
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            if let Some(end) = after.find('`') {
                let inner = &after[..end];
                for word in inner.split_whitespace() {
                    if word.starts_with('/') {
                        documented.insert(word.to_owned());
                    }
                }
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }
    Ok(documented)
}
