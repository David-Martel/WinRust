//! Opt-in profiler and codegen integrations (`samply`, `llvm-lines`, `bloat`, `timings`,
//! `llvm-cov`, `hyperfine`, `flamegraph`, `wpr-cpu`).
mod extra;
mod parse;
mod types;

pub use types::{ProfileHotspot, ProfileMode, ProfileOptions, ProfileReport};

use crate::{catalog::CaseEntry, pe, resources::find_tool_in_path, telemetry};
use std::{fs, path::{Path, PathBuf}};

pub(super) const MAX_PROFILE_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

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
    [
        PathBuf::from(format!("{}.syms.json", out_file.display())),
        out_file.with_extension("syms.json"),
        profile_dir.join(format!("{case_id}.syms.json")),
    ].into_iter().find(|p| p.is_file())
}

pub(super) fn push_cargo_target_args(args: &mut Vec<String>, case: &CaseEntry, repo_root: &Path, include_target: bool, include_profile: bool) -> Result<(), String> {
    if let Some(spec) = case.prebuild.as_ref() {
        if let Some(m) = spec.manifest_path.as_deref() {
            args.push("--manifest-path".into());
            args.push(repo_root.join(m).to_string_lossy().into_owned());
        }
        if let Some(p) = spec.package.as_deref() { args.push("-p".into()); args.push(p.to_owned()); }
        if include_profile {
            if let Some(prof) = spec.profile.as_deref() {
                if prof == "release" { args.push("--release".into()); } else { args.push("--profile".into()); args.push(prof.to_owned()); }
            }
        }
        if include_target {
            match spec.target_kind.as_str() {
                "bin" => { args.push("--bin".into()); args.push(spec.target_name.clone()); }
                "lib" => { args.push("--lib".into()); }
                "test" => { args.push("--test".into()); args.push(spec.target_name.clone()); }
                other => return Err(format!("unsupported target_kind '{other}' for profiling")),
            }
        }
        args.extend(spec.extra_args.iter().cloned());
        return Ok(());
    }
    if case.program == "SELF" { args.push("-p".into()); args.push("winrust-bench".into()); return Ok(()); }
    let is_cargo = case.program == "cargo" || case.program.ends_with("cargo.exe");
    if is_cargo {
        let mut found = false;
        let mut i = 0;
        while i < case.args.len() {
            let a = case.args[i].as_str();
            match a {
                "-p" | "--package" | "--manifest-path" => if let Some(val) = case.args.get(i + 1) {
                    args.push(a.to_owned());
                    args.push(if a == "--manifest-path" { repo_root.join(val).to_string_lossy().into_owned() } else { val.clone() });
                    found = true;
                    i += 1;
                },
                "--workspace" => { args.push("--workspace".into()); found = true; }
                "--all-targets" if include_target => args.push("--all-targets".into()),
                "--features" => if let Some(val) = case.args.get(i + 1) { args.push("--features".into()); args.push(val.clone()); i += 1; },
                "--release" if include_profile => args.push("--release".into()),
                "--profile" if include_profile => if let Some(val) = case.args.get(i + 1) { args.push("--profile".into()); args.push(val.clone()); i += 1; },
                _ => {}
            }
            i += 1;
        }
        if found { return Ok(()); }
    }
    Err(format!("cannot determine Cargo package/manifest to profile for case '{}'", case.id))
}

fn abs_profile_dir(profile_dir: &Path, repo_root: &Path) -> PathBuf {
    if profile_dir.is_absolute() { profile_dir.to_path_buf() } else { repo_root.join(profile_dir) }
}

pub(super) fn unique_run_dir(base: &Path, case_id: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(base).map_err(|e| format!("create profile dir {}: {e}", base.display()))?;
    let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let pid = std::process::id();
    for seq in 0u32..1000 {
        let cand = base.join(format!("{case_id}-run-{ts}-{pid}-{seq}"));
        match fs::create_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("create unique profile dir {}: {e}", cand.display())),
        }
    }
    Err(format!("could not allocate unique profile dir under {}", base.display()))
}

fn run_samply(
    case: &CaseEntry, prog: &str, effective_args: &[String], out_dir: &Path, repo_root: &Path, timeout_secs: u64, opts: ProfileOptions,
) -> ProfileReport {
    if !find_tool_in_path("samply") {
        return ProfileReport::unavailable(ProfileMode::Samply, opts.require_tools, "samply not found on PATH".into());
    }
    let run_dir = match unique_run_dir(out_dir, &case.id) {
        Ok(d) => d,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Samply, true, e),
    };
    let out_file = run_dir.join(format!("{}.json.gz", case.id));
    let mut args = vec![
        "record".into(), "--save-only".into(), "--cswitch-markers".into(),
        "--unstable-presymbolicate".into(), "--output".into(), out_file.to_string_lossy().into_owned(),
        "--".into(), prog.to_owned(),
    ];
    args.extend(effective_args.iter().cloned());
    let cwd = repo_root.join(&case.cwd);
    let sample = match telemetry::run_once_with_limit("samply", &args, &cwd, timeout_secs, &[], MAX_PROFILE_CAPTURE_BYTES) {
        Ok(s) => s,
        Err(e) => return ProfileReport::unavailable(ProfileMode::Samply, opts.require_tools, format!("samply spawn failed: {e}")),
    };
    if sample.timed_out { return ProfileReport::unavailable(ProfileMode::Samply, true, format!("samply timed out after {timeout_secs}s")); }
    if sample.exit_code != Some(0) {
        let combined = format!("{}\n{}", sample.stderr, sample.stdout);
        let tail: String = combined.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        let low = combined.to_ascii_lowercase();
        let etw_blocked = low.contains("access is denied") || low.contains("administrator") || low.contains("etw") || low.contains("privilege");
        return ProfileReport::unavailable(ProfileMode::Samply, opts.require_tools || !etw_blocked, format!("samply exit {:?}: {tail}", sample.exit_code));
    }
    let size = fs::metadata(&out_file).ok().filter(|m| m.is_file() && m.len() > 0).map(|m| m.len());
    let Some(artifact_size_bytes) = size else {
        return ProfileReport::unavailable(ProfileMode::Samply, true, format!("samply exited 0 but output trace missing or empty: {}", out_file.display()));
    };
    let exe_path = Path::new(prog);
    let pdb = locate_pdb(exe_path);
    let syms = locate_syms_sidecar(&out_file, &run_dir, &case.id);
    let _ = extra::prune_old_run_dirs(out_dir, &case.id, opts.retain);
    ProfileReport {
        mode: "samply", status: "PASS",
        artifact_path: Some(out_file.to_string_lossy().into_owned()),
        artifact_size_bytes: Some(artifact_size_bytes),
        syms_path: syms.map(|p| p.to_string_lossy().into_owned()),
        pdb_sha256: pdb.as_deref().and_then(pe::sha256_file),
        pdb_path: pdb.map(|p| p.to_string_lossy().into_owned()),
        binary_sha256: pe::sha256_file(exe_path),
        wall_ms: Some(sample.wall_ms),
        ..Default::default()
    }
}

pub(super) fn run_cargo_tool(
    mode: ProfileMode, tool_bin: &str, args: Vec<String>, repo_root: &Path, timeout_secs: u64, jobs: usize, require_tools: bool,
) -> Result<(String, f64), Box<ProfileReport>> {
    if !find_tool_in_path(tool_bin) {
        return Err(Box::new(ProfileReport::unavailable(mode, require_tools, format!("{tool_bin} not found on PATH"))));
    }
    let envs = [("CARGO_RAW", "1".to_owned()), ("CARGO_BUILD_JOBS", jobs.max(1).to_string())];
    let cargo = crate::prebuild::resolve_cargo_exe();
    let sample = telemetry::run_once_with_limit(&cargo, &args, repo_root, timeout_secs, &envs, MAX_PROFILE_CAPTURE_BYTES)
        .map_err(|e| Box::new(ProfileReport::unavailable(mode, require_tools, format!("cargo spawn failed: {e}"))))?;
    if sample.timed_out { return Err(Box::new(ProfileReport::unavailable(mode, true, format!("{} timed out after {timeout_secs}s", mode.as_str())))); }
    if sample.exit_code != Some(0) {
        let tail: String = sample.stderr.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        return Err(Box::new(ProfileReport::unavailable(mode, true, format!("{} exit {:?}: {tail}", mode.as_str(), sample.exit_code))));
    }
    Ok((sample.stdout, sample.wall_ms))
}

#[allow(clippy::too_many_arguments)]
pub fn run_profile(
    mode: ProfileMode, case: &CaseEntry, prog: &str, effective_args: &[String],
    profile_dir: &Path, repo_root: &Path, timeout_secs: u64, jobs: usize, opts: ProfileOptions,
) -> Option<ProfileReport> {
    if mode == ProfileMode::None { return None; }
    let out_dir = abs_profile_dir(profile_dir, repo_root);
    let _ = fs::create_dir_all(&out_dir);
    let report = match mode {
        ProfileMode::None => return None,
        ProfileMode::Samply => run_samply(case, prog, effective_args, &out_dir, repo_root, timeout_secs, opts),
        ProfileMode::Hyperfine => extra::run_hyperfine(case, prog, effective_args, &out_dir, repo_root, timeout_secs, opts),
        ProfileMode::Flamegraph => extra::run_flamegraph(case, &out_dir, repo_root, timeout_secs, jobs, opts),
        ProfileMode::WprCpu => extra::run_wpr_cpu(case, prog, effective_args, &out_dir, repo_root, timeout_secs, opts),
        ProfileMode::LlvmLines => {
            let mut args = vec!["llvm-lines".into(), "--locked".into()];
            if let Err(e) = push_cargo_target_args(&mut args, case, repo_root, true, true) { return Some(ProfileReport::unavailable(mode, opts.require_tools, e)); }
            match run_cargo_tool(mode, "cargo-llvm-lines", args, repo_root, timeout_secs, jobs, opts.require_tools) {
                Ok((out, wall_ms)) => {
                    let (total_lines, total_copies, hotspots) = parse::parse_llvm_lines(&out, 10);
                    ProfileReport {
                        mode: "llvm-lines", status: if total_lines.is_some() { "PASS" } else { "FAIL" },
                        message: total_lines.is_none().then(|| "no (TOTAL) line found in cargo llvm-lines output".into()),
                        wall_ms: Some(wall_ms), total_lines, total_copies, hotspots, ..Default::default()
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::Bloat => {
            let mut args = vec!["bloat".into(), "--locked".into(), "--message-format".into(), "json".into(), "-n".into(), "15".into()];
            if let Err(e) = push_cargo_target_args(&mut args, case, repo_root, true, true) { return Some(ProfileReport::unavailable(mode, opts.require_tools, e)); }
            match run_cargo_tool(mode, "cargo-bloat", args, repo_root, timeout_secs, jobs, opts.require_tools) {
                Ok((out, wall_ms)) => {
                    let (file_bytes, text_bytes, hotspots) = parse::parse_bloat_json(&out, 10);
                    ProfileReport {
                        mode: "bloat", status: if file_bytes.is_some() { "PASS" } else { "FAIL" },
                        message: file_bytes.is_none().then(|| "no JSON summary found in cargo bloat output".into()),
                        wall_ms: Some(wall_ms), file_bytes, text_bytes, hotspots, ..Default::default()
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::Timings => {
            let run_dir = match unique_run_dir(&out_dir, &format!("timings-{}", case.id)) {
                Ok(d) => d,
                Err(e) => return Some(ProfileReport::unavailable(mode, true, e)),
            };
            let td = run_dir.join("target-scratch");
            let html_src = td.join("cargo-timings").join("cargo-timing.html");
            let html_dst = run_dir.join("cargo-timing.html");
            let mut args = vec!["build".into(), "--locked".into(), "--timings".into(), "--target-dir".into(), td.to_string_lossy().into_owned()];
            if let Err(e) = push_cargo_target_args(&mut args, case, repo_root, true, true) { return Some(ProfileReport::unavailable(mode, opts.require_tools, e)); }
            match run_cargo_tool(mode, "cargo", args, repo_root, timeout_secs, jobs, opts.require_tools) {
                Ok((_, wall_ms)) => {
                    let copied = fs::copy(&html_src, &html_dst).ok().filter(|&n| n > 0);
                    let pruned = if copied.is_some() && !opts.keep_target { fs::remove_dir_all(&td).is_ok() } else { false };
                    let _ = extra::prune_old_run_dirs(&out_dir, &format!("timings-{}", case.id), opts.retain);
                    ProfileReport {
                        mode: "timings", status: if copied.is_some() { "PASS" } else { "FAIL" },
                        message: copied.is_none().then(|| format!("timing report missing or empty at {}", html_src.display())),
                        artifact_path: copied.map(|_| html_dst.to_string_lossy().into_owned()),
                        artifact_size_bytes: copied,
                        pruned_target_dir: Some(pruned),
                        wall_ms: Some(wall_ms),
                        ..Default::default()
                    }
                }
                Err(r) => *r,
            }
        }
        ProfileMode::LlvmCov => {
            if case.args.iter().any(|a| a == "--ignored") || case.lane == crate::catalog::Lane::E2eIsolated {
                return Some(ProfileReport::unavailable(mode, opts.require_tools, format!(
                    "llvm-cov skipped for case '{}': isolated/ignored selectors are not auto-executed under coverage", case.id
                )));
            }
            let mut args = vec!["llvm-cov".into(), "--locked".into(), "--json".into(), "--summary-only".into()];
            if let Err(e) = push_cargo_target_args(&mut args, case, repo_root, true, true) { return Some(ProfileReport::unavailable(mode, opts.require_tools, e)); }
            let scope = if args.iter().any(|a| matches!(a.as_str(), "--bin" | "--lib" | "--test")) { "target" } else { "package" };
            match run_cargo_tool(mode, "cargo-llvm-cov", args, repo_root, timeout_secs, jobs, opts.require_tools) {
                Ok((out, wall_ms)) => {
                    let (line_p, reg_p, fn_p) = parse::parse_llvm_cov_summary(&out);
                    ProfileReport {
                        mode: "llvm-cov", status: if line_p.is_some() { "PASS" } else { "FAIL" },
                        message: line_p.is_none().then(|| "no coverage totals found in cargo llvm-cov output".into()),
                        wall_ms: Some(wall_ms), coverage_scope: Some(scope),
                        coverage_line_pct: line_p, coverage_region_pct: reg_p, coverage_fn_pct: fn_p, ..Default::default()
                    }
                }
                Err(r) => *r,
            }
        }
    };
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ExpectSpec, Lane};

    struct OwnedTempDir(PathBuf);
    impl OwnedTempDir {
        fn new(tag: &str) -> Self {
            let base = std::env::temp_dir();
            let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let pid = std::process::id();
            for seq in 0u32..1000 {
                let p = base.join(format!("winrust-bench-{tag}-{ts}-{pid}-{seq}"));
                if fs::create_dir(&p).is_ok() { return Self(p); }
            }
            panic!("failed to create unique owned temp dir");
        }
    }
    impl Drop for OwnedTempDir { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

    fn mk_case(id: &str, program: &str, args: Vec<&str>) -> CaseEntry {
        CaseEntry {
            id: id.into(), target_id: "t".into(), lane: Lane::Unit, tier: "fast".into(),
            description: "d".into(), program: program.into(), args: args.into_iter().map(str::to_owned).collect(),
            cwd: ".".into(), timeout_secs: 60, requires_admin: false, requires_live_vm: false,
            artifact: None, prebuild: None, expect: ExpectSpec::default(), fixture: None,
        }
    }

    // Protects profiler target selection against silently profiling winrust-bench for another case.
    // Detects unit-topbar falling back to winrust-bench or unknown programs succeeding.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/profiler/mod.rs.
    #[test]
    fn push_cargo_target_args_preserves_case_package_and_rejects_unknown() {
        let mut out = Vec::new();
        push_cargo_target_args(&mut out, &mk_case("unit-topbar", "cargo", vec!["test", "--locked", "-p", "topbar"]), Path::new("."), true, true).unwrap();
        assert_eq!(out, vec!["-p", "topbar"]);
        let mut all_t = Vec::new();
        push_cargo_target_args(&mut all_t, &mk_case("fc", "cargo", vec!["check", "--locked", "-p", "photoview", "--all-targets"]), Path::new("."), true, true).unwrap();
        assert_eq!(all_t, vec!["-p", "photoview", "--all-targets"]);
        assert!(push_cargo_target_args(&mut Vec::new(), &mk_case("deps", "pwsh", vec!["-File", "x.ps1"]), Path::new("."), true, true).is_err());
    }

    // Protects prior profiler artifacts via create_dir-owned temp root and opt-in retention pruning.
    // Detects deleting PID-named directories, pruning when retain=0, or pruning unrelated dirs.
    // Needs: temp dir. Breadcrumb: tools/winrust-bench/src/profiler/mod.rs.
    #[test]
    fn unique_run_dir_preserves_prior_artifacts_and_prune_is_opt_in() {
        let tmp = OwnedTempDir::new("profdir");
        let d1 = unique_run_dir(&tmp.0, "case").unwrap();
        let d2 = unique_run_dir(&tmp.0, "case").unwrap();
        let d3 = unique_run_dir(&tmp.0, "case").unwrap();
        let other = unique_run_dir(&tmp.0, "other").unwrap();
        let sentinel = d1.join("case.json.gz");
        fs::write(&sentinel, b"prior-trace").unwrap();
        assert_ne!(d1, d2);
        assert_eq!(extra::prune_old_run_dirs(&tmp.0, "case", 0), 0);
        assert!(sentinel.is_file());
        assert_eq!(extra::prune_old_run_dirs(&tmp.0, "case", 2), 1);
        assert!(!d1.exists());
        assert!(d2.is_dir() && d3.is_dir() && other.is_dir());
    }
}
