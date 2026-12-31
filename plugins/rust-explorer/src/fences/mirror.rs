use super::*;
use std::collections::HashSet;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{INVALID_HANDLE_VALUE, WAIT_TIMEOUT},
    Storage::FileSystem::{FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FindCloseChangeNotification, FindFirstChangeNotificationW},
    System::Threading::WaitForSingleObject,
};

/// One non-recursive notification per mapped sheet. Poll it without blocking the desktop
/// thread. Periodically reopen by path in case the directory itself was replaced.
pub(super) struct FolderWatch {
    handle: isize,
    started: Instant,
}

impl FolderWatch {
    fn open(folder: &Path) -> Option<Self> {
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<_> = folder.as_os_str().encode_wide().chain([0]).collect();
        let mask = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME;
        let handle = unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, mask) };
        (handle != INVALID_HANDLE_VALUE).then(|| Self { handle: handle as isize, started: Instant::now() })
    }

    fn quiet(&self) -> bool {
        self.started.elapsed() < Duration::from_secs(60)
            && unsafe { WaitForSingleObject(self.handle as _, 0) == WAIT_TIMEOUT }
    }
}

impl Drop for FolderWatch {
    fn drop(&mut self) {
        unsafe { FindCloseChangeNotification(self.handle as _); }
    }
}

/// Generated title of a blank items sheet at 1-based tab position `n`, shared by "+", the New sheet menu item and
/// conversion of a folder mirror back to an ordinary storage sheet.
pub(crate) fn default_sheet_title(n: usize) -> String { format!("{} {}", t!("Вкладка", "Fence", de: "Fence", zh: "收纳格", es: "Valla", tw: "收納格", pl: "Zagroda"), n) }

/// Default tab title for a newly mapped folder: its own final path component (e.g. `示例资料`), so the mirror is
/// recognizable without the user renaming the blank sheet first. Drive roots have no file name and keep the title.
pub(crate) fn folder_sheet_title(folder: &Path) -> Option<String> {
    folder.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty())
}

/// A mirrored folder's direct children, each with whether it is a folder. `std::fs::read_dir` follows the sync-root / reparse
/// paths used by OneDrive and lists cloud-placeholder names without downloading file contents. Names are sorted
/// case-insensitively so the wall does not reshuffle between enumerations. None on an unavailable folder: the caller
/// keeps its last successfully loaded names.
fn folder_entries(folder: &Path) -> Option<Vec<(String, bool)>> {
    let rd = fs::read_dir(folder).ok()?;
    let mut entries = Vec::new();
    for entry in rd {
        let entry = entry.ok()?;
        let dir = entry.metadata().is_ok_and(|m| m.file_attributes() & 0x10 != 0); // from the listing, no second question
        entries.push((entry.file_name().to_string_lossy().into_owned(), dir));
    }
    entries.sort_by_cached_key(|e| (e.0.to_lowercase(), e.0.clone()));
    Some(entries)
}

#[cfg(test)]
pub(crate) fn folder_names(folder: &Path) -> Option<Vec<String>> { folder_entries(folder).map(|e| e.into_iter().map(|e| e.0).collect()) }

/// Reconciles a live folder listing with the sheet's remembered display order: members still present keep their
/// positions (including a manual drag or menu sort), names that disappeared are dropped, and newly created files are
/// appended in the folder's case-insensitive name order.
pub(crate) fn merge_folder_order(existing: &[String], current_alpha: &[String]) -> Vec<String> {
    let mut remaining: std::collections::HashSet<&str> = current_alpha.iter().map(String::as_str).collect();
    let mut order: Vec<String> = existing.iter().filter(|n| remaining.remove(n.as_str())).cloned().collect();
    for name in current_alpha { if remaining.remove(name.as_str()) { order.push(name.clone()); } }
    order
}

/// What is kept of a mirrored folder besides its names, while the session runs.
#[derive(Default)]
pub(crate) struct Mirror {
    /// The names that are folders: a fence on a share or slow drive draws their icon without asking.
    pub(super) dirs: HashSet<String>,
    /// After a read that failed: not before this, and the pause that led to it.
    retry: Option<(Instant, Duration)>,
}

/// The pause before an unavailable folder is read again: none at first (it may only have been replaced), then growing.
fn next_pause(last: Option<Duration>) -> Duration {
    match last {
        None => Duration::ZERO,
        Some(Duration::ZERO) => Duration::from_secs(4),
        Some(p) => (p * 2).min(Duration::from_secs(60)),
    }
}

/// Whether a mirrored folder is to be read: not while its watch is quiet, nor before the pause after a failure is over.
fn wants_read(sheet: &Sheet, now: Instant) -> bool {
    !sheet.watch.as_ref().is_some_and(FolderWatch::quiet) && sheet.mirror.retry.is_none_or(|(at, _)| now >= at)
}

/// The mirrored folders, each once. `now`: only those that want to be read; two sheets of one folder share its watch.
fn folders_to_read<'a>(sheets: impl Iterator<Item = &'a Sheet>, now: Option<Instant>) -> Vec<PathBuf> {
    let mut all: Vec<(PathBuf, bool)> = Vec::new();
    for sheet in sheets {
        let Some(folder) = sheet.folder.as_ref() else { continue };
        let wants = now.is_none_or(|now| wants_read(sheet, now));
        match all.iter_mut().find(|f| f.0 == *folder) {
            Some(f) => f.1 &= wants,
            None => all.push((folder.clone(), wants)),
        }
    }
    all.into_iter().filter(|f| f.1).map(|f| f.0).collect()
}

/// A folder as it was read, and the watch armed before, so that a change during the reading triggers another pass.
fn read_folder(folder: &Path) -> (Option<Vec<(String, bool)>>, Option<FolderWatch>) {
    let watch = FolderWatch::open(folder);
    let entries = folder_entries(folder);
    let watch = watch.filter(|_| entries.is_some()); // unavailable: the next try arms again
    (entries, watch)
}

/// Puts what was read into the sheet, preserving the remembered relative order. True when the visible membership or
/// order changed.
fn apply(sheet: &mut Sheet, entries: Option<&[(String, bool)]>, watch: Option<FolderWatch>, now: Instant) -> bool {
    sheet.watch = watch;
    let Some(entries) = entries else {
        let pause = next_pause(sheet.mirror.retry.map(|r| r.1));
        sheet.mirror.retry = Some((now + pause, pause));
        return false;
    };
    sheet.mirror.retry = None;
    sheet.mirror.dirs = entries.iter().filter(|e| e.1).map(|e| e.0.clone()).collect();
    let current: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
    let names = merge_folder_order(&sheet.items, &current);
    if sheet.items == names { return false; }
    sheet.items = names;
    true
}

/// Reading and applying in one go, as a worker and the desktop do between them.
#[cfg(test)]
pub(crate) fn refresh_sheet_folder(sheet: &mut Sheet) -> bool {
    let Some(folder) = sheet.folder.as_deref() else { return false };
    let (entries, watch) = read_folder(folder);
    apply(sheet, entries.as_deref(), watch, Instant::now())
}

#[cfg(test)]
fn poll_sheet_folder(sheet: &mut Sheet) -> bool {
    wants_read(sheet, Instant::now()) && refresh_sheet_folder(sheet)
}

/// The workers of the mirrored folders.
static READING: readers::Readers = Mutex::new(Vec::new());

/// On a worker: reads `folder` with no lock held, then gives it to the sheets that still mirror it.
fn read_into_fences(folder: &Path) {
    let (entries, mut watch) = read_folder(folder);
    let now = Instant::now();
    let mut changed = vec![];
    let mut old = vec![]; // closed once the lock is gone: closing can wait for the share
    if let Ok(mut fences) = FENCES.lock() {
        for f in fences.iter_mut() {
            let mut dirty = false;
            let mut active_changed = false;
            for (k, sh) in f.sheets.iter_mut().enumerate() {
                if sh.folder.as_deref() != Some(folder) { continue; }
                let dirs = sh.mirror.dirs.clone();
                old.extend(sh.watch.take());
                if apply(sh, entries.as_deref(), watch.take(), now) {
                    dirty = true;
                    if k == f.active { active_changed = true; }
                }
                dirty |= sh.mirror.dirs != dirs;
            }
            if active_changed { f.sel.borrow_mut().clear(); }
            if dirty { changed.push(f.hwnd.get()); }
        }
    }
    invalidate_hwnds(&changed);
}

/// Initial load and explicit drops need a new listing even before a notification arrives. It comes from workers: the
/// desktop's thread never reads a mirrored folder.
pub(crate) fn refresh_folder_sheets() { read_folder_sheets(None); }

/// The desktop's 2 s tick.
pub(crate) fn poll_folder_sheets() { read_folder_sheets(Some(Instant::now())); }

fn read_folder_sheets(now: Option<Instant>) {
    let Ok(fences) = FENCES.lock() else { return };
    let sheets = || fences.iter().flat_map(|f| f.sheets.iter());
    let (due, mirrored) = (folders_to_read(sheets(), now), folders_to_read(sheets(), None));
    drop(fences);
    readers::keep(&READING, &mirrored); // a folder no sheet mirrors any more loses its worker
    // asked by name (no `now`), a folder being read is read again: the reading may have begun before the change
    for folder in due { readers::ask(&READING, folder, now.is_none(), read_into_fences); }
}

/// Sorts a sheet's items in place with the same `listing::sort_rows` rules and real file metadata as the desktop's
/// right-click "Sort icons by …" commands: folders first, ascending, by name / modification time / size. For mirrors
/// this starts from the live folder metadata; for storage sheets from the real desktop files. True when order changed.
pub(crate) fn sort_sheet_items(sheet: &mut Sheet, col: usize) -> bool {
    if sheet.items.len() < 2 { return false; }
    let before = sheet.items.clone();
    let mut rows: Vec<Row> = sheet.items.iter().map(|name| {
        let path = item_path(sheet, name);
        let md = fs::metadata(&path).ok();
        let dir = md.as_ref().is_some_and(|m| m.is_dir());
        let size = if dir { SIZE_UNKNOWN } else { md.as_ref().map_or(0, |m| m.len()) };
        let time = md.as_ref().map_or(0, |m| m.last_write_time());
        let avail = crate::availability::state_at(&path, md.as_ref().map_or(0, |m| m.file_attributes()));
        Row { avail, display_date: None, name: name.clone(), dir, size, time, icon: -1, thumb: -2, hdr: false, grp: -1 }
    }).collect();
    crate::listing::sort_rows(&mut rows, col, true, None);
    sheet.items = rows.into_iter().map(|r| r.name).collect();
    let changed = sheet.items != before;
    // A sort that produced no movement still materializes the chosen order for a mirror whose runtime list had not
    // yet been persisted; the caller saves on any successful invocation below.
    changed
}

/// The real path of an item name: a folder sheet's folder, else the first desktop folder (the user's, then the
/// public one) that holds the name — the listing merges both, so a fence may hold either kind.
pub(crate) fn item_path(sheet: &Sheet, name: &str) -> PathBuf {
    if let Some(d) = sheet.dir() { return d.join(name); }
    let dirs = sh::desktop_dirs();
    // painting asks this: a desktop redirected to a share or slow drive is not asked
    for d in &dirs { let p = d.join(name); if !winrust_common::location::of(d).slow() && p.exists() { return p; } }
    dirs.first().map_or_else(|| PathBuf::from(name), |d| d.join(name))
}

#[cfg(test)]
mod watch_tests {
    use super::*;

    struct OwnedDir(PathBuf);
    impl OwnedDir {
        fn new(tag: &str) -> std::io::Result<Self> {
            let base = std::env::temp_dir();
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            for seq in 0u32..1000 {
                let p = base.join(format!("winrust-fence-{tag}-{}-{stamp}-{seq}", std::process::id()));
                match fs::create_dir(&p) {
                    Ok(()) => return Ok(Self(p)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "could not allocate unique temp dir"))
        }
    }
    impl Drop for OwnedDir {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn idle_poll_keeps_the_watch_and_name_changes_refresh_the_sheet() -> std::io::Result<()> {
        let owned = OwnedDir::new("watch")?;
        let dir = &owned.0;
        fs::write(dir.join("b"), "")?;
        let mut sheet = Sheet::new("mirror");
        sheet.folder = Some(dir.clone());
        assert!(poll_sheet_folder(&mut sheet));
        let started = sheet.watch.as_ref().ok_or_else(|| std::io::Error::other("missing watch"))?.started;
        for _ in 0..30 { assert!(!poll_sheet_folder(&mut sheet)); }
        assert_eq!(sheet.watch.as_ref().map(|w| w.started), Some(started));

        let refresh = |sheet: &mut Sheet| -> std::io::Result<()> {
            let watch = sheet.watch.as_ref().ok_or_else(|| std::io::Error::other("missing watch"))?;
            assert_eq!(unsafe { WaitForSingleObject(watch.handle as _, 2000) }, 0);
            assert!(poll_sheet_folder(sheet));
            Ok(())
        };
        fs::create_dir(dir.join("a"))?;
        refresh(&mut sheet)?;
        assert_eq!(sheet.items, ["b", "a"]);
        fs::rename(dir.join("b"), dir.join("c"))?;
        refresh(&mut sheet)?;
        assert_eq!(sheet.items, ["a", "c"]);
        fs::remove_dir(dir.join("a"))?;
        refresh(&mut sheet)?;
        assert_eq!(sheet.items, ["c"]);

        // Watch expiry (>60s) reopens cleanly without spurious refresh.
        sheet.watch.as_mut().ok_or_else(|| std::io::Error::other("missing watch"))?.started -= Duration::from_secs(61);
        assert!(!poll_sheet_folder(&mut sheet));
        assert!(sheet.watch.as_ref().is_some_and(FolderWatch::quiet));

        // Watch loss (None) and forced refresh pick up out-of-band changes.
        sheet.watch = None;
        fs::write(dir.join("d"), "")?;
        assert!(refresh_sheet_folder(&mut sheet));
        assert_eq!(sheet.items, ["c", "d"]);
        assert!(sheet.watch.is_some());

        // Failed enumeration keeps the last loaded items and clears the watch for retry.
        drop(sheet.watch.take());
        fs::remove_dir_all(dir)?;
        assert!(!refresh_sheet_folder(&mut sheet));
        assert_eq!(sheet.items, ["c", "d"]);
        assert!(sheet.watch.is_none());

        // Recovery after folder reappears restores items and re-arms the watch.
        fs::create_dir(dir)?;
        fs::write(dir.join("e"), "")?;
        assert!(poll_sheet_folder(&mut sheet));
        assert_eq!(sheet.items, ["e"]);
        assert!(sheet.watch.is_some());
        Ok(())
    }

    #[test]
    fn an_unavailable_folder_is_read_less_and_less_often() {
        let start = Instant::now();
        let mut sheet = Sheet::new("mirror");
        sheet.folder = Some(PathBuf::from(r"G:\gone"));
        let mut pauses = vec![];
        for _ in 0..8 {
            apply(&mut sheet, None, None, start);
            pauses.push(sheet.mirror.retry.map_or(999, |r| r.1.as_secs()));
        }
        assert_eq!(pauses, [0, 4, 8, 16, 32, 60, 60, 60]);
        assert!(!wants_read(&sheet, start + Duration::from_secs(59)));
        assert!(wants_read(&sheet, start + Duration::from_secs(60)));
        assert!(folders_to_read(std::iter::once(&sheet), Some(start)).is_empty());
        assert_eq!(folders_to_read(std::iter::once(&sheet), None), [PathBuf::from(r"G:\gone")], "asked for by name");
        apply(&mut sheet, Some(&[("sub".into(), true), ("a".into(), false)]), None, start);
        assert!(wants_read(&sheet, start) && sheet.mirror.dirs.contains("sub") && !sheet.mirror.dirs.contains("a"));
    }

    #[test]
    fn two_sheets_of_one_folder_read_it_once() {
        let mut sheet = Sheet::new("mirror");
        sheet.folder = Some(PathBuf::from(r"G:\same"));
        let other = { let mut s = Sheet::new("again"); s.folder = sheet.folder.clone(); s };
        assert_eq!(folders_to_read([&sheet, &other].into_iter(), Some(Instant::now())), [PathBuf::from(r"G:\same")]);
    }

    /// A fence on the desktop that mirrors `folder`, until dropped.
    struct OnDesktop(PathBuf, #[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl OnDesktop {
        fn new(folder: &Path) -> OnDesktop {
            let alone = FENCES_TEST.lock().unwrap_or_else(|e| e.into_inner());
            let mut sheet = Sheet::new("mirror");
            sheet.folder = Some(folder.into());
            let fence = Fence { sheets: vec![sheet], active: 0, x: 0, y: 0, w: 300, h: 260, hwnd: std::cell::Cell::new(0), sel: Default::default() };
            FENCES.lock().unwrap().push(fence);
            OnDesktop(folder.into(), alone)
        }

        fn remove(&self) {
            if let Ok(mut f) = FENCES.lock() { f.retain(|f| !f.sheets.iter().any(|s| s.folder.as_ref() == Some(&self.0))); }
        }

        fn sheet<R>(&self, look: impl FnOnce(&Sheet) -> R) -> R {
            let found = FENCES.lock().unwrap().iter().flat_map(|f| &f.sheets).find(|s| s.folder.as_ref() == Some(&self.0)).map(look);
            found.expect("the mirror") // not under the lock
        }

        /// The first read, as the desktop's tick asks for it; then long enough for a thread that ends after it to be gone.
        fn read_once(&self) {
            poll_folder_sheets();
            until("never read", || self.sheet(|s| !s.items.is_empty()));
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    impl Drop for OnDesktop {
        fn drop(&mut self) { self.remove(); }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Windows cancels a change notification when the thread that asked for it ends, and signals the handle at once.
    #[test]
    fn a_folder_read_by_a_worker_is_not_read_again_while_nothing_changes() -> std::io::Result<()> {
        let owned = OwnedDir::new("quiet")?;
        fs::write(owned.0.join("a"), "")?;
        let fence = OnDesktop::new(&owned.0);
        fence.read_once();
        let watch = || fence.sheet(|s| s.watch.as_ref().map(|w| (w.quiet(), w.started)));
        let armed = watch();
        assert!(armed.is_some_and(|w| w.0), "the watch is signalled with nothing changed");
        poll_folder_sheets();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(watch(), armed, "a quiet folder was read again");
        fence.remove();
        poll_folder_sheets();
        assert!(!readers::serves(&READING, &owned.0), "the worker of a folder no sheet mirrors stays");
        Ok(())
    }

    #[test]
    fn a_change_in_a_mirrored_folder_is_noticed_at_the_next_tick() -> std::io::Result<()> {
        let owned = OwnedDir::new("noticed")?;
        fs::write(owned.0.join("a"), "")?;
        let fence = OnDesktop::new(&owned.0);
        fence.read_once();
        fs::write(owned.0.join("b"), "")?;
        until("the change is not read", || {
            poll_folder_sheets();
            fence.sheet(|s| s.items == ["a", "b"])
        });
        Ok(())
    }

    #[test]
    fn folder_names_sorts_case_insensitively_with_deterministic_tie_break() -> std::io::Result<()> {
        let owned = OwnedDir::new("sort")?;
        for name in ["zeta", "Alpha", "beta", "alpha_2"] {
            fs::write(owned.0.join(name), "")?;
        }
        assert_eq!(folder_names(&owned.0), Some(vec!["Alpha".into(), "alpha_2".into(), "beta".into(), "zeta".into()]));
        Ok(())
    }
}
