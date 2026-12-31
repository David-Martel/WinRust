//! rust-explorer: a folder window follows its folder. The active folder is looked at again and again rather than watched: an open
//! handle on it would keep its parent folders from being renamed and its drive from being ejected.

use super::load::load_rows;
use super::pace;
use super::poll::{View, slow_dir, snapshot};
use super::reader::{Answer, front};
use super::rows::{rows_changed_from, rows_sorted, rows_sorted_complete};
use super::select::{selected, selection_indices};
use super::pictures;
use crate::lanes::{self, Lanes};
use crate::*;
use std::cell::Cell;
use std::sync::atomic::AtomicU32;
use std::time::{Duration, Instant, SystemTime};
use winrust_common::location;

/// A fresh snapshot of the folder on screen; `print`: of its files' sizes and times.
pub(crate) struct Changed { view: View, now: Option<SystemTime>, rows: Vec<Row>, slow: bool, print: u64 }

thread_local! {
    static LAST_LOOK: Cell<Option<Instant>> = const { Cell::new(None) }; // when the local folder was last read for files changed in place
    static SHOWN: Cell<(u32, u64)> = const { Cell::new((0, 0)) }; // the listing and the `print` its rows were compared with last
}
static LOOK_MS: AtomicU32 = AtomicU32::new(0); // how long reading the folder took then
static POLLS: Lanes = Lanes::new("poll");

/// A file written in place leaves the folder's own time alone, so its size and date show only when the folder is read again:
/// so seldom that it takes 1 % of the time.
fn look_due(last: Option<Instant>, now: Instant, took_ms: u32) -> bool {
    last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(took_ms as u64 * 100))
}

/// Tells one state of the files from another. Folders carry (name, time, availability): their sizes are counted apart.
fn print_of(rows: &[Row]) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    for r in rows {
        if r.dir { (&r.name, true, r.time, r.avail).hash(&mut h); }
        else { (&r.name, false, r.size, r.time, r.avail).hash(&mut h); }
    }
    h.finish()
}

/// `dir` was deleted or renamed. A share or a drive that is away with all its folders does not count: it can come back.
pub(super) fn gone(dir: &Path) -> bool {
    exact::metadata(dir).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) && dir.ancestors().last().is_some_and(Path::is_dir)
}

/// One look at the folder on screen, done on the worker of its volume: a folder that hangs stops the looks there only.
struct Poll { view: View, slow: bool, look: bool, shown: (u32, u64), hw: isize, seen: Option<SystemTime> }

fn run_poll(job: Poll) {
    let Poll { view, slow, look, shown, hw, seen } = job;
    if !wm::LISTING.is_live(view.era) { return; }
    let start = Instant::now();
    // a slow folder must be read to its end: an enumeration that stops partway would take rows off the screen
    let read = || if slow { rows_sorted_complete(&view.dir, view.sort) } else { rows_sorted(&view.dir, view.sort) };
    let found = snapshot(slow, look, seen, || changed_at(&view.dir), read);
    if slow { pace::listed(&view.dir, start.elapsed(), found.is_some()); }
    let Some((now, rows)) = found else {
        if !gone(&view.dir) { return; }
        std::thread::sleep(Duration::from_secs(1)); // a build can delete its folder only to make it again
        if gone(&view.dir) && wm::LISTING.is_live(view.era) { let _ = wm::ROWS.post(hw, Answer::Gone(view)); }
        return;
    };
    if !wm::LISTING.is_live(view.era) { return; }
    let print = print_of(&rows);
    if !slow {
        LOOK_MS.store(start.elapsed().as_millis() as u32, Relaxed);
        if now == seen && shown == (view.era, print) { return; } // the usual case: nothing happened
    }
    let _ = wm::ROWS.post(hw, Answer::Changed(Changed { view, now, rows, slow, print }));
}

/// Poll the active folder without keeping an open handle. Each volume has a worker of its own.
pub(crate) unsafe fn refresh_if_changed(h: HWND) { unsafe {
    // a running copy / move / delete already owns the disks and reloads the list when it posts WM_JOB
    if RENAMING.load(Relaxed) || jobs::busy() || super::loading() { return; }
    let (list, dir) = ST.with_borrow(|st| (st.list, st.dir.clone()));
    if IsIconic(h) == 0 && ui::refresh_capacity() {
        if showing_drives() { InvalidateRect(list, ptr::null(), 0); } // This PC draws free space from the drive table: no reload, the selection stays
        if showing_drives() || dir.parent().is_none() { details::refresh(); }
    }
    if ui::searching() || no_folder(&dir) || sh::is_portable(&dir) || unc_server(&dir).is_some() || in_zip() { return; }
    let Some(slow) = slow_dir(&dir, location::of) else { return; };
    let now = Instant::now();
    if slow && !pace::due(&dir, now) { return; }
    if !slow && IsIconic(h) == 0 { super::size_watch::refresh(h, &dir); }
    let volume = lanes::key(&dir);
    if POLLS.busy(&volume) { return; }
    if !slow && folder_dates::tick(&dir) {
        ABSORB_POLLS.set(0);
        SEEN_CHANGE.set(None);
    }
    let look = !slow && IsIconic(h) == 0 && look_due(LAST_LOOK.get(), now, LOOK_MS.load(Relaxed));
    let view = View { era: wm::LISTING.current(), dir, sort: sorted_by() };
    let job = Poll { view, slow, look, shown: SHOWN.get(), hw: h as isize, seen: SEEN_CHANGE.get() };
    if POLLS.run(&volume, move || run_poll(job)) && look { LAST_LOOK.set(Some(now)); }
}}

/// The folder still holds exactly the names on screen (folded groups included): nothing but our own rename happened.
fn same_names(fresh: &[Row]) -> bool {
    let names: std::collections::HashSet<&str> = fresh.iter().map(|r| r.name.as_str()).collect();
    ST.with_borrow(|st| {
        let mut shown = st.rows.iter().filter(|r| !r.hdr).chain(st.hidden.iter().flatten());
        let mut n = 0;
        shown.all(|r| { n += 1; names.contains(r.name.as_str()) }) && n == names.len()
    })
}

fn sorted_by() -> (usize, bool) { (SORT_COL.load(Relaxed), SORT_ASC.load(Relaxed)) }

/// The rows (by number) and folded rows whose file has another size, time or availability in `fresh` take them; folders
/// take an availability-only change too. Returns those numbers and whether any availability changed. The order stays:
/// a file being written must not jump about in a list sorted by date.
fn update(st: &mut State, fresh: &[Row]) -> (Vec<usize>, bool) {
    let fresh: std::collections::HashMap<&str, &Row> = fresh.iter().filter(|r| !r.hdr).map(|r| (r.name.as_str(), r)).collect();
    let mut free = Vec::new();
    let mut dirty_paths = Vec::new();
    let mut avail_changed = false;
    let dir = st.dir.clone();
    let mut take = |r: &mut Row| {
        let Some(f) = fresh.get(r.name.as_str()).filter(|f| !r.hdr && f.dir == r.dir) else { return false };
        if r.dir {
            if f.avail == r.avail { return false; }
            r.avail = f.avail;
            avail_changed = true;
            return true;
        }
        if (f.size, f.time, f.avail) == (r.size, r.time, r.avail) { return false; }
        let media = (f.size, f.time) != (r.size, r.time);
        if f.avail != r.avail { avail_changed = true; r.avail = f.avail; }
        if !media { return true; }
        (r.size, r.time, r.display_date) = (f.size, f.time, f.display_date);
        if r.thumb >= 0 { free.push(r.thumb); }
        r.thumb = -2; // another picture
        dirty_paths.push(crate::exact::row_path(&dir, &r.name));
        true
    };
    st.hidden.iter_mut().flatten().for_each(|r| _ = take(r));
    let rows = st.rows.iter_mut().enumerate().filter_map(|(i, r)| take(r).then_some(i)).collect();
    pictures::forget_paths(&dirty_paths);
    pictures::release(free);
    (rows, avail_changed)
}

unsafe fn take_in_place(h: HWND, fresh: &[Row]) { unsafe {
    let (list, main, rows, biggest, avail_changed) = ST.with_borrow_mut(|st| {
        let (rows, avail_changed) = update(st, fresh);
        let biggest = rows.iter().map(|&i| &st.rows[i]).filter(|r| !r.dir && r.size != SIZE_UNKNOWN).map(|r| r.size).max();
        (st.list, st.main_list, rows, biggest, avail_changed)
    });
    // A sync state or file contents can change without the folder itself changing.
    if !rows.is_empty() { crate::shell_badges::forget_answers(); }
    for &i in &rows { put(list, LVM_REDRAWITEMS, i, i as isize); }
    if let Some(biggest) = biggest { ui::folder_size_fits(main, biggest); } // the Size column may need more room
    if avail_changed && SORT_COL.load(Relaxed) == 4 && !desk() && !ui::searching() { SetTimer(h, RESORT_TIMER, 120, None); }
    if avail_changed { ui::measure_columns(main, true); } // the first cloud file brings the column, the last takes it away
    ui::status_dirty(h);
    details::refresh();
}}

/// Not the moment to change the rows: under a drag, an open menu or a name box.
pub(crate) unsafe fn in_use(list: HWND) -> bool { unsafe {
    !windows_sys::Win32::UI::Input::KeyboardAndMouse::GetCapture().is_null()
        || IsWindowVisible(FindWindowW(w("#32768").as_ptr(), ptr::null())) != 0
        || put(list, LVM_GETEDITCONTROL, 0, 0) != 0
}}

/// The folder on screen was deleted elsewhere: the nearest one that is left takes its place.
pub(super) unsafe fn leave(h: HWND, view: View) { unsafe {
    let (list, current) = ST.with_borrow(|st| (st.list, view.matches(wm::LISTING.current(), &st.dir, sorted_by())));
    if !current || RENAMING.load(Relaxed) || jobs::busy() || ui::searching() || in_use(list) { return; } // the next tick looks again
    front(h, above(&view.dir), Box::new(|| ()));
}}

pub(super) unsafe fn changed(h: HWND, mut c: Changed) { unsafe {
    // the window went on while the folder was read: the next tick looks again
    let current = ST.with_borrow(|st| c.view.matches(wm::LISTING.current(), &st.dir, sorted_by()));
    if !current || RENAMING.load(Relaxed) || jobs::busy() || ui::searching() { return; }
    if !c.slow && c.now == SEEN_CHANGE.get() {
        SHOWN.set((c.view.era, c.print));
        return take_in_place(h, &c.rows);
    }
    if !c.slow && ABSORB_POLLS.get() > 0 && same_names(&c.rows) { // our own rename's folder time landing late: take it, do not reload
        ABSORB_POLLS.set(ABSORB_POLLS.get() - 1);
        SEEN_CHANGE.set(c.now);
        return;
    }
    if in_use(ST.with_borrow(|st| st.list)) { // the next tick
        if c.slow { pace::missed(); }
        return;
    }
    fill_known_sizes(&c.view.dir, &mut c.rows); // folder sizes that arrived since
    // A folder's write time can move without changing any visible row (hidden/temp files, metadata noise);
    // skipping reload avoids wiping thumbnails and restarting folder-size walks every 1.5 s.
    if !rows_changed_from(&c.view.dir, &c.rows) {
        if !c.slow { SEEN_CHANGE.set(c.now); }
        return;
    }
    // Only enumerate selected items when we actually need to replace the rows.
    let paths = selected().2;
    let range = ST.with_borrow(super::rows::RangeAnchor::capture);
    let seen = if c.slow { SEEN_CHANGE.get() } else { c.now };
    load_rows(h, c.view.dir, seen, c.rows, c.slow);
    let (list, again) = ST.with_borrow(|st| (st.list, selection_indices(&st.dir, &st.rows, &paths)));
    let first = again.first().copied();
    for i in again {
        let mut item: LVITEMW = std::mem::zeroed();
        (item.stateMask, item.state) = (LVIS_SELECTED, LVIS_SELECTED);
        put(list, LVM_SETITEMSTATE, i, &item as *const _ as isize);
    }
    // the arrow keys and Shift+click go on from where they were, not from the top
    let (at, mark) = ST.with_borrow(|st| range.indices(&st.rows));
    if let Some(i) = at {
        let mut item: LVITEMW = std::mem::zeroed();
        (item.stateMask, item.state) = (LVIS_FOCUSED, LVIS_FOCUSED);
        put(list, LVM_SETITEMSTATE, i, &item as *const _ as isize);
    }
    put(list, LVM_SETSELECTIONMARK, 0, mark.or(first).map_or(-1, |i| i as isize));
}}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, size: u64, thumb: i32) -> Row { Row { avail: 0, display_date: None, name: name.into(), dir: false, size, time: size, icon: -1, thumb, hdr: false, grp: -1 } }
    fn folder(name: &str, time: u64, avail: u8) -> Row { Row { avail, display_date: None, name: name.into(), dir: true, size: SIZE_UNKNOWN, time, icon: -1, thumb: -2, hdr: false, grp: -1 } }

    #[test]
    fn a_file_written_in_place_changes_where_it_stands() {
        let cell = sample_state(r"C:\D", &[]);
        let st = &mut *cell.borrow_mut();
        st.rows = vec![row("b", 1, 4), row("a", 1, 5)];
        st.hidden = vec![vec![row("folded", 1, -2)]];
        let fresh = [row("a", 9, -2), row("b", 1, -2), row("folded", 7, -2)];
        assert_ne!(print_of(&[row("a", 1, -2)]), print_of(&fresh[..1]));
        let (rows, avail) = update(st, &fresh);
        assert_eq!(rows, [1]);
        assert!(!avail);
        assert_eq!(st.rows.iter().map(|r| (r.name.as_str(), r.size, r.thumb)).collect::<Vec<_>>(), [("b", 1, 4), ("a", 9, -2)]);
        assert_eq!(st.hidden[0][0].size, 7);
        assert!(update(st, &fresh).0.is_empty());
    }

    #[test]
    fn availability_only_changes_refresh_files_and_folders_in_place() {
        let cell = sample_state(r"C:\D", &[]);
        let st = &mut *cell.borrow_mut();
        let mut file = row("cloud.txt", 5, 4);
        file.avail = crate::availability::ONLINE;
        st.rows = vec![file, folder("Cloud", 10, crate::availability::ONLINE)];
        let mut fresh_file = row("cloud.txt", 5, -2);
        fresh_file.avail = crate::availability::LOCAL;
        let fresh = [fresh_file, folder("Cloud", 10, crate::availability::ALWAYS)];
        assert_ne!(print_of(&st.rows), print_of(&fresh), "availability is part of a folder's state too");
        let (rows, avail) = update(st, &fresh);
        assert_eq!(rows, [0, 1]);
        assert!(avail);
        assert_eq!((st.rows[0].avail, st.rows[1].avail), (crate::availability::LOCAL, crate::availability::ALWAYS));
        assert_eq!(st.rows[0].thumb, 4, "pinning or hydrating a file does not drop its picture");
        let (rows, avail) = update(st, &fresh);
        assert!(rows.is_empty() && !avail, "same state again changes nothing");
    }

    #[test]
    fn a_folder_is_gone_only_while_its_drive_is_there() {
        let dir = env::temp_dir().join(format!("rx-gone-refresh-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        assert!(!gone(&dir));
        fs::remove_dir(&dir).unwrap();
        assert!(gone(&dir) && gone(&dir.join("inside")));
        let free = ('D'..='Z').rev().map(|d| PathBuf::from(format!(r"{d}:\"))).find(|root| !root.exists());
        if let Some(root) = free { assert!(!gone(&root) && !gone(&root.join("dir"))); }
    }

    #[test]
    fn a_folder_slow_to_read_is_looked_at_seldom() {
        let now = Instant::now();
        assert!(look_due(None, now, 9000));
        assert!(look_due(Some(now), now + Duration::from_millis(1500), 15));
        assert!(!look_due(Some(now), now + Duration::from_millis(1500), 30));
    }
}
