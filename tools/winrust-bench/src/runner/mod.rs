//! Parallel/exclusive lane scheduler, Cargo JSON prebuilder, controls, and profiler orchestration.
pub(crate) mod checks;

use crate::{
    catalog::{CaseEntry, Catalog, FixtureInfo},
    pe,
    prebuild,
    profiler::{self, ProfileMode, ProfileOptions, ProfileReport},
    resources::{HostProfile, find_tool_in_path, plan_concurrency},
    stats::{LatencyStats, latency_stats, median_f64, median_opt_f64, median_opt_u32, median_opt_u64},
    telemetry::{ExecControls, Sample, run_once_controlled},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::Duration,
};

const MAX_CAPTURE_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RunnerMode {
    #[default]
    CargoTest,
    Nextest,
}

impl RunnerMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cargo-test" => Some(Self::CargoTest),
            "nextest" => Some(Self::Nextest),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::CargoTest => "cargo-test",
            Self::Nextest => "nextest",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CaseResult {
    pub id: String,
    pub target_id: String,
    pub lane: String,
    pub status: &'static str,
    pub reason: Option<String>,
    pub iterations: usize,
    pub warmup: usize,
    pub percentiles_descriptive_only: bool,
    pub job_object_used: bool,
    pub affinity_applied: bool,
    pub priority_applied: bool,
    pub effective_jobs: usize,
    pub output_drain_timed_out: bool,
    pub wall_ms: LatencyStats,
    pub inner_ms: BTreeMap<String, f64>,
    pub cpu_user_ms: Option<f64>,
    pub cpu_kernel_ms: Option<f64>,
    pub cpu_utilization_pct: Option<f64>,
    pub cpu_cycles: Option<u64>,
    pub total_processes: Option<u32>,
    pub peak_working_set_kib: Option<u64>,
    pub peak_pagefile_kib: Option<u64>,
    pub private_bytes_kib: Option<u64>,
    pub page_faults: Option<u32>,
    pub read_ops: Option<u64>,
    pub write_ops: Option<u64>,
    pub read_bytes: Option<u64>,
    pub write_bytes: Option<u64>,
    pub handles: Option<u32>,
    pub gdi_objects: Option<u32>,
    pub user_objects: Option<u32>,
    pub tests_passed: Option<u64>,
    pub binary_bytes: Option<u64>,
    pub binary_sha256: Option<String>,
    pub pe_sections: Option<BTreeMap<String, u64>>,
    pub heap_stats: Option<BTreeMap<String, u64>>,
    pub profile: Option<ProfileReport>,
    pub fixture: Option<FixtureInfo>,
    pub budget_violations: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub iterations: usize, pub warmup: usize, pub allow_live_vm: bool, pub dry_run: bool,
    pub max_jobs: Option<usize>, pub cooldown_ms: u64, pub affinity_mask: Option<usize>,
    pub priority_class: Option<u32>, pub timeout_scale: f64, pub prebuild_timeout_secs: u64,
    pub fail_fast: bool, pub runner_mode: RunnerMode, pub profile_mode: ProfileMode,
    pub profile_dir: PathBuf, pub profile_keep_target: bool,
    pub require_profile_tools: bool,
}

fn resolve_program(program: &str) -> String {
    if program == "SELF" {
        if let Ok(me) = std::env::current_exe() { return me.to_string_lossy().into_owned(); }
    }
    program.to_owned()
}

fn scaled_timeout(base_secs: u64, scale: f64) -> u64 {
    ((base_secs as f64) * scale).ceil().max(1.0) as u64
}

fn translate_nextest_args(program: &str, args: &[String]) -> Option<Vec<String>> {
    let is_cargo = program == "cargo" || program.ends_with("cargo.exe");
    if !is_cargo || args.first().map(String::as_str) != Some("test") { return None; }
    let mut out = vec!["nextest".into(), "run".into()];
    out.extend(args[1..].iter().cloned());
    Some(out)
}

fn empty_result(case: &CaseEntry, status: &'static str, reason: String, opts: &RunOptions) -> CaseResult {
    CaseResult {
        id: case.id.clone(), target_id: case.target_id.clone(), lane: case.lane.as_str().to_owned(),
        status, reason: Some(reason), iterations: 0, warmup: opts.warmup, percentiles_descriptive_only: true,
        job_object_used: false, affinity_applied: false, priority_applied: false, effective_jobs: 0,
        output_drain_timed_out: false, wall_ms: LatencyStats::default(), inner_ms: BTreeMap::new(),
        cpu_user_ms: None, cpu_kernel_ms: None, cpu_utilization_pct: None, cpu_cycles: None, total_processes: None,
        peak_working_set_kib: None, peak_pagefile_kib: None, private_bytes_kib: None, page_faults: None,
        read_ops: None, write_ops: None, read_bytes: None, write_bytes: None,
        handles: None, gdi_objects: None, user_objects: None, tests_passed: None,
        binary_bytes: None, binary_sha256: None, pe_sections: None, heap_stats: None, profile: None,
        fixture: case.fixture.clone(), budget_violations: Vec::new(),
    }
}

fn execute_case(case: &CaseEntry, catalog: &Catalog, repo_root: &Path, opts: &RunOptions, job_cap: usize) -> CaseResult {
    if case.requires_live_vm && !opts.allow_live_vm {
        return empty_result(case, "SKIP", "requires --allow-live-vm on a disposable Windows VM (human authorization required)".into(), opts);
    }
    if case.program == "UNIMPLEMENTED" {
        return empty_result(case, "NOT_IMPLEMENTED", "adapter pending implementation (never passes vacuously)".into(), opts);
    }
    if opts.dry_run {
        return empty_result(case, "SKIP", "dry-run requested; command not executed".into(), opts);
    }
    let timeout_secs = scaled_timeout(case.timeout_secs, opts.timeout_scale);
    let prebuild_timeout = scaled_timeout(opts.prebuild_timeout_secs.max(case.timeout_secs), opts.timeout_scale);
    let (prog, binary_bytes, binary_sha256, pe_sections) = if let Some(spec) = case.prebuild.as_ref() {
        match prebuild::resolve_executable(spec, repo_root, job_cap, prebuild_timeout) {
            Ok((exe, len)) => (exe.to_string_lossy().into_owned(), Some(len), pe::sha256_file(&exe), pe::inspect_pe_sections(&exe)),
            Err(e) => return empty_result(case, "FAIL", e, opts),
        }
    } else {
        let art = case.artifact.as_deref().map(|rel| repo_root.join(rel));
        let len = art.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len());
        (resolve_program(&case.program), len, art.as_deref().and_then(pe::sha256_file), art.as_deref().and_then(pe::inspect_pe_sections))
    };
    let args = if opts.runner_mode == RunnerMode::Nextest {
        if let Some(nx_args) = translate_nextest_args(&prog, &case.args) {
            if !find_tool_in_path("cargo-nextest") {
                return empty_result(case, "UNSUPPORTED", "cargo-nextest requested via --runner nextest but not found on PATH".into(), opts);
            }
            nx_args
        } else { case.args.clone() }
    } else { case.args.clone() };
    let cwd = repo_root.join(&case.cwd);
    let envs = [("CARGO_BUILD_JOBS", job_cap.to_string())];
    let controls = ExecControls { affinity_mask: opts.affinity_mask, priority_class: opts.priority_class };
    for _ in 0..opts.warmup {
        match run_once_controlled(&prog, &args, &cwd, timeout_secs, &envs, MAX_CAPTURE_BYTES, controls) {
            Ok(s) if s.timed_out => return empty_result(case, "FAIL", format!("warmup timed out after {timeout_secs}s"), opts),
            Ok(s) if s.exit_code != Some(0) => return empty_result(case, "FAIL", format!("warmup exited with {:?}", s.exit_code), opts),
            Ok(_) => {}
            Err(e) => return empty_result(case, "FAIL", format!("warmup spawn failed: {e}"), opts),
        }
    }
    let count = opts.iterations.max(1);
    let mut samples: Vec<Sample> = Vec::with_capacity(count);
    let mut inner_acc: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut last_heap_stats: Option<BTreeMap<String, u64>> = None;
    let mut last_tests_passed: Option<u64> = None;
    let mut failure: Option<String> = None;
    for i in 0..count {
        if i > 0 && opts.cooldown_ms > 0 { thread::sleep(Duration::from_millis(opts.cooldown_ms)); }
        match run_once_controlled(&prog, &args, &cwd, timeout_secs, &envs, MAX_CAPTURE_BYTES, controls) {
            Ok(s) => {
                if s.timed_out {
                    failure = Some(format!("iteration {i} timed out after {timeout_secs}s"));
                } else if s.exit_code != Some(0) {
                    failure = Some(format!("iteration {i} exited with {:?}", s.exit_code));
                } else {
                    let combined = format!("{}\n{}", s.stdout, s.stderr);
                    match checks::verify_expectations(&case.expect, &combined) {
                        Ok(n) => {
                            last_tests_passed = n.or(last_tests_passed);
                            for (k, v) in prebuild::parse_inner_timings(&combined) { inner_acc.entry(k).or_default().push(v); }
                            let dhat = prebuild::parse_dhat_summary(&combined);
                            if !dhat.is_empty() { last_heap_stats = Some(dhat); }
                        }
                        Err(msg) => failure = Some(format!("iteration {i}: {msg}")),
                    }
                }
                samples.push(s);
                if failure.is_some() { break; }
            }
            Err(e) => return empty_result(case, "FAIL", format!("spawn failed: {e}"), opts),
        }
    }
    let prof_opts = ProfileOptions {
        keep_target: opts.profile_keep_target,
        iterations: count,
        warmup: opts.warmup,
        require_tools: opts.require_profile_tools,
    };
    let profile = failure.is_none().then(|| {
        profiler::run_profile(opts.profile_mode, case, &prog, &args, &opts.profile_dir, repo_root, prebuild_timeout, job_cap, prof_opts)
    }).flatten();
    let wall = latency_stats(&samples.iter().map(|s| s.wall_ms).collect::<Vec<_>>());
    let inner_ms = inner_acc.into_iter().map(|(k, vs)| (k, median_f64(vs))).collect();
    let cpu_user_ms = median_opt_f64(samples.iter().map(|s| s.cpu_user_ms));
    let cpu_kernel_ms = median_opt_f64(samples.iter().map(|s| s.cpu_kernel_ms));
    let cpu_utilization_pct = checks::paired_cpu_utilization_pct(&samples);
    let peak_ws = median_opt_u64(samples.iter().map(|s| s.peak_working_set_kib));
    let handles = median_opt_u32(samples.iter().map(|s| s.handles));
    let budget_violations = match (failure.as_ref(), catalog.target(&case.target_id)) {
        (None, Some(t)) => checks::check_budgets(&t.budgets, wall.p50, peak_ws, handles, binary_bytes),
        _ => Vec::new(),
    };
    let profile_fail = profile.as_ref().is_some_and(|p| p.status == "FAIL");
    let (status, reason) = if let Some(msg) = failure {
        ("FAIL", Some(msg))
    } else if profile_fail {
        ("FAIL", profile.as_ref().and_then(|p| p.message.clone()))
    } else if !budget_violations.is_empty() {
        ("REGRESSION", Some(budget_violations.join("; ")))
    } else {
        ("PASS", None)
    };
    CaseResult {
        id: case.id.clone(), target_id: case.target_id.clone(), lane: case.lane.as_str().to_owned(),
        status, reason, iterations: samples.len(), warmup: opts.warmup,
        percentiles_descriptive_only: samples.len() < 20,
        job_object_used: samples.iter().all(|s| s.job_object_used),
        affinity_applied: opts.affinity_mask.is_some() && samples.iter().all(|s| s.affinity_applied),
        priority_applied: opts.priority_class.is_some() && samples.iter().all(|s| s.priority_applied),
        effective_jobs: job_cap,
        output_drain_timed_out: samples.iter().any(|s| s.output_drain_timed_out),
        wall_ms: wall, inner_ms, cpu_user_ms, cpu_kernel_ms, cpu_utilization_pct,
        cpu_cycles: median_opt_u64(samples.iter().map(|s| s.cpu_cycles)),
        total_processes: median_opt_u32(samples.iter().map(|s| s.total_processes)),
        peak_working_set_kib: peak_ws, peak_pagefile_kib: median_opt_u64(samples.iter().map(|s| s.peak_pagefile_kib)),
        private_bytes_kib: median_opt_u64(samples.iter().map(|s| s.private_bytes_kib)),
        page_faults: median_opt_u32(samples.iter().map(|s| s.page_faults)),
        read_ops: median_opt_u64(samples.iter().map(|s| s.read_ops)), write_ops: median_opt_u64(samples.iter().map(|s| s.write_ops)),
        read_bytes: median_opt_u64(samples.iter().map(|s| s.read_bytes)), write_bytes: median_opt_u64(samples.iter().map(|s| s.write_bytes)),
        handles, gdi_objects: median_opt_u32(samples.iter().map(|s| s.gdi_objects)), user_objects: median_opt_u32(samples.iter().map(|s| s.user_objects)),
        tests_passed: last_tests_passed, binary_bytes, binary_sha256, pe_sections, heap_stats: last_heap_stats, profile,
        fixture: case.fixture.clone(), budget_violations,
    }
}

fn should_serialize_case(case: &CaseEntry, profile_mode: ProfileMode) -> bool {
    profile_mode == ProfileMode::WprCpu || case.lane.is_exclusive()
}

pub fn run_cases(cases: &[&CaseEntry], catalog: &Catalog, host: &HostProfile, repo_root: &Path, opts: &RunOptions) -> Vec<CaseResult> {
    let (exclusive, parallel): (Vec<&CaseEntry>, Vec<&CaseEntry>) = cases.iter().copied().partition(|c| should_serialize_case(c, opts.profile_mode));
    let mut results = Vec::with_capacity(cases.len());
    let stop = Arc::new(AtomicBool::new(false));
    if !parallel.is_empty() {
        let global_budget = plan_concurrency(host, parallel[0].lane, opts.max_jobs);
        let workers = global_budget.min(parallel.len());
        let per_child_jobs = (global_budget / workers).max(1);
        let queue = Arc::new(Mutex::new(parallel.into_iter()));
        let out = Arc::new(Mutex::new(Vec::new()));
        thread::scope(|s| {
            for _ in 0..workers {
                let (q, out, stop) = (Arc::clone(&queue), Arc::clone(&out), Arc::clone(&stop));
                s.spawn(move || loop {
                    if opts.fail_fast && stop.load(Ordering::Relaxed) { break; }
                    let Some(case) = q.lock().unwrap_or_else(|e| e.into_inner()).next() else { break };
                    let res = execute_case(case, catalog, repo_root, opts, per_child_jobs);
                    if opts.fail_fast && matches!(res.status, "FAIL" | "REGRESSION") { stop.store(true, Ordering::Relaxed); }
                    out.lock().unwrap_or_else(|e| e.into_inner()).push(res);
                });
            }
        });
        let mut batch = out.lock().unwrap_or_else(|e| e.into_inner()).clone();
        batch.sort_by(|a, b| a.id.cmp(&b.id));
        results.extend(batch);
    }
    for case in exclusive {
        if opts.fail_fast && stop.load(Ordering::Relaxed) { break; }
        let res = execute_case(case, catalog, repo_root, opts, 1);
        if opts.fail_fast && matches!(res.status, "FAIL" | "REGRESSION") { stop.store(true, Ordering::Relaxed); }
        results.push(res);
    }
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ExpectSpec, Lane};

    #[test]
    fn wpr_cpu_serializes_unit_cases() {
        let mk = |id: &str, lane: Lane| CaseEntry {
            id: id.into(), target_id: "t".into(), lane, tier: "fast".into(),
            description: "d".into(), program: "SELF".into(), args: vec![], cwd: ".".into(),
            timeout_secs: 5, requires_admin: false, requires_live_vm: false,
            artifact: None, prebuild: None, expect: ExpectSpec::default(), fixture: None,
        };
        let u1 = mk("u1", Lane::Unit);
        let u2 = mk("u2", Lane::Unit);
        assert!(!should_serialize_case(&u1, ProfileMode::None));
        assert!(should_serialize_case(&u1, ProfileMode::WprCpu));
        assert!(should_serialize_case(&u2, ProfileMode::WprCpu));
    }
}
