//! rust-explorer: the desktop follows its folders without F5 (#286), also after one of them went away for a while.

use super::*;
use std::time::Duration;
use windows_sys::Win32::Storage::FileSystem::{FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification};
use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObject};

const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(60);

trait Watch {
    /// Blocks until something changed. False: the watch broke.
    fn wait(&mut self) -> bool;
    /// Watches for the next change. False: the watch broke.
    fn rearm(&mut self) -> bool;
}

struct Notification(HANDLE);

impl Notification {
    fn open(dir: &Path) -> Option<Notification> {
        let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
        let c = unsafe { FindFirstChangeNotificationW(w(&dir.to_string_lossy()).as_ptr(), 0, filter) };
        (c != INVALID_HANDLE_VALUE).then_some(Notification(c))
    }
}

impl Watch for Notification {
    fn wait(&mut self) -> bool { unsafe { WaitForSingleObject(self.0, INFINITE) == 0 } }
    fn rearm(&mut self) -> bool { unsafe { FindNextChangeNotification(self.0) != 0 } }
}

impl Drop for Notification {
    fn drop(&mut self) { unsafe { FindCloseChangeNotification(self.0) }; }
}

/// Calls `changed` for every change the watch of `arm` announces. A watch that cannot be had or breaks (a share that went, a
/// drive taken out) is armed again after a pause that grows, and what happened meanwhile is announced once. Ends when `pause`
/// says false.
fn keep_watching<W: Watch>(mut arm: impl FnMut() -> Option<W>, mut changed: impl FnMut(), mut pause: impl FnMut(Duration) -> bool) {
    let (mut wait, mut gap) = (FIRST_PAUSE, false);
    loop {
        if let Some(mut watch) = arm() {
            if gap { changed(); }
            while watch.wait() {
                changed();
                wait = FIRST_PAUSE;
                if !watch.rearm() { break; }
            }
        }
        gap = true;
        if !pause(wait) { return; }
        wait = (wait * 2).min(LONGEST_PAUSE);
    }
}

pub(crate) fn watch_desktop(hw: isize) {
    for dir in sh::desktop_dirs() {
        std::thread::spawn(move || keep_watching(
            || Notification::open(&dir),
            || unsafe { PostMessageW(hw as HWND, WM_DESKCHANGED, 0, 0); },
            |pause| { std::thread::sleep(pause); true },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Announces this many changes, then breaks.
    struct Fake(u32);

    impl Watch for Fake {
        fn wait(&mut self) -> bool {
            if self.0 == 0 { return false; }
            self.0 -= 1;
            true
        }
        fn rearm(&mut self) -> bool { true }
    }

    #[test]
    fn a_watch_that_fails_is_armed_again_with_a_growing_pause_and_the_folder_read_again() {
        let mut arms = vec![None, None, Some(Fake(2)), None, Some(Fake(0))].into_iter();
        let (changes, mut pauses) = (std::cell::Cell::new(0), vec![]);
        keep_watching(|| arms.next().flatten(), || changes.set(changes.get() + 1), |p| { pauses.push(p.as_secs()); pauses.len() < 5 });
        assert_eq!(pauses, [1, 2, 1, 2, 4], "short again after a change arrived");
        assert_eq!(changes.get(), 4, "once after each gap that ended, and the two announced");
    }
}
