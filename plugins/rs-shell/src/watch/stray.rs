//! Whether a shell Explorer came back after it was ended. The whole process list answers that, but with 1,371 processes and
//! 18,911 threads it took 70 ms of kernel time, every 3 s for the whole session. A shell Explorer that can be seen has a
//! taskbar or a desktop window, and asking for those takes microseconds.
use std::{ptr::null, time::{Duration, Instant}};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId};

const FULL: Duration = Duration::from_secs(60); // the whole list all the same, for an Explorer without a window

#[derive(Default)]
pub(crate) struct Stray { listed: Option<Instant> }

impl Stray {
    /// The shell Explorers to end.
    pub(crate) fn look(&mut self) -> Vec<u32> {
        self.look_with(Instant::now(), explorer_window, winrust_common::proc::shell_explorers)
    }

    fn look_with(&mut self, now: Instant, window: impl FnOnce() -> bool, list: impl FnOnce() -> Vec<u32>) -> Vec<u32> {
        if self.listed.is_some_and(|t| now.saturating_duration_since(t) < FULL) && !window() { return vec![]; }
        self.listed = Some(now);
        list()
    }
}

/// A taskbar or desktop window that belongs to an explorer.exe. The bar and our desktop use the same classes.
fn explorer_window() -> bool {
    ["Shell_TrayWnd", "Progman"].iter().any(|class| {
        let class = crate::shell::wide(class);
        let mut h = std::ptr::null_mut();
        loop {
            h = unsafe { FindWindowExW(std::ptr::null_mut(), h, class.as_ptr(), null()) };
            if h.is_null() { return false; }
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, &mut pid) };
            if winrust_common::proc::exe_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("explorer.exe")) { return true; }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_list_is_taken_once_a_minute_or_for_a_window() {
        let (t, mut s, lists) = (Instant::now(), Stray::default(), std::cell::Cell::new(0));
        let mut look = |sec, window| s.look_with(t + Duration::from_secs(sec), || window, || { lists.set(lists.get() + 1); vec![7] });
        assert_eq!(look(0, false), [7], "the first time nothing is known");
        for sec in (3..60).step_by(3) { assert!(look(sec, false).is_empty()); }
        assert_eq!(lists.get(), 1, "20 looks, one list");
        assert_eq!(look(60, false), [7]);
        assert_eq!(look(63, true), [7], "a window of Explorer: at once");
        assert_eq!(lists.get(), 3);
    }

    /// The time of both ways on this PC. By hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn both_ways_on_this_pc() {
        let time = |f: &dyn Fn() -> bool| { let t = Instant::now(); let r = (0..20).filter(|_| f()).count(); (t.elapsed() / 20, r) };
        println!("window {:?}, list {:?}", time(&explorer_window), time(&|| !winrust_common::proc::shell_explorers().is_empty()));
    }
}
