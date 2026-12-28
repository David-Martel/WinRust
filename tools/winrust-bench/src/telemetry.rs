//! Native Win32 process execution, bounded output capture, and live resource telemetry.
use std::{
    ffi::c_void,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    ptr,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
        },
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{
            GetCurrentProcess, GetProcessHandleCount, GetProcessIoCounters, GetProcessTimes,
            IO_COUNTERS, WaitForSingleObject,
        },
    },
};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetGuiResources(hprocess: HANDLE, uiflags: u32) -> u32;
}

const GR_GDIOBJECTS: u32 = 0;
const GR_USEROBJECTS: u32 = 1;
const MAX_CAPTURE_BYTES: usize = 256 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL_MS: u32 = 15;

struct OwnedHandle(HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: OwnedHandle exclusively owns the handle returned by CreateJobObjectW.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub job_object_used: bool,
    pub output_drain_timed_out: bool,
    pub wall_ms: f64,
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
    pub stdout: String,
    pub stderr: String,
}

fn filetime_ms(ft: FILETIME) -> f64 {
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    ticks as f64 / 10_000.0
}

/// Returns total CPU time (user + kernel) consumed by the harness process itself, if readable.
pub fn harness_cpu_ms() -> Option<f64> {
    let mut c = FILETIME::default();
    let mut e = FILETIME::default();
    let mut k = FILETIME::default();
    let mut u = FILETIME::default();
    // SAFETY: GetCurrentProcess returns a valid pseudo-handle requiring no cleanup.
    let ok = unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) };
    (ok != 0).then(|| filetime_ms(k) + filetime_ms(u))
}

fn create_kill_job() -> Option<OwnedHandle> {
    // SAFETY: Null security attributes and name create a private anonymous Job Object.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() {
        return None;
    }
    let job = OwnedHandle(raw);
    let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `info` matches the class size and `job.0` is a valid Job Object handle.
    let ok = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast::<c_void>(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    (ok != 0).then_some(job)
}

fn bump_max<T: Ord + Copy>(slot: &mut Option<T>, val: T) {
    *slot = Some(slot.map_or(val, |prev| prev.max(val)));
}

fn sample_live(h: HANDLE, sample: &mut Sample) {
    let mut mem = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `cb` matches struct size and `h` is a live process handle.
    if unsafe { GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) } != 0 {
        bump_max(&mut sample.peak_working_set_kib, mem.PeakWorkingSetSize as u64 / 1024);
        bump_max(&mut sample.private_bytes_kib, mem.PrivateUsage as u64 / 1024);
        bump_max(&mut sample.page_faults, mem.PageFaultCount);
    }
    let mut handles = 0u32;
    // SAFETY: `h` is a live process handle and `handles` is writable.
    if unsafe { GetProcessHandleCount(h, &mut handles) } != 0 && handles > 0 {
        bump_max(&mut sample.handles, handles);
    }
    // SAFETY: `h` is a live process handle; GUI counts are sampled only while alive.
    let gdi = unsafe { GetGuiResources(h, GR_GDIOBJECTS) };
    let user = unsafe { GetGuiResources(h, GR_USEROBJECTS) };
    bump_max(&mut sample.gdi_objects, gdi);
    bump_max(&mut sample.user_objects, user);
}

fn sample_final(h: HANDLE, job: Option<HANDLE>, sample: &mut Sample) {
    let mut c = FILETIME::default();
    let mut e = FILETIME::default();
    let mut k = FILETIME::default();
    let mut u = FILETIME::default();
    // SAFETY: `h` is a valid process handle owned by `Child`.
    if unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0 {
        sample.cpu_kernel_ms = Some(filetime_ms(k));
        sample.cpu_user_ms = Some(filetime_ms(u));
    }
    let mut mem = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `cb` matches struct size and `h` is valid.
    if unsafe { GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) } != 0 {
        bump_max(&mut sample.peak_working_set_kib, mem.PeakWorkingSetSize as u64 / 1024);
        bump_max(&mut sample.page_faults, mem.PageFaultCount);
    }
    let mut io_c = IO_COUNTERS::default();
    // SAFETY: `h` is valid and `io_c` is initialized.
    if unsafe { GetProcessIoCounters(h, &mut io_c) } != 0 {
        sample.read_ops = Some(io_c.ReadOperationCount);
        sample.write_ops = Some(io_c.WriteOperationCount);
        sample.read_bytes = Some(io_c.ReadTransferCount);
        sample.write_bytes = Some(io_c.WriteTransferCount);
    }
    if let Some(j) = job {
        let mut basic = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: `j` is a valid Job Object handle and `basic` matches class size.
        if unsafe {
            QueryInformationJobObject(
                j,
                JobObjectBasicAccountingInformation,
                (&raw mut basic).cast::<c_void>(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                ptr::null_mut(),
            )
        } != 0
        {
            sample.cpu_user_ms = Some((basic.TotalUserTime as f64) / 10_000.0);
            sample.cpu_kernel_ms = Some((basic.TotalKernelTime as f64) / 10_000.0);
            bump_max(&mut sample.page_faults, basic.TotalPageFaultCount);
        }
    }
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
                    if room > 0 {
                        guard.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
            }
        }
        let _ = tx.send(());
    });
    BoundedReader { buf, done: rx }
}

pub fn run_once(program: &str, args: &[String], cwd: &Path, timeout_secs: u64, envs: &[(&str, String)]) -> io::Result<Sample> {
    run_once_with_limit(program, args, cwd, timeout_secs, envs, MAX_CAPTURE_BYTES)
}

pub fn run_once_with_limit(
    program: &str,
    args: &[String],
    cwd: &Path,
    timeout_secs: u64,
    envs: &[(&str, String)],
    max_capture_bytes: usize,
) -> io::Result<Sample> {
    use std::os::windows::io::AsRawHandle;
    let job = create_kill_job();
    let start = Instant::now();
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn()?;
    let h = child.as_raw_handle() as HANDLE;
    let assigned = job.as_ref().is_some_and(|j| {
        // SAFETY: Both `j.0` and `h` are valid handles for the duration of this call.
        unsafe { AssignProcessToJobObject(j.0, h) != 0 }
    });
    let stdout_rx = child.stdout.take().map(|s| read_bounded(s, max_capture_bytes));
    let stderr_rx = child.stderr.take().map(|s| read_bounded(s, max_capture_bytes));

    let mut sample = Sample { job_object_used: assigned, ..Default::default() };
    sample_live(h, &mut sample);
    let deadline = Duration::from_secs(timeout_secs.max(1));
    let mut exited = false;
    while start.elapsed() < deadline {
        // SAFETY: `h` is the live process handle owned by `child`.
        let wait = unsafe { WaitForSingleObject(h, POLL_INTERVAL_MS) };
        if wait == WAIT_OBJECT_0 {
            exited = true;
            break;
        }
        sample_live(h, &mut sample);
        if wait != WAIT_TIMEOUT {
            thread::sleep(Duration::from_millis(5));
        }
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
    sample_final(h, assigned.then(|| job.as_ref().map(|j| j.0)).flatten(), &mut sample);
    let status = child.wait()?;
    sample.wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    sample.exit_code = status.code();
    // Terminate any lingering descendants and close the kill-on-close Job Object BEFORE draining
    // stdio readers so an inherited pipe cannot block EOF past child exit.
    if assigned {
        if let Some(j) = &job {
            // SAFETY: Direct child has already exited; terminate remaining tree members before closing pipes.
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

    // Protects live process sampling of handles, RAM, and stdout capture on a known child.
    // Detects sampling only after exit (which loses volatile handle counts) or dropped output.
    // Needs: PowerShell (`pwsh`) or test binary. Breadcrumb: tools/winrust-bench/src/telemetry.rs.
    #[test]
    fn run_once_samples_live_handles_memory_and_captures_output() {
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
        assert!(s.handles.is_some_and(|h| h > 0), "expected live handle count > 0, got {:?}", s.handles);
        assert!(harness_cpu_ms().is_some());
    }

    // Protects run_once against hanging when a descendant inherits stdout and outlives the child.
    // Detects joining output readers before closing/terminating the child Job Object.
    // Needs: PowerShell (`pwsh`). Breadcrumb: tools/winrust-bench/src/telemetry.rs.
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
