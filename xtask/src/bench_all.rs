use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::error::XtaskError;
use serde_json::{json, Value};

use crate::bench_env;

#[derive(Debug)]
pub struct Args {
    pub against: Option<String>,
    pub skip_iai: bool,
    pub skip_dhat: bool,
}

pub fn run(args: Args) -> Result<(), XtaskError> {
    let version = read_workspace_minor()?;
    println!("xtask bench-all: capturing baseline for v{}", version);

    let env = bench_env::collect();

    let mut criterion: BTreeMap<String, Value> = BTreeMap::new();
    for bench in ["selection_pick", "hmac_verify", "decision_handler"] {
        println!("\n  -> cargo bench --bench {bench}");
        run_criterion(bench)?;
        let stats = collect_criterion_stats(bench)?;
        criterion.insert(bench.to_string(), stats);
    }

    let mut iai_stats: Value = json!({});
    if !args.skip_iai {
        for bench in ["iai_decision", "iai_hmac"] {
            println!("\n  -> cargo bench --bench {bench}");
            match run_iai(bench) {
                Ok(()) => {}
                Err(e) => {
                    eprintln!(
                        "WARN: iai bench {bench} failed: {e}\n      \
                         (valgrind installed? `sudo apt-get install -y valgrind`)\n      \
                         capturing partial results."
                    );
                }
            }
        }
        iai_stats = collect_iai_stats()?;
    } else {
        println!("\n  -> skipping iai-callgrind benches (--skip-iai)");
    }

    let dhat_stats = if !args.skip_dhat {
        println!("\n  -> cargo bench --bench dhat_decision --features dhat-heap");
        run_dhat()?;
        collect_dhat_stats()?
    } else {
        println!("\n  -> skipping dhat heap-profile bench (--skip-dhat)");
        json!(null)
    };

    let captured = json!({
        "schema_version":  1,
        "knievel_version": format!("{}.x", version),
        "captured_at_utc": now_utc(),
        "knievel_sha":     git_short_sha(),
        "env":             env,
        "micro_criterion": criterion,
        "micro_iai":       iai_stats,
        "heap_dhat":       dhat_stats,
        "macro":           json!(null),
    });

    let json_path = json_results_path(&version);
    let md_path = md_results_path(&version);
    let pretty = serde_json::to_string_pretty(&captured)
        .map_err(|e| XtaskError::step("serialize the results", e))?;
    fs::write(&json_path, format!("{pretty}\n"))
        .map_err(|e| XtaskError::step(format!("write {}", json_path.display()), e))?;
    println!("\nwrote: {}", json_path.display());

    refresh_md_entry(&md_path, &captured)?;
    println!("wrote: {}", md_path.display());

    if let Some(against) = args.against {
        match load_results(&against) {
            Ok(prev) => {
                println!("\n## Regression diff vs v{against}\n");
                print_regression_diff(&prev, &captured);
            }
            Err(e) => {
                eprintln!("WARN: --against v{against}: {e}");
            }
        }
    }

    println!(
        "\nxtask bench-all: done. Review the .md/.json entries before committing.\n\
         If macro numbers are needed for this release, run \
         `bash bench/macro/loadgen.sh` and paste the resulting \
         `run.json` into the `macro` slot."
    );

    Ok(())
}

fn read_workspace_minor() -> Result<String, XtaskError> {
    let raw =
        fs::read_to_string("Cargo.toml").map_err(|e| XtaskError::step("read Cargo.toml", e))?;
    let parsed: toml::Value =
        toml::from_str(&raw).map_err(|e| XtaskError::step("parse Cargo.toml", e))?;
    let v = parsed
        .get("workspace")
        .and_then(|w| w.get("package"))
        .and_then(|p| p.get("version"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            XtaskError::Check("Cargo.toml: workspace.package.version not found".to_string())
        })?;
    let mut parts = v.splitn(3, '.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    Ok(format!("{major}.{minor}"))
}

fn json_results_path(minor: &str) -> PathBuf {
    PathBuf::from(format!("bench/results/v{minor}.json"))
}

fn md_results_path(minor: &str) -> PathBuf {
    PathBuf::from(format!("bench/results/v{minor}.md"))
}

fn run_criterion(bench: &str) -> Result<(), XtaskError> {
    // Criterion's plotter panics on the one-element samples that `--quick` makes.
    let status = Command::new("cargo")
        .args(["bench", "--bench", bench, "--", "--quick", "--noplot"])
        .status()
        .map_err(|e| XtaskError::step(format!("spawn cargo bench {bench}"), e))?;
    if !status.success() {
        return Err(XtaskError::Check(format!(
            "cargo bench --bench {bench} exited non-zero"
        )));
    }
    Ok(())
}

fn collect_criterion_stats(bench: &str) -> Result<Value, XtaskError> {
    let root = PathBuf::from("target/criterion");
    let mut out = BTreeMap::<String, Value>::new();
    if !root.exists() {
        return Ok(json!({}));
    }
    walk_criterion_dir(&root, "", bench, &mut out)?;
    Ok(json!(out))
}

fn walk_criterion_dir(
    dir: &std::path::Path,
    prefix: &str,
    _bench: &str,
    out: &mut BTreeMap<String, Value>,
) -> Result<(), XtaskError> {
    let entries =
        fs::read_dir(dir).map_err(|e| XtaskError::step(format!("read {}", dir.display()), e))?;
    for e in entries {
        let e = e.map_err(|e| XtaskError::step(format!("read {}", dir.display()), e))?;
        let path = e.path();
        if !path.is_dir() {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "report" {
            continue;
        }
        let est = path.join("new/estimates.json");
        if est.exists() {
            let raw = fs::read_to_string(&est)
                .map_err(|e| XtaskError::step(format!("read {}", est.display()), e))?;
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|e| XtaskError::step(format!("parse {}", est.display()), e))?;
            let mean_ns = parsed
                .pointer("/mean/point_estimate")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let median_ns = parsed
                .pointer("/median/point_estimate")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let std_dev_ns = parsed
                .pointer("/std_dev/point_estimate")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let key = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            out.insert(
                key,
                json!({
                    "mean_ns":     mean_ns,
                    "median_ns":   median_ns,
                    "std_dev_ns":  std_dev_ns,
                }),
            );
        } else {
            let next_prefix = if prefix.is_empty() {
                name.to_string()
            } else {
                format!("{prefix}/{name}")
            };
            walk_criterion_dir(&path, &next_prefix, _bench, out)?;
        }
    }
    Ok(())
}

fn run_iai(bench: &str) -> Result<(), XtaskError> {
    // Without `--save-summary` there is no summary.json to read.
    let status = Command::new("cargo")
        .args(["bench", "--bench", bench, "--", "--save-summary"])
        .status()
        .map_err(|e| XtaskError::step(format!("spawn cargo bench {bench}"), e))?;
    if !status.success() {
        return Err(XtaskError::Check(format!(
            "cargo bench --bench {bench} exited non-zero"
        )));
    }
    Ok(())
}

fn collect_iai_stats() -> Result<Value, XtaskError> {
    let root = PathBuf::from("target/iai");
    let mut out = BTreeMap::<String, Value>::new();
    if !root.exists() {
        return Ok(json!({}));
    }
    walk_iai_dir(&root, &mut out)?;
    Ok(json!(out))
}

fn walk_iai_dir(
    dir: &std::path::Path,
    out: &mut BTreeMap<String, Value>,
) -> Result<(), XtaskError> {
    for e in
        fs::read_dir(dir).map_err(|e| XtaskError::step(format!("read {}", dir.display()), e))?
    {
        let e = e.map_err(|e| XtaskError::step(format!("read {}", dir.display()), e))?;
        let path = e.path();
        if path.is_dir() {
            walk_iai_dir(&path, out)?;
        } else if path.file_name().and_then(|n| n.to_str()) == Some("summary.json") {
            let raw = fs::read_to_string(&path)
                .map_err(|e| XtaskError::step(format!("read {}", path.display()), e))?;
            let parsed: Value = serde_json::from_str(&raw)
                .map_err(|e| XtaskError::step(format!("parse {}", path.display()), e))?;
            let key = parsed
                .pointer("/function_name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    path.parent()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown")
                        .to_string()
                });
            // This path is where iai-callgrind 0.16 puts the counters.
            let cg = parsed.pointer("/profiles/0/summaries/parts/0/metrics_summary/Callgrind");
            let mut events = serde_json::Map::new();
            if let Some(cg) = cg {
                for ev in [
                    "Ir",
                    "Dr",
                    "Dw",
                    "I1mr",
                    "D1mr",
                    "D1mw",
                    "ILmr",
                    "DLmr",
                    "DLmw",
                    "EstimatedCycles",
                    "L1hits",
                    "LLhits",
                    "RamHits",
                    "TotalRW",
                ] {
                    // A first run reports `Left`; a rerun against a baseline reports `Both`.
                    let left = cg
                        .pointer(&format!("/{ev}/metrics/Left/Int"))
                        .and_then(|v| v.as_i64());
                    let both = cg
                        .pointer(&format!("/{ev}/metrics/Both/0/Int"))
                        .and_then(|v| v.as_i64());
                    if let Some(n) = left.or(both) {
                        events.insert(ev.to_string(), json!(n));
                    }
                }
            }
            out.insert(key, json!({ "events": events }));
        }
    }
    Ok(())
}

fn run_dhat() -> Result<Value, XtaskError> {
    let output = Command::new("cargo")
        .args([
            "bench",
            "--bench",
            "dhat_decision",
            "--features",
            "dhat-heap",
        ])
        .output()
        .map_err(|e| XtaskError::step("spawn cargo bench dhat_decision", e))?;
    if !output.status.success() {
        return Err(XtaskError::Check(format!(
            "dhat bench failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json = extract_dhat_json(&stdout)?;
    let json_path = PathBuf::from("target/dhat_decision.json");
    fs::write(&json_path, &json).map_err(|e| XtaskError::step("write dhat_decision.json", e))?;
    serde_json::from_str(&json).map_err(|e| XtaskError::step("parse dhat_decision.json", e))
}

fn extract_dhat_json(out: &str) -> Result<String, XtaskError> {
    let begin = out.find("DHAT_JSON_BEGIN").ok_or_else(|| {
        XtaskError::Check("dhat output missing DHAT_JSON_BEGIN sentinel".to_string())
    })?;
    let end = out.find("DHAT_JSON_END").ok_or_else(|| {
        XtaskError::Check("dhat output missing DHAT_JSON_END sentinel".to_string())
    })?;
    let body = &out[begin + "DHAT_JSON_BEGIN".len()..end];
    Ok(body.trim().to_string())
}

fn collect_dhat_stats() -> Result<Value, XtaskError> {
    let p = PathBuf::from("target/dhat_decision.json");
    let raw =
        fs::read_to_string(&p).map_err(|e| XtaskError::step(format!("read {}", p.display()), e))?;
    serde_json::from_str(&raw).map_err(|e| XtaskError::step(format!("parse {}", p.display()), e))
}

fn load_results(minor: &str) -> Result<Value, XtaskError> {
    let p = json_results_path(minor);
    let raw =
        fs::read_to_string(&p).map_err(|e| XtaskError::step(format!("read {}", p.display()), e))?;
    serde_json::from_str(&raw).map_err(|e| XtaskError::step(format!("parse {}", p.display()), e))
}

fn print_regression_diff(prev: &Value, cur: &Value) {
    println!("| signal | prev | current | delta |");
    println!("|---|---|---|---|");
    diff_section(
        "criterion mean_ns",
        prev.pointer("/micro_criterion").unwrap_or(&Value::Null),
        cur.pointer("/micro_criterion").unwrap_or(&Value::Null),
        |v| v.pointer("/mean_ns").and_then(|n| n.as_f64()),
        20.0,
    );
    diff_section(
        "iai instructions",
        prev.pointer("/micro_iai").unwrap_or(&Value::Null),
        cur.pointer("/micro_iai").unwrap_or(&Value::Null),
        |v| {
            v.pointer("/events/Ir")
                .and_then(|n| n.as_f64())
                .or_else(|| v.pointer("/events/Instructions").and_then(|n| n.as_f64()))
        },
        5.0,
    );
    diff_section(
        "dhat total_bytes",
        prev.pointer("/heap_dhat").unwrap_or(&Value::Null),
        cur.pointer("/heap_dhat").unwrap_or(&Value::Null),
        |v| v.pointer("/total_bytes").and_then(|n| n.as_f64()),
        30.0,
    );
}

fn diff_section(
    label: &str,
    prev: &Value,
    cur: &Value,
    extract: impl Fn(&Value) -> Option<f64>,
    threshold_pct: f64,
) {
    let walk = |v: &Value, into: &mut BTreeMap<String, f64>, prefix: &str| {
        if let Some(obj) = v.as_object() {
            for (k, val) in obj {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}/{k}")
                };
                if let Some(n) = extract(val) {
                    into.insert(path.clone(), n);
                }
                if val.is_object() {
                    let inner_prefix = path.clone();
                    if let Some(inner) = val.as_object() {
                        for (ik, iv) in inner {
                            if let Some(n) = extract(iv) {
                                into.insert(format!("{inner_prefix}/{ik}"), n);
                            }
                        }
                    }
                }
            }
        }
    };
    let mut p = BTreeMap::<String, f64>::new();
    let mut c = BTreeMap::<String, f64>::new();
    walk(prev, &mut p, "");
    walk(cur, &mut c, "");
    let mut keys: Vec<&String> = c.keys().collect();
    keys.sort();
    for k in keys {
        let cur_v = c[k];
        let prev_v = match p.get(k) {
            Some(v) => *v,
            None => {
                println!("| {label} | {k} | (new) | {cur_v:.0} |");
                continue;
            }
        };
        if prev_v == 0.0 {
            continue;
        }
        let delta_pct = ((cur_v - prev_v) / prev_v) * 100.0;
        let flag = if delta_pct.abs() > threshold_pct {
            " ⚠"
        } else {
            ""
        };
        println!("| {label} | {k} | {prev_v:.2} | {cur_v:.2} | {delta_pct:+.1}%{flag} |");
    }
}

fn refresh_md_entry(path: &PathBuf, captured: &Value) -> Result<(), XtaskError> {
    let template = format!(
        "# Bench results — knievel v{}\n\n\
         Auto-generated by `cargo xtask bench-all` (Phase 5.9).\n\
         Methodology, fixture matrix, and regression policy live in\n\
         `bench/results/SCHEMA.md` and `TESTING.md` § 8. The JSON\n\
         companion file is the source of truth for diffing.\n\n\
         **JSON companion:** see `{}.json`\n\n\
         **Knievel SHA:** `{}`\n\n\
         **Captured (UTC):** {}\n\n\
         ## Hardware fingerprint\n\n\
         See `env` block in the JSON companion. Summary:\n\n\
         - CPU: {}\n\
         - Cores (logical): {}\n\
         - Memory: {} kB\n\
         - Kernel: {}\n\
         - Rustc: {}\n\
         - CPU governor: {}\n\n\
         ## Microbenchmark results\n\n\
         Numbers are summary headlines; full per-bench detail in JSON.\n\n\
         See JSON companion for the matrix.\n\n\
         ## Regression policy\n\n\
         Per `TESTING.md` § 8:\n\n\
         - **iai-callgrind instructions:** > 5% regression opens an issue\n  \
           (deterministic counters; any drift is real).\n\
         - **criterion wall-clock:** > 30% regression on micro;\n  \
           > 20% on macro p50/p99/QPS blocks the release tag.\n\
         - **dhat allocations:** > 30% regression opens an issue.\n\n\
         Diff against the previous release with\n\
         `cargo xtask bench-all --against vX.Y`.\n",
        captured
            .pointer("/knievel_version")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        path.with_extension("").display(),
        captured
            .pointer("/knievel_sha")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/captured_at_utc")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/cpu_model")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/cpu_cores_logical")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        captured
            .pointer("/env/mem_total_kb")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        captured
            .pointer("/env/kernel")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/rustc")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/cpu_governor")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );

    if !path.exists() {
        fs::write(path, template)
            .map_err(|e| XtaskError::step(format!("write {}", path.display()), e))?;
        return Ok(());
    }

    let body = fs::read_to_string(path)
        .map_err(|e| XtaskError::step(format!("read {}", path.display()), e))?;
    let begin = "<!-- BENCH_AUTO_BEGIN -->";
    let end = "<!-- BENCH_AUTO_END -->";
    let auto_block = format!(
        "\n\n{begin}\n\n## Auto-captured signals\n\n\
         JSON companion: `{}.json` (canonical).\n\n\
         **Captured (UTC):** {} | **SHA:** `{}`\n\n\
         - CPU: {} ({} logical cores)\n\
         - Mem: {} kB · Governor: {} · Kernel: {}\n\
         - Rustc: {}\n\n\
         Headline iai instruction counts and dhat heap totals\n\
         are in the JSON companion under `micro_iai` and\n\
         `heap_dhat`. Diff with `cargo xtask bench-all --against vX.Y`.\n\n\
         {end}\n",
        path.with_extension("").display(),
        captured
            .pointer("/captured_at_utc")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/knievel_sha")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/cpu_model")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/cpu_cores_logical")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        captured
            .pointer("/env/mem_total_kb")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        captured
            .pointer("/env/cpu_governor")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/kernel")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        captured
            .pointer("/env/rustc")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
    );

    let new_body = if let (Some(b), Some(e)) = (body.find(begin), body.find(end)) {
        let mut s = body[..b].to_string();
        s.push_str(auto_block.trim_start_matches('\n'));
        s.push_str(&body[e + end.len()..]);
        s
    } else {
        format!("{}{}", body.trim_end(), auto_block)
    };
    fs::write(path, new_body)
        .map_err(|e| XtaskError::step(format!("write {}", path.display()), e))?;
    Ok(())
}

fn now_utc() -> String {
    Command::new("date")
        .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn git_short_sha() -> String {
    Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}
