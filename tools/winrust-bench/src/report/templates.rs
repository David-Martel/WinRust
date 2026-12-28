//! Standardized localized Markdown and LLM templates for `winrust.harness.v1`.
use super::localized_scope_limits;
use crate::{
    catalog::{CaseEntry, TargetEntry},
    compare::CompareRow,
    resources::{HostProfile, RunMetadata, plan_concurrency},
    runner::CaseResult,
};

fn fmt_opt_u64(v: Option<u64>) -> String {
    v.map_or_else(|| t!("н/д", "n/a").into(), |n| n.to_string())
}

fn fmt_opt_u32(v: Option<u32>) -> String {
    v.map_or_else(|| t!("н/д", "n/a").into(), |n| n.to_string())
}

fn fmt_inner(r: &CaseResult) -> String {
    if r.inner_ms.is_empty() {
        "-".into()
    } else {
        r.inner_ms.iter().map(|(k, v)| format!("{k}={v:.2}")).collect::<Vec<_>>().join(", ")
    }
}

pub(super) fn render_doctor_md(host: &HostProfile, meta: &RunMetadata) -> String {
    let tools_line = host.tools.iter()
        .map(|(k, v)| format!("`{k}`={}", if *v { "ok" } else { "missing" }))
        .collect::<Vec<_>>()
        .join(", ");
    let sccache_line = meta.sccache_stats.as_ref().map_or_else(
        || format!("{}", meta.sccache_active),
        |s| format!("{} (v={}, hits={}, misses={}, errors={})",
            meta.sccache_active,
            s.version.as_deref().unwrap_or("?"),
            fmt_opt_u64(s.cache_hits), fmt_opt_u64(s.cache_misses), fmt_opt_u64(s.cache_errors)),
    );
    tf!(
        "## Профиль хоста\n\n| Метрика | Значение |\n|---|---|\n| Логические ЦП | {} |\n| ОЗУ (доступно / всего) | {} / {} MiB |\n| Сборка Windows | {} |\n| Диск репозитория | {} ({}) |\n| Лимит воркеров диска | {} |\n| Ревизия Git | `{}` |\n| Rustc | `{}` ({}) |\n| sccache активен | {} |\n| Инструменты | {} |\n",
        "## Host Profile\n\n| Metric | Value |\n|---|---|\n| Logical CPUs | {} |\n| RAM (avail / total) | {} / {} MiB |\n| Windows build | {} |\n| Checkout drive | {} ({}) |\n| Media worker cap | {} |\n| Git rev | `{}` |\n| Rustc | `{}` ({}) |\n| sccache active | {} |\n| Tools | {} |\n",
        host.cpus, host.avail_ram_mib, host.total_ram_mib, host.windows_build,
        host.drive.map_or_else(|| t!("неизвестно", "unknown").into(), |c| format!("{c}:")),
        host.media_kind, host.media_workers, meta.git_rev, meta.rustc_version, meta.arch, sccache_line, tools_line
    )
}

pub(super) fn render_list_md(cases: &[&CaseEntry]) -> String {
    let mut s = String::from(t!(
        "| Кейс | Цель | Поток | Уровень | Пресборка | ВМ | Описание |\n|---|---|---|---|---|---|---|\n",
        "| Case | Target | Lane | Tier | Prebuild | VM | Description |\n|---|---|---|---|---|---|---|\n"
    ));
    let (yes, no) = (t!("да", "yes"), t!("нет", "no"));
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

pub(super) fn render_plan_md(host: &HostProfile, cases: &[&CaseEntry], max_jobs: Option<usize>) -> String {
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

pub(super) fn render_gaps_md(open: &[&TargetEntry]) -> String {
    let mut s = String::from(t!(
        "| ID цели | Паритет | Цель Windows | Открытые пробелы |\n|---|---|---|---|\n",
        "| Target ID | Parity | Windows Target | Open Gaps |\n|---|---|---|---|\n"
    ));
    for tgt in open {
        s.push_str(&format!("| `{}` | `{}` | {} | {} |\n", tgt.id, tgt.parity.as_str(), tgt.windows_target, tgt.missing_capabilities.join("; ")));
    }
    s
}

pub(super) fn render_run_standard(results: &[CaseResult], allow_live_vm: bool) -> String {
    let mut s = String::from(t!(
        "| Кейс | Поток | Статус | p50 мс | Внутр. мс | Пик WS KiB | Дескрипторы | Тесты | Примечания |\n|---|---|---|---:|---|---:|---:|---:|---|\n",
        "| Case | Lane | Status | p50 ms | Inner ms | Peak WS KiB | Handles | Tests | Notes |\n|---|---|---|---:|---|---:|---:|---:|---|\n"
    ));
    for r in results {
        s.push_str(&format!(
            "| `{}` | `{}` | **{}** | {:.2} | {} | {} | {} | {} | {} |\n",
            r.id, r.lane, r.status, r.wall_ms.p50, fmt_inner(r),
            fmt_opt_u64(r.peak_working_set_kib), fmt_opt_u32(r.handles), fmt_opt_u64(r.tests_passed),
            r.reason.as_deref().unwrap_or("")
        ));
    }
    s.push_str(&tf!("\nОграничения охвата: {}\n", "\nScope limits: {}\n", localized_scope_limits(allow_live_vm).join("; ")));
    s
}

pub(super) fn render_run_compact_llm(host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool) -> String {
    let pass = results.iter().filter(|r| r.status == "PASS").count();
    let fail = results.iter().filter(|r| matches!(r.status, "FAIL" | "REGRESSION")).count();
    let skip = results.len() - pass - fail;
    let mut s = tf!(
        "PROVENANCE: rev={} rustc=\"{}\" os_build={} cpus={} media={} iter={} warmup={} profile={} runner={}\nVERDICT: pass={} fail={} skip={}\n",
        "PROVENANCE: rev={} rustc=\"{}\" os_build={} cpus={} media={} iter={} warmup={} profile={} runner={}\nVERDICT: pass={} fail={} skip={}\n",
        meta.git_rev, meta.rustc_version, host.windows_build, host.cpus, host.media_kind,
        meta.repro.iterations, meta.repro.warmup, meta.repro.profile_mode, meta.repro.runner_mode, pass, fail, skip
    );
    s.push_str("| id | status | p50_ms | iqr_ms | cv% | cpu% | cycles | ws_kib | handles | text_b | inner_ms | flags |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|---|\n");
    for r in results {
        let text_b = r.pe_sections.as_ref().and_then(|m| m.get(".text")).copied();
        let cpu_p = r.cpu_utilization_pct.map_or_else(|| "-".into(), |v| format!("{v:.1}"));
        let mut flags = Vec::new();
        if r.wall_ms.high_variance { flags.push("HIGH_VAR"); }
        if r.percentiles_descriptive_only { flags.push("LOW_N"); }
        if r.output_drain_timed_out { flags.push("DRAIN_TIMEOUT"); }
        s.push_str(&format!(
            "| `{}` | {} | {:.2} | {:.2} | {:.1} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.id, r.status, r.wall_ms.p50, r.wall_ms.iqr, r.wall_ms.cv_pct, cpu_p,
            fmt_opt_u64(r.cpu_cycles), fmt_opt_u64(r.peak_working_set_kib), fmt_opt_u32(r.handles),
            fmt_opt_u64(text_b), fmt_inner(r), flags.join(",")
        ));
    }
    for r in results {
        if let Some(p) = r.profile.as_ref() {
            s.push_str(&format!("PROFILE `{}` mode={} status={}", r.id, p.mode, p.status));
            if let Some(l) = p.total_lines { s.push_str(&format!(" total_lines={l}")); }
            if let Some(c) = p.total_copies { s.push_str(&format!(" total_copies={c}")); }
            if let Some(tb) = p.text_bytes { s.push_str(&format!(" text_bytes={tb}")); }
            if let Some(lp) = p.coverage_line_pct { s.push_str(&format!(" line_cov={lp:.2}%")); }
            if let Some(med) = p.median_ms { s.push_str(&format!(" hf_median_ms={med:.2}")); }
            if let Some(sd) = p.stddev_ms { s.push_str(&format!(" hf_stddev_ms={sd:.2}")); }
            if let Some(pr) = p.pruned_target_dir { s.push_str(&format!(" pruned_target={pr}")); }
            if let Some(sz) = p.artifact_size_bytes { s.push_str(&format!(" artifact_bytes={sz}")); }
            if let Some(msg) = p.message.as_deref() { s.push_str(&format!(" msg=\"{msg}\"")); }
            s.push('\n');
            for h in p.hotspots.iter().take(5) {
                s.push_str(&format!("  HOTSPOT {} {} ({})\n", h.value, h.name, h.unit));
            }
        }
    }
    s.push_str(&format!("SCOPE_LIMITS: {}\n", localized_scope_limits(allow_live_vm).join("; ")));
    s
}

pub(super) fn render_run_pr_summary(host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool) -> String {
    let pass = results.iter().filter(|r| r.status == "PASS").count();
    let fail = results.iter().filter(|r| matches!(r.status, "FAIL" | "REGRESSION")).count();
    let mut s = tf!(
        "### Сводка прогона `winrust-bench` ({} PASS, {} FAIL/REGRESSION)\n\n",
        "### `winrust-bench` Run Summary ({} PASS, {} FAIL/REGRESSION)\n\n",
        pass, fail
    );
    s.push_str(&render_run_standard(results, allow_live_vm));
    s.push_str(&tf!(
        "\n<details>\n<summary>Воспроизводимость и метаданные</summary>\n\n- Git: `{}` | Rustc: `{}` | Windows build: `{}`\n- CPUs: `{}` | Media: `{}` | Profile: `{}` | Runner: `{}` | Iter: `{}` | Warmup: `{}` | Cooldown: `{} ms`\n",
        "\n<details>\n<summary>Reproducibility & Provenance</summary>\n\n- Git: `{}` | Rustc: `{}` | Windows build: `{}`\n- CPUs: `{}` | Media: `{}` | Profile: `{}` | Runner: `{}` | Iter: `{}` | Warmup: `{}` | Cooldown: `{} ms`\n",
        meta.git_rev, meta.rustc_version, host.windows_build, host.cpus, host.media_kind,
        meta.repro.profile_mode, meta.repro.runner_mode, meta.repro.iterations, meta.repro.warmup, meta.repro.cooldown_ms
    ));
    if let Some(sha) = meta.repro.catalog_sha256.as_deref() {
        s.push_str(&format!("- Catalog SHA-256: `{sha}`\n"));
    }
    for r in results {
        if let Some(secs) = r.pe_sections.as_ref() {
            let line = secs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ");
            s.push_str(&format!("- PE `{}`: {line}\n", r.id));
        }
        if let Some(p) = r.profile.as_ref() {
            s.push_str(&format!("- Profiler `{}` (`{}`): **{}** {}\n", r.id, p.mode, p.status, p.message.as_deref().unwrap_or("")));
        }
    }
    s.push_str("</details>\n");
    s
}

pub(super) fn render_run_detailed(host: &HostProfile, meta: &RunMetadata, results: &[CaseResult], allow_live_vm: bool) -> String {
    let mut s = render_doctor_md(host, meta);
    s.push('\n');
    for r in results {
        s.push_str(&format!("### `{}` (`{}`) — **{}**\n\n", r.id, r.lane, r.status));
        s.push_str(&tf!(
            "- Задержка (мс): min={:.2}, p25={:.2}, p50={:.2}, p75={:.2}, p95={:.2}, p99={:.2}, max={:.2}, mean={:.2}, stddev={:.2}, iqr={:.2}, cv={:.1}%, outliers={}, high_variance={}\n",
            "- Latency (ms): min={:.2}, p25={:.2}, p50={:.2}, p75={:.2}, p95={:.2}, p99={:.2}, max={:.2}, mean={:.2}, stddev={:.2}, iqr={:.2}, cv={:.1}%, outliers={}, high_variance={}\n",
            r.wall_ms.min, r.wall_ms.p25, r.wall_ms.p50, r.wall_ms.p75, r.wall_ms.p95, r.wall_ms.p99, r.wall_ms.max,
            r.wall_ms.mean, r.wall_ms.stddev, r.wall_ms.iqr, r.wall_ms.cv_pct, r.wall_ms.outlier_count, r.wall_ms.high_variance
        ));
        s.push_str(&tf!(
            "- ЦП/Память: cycles={}, procs={}, peak_ws_kib={}, peak_pagefile_kib={}, private_kib={}, page_faults={}\n",
            "- CPU/Memory: cycles={}, procs={}, peak_ws_kib={}, peak_pagefile_kib={}, private_kib={}, page_faults={}\n",
            fmt_opt_u64(r.cpu_cycles), fmt_opt_u32(r.total_processes), fmt_opt_u64(r.peak_working_set_kib),
            fmt_opt_u64(r.peak_pagefile_kib), fmt_opt_u64(r.private_bytes_kib), fmt_opt_u32(r.page_faults)
        ));
        s.push_str(&tf!(
            "- Ввод-вывод и объекты: read_ops={}, write_ops={}, read_bytes={}, write_bytes={}, handles={}, gdi={}, user={}\n",
            "- I/O & Objects: read_ops={}, write_ops={}, read_bytes={}, write_bytes={}, handles={}, gdi={}, user={}\n",
            fmt_opt_u64(r.read_ops), fmt_opt_u64(r.write_ops), fmt_opt_u64(r.read_bytes), fmt_opt_u64(r.write_bytes),
            fmt_opt_u32(r.handles), fmt_opt_u32(r.gdi_objects), fmt_opt_u32(r.user_objects)
        ));
        if let Some(secs) = r.pe_sections.as_ref() {
            let line = secs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ");
            s.push_str(&tf!("- Секции PE: {}\n", "- PE sections: {}\n", line));
        }
        if let Some(p) = r.profile.as_ref() {
            s.push_str(&tf!("- Профилировщик (`{}`): {} {}\n", "- Profiler (`{}`): {} {}\n", p.mode, p.status, p.message.as_deref().unwrap_or("")));
            for h in p.hotspots.iter().take(10) {
                s.push_str(&format!("  - `{}`: {} ({})\n", h.name, h.value, h.unit));
            }
        }
        s.push('\n');
    }
    s.push_str(&tf!("Ограничения охвата: {}\n", "Scope limits: {}\n", localized_scope_limits(allow_live_vm).join("; ")));
    s
}

pub(super) fn render_compare_md(rows: &[CompareRow]) -> String {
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
