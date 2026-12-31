//! Whether a share or a slow drive (`winrust_common::location`) is there, without asking it on a window's thread: one
//! question to an offline share takes some 21 s. One cache entry and at most one worker per share or drive. A question
//! returns at once with what is known; one that has not come back within `LIMIT` reads as "not reachable now", and nothing
//! more is asked of that volume until it does. Local disks are not kept here: they are asked directly.
use std::{borrow::Cow, collections::{HashMap, VecDeque}, io, path::{Component, Path, PathBuf, Prefix}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, atomic::{AtomicU32, Ordering::Relaxed}};
use std::time::{Duration, Instant};
use winrust_common::{location::{self, Volume}, t};

const LIMIT: Duration = Duration::from_secs(3);
/// How long an answer is taken as it is.
const FRESH: Duration = Duration::from_secs(30);
/// How long a click's check may take and still be acted on: a disk that has to spin up is, an offline share (some 21 s) not.
const PATIENCE: Duration = Duration::from_secs(10);
/// Checks that may wait for a volume's worker: a person does not click more often than this before `LIMIT`.
const MOST_WAITING: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Reach { Yes, No, Unknown }

#[derive(Clone, Copy, Default)]
struct Known {
    last: Option<bool>,
    at: Option<(Instant, u32)>, // when it answered, and the generation of the question
    asking: Option<Instant>,
}

/// What to say now, and whether to ask the volume again.
fn rule(k: &Known, now: Instant, generation: u32) -> (Reach, bool) {
    let last = match k.last { Some(true) => Reach::Yes, Some(false) => Reach::No, None => Reach::Unknown };
    if let Some(since) = k.asking {
        return (if now.duration_since(since) >= LIMIT { Reach::No } else { last }, false);
    }
    let fresh = k.at.is_some_and(|(at, asked)| asked == generation && now.duration_since(at) < FRESH);
    (last, !fresh)
}

/// The share or drive `path` lies on, as a folder that can be asked about. None: a bare `\\server`, or no full path.
fn root_of(path: &Path) -> Option<PathBuf> {
    let Some(Component::Prefix(p)) = path.components().next() else { return None };
    match p.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) if !share.is_empty() =>
            Some(format!(r"\\{}\{}\", server.to_string_lossy(), share.to_string_lossy()).to_lowercase().into()),
        Prefix::Disk(l) | Prefix::VerbatimDisk(l) => Some(format!(r"{}:\", (l as char).to_ascii_uppercase()).into()),
        _ => None,
    }
}

/// A server that refuses or wants a password is there all the same.
fn answers(asked: &io::Result<()>) -> bool {
    // ACCESS_DENIED, INVALID_PASSWORD, SESSION_CREDENTIAL_CONFLICT, NOT_AUTHENTICATED, LOGON_FAILURE, BAD_USERNAME
    asked.as_ref().map_or_else(|e| matches!(e.raw_os_error(), Some(5 | 86 | 1219 | 1244 | 1326 | 2202)), |()| true)
}

/// An answer that comes long after the click counts as none: a move must not start on its own by then.
fn in_time(there: bool, asked: Instant, answered: Instant) -> Option<bool> { (answered.duration_since(asked) < PATIENCE).then_some(there) }

/// Work for a volume's worker; it returns whether the volume is there.
type Job = Box<dyn FnOnce(&Book, &Path) -> bool + Send>;

#[derive(Default)]
struct Lane { known: Known, jobs: VecDeque<Job>, busy: bool }

struct Book {
    lanes: Mutex<HashMap<PathBuf, Lane>>,
    generation: AtomicU32, // goes up when drives or the network change
    probe: Box<dyn Fn(&Path) -> bool + Send + Sync>,
}

impl Book {
    fn new(probe: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Arc<Book> {
        Arc::new(Book { lanes: Mutex::default(), generation: AtomicU32::new(0), probe: Box::new(probe) })
    }

    fn lanes(&self) -> MutexGuard<'_, HashMap<PathBuf, Lane>> { self.lanes.lock().unwrap_or_else(|e| e.into_inner()) }

    fn peek(self: &Arc<Self>, root: &Path, now: Instant) -> Reach {
        let mut lanes = self.lanes();
        let lane = lanes.entry(root.to_path_buf()).or_default();
        let (reach, ask) = rule(&lane.known, now, self.generation.load(Relaxed));
        if ask && !lane.busy {
            lane.jobs.push_back(Box::new(|book: &Book, root: &Path| (book.probe)(root)));
            self.start(lane, root);
        }
        reach
    }

    /// `test` on the volume's worker, then `done` with its answer, or None if that took longer than `PATIENCE`. `done(None)`
    /// at once, on the caller's thread, when the volume has not answered for `LIMIT`: nothing is queued behind a stuck one.
    fn check(self: &Arc<Self>, root: &Path, now: Instant, test: impl FnOnce() -> bool + Send + 'static, done: impl FnOnce(Option<bool>) + Send + 'static) {
        let mut lanes = self.lanes();
        let lane = lanes.entry(root.to_path_buf()).or_default();
        if lane.known.asking.is_some_and(|since| now.duration_since(since) >= LIMIT) || lane.jobs.len() >= MOST_WAITING {
            drop(lanes);
            return done(None);
        }
        lane.jobs.push_back(Box::new(move |book: &Book, root: &Path| {
            let there = test();
            done(in_time(there, now, Instant::now()));
            there || (book.probe)(root) // one folder that is missing says nothing about the volume
        }));
        if !lane.busy { self.start(lane, root); }
    }

    fn start(self: &Arc<Self>, lane: &mut Lane, root: &Path) {
        let (book, root) = (self.clone(), root.to_path_buf());
        lane.busy = std::thread::Builder::new().spawn(move || book.work(&root)).is_ok();
        if !lane.busy { lane.jobs.clear(); }
    }

    fn work(&self, root: &Path) {
        loop {
            let (job, generation) = {
                let mut lanes = self.lanes();
                let Some(lane) = lanes.get_mut(root) else { return };
                let Some(job) = lane.jobs.pop_front() else { lane.busy = false; return };
                lane.known.asking = Some(Instant::now());
                (job, self.generation.load(Relaxed))
            };
            let there = job(self, root);
            if let Some(lane) = self.lanes().get_mut(root) {
                lane.known = Known { last: Some(there), at: Some((Instant::now(), generation)), asking: None };
            }
        }
    }
}

static BOOK: OnceLock<Arc<Book>> = OnceLock::new();

fn book() -> &'static Arc<Book> {
    BOOK.get_or_init(|| {
        watch_network();
        Book::new(|root| answers(&std::fs::metadata(root).map(drop)))
    })
}

/// A network came or went: what is known of the shares and clouds is asked again. Registered once, for the process's life.
fn watch_network() {
    use windows_sys::Win32::NetworkManagement::IpHelper::{MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE, NotifyIpInterfaceChange};
    unsafe extern "system" fn came_or_went(_: *const core::ffi::c_void, _: *const MIB_IPINTERFACE_ROW, _: MIB_NOTIFICATION_TYPE) { changed(); }
    let mut handle = std::ptr::null_mut();
    unsafe { NotifyIpInterfaceChange(0 /* AF_UNSPEC */, Some(came_or_went), std::ptr::null(), false, &mut handle) };
}

/// Drives or the network changed (`WM_DEVICECHANGE`, the network notification): answers are asked again, and kept until then.
pub(crate) fn changed() {
    if let Some(book) = BOOK.get() { book.generation.fetch_add(1, Relaxed); }
}

/// What is known of the share or slow drive `path` lies on, at once. None: a local disk, ask it directly.
pub(crate) fn known(path: &Path) -> Option<Reach> {
    if !location::of(path).slow() { return None; }
    Some(root_of(path).map_or(Reach::Unknown, |root| book().peek(&root, Instant::now())))
}

/// `test(path)` away from the window, on the one worker of the volume, then `done` there. None: not reachable now.
pub(crate) fn check(path: &Path, test: fn(&Path) -> bool, done: impl FnOnce(Option<bool>) + Send + 'static) {
    let path = path.to_path_buf();
    let Some(root) = root_of(&path) else { return done(None) }; // a bare \\server is no folder or file
    book().check(&root, Instant::now(), move || test(&path), done);
}

/// Whether a target is offered at all: on a share or slow drive always (never dropped for lack of an answer), else if `ask` says so.
pub(crate) fn listed(volume: Volume, ask: impl FnOnce() -> bool) -> bool { volume.slow() || ask() }

/// `is_dir` for a window's thread, where a refusal is right for a share known not to answer (a drop, a console).
fn dir_on(reach: Option<Reach>, ask: impl FnOnce() -> bool) -> bool {
    reach.map_or_else(ask, |r| r != Reach::No)
}

pub(crate) fn maybe_dir(path: &Path) -> bool { dir_on(known(path), || path.is_dir()) }

/// A menu label: a target whose share or drive does not answer stays, marked, and can still be picked (it may ask to sign in).
pub(crate) fn marked(label: &str, reach: Option<Reach>) -> Cow<'_, str> {
    if reach != Some(Reach::No) { return label.into(); }
    let why = t!("недоступно", "not reachable", ja: "接続できません", pt: "inacessível", zh: "无法访问", cs: "nedostupné", es: "no disponible", de: "nicht erreichbar", fr: "inaccessible", tr: "erişilemiyor", tw: "無法存取", ko: "연결할 수 없음", uk: "недоступно", ar: "تعذر الوصول", pl: "niedostępne");
    format!("{label} ({why})").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicUsize, mpsc::{Receiver, Sender, channel}};

    #[test]
    fn an_answer_is_kept_until_it_is_old_or_the_world_changed() {
        let start = Instant::now();
        assert_eq!(rule(&Known::default(), start, 0), (Reach::Unknown, true));
        let yes = Known { last: Some(true), at: Some((start, 0)), asking: None };
        assert_eq!(rule(&yes, start + FRESH / 2, 0), (Reach::Yes, false));
        assert_eq!(rule(&yes, start + FRESH, 0), (Reach::Yes, true), "old, and still the best there is");
        assert_eq!(rule(&yes, start, 1), (Reach::Yes, true), "a drive or a network came or went");
        let asking = Known { asking: Some(start), ..yes };
        assert_eq!(rule(&asking, start + LIMIT / 2, 1), (Reach::Yes, false), "one question at a time");
        assert_eq!(rule(&asking, start + LIMIT, 1), (Reach::No, false), "not reachable now");
        assert_eq!(rule(&asking, start + FRESH * 100, 7), (Reach::No, false));
    }

    #[test]
    fn an_answer_that_comes_too_late_is_not_acted_on() {
        let t = Instant::now();
        assert_eq!(in_time(true, t, t + PATIENCE / 2), Some(true));
        assert_eq!(in_time(false, t, t), Some(false));
        assert_eq!(in_time(true, t, t + PATIENCE), None);
    }

    #[test]
    fn a_path_is_kept_by_its_share_or_drive() {
        for (path, root) in [(r"\\NAS\Films\a\b.mkv", r"\\nas\films\"), (r"\\?\UNC\nas\films", r"\\nas\films\"), (r"g:\My Drive\a", r"G:\")] {
            assert_eq!(root_of(Path::new(path)), Some(PathBuf::from(root)), "{path}");
        }
        for path in [r"\\nas", "relative", "shell:startup"] { assert_eq!(root_of(Path::new(path)), None, "{path}"); }
    }

    #[test]
    fn a_server_that_refuses_is_there() {
        for code in [5, 1326, 1219] { assert!(answers(&Err(io::Error::from_raw_os_error(code))), "{code}"); }
        for code in [2, 53, 67, 121] { assert!(!answers(&Err(io::Error::from_raw_os_error(code))), "{code}"); }
        assert!(answers(&Ok(())));
    }

    /// A volume that does not answer until the test lets it: each question is counted.
    fn stuck() -> (Arc<Book>, Arc<AtomicUsize>, Sender<bool>) {
        let (release, held): (Sender<bool>, Receiver<bool>) = channel();
        let (held, count) = (Mutex::new(held), Arc::new(AtomicUsize::new(0)));
        let asked = count.clone();
        let book = Book::new(move |_| {
            asked.fetch_add(1, Relaxed);
            held.lock().unwrap().recv().unwrap_or(false)
        });
        (book, count, release)
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_stuck_volume_is_asked_once_and_reads_as_not_reachable() {
        let (book, count, release) = stuck();
        let (root, start) = (Path::new(r"\\test\stuck\"), Instant::now());
        assert_eq!(book.peek(root, start), Reach::Unknown);
        until("the question was not asked", || count.load(Relaxed) == 1);
        let late = start + FRESH * 3;
        for _ in 0..200 { assert_eq!(book.peek(root, late), Reach::No); }
        let (told, heard) = channel();
        book.check(root, late, || panic!("asked a stuck volume"), move |a| told.send(a).unwrap());
        assert_eq!(heard.try_recv(), Ok(None), "answered at once, nothing queued");
        assert_eq!(count.load(Relaxed), 1);
        assert_eq!(book.lanes()[root].jobs.len(), 0);
        release.send(true).unwrap();
        until("the late answer is lost", || book.lanes()[root].known.asking.is_none());
        assert_eq!(book.peek(root, Instant::now()), Reach::Yes);
        assert_eq!(count.load(Relaxed), 1, "a fresh answer is not asked again");
        book.generation.fetch_add(1, Relaxed);
        assert_eq!(book.peek(root, Instant::now()), Reach::Yes, "the old answer while the new one is on its way");
        until("a change did not ask again", || count.load(Relaxed) == 2);
        release.send(false).unwrap();
        until("no second answer", || book.lanes()[root].known.asking.is_none());
        assert_eq!(book.peek(root, Instant::now()), Reach::No);
    }

    #[test]
    fn a_check_waits_its_turn_on_the_volumes_worker() {
        let (book, count, release) = stuck();
        let root = Path::new(r"\\test\busy\");
        book.peek(root, Instant::now());
        until("no probe", || count.load(Relaxed) == 1);
        let (told, heard) = channel();
        book.check(root, Instant::now(), || true, move |a| told.send(a).unwrap());
        assert!(heard.try_recv().is_err(), "no second worker");
        release.send(true).unwrap();
        assert_eq!(heard.recv_timeout(Duration::from_secs(10)), Ok(Some(true)));
    }

    #[test]
    fn a_target_on_a_share_or_cloud_stays_and_is_only_marked() {
        for volume in [Volume::Network, Volume::Program] { assert!(listed(volume, || panic!("asked the volume"))); }
        assert!(!listed(Volume::Local, || false));
        assert!(dir_on(Some(Reach::Unknown), || panic!("asked")) && dir_on(Some(Reach::Yes), || panic!("asked")));
        assert!(!dir_on(Some(Reach::No), || panic!("asked")));
        assert!(!dir_on(None, || false));
        assert_eq!(marked("NAS", Some(Reach::No)), "NAS (недоступно)");
        for r in [None, Some(Reach::Yes), Some(Reach::Unknown)] { assert_eq!(marked("NAS", r), "NAS"); }
    }
}
