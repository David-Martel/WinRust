//! Win32 Job Object, live handle/GUI/memory, cycle time, and I/O counter helpers.
use super::Sample;
use std::{ffi::c_void, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE},
    System::{
        JobObjects::{
            CreateJobObjectW, JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JobObjectBasicAndIoAccountingInformation, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject,
        },
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::{GetCurrentProcess, GetProcessHandleCount, GetProcessIoCounters, GetProcessTimes, IO_COUNTERS},
    },
};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetGuiResources(hprocess: HANDLE, uiflags: u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryProcessCycleTime(process_handle: HANDLE, cycle_time: *mut u64) -> i32;
}

const GR_GDIOBJECTS: u32 = 0;
const GR_USEROBJECTS: u32 = 1;

pub(super) struct OwnedHandle(pub(super) HANDLE);
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: OwnedHandle exclusively owns the handle returned by CreateJobObjectW.
            unsafe { CloseHandle(self.0) };
        }
    }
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

pub(super) fn create_kill_job() -> Option<OwnedHandle> {
    // SAFETY: Null security attributes and name create a private anonymous Job Object.
    let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if raw.is_null() { return None; }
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

pub(super) fn sample_live(h: HANDLE, sample: &mut Sample) {
    let mut mem = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `cb` matches struct size and `h` is a live process handle.
    if unsafe { GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) } != 0 {
        bump_max(&mut sample.peak_working_set_kib, mem.PeakWorkingSetSize as u64 / 1024);
        bump_max(&mut sample.peak_pagefile_kib, mem.PeakPagefileUsage as u64 / 1024);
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

pub(super) fn sample_final(h: HANDLE, job: Option<HANDLE>, sample: &mut Sample) {
    let mut c = FILETIME::default();
    let mut e = FILETIME::default();
    let mut k = FILETIME::default();
    let mut u = FILETIME::default();
    // SAFETY: `h` is a valid process handle owned by `Child`.
    if unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) } != 0 {
        sample.cpu_kernel_ms = Some(filetime_ms(k));
        sample.cpu_user_ms = Some(filetime_ms(u));
    }
    let mut cycles = 0u64;
    // SAFETY: `h` is valid and `cycles` is writable.
    if unsafe { QueryProcessCycleTime(h, &mut cycles) } != 0 {
        sample.cpu_cycles = Some(cycles);
    }
    let mut mem = PROCESS_MEMORY_COUNTERS_EX { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
    // SAFETY: `cb` matches struct size and `h` is valid.
    if unsafe { GetProcessMemoryInfo(h, (&raw mut mem).cast(), mem.cb) } != 0 {
        bump_max(&mut sample.peak_working_set_kib, mem.PeakWorkingSetSize as u64 / 1024);
        bump_max(&mut sample.peak_pagefile_kib, mem.PeakPagefileUsage as u64 / 1024);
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
        let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
        // SAFETY: `j` is a valid Job Object handle and `info` matches class size.
        if unsafe {
            QueryInformationJobObject(
                j,
                JobObjectBasicAndIoAccountingInformation,
                (&raw mut info).cast::<c_void>(),
                size_of::<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION>() as u32,
                ptr::null_mut(),
            )
        } != 0
        {
            sample.cpu_user_ms = Some((info.BasicInfo.TotalUserTime as f64) / 10_000.0);
            sample.cpu_kernel_ms = Some((info.BasicInfo.TotalKernelTime as f64) / 10_000.0);
            sample.total_processes = Some(info.BasicInfo.TotalProcesses);
            bump_max(&mut sample.page_faults, info.BasicInfo.TotalPageFaultCount);
            sample.read_ops = Some(info.IoInfo.ReadOperationCount);
            sample.write_ops = Some(info.IoInfo.WriteOperationCount);
            sample.read_bytes = Some(info.IoInfo.ReadTransferCount);
            sample.write_bytes = Some(info.IoInfo.WriteTransferCount);
        }
    }
}
