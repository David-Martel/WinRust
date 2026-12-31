//! Polling policy for the active folder.

use std::path::{Component, Path, PathBuf, Prefix};
use std::time::SystemTime;
use winrust_common::location::Volume;

/// How the folder on screen is followed: `Some(true)` = slow (listed whole, seldom), `Some(false)` = a disk of this PC,
/// None = not at all. `of` is `location::of`: a cloud that Windows calls a disk is slow too, it may not change folder times.
pub(super) fn slow_dir(dir: &Path, of: impl FnOnce(&Path) -> Volume) -> Option<bool> {
    if let Some(Component::Prefix(p)) = dir.components().next()
        && matches!(p.kind(), Prefix::DeviceNS(_) | Prefix::Verbatim(_)) { return None; }
    Some(!matches!(of(dir), Volume::Local))
}

pub(crate) struct View { pub(super) era: u32, pub(super) dir: PathBuf, pub(super) sort: (usize, bool) }

impl View {
    pub(super) fn matches(&self, era: u32, dir: &Path, sort: (usize, bool)) -> bool {
        self.era == era && self.dir == dir && self.sort == sort
    }
}

/// The folder's time and what `read` finds; None = nothing to see: a local folder with the time `seen`, unless `look` asks for
/// files changed in place.
pub(super) fn snapshot<T>(
    slow: bool, look: bool, seen: Option<SystemTime>, modified: impl FnOnce() -> Option<SystemTime>, read: impl FnOnce() -> Option<T>,
) -> Option<(Option<SystemTime>, T)> {
    // The folder times of shares and clouds can stay unchanged. Always read the rows when such a poll is due.
    if slow { return Some((None, read()?)); }
    let now = modified();
    if now == seen && !look { return None; }
    Some((now, read()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsString, fs, os::windows::fs::OpenOptionsExt};

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
            let root = std::env::temp_dir().join(format!("winrust-2677-{}-{stamp}", std::process::id()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    fn names(dir: &Path) -> Option<Vec<OsString>> {
        fs::read_dir(dir).ok()?.map(|entry| entry.map(|e| e.file_name())).collect::<Result<Vec<_>, _>>().ok()
    }

    #[test]
    fn shares_and_clouds_are_followed_as_slow_and_disks_are_not() {
        let slow = |p, volume| slow_dir(Path::new(p), |_| volume);
        assert_eq!(slow(r"\\server\share", Volume::Network), Some(true));
        assert_eq!(slow(r"z:\folder", Volume::Network), Some(true));
        assert_eq!(slow(r"G:\My Drive", Volume::Program), Some(true));
        assert_eq!(slow(r"E:\gone", Volume::None), Some(true));
        assert_eq!(slow(r"c:\folder", Volume::Local), Some(false));
        assert_eq!(slow(r"\\.\PhysicalDrive0", Volume::Local), None);
    }

    /// Google Drive and rclone are fixed disks to Windows: a folder time that stays put hid every new file there.
    #[test]
    fn a_cloud_is_listed_although_its_folder_time_stays() {
        let slow = slow_dir(Path::new(r"G:\My Drive"), |_| Volume::Program).unwrap();
        let seen = Some(SystemTime::UNIX_EPOCH);
        assert_eq!(snapshot(slow, false, seen, || seen, || Some(["new.txt"])), Some((None, ["new.txt"])));
    }

    #[test]
    fn a_result_from_before_navigation_or_resorting_is_stale() {
        let dir = PathBuf::from(r"\\server\share");
        let view = View { era: 4, dir: dir.clone(), sort: (0, true) };
        assert!(view.matches(4, &dir, (0, true)));
        assert!(!view.matches(6, &dir, (0, true))); // returned to the same folder while the worker was reading
        assert!(!view.matches(4, Path::new(r"C:\elsewhere"), (0, true)));
        assert!(!view.matches(4, &dir, (1, false)));
    }

    #[test]
    fn local_scans_still_require_a_changed_timestamp() {
        let temp = Temp::new();
        {
            // Open the test directory itself so the original timestamp is safely distinct from the new file's.
            let handle = fs::OpenOptions::new().access_mode(0x100).custom_flags(0x02000000).open(&temp.0).unwrap();
            handle.set_times(fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH)).unwrap();
        }
        let modified = || fs::metadata(&temp.0).and_then(|m| m.modified()).ok();
        let seen = modified();
        assert_eq!(snapshot::<()>(false, false, seen, modified, || panic!("unchanged folder was read")), None);
        assert_eq!(snapshot(false, true, seen, modified, || names(&temp.0)), Some((seen, vec![])), "asked to look all the same");
        fs::write(temp.0.join("local.txt"), b"test").unwrap();
        let now = modified();
        assert_ne!(seen, now);
        assert_eq!(snapshot(false, false, seen, modified, || names(&temp.0)), Some((now, vec!["local.txt".into()])));
    }

    #[test]
    fn network_poll_simulation_sees_create_rename_delete_and_recovers_from_a_read_error() {
        let temp = Temp::new();
        let dir = temp.0.join("folder");
        fs::create_dir(&dir).unwrap();
        let seen = Some(SystemTime::UNIX_EPOCH);
        let scan = || snapshot(true, false, seen, || panic!("network folder time was read"), || names(&dir));
        assert_eq!(scan(), Some((None, vec![])));
        fs::write(dir.join("new.txt"), b"test").unwrap();
        assert_eq!(scan(), Some((None, vec!["new.txt".into()])));
        fs::rename(dir.join("new.txt"), dir.join("renamed.txt")).unwrap();
        assert_eq!(scan(), Some((None, vec!["renamed.txt".into()])));
        fs::remove_file(dir.join("renamed.txt")).unwrap();
        assert_eq!(scan(), Some((None, vec![])));
        fs::remove_dir(&dir).unwrap();
        assert_eq!(scan(), None);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("reconnected.txt"), b"test").unwrap();
        assert_eq!(scan(), Some((None, vec!["reconnected.txt".into()])));
    }
}
