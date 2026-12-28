//! Native Win32 process execution, bounded output capture, controls, and live resource telemetry.
mod win32;

pub use win32::harness_cpu_ms;

use std::{
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{AssignProcessToJobObject, TerminateJobObject},
        Threading::{SetPriorityClass, SetProcessAffinityMask, WaitForSingleObject},
    },
};

#[cfg(test)]
const MAX_CAPTURE_BYTES: usize = 256 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL_MS: u32 = 15;

#[derive(Clone, Copy, Debug, Default)]
pub struct ExecControls {
    pub affinity_mask: Option<usize>,
    pub priority_class: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub job_object_used: bool,
    pub affinity_applied: bool,
    pub priority_applied: bool,
    pub output_drain_timed_out: bool,
    pub wall_ms: f64,
    pub cpu_user_ms: Option<f64>,
    pub cpu_kernel_ms: Option<f64>,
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
    pub stdout: String,
    pub stderr: String,
}

struct BoundedReader {
    buf: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<()>,
}

impl BoundedReader {
    fn drain(self, deadline: Instant) -> (String, bool) {
        let rem = deadline.saturating_duration_since(Instant::now());
        let timed_out = matches!(self.done.recv_timeout(rem), Err(mpsc::RecvTimeoutError::Timeout));
        let bytes = self.buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        (String::from_utf8_lossy(&bytes).into_owned(), timed_out)
    }
}

fn read_bounded(mut stream: impl Read + Send + 'static, max_bytes: usize) -> BoundedReader {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let buf_bg = Arc::clone(&buf);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut guard = buf_bg.lock().unwrap_or_else(|e| e.into_inner());
                    let room = max_bytes.saturating_sub(guard.len());
                    if room > 0 { guard.extend_from_slice(&chunk[..n.min(room)]); }
                }
            }
        }
        let _ = tx.send(());
    });
    BoundedReader { buf, done: rx }
}

#[cfg(test)]
pub fn run_once(program: &str, args: &[String], cwd: &Path, timeout_secs: u64, envs: &[(&str, String)]) -> io::Result<Sample> {
    run_once_controlled(program, args, cwd, timeout_secs, envs, MAX_CAPTURE_BYTES, ExecControls::default())
}

pub fn run_once_with_limit(
    program: &str, args: &[String], cwd: &Path, timeout_secs: u64, envs: &[(&str, String)], max_capture_bytes: usize,
) -> io::Result<Sample> {
    run_once_controlled(program, args, cwd, timeout_secs, envs, max_capture_bytes, ExecControls::default())
}

pub fn run_once_controlled(
    program: &str, args: &[String], cwd: &Path, timeout_secs: u64, envs: &[(&str, String)],
    max_capture_bytes: usize, controls: ExecControls,
) -> io::Result<Sample> {
    use std::os::windows::io::AsRawHandle;
    let job = win32::create_kill_job();
    let start = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in envs { cmd.env(k, v); }
    let mut child = cmd.spawn()?;
    let h = child.as_raw_handle() as HANDLE;
    let affinity_applied = controls.affinity_mask.is_some_and(|mask| {
        // SAFETY: `h` is a valid live child process handle owned by `child`.
        unsafe { SetProcessAffinityMask(h, mask) != 0 }
    });
    let priority_applied = controls.priority_class.is_some_and(|prio| {
        // SAFETY: `h` is a valid live child process handle owned by `child`.
        unsafe { SetPriorityClass(h, prio) != 0 }
    });
    let assigned = job.as_ref().is_some_and(|j| {
        // SAFETY: Both `j.0` and `h` are valid handles for the duration of this call.
        unsafe { AssignProcessToJobObject(j.0, h) != 0 }
    });
    let stdout_rx = child.stdout.take().map(|s| read_bounded(s, max_capture_bytes));
    let stderr_rx = child.stderr.take().map(|s| read_bounded(s, max_capture_bytes));

    let mut sample = Sample { job_object_used: assigned, affinity_applied, priority_applied, ..Default::default() };
    win32::sample_live(h, &mut sample);
    let deadline = Duration::from_secs(timeout_secs.max(1));
    let mut exited = false;
    while start.elapsed() < deadline {
        // SAFETY: `h` is the live process handle owned by `child`.
        let wait = unsafe { WaitForSingleObject(h, POLL_INTERVAL_MS) };
        if wait == WAIT_OBJECT_0 { exited = true; break; }
        win32::sample_live(h, &mut sample);
        if wait != WAIT_TIMEOUT { thread::sleep(Duration::from_millis(5)); }
    }
    if !exited {
        sample.timed_out = true;
        if assigned {
            if let Some(j) = &job {
                // SAFETY: Terminates the private Job Object tree on timeout.
                unsafe { TerminateJobObject(j.0, 124) };
            }
        } else {
            let _ = child.kill();
        }
    }
    win32::sample_final(h, assigned.then(|| job.as_ref().map(|j| j.0)).flatten(), &mut sample);
    let status = child.wait()?;
    sample.wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    sample.exit_code = status.code();
    // Terminate lingering descendants and close kill-on-close Job Object BEFORE draining pipes.
    if assigned {
        if let Some(j) = &job {
            // SAFETY: Direct child has exited; terminate remaining tree members before closing pipes.
            unsafe { TerminateJobObject(j.0, 0) };
        }
    }
    drop(job);
    let drain_deadline = Instant::now() + DRAIN_TIMEOUT;
    if let Some(rx) = stdout_rx {
        let (text, timed_out) = rx.drain(drain_deadline);
        sample.stdout = text;
        sample.output_drain_timed_out |= timed_out;
    }
    if let Some(rx) = stderr_rx {
        let (text, timed_out) = rx.drain(drain_deadline);
        sample.stderr = text;
        sample.output_drain_timed_out |= timed_out;
    }
    Ok(sample)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects live process sampling of handles, RAM, CPU cycles, pagefile, and stdout capture.
    // Detects sampling only after exit or dropped low-level execution counters.
    // Needs: PowerShell (`pwsh`). Breadcrumb: tools/winrust-bench/src/telemetry/mod.rs.
    #[test]
    fn run_once_samples_live_handles_memory_cycles_and_output() {
        let s = run_once(
            "pwsh",
            &["-NoProfile".into(), "-Command".into(), "Start-Sleep -Milliseconds 120; Write-Output 'probe-ok'".into()],
            Path::new("."),
            30,
            &[],
        ).expect("spawn pwsh");
        assert_eq!(s.exit_code, Some(0));
        assert!(!s.timed_out);
        assert!(s.stdout.contains("probe-ok"));
        assert!(s.wall_ms >= 100.0);
        assert!(s.peak_working_set_kib.is_some_and(|k| k > 0));
        assert!(s.peak_pagefile_kib.is_some_and(|k| k > 0));
        assert!(s.cpu_cycles.is_some_and(|c| c > 0), "expected cpu cycles > 0, got {:?}", s.cpu_cycles);
        assert!(s.handles.is_some_and(|h| h > 0), "expected live handle count > 0, got {:?}", s.handles);
        assert!(harness_cpu_ms().is_some());
    }

    // Protects run_once against hanging when a descendant inherits stdout and outlives the child.
    // Detects joining output readers before closing/terminating the child Job Object.
    // Needs: PowerShell (`pwsh`). Breadcrumb: tools/winrust-bench/src/telemetry/mod.rs.
    #[test]
    fn descendant_inheriting_stdout_does_not_hang_run_once() {
        let start = Instant::now();
        let s = run_once(
            "pwsh",
            &[
                "-NoProfile".into(),
                "-Command".into(),
                "Start-Process -NoNewWindow -FilePath pwsh -ArgumentList '-NoProfile','-Command','Start-Sleep -Seconds 15'; Write-Output 'parent-done'".into(),
            ],
            Path::new("."),
            10,
            &[],
        ).expect("spawn parent pwsh");
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(6), "run_once hung waiting on descendant pipe: {elapsed:?}");
        assert!(s.stdout.contains("parent-done"));
    }
}
