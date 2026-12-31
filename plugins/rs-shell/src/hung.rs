//! Notices a bar or desktop that is frozen: its window exists, so the supervisor takes it for alive, and a frozen bar goes
//! on swallowing Win and Alt+Tab. Each is probed from a thread of its own, so nothing here holds up the supervisor. The
//! rules are in `watch/hang.rs`; ending the process leaves the restart, and its limit, to the supervisor as after a crash.
use crate::shell::{log, wide};
use crate::watch::hang::{Answer, Around, Hang, Probe, Verdict, Why};
use std::{thread, time::{Duration, Instant}};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_TIMEOUT, GetLastError, HWND, LPARAM, RECT},
    Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
    System::{
        Diagnostics::Debug::CheckRemoteDebuggerPresent,
        StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop},
        SystemInformation::GetTickCount64,
        Threading::{EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, SetEvent, TerminateProcess},
        WindowsProgramming::QueryUnbiasedInterruptTime,
    },
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsHungAppWindow, SMTO_ERRORONEXIT, SendMessageTimeoutW, WM_NULL},
};

/// A probe waits this long for an answer. Without `SMTO_ABORTIFHUNG`: with it Windows gives up at once on a window it
/// calls hung (5 s without a message), and a program that answers now and then would look dead.
const PATIENCE_MS: u32 = 10_000;
/// The bar runs elevated more often than not and then cannot be ended from here: it waits on this event and ends itself,
/// if it finds its window thread stalled too (`plugins/topbar/src/pulse.rs`, keep the name in step).
pub(crate) const BAR_END_EVENT: &str = r"Local\WinRustTopbarHung";

/// Sends the window a message that does nothing and waits for it.
pub(crate) fn probe(h: HWND, patience_ms: u32) -> Answer {
    let mut reply = 0;
    unsafe {
        if SendMessageTimeoutW(h, WM_NULL, 0, 0, SMTO_ERRORONEXIT, patience_ms, &mut reply) != 0 {
            Answer::Yes
        } else if GetLastError() == ERROR_TIMEOUT || IsHungAppWindow(h) != 0 {
            Answer::No
        } else {
            Answer::Unknown // gone, or not ours to ask
        }
    }
}

fn around() -> Around {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, sum: LPARAM) -> i32 {
        let (r, sum) = unsafe { (&*r, &mut *(sum as *mut u64)) };
        for v in [r.left, r.top, r.right, r.bottom] {
            *sum = sum.wrapping_mul(0x0100_0000_01b3) ^ u64::from(v as u32);
        }
        1
    }
    unsafe {
        let (mut unbiased, mut screens) = (0u64, 0u64);
        QueryUnbiasedInterruptTime(&mut unbiased); // 100 ns, stands still while the PC sleeps
        let asleep = Duration::from_millis(GetTickCount64().saturating_sub(unbiased / 10_000));
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(add), &mut screens as *mut u64 as LPARAM);
        // no access to the input desktop: locked, a UAC prompt, or nobody at this session
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        let locked = desktop.is_null();
        if !locked {
            CloseDesktop(desktop);
        }
        Around { asleep, screens, locked }
    }
}

/// A process this one may not open tells nothing: the elevated bar looks for a debugger itself before it ends.
fn debugged(pid: u32) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut present = 0;
        let ok = CheckRemoteDebuggerPresent(h, &mut present) != 0;
        CloseHandle(h);
        ok && present != 0
    }
}

/// Ends the process. `ask`: the event of one that ends itself when it may not be ended from here.
fn end(pid: u32, ask: Option<&str>) -> &'static str {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            let ended = TerminateProcess(h, 1) != 0;
            CloseHandle(h);
            if ended {
                return "ended it";
            }
        }
        if let Some(name) = ask {
            let e = OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr());
            if !e.is_null() {
                let asked = SetEvent(e) != 0;
                CloseHandle(e);
                if asked {
                    return "asked it to end itself";
                }
            }
        }
    }
    "it could not be ended"
}

fn line(name: &str, v: Verdict) -> Option<String> {
    let secs = |d: Duration| d.as_secs();
    match v {
        Verdict::Nothing => None,
        Verdict::Held(d, Why::Unsettled) => Some(format!("hang: the {name} has not answered for {} s; left alone, something started or changed a moment ago", secs(d))),
        Verdict::Held(d, Why::Debugger) => Some(format!("hang: the {name} has not answered for {} s; left alone, a debugger is attached", secs(d))),
        Verdict::Recovered(d) => Some(format!("hang: the {name} answers again after {} s", secs(d))),
        Verdict::Restart(d) => Some(format!("hang: the {name} has not answered for {} s; restarting it", secs(d))),
    }
}

/// Watches the window `find` returns, from a new thread, for as long as rs-shell runs. `ask` as in `end`; `ended` runs
/// after a hung program was ended, for one nothing else starts again.
pub(crate) fn watch(name: &'static str, find: fn() -> HWND, ask: Option<&'static str>, mut ended: impl FnMut() + Send + 'static) {
    thread::spawn(move || {
        let (clock, mut hang) = (Instant::now(), Hang::new());
        loop {
            let h = find();
            let mut pid = 0;
            if !h.is_null() {
                unsafe { GetWindowThreadProcessId(h, &mut pid) };
            }
            if pid == 0 {
                hang.forget();
                thread::sleep(Duration::from_secs(5));
                continue;
            }
            let asked = clock.elapsed();
            let answer = probe(h, PATIENCE_MS);
            let debugger = answer == Answer::No && debugged(pid);
            let verdict = hang.observe(Probe { asked, done: clock.elapsed(), pid, answer, around: around(), debugger });
            if let Some(text) = line(name, verdict) {
                log(&text);
            }
            if let Verdict::Restart(_) = verdict {
                let how = end(pid, ask);
                log(&format!("hang: the {name} (process {pid}): {how}"));
                ended();
            }
            thread::sleep(if answer == Answer::No { Duration::from_millis(500) } else { Duration::from_secs(5) });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW};

    /// A window of our own on a thread of its own; `pumps(true)` lets it answer, `false` freezes it.
    fn window() -> (isize, Sender<bool>, thread::JoinHandle<()>) {
        let (hwnd_tx, hwnd_rx) = channel();
        let (tx, rx): (Sender<bool>, Receiver<bool>) = channel();
        let t = thread::spawn(move || unsafe {
            let h = CreateWindowExW(0, wide("STATIC").as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            hwnd_tx.send(h as isize).unwrap();
            let mut pumping = false;
            loop {
                match rx.recv_timeout(Duration::from_millis(5)) {
                    Ok(on) => pumping = on,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(_) => {}
                }
                let mut m: MSG = std::mem::zeroed();
                while pumping && PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&m);
                }
            }
            DestroyWindow(h);
        });
        (hwnd_rx.recv().unwrap(), tx, t)
    }

    #[test]
    fn a_probe_tells_a_frozen_window_from_a_living_one_and_from_none() {
        let (h, pumps, t) = window();
        assert_eq!(probe(h as HWND, 300), Answer::No, "frozen");
        pumps.send(true).unwrap();
        assert_eq!(probe(h as HWND, 5_000), Answer::Yes);
        drop(pumps);
        t.join().unwrap();
        assert_eq!(probe(h as HWND, 300), Answer::Unknown, "no such window any more");
    }

    #[test]
    fn a_hung_program_is_asked_to_end_when_it_may_not_be_ended() {
        use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::{CreateEventW, WaitForSingleObject}};
        let name = format!(r"Local\WinRustHungTest-{}", std::process::id());
        unsafe {
            let e = CreateEventW(std::ptr::null(), 0, 0, wide(&name).as_ptr());
            // process 4 is Windows itself: nothing may end it
            assert_eq!(end(4, Some(&name)), "asked it to end itself");
            assert_eq!(WaitForSingleObject(e, 0), WAIT_OBJECT_0);
            assert_eq!(end(4, None), "it could not be ended");
            CloseHandle(e);
        }
    }

    #[test]
    fn a_hung_program_of_ours_is_ended() {
        let mut child = crate::quiet("cmd.exe").args(["/c", "ping -n 30 127.0.0.1"]).spawn().unwrap();
        assert_eq!(end(child.id(), None), "ended it");
        assert!(!child.wait().unwrap().success());
    }
}
