//! Host resource probe, tool availability, reproducibility metadata, and concurrency planner.
use crate::catalog::Lane;
use std::{
    collections::BTreeMap,
    env,
    path::Path,
    process::{Command, Stdio},
};
use winrust_common::storage::{MediaKind, cached_volume_profile, drive_letter_for_path};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

const PROBED_TOOLS: &[&str] = &[
    "samply",
    "cargo-nextest",
    "cargo-llvm-lines",
    "cargo-llvm-cov",
    "cargo-bloat",
    "hyperfine",
    "wpr",
    "llvm-size",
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

fn first_line(program: &str, args: &[&str], cwd: &Path) -> String {
    Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

pub fn probe_metadata(repo_root: &Path, harness_cpu_ms: Option<f64>, repro: ReproContext) -> RunMetadata {
    let rustc_bin = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sccache_active = env::var("RUSTC_WRAPPER").is_ok_and(|w| w.to_ascii_lowercase().contains("sccache"));
    RunMetadata {
        git_rev: first_line("git", &["rev-parse", "--short=12", "HEAD"], repo_root),
        rustc_version: first_line(&rustc_bin, &["-V"], repo_root),
        arch: env::consts::ARCH,
        sccache_active,
        harness_cpu_ms,
        repro,
    }
}

pub fn probe_host(repo_root: &Path) -> HostProfile {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (total_ram_mib, avail_ram_mib) = memory_mib();
    let windows_build = winrust_common::windows_build();
    let drive = drive_letter_for_path(repo_root);
    let media = match drive {
        Some(letter) => cached_volume_profile(letter).media,
        None => MediaKind::UnknownConservative,
    };
    let media_workers = media.recommended_workers(cpus);
    HostProfile {
        cpus,
        total_ram_mib,
        avail_ram_mib,
        windows_build,
        drive,
        media_kind: media_label(media).to_owned(),
        media_workers,
        tools: probe_tools(),
    }
}

/// Computes safe worker concurrency for a lane from host resources.
/// Exclusive lanes (`bench`, `differential`, `e2e-isolated`, `e2e-vm`) always return 1.
pub fn plan_concurrency(host: &HostProfile, lane: Lane, max_jobs: Option<usize>) -> usize {
    if lane.is_exclusive() { return 1; }
    let ram_gib = (host.avail_ram_mib / 1024) as usize;
    let ram_cap = (ram_gib / 2).max(1);
    let base = host.cpus.max(1).min(ram_cap).min(host.media_workers.max(1));
    match max_jobs {
        Some(cap) => base.min(cap.max(1)),
        None => base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(cpus: usize, avail_ram_mib: u64, media_workers: usize) -> HostProfile {
        HostProfile {
            cpus,
            total_ram_mib: 32 * 1024,
            avail_ram_mib,
            windows_build: 26200,
            drive: Some('T'),
            media_kind: "nvme".into(),
            media_workers,
            tools: BTreeMap::new(),
        }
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

    // Protects PATH tool detection against false positives on nonexistent binaries.
    // Detects returning true unconditionally when probing profiler tools.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/resources.rs.
    #[test]
    fn find_tool_in_path_distinguishes_present_and_absent_tools() {
        assert!(!find_tool_in_path("winrust-definitely-nonexistent-profiler-xyz"));
        assert!(find_tool_in_path("cmd"));
    }
}
