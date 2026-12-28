//! Budget checks, expectation matching, nextest summary parsing, and runner unit tests.
use crate::{
    catalog::{Budgets, ExpectSpec},
    prebuild,
    stats::median_f64,
    telemetry::Sample,
};

pub(super) fn paired_cpu_utilization_pct(samples: &[Sample]) -> Option<f64> {
    let ratios: Vec<f64> = samples.iter().filter_map(|s| {
        if s.wall_ms <= 0.0 || !s.wall_ms.is_finite() { return None; }
        let total = s.cpu_user_ms? + s.cpu_kernel_ms?;
        total.is_finite().then_some(total / s.wall_ms * 100.0)
    }).collect();
    (!ratios.is_empty()).then(|| median_f64(ratios))
}

pub(super) fn parse_nextest_passed(output: &str) -> Option<u64> {
    for line in output.lines() {
        let Some(rest) = line.split("tests run:").nth(1) else { continue };
        let tok = rest.split_whitespace().next()?;
        if let Ok(n) = tok.parse::<u64>() { return Some(n); }
    }
    None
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
    let passed = prebuild::parse_tests_passed(combined_output)
        .or_else(|| parse_nextest_passed(combined_output));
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
        if !combined_output.contains(needle) { return Err(format!("expected output to contain '{needle}'")); }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // Protects exact-byte binary budgets and missing-metric/artifact budget failures.
    // Detects bytes/1024 floor hiding a 1-byte overrun or skipping unavailable WS/handles/artifact.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/runner/checks.rs.
    #[test]
    fn budget_checker_catches_one_byte_overrun_and_missing_metrics() {
        let b = Budgets { max_p50_ms: Some(50.0), max_peak_ws_mib: Some(64.0), max_handles: Some(200), max_binary_kib: Some(10) };
        assert!(check_budgets(&b, 50.0, Some(64 * 1024), Some(200), Some(10 * 1024)).is_empty());
        assert_eq!(check_budgets(&b, 50.0, Some(64 * 1024), Some(200), Some(10 * 1024 + 1)).len(), 1);
        assert_eq!(check_budgets(&b, 50.0, None, None, None).len(), 3);
    }

    // Protects benchmark cases against zero-test selectors, substring masking, and wrong excluded counts.
    // Detects 111110 matching 11110 or a correct plain count masking a wrong excluded count.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/runner/checks.rs.
    #[test]
    fn verify_expectations_rejects_zero_tests_substring_masking_and_bad_excl_count() {
        let mut hits = BTreeMap::new();
        hits.insert("name_77".into(), (11110, 11110));
        let e = ExpectSpec { exact_tests_passed: Some(1), min_tests_passed: None, output_contains: vec![], expected_search_hits: hits };
        assert!(verify_expectations(&e, "test result: ok. 0 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").is_err());
        assert!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 999 hits in 6ms").is_err());
        assert!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 111110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").is_err());
        assert_eq!(verify_expectations(&e, "test result: ok. 1 passed; 0 failed\n[\"name_77\"]: 11110 hits in 5ms; with 4 exclusions 11110 hits in 6ms").unwrap(), Some(1));
        assert_eq!(parse_nextest_passed("     Summary [   2.748s] 21 tests run: 21 passed, 0 skipped"), Some(21));
    }

    // Protects CPU utilization aggregation against pairing independent medians of user/kernel/wall.
    // Detects (100,0), (0,100), (0,0) over 100 ms yielding 0% instead of 100%.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/runner/checks.rs.
    #[test]
    fn paired_cpu_utilization_uses_per_sample_ratios() {
        let mk = |u, k, w| Sample { cpu_user_ms: Some(u), cpu_kernel_ms: Some(k), wall_ms: w, ..Default::default() };
        let got = paired_cpu_utilization_pct(&[mk(100.0, 0.0, 100.0), mk(0.0, 100.0, 100.0), mk(0.0, 0.0, 100.0)]).unwrap();
        assert!((got - 100.0).abs() < 1e-6, "expected 100.0%, got {got}");
    }
}
