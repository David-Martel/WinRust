//! The sign of life of the bar's window thread. A frozen bar still has its window and its keyboard hook, which runs on a
//! thread of its own: it would go on swallowing Win and Alt+Tab. The hook lets keys through meanwhile, and rs-shell, which
//! may not end an elevated bar, asks it here to end itself so that it is started again.

use super::*;
use std::sync::atomic::AtomicU64;
use windows_sys::Win32::{
    Security::{Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES},
    System::{
        Diagnostics::Debug::IsDebuggerPresent,
        SystemInformation::GetTickCount64,
        Threading::{CreateEventW, GetCurrentProcess, INFINITE, TerminateProcess, WaitForSingleObject},
    },
};

/// When the bar's window last handled a message; it has timers of 250 ms and 1 s, so a living one is never far behind.
static BEAT: AtomicU64 = AtomicU64::new(0);
/// Silent this long, the hook takes the bar for frozen.
const STALLED_MS: u64 = 5_000;
/// Silent this long, it ends itself when rs-shell, which waits 30 s, asks.
const END_MS: u64 = 25_000;
/// Keep the name in step with `plugins/rs-shell/src/hung.rs`.
const END_EVENT: &str = r"Local\WinRustTopbarHung";

pub(crate) fn beat() {
    BEAT.store(unsafe { GetTickCount64() }, Relaxed);
}

/// How long the window thread has been silent; nothing before its first message.
fn silent_ms(last: u64, now: u64) -> u64 {
    if last == 0 { 0 } else { now.saturating_sub(last) }
}

pub(crate) fn stalled() -> bool {
    silent_ms(BEAT.load(Relaxed), unsafe { GetTickCount64() }) > STALLED_MS
}

/// The event anyone signed in may signal and nothing more: what it asks for is done only by a bar that finds itself frozen.
fn end_event(name: &str) -> Option<HANDLE> {
    let mut sd = std::ptr::null_mut();
    // 0x100002 = SYNCHRONIZE | EVENT_MODIFY_STATE for the interactive user, whose rs-shell is not elevated
    let sddl = wide("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x100002;;;IU)");
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) == 0 {
            return None;
        }
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
        let e = CreateEventW(&sa, 0, 0, wide(name).as_ptr());
        LocalFree(sd);
        (!e.is_null()).then_some(e)
    }
}

/// Waits on a thread of its own for rs-shell's request.
fn wait_for_end(event: HANDLE, silent: impl Fn() -> u64 + Send + 'static, mut end: impl FnMut(u64) + Send + 'static) {
    let event = event as usize;
    shared::spawn(move || {
        while unsafe { WaitForSingleObject(event as HANDLE, INFINITE) } == 0 {
            let ms = silent();
            // answering again by now, or stopped by a debugger: stay
            if ms > END_MS && unsafe { IsDebuggerPresent() } == 0 {
                end(ms);
            }
        }
    });
}

pub(crate) fn watch_for_end_request() {
    let Some(event) = end_event(END_EVENT) else { return };
    wait_for_end(event, || silent_ms(BEAT.load(Relaxed), unsafe { GetTickCount64() }), |_| unsafe {
        TerminateProcess(GetCurrentProcess(), 1);
    });
}

#[cfg(test)]
pub(crate) fn set_beat_for_test(ms: u64) {
    BEAT.store(ms, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};

    #[test]
    fn a_window_thread_is_stalled_only_after_it_has_run_and_gone_silent() {
        assert_eq!(silent_ms(0, 1_000_000), 0, "not up yet");
        assert!(silent_ms(1_000, 1_000 + STALLED_MS) <= STALLED_MS);
        assert!(silent_ms(1_000, 1_001 + STALLED_MS) > STALLED_MS);
    }

    // A signal anyone signed in may give must not end a bar that is alive.
    #[test]
    fn only_a_frozen_bar_ends_itself_when_asked() {
        let name = format!(r"Local\WinRustTopbarHungTest-{}", std::process::id());
        let event = end_event(&name).expect("event");
        let ask = || unsafe {
            let e = OpenEventW(EVENT_MODIFY_STATE, 0, wide(&name).as_ptr());
            assert!(!e.is_null() && SetEvent(e) != 0, "rs-shell may signal it");
            CloseHandle(e);
        };
        let silent = std::sync::Arc::new(AtomicU64::new(1_000));
        let (tx, rx) = channel();
        let seen = silent.clone();
        wait_for_end(event, move || seen.load(Relaxed), move |ms| tx.send(ms).unwrap());
        ask();
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "a living bar stays");
        silent.store(END_MS + 1, Relaxed);
        ask();
        assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)), Ok(END_MS + 1));
    }
}
