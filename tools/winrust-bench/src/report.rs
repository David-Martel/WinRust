//! JSON, JSONL, and localized Markdown renderers for `winrust.harness.v1`.
use crate::{
    catalog::{CaseEntry, Catalog, Parity},
    compare::CompareRow,
    resources::{HostProfile, RunMetadata, plan_concurrency},
    runner::CaseResult,
};
use serde_json::{Value, json};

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

fn host_json(host: &HostProfile) -> Value {
    json!({
        "cpus": host.cpus,
        "total_ram_mib": host.total_ram_mib,
        "avail_ram_mib": host.avail_ram_mib,
        "windows_build": host.windows_build,
        "drive": host.drive.map(|c| c.to_string()),
        "media_kind": host.media_kind,
        "media_workers": host.media_workers,
    })
}

fn meta_json(m: &RunMetadata) -> Value {
    json!({
        "git_rev": m.git_rev,
        "rustc_version": m.rustc_version,
        "arch": m.arch,
        "sccache_active": m.sccache_active,
        "harness_cpu_ms": m.harness_cpu_ms,
    })
}

fn default_scope_limits(allow_live_vm: bool) -> Vec<&'static str> {
    let mut limits = vec!["No ARM64 host execution", "No multi-monitor physical display test"];
    if !allow_live_vm {
        limits.push("Live Windows 11 VM install/uninstall/rollback excluded (requires human authorization + --allow-live-vm)");
    }
    limits
}

fn localized_scope_limits(allow_live_vm: bool) -> Vec<&'static str> {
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
    if fmt == Format::Jsonl {
        serde_json::to_string(v).unwrap_or_default()
    } else {
        serde_json::to_string_pretty(v).unwrap_or_default()
    }
}

pub fn render_doctor(host: &HostProfile, meta: &RunMetadata, fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({ "schema": SCHEMA_VERSION, "command": "doctor", "metadata": meta_json(meta), "host": host_json(host) }),
            fmt,
        ),
        Format::Markdown => tf!(
            "## Профиль хоста\n\n| Метрика | Значение |\n|---|---|\n| Логические ЦП | {} |\n| ОЗУ (доступно / всего) | {} / {} MiB |\n| Сборка Windows | {} |\n| Диск репозитория | {} ({}) |\n| Лимит воркеров диска | {} |\n| Ревизия Git | `{}` |\n| Rustc | `{}` ({}) |\n| sccache активен | {} |\n",
            "## Host Profile\n\n| Metric | Value |\n|---|---|\n| Logical CPUs | {} |\n| RAM (avail / total) | {} / {} MiB |\n| Windows build | {} |\n| Checkout drive | {} ({}) |\n| Media worker cap | {} |\n| Git rev | `{}` |\n| Rustc | `{}` ({}) |\n| sccache active | {} |\n",
            host.cpus, host.avail_ram_mib, host.total_ram_mib, host.windows_build,
            host.drive.map_or_else(|| t!("неизвестно", "unknown").into(), |c| format!("{c}:")),
            host.media_kind, host.media_workers, meta.git_rev, meta.rustc_version, meta.arch, meta.sccache_active
        ),
    }
}

pub fn render_list(catalog: &Catalog, cases: &[&CaseEntry], fmt: Format) -> String {
    match fmt {
        Format::Json | Format::Jsonl => emit_json(
            &json!({
                "schema": SCHEMA_VERSION,
                "command": "list",
                "catalog_schema": catalog.schema,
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
        Format::Markdown => {
            let mut s = String::from(t!(
                "| Кейс | Цель | Поток | Уровень | Пресборка | ВМ | Описание |\n|---|---|---|---|---|---|---|\n",
                "| Case | Target | Lane | Tier | Prebuild | VM | Description |\n|---|---|---|---|---|---|---|\n"
            ));
            let yes = t!("да", "yes");
            let no = t!("нет", "no");
            for c in cases {
                s.push_str(&format!(
                    "| `{}` | `{}` | `{}` | `{}` | {} | {} | {} |\n",
                    c.id, c.target_id, c.lane.as_str(), c.tier,
                    if c.prebuild.is_some() { yes } else { no },
                    if c.requires_live_vm { yes } else { no },
                    c.description
                ));
            }
            s
        }
    }
}

pub fn render_plan(host: &HostProfile, cases: &[&CaseEntry], max_jobs: Option<usize>, fmt: Format) -> String {
    let items: Vec<Value> = cases
        .iter()
        .map(|c| json!({
            "id": c.id, "lane": c.lane.as_str(), "exclusive": c.lane.is_exclusive(),
            "workers": plan_concurrency(host, c.lane, max_jobs), "requires_live_vm": c.requires_live_vm
        }))
        .collect();
    match fmt {
        Format::Json | Format::Jsonl => emit_json(&json!({ "schema": SCHEMA_VERSION, "command": "plan", "host": host_json(host), "plan": items }), fmt),
        Format::Markdown => {
            let mut s = String::from(t!(
                "| Кейс | Поток | Эксклюзивно | Воркеры | Шлюз ВМ |\n|---|---|---|---|---|\n",
                "| Case | Lane | Exclusive | Workers | VM gate |\n|---|---|---|---|---|\n"
            ));
            for c in cases {
                s.push_str(&format!(
                    "| `{}` | `{}` | {} | {} | {} |\n",
                    c.id, c.lane.as_str(),
                    if c.lane.is_exclusive() { t!("да", "yes") } else { t!("нет", "no") },
                    plan_concurrency(host, c.lane, max_jobs),
                    if c.requires_live_vm { t!("требуется", "required") } else { t!("нет", "no") }
                ));
            }
            s
        }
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
        Format::Markdown => {
            let mut s = String::from(t!(
                "| ID цели | Паритет | Цель Windows | Открытые пробелы |\n|---|---|---|---|\n",
                "| Target ID | Parity | Windows Target | Open Gaps |\n|---|---|---|---|\n"
            ));
            for t in open {
                s.push_str(&format!("| `{}` | `{}` | {} | {} |\n", t.id, t.parity.as_str(), t.windows_target, t.missing_capabilities.join("; ")));
            }
            s
        }
    }
}

fn result_json(r: &CaseResult) -> Value {
    json!({
        "id": r.id, "target_id": r.target_id, "lane": r.lane, "status": r.status, "reason": r.reason,
        "iterations": r.iterations, "sample_count": r.iterations, "warmup": r.warmup,
        "percentiles_descriptive_only": r.percentiles_descriptive_only,
        "job_object_used": r.job_object_used,
        "wall_ms": { "min": r.wall_ms.min, "p50": r.wall_ms.p50, "p95": r.wall_ms.p95, "p99": r.wall_ms.p99, "max": r.wall_ms.max },
        "inner_ms": r.inner_ms,
        "cpu_user_ms": r.cpu_user_ms, "cpu_kernel_ms": r.cpu_kernel_ms,
        "peak_working_set_kib": r.peak_working_set_kib, "private_bytes_kib": r.private_bytes_kib, "page_faults": r.page_faults,
        "read_ops": r.read_ops, "write_ops": r.write_ops, "read_bytes": r.read_bytes, "write_bytes": r.write_bytes,
        "handles": r.handles, "gdi_objects": r.gdi_objects, "user_objects": r.user_objects,
        "tests_passed": r.tests_passed, "binary_bytes": r.binary_bytes,
        "fixture": r.fixture.as_ref().map(|f| json!({ "seed": f.seed, "count": f.count })),
        "budget_violations": r.budget_violations,
    })
}

pub fn render_run(host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool, fmt: Format) -> String {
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
        Format::Markdown => {
            let na = t!("н/д", "n/a");
            let opt_u = |v: Option<u64>| v.map_or_else(|| na.into(), |n| n.to_string());
            let opt_u32 = |v: Option<u32>| v.map_or_else(|| na.into(), |n| n.to_string());
            let mut s = String::from(t!(
                "| Кейс | Поток | Статус | p50 мс | Внутр. мс | Пик WS KiB | Дескрипторы | Тесты | Примечания |\n|---|---|---|---:|---|---:|---:|---:|---|\n",
                "| Case | Lane | Status | p50 ms | Inner ms | Peak WS KiB | Handles | Tests | Notes |\n|---|---|---|---:|---|---:|---:|---:|---|\n"
            ));
            for r in results {
                let inner = if r.inner_ms.is_empty() {
                    "-".into()
                } else {
                    r.inner_ms.iter().map(|(k, v)| format!("{k}={v:.2}")).collect::<Vec<_>>().join(", ")
                };
                s.push_str(&format!(
                    "| `{}` | `{}` | **{}** | {:.2} | {} | {} | {} | {} | {} |\n",
                    r.id, r.lane, r.status, r.wall_ms.p50, inner,
                    opt_u(r.peak_working_set_kib), opt_u32(r.handles), opt_u(r.tests_passed),
                    r.reason.as_deref().unwrap_or("")
                ));
            }
            s.push_str(&tf!("\nОграничения охвата: {}\n", "\nScope limits: {}\n", localized_scope_limits(allow_live_vm).join("; ")));
            s
        }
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
                    "notes": r.notes,
                })).collect::<Vec<_>>(),
            }),
            fmt,
        ),
        Format::Markdown => {
            let mut s = String::from(t!(
                "| Кейс | Статус | База p50 мс | Канд. p50 мс | Δ лат. % | База WS KiB | Канд. WS KiB | Δ ОЗУ % | Примечания |\n|---|---|---:|---:|---:|---:|---:|---:|---|\n",
                "| Case | Status | Base p50 ms | Cand p50 ms | Δ Lat % | Base WS KiB | Cand WS KiB | Δ RAM % | Notes |\n|---|---|---:|---:|---:|---:|---:|---:|---|\n"
            ));
            for r in rows {
                let fopt = |o: Option<f64>| o.map_or_else(|| "-".into(), |v| format!("{v:.2}"));
                let uopt = |o: Option<u64>| o.map_or_else(|| "-".into(), |v| v.to_string());
                s.push_str(&format!(
                    "| `{}` | **{}** | {} | {} | {} | {} | {} | {} | {} |\n",
                    r.id, r.status, fopt(r.baseline_p50_ms), fopt(r.candidate_p50_ms), fopt(r.latency_delta_pct),
                    uopt(r.baseline_ws_kib), uopt(r.candidate_ws_kib), fopt(r.ram_delta_pct), r.notes.join("; ")
                ));
            }
            s
        }
    }
}
