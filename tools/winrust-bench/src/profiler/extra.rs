//! Extra profiler backends (`hyperfine`, `flamegraph`, `wpr-cpu`) and opt-in retention pruning.
use super::{
    MAX_PROFILE_CAPTURE_BYTES, parse, push_cargo_target_args, run_cargo_tool, unique_run_dir,
    types::{ProfileMode, ProfileOptions, ProfileReport},
};
use crate::{catalog::CaseEntry, resources::find_tool_in_path, telemetry};
use std::{fs, path::Path};

fn quote_cmdline_arg(arg: &str) -> String {
    if arg.is_empty() || arg.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_owned()
    }
}

fn is_etw_blocked(output: &str) -> bool {
    let low = output.to_ascii_lowercase();
    low.contains("access is denied")
        || low.contains("administrator")
        || low.contains("elevated")
        || low.contains("etw")
        || low.contains("privilege")
        || low.contains("0xc5585011")
        || low.contains("0x80070005")
}

/// Keeps only the newest `retain` run directories matching `<prefix>-run-*` under `base`.
/// Does nothing when `retain == 0` (the default).
pub(super) fn prune_old_run_dirs(base: &Path, prefix: &str, retain: usize) -> usize {
    if retain == 0 { return 0; }
    let match_prefix = format!("{prefix}-run-");
    let Ok(entries) = fs::read_dir(base) else { return 0 };
    let mut dirs: Vec<(std::path::PathBuf, String)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() { return None; }
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(&match_prefix).then_some((p, name))
        })
        .collect();
    if dirs.len() <= retain { return 0; }
    // Sort newest first: extract numeric `<ts>` suffix when present, falling back to name.
    let key = |name: &str| -> (u128, u32, String) {
        let rest = name.strip_prefix(&match_prefix).unwrap_or("");
        let mut parts = rest.split('-');
        let ts = parts.next().and_then(|s| s.parse::<u128>().ok()).unwrap_or(0);
        let _pid = parts.next();
        let seq = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
        (ts, seq, name.to_owned())
    };
    dirs.sort_by(|a, b| key(&b.1).cmp(&key(&a.1)));
    let mut removed = 0usize;
    for (old, _) in dirs.into_iter().skip(retain) {
        if fs::remove_dir_all(&old).is_ok() { removed += 1; }
    }
    removed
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
    // hyperfine --shell=none parses commands with shell-words rules where '\' is an escape char.
    let prog_norm = prog.replace('\\', "/");
    let mut cmdline = vec![quote_cmdline_arg(&prog_norm)];
    cmdline.extend(effective_args.iter().map(|a| quote_cmdline_arg(&a.replace('\\', "/"))));
    let args = vec![
        "--shell=none".into(),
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
        let tail: String = format!("{}\n{}", sample.stderr, sample.stdout).lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        return ProfileReport::unavailable(ProfileMode::Hyperfine, true, format!("hyperfine exit {:?}: {tail}", sample.exit_code));
    }
    let raw = match fs::read_to_string(&out_file) {
        Ok(r) => r,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Hyperfine, true, format!("hyperfine JSON missing at {}: {e}", out_file.display())),
    };
    let Some(stats) = parse::parse_hyperfine_json(&raw) else {
        return ProfileReport::unavailable(ProfileMode::Hyperfine, true, "hyperfine JSON missing valid result stats".into());
    };
    let _ = prune_old_run_dirs(out_dir, &format!("hyperfine-{}", case.id), opts.retain);
    ProfileReport {
        mode: "hyperfine",
        status: "PASS",
        artifact_path: Some(out_file.to_string_lossy().into_owned()),
        artifact_size_bytes: Some(raw.len() as u64),
        wall_ms: Some(sample.wall_ms),
        mean_ms: Some(stats.mean_ms),
        stddev_ms: stats.stddev_ms,
        median_ms: Some(stats.median_ms),
        min_ms: Some(stats.min_ms),
        max_ms: Some(stats.max_ms),
        user_ms: stats.user_ms,
        system_ms: stats.system_ms,
        ..Default::default()
    }
}

pub(super) fn run_flamegraph(
    case: &CaseEntry, out_dir: &Path, repo_root: &Path, timeout_secs: u64, jobs: usize, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("cargo-flamegraph") {
        return ProfileReport::unavailable(ProfileMode::Flamegraph, opts.require_tools, "cargo-flamegraph not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &format!("flamegraph-{}", case.id)) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Flamegraph, true, e),
    };
    let svg = run_dir.join(format!("{}.svg", case.id));
    let mut args = vec!["flamegraph".into(), "--locked".into(), "--output".into(), svg.to_string_lossy().into_owned()];
    if let Err(e) = push_cargo_target_args(&mut args, case, repo_root, true, true) {
        return ProfileReport::unavailable(ProfileMode::Flamegraph, opts.require_tools, e);
    }
    match run_cargo_tool(ProfileMode::Flamegraph, "cargo-flamegraph", args, repo_root, timeout_secs, jobs, opts.require_tools) {
        Ok((_, wall_ms)) => {
            let size = fs::metadata(&svg).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len());
            let _ = prune_old_run_dirs(out_dir, &format!("flamegraph-{}", case.id), opts.retain);
            ProfileReport {
                mode: "flamegraph",
                status: if size.is_some() { "PASS" } else { "FAIL" },
                message: size.is_none().then(|| format!("flamegraph SVG missing or empty at {}", svg.display())),
                artifact_path: size.map(|_| svg.to_string_lossy().into_owned()),
                artifact_size_bytes: size,
                wall_ms: Some(wall_ms),
                ..Default::default()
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

pub(super) fn run_wpr_cpu(
    case: &CaseEntry, prog: &str, effective_args: &[String], out_dir: &Path, repo_root: &Path, timeout_secs: u64, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("wpr") {
        return ProfileReport::unavailable(ProfileMode::WprCpu, opts.require_tools, "wpr not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &format!("wpr-{}", case.id)) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::WprCpu, true, e),
    };
    let etl = run_dir.join(format!("{}.etl", case.id));
    let instance = format!("winrust_bench_{}", std::process::id());
    let start_args = vec!["-start".into(), "CPU".into(), "-instancename".into(), instance.clone()];
    let started = match telemetry::run_once_with_limit("wpr", &start_args, repo_root, 15, &[], MAX_PROFILE_CAPTURE_BYTES) {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::WprCpu, opts.require_tools, format!("wpr spawn failed: {e}")),
    };
    if started.exit_code != Some(0) {
        let combined = format!("{}\n{}", started.stderr, started.stdout);
        let tail: String = combined.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        let blocked = is_etw_blocked(&combined);
        return ProfileReport::unavailable(ProfileMode::WprCpu, opts.require_tools || !blocked, format!("wpr -start CPU failed ({:?}): {tail}", started.exit_code));
    }
    let cwd = repo_root.join(&case.cwd);
    let run_res = telemetry::run_once_with_limit(prog, effective_args, &cwd, timeout_secs, &[], MAX_PROFILE_CAPTURE_BYTES);
    let stop_args = vec!["-stop".into(), etl.to_string_lossy().into_owned(), "-instancename".into(), instance.clone()];
    let stopped = telemetry::run_once_with_limit("wpr", &stop_args, repo_root, 30, &[], MAX_PROFILE_CAPTURE_BYTES);
    if stopped.as_ref().is_err() || stopped.as_ref().is_ok_and(|s| s.exit_code != Some(0)) {
        let cancel_args = vec!["-cancel".into(), "-instancename".into(), instance];
        let _ = telemetry::run_once_with_limit("wpr", &cancel_args, repo_root, 10, &[], 65536);
    }
    let run_sample = match run_res {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::WprCpu, true, format!("target spawn under wpr failed: {e}")),
    };
    let size = fs::metadata(&etl).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len());
    let _ = prune_old_run_dirs(out_dir, &format!("wpr-{}", case.id), opts.retain);
    ProfileReport {
        mode: "wpr-cpu",
        status: if size.is_some() && run_sample.exit_code == Some(0) { "PASS" } else { "FAIL" },
        message: size.is_none().then(|| format!("WPR ETL trace missing or empty at {}", etl.display())),
        artifact_path: size.map(|_| etl.to_string_lossy().into_owned()),
        artifact_size_bytes: size,
        wall_ms: Some(run_sample.wall_ms),
        ..Default::default()
    }
}
