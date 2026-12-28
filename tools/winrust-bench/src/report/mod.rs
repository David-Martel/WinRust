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

/// Replaces repo root and user profile prefixes with stable tokens when `--redact-paths` is active.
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
        "harness_cpu_ms": m.harness_cpu_ms,
        "reproducibility": {
            "catalog_sha256": m.repro.catalog_sha256,
            "cargo_build_jobs": m.repro.cargo_build_jobs,
            "affinity_mask": m.repro.affinity_mask.map(|v| format!("0x{v:x}")),
            "priority": m.repro.priority,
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

fn emit_json(v: &Value, fmt: Format) -> String {
    if fmt == Format::Jsonl { serde_json::to_string(v).unwrap_or_default() } else { serde_json::to_string_pretty(v).unwrap_or_default() }
}

pub fn render_doctor(host: &HostProfile, meta: &RunMetadata, fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({ "schema": SCHEMA_VERSION, "command": "doctor", "metadata": meta_json(meta), "host": host_json(host) }),
            fmt,
        ),
        Format::Markdown => templates::render_doctor_md(host, meta),
    }
}

pub fn render_list(catalog: &Catalog, cases: &[&CaseEntry], fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({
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
        Format::Json | Format::Jsonl => emit_json(&json!({ "schema": SCHEMA_VERSION, "command": "plan", "host": host_json(host), "plan": items }), fmt),
        Format::Markdown => templates::render_plan_md(host, cases, max_jobs),
    }
}

pub fn render_gaps(catalog: &Catalog, fmt: Format) -> String {
    let open: Vec<_> = catalog.targets.iter().filter(|t| t.parity != Parity::Implemented || !t.missing_capabilities.is_empty()).collect();
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({
                "schema": SCHEMA_VERSION, "command": "gaps",
                "targets": open.iter().map(|t| json!({
                    "id": t.id, "component": t.component, "windows_target": t.windows_target,
                    "parity": t.parity.as_str(), "missing_capabilities": t.missing_capabilities
                })).collect::<Vec<_>>(),
            }),
            fmt,
        ),
        Format::Markdown => templates::render_gaps_md(&open),
    }
}

fn result_json(r: &CaseResult) -> Value {
    json!({
        "id": r.id, "target_id": r.target_id, "lane": r.lane, "status": r.status, "reason": r.reason,
        "iterations": r.iterations, "sample_count": r.iterations, "warmup": r.warmup,
        "percentiles_descriptive_only": r.percentiles_descriptive_only,
        "job_object_used": r.job_object_used, "output_drain_timed_out": r.output_drain_timed_out,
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
        "profile": r.profile.as_ref().map(|p| p.to_json()),
        "fixture": r.fixture.as_ref().map(|f| json!({ "seed": f.seed, "count": f.count })),
        "budget_violations": r.budget_violations,
    })
}

pub fn render_run(host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool, fmt: Format, template: Template) -> String {
    match fmt {
        Format::Json => emit_json(
            &json!({
                "schema": SCHEMA_VERSION, "command": "run", "metadata": meta_json(meta),
                "host": host_json(host), "scope_limits": default_scope_limits(allow_live_vm),
                "results": results.iter().map(result_json).collect::<Vec<_>>(),
            }),
            fmt,
        ),
        Format::Jsonl => results.iter().map(|r| serde_json::to_string(&result_json(r)).unwrap_or_default()).collect::<Vec<_>>().join("\n"),
        Format::Markdown => match template {
            Template::Standard => templates::render_run_standard(results, allow_live_vm),
            Template::CompactLlm => templates::render_run_compact_llm(host, meta, results, allow_live_vm),
            Template::PrSummary => templates::render_run_pr_summary(host, meta, results, allow_live_vm),
            Template::DetailedMd => templates::render_run_detailed(host, meta, results, allow_live_vm),
        },
    }
}

pub fn render_compare(rows: &[CompareRow], fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({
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
        ),
        Format::Markdown => templates::render_compare_md(rows),
    }
}
