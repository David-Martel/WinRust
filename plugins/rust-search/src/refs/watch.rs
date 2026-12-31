//! Overlapped `ReadDirectoryChangesW` watcher and `FILE_NOTIFY_INFORMATION` parser for ReFS volumes.
use super::pace::WATCH_BYTES;
use crate::*;
use windows_sys::Win32::System::{
    IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    Threading::{CreateEventW, ResetEvent, WaitForSingleObject},
};

const COMPAT_BYTES: usize = 64 << 10;
const WATCH_FILTER: u32 = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Added,
    Removed,
    RenamedOld,
    RenamedNew,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) action: Action,
    pub(crate) path: String,
}

/// Parses a `ReadDirectoryChangesW` reply buffer into relative-path change events.
pub(crate) fn parse_notify(buf: &[u8]) -> Vec<Change> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + 12 <= buf.len() {
        let next_off = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap()) as usize;
        let action = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
        let name_bytes = u32::from_le_bytes(buf[off + 8..off + 12].try_into().unwrap()) as usize;
        if name_bytes == 0 || !name_bytes.is_multiple_of(2) { break; }
        let Some(name_end) = off.checked_add(12).and_then(|s| s.checked_add(name_bytes)) else { break };
        if name_end > buf.len() { break; }
        if next_off != 0 && (next_off < 12 + name_bytes || next_off > buf.len() - off) { break; }
        let act = match action {
            FILE_ACTION_ADDED => Some(Action::Added),
            FILE_ACTION_REMOVED => Some(Action::Removed),
            FILE_ACTION_RENAMED_OLD_NAME => Some(Action::RenamedOld),
            FILE_ACTION_RENAMED_NEW_NAME => Some(Action::RenamedNew),
            _ => None,
        };
        if let Some(action) = act {
            let units: Vec<u16> = buf[off + 12..name_end].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
            out.push(Change { action, path: String::from_utf16_lossy(&units) });
        }
        if next_off == 0 { break; }
        off += next_off;
    }
    out
}

pub(crate) enum WatchEvent {
    Changes(Vec<Change>),
    Timeout,
    Overflow,
    Error(u32),
}

pub(crate) struct DirWatch {
    dir: HANDLE,
    event: HANDLE,
    ov: Box<OVERLAPPED>,
    buf: Box<[u64]>,
    pending: bool,
}

// SAFETY: `DirWatch` exclusively owns its Win32 handles, heap-pinned `OVERLAPPED`, and buffer.
unsafe impl Send for DirWatch {}

impl DirWatch {
    // Windows fixes the queue capacity on the first read per handle. Retry on a fresh handle.
    // `bytes` is for a local drive (`pace.rs`); Windows documents no upper limit there, only 64 KiB over a network.
    fn open(root_wide: &[u16], drive_type: u32, bytes: usize) -> Result<Self, u32> {
        // Network directory notifications are limited to 64 KiB. Treat unknown drives conservatively.
        if drive_type != crate::common::DRIVE_FIXED {
            return Self::open_sized(root_wide, COMPAT_BYTES);
        }
        Self::open_sized(root_wide, bytes)
            .or_else(|_| Self::open_sized(root_wide, WATCH_BYTES))
            .or_else(|_| Self::open_sized(root_wide, COMPAT_BYTES))
    }

    fn open_sized(root_wide: &[u16], bytes: usize) -> Result<Self, u32> {
        let dir = unsafe {
            CreateFileW(root_wide.as_ptr(), FILE_LIST_DIRECTORY, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED, ptr::null_mut())
        };
        if dir == INVALID_HANDLE_VALUE { return Err(unsafe { GetLastError() }); }
        let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if event.is_null() {
            let err = unsafe { GetLastError() };
            unsafe { CloseHandle(dir) };
            return Err(err);
        }
        let mut w = Self {
            dir,
            event,
            ov: Box::new(unsafe { std::mem::zeroed() }),
            buf: vec![0u64; bytes / 8].into_boxed_slice(),
            pending: false,
        };
        w.arm()?;
        Ok(w)
    }

    pub(crate) fn open_drive(drive: char, bytes: usize) -> Result<Self, u32> {
        let root: Vec<u16> = format!("\\\\?\\{drive}:\\").encode_utf16().chain([0]).collect();
        let volume = [drive as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: volume is a NUL-terminated drive root and lives through the call.
        Self::open(&root, unsafe { GetDriveTypeW(volume.as_ptr()) }, bytes)
    }

    fn arm(&mut self) -> Result<(), u32> {
        unsafe {
            ResetEvent(self.event);
            *self.ov = std::mem::zeroed();
            self.ov.hEvent = self.event;
            let ok = ReadDirectoryChangesW(self.dir, self.buf.as_mut_ptr().cast(), (self.buf.len() * 8) as u32, 1, WATCH_FILTER, ptr::null_mut(), &mut *self.ov, None);
            if ok == 0 { return Err(GetLastError()); }
        }
        self.pending = true;
        Ok(())
    }

    /// Waits up to `timeout_ms` (or `INFINITE`) for the next batch of directory change events.
    pub(crate) fn recv(&mut self, timeout_ms: u32) -> WatchEvent {
        if !self.pending {
            if let Err(err) = self.arm() {
                return if err == ERROR_NOTIFY_ENUM_DIR { WatchEvent::Overflow } else { WatchEvent::Error(err) };
            }
        }
        match unsafe { WaitForSingleObject(self.event, timeout_ms) } {
            WAIT_TIMEOUT => WatchEvent::Timeout,
            WAIT_OBJECT_0 => {
                let mut bytes = 0u32;
                let ok = unsafe { GetOverlappedResult(self.dir, &*self.ov, &mut bytes, 1) };
                self.pending = false;
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    return if err == ERROR_NOTIFY_ENUM_DIR { WatchEvent::Overflow } else { WatchEvent::Error(err) };
                }
                if bytes == 0 { return WatchEvent::Overflow; }
                let raw = unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), (bytes as usize).min(self.buf.len() * 8)) };
                let changes = parse_notify(raw);
                // Re-arm immediately so changes arriving while we update the index stay buffered.
                let _ = self.arm();
                WatchEvent::Changes(changes)
            }
            _ => WatchEvent::Error(unsafe { GetLastError() }),
        }
    }
}

impl Drop for DirWatch {
    fn drop(&mut self) {
        unsafe {
            if self.pending {
                CancelIoEx(self.dir, &*self.ov);
                let mut n = 0u32;
                GetOverlappedResult(self.dir, &*self.ov, &mut n, 1);
                self.pending = false;
            }
            CloseHandle(self.event);
            CloseHandle(self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::{tracker::RefsTracker, walk::walk_root};
    use std::os::windows::ffi::OsStrExt;

    fn notify_record(next_off: u32, action: u32, name: &str) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let name_bytes = (units.len() * 2) as u32;
        let mut b = Vec::new();
        b.extend_from_slice(&next_off.to_le_bytes());
        b.extend_from_slice(&action.to_le_bytes());
        b.extend_from_slice(&name_bytes.to_le_bytes());
        for u in units {
            b.extend_from_slice(&u.to_le_bytes());
        }
        if next_off > 0 {
            b.resize(next_off as usize, 0);
        }
        b
    }

    #[test]
    fn parse_notify_decodes_actions_and_rejects_malformed() {
        let mut buf = Vec::new();
        buf.extend(notify_record(32, FILE_ACTION_ADDED, "a\\b.rs"));
        buf.extend(notify_record(40, FILE_ACTION_MODIFIED, "ignored.txt"));
        buf.extend(notify_record(40, FILE_ACTION_RENAMED_OLD_NAME, "old.rs"));
        buf.extend(notify_record(0, FILE_ACTION_RENAMED_NEW_NAME, "нов.rs"));
        assert_eq!(
            parse_notify(&buf),
            vec![
                Change { action: Action::Added, path: "a\\b.rs".into() },
                Change { action: Action::RenamedOld, path: "old.rs".into() },
                Change { action: Action::RenamedNew, path: "нов.rs".into() },
            ]
        );
        // Truncated or odd-length buffers stop safely without panicking.
        assert!(parse_notify(&[]).is_empty());
        assert!(parse_notify(&buf[..10]).is_empty());
        let mut odd = notify_record(0, FILE_ACTION_ADDED, "x");
        odd[8..12].copy_from_slice(&3u32.to_le_bytes());
        assert!(parse_notify(&odd).is_empty());
    }

    // Protects: edits arriving while the ReFS indexer is busy applying the previous batch.
    // Detects: a lost or incomplete burst exceeding the old 64 KiB queue.
    // Needs: a writable local Windows temp directory. Breadcrumb: plugins/rust-search/src/refs/watch.rs.
    #[test]
    fn local_watch_retains_a_burst_across_reads() -> io::Result<()> {
        let dir = env::temp_dir().join(format!("rs-refs-burst-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let run = || -> io::Result<()> {
            let mut root: Vec<u16> = "\\\\?\\".encode_utf16().collect();
            root.extend(dir.as_os_str().encode_wide());
            root.extend([b'\\' as u16, 0]);
            let open = |kind| DirWatch::open(&root, kind, WATCH_BYTES).map_err(|e| io::Error::from_raw_os_error(e as i32));
            // Exercise unknown and remote policy on the same fixture without accessing a share.
            for kind in [0, 4] {
                if std::mem::size_of_val(&*open(kind)?.buf) != 64 * 1024 {
                    return Err(io::Error::other("incompatible directory buffer"));
                }
            }
            let mut watch = open(crate::common::DRIVE_FIXED)?;
            let mut pending = std::collections::BTreeSet::new();
            // Fill the queue before consuming even the first completion.
            for i in 0..384 {
                let name = format!("{i:03}-{}", "a".repeat(96));
                File::create_new(dir.join(&name))?;
                pending.insert(name);
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while !pending.is_empty() && Instant::now() < deadline {
                match watch.recv(200) {
                    WatchEvent::Changes(changes) => {
                        for change in changes {
                            if change.action == Action::Added { pending.remove(&change.path); }
                        }
                    }
                    WatchEvent::Overflow => return Err(io::Error::other("burst overflow")),
                    WatchEvent::Error(e) => return Err(io::Error::from_raw_os_error(e as i32)),
                    WatchEvent::Timeout => {}
                }
            }
            if !pending.is_empty() { return Err(io::Error::other("missing file events")); }
            Ok(())
        };
        let result = run();
        for i in 0..384 {
            let file = dir.join(format!("{i:03}-{}", "a".repeat(96)));
            if file.try_exists()? { fs::remove_file(file)?; }
        }
        fs::remove_dir(dir)?;
        result
    }

    // Protects: the larger watch a drive gets after an overflow keeps a burst the first size loses (the positive
    // control), so Windows really does take a queue above 512 KiB.
    #[test]
    fn a_larger_watch_keeps_a_burst_the_first_size_loses() {
        let dir = env::temp_dir().join(format!("rs-refs-big-burst-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut root: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        root.extend(dir.as_os_str().encode_wide());
        root.extend([b'\\' as u16, 0]);
        let open = |bytes| DirWatch::open(&root, crate::common::DRIVE_FIXED, bytes).expect("open watch");
        let mut pace = crate::refs::pace::Pace::default();
        let mut small = open(pace.watch_bytes());
        pace.overflow(Duration::ZERO);
        let mut large = open(pace.watch_bytes());
        // About 850 KB of notifications, queued before either watch is read.
        const FILES: usize = 4000;
        for i in 0..FILES {
            File::create_new(dir.join(format!("{i:04}-{}", "a".repeat(96)))).unwrap();
        }
        let added = |watch: &mut DirWatch| {
            let mut n = 0;
            loop {
                match watch.recv(500) {
                    WatchEvent::Changes(changes) => n += changes.iter().filter(|c| c.action == Action::Added).count(),
                    WatchEvent::Overflow => break (n, true),
                    WatchEvent::Timeout => break (n, false),
                    WatchEvent::Error(e) => panic!("watch error {e}"),
                }
            }
        };
        let (kept_small, kept_large) = (added(&mut small), added(&mut large));
        drop((small, large));
        let _ = fs::remove_dir_all(&dir);
        assert!(kept_small.1, "the burst fits the first size: nothing is tested ({kept_small:?})");
        assert_eq!(kept_large, (FILES, false));
    }

    fn drain_until(watch: &mut DirWatch, idx: &mut Index, tr: &mut RefsTracker, check: impl Fn(&Index) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !check(idx) {
            assert!(Instant::now() < deadline, "timed out waiting for directory change notification");
            if let WatchEvent::Changes(c) = watch.recv(200) {
                tr.apply(idx, &c);
            }
        }
    }

    #[test]
    fn dir_watch_tracks_live_filesystem_changes_into_index() {
        let dir = env::temp_dir().join(format!("rs-refs-live-watch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut root: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        root.extend(dir.as_os_str().encode_wide());
        root.extend([b'\\' as u16, 0]);

        let mut watch = DirWatch::open(&root, crate::common::DRIVE_FIXED, WATCH_BYTES).expect("open watch");
        let mut idx = walk_root(root, "watch-test", 2).unwrap();
        let mut tr = RefsTracker::from_index(&idx);

        fs::write(dir.join("alpha.txt"), "1").unwrap();
        fs::create_dir_all(dir.join("folder")).unwrap();
        fs::write(dir.join("folder").join("beta.rs"), "2").unwrap();
        drain_until(&mut watch, &mut idx, &mut tr, |i| {
            query(i, 'E', &["alpha.txt".into()], &[]).1 == 1 && query(i, 'E', &["beta.rs".into()], &[]).1 == 1
        });
        assert_eq!(query(&idx, 'E', &["beta.rs".into()], &[]).0, vec![r"E:\folder\beta.rs"]);

        fs::rename(dir.join("alpha.txt"), dir.join("alpha_renamed.txt")).unwrap();
        fs::rename(dir.join("folder"), dir.join("folder_moved")).unwrap();
        drain_until(&mut watch, &mut idx, &mut tr, |i| {
            query(i, 'E', &["alpha.txt".into()], &[]).1 == 0
                && query(i, 'E', &["alpha_renamed.txt".into()], &[]).1 == 1
                && query(i, 'E', &["beta.rs".into()], &[]).0 == vec![r"E:\folder_moved\beta.rs"]
        });

        fs::remove_file(dir.join("alpha_renamed.txt")).unwrap();
        fs::remove_dir_all(dir.join("folder_moved")).unwrap();
        drain_until(&mut watch, &mut idx, &mut tr, |i| {
            query(i, 'E', &["alpha_renamed.txt".into()], &[]).1 == 0 && query(i, 'E', &["beta.rs".into()], &[]).1 == 0
        });

        drop(watch);
        let _ = fs::remove_dir_all(&dir);
    }
}
