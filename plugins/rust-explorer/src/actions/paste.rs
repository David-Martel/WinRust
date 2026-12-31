use crate::*;
use winrust_common::location::{self, Volume};
use super::warn;
use super::shell_transfer::{self, AfterTransfer, DropTransfer};

pub(crate) const CLOSE_TIMER: usize = 16;
pub(crate) const RESORT_TIMER: usize = 13;

pub(super) fn clipboard_sequence() -> u32 {
    unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

pub(super) fn clear_cut(completed: bool, original: u32, current: u32) -> bool {
    completed && original != 0 && original == current
}

/// Closing the window while a job or background Shell transfer runs, or pastes wait: it only hides, and closes once
/// they are done. The progress dialog, async-drop handles and the queue live on this thread.
pub(crate) fn defer_job_close(h: HWND) -> bool {
    if !at_work() || unsafe { SetTimer(h, CLOSE_TIMER, 500, None) } == 0 { return false; }
    CLOSING.set(Some(0));
    unsafe { ShowWindow(h, SW_HIDE) };
    true
}

fn at_work() -> bool { jobs::busy() || QUEUED.with_borrow(|q| !q.is_empty()) || shell_transfer::busy() || DECIDING.get() > 0 }

/// CLOSE_TIMER: closes the hidden window after two idle ticks in a row, as WM_JOB comes a moment after the job's end, and
/// not under a message box about it.
pub(crate) fn finish_close(h: HWND) {
    let Some(idle) = CLOSING.get() else { return };
    if at_work() || unsafe { IsWindowEnabled(h) } == 0 { return CLOSING.set(Some(0)); }
    if idle == 0 { return CLOSING.set(Some(1)); }
    CLOSING.set(None);
    unsafe { KillTimer(h, CLOSE_TIMER); PostMessageW(h, WM_CLOSE, 0, 0); }
}

/// Another program or start asks this window for a folder: one hidden by `defer_job_close` comes back.
pub(crate) fn keep_open(h: HWND) {
    if CLOSING.take().is_some() { unsafe { KillTimer(h, CLOSE_TIMER); ShowWindow(h, SW_SHOW); } }
}

/// A transfer that waits: for the running `jobs::copy` (one fast job at a time), or for a worker to find its route.
struct Queued {
    paths: Vec<PathBuf>,
    dir: PathBuf,
    cut: bool,
    clipboard: u32,
    after: AfterTransfer,
    async_drop: Option<u64>,
}

struct JobMeta {
    after: AfterTransfer,
    async_drop: Option<u64>,
}

thread_local! {
    static QUEUED: RefCell<Vec<Queued>> = const { RefCell::new(Vec::new()) };
    static ACTIVE_JOB: RefCell<Option<JobMeta>> = const { RefCell::new(None) };
    static CLOSING: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) }; // hidden until the jobs are done: idle ticks seen
    static CUT_PENDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static DECIDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; // transfers whose route a worker is finding
}

/// Our own copier can take `paths` into `dir` directly: no name clash other than the items themselves, and writable.
fn direct_copy(paths: &[PathBuf], dir: &Path, cut: bool) -> bool {
    // our copier leaves folder links out (no loops): one copied on its own goes to the shell, which copies what it shows
    if !cut && paths.iter().any(|p| jobs::is_folder_link(p)) { return false; }
    !(cut && paths.iter().all(|p| jobs::same_volume(p, dir))) && jobs::can_fast_copy(paths, dir) && !jobs::clashes(paths, dir) && accepts(location::of(dir), || jobs::writable(dir))
}

/// The destination takes our copier. `writable` creates a file there, so a share or slow drive is not asked: the copy
/// itself says what it cannot write.
pub(crate) fn accepts(volume: Volume, writable: impl FnOnce() -> bool) -> bool { volume.slow() || writable() }

/// Whether the route of a transfer is found on a worker: `direct_copy` asks the disk for each item, and with a share or slow
/// drive on either end each question is a wait.
fn decides_behind(paths: &[PathBuf], dir: &Path, volume: impl Fn(&Path) -> Volume) -> bool {
    let mut seen = None; // the items of a selection nearly always share a drive
    volume(dir).slow() || paths.iter().any(|p| {
        let drive = p.components().next();
        if drive == seen { return false; }
        seen = drive;
        volume(p).slow()
    })
}

/// Starts a copy or move without blocking the UI thread: clean local copies/cross-volume moves use our parallel copier
/// (`jobs::copy`); conflicts, same-volume moves, folder links, protected folders and portable devices run `IFileOperation`
/// on a background STA worker thread (`shell_transfer`). Returns `true` if a transfer was started or queued.
pub(crate) fn start_transfer(
    h: HWND,
    paths: Vec<PathBuf>,
    dir: PathBuf,
    cut: bool,
    clipboard: u32,
    after: AfterTransfer,
    async_drop: Option<u64>,
) -> bool {
    let t = Queued { paths, dir, cut, clipboard, after, async_drop };
    if !decides_behind(&t.paths, &t.dir, location::of) {
        let fast = direct_copy(&t.paths, &t.dir, cut);
        return route(h, fast, t);
    }
    DECIDING.set(DECIDING.get() + 1);
    if clipboard != 0 && cut { CUT_PENDING.set(clipboard); } // a second Ctrl+V meanwhile must not move twice
    let hw = h as isize;
    let spawned = std::thread::Builder::new().spawn(move || {
        let fast = direct_copy(&t.paths, &t.dir, t.cut);
        let _ = wm::THEN.post(hw, Box::new(move |h| {
            DECIDING.set(DECIDING.get() - 1);
            route(h, fast, t);
            drain_queued(h);
        }));
    });
    if spawned.is_err() {
        DECIDING.set(DECIDING.get() - 1);
        sh::end_async_drop(async_drop, false);
    }
    spawned.is_ok()
}

/// `start_transfer` once it is known whether our copier can take it (`fast`).
fn route(h: HWND, fast: bool, t: Queued) -> bool {
    let Queued { paths, dir, cut, clipboard, after, async_drop } = t;
    let seq = cut.then_some(clipboard);
    if fast && !jobs::busy() {
        if jobs::copy(h as isize, paths, dir, seq) {
            ACTIVE_JOB.set(Some(JobMeta { after, async_drop }));
            if clipboard != 0 && cut { CUT_PENDING.set(clipboard); }
            true
        } else {
            sh::end_async_drop(async_drop, false);
            false
        }
    } else if fast {
        // One fast job runs at a time: hold this transfer until the running one finishes.
        QUEUED.with_borrow_mut(|q| q.push(Queued { paths, dir, cut, clipboard, after, async_drop }));
        if clipboard != 0 && cut { CUT_PENDING.set(clipboard); }
        true
    } else {
        shell_transfer::start_fileop(h, cut, paths, dir, if cut { clipboard } else { 0 }, after, async_drop)
    }
}

/// Handles a deferred drag-and-drop transfer posted by `IDropTarget::Drop` (`WM_DROP_TRANSFER`).
pub(crate) fn run_drop(h: HWND, drop: DropTransfer) {
    super::pasted::remember_selection();
    start_transfer(h, drop.paths, drop.dir, drop.cut, 0, drop.after, drop.async_drop);
}

/// Starts a non-blocking drop transfer directly from the UI thread (e.g. desktop icon dropped onto a folder icon).
pub(crate) fn start_drop(h: HWND, paths: Vec<PathBuf>, dir: PathBuf, cut: bool, async_drop: Option<u64>, after: AfterTransfer) {
    start_transfer(h, paths, dir, cut, 0, after, async_drop);
}

/// Completes drop/fence metadata attached to a `jobs::copy` when `WM_JOB` arrives.
pub(crate) fn finish_job_transfer(h: HWND, ok: bool) {
    let Some(meta) = ACTIVE_JOB.take() else { return };
    sh::end_async_drop(meta.async_drop, ok);
    if let AfterTransfer::Fence(fence_hwnd) = meta.after {
        fences::after_transfer(fence_hwnd as HWND);
    }
    let _ = h;
}

/// Pastes what is on the system clipboard (files copied or cut here or in any other file manager).
/// Returns `true` when an asynchronous transfer was started or queued.
pub(crate) fn paste(h: HWND, dir: &PathBuf) -> bool {
    if zipx::split_zip(dir).is_some() { return false; } // an archive is read-only here
    let clipboard = clipboard_sequence();
    if shell_transfer::has_clipboard(clipboard) { return true; }
    // this cut is already on its way (the clipboard keeps it until it has arrived)
    if clipboard != 0 && CUT_PENDING.get() == clipboard && (jobs::busy() || DECIDING.get() > 0 || QUEUED.with_borrow(|q| !q.is_empty())) { return true; }
    // shortcut: "cut" on a phone pastes as a copy, the originals stay
    let Some((paths, cut)) = sh::clip_get() else {
        if !sh::has_files() {
            // nothing to paste: nothing happens, as in Explorer
            if crate::clipboard_file::available() { crate::clipboard_file::paste_data(h, dir); }
            return false;
        }
        return shell_transfer::start_paste_items(h, dir.clone());
    };
    start_transfer(h, paths, dir.clone(), cut, clipboard, AfterTransfer::Paste, None)
}

/// "Paste shortcut", as in Explorer: a `.lnk` in `dir` for each file or folder on the clipboard ("name - Shortcut",
/// numbered when taken). The clipboard keeps what it holds, also after a cut. Returns the shortcuts made.
pub(crate) fn paste_shortcuts(h: HWND, dir: &PathBuf) -> Vec<PathBuf> {
    if zipx::split_zip(dir).is_some() { return Vec::new(); } // an archive is read-only here
    let Some((paths, _)) = sh::clip_get() else { return Vec::new() };
    make_shortcuts(h, &paths, dir)
}

/// A shortcut in `dir` to each of `paths` ("Paste shortcut", "Create shortcut"). Returns the ones made.
pub(crate) fn make_shortcuts(h: HWND, paths: &[PathBuf], dir: &Path) -> Vec<PathBuf> {
    let mut made = Vec::new();
    for p in paths {
        match sh::create_shortcut(p, dir) {
            Ok(lnk) => made.push(lnk),
            Err(e) => {
                warn(h, &e); // one box, not one per item: the rest would fail the same way (a read-only folder)
                break;
            }
        }
    }
    made
}

/// WinRust's own SendTo-desktop action: the Shell's SendTo Desktop item is missing from the menu built off the
/// shell's folder view, so create the shortcut on the user's Desktop directly (the desktop watcher refreshes it).
pub(crate) fn shortcuts_on_desktop(h: HWND, paths: &[PathBuf]) {
    if let Some(desktop_dir) = sh::desktop_dirs().into_iter().next() {
        let made = make_shortcuts(h, paths, &desktop_dir);
        if desk() && !made.is_empty() { reload(h); }
    }
}

/// Whether "Create shortcut" can work on `paths`, shown in `dir`: a drive, This PC and the Recycle Bin have no file to
/// point a `.lnk` at, and This PC is no folder to put one in.
pub(crate) fn can_make_shortcuts(paths: &[PathBuf], dir: &Path) -> bool {
    !no_folder(dir) && !paths.is_empty() && paths.iter().all(|p| p.is_absolute() && p.file_name().is_some() && !is_bin(p))
}

pub(crate) fn create_shortcut_label() -> &'static str {
    t!("Создать ярлык", "Create shortcut", ar: "إنشاء اختصار", ja: "ショートカットの作成", pt: "Criar atalho", zh: "创建快捷方式", cs: "Vytvořit zástupce", es: "Crear acceso directo", de: "Verknüpfung erstellen", fr: "Créer un raccourci", tr: "Kısayol oluştur", tw: "建立捷徑", ko: "바로 가기 만들기", uk: "Створити ярлик", pl: "Utwórz skrót")
}

pub(crate) fn send_to_desktop_label() -> &'static str {
    t!("Отправить на рабочий стол (ярлык)", "Send to desktop (create shortcut)", ar: "إرسال إلى سطح المكتب (إنشاء اختصار)", ja: "デスクトップへ送る (ショートカットの作成)", pt: "Enviar para a área de trabalho (criar atalho)", zh: "发送到桌面快捷方式", cs: "Odeslat na plochu (vytvořit zástupce)", es: "Enviar al escritorio (crear acceso directo)", de: "An Desktop senden (Verknüpfung erstellen)", fr: "Envoyer sur le Bureau (créer un raccourci)", tr: "Masaüstüne gönder (kısayol oluştur)", tw: "傳送到桌面 (建立捷徑)", ko: "바탕 화면으로 보내기(바로 가기 만들기)", uk: "Надіслати на робочий стіл (створити ярлик)", pl: "Wyślij na pulpit (utwórz skrót)")
}

pub(crate) fn paste_shortcut_label() -> &'static str {
    t!("Вставить ярлык", "Paste shortcut", ar: "لصق الاختصار", ja: "ショートカットの貼り付け", pt: "Colar atalho", zh: "粘贴快捷方式", cs: "Vložit zástupce", es: "Pegar acceso directo", de: "Verknüpfung einfügen", fr: "Coller le raccourci", tr: "Kısayol yapıştır", tw: "貼上捷徑", ko: "바로 가기 붙여넣기", uk: "Вставити ярлик", pl: "Wklej skrót")
}

/// A job moved everything that was cut: the clipboard is emptied, unless something else was copied meanwhile.
pub(crate) fn cut_arrived(clipboard: u32) {
    if clear_cut(true, clipboard, clipboard_sequence()) { sh::clip_clear(); }
}

/// Starts pastes held while another job was running (see `start_transfer`); called when a job finishes.
pub(crate) fn drain_queued(h: HWND) {
    // one at a time: a transfer a worker is still judging may be the next to run
    if jobs::busy() || DECIDING.get() > 0 { return; }
    while let Some(Queued { paths, dir, cut, clipboard, after, async_drop }) = QUEUED.with_borrow_mut(|q| (!q.is_empty()).then(|| q.remove(0))) {
        // The disk may have changed while it waited (a name appeared, a source went away): judge it again as a fresh transfer.
        let _ = start_transfer(h, paths, dir, cut, clipboard, after, async_drop);
        if jobs::busy() || DECIDING.get() > 0 { return; }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_link_is_not_left_to_our_copier() {
        use std::os::windows::process::CommandExt;
        let d = std::env::temp_dir().join(format!("rx-linkcopy-{}", std::process::id()));
        let (real, link, to) = (d.join("real"), d.join("link"), d.join("to"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(&to).unwrap();
        let ok = std::process::Command::new("cmd").creation_flags(0x0800_0000).args(["/c", "mklink", "/J"]).arg(&link).arg(&real).output().unwrap().status.success();
        assert!(ok, "mklink /J");
        assert!(direct_copy(std::slice::from_ref(&real), &to, false));
        assert!(!direct_copy(&[real, link.clone()], &to, false));
        let _ = fs::remove_dir(&link);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_transfer_with_a_share_or_cloud_drive_is_judged_on_a_worker() {
        let volume = |p: &Path| if p.starts_with(r"G:\") { Volume::Program } else { Volume::Local };
        let (here, there) = (PathBuf::from(r"C:\a\x"), PathBuf::from(r"G:\y"));
        let (local, cloud) = (Path::new(r"C:\to"), Path::new(r"G:\to"));
        assert!(decides_behind(std::slice::from_ref(&here), cloud, volume), "to the cloud");
        assert!(decides_behind(&[here.clone(), there], local, volume), "from it");
        assert!(!decides_behind(std::slice::from_ref(&here), local, volume));
    }

    #[test]
    fn no_probe_file_is_made_on_a_share_or_cloud_drive() {
        for volume in [Volume::Network, Volume::Program] { assert!(accepts(volume, || panic!("made a file there"))); }
        assert!(!accepts(Volume::Local, || false));
        assert!(accepts(Volume::Local, || true));
    }

    #[test]
    fn shortcuts_are_offered_for_files_and_folders_only() {
        let dir = Path::new(r"C:\work");
        let (file, folder) = (dir.join("a.txt"), dir.join("sub"));
        assert!(can_make_shortcuts(&[file.clone(), folder], dir));
        assert!(!can_make_shortcuts(&[], dir));
        assert!(!can_make_shortcuts(&[PathBuf::from(r"D:\")], dir), "a drive has no name to give the shortcut");
        assert!(!can_make_shortcuts(&[file.clone(), PathBuf::from(BIN)], dir));
        assert!(!can_make_shortcuts(&[file], Path::new(THIS_PC)));
    }

    #[test]
    fn cancelled_or_superseded_cut_stays_on_clipboard() {
        assert!(clear_cut(true, 10, 10));
        assert!(!clear_cut(false, 10, 10));
        assert!(!clear_cut(true, 10, 11));
        assert!(!clear_cut(true, 0, 0));
    }
}
