//! Fail-closed JSON parser for `winrust.catalog.v1`.
// Protect the boundary even in test builds. Reject unchecked extraction,
// lossy budgets, indexing and ignored failures during the Clippy gate.
#![deny(unused_must_use, clippy::let_underscore_must_use, clippy::cast_possible_truncation,
    clippy::indexing_slicing, clippy::unwrap_used, clippy::expect_used, clippy::panic,
    clippy::todo, clippy::unimplemented, clippy::unreachable)]

use super::{Budgets, CaseEntry, Catalog, ExpectSpec, FixtureInfo, Lane, Parity, PrebuildSpec, TargetEntry};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

const EXPECTED_SCHEMA: &str = "winrust.catalog.v1";

fn check_keys(obj: &Value, allowed: &[&str], ctx: &str) -> Result<(), String> {
    let map = obj.as_object().ok_or_else(|| format!("{ctx}: expected JSON object"))?;
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("{ctx}: unknown key '{key}'"));
        }
    }
    Ok(())
}

fn req_str(obj: &Value, key: &str, ctx: &str) -> Result<String, String> {
    obj.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned)
        .ok_or_else(|| format!("{ctx}: missing or empty string '{key}'"))
}

fn opt_str(obj: &Value, key: &str, ctx: &str) -> Result<Option<String>, String> {
    obj.get(key).map(|_| req_str(obj, key, ctx)).transpose()
}

fn req_bool(obj: &Value, key: &str, ctx: &str) -> Result<bool, String> {
    obj.get(key).and_then(Value::as_bool).ok_or_else(|| format!("{ctx}: missing or non-boolean '{key}'"))
}

fn req_str_vec(obj: &Value, key: &str, ctx: &str) -> Result<Vec<String>, String> {
    let Some(v) = obj.get(key) else { return Ok(Vec::new()) };
    let arr = v.as_array().ok_or_else(|| format!("{ctx}: '{key}' must be an array of strings"))?;
    arr.iter().map(|it| it.as_str().map(str::to_owned).ok_or_else(|| format!("{ctx}: '{key}' elements must be strings"))).collect()
}

fn opt_pos_f64(obj: &Value, key: &str, ctx: &str) -> Result<Option<f64>, String> {
    let Some(v) = obj.get(key) else { return Ok(None) };
    let n = v.as_f64().ok_or_else(|| format!("{ctx}: '{key}' must be a number"))?;
    if !n.is_finite() || n <= 0.0 { return Err(format!("{ctx}: '{key}' must be positive")); }
    Ok(Some(n))
}

fn opt_pos_u64(obj: &Value, key: &str, ctx: &str) -> Result<Option<u64>, String> {
    let Some(v) = obj.get(key) else { return Ok(None) };
    let n = v.as_u64().ok_or_else(|| format!("{ctx}: '{key}' must be an unsigned integer"))?;
    if n == 0 { return Err(format!("{ctx}: '{key}' must be positive")); }
    Ok(Some(n))
}

fn parse_prebuild(v: &Value, ctx: &str) -> Result<PrebuildSpec, String> {
    check_keys(v, &["manifest_path", "package", "profile", "target_kind", "target_name", "extra_args"], ctx)?;
    let target_kind = req_str(v, "target_kind", ctx)?;
    if !matches!(target_kind.as_str(), "bin" | "lib" | "test") {
        return Err(format!("{ctx}: unsupported target_kind '{target_kind}'"));
    }
    Ok(PrebuildSpec {
        manifest_path: opt_str(v, "manifest_path", ctx)?,
        package: opt_str(v, "package", ctx)?,
        profile: opt_str(v, "profile", ctx)?,
        target_kind,
        target_name: req_str(v, "target_name", ctx)?,
        extra_args: req_str_vec(v, "extra_args", ctx)?,
    })
}

fn parse_expect(v: &Value, ctx: &str) -> Result<ExpectSpec, String> {
    check_keys(v, &["exact_tests_passed", "min_tests_passed", "output_contains", "expected_search_hits"], ctx)?;
    let output_contains = req_str_vec(v, "output_contains", ctx)?;
    if let Some(i) = output_contains.iter().position(|s| s.trim().is_empty()) {
        return Err(format!("{ctx}: output_contains[{i}] must contain non-whitespace text"));
    }
    let mut expected_search_hits = BTreeMap::new();
    if let Some(m) = v.get("expected_search_hits") {
        let obj = m.as_object().ok_or_else(|| format!("{ctx}: 'expected_search_hits' must be an object"))?;
        for (term, pair) in obj {
            let Some([plain, excl]) = pair.as_array().map(Vec::as_slice) else {
                return Err(format!("{ctx}: expected_search_hits['{term}'] must be [plain, excl]"));
            };
            let plain = plain.as_u64().ok_or_else(|| format!("{ctx}: expected_search_hits['{term}'][0] must be integer"))?;
            let excl = excl.as_u64().ok_or_else(|| format!("{ctx}: expected_search_hits['{term}'][1] must be integer"))?;
            expected_search_hits.insert(term.clone(), (plain, excl));
        }
    }
    Ok(ExpectSpec {
        exact_tests_passed: v.get("exact_tests_passed").map(|x| x.as_u64().ok_or_else(|| format!("{ctx}: 'exact_tests_passed' must be integer"))).transpose()?,
        min_tests_passed: v.get("min_tests_passed").map(|x| x.as_u64().ok_or_else(|| format!("{ctx}: 'min_tests_passed' must be integer"))).transpose()?,
        output_contains,
        expected_search_hits,
    })
}

fn parse_fixture(v: &Value, ctx: &str) -> Result<FixtureInfo, String> {
    check_keys(v, &["seed", "count"], ctx)?;
    Ok(FixtureInfo {
        seed: opt_str(v, "seed", ctx)?,
        count: opt_pos_u64(v, "count", ctx)?,
    })
}

pub(super) fn parse_catalog(raw: &str) -> Result<Catalog, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("invalid catalog JSON: {e}"))?;
    check_keys(&root, &["schema", "targets", "cases"], "catalog")?;
    let schema = req_str(&root, "schema", "catalog")?;
    if schema != EXPECTED_SCHEMA {
        return Err(format!("unsupported catalog schema '{schema}' (expected '{EXPECTED_SCHEMA}')"));
    }
    let target_arr = root.get("targets").and_then(Value::as_array).ok_or("catalog: missing 'targets' array")?;
    let mut target_ids = HashSet::new();
    let mut targets = Vec::with_capacity(target_arr.len());
    for (i, item) in target_arr.iter().enumerate() {
        let ctx = format!("targets[{i}]");
        check_keys(item, &["id", "component", "windows_target", "parity", "implemented_capabilities", "missing_capabilities", "budgets"], &ctx)?;
        let id = req_str(item, "id", &ctx)?;
        if !target_ids.insert(id.clone()) { return Err(format!("{ctx}: duplicate target id '{id}'")); }
        let parity_s = req_str(item, "parity", &ctx)?;
        let parity = Parity::parse(&parity_s).ok_or_else(|| format!("{ctx}: unknown parity '{parity_s}'"))?;
        let budgets = match item.get("budgets") {
            Some(b) => {
                check_keys(b, &["max_p50_ms", "max_peak_ws_mib", "max_handles", "max_binary_kib"], &format!("{ctx}.budgets"))?;
                Budgets {
                    max_p50_ms: opt_pos_f64(b, "max_p50_ms", &ctx)?,
                    max_peak_ws_mib: opt_pos_f64(b, "max_peak_ws_mib", &ctx)?,
                    max_handles: opt_pos_u64(b, "max_handles", &ctx)?.map(u32::try_from).transpose()
                        .map_err(|_| format!("{ctx}.budgets: max_handles exceeds {}", u32::MAX))?,
                    max_binary_kib: opt_pos_u64(b, "max_binary_kib", &ctx)?,
                }
            }
            None => Budgets::default(),
        };
        targets.push(TargetEntry {
            id,
            component: req_str(item, "component", &ctx)?,
            windows_target: req_str(item, "windows_target", &ctx)?,
            parity,
            implemented_capabilities: req_str_vec(item, "implemented_capabilities", &ctx)?,
            missing_capabilities: req_str_vec(item, "missing_capabilities", &ctx)?,
            budgets,
        });
    }
    let case_arr = root.get("cases").and_then(Value::as_array).ok_or("catalog: missing 'cases' array")?;
    let mut case_ids = HashSet::new();
    let mut cases = Vec::with_capacity(case_arr.len());
    for (i, item) in case_arr.iter().enumerate() {
        let ctx = format!("cases[{i}]");
        check_keys(item, &["id", "target_id", "lane", "tier", "description", "program", "args", "cwd", "timeout_secs", "requires_admin", "requires_live_vm", "artifact", "prebuild", "expect", "fixture"], &ctx)?;
        let id = req_str(item, "id", &ctx)?;
        if id.trim() != id || !winrust_common::store::safe_project_name(&id) {
            return Err(format!("{ctx}: id must be a single Windows-safe case name"));
        }
        if !case_ids.insert(id.to_ascii_lowercase()) { return Err(format!("{ctx}: duplicate case id '{id}'")); }
        let target_id = req_str(item, "target_id", &ctx)?;
        if !target_ids.contains(&target_id) { return Err(format!("{ctx}: unknown target_id '{target_id}'")); }
        let lane_s = req_str(item, "lane", &ctx)?;
        let lane = Lane::parse(&lane_s).ok_or_else(|| format!("{ctx}: unknown lane '{lane_s}'"))?;
        let timeout_secs = opt_pos_u64(item, "timeout_secs", &ctx)?.ok_or_else(|| format!("{ctx}: missing 'timeout_secs'"))?;
        let requires_admin = req_bool(item, "requires_admin", &ctx)?;
        let requires_live_vm = req_bool(item, "requires_live_vm", &ctx)?;
        if lane == Lane::E2eVm && !requires_live_vm {
            return Err(format!("{ctx}: lane 'e2e-vm' requires requires_live_vm=true"));
        }
        let prebuild = item.get("prebuild").map(|p| parse_prebuild(p, &format!("{ctx}.prebuild"))).transpose()?;
        let program = if prebuild.is_some() {
            opt_str(item, "program", &ctx)?.unwrap_or_else(|| "PREBUILT".to_owned())
        } else {
            req_str(item, "program", &ctx)?
        };
        cases.push(CaseEntry {
            id,
            target_id,
            lane,
            tier: req_str(item, "tier", &ctx)?,
            description: req_str(item, "description", &ctx)?,
            program,
            args: req_str_vec(item, "args", &ctx)?,
            cwd: req_str(item, "cwd", &ctx)?,
            timeout_secs,
            requires_admin,
            requires_live_vm,
            artifact: opt_str(item, "artifact", &ctx)?,
            prebuild,
            expect: item.get("expect").map(|e| parse_expect(e, &format!("{ctx}.expect"))).transpose()?.unwrap_or_default(),
            fixture: item.get("fixture").map(|f| parse_fixture(f, &format!("{ctx}.fixture"))).transpose()?,
        });
    }
    Ok(Catalog { schema, targets, cases })
}
