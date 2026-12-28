//! JSON, JSONL, and standardized human/LLM template renderers for `winrust.harness.v1`.
mod templates;

use crate::{
    catalog::{CaseEntry, Catalog, Parity},
    compare::CompareRow,
    resources::{HostProfile, RunMetadata, plan_concurrency},
    runner::CaseResult,
};
use serde_json::{Value, json};
use std::path::Path;

pub const SCHEMA_VERSION: &str = "winrust.harness.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format { Json, Jsonl, Markdown }

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "json" => Some(Self::Json),
            "jsonl" => Some(Self::Jsonl),
            "markdown" | "md" => Some(Self::Markdown),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Template {
    #[default]
    Standard,
    CompactLlm,
    PrSummary,
    DetailedMd,
}

impl Template {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "standard" => Some(Self::Standard),
            "compact-llm" => Some(Self::CompactLlm),
            "pr-summary" => Some(Self::PrSummary),
            "detailed-md" => Some(Self::DetailedMd),
            _ => None,
        }
    }
}

/// Replaces repo root and user profile prefixes with stable tokens on a single string.
pub fn redact_text(input: &str, repo_root: &Path, enabled: bool) -> String {
    if !enabled { return input.to_owned(); }
    let mut out = input.to_owned();
    let repo = repo_root.to_string_lossy();
    for variant in [repo.as_ref(), &repo.replace('\\', "/")] {
        if !variant.is_empty() { out = out.replace(variant, "<REPO>"); }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        for variant in [home.as_str(), &home.replace('\\', "/")] {
            if !variant.is_empty() { out = out.replace(variant, "<USER>"); }
        }
    }
    out
}

/// Recursively redacts string values inside a JSON tree BEFORE serialization so Windows
/// backslashes are matched in their unescaped form.
pub(super) fn redact_json_value(val: &mut Value, repo_root: Option<&Path>) {
    let Some(root) = repo_root else { return };
    match val {
        Value::String(s) => *s = redact_text(s, root, true),
        Value::Array(arr) => for item in arr { redact_json_value(item, Some(root)); },
        Value::Object(map) => for (_, v) in map.iter_mut() { redact_json_value(v, Some(root)); },
        _ => {}
    }
}

pub(super) fn host_json(host: &HostProfile) -> Value {
    json!({
        "cpus": host.cpus,
        "total_ram_mib": host.total_ram_mib,
        "avail_ram_mib": host.avail_ram_mib,
        "windows_build": host.windows_build,
        "drive": host.drive.map(|c| c.to_string()),
        "media_kind": host.media_kind,
        "media_workers": host.media_workers,
        "tools": host.tools,
    })
}

pub(super) fn meta_json(m: &RunMetadata) -> Value {
    json!({
        "git_rev": m.git_rev,
        "rustc_version": m.rustc_version,
        "arch": m.arch,
        "sccache_active": m.sccache_active,
        "sccache_stats": m.sccache_stats.as_ref().map(|s| json!({
            "version": s.version, "cache_location": s.cache_location,
            "compile_requests": s.compile_requests, "cache_hits": s.cache_hits,
            "cache_misses": s.cache_misses, "cache_errors": s.cache_errors,
            "hit_rate_pct": s.hit_rate_pct,
        })),
        "harness_cpu_ms": m.harness_cpu_ms,
        "reproducibility": {
            "catalog_sha256": m.repro.catalog_sha256,
            "requested_jobs": m.repro.cargo_build_jobs,
            "requested_affinity_mask": m.repro.affinity_mask.map(|v| format!("0x{v:x}")),
            "requested_priority": m.repro.priority,
            "cooldown_ms": m.repro.cooldown_ms,
            "profile_mode": m.repro.profile_mode,
            "runner_mode": m.repro.runner_mode,
            "iterations": m.repro.iterations,
            "warmup": m.repro.warmup,
            "redact_paths": m.repro.redact_paths,
            "deterministic_sort": true,
        },
    })
}

pub(super) fn default_scope_limits(allow_live_vm: bool) -> Vec<&'static str> {
    let mut limits = vec!["No ARM64 host execution", "No multi-monitor physical display test"];
    if !allow_live_vm {
        limits.push("Live Windows 11 VM install/uninstall/rollback excluded (requires human authorization + --allow-live-vm)");
    }
    limits
}

pub(super) fn localized_scope_limits(allow_live_vm: bool) -> Vec<&'static str> {
    let mut limits = vec![
        t!("Нет запуска на хосте ARM64", "No ARM64 host execution"),
        t!("Нет проверки на нескольких физических мониторах", "No multi-monitor physical display test"),
    ];
    if !allow_live_vm {
        limits.push(t!(
            "Установка/удаление/откат в живой ВМ Windows 11 исключены (требуется разрешение человека + --allow-live-vm)",
            "Live Windows 11 VM install/uninstall/rollback excluded (requires human authorization + --allow-live-vm)"
        ));
    }
    limits
}

fn emit_json(mut v: Value, fmt: Format, redact_root: Option<&Path>) -> String {
    redact_json_value(&mut v, redact_root);
    if fmt == Format::Jsonl { serde_json::to_string(&v).unwrap_or_default() } else { serde_json::to_string_pretty(&v).unwrap_or_default() }
}

pub fn render_doctor(host: &HostProfile, meta: &RunMetadata, fmt: Format, redact_root: Option<&Path>) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            json!({ "schema": SCHEMA_VERSION, "command": "doctor", "metadata": meta_json(meta), "host": host_json(host) }),
            fmt,
            redact_root,
        ),
        Format::Markdown => {
            let md = templates::render_doctor_md(host, meta);
            match redact_root { Some(root) => redact_text(&md, root, true), None => md }
        }
    }
}

pub fn render_list(catalog: &Catalog, cases: &[&CaseEntry], fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            json!({
                "schema": SCHEMA_VERSION, "command": "list", "catalog_schema": catalog.schema,
                "targets": catalog.targets.iter().map(|t| json!({
                    "id": t.id, "component": t.component, "windows_target": t.windows_target, "parity": t.parity.as_str(),
                    "implemented_capabilities": t.implemented_capabilities, "missing_capabilities": t.missing_capabilities
                })).collect::<Vec<_>>(),
                "cases": cases.iter().map(|c| json!({
                    "id": c.id, "target_id": c.target_id, "lane": c.lane.as_str(), "tier": c.tier,
                    "requires_admin": c.requires_admin, "requires_live_vm": c.requires_live_vm,
                    "has_prebuild": c.prebuild.is_some(), "description": c.description
                })).collect::<Vec<_>>(),
            }),
            fmt,
            None,
        ),
        Format::Markdown => templates::render_list_md(cases),
    }
}

pub fn render_plan(host: &HostProfile, cases: &[&CaseEntry], max_jobs: Option<usize>, fmt: Format) -> String {
    let items: Vec<Value> = cases.iter().map(|c| json!({
        "id": c.id, "lane": c.lane.as_str(), "exclusive": c.lane.is_exclusive(),
        "workers": plan_concurrency(host, c.lane, max_jobs), "requires_live_vm": c.requires_live_vm
    })).collect();
    match fmt {
        Format::Json | Format::Jsonl => emit_json(json!({ "schema": SCHEMA_VERSION, "command": "plan", "host": host_json(host), "plan": items }), fmt, None),
        Format::Markdown => templates::render_plan_md(host, cases, max_jobs),
    }
}

pub fn render_gaps(catalog: &Catalog, fmt: Format) -> String {
    let open: Vec<_> = catalog.targets.iter().filter(|t| t.parity != Parity::Implemented || !t.missing_capabilities.is_empty()).collect();
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            json!({
                "schema": SCHEMA_VERSION, "command": "gaps",
                "targets": open.iter().map(|t| json!({
                    "id": t.id, "component": t.component, "windows_target": t.windows_target,
                    "parity": t.parity.as_str(), "missing_capabilities": t.missing_capabilities
                })).collect::<Vec<_>>(),
            }),
            fmt,
            None,
        ),
        Format::Markdown => templates::render_gaps_md(&open),
    }
}

fn result_json(r: &CaseResult) -> Value {
    let mut obj = json!({
        "id": r.id, "target_id": r.target_id, "lane": r.lane, "status": r.status, "reason": r.reason,
        "iterations": r.iterations, "sample_count": r.iterations, "warmup": r.warmup,
        "percentiles_descriptive_only": r.percentiles_descriptive_only,
        "job_object_used": r.job_object_used, "affinity_applied": r.affinity_applied,
        "priority_applied": r.priority_applied, "effective_jobs": r.effective_jobs,
        "output_drain_timed_out": r.output_drain_timed_out,
        "wall_ms": {
            "min": r.wall_ms.min, "p25": r.wall_ms.p25, "p50": r.wall_ms.p50, "p75": r.wall_ms.p75,
            "p95": r.wall_ms.p95, "p99": r.wall_ms.p99, "max": r.wall_ms.max,
            "mean": r.wall_ms.mean, "stddev": r.wall_ms.stddev, "iqr": r.wall_ms.iqr,
            "cv_pct": r.wall_ms.cv_pct, "outlier_count": r.wall_ms.outlier_count,
            "high_variance": r.wall_ms.high_variance,
        },
        "inner_ms": r.inner_ms,
        "cpu_user_ms": r.cpu_user_ms, "cpu_kernel_ms": r.cpu_kernel_ms,
        "cpu_utilization_pct": r.cpu_utilization_pct, "cpu_cycles": r.cpu_cycles,
        "total_processes": r.total_processes,
        "peak_working_set_kib": r.peak_working_set_kib, "peak_pagefile_kib": r.peak_pagefile_kib,
        "private_bytes_kib": r.private_bytes_kib, "page_faults": r.page_faults,
        "read_ops": r.read_ops, "write_ops": r.write_ops, "read_bytes": r.read_bytes, "write_bytes": r.write_bytes,
        "handles": r.handles, "gdi_objects": r.gdi_objects, "user_objects": r.user_objects,
        "tests_passed": r.tests_passed, "binary_bytes": r.binary_bytes,
        "binary_sha256": r.binary_sha256, "pe_sections": r.pe_sections,
        "budget_violations": r.budget_violations,
    });
    if let Some(m) = obj.as_object_mut() {
        m.insert("heap_stats".into(), json!(r.heap_stats));
        m.insert("profile".into(), r.profile.as_ref().map_or(Value::Null, |p| p.to_json()));
        m.insert("fixture".into(), r.fixture.as_ref().map_or(Value::Null, |f| json!({ "seed": f.seed, "count": f.count })));
    }
    obj
}

pub fn render_run(
    host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool, fmt: Format, template: Template, redact_root: Option<&Path>,
) -> String {
    match fmt {
        Format::Json => emit_json(
            json!({
                "schema": SCHEMA_VERSION, "command": "run", "metadata": meta_json(meta),
                "host": host_json(host), "scope_limits": default_scope_limits(allow_live_vm),
                "results": results.iter().map(result_json).collect::<Vec<_>>(),
            }),
            fmt,
            redact_root,
        ),
        Format::Jsonl => results.iter().map(|r| {
            let mut v = result_json(r);
            redact_json_value(&mut v, redact_root);
            serde_json::to_string(&v).unwrap_or_default()
        }).collect::<Vec<_>>().join("\n"),
        Format::Markdown => {
            let md = match template {
                Template::Standard => templates::render_run_standard(results, allow_live_vm),
                Template::CompactLlm => templates::render_run_compact_llm(host, meta, results, allow_live_vm),
                Template::PrSummary => templates::render_run_pr_summary(host, meta, results, allow_live_vm),
                Template::DetailedMd => templates::render_run_detailed(host, meta, results, allow_live_vm),
            };
            match redact_root { Some(root) => redact_text(&md, root, true), None => md }
        }
    }
}

pub fn render_compare(rows: &[CompareRow], fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            json!({
                "schema": SCHEMA_VERSION, "command": "compare",
                "results": rows.iter().map(|r| json!({
                    "id": r.id, "status": r.status,
                    "baseline_p50_ms": r.baseline_p50_ms, "candidate_p50_ms": r.candidate_p50_ms, "latency_delta_pct": r.latency_delta_pct,
                    "baseline_ws_kib": r.baseline_ws_kib, "candidate_ws_kib": r.candidate_ws_kib, "ram_delta_pct": r.ram_delta_pct,
                    "baseline_cycles": r.baseline_cycles, "candidate_cycles": r.candidate_cycles, "cycles_delta_pct": r.cycles_delta_pct,
                    "binary_delta_pct": r.binary_delta_pct,
                    "notes": r.notes,
                })).collect::<Vec<_>>(),
            }),
            fmt,
            None,
        ),
        Format::Markdown => templates::render_compare_md(rows),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects --redact-paths on JSON values with Windows backslashes before serialization.
    // Detects leaving doubled-backslash paths exposed inside JSON string fields.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/report/mod.rs.
    #[test]
    fn redact_json_value_redacts_windows_paths_before_serialization() {
        let root = Path::new(r"T:\work\WinRust-secret");
        let mut v = json!({ "profile": { "pdb_path": r"T:\work\WinRust-secret\target\rs.pdb" } });
        redact_json_value(&mut v, Some(root));
        let raw = serde_json::to_string(&v).unwrap();
        let decoded: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded["profile"]["pdb_path"], r"<REPO>\target\rs.pdb");
        assert!(!raw.contains("WinRust-secret"));
    }
}
