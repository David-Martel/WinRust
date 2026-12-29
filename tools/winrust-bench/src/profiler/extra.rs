//! Extra profiler backends (`hyperfine`, `flamegraph`, `wpr-cpu`).
use super::{
    MAX_PROFILE_CAPTURE_BYTES, parse, run_cargo_tool, unique_run_dir,
    types::{ProfileMode, ProfileOptions, ProfileReport},
};
use crate::{catalog::CaseEntry, resources::find_tool_in_path, telemetry};
use std::{fs, path::{Path, PathBuf}, sync::atomic::{AtomicU64, Ordering}};

static WPR_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn next_wpr_instance() -> String {
    format!("winrust_bench_{}_{}", std::process::id(), WPR_SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Lossless POSIX/shell-words single-quote escaping (preserves backslashes, apostrophes, quotes, spaces).
pub(super) fn quote_shell_words_arg(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "'\\''"))
}

pub(super) fn is_etw_blocked(output: &str) -> bool {
    let low = output.to_ascii_lowercase();
    [
        "access is denied", "requires administrator", "administrator", "elevated",
        "insufficient privilege", "privilege", "event tracing", "etw session",
        "0xc5585011", "0x80070005",
    ].iter().any(|pat| low.contains(pat))
}

fn sample_tail(s: &telemetry::Sample, n: usize) -> String {
    format!("{}\n{}", s.stderr, s.stdout)
        .lines().rev().take(n).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ")
}

pub(super) fn run_hyperfine(
    case: &CaseEntry, prog: &str, effective_args: &[String], out_dir: &Path, repo_root: &Path,
    timeout_secs: u64, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("hyperfine") {
        return ProfileReport::unavailable(ProfileMode::Hyperfine, opts.require_tools, "hyperfine not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &format!("hyperfine-{}", case.id)) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Hyperfine, true, e),
    };
    let out_file = run_dir.join(format!("{}.hyperfine.json", case.id));
    let mut cmdline = vec![quote_shell_words_arg(prog)];
    cmdline.extend(effective_args.iter().map(|a| quote_shell_words_arg(a)));
    let args = vec![
        "--shell=none".into(),
        "--output=pipe".into(),
        "--warmup".into(), opts.warmup.to_string(),
        "--runs".into(), opts.iterations.max(1).to_string(),
        "--export-json".into(), out_file.to_string_lossy().into_owned(),
        cmdline.join(" "),
    ];
    let cwd = repo_root.join(&case.cwd);
    let sample = match telemetry::run_once_with_limit("hyperfine", &args, &cwd, timeout_secs, &[], MAX_PROFILE_CAPTURE_BYTES) {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Hyperfine, opts.require_tools, format!("hyperfine spawn failed: {e}")),
    };
    if sample.timed_out {
        return ProfileReport::unavailable(ProfileMode::Hyperfine, true, format!("hyperfine timed out after {timeout_secs}s"));
    }
    if sample.exit_code != Some(0) {
        return ProfileReport::unavailable(ProfileMode::Hyperfine, true, format!("hyperfine exit {:?}: {}", sample.exit_code, sample_tail(&sample, 4)));
    }
    let raw = match fs::read_to_string(&out_file) {
        Ok(r) => r,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Hyperfine, true, format!("hyperfine JSON missing at {}: {e}", out_file.display())),
    };
    let Some(stats) = parse::parse_hyperfine_json(&raw) else {
        return ProfileReport::unavailable(ProfileMode::Hyperfine, true, "hyperfine JSON missing valid result stats".into());
    };
    ProfileReport {
        mode: "hyperfine", status: "PASS",
        artifact_path: Some(out_file.to_string_lossy().into_owned()),
        artifact_size_bytes: Some(raw.len() as u64),
        wall_ms: Some(sample.wall_ms),
        mean_ms: Some(stats.mean_ms), stddev_ms: stats.stddev_ms, median_ms: Some(stats.median_ms),
        min_ms: Some(stats.min_ms), max_ms: Some(stats.max_ms), user_ms: stats.user_ms, system_ms: stats.system_ms,
        ..Default::default()
    }
}

pub(super) fn build_flamegraph_args(
    case: &CaseEntry, effective_args: &[String], svg: &Path, repo_root: &Path,
) -> Result<(Vec<String>, PathBuf), String> {
    let mut args = vec!["flamegraph".into(), "--output".into(), svg.to_string_lossy().into_owned()];
    if let Some(spec) = case.prebuild.as_ref() {
        if spec.target_kind != "test" {
            return Err(format!(
                "flamegraph does not support prebuilt target_kind '{}' for case '{}' (use samply or wpr-cpu for prebuilt bin unit-test binaries)",
                spec.target_kind, case.id
            ));
        }
        let manifest = spec.manifest_path.as_deref().unwrap_or("Cargo.toml");
        args.push("--manifest-path".into());
        args.push(repo_root.join(manifest).to_string_lossy().into_owned());
        if let Some(p) = spec.package.as_deref() { args.push("-p".into()); args.push(p.to_owned()); }
        if let Some(prof) = spec.profile.as_deref() {
            if prof == "release" { args.push("--release".into()); } else { args.push("--profile".into()); args.push(prof.to_owned()); }
        }
        args.push("--test".into());
        args.push(spec.target_name.clone());
        args.extend(spec.extra_args.iter().cloned());
    } else if case.program == "SELF" {
        args.push("--manifest-path".into());
        args.push(repo_root.join("Cargo.toml").to_string_lossy().into_owned());
        args.extend(["-p".into(), "winrust-bench".into(), "--bin".into(), "winrust-bench".into()]);
    } else {
        return Err(format!("flamegraph requires SELF or a prebuilt target_kind='test' case; unsupported for '{}'", case.id));
    }
    if !effective_args.is_empty() {
        args.push("--".into());
        args.extend(effective_args.iter().cloned());
    }
    Ok((args, repo_root.join(&case.cwd)))
}

pub(super) fn run_flamegraph(
    case: &CaseEntry, effective_args: &[String], out_dir: &Path, repo_root: &Path,
    timeout_secs: u64, jobs: usize, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("cargo-flamegraph") {
        return ProfileReport::unavailable(ProfileMode::Flamegraph, opts.require_tools, "cargo-flamegraph not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &format!("flamegraph-{}", case.id)) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Flamegraph, true, e),
    };
    let svg = run_dir.join(format!("{}.svg", case.id));
    let (args, cwd) = match build_flamegraph_args(case, effective_args, &svg, repo_root) {
        Ok(v) => v,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Flamegraph, opts.require_tools, e),
    };
    match run_cargo_tool(ProfileMode::Flamegraph, "cargo-flamegraph", args, &cwd, timeout_secs, jobs, opts.require_tools) {
        Ok((_, wall_ms)) => {
            let size = fs::metadata(&svg).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len());
            ProfileReport {
                mode: "flamegraph", status: if size.is_some() { "PASS" } else { "FAIL" },
                message: size.is_none().then(|| format!("flamegraph SVG missing or empty at {}", svg.display())),
                artifact_path: size.map(|_| svg.to_string_lossy().into_owned()),
                artifact_size_bytes: size, wall_ms: Some(wall_ms), ..Default::default()
            }
        }
        Err(mut r) => {
            if let Some(msg) = r.message.as_deref() {
                if !opts.require_tools && is_etw_blocked(msg) { r.status = "UNSUPPORTED"; }
            }
            *r
        }
    }
}

fn cancel_wpr_note<F>(instance: &str, repo_root: &Path, exec: &mut F) -> String
where
    F: FnMut(&str, &[String], &Path, u64) -> Result<telemetry::Sample, String>,
{
    let cancel_args = vec!["-cancel".into(), "-instancename".into(), instance.to_owned()];
    match exec("wpr", &cancel_args, repo_root, 10) {
        Ok(s) if !s.timed_out && s.exit_code == Some(0) => "cleanup cancel ok".into(),
        Ok(s) if s.timed_out => "cleanup cancel timed out".into(),
        Ok(s) => format!("cleanup cancel exit {:?}: {}", s.exit_code, sample_tail(&s, 2)),
        Err(e) => format!("cleanup cancel spawn failed: {e}"),
    }
}

pub(super) fn run_wpr_cpu_with<F>(
    case: &CaseEntry, prog: &str, effective_args: &[String], etl: &Path, instance: &str,
    repo_root: &Path, timeout_secs: u64, opts: ProfileOptions, mut exec: F,
) -> ProfileReport
where
    F: FnMut(&str, &[String], &Path, u64) -> Result<telemetry::Sample, String>,
{
    let fail = |msg: String| ProfileReport { mode: "wpr-cpu", status: "FAIL", message: Some(msg), ..Default::default() };
    let start_args = vec!["-start".into(), "CPU".into(), "-instancename".into(), instance.to_owned()];
    let started = match exec("wpr", &start_args, repo_root, 15) {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::WprCpu, opts.require_tools, format!("wpr spawn failed: {e}")),
    };
    if started.timed_out {
        let note = cancel_wpr_note(instance, repo_root, &mut exec);
        return fail(format!("wpr -start CPU timed out; {note}"));
    }
    if started.exit_code != Some(0) {
        let combined = format!("{}\n{}", started.stderr, started.stdout);
        let blocked = is_etw_blocked(&combined);
        return ProfileReport::unavailable(
            ProfileMode::WprCpu, opts.require_tools || !blocked,
            format!("wpr -start CPU failed ({:?}): {}", started.exit_code, sample_tail(&started, 3)),
        );
    }
    let cwd = repo_root.join(&case.cwd);
    let run_res = exec(prog, effective_args, &cwd, timeout_secs);
    let stop_args = vec!["-stop".into(), etl.to_string_lossy().into_owned(), "-instancename".into(), instance.to_owned()];
    let stopped = exec("wpr", &stop_args, repo_root, 30);
    let stop_err = match &stopped {
        Ok(s) if !s.timed_out && s.exit_code == Some(0) => None,
        Ok(s) if s.timed_out => Some("wpr -stop timed out".into()),
        Ok(s) => Some(format!("wpr -stop exit {:?}: {}", s.exit_code, sample_tail(s, 3))),
        Err(e) => Some(format!("wpr -stop spawn failed: {e}")),
    };
    if let Some(err) = stop_err {
        let note = cancel_wpr_note(instance, repo_root, &mut exec);
        return fail(format!("{err}; {note}"));
    }
    let run_sample = match run_res {
        Ok(s) => s,
        Err(e) => return fail(format!("target spawn under wpr failed: {e}")),
    };
    if run_sample.timed_out { return fail(format!("target timed out under wpr after {timeout_secs}s")); }
    if run_sample.exit_code != Some(0) { return fail(format!("target exit {:?} under wpr: {}", run_sample.exit_code, sample_tail(&run_sample, 3))); }
    let combined = format!("{}\n{}", run_sample.stdout, run_sample.stderr);
    if let Err(msg) = crate::runner::checks::verify_expectations(&case.expect, &combined) {
        return fail(format!("target under wpr failed expectations: {msg}"));
    }
    let Some(size) = fs::metadata(etl).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len()) else {
        return fail(format!("WPR ETL trace missing or empty at {}", etl.display()));
    };
    ProfileReport {
        mode: "wpr-cpu", status: "PASS",
        artifact_path: Some(etl.to_string_lossy().into_owned()),
        artifact_size_bytes: Some(size), wall_ms: Some(run_sample.wall_ms), ..Default::default()
    }
}

pub(super) fn run_wpr_cpu(
    case: &CaseEntry, prog: &str, effective_args: &[String], out_dir: &Path, repo_root: &Path,
    timeout_secs: u64, jobs: usize, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("wpr") {
        return ProfileReport::unavailable(ProfileMode::WprCpu, opts.require_tools, "wpr not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &format!("wpr-{}", case.id)) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::WprCpu, true, e),
    };
    let etl = run_dir.join(format!("{}.etl", case.id));
    let instance = next_wpr_instance();
    let target_envs = [("CARGO_BUILD_JOBS", jobs.max(1).to_string())];
    run_wpr_cpu_with(case, prog, effective_args, &etl, &instance, repo_root, timeout_secs, opts, |p, a, cwd, t| {
        let envs: &[(&str, String)] = if p == "wpr" { &[] } else { &target_envs };
        telemetry::run_once_with_limit(p, a, cwd, t, envs, MAX_PROFILE_CAPTURE_BYTES).map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ExpectSpec, Lane, PrebuildSpec};

    fn mk_case(id: &str, program: &str, prebuild: Option<PrebuildSpec>) -> CaseEntry {
        CaseEntry {
            id: id.into(), target_id: "t".into(), lane: Lane::Bench, tier: "fast".into(),
            description: "d".into(), program: program.into(), args: vec![], cwd: "sub/dir".into(),
            timeout_secs: 60, requires_admin: false, requires_live_vm: false,
            artifact: None, prebuild, expect: ExpectSpec::default(), fixture: None,
        }
    }

    fn mk_sample(exit_code: Option<i32>, timed_out: bool, stderr: &str) -> telemetry::Sample {
        telemetry::Sample {
            exit_code, timed_out, wall_ms: 12.5, stdout: String::new(), stderr: stderr.into(),
            cpu_user_ms: None, cpu_kernel_ms: None, cpu_cycles: None, total_processes: None,
            peak_working_set_kib: None, peak_pagefile_kib: None, private_bytes_kib: None,
            page_faults: None, read_ops: None, write_ops: None, read_bytes: None, write_bytes: None,
            handles: None, gdi_objects: None, user_objects: None,
            job_object_used: false, affinity_applied: false, priority_applied: false, output_drain_timed_out: false,
        }
    }

    #[test]
    fn quote_shell_words_arg_preserves_backslashes_apostrophes_and_spaces() {
        assert_eq!(quote_shell_words_arg(r"T:\a\b.exe"), r"'T:\a\b.exe'");
        assert_eq!(quote_shell_words_arg(r"\\?\C:\foo"), r"'\\?\C:\foo'");
        assert_eq!(quote_shell_words_arg("don't"), "'don'\\''t'");
        assert_eq!(quote_shell_words_arg("a \"b\" c"), "'a \"b\" c'");
        assert_eq!(quote_shell_words_arg(""), "''");
    }

    #[test]
    fn build_flamegraph_args_preserves_target_cwd_and_argv() {
        let root = Path::new("repo");
        let svg = Path::new("out.svg");
        let pre = PrebuildSpec {
            manifest_path: Some("plugins/rust-search/Cargo.toml".into()),
            package: Some("rust-search".into()), profile: Some("bench".into()),
            target_kind: "test".into(), target_name: "rs_tests".into(), extra_args: vec!["--features".into(), "x".into()],
        };
        let c = mk_case("bench-rs", "PREBUILT", Some(pre));
        let eff = vec!["my_test".into(), "--exact".into(), "--ignored".into()];
        let (args, cwd) = build_flamegraph_args(&c, &eff, svg, root).unwrap();
        assert_eq!(cwd, root.join("sub/dir"));
        assert!(!args.iter().any(|a| a == "--locked"), "cargo-flamegraph rejects --locked");
        assert!(args.windows(2).any(|w| w == ["--manifest-path", &root.join("plugins/rust-search/Cargo.toml").to_string_lossy()]));
        assert!(args.windows(2).any(|w| w == ["--test", "rs_tests"]));
        assert!(args.ends_with(&["--".into(), "my_test".into(), "--exact".into(), "--ignored".into()]));
        let cat = crate::catalog::Catalog::parse(crate::catalog::DEFAULT_CATALOG_JSON).unwrap();
        let excl = cat.cases.iter().find(|x| x.id == "bench-search-exclusions").unwrap();
        assert!(build_flamegraph_args(excl, &excl.args, svg, root).is_err(), "prebuilt bin unit-test case must be rejected");
        assert!(build_flamegraph_args(&mk_case("raw", "cargo", None), &[], svg, root).is_err());
        assert!(build_flamegraph_args(&mk_case("ps", "pwsh", None), &[], svg, root).is_err());
    }

    #[test]
    fn wpr_validates_etw_errors_partial_etl_and_cleanup_errors() {
        let inst1 = next_wpr_instance();
        let inst2 = next_wpr_instance();
        assert_ne!(inst1, inst2, "WPR capture instance names must be unique across calls");
        assert!(!is_etw_blocked("network error while starting"));
        assert!(is_etw_blocked("error 0xC5585011 access is denied"));
        let root = Path::new(".");
        let mut c = mk_case("wpr-t", "SELF", None);
        c.expect.output_contains = vec!["expected-marker".into()];
        let dir = unique_run_dir(&std::env::temp_dir(), "winrust-wpr-ut").unwrap();
        let etl = dir.join("partial.etl");
        fs::write(&etl, b"partial-etl-bytes").unwrap();
        let opts = ProfileOptions::default();

        // Partial non-empty ETL with failed stop + failed cancel must FAIL and omit artifact_path.
        let mut step = 0;
        let r = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, a, _, _| {
            step += 1;
            match a.first().map(String::as_str) {
                Some("-start") => Ok(mk_sample(Some(0), false, "")),
                Some("-stop") => Ok(mk_sample(Some(1), false, "stop boom")),
                Some("-cancel") => Ok(mk_sample(Some(2), false, "cancel boom")),
                _ => Ok(mk_sample(Some(0), false, "")),
            }
        });
        assert_eq!(step, 4);
        assert_eq!(r.status, "FAIL");
        assert!(r.artifact_path.is_none());
        let msg = r.message.unwrap_or_default();
        assert!(msg.contains("stop boom") && msg.contains("cancel boom"), "got: {msg}");

        // Network error on start must FAIL, never UNSUPPORTED.
        let r_net = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, _, _, _| Ok(mk_sample(Some(1), false, "network error")));
        assert_eq!(r_net.status, "FAIL");

        // Unelevated ETW error returns UNSUPPORTED by default.
        let r_etw = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, _, _, _| Ok(mk_sample(Some(1), false, "0xc5585011")));
        assert_eq!(r_etw.status, "UNSUPPORTED");

        // Target failure with valid start/stop/ETL must FAIL.
        let r_tgt = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, a, _, _| {
            if a.first().map(String::as_str) == Some("-start") || a.first().map(String::as_str) == Some("-stop") {
                Ok(mk_sample(Some(0), false, ""))
            } else {
                Ok(mk_sample(Some(7), false, "target crashed"))
            }
        });
        assert_eq!(r_tgt.status, "FAIL");

        // Target exit 0 without expected output marker must FAIL.
        let r_exp = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, _, _, _| Ok(mk_sample(Some(0), false, "")));
        assert_eq!(r_exp.status, "FAIL");
        assert!(r_exp.message.unwrap_or_default().contains("expectations"));

        // Happy path: all 4 steps and target expectations succeed and ETL exists.
        let r_ok = run_wpr_cpu_with(&c, "p.exe", &[], &etl, "inst", root, 5, opts, |_, _, _, _| {
            let mut s = mk_sample(Some(0), false, "");
            s.stdout = "expected-marker".into();
            Ok(s)
        });
        assert_eq!(r_ok.status, "PASS");
        assert_eq!(r_ok.artifact_size_bytes, Some(17));
        let _ = fs::remove_dir_all(&dir);
    }
}
