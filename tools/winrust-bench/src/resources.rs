//! Host resource probe, tool availability, sccache stats, reproducibility metadata, and concurrency planner.
use crate::{catalog::Lane, telemetry};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    path::Path,
    process::{Command, Stdio},
};
use winrust_common::storage::{MediaKind, cached_volume_profile, drive_letter_for_path};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const PROBED_TOOLS: &[&str] = &[
    "samply", "cargo-nextest", "cargo-llvm-lines", "cargo-llvm-cov", "cargo-bloat",
    "cargo-flamegraph", "cargo-audit", "cargo-deny", "cargo-asm", "cargo-machete",
    "cargo-geiger", "cargo-udeps", "cargo-semver-checks", "hyperfine", "wpr", "xperf", "llvm-size",
];

#[derive(Clone, Debug)]
pub struct HostProfile {
    pub cpus: usize,
    pub total_ram_mib: u64,
    pub avail_ram_mib: u64,
    pub windows_build: u32,
    pub drive: Option<char>,
    pub media_kind: String,
    pub media_workers: usize,
    pub tools: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SccacheStats {
    pub version: Option<String>,
    pub cache_location: Option<String>,
    pub compile_requests: Option<u64>,
    pub cache_hits: Option<u64>,
    pub cache_misses: Option<u64>,
    pub cache_errors: Option<u64>,
    pub hit_rate_pct: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct ReproContext {
    pub catalog_sha256: Option<String>,
    pub cargo_build_jobs: Option<usize>,
    pub affinity_mask: Option<usize>,
    pub priority: String,
    pub cooldown_ms: u64,
    pub profile_mode: String,
    pub runner_mode: String,
    pub iterations: usize,
    pub warmup: usize,
    pub redact_paths: bool,
}

#[derive(Clone, Debug)]
pub struct RunMetadata {
    pub git_rev: String,
    pub rustc_version: String,
    pub arch: &'static str,
    pub sccache_active: bool,
    pub sccache_stats: Option<SccacheStats>,
    pub harness_cpu_ms: Option<f64>,
    pub repro: ReproContext,
}

fn memory_mib() -> (u64, u64) {
    let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: `dwLength` is initialized to the exact struct size as required by GlobalMemoryStatusEx.
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) };
    if ok == 0 { return (0, 0); }
    (mem.ullTotalPhys / (1024 * 1024), mem.ullAvailPhys / (1024 * 1024))
}

fn media_label(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Nvme => "nvme",
        MediaKind::Ssd => "ssd",
        MediaKind::Hdd => "hdd",
        MediaKind::UnknownConservative => "unknown-conservative",
        MediaKind::Slow => "slow",
    }
}

/// Checks whether `<tool>.exe` (or `<tool>`) exists in any directory on `PATH` without spawning a shell.
pub fn find_tool_in_path(tool: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else { return false };
    let exe_name = if tool.ends_with(".exe") { tool.to_owned() } else { format!("{tool}.exe") };
    env::split_paths(&path_var).any(|dir| dir.join(&exe_name).is_file() || dir.join(tool).is_file())
}

fn probe_tools() -> BTreeMap<String, bool> {
    PROBED_TOOLS.iter().map(|&t| (t.to_owned(), find_tool_in_path(t))).collect()
}

pub(crate) fn parse_sccache_stats(raw: &str) -> Option<SccacheStats> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let sum_counts = |ptr: &str| -> Option<u64> {
        let obj = v.pointer(ptr)?.as_object()?;
        obj.values().try_fold(0_u64, |sum, count| sum.checked_add(count.as_u64()?))
    };
    let cache_hits = sum_counts("/stats/cache_hits/counts");
    let cache_misses = sum_counts("/stats/cache_misses/counts");
    let hit_rate_pct = cache_hits.zip(cache_misses).and_then(|(hits, misses)| {
        let total = hits.checked_add(misses)?;
        (total != 0).then(|| (1000.0 * hits as f64 / total as f64).round() / 10.0)
    });
    Some(SccacheStats {
        version: v.get("version").and_then(Value::as_str).map(str::to_owned),
        cache_location: v.get("cache_location").and_then(Value::as_str).map(str::to_owned),
        compile_requests: v.pointer("/stats/compile_requests").and_then(Value::as_u64),
        cache_hits,
        cache_misses,
        cache_errors: sum_counts("/stats/cache_errors/counts"),
        hit_rate_pct,
    })
}

fn probe_sccache_stats(cwd: &Path) -> Option<SccacheStats> {
    if !find_tool_in_path("sccache") { return None; }
    let args = vec!["--show-stats".into(), "--stats-format".into(), "json".into()];
    let sample = telemetry::run_once_with_limit("sccache", &args, cwd, 5, &[], 256 * 1024).ok()?;
    (sample.exit_code == Some(0)).then(|| parse_sccache_stats(&sample.stdout)).flatten()
}

fn first_line(program: &str, args: &[&str], cwd: &Path) -> String {
    Command::new(program).args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
        .output().ok().filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_owned())
        .filter(|s| !s.is_empty()).unwrap_or_else(|| "unknown".into())
}

pub fn probe_metadata(repo_root: &Path, harness_cpu_ms: Option<f64>, repro: ReproContext) -> RunMetadata {
    let rustc_bin = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sccache_active = env::var("RUSTC_WRAPPER").is_ok_and(|w| w.to_ascii_lowercase().contains("sccache"));
    let sccache_stats = probe_sccache_stats(repo_root);
    RunMetadata {
        git_rev: first_line("git", &["rev-parse", "--short=12", "HEAD"], repo_root),
        rustc_version: first_line(&rustc_bin, &["-V"], repo_root),
        arch: env::consts::ARCH,
        sccache_active,
        sccache_stats,
        harness_cpu_ms,
        repro,
    }
}

pub fn probe_host(repo_root: &Path) -> HostProfile {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (total_ram_mib, avail_ram_mib) = memory_mib();
    let windows_build = winrust_common::windows_build();
    let drive = drive_letter_for_path(repo_root);
    let media = match drive { Some(letter) => cached_volume_profile(letter).media, None => MediaKind::UnknownConservative };
    let media_workers = media.recommended_workers(cpus);
    HostProfile { cpus, total_ram_mib, avail_ram_mib, windows_build, drive, media_kind: media_label(media).to_owned(), media_workers, tools: probe_tools() }
}

/// Computes safe worker concurrency for a lane from host resources.
/// Exclusive lanes (`bench`, `differential`, `e2e-isolated`, `e2e-vm`) always return 1.
pub fn plan_concurrency(host: &HostProfile, lane: Lane, max_jobs: Option<usize>) -> usize {
    if lane.is_exclusive() { return 1; }
    let ram_gib = (host.avail_ram_mib / 1024) as usize;
    let ram_cap = (ram_gib / 2).max(1);
    let base = host.cpus.max(1).min(ram_cap).min(host.media_workers.max(1));
    match max_jobs { Some(cap) => base.min(cap.max(1)), None => base }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(cpus: usize, avail_ram_mib: u64, media_workers: usize) -> HostProfile {
        HostProfile { cpus, total_ram_mib: 32 * 1024, avail_ram_mib, windows_build: 26200, drive: Some('T'), media_kind: "nvme".into(), media_workers, tools: BTreeMap::new() }
    }

    // Protects exclusive lanes from parallel contention and caps parallel lanes by RAM/media/CPU.
    // Detects running benchmarks concurrently or saturating low-RAM/HDD machines.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/resources.rs.
    #[test]
    fn concurrency_respects_exclusive_lanes_ram_media_and_user_cap() {
        let fast = host(16, 24 * 1024, 8);
        assert_eq!(plan_concurrency(&fast, Lane::Unit, None), 8);
        assert_eq!(plan_concurrency(&fast, Lane::Functional, Some(3)), 3);
        assert_eq!(plan_concurrency(&fast, Lane::Bench, Some(8)), 1);
        assert_eq!(plan_concurrency(&fast, Lane::Differential, None), 1);
        assert_eq!(plan_concurrency(&fast, Lane::E2eIsolated, None), 1);
        assert_eq!(plan_concurrency(&fast, Lane::E2eVm, None), 1);
        assert_eq!(plan_concurrency(&host(16, 3 * 1024, 8), Lane::Unit, None), 1);
        assert_eq!(plan_concurrency(&host(16, 24 * 1024, 1), Lane::Unit, None), 1);
    }

    // Protects PATH tool detection and sccache JSON stats extraction.
    // Detects false positives on absent binaries or broken sccache count summing.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/resources.rs.
    #[test]
    fn finds_tools_and_parses_sccache_stats_json() {
        assert!(!find_tool_in_path("winrust-definitely-nonexistent-profiler-xyz"));
        assert!(find_tool_in_path("cmd"));
        let raw = r#"{"version":"0.22.0","cache_location":"Multi-level (2 levels)","stats":{"compile_requests":12,"cache_hits":{"counts":{"Rust":7,"C":2}},"cache_misses":{"counts":{"Rust":3}},"cache_errors":{"counts":{}}}}"#;
        let s = parse_sccache_stats(raw).expect("sccache stats");
        assert_eq!(s.version.as_deref(), Some("0.22.0"));
        assert_eq!(s.compile_requests, Some(12));
        assert_eq!(s.cache_hits, Some(9));
        assert_eq!(s.cache_misses, Some(3));
        assert_eq!(s.cache_errors, Some(0));
        assert_eq!(s.hit_rate_pct, Some(75.0));

        let empty = r#"{"version":"0.22.0","stats":{"compile_requests":0,"cache_hits":{"counts":{}},"cache_misses":{"counts":{}},"cache_errors":{"counts":{}}}}"#;
        let es = parse_sccache_stats(empty).expect("empty sccache stats");
        assert_eq!(es.hit_rate_pct, None);
    }

    // parse_sccache_stats must retain valid fields without reporting a partial success rate.
    // Synthetic server JSON covers malformed language totals without a running cache.
    #[test]
    fn cache_counters_require_every_language() -> Result<(), &'static str> {
        for invalid in [serde_json::json!("3"), serde_json::json!(-1), Value::Null] {
            let raw = serde_json::json!({"stats": {
                "cache_hits": {"counts": {"Rust": 2, "C": invalid}},
                "cache_misses": {"counts": {"Rust": 1}}
            }});
            let s = parse_sccache_stats(&raw.to_string()).ok_or("valid stats object")?;
            assert_eq!((s.cache_hits, s.cache_misses, s.hit_rate_pct), (None, Some(1), None));
        }
        Ok(())
    }

    // Exercise both arithmetic boundaries in parse_sccache_stats and a rounding control.
    // Each tuple is an independent server snapshot, with no compiler or network needed.
    #[test]
    fn cache_counters_check_totals_before_division() -> Result<(), &'static str> {
        for (rust, c, hits, rate) in [
            (1, 1, Some(2), Some(66.7)),
            (u64::MAX, 0, Some(u64::MAX), None),
            (u64::MAX, 1, None, None),
        ] {
            let raw = serde_json::json!({"stats": {
                "cache_hits": {"counts": {"Rust": rust, "C": c}},
                "cache_misses": {"counts": {"Rust": 1}}
            }});
            let s = parse_sccache_stats(&raw.to_string()).ok_or("valid stats object")?;
            assert_eq!((s.cache_hits, s.hit_rate_pct), (hits, rate));
        }
        Ok(())
    }
}
