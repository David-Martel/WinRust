//! The drive table without asking a drive anything on the window's thread: the letters come at once with what was last
//! known of them; the label, the space and the icon follow from a worker of each drive, and a drive that hangs keeps its own.
#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use super::nav_pins::NAV;
use crate::lanes::Lanes;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use winrust_common::location::{self, Volume};

const SELDOM: Duration = Duration::from_secs(60); // how often a share or a cloud is asked for its space again
/// The pane's glyph of a drive of this PC.
pub(crate) const DRIVE_GLYPH: &str = "\u{EDA2}";

static READS: Lanes = Lanes::new("drive");

/// What is still to be read of a drive, and when its space was last asked.
#[derive(Clone, Copy, Default)]
struct Ask { about: bool, space: Option<Instant> }

thread_local! {
    static ASKS: RefCell<HashMap<String, Ask>> = RefCell::new(HashMap::new()); // by root
    static ROUND: Cell<u32> = const { Cell::new(0) }; // the drive table an answer was asked for
}

/// What a drive's worker found. `about`: the label and the drive's own icon too; None = the space alone was asked.
pub(crate) struct Answer { round: u32, root: String, cap: Option<(u64, u64)>, about: Option<(String, i32)> }

fn kind_of(drive_type: u32) -> Option<(&'static str, SHSTOCKICONID)> {
    Some(match drive_type {
        2 => (t!("Съёмный диск", "Removable drive", ar: "محرك أقراص قابل للإزالة", ja: "リムーバブル ドライブ", pt: "Unidade removível", zh: "可移动驱动器", es: "Unidad extraíble", tw: "卸除式磁碟機", uk: "Знімний диск", fr: "Lecteur amovible", de: "Wechseldatenträger", tr: "Çıkarılabilir sürücü", pl: "Dysk wymienny"), SIID_DRIVEREMOVE),
        3 => (t!("Локальный диск", "Local disk", ar: "قرص محلي", ja: "ローカル ディスク", pt: "Disco local", zh: "本地磁盘", es: "Disco local", de: "Lokaler Datenträger", fr: "Disque local", tr: "Yerel disk", tw: "本機磁碟", uk: "Локальний диск", pl: "Dysk lokalny"), SIID_DRIVEFIXED),
        4 => (t!("Сетевой диск", "Network drive", ar: "محرك أقراص الشبكة", ja: "ネットワーク ドライブ", pt: "Unidade de rede", zh: "网络驱动器", es: "Unidad de red", tw: "網路磁碟機", uk: "Мережевий диск", fr: "Lecteur réseau", de: "Netzlaufwerk", tr: "Ağ sürücüsü", pl: "Dysk sieciowy"), SIID_DRIVENET),
        5 => (t!("Оптический диск", "Optical drive", ar: "محرك الأقراص الضوئية", ja: "光学ドライブ", pt: "Unidade ótica", zh: "光驱", es: "Unidad óptica", tw: "光碟機", uk: "Оптичний дисковод", fr: "Lecteur optique", de: "Optisches Laufwerk", tr: "Optik sürücü", pl: "Napęd optyczny"), SIID_DRIVECD),
        6 => (t!("RAM-диск", "RAM disk", ar: "قرص RAM", ja: "RAM ディスク", pt: "Disco RAM", zh: "内存盘", es: "Disco RAM", tw: "RAM 磁碟", uk: "RAM-диск", fr: "Disque RAM", de: "RAM-Datenträger", tr: "RAM diski", pl: "Dysk RAM"), SIID_DRIVEFIXED),
        _ => return None,
    })
}

fn title(label: &str, kind: &str, root: &str) -> String {
    format!("{} ({})", if label.is_empty() { kind } else { label }, root.trim_end_matches('\\'))
}

/// The drives of this PC from what Windows knows without asking any of them, with what was last read of each.
pub(crate) fn inventory() -> Vec<Drive> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    let mut drives = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u8 {
        if mask & (1 << i) == 0 { continue; }
        let letter = (b'A' + i) as char;
        let root = format!("{letter}:\\");
        let Some((kind, icon)) = kind_of(unsafe { GetDriveTypeW(w(&root).as_ptr()) }) else { continue };
        let label = if icon == SIID_DRIVENET { mapped_label(letter) } else { String::new() };
        drives.push(Drive { title: title(&label, kind, &root), root, kind, cap: None, icon, sys: stock_icon(icon) });
    }
    DRIVES.with_borrow(|old| carry(old, &mut drives));
    drives
}

/// A mapped drive's name from the local redirector's table, not the server: a dead share answers at once (#1109).
fn mapped_label(letter: char) -> String {
    let (local, mut remote) = (w(&format!("{letter}:")), [0u16; 300]);
    let mut len = remote.len() as u32;
    if unsafe { windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW(local.as_ptr(), remote.as_mut_ptr(), &mut len) } != 0 { return String::new(); }
    let remote = wstr(remote.as_ptr());
    share_label(&remote).or_else(|| share_title(&remote)).unwrap_or_default()
}

/// Until a drive of the same kind on the same letter answers again, it is shown as it was. A network drive is never asked.
fn carry(old: &[Drive], new: &mut [Drive]) {
    for d in new.iter_mut().filter(|d| d.icon != SIID_DRIVENET) {
        if let Some(o) = old.iter().find(|o| o.root == d.root && o.icon == d.icon) { (d.title, d.cap, d.sys) = (o.title.clone(), o.cap, o.sys); }
    }
}

/// (free, total) as they can be shown. A petabyte and more is what rclone says when the cloud tells no size.
fn meaningful(free: u64, total: u64) -> Option<(u64, u64)> {
    (total > 0 && total < 1 << 50).then_some((free, total))
}

/// (free, total) bytes of the drive with root `root`; None when there is nothing to show. Not for the window's thread.
fn capacity(root: &str) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let (mut free, mut total) = (0u64, 0u64);
    if unsafe { GetDiskFreeSpaceExW(w(root).as_ptr(), &mut free, &mut total, ptr::null_mut()) } == 0 { return None; }
    meaningful(free, total)
}

/// The drive's own answers. Each of them can take as long as the drive likes: on its worker only.
fn read(root: &str, about: bool) -> (Option<(u64, u64)>, Option<(String, i32)>) {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
    if !about { return (capacity(root), None); }
    thread_local! { static COM: () = unsafe {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); // SHGetFileInfoW wants it
    }; }
    COM.with(|_| ());
    let path = w(root);
    let mut label = [0u16; 64];
    let ok = unsafe { GetVolumeInformationW(path.as_ptr(), label.as_mut_ptr(), label.len() as u32, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0) } != 0;
    if keeps_last(ok, location::of(Path::new(root))) { return (None, None); }
    let cap = if ok { capacity(root) } else { None };
    // The drive's own icon, as Explorer shows it (Windows logo on the system drive, Google Drive, a stick's autorun icon).
    (cap, Some((wstr(label.as_ptr()), own_icon(&path))))
}

/// A cloud or share that does not answer keeps what it showed; a disk of this PC that does not has lost its disc or card.
fn keeps_last(answered: bool, volume: Volume) -> bool { !answered && volume.slow() }

/// Whether a space is asked: a disk of this PC at every look, a share or a cloud once a minute.
fn due(volume: Volume, last: Option<Instant>, now: Instant) -> bool {
    !volume.slow() || last.is_none_or(|last| now.saturating_duration_since(last) >= SELDOM)
}

/// What to read of a drive now, handed to `run`; `run` says whether its worker took it. A drive whose worker hangs keeps
/// what is wanted of it, for the next look.
fn step(ask: &mut Ask, has_cap: bool, volume: Volume, now: Instant, run: impl FnOnce(bool) -> bool) {
    let about = ask.about;
    if !about && !(has_cap && due(volume, ask.space, now)) { return; }
    if run(about) { *ask = Ask { about: false, space: Some(now) }; }
}

/// Reads what is wanted of each drive of this PC; the answers come as WM_DRIVE. A mapped drive is not asked: the shell
/// and its server can take long, and its name is known without them.
pub(crate) fn poll(h: HWND) {
    if h.is_null() { return; }
    let drives: Vec<(String, bool)> = DRIVES.with_borrow(|d| d.iter().filter(|d| d.icon != SIID_DRIVENET).map(|d| (d.root.clone(), d.cap.is_some())).collect());
    let (now, round, to) = (Instant::now(), ROUND.get(), h as isize);
    for (root, has_cap) in drives {
        let volume = location::of_letter(root.chars().next().unwrap_or_default());
        ASKS.with_borrow_mut(|asks| step(asks.entry(root.clone()).or_default(), has_cap, volume, now, |about| {
            let key = crate::lanes::key(Path::new(&root));
            READS.run(&key, move || {
                let (cap, about) = read(&root, about);
                let _ = wm::DRIVE.post(to, Answer { round, root, cap, about });
            })
        }));
    }
}

/// The drive table was made anew: all of it is read again, and answers to the last one are dropped.
pub(crate) fn ask_all(h: HWND) {
    ROUND.set(ROUND.get().wrapping_add(1));
    let roots: Vec<String> = DRIVES.with_borrow(|d| d.iter().map(|d| d.root.clone()).collect());
    ASKS.with_borrow_mut(|asks| {
        asks.retain(|root, _| roots.contains(root));
        for root in roots { asks.entry(root).or_default().about = true; }
    });
    poll(h);
}

/// Our own copy or delete is over: the space of every drive is asked at the next look.
pub(crate) fn space_changed() {
    ASKS.with_borrow_mut(|asks| asks.values_mut().for_each(|a| a.space = None));
}

/// What a drive's capacity looks like: the sizes in words, and the bar. Every program that writes anything moves the free
/// space, and most of the time none of this changes.
fn shown(cap: (u64, u64)) -> (String, String, String, u128) {
    (size_text(cap.0), size_text(cap.1), free_text(cap), cap.0 as u128 * 1000 / cap.1.max(1) as u128)
}

/// Puts an answer into the table; true if anything on screen changes. An answer asked for an older table is dropped. A
/// failed look at the space alone keeps the old value.
fn apply(drives: &mut [Drive], round: u32, a: Answer) -> bool {
    if a.round != round { return false; }
    let Some(d) = drives.iter_mut().find(|d| d.root == a.root) else { return false };
    let Some((label, icon)) = a.about else {
        let Some(cap) = a.cap.filter(|&c| d.cap.is_some() && d.cap.map(shown) != Some(shown(c))) else { return false };
        d.cap = Some(cap);
        return true;
    };
    let new = (title(&label, d.kind, &d.root), a.cap, if icon >= 0 { icon } else { d.sys });
    if (&new.0, new.1.map(shown), new.2) == (&d.title, d.cap.map(shown), d.sys) { return false; }
    (d.title, d.cap, d.sys) = new;
    true
}

/// Gives the pane's drive rows what the table says now; true if a row got or lost its usage bar, and with it its height.
fn update_rows(nav: &mut [NavItem], drives: &[Drive]) -> bool {
    let mut resized = false;
    for it in nav.iter_mut().filter(|it| it.glyph == DRIVE_GLYPH) {
        let Some(d) = drives.iter().find(|d| Path::new(&d.root) == it.path) else { continue };
        resized |= it.cap.is_some() != d.cap.is_some();
        (it.title, it.cap) = (d.title.clone(), d.cap);
    }
    resized
}

/// WM_DRIVE: a drive answered.
pub(crate) unsafe fn answered(a: Answer) {
    let (root, named) = (a.root.clone(), a.about.is_some());
    if !DRIVES.with_borrow_mut(|d| apply(d, ROUND.get(), a)) { return; }
    let resized = DRIVES.with_borrow(|d| NAV.with_borrow_mut(|nav| update_rows(nav, d)));
    let pane = NAVWND.get() as HWND;
    if resized && !pane.is_null() { // the rows below moved: a drag's row and the lit row mean others now
        cancel_nav_drag();
        NAVHOT.set(-1);
        nav_scroll(pane, 0);
    }
    nav_dirty();
    let (list, main, dir) = ST.with_borrow(|st| (st.list, st.main_list, st.dir.clone()));
    if showing_drives() {
        let icon = DRIVES.with_borrow(|d| d.iter().find(|d| d.root == root).map(drive_icon));
        ST.with_borrow_mut(|st| for r in st.rows.iter_mut().filter(|r| r.name == root) { r.icon = icon.unwrap_or(r.icon); });
        // a longer name or a first usage bar may need room; free space that only moved leaves the columns alone
        if named && !ST.with_borrow(|st| st.thumbs) { measure_columns(main, true); }
        InvalidateRect(list, ptr::null(), 0); // This PC draws from the drive table: no reload, the selection stays
    }
    if showing_drives() || dir.parent().is_none() { details::refresh(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    fn drive(root: &str, cap: Option<(u64, u64)>) -> Drive {
        Drive { root: root.into(), title: title("", "Disk", root), kind: "Disk", cap, icon: SIID_DRIVEFIXED, sys: 3 }
    }

    fn space(round: u32, root: &str, cap: Option<(u64, u64)>) -> Answer { Answer { round, root: root.into(), cap, about: None } }

    #[test]
    fn a_petabyte_is_no_capacity() {
        assert_eq!(meaningful(1 << 50, 1 << 50), None, "rclone's answer for a cloud that tells none");
        assert_eq!(meaningful(0, 0), None);
        assert_eq!(meaningful(GB, 2000 * GB), Some((GB, 2000 * GB)));
    }

    #[test]
    fn a_cloud_that_does_not_answer_keeps_what_it_showed() {
        assert!(keeps_last(false, Volume::Program));
        assert!(!keeps_last(false, Volume::Local), "an empty card reader shows no old name");
        assert!(!keeps_last(true, Volume::Program));
    }

    /// Runs the workers against the drives of this PC and prints the table they fill. By hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_workers_fill_the_table_of_this_pc() {
        let null = ptr::null_mut();
        // any window will do to be posted to
        let h = unsafe { CreateWindowExW(0, w("STATIC").as_ptr(), ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null as _, null as _, ptr::null()) };
        DRIVES.set(inventory());
        let asked = DRIVES.with_borrow(|d| d.iter().filter(|d| d.icon != SIID_DRIVENET).count());
        ask_all(h);
        let (mut answers, start) = (0, Instant::now());
        while answers < asked && start.elapsed() < Duration::from_secs(20) {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            if unsafe { PeekMessageW(&mut msg, h, wm::WM_DRIVE, wm::WM_DRIVE, PM_REMOVE) } == 0 { std::thread::sleep(Duration::from_millis(1)); continue; }
            unsafe { answered(wm::DRIVE.take(msg.wParam)) };
            answers += 1;
            println!("answer {answers} after {:?}", start.elapsed());
        }
        DRIVES.with_borrow(|d| for d in d { println!("{:?} {} cap {:?} icon {}", location::of(Path::new(&d.root)), d.title, d.cap, d.sys); });
        unsafe { DestroyWindow(h) };
        assert_eq!(answers, asked);
    }

    #[test]
    fn a_cloud_is_asked_for_its_space_once_a_minute_and_after_our_own_job() {
        let now = Instant::now();
        for volume in [Volume::Program, Volume::Network] {
            assert!(due(volume, None, now), "at once when something was copied or deleted");
            assert!(!due(volume, Some(now), now + Duration::from_secs(59)));
            assert!(due(volume, Some(now), now + SELDOM));
        }
        assert!(due(Volume::Local, Some(now), now + Duration::from_millis(1500)));
    }

    #[test]
    fn a_drive_whose_worker_hangs_is_still_wanted() {
        let (mut ask, now) = (Ask { about: true, space: None }, Instant::now());
        step(&mut ask, false, Volume::Program, now, |about| { assert!(about); false });
        assert!(ask.about && ask.space.is_none(), "the next look tries again");
        step(&mut ask, false, Volume::Program, now, |about| { assert!(about); true });
        assert!(!ask.about);
        step(&mut ask, false, Volume::Program, now + SELDOM, |_| panic!("no capacity to read again"));
        step(&mut ask, true, Volume::Program, now + SELDOM, |about| { assert!(!about); true });
        assert_eq!(ask.space, Some(now + SELDOM));
    }

    #[test]
    fn the_letters_come_with_what_was_last_read_of_them() {
        let mut last = drive(r"C:\", Some((GB, 2 * GB)));
        (last.title, last.sys) = ("Windows (C:)".into(), 9);
        let mut new = [drive(r"C:\", None), drive(r"D:\", None), drive(r"E:\", None)];
        new[2].icon = SIID_DRIVECD;
        carry(&[last, drive(r"E:\", Some((GB, 2 * GB)))], &mut new);
        assert_eq!((new[0].title.as_str(), new[0].cap, new[0].sys), ("Windows (C:)", Some((GB, 2 * GB)), 9));
        assert_eq!(new[1].cap, None, "a letter that was not there");
        assert_eq!(new[2].cap, None, "another kind of drive on the letter");
    }

    #[test]
    fn an_answer_for_an_older_table_is_dropped() {
        let mut drives = [drive(r"C:\", Some((50 * GB, 100 * GB)))];
        assert!(!apply(&mut drives, 2, space(1, r"C:\", Some((GB, 100 * GB)))));
        assert_eq!(drives[0].cap, Some((50 * GB, 100 * GB)));
        assert!(apply(&mut drives, 2, space(2, r"C:\", Some((GB, 100 * GB)))));
        assert!(!apply(&mut drives, 2, space(2, r"Z:\", Some((GB, 100 * GB)))), "the drive is gone");
    }

    #[test]
    fn only_drives_with_a_capacity_take_a_new_space_and_a_failed_look_keeps_the_old() {
        let mut drives = [drive(r"C:\", Some((50 * GB, 100 * GB))), drive(r"N:\", None)];
        assert!(!apply(&mut drives, 0, space(0, r"N:\", Some((GB, 2 * GB)))));
        assert!(!apply(&mut drives, 0, space(0, r"C:\", None)));
        assert!(!apply(&mut drives, 0, space(0, r"C:\", Some((50 * GB + 4096, 100 * GB)))), "no text shows these bytes");
        assert!(apply(&mut drives, 0, space(0, r"C:\", Some((49 * GB, 100 * GB)))));
        assert_eq!((drives[0].cap, drives[1].cap), (Some((49 * GB, 100 * GB)), None));
    }

    #[test]
    fn a_full_answer_names_the_drive_and_its_row_in_the_pane_follows() {
        let mut drives = [drive(r"C:\", None)];
        let answer = |label: &str, icon| Answer { round: 0, root: r"C:\".into(), cap: Some((GB, 2 * GB)), about: Some((label.into(), icon)) };
        assert!(apply(&mut drives, 0, answer("Windows", 12)));
        assert_eq!((drives[0].title.as_str(), drives[0].sys), ("Windows (C:)", 12));
        assert!(!apply(&mut drives, 0, answer("Windows", -1)), "the shell had no icon this time: the old one stays");
        let row = |glyph| NavItem { title: "Disk (C:)".into(), path: r"C:\".into(), glyph, cap: None, sec: None };
        let mut nav = [row("\u{E718}"), row(DRIVE_GLYPH)]; // a pinned drive root, and the drive's own row
        assert!(update_rows(&mut nav, &drives), "the row grows");
        assert_eq!((nav[0].title.as_str(), nav[0].cap), ("Disk (C:)", None));
        assert_eq!((nav[1].title.as_str(), nav[1].cap), ("Windows (C:)", Some((GB, 2 * GB))));
        assert!(!update_rows(&mut nav, &drives));
    }
}
