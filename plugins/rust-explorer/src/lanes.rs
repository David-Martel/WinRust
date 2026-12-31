//! One worker per volume, for what asks a volume something away from the window's thread. A drive or server that hangs holds
//! its own thread and no other volume's, and gets no second one.

use std::collections::BTreeMap;
use std::path::{Component, Path, Prefix};
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering::Relaxed}, mpsc::{SyncSender, TrySendError, sync_channel}};

type Job = Box<dyn FnOnce() + Send>;

/// The volume of `path` as a name: `c:`, `\\nas\films`. Nothing is asked of the volume.
pub(crate) fn key(path: &Path) -> String {
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => format!("{}:", l.to_ascii_lowercase() as char),
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(r"\\{}\{}", server.to_string_lossy(), share.to_string_lossy()).to_lowercase(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

#[derive(Default)]
struct Lane { busy: Arc<AtomicBool>, tx: Option<SyncSender<Job>> }

/// The volume is free again when the job is over, or when it never ran.
struct Release(Arc<AtomicBool>);

impl Drop for Release {
    fn drop(&mut self) { self.0.store(false, Relaxed); }
}

pub(crate) struct Lanes { name: &'static str, lanes: Mutex<BTreeMap<String, Lane>> }

impl Lanes {
    pub(crate) const fn new(name: &'static str) -> Self { Self { name, lanes: Mutex::new(BTreeMap::new()) } }

    pub(crate) fn busy(&self, key: &str) -> bool {
        self.lanes.lock().is_ok_and(|l| l.get(key).is_some_and(|l| l.busy.load(Relaxed)))
    }

    /// Runs `job` on the worker of `key`. False: that worker is still at its last one, or no thread can be had.
    pub(crate) fn run(&self, key: &str, job: impl FnOnce() + Send + 'static) -> bool {
        let Ok(mut lanes) = self.lanes.lock() else { return false };
        let lane = lanes.entry(key.into()).or_default();
        if lane.busy.swap(true, Relaxed) { return false; }
        let release = Release(lane.busy.clone());
        let mut job: Job = Box::new(move || { let _release = release; job() });
        if let Some(tx) = &lane.tx {
            match tx.try_send(job) {
                Ok(()) => return true,
                Err(TrySendError::Full(_)) => return false, // not while `busy` is kept; dropping the job frees the volume
                Err(TrySendError::Disconnected(back)) => job = back,
            }
        }
        let (tx, rx) = sync_channel::<Job>(1);
        if std::thread::Builder::new().name(format!("{} {key}", self.name)).spawn(move || {
            while let Ok(job) = rx.recv() { job(); }
        }).is_err() { return false; }
        let sent = tx.try_send(job).is_ok();
        lane.tx = Some(tx);
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn a_volume_is_named_by_its_letter_or_share() {
        let key = |p| key(Path::new(p));
        assert_eq!(key(r"C:\a\b"), "c:");
        assert_eq!(key(r"\\?\c:\a"), "c:");
        assert_eq!(key(r"D:\"), "d:");
        assert_eq!(key(r"\\NAS\Films\x"), r"\\nas\films");
        assert_eq!(key(r"\\?\UNC\nas\films"), r"\\nas\films");
        assert_ne!(key(r"\\nas\films"), key(r"\\nas\music"));
    }

    /// One hung folder stopped the refresh of every local folder, and one hung share that of every share.
    #[test]
    fn a_hung_volume_keeps_its_own_worker_only() {
        static LANES: Lanes = Lanes::new("test");
        for (hung, other) in [(r"G:\dir", r"C:\dir"), (r"\\nas\films", r"\\pc\share")] {
            let (release, wait) = channel::<()>();
            assert!(LANES.run(&key(Path::new(hung)), move || _ = wait.recv()));
            assert!(LANES.busy(&key(Path::new(hung))));
            for _ in 0..10 { assert!(!LANES.run(&key(Path::new(hung)), || panic!("a second job for a hung volume")), "no pile up"); }
            let (done, ran) = channel();
            assert!(LANES.run(&key(Path::new(other)), move || _ = done.send(())), "{other} waits for {hung}");
            ran.recv_timeout(WAIT).unwrap();
            release.send(()).unwrap();
            let end = Instant::now() + WAIT;
            while LANES.busy(&key(Path::new(hung))) { assert!(Instant::now() < end); std::thread::yield_now(); }
            let (done, ran) = channel();
            assert!(LANES.run(&key(Path::new(hung)), move || _ = done.send(std::thread::current().name().map(String::from))), "free again");
            assert!(ran.recv_timeout(WAIT).unwrap().is_some_and(|n| n.starts_with("test ")));
        }
    }
}
