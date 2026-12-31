//! Read-only path and directory inspection helpers for the cleaner.
use crate::*;
use std::{os::windows::ffi::OsStrExt, ptr, time::Duration};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle, OPEN_EXISTING,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub(super) fn size_of(p: &Path) -> u64 { if p.is_dir() { dir_size(p) } else { p.metadata().map_or(0, |m| m.len()) } }

fn norm_volume_path(raw: &str) -> String {
    let s = raw.replace('/', "\\");
    s.strip_prefix(r"\\?\").unwrap_or(&s).trim_end_matches('\\').to_ascii_lowercase()
}

fn same_volume_path(a: &str, b: &Path) -> bool {
    let na = norm_volume_path(a);
    let nb = norm_volume_path(&b.to_string_lossy());
    !na.is_empty() && na == nb
}

fn ntfs_record_id(p: &Path) -> Option<u32> {
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE { return None; }
    let _h = Handle(h);
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
    if unsafe { GetFileInformationByHandle(h, info.as_mut_ptr()) } == 0 { return None; }
    let info = unsafe { info.assume_init() };
    let frn = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    u32::try_from(frn & MASK).ok()
}

/// Returns the precomputed MFT subtree total for `p` when `p` resolves to a matching directory record on `drive`.
/// Returns `None` on non-NTFS/synthetic scans or mismatches so callers fall back to `measure()`.
pub(super) fn mft_dir_size(recs: &HashMap<u32, Rec>, tot: &HashMap<u32, u64>, drive: char, p: &Path) -> Option<u64> {
    if recs.is_empty() || tot.is_empty() { return None; }
    let id = ntfs_record_id(p)?;
    if !recs.get(&id).is_some_and(|r| r.dir) { return None; }
    let resolved = path_of(recs, id, drive).0;
    if !same_volume_path(&resolved, p) { return None; }
    tot.get(&id).copied()
}

/// True when `p` or a folder above it is a symlink or junction. A user can put one in place of %TEMP%, a cache or the
/// quarantine, and this elevated process would then delete or move what it points at.
// shortcut: checked right before use, not held open: a swap during the operation itself still wins; open by handle if that matters.
pub(super) fn linked(p: &Path) -> bool { p.ancestors().any(|a| a.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())) }

/// True when `p` resides on `drive` (handles `D:\...` and `\\?\D:\...`, case-insensitively).
pub(super) fn on_drive(p: &Path, drive: char) -> bool {
    matches!(p.components().next(), Some(std::path::Component::Prefix(pre))
        if matches!(pre.kind(), std::path::Prefix::Disk(d) | std::path::Prefix::VerbatimDisk(d) if (d as char).eq_ignore_ascii_case(&drive)))
}

/// True when nothing touched the file (written, read, created) for `days`.
pub(super) fn quiet_for(m: &fs::Metadata, days: u64) -> bool {
    [m.modified(), m.accessed(), m.created()].into_iter().flatten().max()
        .is_some_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(days.saturating_mul(86400))))
}

/// A dir is idle when it and everything inside it (without following symlinks/junctions) are quiet for `days`.
pub(super) fn idle(p: &Path, days: u64) -> bool {
    let Ok(m) = p.symlink_metadata() else { return false };
    !m.file_type().is_symlink() && m.is_dir() && idle_dir(p, &m, days, 64)
}

fn idle_dir(p: &Path, m: &fs::Metadata, days: u64, depth: usize) -> bool {
    if !quiet_for(m, days) || depth == 0 { return false; }
    let Ok(rd) = fs::read_dir(p) else { return false };
    for e in rd {
        let Ok(e) = e else { return false };
        let q = e.path();
        let Ok(em) = q.symlink_metadata() else { return false };
        if em.file_type().is_symlink() { continue; }
        if em.is_dir() {
            if !idle_dir(&q, &em, days, depth - 1) { return false; }
        } else if !quiet_for(&em, days) {
            return false;
        }
    }
    true
}

pub(super) fn subdirs(base: &Path, pred: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    fs::read_dir(base).into_iter().flatten().flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()) && pred(&e.file_name().to_string_lossy())).map(|e| e.path()).collect()
}

/// Is this file inside the user's profile? Both in lower case, `profile` with its closing backslash.
pub(super) fn in_profile(path: &str, profile: &str) -> bool {
    profile.len() >= 3 && path.starts_with(profile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn big_files_are_looked_for_inside_the_profile_only() {
        let me = r"c:\users\me\";
        assert!(in_profile(r"c:\users\me\videos\a.mkv", me));
        for other in [r"c:\users\other\a.mkv", r"c:\users\me2\a.mkv", r"c:\a.mkv", r"c:\", r"d:\users\me\videos\a.mkv"] { assert!(!in_profile(other, me), "{other}"); }
    }

    #[test]
    fn on_drive_matches_normal_and_extended_prefixes() {
        for p in [r"D:\foo\bar", r"d:\foo\bar", "D:/foo/bar", r"\\?\D:\foo\bar", r"\\?\d:\foo\bar"] {
            assert!(on_drive(Path::new(p), 'D') && on_drive(Path::new(p), 'd'), "{p}");
            assert!(!on_drive(Path::new(p), 'C'), "{p}");
        }
        for p in [r"\\server\share\foo", r"\\?\UNC\server\share\foo", r"relative\path", r"\rooted\path", ""] {
            assert!(!on_drive(Path::new(p), 'D') && !on_drive(Path::new(p), 'C'), "{p}");
        }
    }

    #[test]
    fn junctions_and_everything_under_them_are_linked() {
        let d = env::temp_dir().join(format!("rs-du-test-linked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("real/sub")).unwrap();
        let link = d.join("link");
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(d.join("real")).output().unwrap().status.success());
        assert!(!linked(&d.join("real/sub")) && !linked(&d.join("missing")));
        assert!(linked(&link) && linked(&link.join("sub")));
        fs::remove_dir(&link).unwrap(); // the junction itself, never its target
        assert!(d.join("real/sub").is_dir());
        let _ = fs::remove_dir_all(&d);
    }

    fn set_times(p: &Path, t: SystemTime) {
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        let mut o = fs::OpenOptions::new();
        o.write(true);
        if p.is_dir() { o.custom_flags(0x0200_0000); } // FILE_FLAG_BACKUP_SEMANTICS
        o.open(p).unwrap().set_times(fs::FileTimes::new().set_created(t).set_modified(t).set_accessed(t)).unwrap();
    }

    #[test]
    fn idle_fails_closed_on_missing_and_unreadable_dirs() {
        struct Guard(PathBuf, PathBuf);
        impl Drop for Guard {
            fn drop(&mut self) {
                let _ = std::process::Command::new(winrust_common::launch::system_program("icacls"))
                    .arg(&self.1).args(["/remove:d", "*S-1-1-0", "/Q"]).output();
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let d = env::temp_dir().join(format!("rs-du-test-idle-unreadable-{}", std::process::id()));
        let locked = d.join("locked");
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&locked).unwrap();
        let _guard = Guard(d.clone(), locked.clone());
        set_times(&locked, SystemTime::now() - Duration::from_secs(60 * 86400));
        assert!(!idle(&d.join("missing"), 30));
        assert!(idle(&locked, 30));
        assert!(std::process::Command::new(winrust_common::launch::system_program("icacls"))
            .arg(&locked).args(["/deny", "*S-1-1-0:(RD)", "/Q"]).output().unwrap().status.success());
        assert!(locked.symlink_metadata().is_ok() && fs::read_dir(&locked).is_err());
        assert!(!idle(&locked, 30));
    }

    #[test]
    fn idle_checks_nested_files_and_skips_junctions() {
        let d = env::temp_dir().join(format!("rs-du-test-idle-nested-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let target = d.join("target");
        let deps = target.join("debug").join("deps");
        fs::create_dir_all(&deps).unwrap();
        let old_file = deps.join("old.rlib");
        fs::write(&old_file, b"old").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60 * 86400);
        for p in [&old_file, &deps, &target.join("debug"), &target] { set_times(p, old); }
        assert!(idle(&target, 30));

        // Active build writes a nested file under target/debug/deps/ even if target/ itself stays old.
        let fresh = deps.join("fresh.rlib");
        fs::write(&fresh, b"new").unwrap();
        for p in [&deps, &target.join("debug"), &target] { set_times(p, old); }
        assert!(!idle(&target, 30));
        fs::remove_file(&fresh).unwrap();

        // A junction pointing at a fresh directory outside target/ must not be followed.
        let outside = d.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("active.txt"), b"now").unwrap();
        let link = target.join("link");
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(&outside).output().unwrap().status.success());
        for p in [&deps, &target.join("debug"), &target] { set_times(p, old); }
        assert!(idle(&target, 30));
        assert!(!idle(&link, 30));
        fs::remove_dir(&link).unwrap();
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn same_volume_path_normalizes_case_slashes_and_verbatim_prefix() {
        assert!(same_volume_path(r"C:\Users\Me\Cache\", Path::new(r"\\?\c:/users/me/cache")));
        assert!(same_volume_path(r"D:\Temp", Path::new(r"d:\temp\")));
        assert!(!same_volume_path(r"C:\Temp", Path::new(r"D:\Temp")));
        assert!(!same_volume_path(r"C:\Temp\sub", Path::new(r"C:\Temp")));
        assert!(!same_volume_path("", Path::new(r"C:\Temp")));
    }

    #[test]
    fn mft_dir_size_matches_ntfs_record_and_rejects_mismatches() {
        let d = env::temp_dir().join(format!("rs-du-test-mft-size-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let drive = d.to_string_lossy().chars().next().unwrap().to_ascii_uppercase();
        let Some(id) = ntfs_record_id(&d) else {
            let _ = fs::remove_dir_all(&d);
            return;
        };
        let (empty_recs, empty_tot) = (HashMap::new(), HashMap::new());
        assert_eq!(mft_dir_size(&empty_recs, &empty_tot, drive, &d), None);

        // Build a synthetic parent chain matching the real temp directory path.
        let mut recs = HashMap::new();
        let mut tot = HashMap::new();
        let parts: Vec<String> = d.to_string_lossy().split(['\\', '/']).skip(1).filter(|s| !s.is_empty()).map(str::to_string).collect();
        let mut parent = ROOT;
        let synth_base = id.wrapping_add(1_000_000).max(ROOT + 1);
        for (i, part) in parts.iter().enumerate() {
            let cur = if i + 1 == parts.len() { id } else { synth_base.wrapping_add(i as u32) };
            recs.insert(cur, Rec { parent, name: part.clone(), dir: true, alloc: 0, logical: 0 });
            parent = cur;
        }
        tot.insert(id, 42_000_000);
        assert_eq!(mft_dir_size(&recs, &tot, drive, &d), Some(42_000_000));

        // Reject when record is marked as a file instead of a directory.
        recs.get_mut(&id).unwrap().dir = false;
        assert_eq!(mft_dir_size(&recs, &tot, drive, &d), None);

        // Reject when resolved path disagrees (e.g. recycled or ReFS synthetic ID collision).
        recs.get_mut(&id).unwrap().dir = true;
        recs.get_mut(&id).unwrap().name = "other-folder".into();
        assert_eq!(mft_dir_size(&recs, &tot, drive, &d), None);

        let _ = fs::remove_dir_all(&d);
    }
}
