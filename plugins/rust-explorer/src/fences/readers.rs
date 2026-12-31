//! The workers that read what the fences show: one a folder, kept for as long as the folder is wanted.
//! Kept, because a change notification belongs to the thread that asked for it: when that thread ends, Windows cancels
//! the request and signals the handle at once, so a watch is only quiet while its worker lives.

use super::*;
use std::sync::{Arc, atomic::{AtomicBool, Ordering::Relaxed}, mpsc::{SyncSender, sync_channel}};

pub(super) struct Reader { folder: PathBuf, wake: SyncSender<()>, busy: Arc<AtomicBool> }

/// A worker per folder, so a share that hangs holds its own thread and gets no second one.
pub(super) type Readers = Mutex<Vec<Reader>>;

fn lock(readers: &Readers) -> std::sync::MutexGuard<'_, Vec<Reader>> { readers.lock().unwrap_or_else(|e| e.into_inner()) }

/// Has the worker of `folder` run its work, starting one that runs `work` if there is none. One that is still at it
/// runs once more afterwards if `again`. A worker keeps the `work` it was started with. True: an idle worker took it.
pub(super) fn ask(readers: &Readers, folder: PathBuf, again: bool, mut work: impl FnMut(&Path) + Send + 'static) -> bool {
    let mut all = lock(readers);
    if let Some(r) = all.iter().find(|r| r.folder == folder) {
        let idle = !r.busy.swap(true, Relaxed);
        if idle || again { let _ = r.wake.try_send(()); } // full: one more run is asked for already
        return idle;
    }
    let (wake, asked) = sync_channel(1);
    let busy = Arc::new(AtomicBool::new(true));
    let (at, state) = (folder.clone(), busy.clone());
    let spawned = std::thread::Builder::new().spawn(move || while asked.recv().is_ok() {
        state.store(true, Relaxed);
        work(&at);
        state.store(false, Relaxed);
    });
    if spawned.is_err() { return false; }
    let _ = wake.try_send(());
    all.push(Reader { folder, wake, busy });
    true
}

/// Ends the workers of folders not in `wanted`, each after what it is at.
pub(super) fn keep(readers: &Readers, wanted: &[PathBuf]) { lock(readers).retain(|r| wanted.contains(&r.folder)); }

#[cfg(test)]
pub(super) fn serves(readers: &Readers, folder: &Path) -> bool { lock(readers).iter().any(|r| r.folder == folder) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::{Duration, Instant};

    #[test]
    fn a_folder_that_hangs_is_read_by_one_worker_and_the_desktop_goes_on() {
        static AT: Readers = Mutex::new(Vec::new());
        let (release, held) = channel::<()>();
        let (ended, end) = channel();
        let (starts, begun) = channel();
        let folder = PathBuf::from(r"G:\hangs");
        let started = ask(&AT, folder.clone(), false, move |_| {
            starts.send(()).ok();
            let released = held.recv_timeout(Duration::from_secs(5)).is_ok();
            ended.send((released, std::thread::current().id())).ok();
        });
        assert!(started && end.try_recv().is_err(), "the caller does not wait for the folder");
        begun.recv_timeout(Duration::from_secs(10)).expect("reading"); // before that, a request is covered by this read
        assert!(!ask(&AT, folder.clone(), false, |_| panic!("a second worker for one folder")));
        assert!(!ask(&AT, folder.clone(), true, |_| panic!("a second worker for one folder")));
        release.send(()).ok();
        release.send(()).ok();
        let first = end.recv_timeout(Duration::from_secs(10)).expect("the first reading");
        let more = end.recv_timeout(Duration::from_secs(10)).expect("once more, as asked");
        assert!(first.0 && more.0);
        assert_eq!(first.1, more.1, "the same thread");
        release.send(()).ok();
        let until = Instant::now() + Duration::from_secs(10);
        while !ask(&AT, folder.clone(), false, |_| {}) { assert!(Instant::now() < until, "never free again"); std::thread::yield_now(); }
    }

    #[test]
    fn a_worker_lives_as_long_as_its_folder_is_wanted() {
        static AT: Readers = Mutex::new(Vec::new());
        let (alive, gone) = channel::<()>(); // the sender ends with the worker's work
        let folder = PathBuf::from(r"G:\wanted");
        ask(&AT, folder.clone(), false, move |_| _ = &alive);
        keep(&AT, std::slice::from_ref(&folder));
        assert_eq!(gone.recv_timeout(Duration::from_millis(300)), Err(RecvTimeoutError::Timeout), "kept, idle");
        keep(&AT, &[]);
        assert_eq!(gone.recv_timeout(Duration::from_secs(10)), Err(RecvTimeoutError::Disconnected));
        assert!(!serves(&AT, &folder));
    }
}
