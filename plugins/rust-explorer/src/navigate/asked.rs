//! A typed path on a share or slow drive: whether it names a file is asked away from the window.

use super::*;
use winrust_common::location::Volume;

/// Whether a full path names a file. None: a share or slow drive, asked away from the window.
pub(super) fn names_file(volume: Volume, is_file: impl FnOnce() -> bool) -> Option<bool> {
    (!volume.slow()).then(is_file)
}

/// A file that is not a ZIP to be browsed, nor inside one.
pub(super) fn is_plain_file(p: &Path) -> bool { p.is_file() && zipx::split_zip(p).is_none() }

/// Asks away from the window whether `p` passes `test`, then runs `then` there. `request` is the navigation this is part of:
/// after a later one, another tab or a closed window the answer is dropped. A volume that does not answer is said to be so.
pub(crate) fn ask_then(h: HWND, p: PathBuf, request: u32, test: fn(&Path) -> bool, then: impl FnOnce(HWND, PathBuf, bool) + Send + 'static) {
    let hw = h as isize;
    reach::check(&p.clone(), test, move |answer| {
        let _ = wm::THEN.post(hw, Box::new(move |h| {
            if !wm::NETWORK_NAV.is_live(request) { return; }
            match answer {
                Some(yes) => then(h, p, yes),
                // asking again would only wait as long once more
                None => warn(h, &reach::marked(&p.to_string_lossy(), Some(reach::Reach::No))),
            }
        }));
    });
}

/// `open_path` for a file or folder on a drive that is slow to answer.
pub(super) fn open_after_asking(h: HWND, p: PathBuf, request: u32) {
    ask_then(h, p, request, is_plain_file, |h, p, file| if file { unsafe { activate(h, p, false) } } else { go(h, p) });
}

#[cfg(test)]
#[test]
fn a_typed_path_on_a_cloud_drive_is_not_asked_on_the_window_thread() {
    for volume in [Volume::Program, Volume::Network] { assert_eq!(names_file(volume, || panic!("asked the volume")), None); }
    assert_eq!(names_file(Volume::Local, || true), Some(true));
}

/// A Goto bookmark opened from a slow drive took the window back from the folder the user had gone to meanwhile.
#[cfg(test)]
#[test]
fn an_answer_that_comes_after_another_navigation_is_dropped() {
    use std::sync::{Arc, atomic::{AtomicUsize, Ordering::SeqCst}};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW};
    // tests that load a folder bump the request too: both locks, in the order the others take them
    let _list = wm::LISTING_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _nav = wm::NAV_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let h = unsafe { CreateWindowExW(0, w("STATIC").as_ptr(), ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, ptr::null_mut(), ptr::null_mut(), ptr::null()) };
    let file = std::env::current_exe().unwrap();
    let acted = Arc::new(AtomicUsize::new(0));
    let ask = |user_moved: bool| {
        let request = wm::NETWORK_NAV.bump();
        let acted = acted.clone();
        ask_then(h, file.clone(), request, |p| p.is_file(), move |_, _, yes| { acted.fetch_add(usize::from(yes), SeqCst); });
        if user_moved { wm::NETWORK_NAV.bump(); }
        let (mut msg, end) = (unsafe { std::mem::zeroed::<MSG>() }, std::time::Instant::now() + std::time::Duration::from_secs(10));
        loop {
            if unsafe { PeekMessageW(&mut msg, h, wm::WM_THEN, wm::WM_THEN, PM_REMOVE) } != 0 { break unsafe { (wm::THEN.take(msg.wParam))(h) }; }
            assert!(std::time::Instant::now() < end, "no answer");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    ask(false);
    assert_eq!(acted.load(SeqCst), 1);
    ask(true);
    assert_eq!(acted.load(SeqCst), 1, "the user has gone elsewhere");
    unsafe { DestroyWindow(h) };
}
