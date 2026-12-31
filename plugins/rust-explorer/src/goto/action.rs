//! Goto action execution: opening folders/files/apps and copying/moving to favorite folders.
use std::{
    env,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::HWND,
    Storage::FileSystem::GetFullPathNameW,
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL},
        Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};
use winrust_common::{location::{self, Volume}, tf};
use crate::{AfterTransfer, ComGuard, ST, ask_then, desk, go, load, open_path, pins, reach, start_transfer, tab_open, tab_select, w, warn, wm};
use super::{GotoAction, GotoEntry, config::{GotoItem, ItemKind, append_bookmark, open_config_file, unmarked}};

/// Resolves forward slashes, `.`, and `..` segments via Win32 `GetFullPathNameW` (works on non-existent paths too).
pub(super) fn normalize_path(path: &Path) -> PathBuf {
    let wide = w(&path.to_string_lossy());
    let len = unsafe { GetFullPathNameW(wide.as_ptr(), 0, ptr::null_mut(), ptr::null_mut()) };
    if len == 0 { return path.to_path_buf(); }
    let mut buf = vec![0u16; len as usize + 1];
    let n = unsafe { GetFullPathNameW(wide.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), ptr::null_mut()) };
    if n == 0 || n as usize >= buf.len() { return path.to_path_buf(); }
    PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
}

pub(super) fn can_transfer_to(selection: &[PathBuf], dest: &Path, is_move: bool) -> bool {
    let dest_norm = normalize_path(dest);
    let sel_norm: Vec<PathBuf> = selection.iter().map(|p| normalize_path(p)).collect();
    if sel_norm.iter().any(|p| dest_norm.ancestors().any(|a| pins::same_path(a, p))) { return false; }
    if is_move && sel_norm.iter().all(|p| p.parent().is_some_and(|par| pins::same_path(par, &dest_norm))) { return false; }
    true
}

pub fn execute(h: HWND, id: u32, entries: &[GotoEntry], selection: &[PathBuf]) -> bool {
    let Some(entry) = entries.iter().find(|e| e.id == id) else { return false };
    match &entry.action {
        GotoAction::Open(item) => open_item(h, item),
        GotoAction::CopyTo(dest) => transfer_to(h, selection, dest, false),
        GotoAction::MoveTo(dest) => transfer_to(h, selection, dest, true),
        GotoAction::AddPath { path, group, folder } => { let _ = append_bookmark(path, group, *folder); }
        GotoAction::OpenConfig => open_config_file(h),
    }
    true
}

/// How a Goto entry is opened. `Behind`: on a share or slow drive, where the window thread must not ask first.
#[derive(Debug, PartialEq)]
enum Opens { Missing, Folder, FolderBehind, Run, AskBehind }

/// `closed`: the target ends in a separator, which says "folder" where the volume is not asked.
fn opens(kind: ItemKind, volume: Volume, closed: bool, is_dir: impl FnOnce() -> bool) -> Opens {
    match (kind, volume.slow()) {
        (ItemKind::Folder, true) if closed => Opens::FolderBehind,
        (_, true) => Opens::AskBehind, // every other kind there rests on the name alone
        (ItemKind::Folder, false) => if is_dir() { Opens::Folder } else { Opens::Missing },
        (_, false) => Opens::Run,
    }
}

fn not_found(h: HWND, target: &str) {
    let msg = tf!("Папка не найдена: {}", "Folder not found: {}", ar: "المجلد غير موجود: {}", ja: "フォルダーが見つかりません: {}", pt: "Pasta não encontrada: {}", zh: "找不到文件夹：{}", cs: "Složka nebyla nalezena: {}", es: "Carpeta no encontrada: {}", de: "Ordner nicht gefunden: {}", fr: "Dossier introuvable : {}", tr: "Klasör bulunamadı: {}", tw: "找不到資料夾：{}", ko: "폴더를 찾을 수 없습니다: {}", uk: "Теку не знайдено: {}", pl: "Nie znaleziono folderu: {}", target);
    warn(h, &msg);
}

fn open_item(h: HWND, item: &GotoItem) {
    let path: PathBuf = Path::new(&item.target).components().collect(); // without a closing slash
    let new_tab = unsafe { GetKeyState(VK_CONTROL as i32) } < 0;
    let way = opens(item.kind, location::of(&path), item.target.ends_with(['\\', '/']), || path.is_dir());
    match way {
        Opens::Missing => not_found(h, &item.target),
        Opens::Folder | Opens::FolderBehind => open_folder(h, path, way, new_tab),
        Opens::Run => launch(h, item, &path, 0),
        Opens::AskBehind => {
            let item = item.clone();
            // a navigation of its own: nothing happens if the user has gone elsewhere when the answer comes. What is not a
            // file is opened as a folder, which asks a share for a login or says that it cannot be read
            ask_then(h, path, wm::NETWORK_NAV.bump(), |p| p.is_file(), move |h, path, file| {
                if file { run_behind(h, item, path) } else { open_folder(h, path, Opens::FolderBehind, new_tab) }
            });
        }
    }
}

fn open_folder(h: HWND, path: PathBuf, way: Opens, new_tab: bool) {
    if desk() {
        if let Ok(exe) = env::current_exe() { let _ = std::process::Command::new(exe).arg(&path).spawn(); }
    } else if new_tab {
        tab_open(path);
        let idx = ST.with_borrow(|st| st.tabs.len().saturating_sub(1));
        tab_select(h, idx);
    } else if way == Opens::Folder {
        load(h, path);
    } else if path.as_os_str().to_string_lossy().starts_with(r"\\") {
        open_path(h, path); // connects on a worker, with the login box if the share wants one
    } else {
        go(h, path); // read on a worker; what cannot be read is said then
    }
}

fn run_behind(h: HWND, item: GotoItem, path: PathBuf) {
    // no thread per click behind a share that does not answer
    if reach::known(&path) == Some(reach::Reach::No) { return warn(h, &reach::marked(&item.target, Some(reach::Reach::No))); }
    let hw = h as usize; // HWND is not Send
    std::thread::spawn(move || {
        let _com = unsafe { ComGuard::init_sta() };
        launch(hw as HWND, &item, &path, SEE_MASK_NOASYNC); // this thread ends right after
    });
}

fn launch(h: HWND, item: &GotoItem, path: &Path, mask: u32) {
    let verb = if item.admin { "runas" } else { "open" };
    let cwd = path.parent().filter(|p| p.is_dir()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let (v, f, a, d) = (w(verb), w(unmarked(&item.target)), w(&item.args), w(&cwd));
    unsafe {
        let mut sei: SHELLEXECUTEINFOW = std::mem::zeroed();
        sei.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = mask;
        sei.hwnd = h;
        sei.lpVerb = v.as_ptr();
        sei.lpFile = f.as_ptr();
        sei.lpParameters = if item.args.is_empty() { ptr::null() } else { a.as_ptr() };
        sei.lpDirectory = if cwd.is_empty() { ptr::null() } else { d.as_ptr() };
        sei.nShow = SW_SHOWNORMAL;
        ShellExecuteExW(&mut sei);
    }
}

fn transfer_to(h: HWND, selection: &[PathBuf], dest: &Path, is_move: bool) {
    if selection.is_empty() || !can_transfer_to(selection, dest, is_move) { return; }
    if !location::of(dest).slow() {
        if dest.is_dir() { finish_transfer(h, selection.to_vec(), dest.to_path_buf(), is_move); }
        return;
    }
    let (hw, selection, to) = (h as isize, selection.to_vec(), dest.to_path_buf());
    reach::check(dest, |d| d.is_dir(), move |there| {
        let _ = wm::THEN.post(hw, Box::new(move |h| match there {
            Some(true) => finish_transfer(h, selection, to, is_move),
            Some(false) => not_found(h, &to.to_string_lossy()),
            None => warn(h, &reach::marked(&to.to_string_lossy(), Some(reach::Reach::No))),
        }));
    });
}

/// The rest of "Copy to" / "Move to", once the folder is known to be there: the route of a paste (queued behind a running
/// copy, judged on a worker when a share or slow drive is involved).
fn finish_transfer(h: HWND, selection: Vec<PathBuf>, dest: PathBuf, is_move: bool) {
    start_transfer(h, selection, dest, is_move, 0, AfterTransfer::Refresh, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_copy_or_move_into_self_or_same_parent_including_unnormalized_paths() {
        let dir = PathBuf::from(r"C:\Work");
        let child = PathBuf::from(r"C:\Work\a.txt");
        assert!(!can_transfer_to(std::slice::from_ref(&dir), &dir, false));
        assert!(!can_transfer_to(std::slice::from_ref(&dir), Path::new(r"c:\work\sub"), false));
        assert!(!can_transfer_to(std::slice::from_ref(&dir), Path::new("C:/Work/Sub"), false));
        assert!(!can_transfer_to(std::slice::from_ref(&dir), Path::new(r"C:\Other\..\Work\Sub"), false));
        assert!(can_transfer_to(std::slice::from_ref(&child), &dir, false));
        assert!(!can_transfer_to(std::slice::from_ref(&child), Path::new(r"C:\Other\..\Work"), true));
        assert!(!can_transfer_to(std::slice::from_ref(&child), Path::new("c:/work"), true));
    }

    #[test]
    fn an_entry_on_a_share_or_cloud_drive_is_not_asked_before_it_is_opened() {
        for volume in [Volume::Program, Volume::Network] {
            let never = || -> bool { panic!("asked on the window thread") };
            assert_eq!(opens(ItemKind::Folder, volume, true, never), Opens::FolderBehind);
            // `\\nas\share\LICENSE` reads as a folder and was gone to as one: every guess is asked on a worker
            for kind in [ItemKind::Folder, ItemKind::File, ItemKind::App] { assert_eq!(opens(kind, volume, false, never), Opens::AskBehind); }
        }
        assert_eq!(opens(ItemKind::Folder, Volume::Local, false, || false), Opens::Missing);
        assert_eq!(opens(ItemKind::Folder, Volume::Local, false, || true), Opens::Folder);
        assert_eq!(opens(ItemKind::App, Volume::Local, false, || false), Opens::Run);
    }
}
