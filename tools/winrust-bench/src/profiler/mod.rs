//! Opt-in profiler and codegen integrations (`samply`, `llvm-lines`, `bloat`, `timings`, `llvm-cov`).
mod parse;
mod types;

pub use types::{ProfileHotspot, ProfileMode, ProfileReport};

use crate::{catalog::CaseEntry, pe, resources::find_tool_in_path, telemetry};
use std::{fs, path::{Path, PathBuf}};

const MAX_PROFILE_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

fn locate_pdb(exe: &Path) -> Option<PathBuf> {
    let exact = exe.with_extension("pdb");
    if exact.is_file() { return Some(exact); }
    let parent = exe.parent()?;
    let stem = exe.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let norm_stem = stem.replace('-', "_");
    fs::read_dir(parent).ok()?.flatten().map(|e| e.path()).find(|p| {
        p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdb"))
            && p.file_stem().is_some_and(|s| {
                let low = s.to_string_lossy().to_ascii_lowercase();
                low == stem || low == norm_stem
            })
    })
}

fn locate_syms_sidecar(out_file: &Path, profile_dir: &Path, case_id: &str) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(format!("{}.syms.json", out_file.display())),
        out_file.with_extension("syms.json"),
        profile_dir.join(format!("{case_id}.syms.json")),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

fn push_spec_args(args: &mut Vec<String>, case: &CaseEntry, repo_root: &Path, include_target: bool) {
    let Some(spec) = case.prebuild.as_ref() else {
        args.push("-p".into());
        args.push("winrust-bench".into());
        return;
    };
    if let Some(m) = spec.manifest_path.as_deref() {
        args.push("--manifest-path".into());
        args.push(repo_root.join(m).to_string_lossy().into_owned());
    }
    if let Some(p) = spec.package.as_deref() {
        args.push("-p".into());
        args.push(p.to_owned());
    }
    if include_target {
        match spec.target_kind.as_str() {
            "bin" => { args.push("--bin".into()); args.push(spec.target_name.clone()); }
            "lib" => { args.push("--lib".into()); }
            _ => {}
        }
    }
}

fn run_samply(case: &CaseEntry, prog: &str, profile_dir: &Path, repo_root: &Path, timeout_secs: u64, require_tools: bool) -> ProfileReport {
    if !find_tool_in_path("samply") {
        return ProfileReport::unavailable(ProfileMode::Samply, require_tools, "samply not found on PATH".into());
    }
    let out_file = profile_dir.join(format!("{}.json.gz", case.id));
    let mut args = vec![
        "record".into(), "--save-only".into(), "--cswitch-markers".into(),
        "--unstable-presymbolicate".into(), "--output".into(), out_file.to_string_lossy().into_owned(),
        "--".into(), prog.to_owned(),
    ];
    args.extend(case.args.iter().cloned());
    let cwd = repo_root.join(&case.cwd);
    let sample = match telemetry::run_once_with_limit("samply", &args, &cwd, timeout_secs, &[], MAX_PROFILE_CAPTURE_BYTES) {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Samply, require_tools, format!("samply spawn failed: {e}")),
    };
    if sample.timed_out {
        return ProfileReport::unavailable(ProfileMode::Samply, true, format!("samply timed out after {timeout_secs}s"));
    }
    if sample.exit_code != Some(0) {
        let combined = format!("{}\n{}", sample.stderr, sample.stdout);
        let tail: String = combined.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        let lower = combined.to_ascii_lowercase();
        let etw_blocked = lower.contains("access is denied") || lower.contains("administrator") || lower.contains("etw") || lower.contains("privilege");
        let status_req = require_tools || !etw_blocked;
        return ProfileReport::unavailable(ProfileMode::Samply, status_req, format!("samply exit {:?}: {tail}", sample.exit_code));
    }
    let exe_path = Path::new(prog);
    let pdb = locate_pdb(exe_path);
    let syms = locate_syms_sidecar(&out_file, profile_dir, &case.id);
    ProfileReport {
        mode: "samply", status: "PASS", message: None,
        artifact_path: out_file.is_file().then(|| out_file.to_string_lossy().into_owned()),
        syms_path: syms.map(|p| p.to_string_lossy().into_owned()),
        pdb_sha256: pdb.as_deref().and_then(pe::sha256_file),
        pdb_path: pdb.map(|p| p.to_string_lossy().into_owned()),
        binary_sha256: pe::sha256_file(exe_path),
        wall_ms: Some(sample.wall_ms),
        total_lines: None, total_copies: None, file_bytes: None, text_bytes: None,
        coverage_line_pct: None, coverage_region_pct: None, coverage_fn_pct: None,
        hotspots: Vec::new(),
    }
}

fn run_cargo_tool(
    mode: ProfileMode, tool_bin: &str, args: Vec<String>, repo_root: &Path, timeout_secs: u64, jobs: usize, require_tools: bool,
) -> Result<(String, f64), Box<ProfileReport>> {
    if !find_tool_in_path(tool_bin) {
        return Err(Box::new(ProfileReport::unavailable(mode, require_tools, format!("{tool_bin} not found on PATH"))));
    }
    let envs = [("CARGO_RAW", "1".to_owned()), ("CARGO_BUILD_JOBS", jobs.max(1).to_string())];
    let cargo = crate::prebuild::resolve_cargo_exe();
    let sample = telemetry::run_once_with_limit(&cargo, &args, repo_root, timeout_secs, &envs, MAX_PROFILE_CAPTURE_BYTES)
        .map_err(|e| Box::new(ProfileReport::unavailable(mode, require_tools, format!("cargo spawn failed: {e}"))))?;
    if sample.timed_out {
        return Err(Box::new(ProfileReport::unavailable(mode, true, format!("{} timed out after {timeout_secs}s", mode.as_str()))));
    }
    if sample.exit_code != Some(0) {
        let tail: String = sample.stderr.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(Box::new(ProfileReport::unavailable(mode, true, format!("{} exit {:?}: {tail}", mode.as_str(), sample.exit_code))));
    }
    Ok((sample.stdout, sample.wall_ms))
}

pub fn run_profile(
    mode: ProfileMode, case: &CaseEntry, prog: &str, profile_dir: &Path, repo_root: &Path, timeout_secs: u64, jobs: usize, require_tools: bool,
) -> Option<ProfileReport> {
    if mode == ProfileMode::None { return None; }
    let _ = fs::create_dir_all(profile_dir);
    let report = match mode {
        ProfileMode::None => return None,
        ProfileMode::Samply => run_samply(case, prog, profile_dir, repo_root, timeout_secs, require_tools),
        ProfileMode::LlvmLines => {
            let mut args = vec!["llvm-lines".into(), "--locked".into()];
            push_spec_args(&mut args, case, repo_root, true);
            match run_cargo_tool(mode, "cargo-llvm-lines", args, repo_root, timeout_secs, jobs, require_tools) {
                Ok((out, wall_ms)) => {
                    let (total_lines, total_copies, hotspots) = parse::parse_llvm_lines(&out, 10);
                    ProfileReport {
                        mode: "llvm-lines", status: if total_lines.is_some() { "PASS" } else { "FAIL" },
                        message: total_lines.is_none().then(|| "no (TOTAL) line found in cargo llvm-lines output".into()),
                        artifact_path: None, syms_path: None, pdb_path: None, pdb_sha256: None, binary_sha256: None,
                        wall_ms: Some(wall_ms), total_lines, total_copies,
                        file_bytes: None, text_bytes: None, coverage_line_pct: None, coverage_region_pct: None, coverage_fn_pct: None,
                        hotspots,
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::Bloat => {
            let mut args = vec!["bloat".into(), "--locked".into(), "--message-format".into(), "json".into(), "-n".into(), "15".into()];
            push_spec_args(&mut args, case, repo_root, true);
            match run_cargo_tool(mode, "cargo-bloat", args, repo_root, timeout_secs, jobs, require_tools) {
                Ok((out, wall_ms)) => {
                    let (file_bytes, text_bytes, hotspots) = parse::parse_bloat_json(&out, 10);
                    ProfileReport {
                        mode: "bloat", status: if file_bytes.is_some() { "PASS" } else { "FAIL" },
                        message: file_bytes.is_none().then(|| "no JSON summary found in cargo bloat output".into()),
                        artifact_path: None, syms_path: None, pdb_path: None, pdb_sha256: None, binary_sha256: None,
                        wall_ms: Some(wall_ms), total_lines: None, total_copies: None,
                        file_bytes, text_bytes, coverage_line_pct: None, coverage_region_pct: None, coverage_fn_pct: None,
                        hotspots,
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::Timings => {
            let td = profile_dir.join(format!("timings-{}", case.id));
            let mut args = vec!["build".into(), "--locked".into(), "--timings".into(), "--target-dir".into(), td.to_string_lossy().into_owned()];
            push_spec_args(&mut args, case, repo_root, true);
            match run_cargo_tool(mode, "cargo", args, repo_root, timeout_secs, jobs, require_tools) {
                Ok((_, wall_ms)) => {
                    let html = td.join("cargo-timings").join("cargo-timing.html");
                    ProfileReport {
                        mode: "timings", status: if html.is_file() { "PASS" } else { "FAIL" },
                        message: (!html.is_file()).then(|| format!("timing report missing at {}", html.display())),
                        artifact_path: html.is_file().then(|| html.to_string_lossy().into_owned()),
                        syms_path: None, pdb_path: None, pdb_sha256: None, binary_sha256: None,
                        wall_ms: Some(wall_ms), total_lines: None, total_copies: None,
                        file_bytes: None, text_bytes: None, coverage_line_pct: None, coverage_region_pct: None, coverage_fn_pct: None,
                        hotspots: Vec::new(),
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::LlvmCov => {
            let mut args = vec!["llvm-cov".into(), "--locked".into(), "--json".into(), "--summary-only".into()];
            push_spec_args(&mut args, case, repo_root, false);
            match run_cargo_tool(mode, "cargo-llvm-cov", args, repo_root, timeout_secs, jobs, require_tools) {
                Ok((out, wall_ms)) => {
                    let (line_p, reg_p, fn_p) = parse::parse_llvm_cov_summary(&out);
                    ProfileReport {
                        mode: "llvm-cov", status: if line_p.is_some() { "PASS" } else { "FAIL" },
                        message: line_p.is_none().then(|| "no coverage totals found in cargo llvm-cov output".into()),
                        artifact_path: None, syms_path: None, pdb_path: None, pdb_sha256: None, binary_sha256: None,
                        wall_ms: Some(wall_ms), total_lines: None, total_copies: None,
                        file_bytes: None, text_bytes: None,
                        coverage_line_pct: line_p, coverage_region_pct: reg_p, coverage_fn_pct: fn_p,
                        hotspots: Vec::new(),
                    }
                }
                Err(r) => *r,
            }
        }
    };
    Some(report)
}
