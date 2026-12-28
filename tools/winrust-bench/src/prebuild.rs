//! Cargo JSON `--no-run` prebuilder and test/benchmark output parsers.
use crate::{catalog::PrebuildSpec, telemetry};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    fs,
    path::{Path, PathBuf},
};

const MAX_PREBUILD_CAPTURE_BYTES: usize = 4 * 1024 * 1024;

pub fn resolve_cargo_exe() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

/// Parses the matching test executable path from `cargo test --no-run --message-format=json` stdout.
pub fn parse_artifact_executable(stdout: &str, target_kind: &str, target_name: &str) -> Result<PathBuf, String> {
    let mut matched: Vec<PathBuf> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else { continue };
        if v.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }
        if v.pointer("/profile/test").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let Some(exe) = v.get("executable").and_then(Value::as_str) else { continue };
        let name = v.pointer("/target/name").and_then(Value::as_str).unwrap_or("");
        let kind_ok = v
            .pointer("/target/kind")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|k| k.as_str() == Some(target_kind)));
        if name == target_name && kind_ok {
            matched.push(PathBuf::from(exe));
        }
    }
    match matched.len() {
        1 => Ok(matched.remove(0)),
        0 => Err(format!("no test executable artifact matched kind='{target_kind}' name='{target_name}'")),
        n => Err(format!("ambiguous test executable artifact ({n} matches) for kind='{target_kind}' name='{target_name}'")),
    }
}

fn build_cargo_args(spec: &PrebuildSpec, repo_root: &Path) -> Result<Vec<String>, String> {
    let mut args = vec!["test".into(), "--locked".into(), "--no-run".into(), "--message-format=json".into()];
    if let Some(m) = spec.manifest_path.as_deref() {
        args.push("--manifest-path".into());
        args.push(repo_root.join(m).to_string_lossy().into_owned());
    }
    if let Some(p) = spec.package.as_deref() {
        args.push("-p".into());
        args.push(p.to_owned());
    }
    if let Some(prof) = spec.profile.as_deref() {
        if prof == "release" {
            args.push("--release".into());
        } else {
            args.push("--profile".into());
            args.push(prof.to_owned());
        }
    }
    match spec.target_kind.as_str() {
        "bin" => { args.push("--bin".into()); args.push(spec.target_name.clone()); }
        "test" => { args.push("--test".into()); args.push(spec.target_name.clone()); }
        "lib" => { args.push("--lib".into()); }
        other => return Err(format!("unsupported prebuild target_kind '{other}'")),
    }
    args.extend(spec.extra_args.iter().cloned());
    Ok(args)
}

/// Extracts bounded compiler error diagnostics from `cargo --message-format=json` stdout.
pub(crate) fn extract_cargo_diagnostics(stdout: &str, max_errors: usize) -> Vec<String> {
    if max_errors == 0 { return Vec::new(); }
    let mut errors = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') { continue; }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else { continue };
        if v.get("reason").and_then(Value::as_str) != Some("compiler-message") { continue; }
        if v.pointer("/message/level").and_then(Value::as_str) != Some("error") { continue; }
        let msg = v.pointer("/message/message").and_then(Value::as_str).unwrap_or("compiler error").trim();
        let code = v.pointer("/message/code/code").and_then(Value::as_str);
        let spans = v.pointer("/message/spans").and_then(Value::as_array);
        let primary = spans.and_then(|arr| {
            arr.iter().find(|s| s.get("is_primary").and_then(Value::as_bool) == Some(true)).or_else(|| arr.first())
        });
        let loc = primary.and_then(|s| {
            let file = s.get("file_name").and_then(Value::as_str)?;
            let line_no = s.get("line_start").and_then(Value::as_u64)?;
            let col = s.get("column_start").and_then(Value::as_u64);
            Some(match col {
                Some(c) => format!("{file}:{line_no}:{c}"),
                None => format!("{file}:{line_no}"),
            })
        });
        let formatted = match (code, loc) {
            (Some(c), Some(l)) => format!("error[{c}]: {msg} ({l})"),
            (Some(c), None) => format!("error[{c}]: {msg}"),
            (None, Some(l)) => format!("error: {msg} ({l})"),
            (None, None) => format!("error: {msg}"),
        };
        errors.push(formatted);
        if errors.len() >= max_errors { break; }
    }
    errors
}

pub(crate) fn run_bounded_prebuild(program: &str, args: &[String], cwd: &Path, jobs: usize, timeout_secs: u64) -> Result<String, String> {
    let envs = [("CARGO_BUILD_JOBS", jobs.max(1).to_string())];
    let sample = telemetry::run_once_with_limit(program, args, cwd, timeout_secs, &envs, MAX_PREBUILD_CAPTURE_BYTES)
        .map_err(|e| format!("failed to launch '{program}': {e}"))?;
    if sample.timed_out {
        return Err(format!("prebuild timed out after {timeout_secs}s"));
    }
    if sample.exit_code != Some(0) {
        let diags = extract_cargo_diagnostics(&sample.stdout, 3);
        let detail = if !diags.is_empty() {
            diags.join(" | ")
        } else {
            sample.stderr.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ")
        };
        return Err(format!("prebuild failed ({:?}): {detail}", sample.exit_code));
    }
    Ok(sample.stdout)
}

/// Prebuilds a test binary once using `--locked --no-run --message-format=json` with a hard timeout
/// and returns `(exe_path, exact_bytes)`.
pub fn resolve_executable(spec: &PrebuildSpec, repo_root: &Path, jobs: usize, timeout_secs: u64) -> Result<(PathBuf, u64), String> {
    let cargo = resolve_cargo_exe();
    let args = build_cargo_args(spec, repo_root)?;
    let stdout = run_bounded_prebuild(&cargo, &args, repo_root, jobs, timeout_secs.max(1))?;
    let exe = parse_artifact_executable(&stdout, &spec.target_kind, &spec.target_name)?;
    let meta = fs::metadata(&exe).map_err(|e| format!("prebuilt executable missing at {}: {e}", exe.display()))?;
    if !meta.is_file() {
        return Err(format!("prebuilt executable is not a regular file: {}", exe.display()));
    }
    Ok((exe, meta.len()))
}

/// Sums passed test counts from Cargo test runner summary lines (`test result: ok. N passed; ...`).
pub fn parse_tests_passed(output: &str) -> Option<u64> {
    let mut found = false;
    let mut total = 0u64;
    for line in output.lines() {
        let Some(rest) = line.split("test result: ok.").nth(1) else { continue };
        let Some(tok) = rest.split_whitespace().next() else { continue };
        if let Ok(n) = tok.parse::<u64>() {
            total += n;
            found = true;
        }
    }
    found.then_some(total)
}

fn parse_duration_ms(token: &str) -> Option<f64> {
    let s = token.trim().trim_end_matches([',', ';', ')', ']']);
    let (num, scale) = if let Some(v) = s.strip_suffix("µs").or_else(|| s.strip_suffix("us")) {
        (v, 0.001)
    } else if let Some(v) = s.strip_suffix("ns") {
        (v, 0.000_001)
    } else if let Some(v) = s.strip_suffix("ms") {
        (v, 1.0)
    } else {
        (s.strip_suffix('s')?, 1000.0)
    };
    let val = num.parse::<f64>().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val * scale)
}

/// Extracts `(plain_hits, excl_hits)` numeric pairs per term from `rust-search` exclusion bench output.
pub fn parse_search_hits(output: &str) -> BTreeMap<String, (u64, u64)> {
    let mut out = BTreeMap::new();
    for line in output.lines() {
        let t = line.trim();
        let Some(term) = t.strip_prefix("[\"").and_then(|s| s.split("\"]").next()) else { continue };
        let Some((_, after_colon)) = t.split_once("]:") else { continue };
        let Some((plain_part, excl_part)) = after_colon.split_once("with 4 exclusions") else { continue };
        let parse_hits = |seg: &str| -> Option<u64> {
            seg.split_whitespace().zip(seg.split_whitespace().skip(1))
                .find(|(_, next)| *next == "hits")
                .and_then(|(num, _)| num.parse::<u64>().ok())
        };
        if let (Some(plain), Some(excl)) = (parse_hits(plain_part), parse_hits(excl_part)) {
            out.insert(term.to_owned(), (plain, excl));
        }
    }
    out
}

/// Extracts heap allocation summary counts from `dhat` stdout/stderr lines.
pub fn parse_dhat_summary(output: &str) -> BTreeMap<String, u64> {
    let parse_num = |tok: &str| tok.replace(',', "").parse::<u64>().ok();
    let mut out = BTreeMap::new();
    for line in output.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("dhat:") else { continue };
        let r = rest.trim();
        if let Some(after) = r.strip_prefix("Total:") {
            let parts: Vec<&str> = after.split_whitespace().collect();
            if parts.len() >= 5 && parts[1] == "bytes" && parts[2] == "in" && parts[4] == "blocks" {
                if let Some(b) = parse_num(parts[0]) { out.insert("total_bytes".into(), b); }
                if let Some(n) = parse_num(parts[3]) { out.insert("total_blocks".into(), n); }
            }
        } else if let Some(after) = r.strip_prefix("At t-gmax:") {
            let parts: Vec<&str> = after.split_whitespace().collect();
            if parts.len() >= 2 && parts[1] == "bytes" {
                if let Some(b) = parse_num(parts[0]) { out.insert("tgmax_bytes".into(), b); }
            }
        } else if let Some(after) = r.strip_prefix("At t-end:") {
            let parts: Vec<&str> = after.split_whitespace().collect();
            if parts.len() >= 2 && parts[1] == "bytes" {
                if let Some(b) = parse_num(parts[0]) { out.insert("tend_bytes".into(), b); }
            }
        }
    }
    out
}

/// Extracts inner benchmark timings from known WinRust bench output lines (stdout + stderr).
pub fn parse_inner_timings(output: &str) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for line in output.lines() {
        let t = line.trim();
        // rust-search bench_exclusions: ["name_77"]: 11110 hits in 5.58ms; with 4 exclusions 11110 hits in 5.71ms
        if t.starts_with("[\"") && t.contains("hits in ") {
            if let Some(term) = t.strip_prefix("[\"").and_then(|s| s.split("\"]").next()) {
                let parts: Vec<&str> = t.split("hits in ").collect();
                if parts.len() >= 2 {
                    if let Some(tok) = parts[1].split_whitespace().next() {
                        if let Some(ms) = parse_duration_ms(tok) {
                            out.insert(format!("{term}_plain_ms"), ms);
                        }
                    }
                }
                if parts.len() >= 3 {
                    if let Some(tok) = parts[2].split_whitespace().next() {
                        if let Some(ms) = parse_duration_ms(tok) {
                            out.insert(format!("{term}_excl_ms"), ms);
                        }
                    }
                }
            }
        }
        // rust-search bench_snapshot: snapshot 53 MB: write 33.42ms, load+validate 24.42ms
        if t.starts_with("snapshot ") && t.contains("write ") && t.contains("load+validate ") {
            if let Some(tok) = t.split("write ").nth(1).and_then(|s| s.split_whitespace().next()) {
                if let Some(ms) = parse_duration_ms(tok) {
                    out.insert("snapshot_write_ms".into(), ms);
                }
            }
            if let Some(tok) = t.split("load+validate ").nth(1).and_then(|s| s.split_whitespace().next()) {
                if let Some(ms) = parse_duration_ms(tok) {
                    out.insert("snapshot_load_ms".into(), ms);
                }
            }
        }
        // zipx::tests::bench: BENCH sources ... in 12.3ms (inflate 4.5ms), zip crate ... in 18.2ms
        if let Some(rest) = t.strip_prefix("BENCH ") {
            let name = rest.split_whitespace().next().unwrap_or("case");
            if let Some(after_in) = rest.split(" B in ").nth(1) {
                if let Some(tok) = after_in.split_whitespace().next() {
                    if let Some(ms) = parse_duration_ms(tok) {
                        out.insert(format!("zipx_{name}_ours_ms"), ms);
                    }
                }
            }
            if let Some(after_inf) = rest.split("(inflate ").nth(1) {
                if let Some(tok) = after_inf.split_whitespace().next() {
                    if let Some(ms) = parse_duration_ms(tok) {
                        out.insert(format!("zipx_{name}_inflate_ms"), ms);
                    }
                }
            }
        }
    }
    // winrust-picker desktop CSV: index,ready_ms,listed_ms,closed_ms,handles,gdi,user,peak_kib
    let mut ready_vals = Vec::new();
    let mut listed_vals = Vec::new();
    let mut closed_vals = Vec::new();
    let mut in_picker_csv = false;
    for line in output.lines() {
        let t = line.trim();
        if t.starts_with("index,ready_ms,listed_ms,closed_ms") {
            in_picker_csv = true;
            continue;
        }
        if !in_picker_csv { continue; }
        let cols: Vec<&str> = t.split(',').collect();
        if cols.len() >= 8 && cols[0].parse::<u64>().is_ok() {
            if let (Ok(r), Ok(l), Ok(c)) = (cols[1].parse::<f64>(), cols[2].parse::<f64>(), cols[3].parse::<f64>()) {
                ready_vals.push(r);
                listed_vals.push(l);
                closed_vals.push(c);
            }
        } else if !t.is_empty() {
            in_picker_csv = false;
        }
    }
    if !ready_vals.is_empty() {
        out.insert("picker_ready_ms".into(), crate::stats::median_f64(ready_vals));
        out.insert("picker_listed_ms".into(), crate::stats::median_f64(listed_vals));
        out.insert("picker_closed_ms".into(), crate::stats::median_f64(closed_vals));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    // Protects Cargo JSON artifact extraction against picking wrong or stale executables.
    // Detects missing profile.test filter, wrong target kind, or ambiguous matches.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/prebuild.rs.
    #[test]
    fn parse_artifact_executable_selects_exact_test_binary_and_rejects_ambiguity() {
        let stream = concat!(
            r#"{"reason":"compiler-artifact","profile":{"test":false},"target":{"name":"rs","kind":["bin"]},"executable":"C:\\stale\\rs.exe"}"#, "\n",
            r#"{"reason":"compiler-artifact","profile":{"test":true},"target":{"name":"rs","kind":["bin"]},"executable":"C:\\fresh\\rs-abc.exe"}"#, "\n",
            r#"{"reason":"build-finished","success":true}"#
        );
        let exe = parse_artifact_executable(stream, "bin", "rs").unwrap();
        assert_eq!(exe, PathBuf::from(r"C:\fresh\rs-abc.exe"));
        assert!(parse_artifact_executable(stream, "test", "rs").is_err());
        let dup = format!("{stream}\n{{\"reason\":\"compiler-artifact\",\"profile\":{{\"test\":true}},\"target\":{{\"name\":\"rs\",\"kind\":[\"bin\"]}},\"executable\":\"C:\\\\dup.exe\"}}");
        assert!(parse_artifact_executable(&dup, "bin", "rs").is_err());
    }

    // Protects zero-test selector detection and inner benchmark timing extraction.
    // Detects missing summary matches or broken us/ms/s duration parsing.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/prebuild.rs.
    #[test]
    fn parses_test_counts_and_rust_search_inner_timings() {
        assert_eq!(parse_tests_passed("test result: ok. 0 passed; 0 failed; 6 ignored"), Some(0));
        assert_eq!(parse_tests_passed("test result: ok. 1 passed; 0 failed; 5 ignored"), Some(1));
        assert_eq!(parse_tests_passed("no summary line"), None);

        let out = "[\"name_77\"]: 11110 hits in 5.58ms; with 4 exclusions 11110 hits in 5710µs\n\
                   [\"file\"]: 1499900 hits in 5.31ms; with 4 exclusions 1499900 hits in 9.44ms\n\
                   snapshot 53 MB: write 33.42ms, load+validate 0.025s\n";
        let m = parse_inner_timings(out);
        assert!((m["name_77_plain_ms"] - 5.58).abs() < 1e-6);
        assert!((m["name_77_excl_ms"] - 5.71).abs() < 1e-6);
        assert!((m["snapshot_write_ms"] - 33.42).abs() < 1e-6);
        assert!((m["snapshot_load_ms"] - 25.0).abs() < 1e-6);
        let hits = parse_search_hits(out);
        assert_eq!(hits.get("name_77"), Some(&(11110, 11110)));
        assert_eq!(hits.get("file"), Some(&(1499900, 1499900)));

        let picker = "index,ready_ms,listed_ms,closed_ms,handles,gdi,user,peak_kib\n\
                      0,10.0,20.0,30.0,80,5,10,12000\n\
                      1,14.0,26.0,40.0,82,5,10,12100\n";
        let pm = parse_inner_timings(picker);
        assert!((pm["picker_ready_ms"] - 12.0).abs() < 1e-6);
        assert!((pm["picker_listed_ms"] - 23.0).abs() < 1e-6);
        assert!((pm["picker_closed_ms"] - 35.0).abs() < 1e-6);

        let dhat = "dhat: Total:     1,234,567 bytes in 42 blocks\ndhat: At t-gmax: 65,536 bytes in 2 blocks\ndhat: At t-end:  0 bytes in 0 blocks\n";
        let hs = parse_dhat_summary(dhat);
        assert_eq!(hs.get("total_bytes"), Some(&1_234_567));
        assert_eq!(hs.get("total_blocks"), Some(&42));
        assert_eq!(hs.get("tgmax_bytes"), Some(&65_536));
        assert_eq!(hs.get("tend_bytes"), Some(&0));
    }

    // Protects prebuild failure diagnostics extraction from Cargo JSON output.
    // Detects ignoring compiler error messages, including warnings, or failing to cap results.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/prebuild.rs.
    #[test]
    fn extract_cargo_diagnostics_captures_bounded_errors_and_ignores_warnings() {
        let stream = concat!(
            r#"{"reason":"compiler-message","message":{"level":"warning","message":"unused var","code":{"code":"unused_variables"},"spans":[{"file_name":"src/a.rs","line_start":1,"column_start":5,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"level":"error","message":"cannot find value `x`","code":{"code":"E0425"},"spans":[{"file_name":"src/b.rs","line_start":12,"column_start":9,"is_primary":false},{"file_name":"src/c.rs","line_start":42,"column_start":7,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"level":"error","message":"mismatched types","code":null,"spans":[{"file_name":"src/d.rs","line_start":8,"column_start":null,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"level":"error","message":"third error","code":{"code":"E0001"},"spans":[]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"level":"error","message":"fourth error","code":{"code":"E0002"},"spans":[]}}"#
        );
        let diags = extract_cargo_diagnostics(stream, 3);
        assert_eq!(diags, vec![
            "error[E0425]: cannot find value `x` (src/c.rs:42:7)",
            "error: mismatched types (src/d.rs:8)",
            "error[E0001]: third error",
        ]);
        assert!(extract_cargo_diagnostics("not json\n", 3).is_empty());
        assert!(extract_cargo_diagnostics(stream, 0).is_empty());
    }

    // Protects prebuild execution against hanging indefinitely on a stalled Cargo lock or build script.
    // Detects unguarded Command::output() blocking the entire harness queue.
    // Needs: PowerShell (`pwsh`). Breadcrumb: tools/winrust-bench/src/prebuild.rs.
    #[test]
    fn bounded_prebuild_terminates_hung_subprocess_at_timeout() {
        let start = Instant::now();
        let args = vec!["-NoProfile".into(), "-Command".into(), "Start-Sleep -Seconds 15".into()];
        let err = run_bounded_prebuild("pwsh", &args, Path::new("."), 1, 1).unwrap_err();
        assert!(err.contains("timed out"), "unexpected error: {err}");
        assert!(start.elapsed() < Duration::from_secs(6), "prebuild did not terminate promptly: {:?}", start.elapsed());
    }
}
