#![allow(unsafe_op_in_unsafe_fn)]
use super::*;
use super::nav_pins::NAV;
use std::cell::{Cell, RefCell};

/// The installed Linux distributions, from the registry: asking the \\wsl.localhost share would start them.
pub(crate) fn wsl_distros() -> Vec<String> {
    use windows_sys::Win32::System::Registry::*;
    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    let (mut out, mut k) = (vec![], ptr::null_mut());
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, w(LXSS).as_ptr(), 0, KEY_READ, &mut k) != 0 { return out; }
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 64], 64u32);
            if RegEnumKeyExW(k, i, name.as_mut_ptr(), &mut n, ptr::null(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) != 0 { break; }
            let key = format!(r"HKCU\{LXSS}\{}", String::from_utf16_lossy(&name[..n as usize]));
            out.extend(winrust_common::reg::get_text(&key, "DistributionName").filter(|d| !d.starts_with("docker-desktop")));
        }
        RegCloseKey(k);
    }
    out
}

pub(crate) struct Drive { pub(crate) root: String, pub(crate) title: String, pub(crate) kind: &'static str, pub(crate) cap: Option<(u64, u64)>, pub(crate) icon: SHSTOCKICONID, pub(crate) sys: i32 } // sys: the row's icon in the system image list (the drive's own, else the stock one), -1 = none

thread_local! {
    pub(crate) static DRIVES: RefCell<Vec<Drive>> = const { RefCell::new(Vec::new()) };
    pub(crate) static DEVICES: RefCell<Vec<crate::sh::PortableDevice>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn devices_label() -> &'static str {
    t!("Устройства", "Devices", ar: "الأجهزة", ja: "デバイス", pt: "Dispositivos", zh: "外接设备", cs: "Zařízení", es: "Dispositivos", de: "Geräte", fr: "Appareils", tr: "Cihazlar", tw: "外接裝置", ko: "장치", uk: "Пристрої", pl: "Urządzenia")
}

pub(crate) fn portable_kind_label() -> &'static str {
    t!("Переносное устройство", "Portable device", ar: "جهاز محمول", ja: "ポータブル デバイス", pt: "Dispositivo portátil", zh: "便携式设备", cs: "Přenosné zařízení", es: "Dispositivo portátil", de: "Tragbares Gerät", fr: "Périphérique mobile", tr: "Taşınabilir cihaz", tw: "可攜式裝置", ko: "휴대용 장치", uk: "Портативний пристрій", pl: "Urządzenie przenośne")
}

pub(crate) fn device_icon(path: &Path) -> Option<i32> {
    DEVICES.with_borrow(|devs| devs.iter().find(|d| d.path == path).map(|d| d.icon))
}

pub(crate) fn has_device(path: &Path) -> bool {
    path.as_os_str() == crate::sh::PORTABLE || DEVICES.with_borrow(|devs| devs.iter().any(|d| path.starts_with(&d.path)))
}

pub(crate) fn portable_crumbs(dir: &Path) -> Option<Vec<(String, PathBuf)>> {
    let rest = dir.strip_prefix(crate::sh::PORTABLE).ok()?;
    let mut out = vec![(crate::pc_label().into(), PathBuf::from(THIS_PC))];
    if rest.as_os_str().is_empty() {
        out.push((devices_label().into(), PathBuf::from(crate::sh::PORTABLE)));
        return Some(out);
    }
    let mut acc = PathBuf::from(crate::sh::PORTABLE);
    for c in rest.components() {
        acc.push(c.as_os_str());
        out.push((c.as_os_str().to_string_lossy().into_owned(), acc.clone()));
    }
    Some(out)
}

/// `\\server\share` as Explorer names a mapped drive: `share (\\server)`.
pub(crate) fn share_title(remote: &str) -> Option<String> {
    let (server, share) = remote.strip_prefix(r"\\")?.trim_end_matches('\\').split_once('\\')?;
    (!server.is_empty() && !share.is_empty()).then(|| format!(r"{share} (\\{server})"))
}

/// The name the user gave a mapped drive in Explorer (#1932). It is kept per share, not per letter.
pub(crate) fn share_label(remote: &str) -> Option<String> {
    winrust_common::reg::get_text(&share_label_key(remote), "_LabelFromReg").filter(|l| !l.trim().is_empty())
}

/// Explorer names the share's key after its path, with `#` for each `\`: `\\nas\leo` -> `##nas#leo`.
fn share_label_key(remote: &str) -> String {
    format!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2\{}", remote.trim_end_matches('\\').replace('\\', "#"))
}

/// System image-list index of a drive root's own icon (`root` is a NUL-terminated wide string); -1 = the shell has none.
pub(crate) fn own_icon(root: &[u16]) -> i32 {
    let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let ok = unsafe { SHGetFileInfoW(root.as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON) };
    if ok != 0 { fi.iIcon } else { -1 }
}

/// System image-list index of a stock icon; -1 = none.
pub(crate) fn stock_icon(id: SHSTOCKICONID) -> i32 {
    let mut info = SHSTOCKICONINFO { cbSize: size_of::<SHSTOCKICONINFO>() as u32, ..Default::default() };
    if unsafe { SHGetStockIconInfo(id, SHGSI_SYSICONINDEX, &mut info) } >= 0 { info.iSysImageIndex } else { -1 }
}

/// The icon a drive row shows: its own once the drive told it, else the stock icon of its kind (see drive_scan).
pub(crate) fn drive_icon(d: &Drive) -> i32 { d.sys }

/// The system image list's small icons (the same list the file list draws from).
pub(crate) fn small_icons() -> isize {
    thread_local! { static IL: Cell<isize> = const { Cell::new(0) }; }
    if IL.get() == 0 {
        let mut fi: SHFILEINFOW = unsafe { std::mem::zeroed() };
        IL.set(unsafe { SHGetFileInfoW(w("C:\\").as_ptr(), 0, &mut fi, size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_SMALLICON) } as isize);
    }
    IL.get()
}

pub fn drive_rows() -> Vec<Row> {
    let mut out: Vec<Row> = DRIVES.with_borrow(|drives| drives.iter().map(|d| {
        Row { avail: 0, display_date: None, name: d.root.clone(), dir: true, size: 0, time: 0, icon: drive_icon(d), thumb: -1, hdr: false, grp: -1 }
    }).collect());
    DEVICES.with_borrow(|devs| {
        for d in devs {
            out.push(Row { avail: 0, display_date: None, name: d.path.to_string_lossy().into_owned(), dir: true, size: 0, time: 0, icon: d.icon, thumb: -1, hdr: false, grp: -1 });
        }
    });
    out
}

/// Title, kind and (free, total) bytes of the drive or portable device `root`, from the last inventory.
pub(crate) fn drive_info(root: &str) -> Option<(String, &'static str, Option<(u64, u64)>)> {
    DRIVES.with_borrow(|drives| drives.iter().find(|d| d.root == root).map(|d| (d.title.clone(), d.kind, d.cap)))
        .or_else(|| DEVICES.with_borrow(|devs| devs.iter().find(|d| d.path.to_str() == Some(root)).map(|d| (d.name.clone(), portable_kind_label(), None))))
}

pub fn drive_text(root: &str, column: i32) -> String {
    if let Some(s) = DRIVES.with_borrow(|drives| drives.iter().find(|d| d.root == root).map(|d| match column {
        0 => d.title.clone(),
        1 => d.cap.map_or_else(String::new, |(free, _)| size_text(free)),
        2 => d.kind.into(),
        3 => d.cap.map_or_else(String::new, |(_, total)| size_text(total)),
        _ => String::new(),
    })) {
        return s;
    }
    DEVICES.with_borrow(|devs| devs.iter().find(|d| d.path.to_str() == Some(root)).map_or_else(String::new, |d| match column {
        0 => d.name.clone(),
        2 => portable_kind_label().into(),
        _ => String::new(),
    }))
}

/// Not a folder: the left-pane row that opens the "Map network drive" dialog.
pub const MAPDRIVE: &str = "::mapdrive";
/// Not a folder either: the row that folds and unfolds the labelled folders below it.
pub const FAVORITES: &str = "::favorites";
/// Rows below "Favorites"; no other row has this glyph.
pub(crate) const FAVORITE_GLYPH: &str = "\u{E735}";
/// A row of the pane that is no folder: nothing can be dropped on it and it has no menu.
pub fn command_row(p: &Path) -> bool { p.as_os_str() == MAPDRIVE || p.as_os_str() == SAVENET || p.as_os_str() == RECENT || p.as_os_str() == FAVORITES }

/// Whether a left-pane row can be opened in a new tab (middle click): section headings, command rows and Recycle Bin cannot.
pub(crate) fn can_open_nav_in_tab(p: &Path) -> bool {
    !p.as_os_str().is_empty() && !command_row(p) && !crate::is_bin(p)
}

pub fn nav_path(i: usize) -> Option<PathBuf> {
    NAV.with_borrow(|n| n.get(i).map(|x| x.path.clone()).filter(|p| !p.as_os_str().is_empty()))
}

pub fn nav_dirty() {
    let h = NAVWND.get() as HWND;
    if !h.is_null() { unsafe { InvalidateRect(h, ptr::null(), 0) }; }
}

#[cfg(test)]
mod share_title_tests {
    #[test]
    fn a_mapped_drive_is_named_like_in_explorer() {
        assert_eq!(super::share_title(r"\\nas\leo").as_deref(), Some(r"leo (\\nas)"));
        assert_eq!(super::share_title(r"\\nas"), None);
    }

    #[test]
    fn a_share_s_own_name_is_read_from_its_key() {
        for remote in [r"\\nas\leo", r"\\nas\leo\"] {
            assert!(super::share_label_key(remote).ends_with(r"\Explorer\MountPoints2\##nas#leo"));
        }
        assert!(super::share_label_key(r"\\nas\leo\photos").ends_with(r"\##nas#leo#photos"));
    }
}

#[cfg(test)]
mod nav_tab_tests {
    use super::{FAVORITES, MAPDRIVE, can_open_nav_in_tab};
    use std::path::{Path, PathBuf};

    #[test]
    fn navigable_sidebar_rows_can_open_in_a_new_tab() {
        for p in [
            r"C:\Users\me",
            r"C:\Users\me\Desktop",
            r"C:\Users\me\OneDrive",
            r"C:\",
            r"Z:\",
            r"\\wsl.localhost\Ubuntu\",
            r"\\server\share",
            crate::THIS_PC,
            crate::HOME,
            crate::sh::PORTABLE,
        ] {
            assert!(can_open_nav_in_tab(Path::new(p)), "expected tab-openable: {p}");
        }
    }

    #[test]
    fn non_tab_sidebar_rows_are_rejected() {
        for p in ["", MAPDRIVE, FAVORITES, crate::ui::RECENT, crate::BIN] {
            assert!(!can_open_nav_in_tab(Path::new(p)), "expected non-tab row: {p}");
        }
        assert!(!can_open_nav_in_tab(&Path::new(r"C:\Users\me\Desktop").join(crate::BIN)));
    }

    #[test]
    fn portable_devices_appear_in_this_pc_without_polluting_drive_letters() {
        let phone = PathBuf::from(crate::sh::PORTABLE).join("XPLORE 6");
        super::DRIVES.set(vec![super::Drive { root: r"C:\".into(), title: "System (C:)".into(), kind: "Local disk", cap: None, icon: super::SIID_DRIVEFIXED, sys: 7 }]);
        super::DEVICES.set(vec![crate::sh::PortableDevice { name: "XPLORE 6".into(), path: phone.clone(), icon: 50 }]);

        let rows = super::drive_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].name, phone.to_string_lossy());
        assert_eq!(rows[1].icon, 50);
        assert_eq!(super::drive_text(&rows[1].name, 0), "XPLORE 6");
        assert_eq!(super::drive_text(&rows[1].name, 2), super::portable_kind_label());
        assert_eq!(super::drive_info(&rows[1].name).map(|(n, _, c)| (n, c)), Some(("XPLORE 6".into(), None)));
        assert_eq!(super::device_icon(&phone), Some(50));
        assert!(super::has_device(&phone.join("Internal storage")));
        assert!(!super::has_device(&PathBuf::from(crate::sh::PORTABLE).join("Other")));
        assert_eq!(crate::exact::row_path(Path::new(crate::THIS_PC), &rows[1].name), phone);
        assert_eq!(crate::up_target(&phone.join("Internal storage")), Some(phone.clone()));
        assert_eq!(crate::up_target(&phone), Some(PathBuf::from(crate::THIS_PC)));
        assert_eq!(crate::up_target(Path::new(crate::sh::PORTABLE)), Some(PathBuf::from(crate::THIS_PC)));
        let crumbs = crate::ui::crumbs_of(&phone.join("Internal storage"));
        assert_eq!(crumbs.len(), 3);
        assert_eq!(crumbs[0].1, PathBuf::from(crate::THIS_PC));
        assert_eq!(crumbs[1], ("XPLORE 6".into(), phone.clone()));
        assert_eq!(crumbs[2], ("Internal storage".into(), phone.join("Internal storage")));

        super::DRIVES.take();
        super::DEVICES.take();
    }
}
