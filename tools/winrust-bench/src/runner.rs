//! Parallel/exclusive lane scheduler, Cargo JSON prebuilder, expectations, and exact budgets.
use crate::{
    catalog::{Budgets, CaseEntry, Catalog, ExpectSpec, FixtureInfo},
    prebuild,
    resources::{HostProfile, plan_concurrency},
    stats::{LatencyStats, latency_stats, median_f64, median_opt_f64, median_opt_u32, median_opt_u64},
    telemetry::{Sample, run_once},
};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    thread,
};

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
    pub wall_ms: LatencyStats,
    pub inner_ms: BTreeMap<String, f64>,
    pub cpu_user_ms: Option<f64>,
    pub cpu_kernel_ms: Option<f64>,
    pub peak_working_set_kib: Option<u64>,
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
    pub fixture: Option<FixtureInfo>,
    pub budget_violations: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub iterations: usize,
    pub warmup: usize,
    pub allow_live_vm: bool,
    pub dry_run: bool,
    pub max_jobs: Option<usize>,
}

fn resolve_program(program: &str) -> String {
    if program == "SELF" {
        if let Ok(me) = std::env::current_exe() { return me.to_string_lossy().into_owned(); }
    }
    program.to_owned()
}

pub(crate) fn check_budgets(budgets: &Budgets, wall_p50_ms: f64, peak_ws_kib: Option<u64>, handles: Option<u32>, binary_bytes: Option<u64>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(max_ms) = budgets.max_p50_ms {
        if wall_p50_ms > max_ms { out.push(format!("p50 latency {wall_p50_ms:.2} ms > budget {max_ms:.2} ms")); }
    }
    if let Some(max_mib) = budgets.max_peak_ws_mib {
        match peak_ws_kib {
            Some(ws_kib) => {
                let got_mib = ws_kib as f64 / 1024.0;
                if got_mib > max_mib { out.push(format!("peak WS {got_mib:.2} MiB > budget {max_mib:.2} MiB")); }
            }
            None => out.push(format!("peak WS unavailable for budget ({max_mib:.2} MiB)")),
        }
    }
    if let Some(max_h) = budgets.max_handles {
        match handles {
            Some(h) if h > max_h => out.push(format!("handles {h} > budget {max_h}")),
            Some(_) => {}
            None => out.push(format!("handles unavailable for budget ({max_h})")),
        }
    }
    if let Some(max_kib) = budgets.max_binary_kib {
        match binary_bytes {
            Some(bytes) => {
                let limit_bytes = max_kib.saturating_mul(1024);
                if bytes > limit_bytes { out.push(format!("binary size {bytes} B > budget {limit_bytes} B")); }
            }
            None => out.push(format!("artifact missing for binary size budget ({max_kib} KiB)")),
        }
    }
    out
}

pub(crate) fn verify_expectations(expect: &ExpectSpec, combined_output: &str) -> Result<Option<u64>, String> {
    let passed = prebuild::parse_tests_passed(combined_output);
    if let Some(want) = expect.exact_tests_passed {
        match passed {
            Some(got) if got == want => {}
            Some(got) => return Err(format!("expected exactly {want} passed test(s), saw {got}")),
            None => return Err(format!("expected exactly {want} passed test(s), saw no Cargo test summary")),
        }
    }
    if let Some(min) = expect.min_tests_passed {
        match passed {
            Some(got) if got >= min => {}
            Some(got) => return Err(format!("expected at least {min} passed test(s), saw {got}")),
            None => return Err(format!("expected at least {min} passed test(s), saw no Cargo test summary")),
        }
    }
    for needle in &expect.output_contains {
        if !combined_output.contains(needle) {
            return Err(format!("expected output to contain '{needle}'"));
        }
    }
    if !expect.expected_search_hits.is_empty() {
        let actual = prebuild::parse_search_hits(combined_output);
        for (term, &(want_plain, want_excl)) in &expect.expected_search_hits {
            match actual.get(term) {
                Some(&(got_plain, got_excl)) if got_plain == want_plain && got_excl == want_excl => {}
                Some(&(got_plain, got_excl)) => {
                    return Err(format!("term '{term}': expected ({want_plain}, {want_excl}) hits, got ({got_plain}, {got_excl})"));
                }
                None => return Err(format!("term '{term}': missing plain/excluded hit counts in output")),
            }
        }
    }
    Ok(passed)
}

fn empty_result(case: &CaseEntry, status: &'static str, reason: String, opts: &RunOptions) -> CaseResult {
    CaseResult {
        id: case.id.clone(),
        target_id: case.target_id.clone(),
        lane: case.lane.as_str().to_owned(),
        status,
        reason: Some(reason),
        iterations: 0,
        warmup: opts.warmup,
        percentiles_descriptive_only: true,
        job_object_used: false,
        wall_ms: LatencyStats::default(),
        inner_ms: BTreeMap::new(),
        cpu_user_ms: None,
        cpu_kernel_ms: None,
        peak_working_set_kib: None,
        private_bytes_kib: None,
        page_faults: None,
        read_ops: None,
        write_ops: None,
        read_bytes: None,
        write_bytes: None,
        handles: None,
        gdi_objects: None,
        user_objects: None,
        tests_passed: None,
        binary_bytes: None,
        fixture: case.fixture.clone(),
        budget_violations: Vec::new(),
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
    let (prog, binary_bytes) = if let Some(spec) = case.prebuild.as_ref() {
        let prebuild_timeout = case.timeout_secs.max(120);
        match prebuild::resolve_executable(spec, repo_root, job_cap, prebuild_timeout) {
            Ok((exe, len)) => (exe.to_string_lossy().into_owned(), Some(len)),
            Err(e) => return empty_result(case, "FAIL", e, opts),
        }
    } else {
        let len = case.artifact.as_deref().and_then(|rel| std::fs::metadata(repo_root.join(rel)).ok()).map(|m| m.len());
        (resolve_program(&case.program), len)
    };
    let cwd = repo_root.join(&case.cwd);
    let envs = [("CARGO_BUILD_JOBS", job_cap.to_string())];
    for _ in 0..opts.warmup {
        match run_once(&prog, &case.args, &cwd, case.timeout_secs, &envs) {
            Ok(s) if s.timed_out => return empty_result(case, "FAIL", format!("warmup timed out after {}s", case.timeout_secs), opts),
            Ok(s) if s.exit_code != Some(0) => return empty_result(case, "FAIL", format!("warmup exited with {:?}", s.exit_code), opts),
            Ok(_) => {}
            Err(e) => return empty_result(case, "FAIL", format!("warmup spawn failed: {e}"), opts),
        }
    }
    let count = opts.iterations.max(1);
    let mut samples: Vec<Sample> = Vec::with_capacity(count);
    let mut inner_acc: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut last_tests_passed: Option<u64> = None;
    let mut failure: Option<String> = None;
    for i in 0..count {
        match run_once(&prog, &case.args, &cwd, case.timeout_secs, &envs) {
            Ok(s) => {
                if s.timed_out {
                    failure = Some(format!("iteration {i} timed out after {}s", case.timeout_secs));
                } else if s.exit_code != Some(0) {
                    failure = Some(format!("iteration {i} exited with {:?}", s.exit_code));
                } else {
                    let combined = format!("{}\n{}", s.stdout, s.stderr);
                    match verify_expectations(&case.expect, &combined) {
                        Ok(n) => {
                            last_tests_passed = n.or(last_tests_passed);
                            for (k, v) in prebuild::parse_inner_timings(&combined) {
                                inner_acc.entry(k).or_default().push(v);
                            }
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
    let wall = latency_stats(&samples.iter().map(|s| s.wall_ms).collect::<Vec<_>>());
    let inner_ms = inner_acc.into_iter().map(|(k, vs)| (k, median_f64(vs))).collect();
    let peak_ws = median_opt_u64(samples.iter().map(|s| s.peak_working_set_kib));
    let handles = median_opt_u32(samples.iter().map(|s| s.handles));
    let budget_violations = match (failure.as_ref(), catalog.target(&case.target_id)) {
        (None, Some(t)) => check_budgets(&t.budgets, wall.p50, peak_ws, handles, binary_bytes),
        _ => Vec::new(),
    };
    let (status, reason) = if let Some(msg) = failure {
        ("FAIL", Some(msg))
    } else if !budget_violations.is_empty() {
        ("REGRESSION", Some(budget_violations.join("; ")))
    } else {
        ("PASS", None)
    };
    CaseResult {
        id: case.id.clone(),
        target_id: case.target_id.clone(),
        lane: case.lane.as_str().to_owned(),
        status,
        reason,
        iterations: samples.len(),
        warmup: opts.warmup,
        percentiles_descriptive_only: samples.len() < 20,
        job_object_used: samples.iter().all(|s| s.job_object_used),
        wall_ms: wall,
        inner_ms,
        cpu_user_ms: median_opt_f64(samples.iter().map(|s| s.cpu_user_ms)),
        cpu_kernel_ms: median_opt_f64(samples.iter().map(|s| s.cpu_kernel_ms)),
        peak_working_set_kib: peak_ws,
        private_bytes_kib: median_opt_u64(samples.iter().map(|s| s.private_bytes_kib)),
        page_faults: median_opt_u32(samples.iter().map(|s| s.page_faults)),
        read_ops: median_opt_u64(samples.iter().map(|s| s.read_ops)),
        write_ops: median_opt_u64(samples.iter().map(|s| s.write_ops)),
        read_bytes: median_opt_u64(samples.iter().map(|s| s.read_bytes)),
        write_bytes: median_opt_u64(samples.iter().map(|s| s.write_bytes)),
        handles,
        gdi_objects: median_opt_u32(samples.iter().map(|s| s.gdi_objects)),
        user_objects: median_opt_u32(samples.iter().map(|s| s.user_objects)),
        tests_passed: last_tests_passed,
        binary_bytes,
        fixture: case.fixture.clone(),
        budget_violations,
    }
}

pub fn run_cases(cases: &[&CaseEntry], catalog: &Catalog, host: &HostProfile, repo_root: &Path, opts: &RunOptions) -> Vec<CaseResult> {
    let (exclusive, parallel): (Vec<&CaseEntry>, Vec<&CaseEntry>) = cases.iter().copied().partition(|c| c.lane.is_exclusive());
    let mut results = Vec::with_capacity(cases.len());
    if !parallel.is_empty() {
        let global_budget = plan_concurrency(host, parallel[0].lane, opts.max_jobs);
        let workers = global_budget.min(parallel.len());
        let per_child_jobs = (global_budget / workers).max(1);
        let queue = Arc::new(Mutex::new(parallel.into_iter()));
        let out = Arc::new(Mutex::new(Vec::new()));
        thread::scope(|s| {
            for _ in 0..workers {
                let (q, out) = (Arc::clone(&queue), Arc::clone(&out));
                s.spawn(move || loop {
                    let Some(case) = q.lock().unwrap_or_else(|e| e.into_inner()).next() else { break };
                    let res = execute_case(case, catalog, repo_root, opts, per_child_jobs);
                    out.lock().unwrap_or_else(|e| e.into_inner()).push(res);
                });
            }
        });
        let mut batch = out.lock().unwrap_or_else(|e| e.into_inner()).clone();
        batch.sort_by(|a, b| a.id.cmp(&b.id));
        results.extend(batch);
    }
    for case in exclusive { results.push(execute_case(case, catalog, repo_root, opts, 1)); }
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects exact-byte binary budgets and missing-metric/artifact budget failures.
    // Detects bytes/1024 floor hiding a 1-byte overrun or skipping unavailable WS/handles/artifact.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/runner.rs.
    #[test]
    fn budget_checker_catches_one_byte_overrun_and_missing_metrics() {
        let b = Budgets { max_p50_ms: Some(50.0), max_peak_ws_mib: Some(64.0), max_handles: Some(200), max_binary_kib: Some(10) };
        assert!(check_budgets(&b, 50.0, Some(64 * 1024), Some(200), Some(10 * 1024)).is_empty());
        assert_eq!(check_budgets(&b, 50.0, Some(64 * 1024), Some(200), Some(10 * 1024 + 1)).len(), 1);
        assert_eq!(check_budgets(&b, 50.0, None, None, None).len(), 3);
    }

    // Protects benchmark cases against zero-test selectors, substring masking, and wrong excluded counts.
    // Detects 111110 matching 11110 or a correct plain count masking a wrong excluded count.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/runner.rs.
    #[test]
    fn verify_expectations_rejects_zero_tests_substring_masking_and_bad_excl_count() {
        let mut hits = BTreeMap::new();
        hits.insert("name_77".into(), (11110, 11110));
        let e = ExpectSpec { exact_tests_passed: Some(1), min_tests_passed: None, output_contains: vec![], expected_search_hits: hits };
        assert!(verify_expectations(&e, "test result: ok. 0 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").is_err());
        assert!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 999 hits in 6ms").is_err());
        assert!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 111110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").is_err());
        assert_eq!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").unwrap(), Some(1));
    }
}
