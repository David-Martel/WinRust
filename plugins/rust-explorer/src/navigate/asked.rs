//! A typed path on a share or slow drive: whether it names a file is asked away from the window.

use super::*;
use winrust_common::location::Volume;

/// Whether a full path names a file. None: a share or slow drive, asked away from the window.
pub(super) fn names_file(volume: Volume, is_file: impl FnOnce() -> bool) -> Option<bool> {
    (!volume.slow()).then(is_file)
}

/// A file that is not a ZIP to be browsed, nor inside one.
pub(super) fn is_plain_file(p: &Path) -> bool { p.is_file() && zipx::split_zip(p).is_none() }

/// `open_path` for a file or folder on a drive that is slow to answer. One that does not answer is said to be so.
pub(super) fn open_after_asking(h: HWND, p: PathBuf, request: u32) {
    let hw = h as isize;
    reach::check(&p.clone(), is_plain_file, move |file| {
        let _ = wm::THEN.post(hw, Box::new(move |h| {
            if !wm::NETWORK_NAV.is_live(request) { return; }
            match file {
                Some(true) => unsafe { activate(h, p, false) },
                Some(false) => go(h, p),
                // asking again would only wait as long once more
                None => warn(h, &reach::marked(&p.to_string_lossy(), Some(reach::Reach::No))),
            }
        }));
    });
}

#[cfg(test)]
#[test]
fn a_typed_path_on_a_cloud_drive_is_not_asked_on_the_window_thread() {
    for volume in [Volume::Program, Volume::Network] { assert_eq!(names_file(volume, || panic!("asked the volume")), None); }
    assert_eq!(names_file(Volume::Local, || true), Some(true));
}
