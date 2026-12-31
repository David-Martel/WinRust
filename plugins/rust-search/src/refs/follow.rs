//! Reading the change watch into the live ReFS index: while the drive is quiet, during the pause after an overflow and
//! while the drive is walked again, so that new files are found all the time and the watch does not fill up meanwhile.
use super::{REFS_SAVE_STEP, REFS_JID, tracker::RefsTracker, watch::{Change, DirWatch, WatchEvent}};
use crate::*;
use std::time::Duration;
use windows_sys::Win32::System::Threading::INFINITE;

/// What comes in this long is read at once.
const GATHER: Duration = Duration::from_millis(200);
const BATCH: usize = 16_384;
/// Changes kept for the index being built. More than this and the walk is taken for incomplete.
const BACKLOG: usize = 1 << 18;

/// A directory watch; the tests stand one in.
pub(crate) trait Events {
    fn recv(&mut self, timeout_ms: u32) -> WatchEvent;
}

impl Events for DirWatch {
    fn recv(&mut self, timeout_ms: u32) -> WatchEvent {
        DirWatch::recv(self, timeout_ms)
    }
}

/// One look at the watch: what it reported and whether it lost events.
#[derive(Default)]
struct Seen {
    changes: Vec<Change>,
    lost: bool,
}

/// Waits for events and applies all that are queued to the live index, if there is a tracker for it.
/// `current`: nothing is known to be missing, so the index may say it is complete.
fn read(sh: &Mutex<Shared>, watch: &mut impl Events, tracker: Option<&mut RefsTracker>, wait_ms: u32, current: bool) -> Result<Seen, u32> {
    let (mut got, mut error, mut wait) = (Seen::default(), None, wait_ms);
    while got.changes.len() < BATCH {
        match watch.recv(wait) {
            WatchEvent::Changes(more) => got.changes.extend(more),
            WatchEvent::Timeout => break,
            WatchEvent::Overflow => {
                got.lost = true;
                break;
            }
            WatchEvent::Error(err) => {
                error = Some(err);
                break;
            }
        }
        wait = 0;
    }
    if got.lost {
        lock(sh).idx.current = false;
    }
    if let (Some(tracker), false) = (tracker, got.changes.is_empty()) {
        let mut g = lock(sh);
        let applied = tracker.apply(&mut g.idx, &got.changes);
        g.usn = g.usn.saturating_add(applied as i64);
        g.idx.current = current && !got.lost;
    }
    error.map_or(Ok(got), Err)
}

/// Keeps the index current until the watch loses events. Err: the watch failed.
pub(crate) fn until_lost(sh: &Mutex<Shared>, watch: &mut impl Events, tracker: &mut RefsTracker) -> Result<(), u32> {
    loop {
        let got = read(sh, watch, Some(tracker), INFINITE, true)?;
        if got.lost {
            return Ok(());
        }
        if !got.changes.is_empty() {
            thread::sleep(GATHER);
        }
    }
}

/// The pause after an overflow. What the watch still reports goes into the index, so most new files are found at once.
/// Further losses change nothing: the walk that follows finds them.
pub(crate) fn during_pause(sh: &Mutex<Shared>, watch: &mut impl Events, tracker: &mut RefsTracker, pause: Duration) -> Result<(), u32> {
    let end = Instant::now() + pause;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let got = read(sh, watch, Some(tracker), left.as_millis().min(u128::from(u32::MAX - 1)) as u32, false)?;
        if got.lost || !got.changes.is_empty() {
            thread::sleep(GATHER.min(left));
        }
    }
}

/// Walks the drive and puts the result in place of the live index. `watch` was armed before the walk and is read all
/// through it: what it reports goes into the old index (if `tracker` fits it) and then into the new one.
/// Returns the new index's tracker and whether the watch lost events meanwhile.
pub(crate) fn walk_into(
    sh: &Mutex<Shared>,
    watch: &mut impl Events,
    mut tracker: Option<RefsTracker>,
    walk: impl FnOnce() -> Result<Index, String> + Send,
) -> Result<(RefsTracker, bool), String> {
    let (mut backlog, mut lost) = (Vec::new(), false);
    let mut idx = thread::scope(|s| {
        let walker = s.spawn(walk);
        while !walker.is_finished() {
            let got = read(sh, watch, tracker.as_mut(), GATHER.as_millis() as u32, false)
                .map_err(|e| format!("watch error {e} during the walk"))?;
            let any = got.lost || !got.changes.is_empty();
            lost |= got.lost;
            if backlog.len() + got.changes.len() <= BACKLOG {
                backlog.extend(got.changes);
            } else {
                lost = true;
            }
            if any && !walker.is_finished() {
                thread::sleep(GATHER);
            }
        }
        walker.join().map_err(|_| "the walk stopped unexpectedly".to_string())?
    })?;
    drop(tracker); // one side table at a time is enough
    let mut tracker = RefsTracker::from_index(&idx);
    tracker.apply(&mut idx, &backlog);
    idx.current = !lost;
    let mut g = lock(sh);
    // The snapshot is left to the periodic writer: it paces writes by their size, a walk after every overflow would not.
    // (`i64::MAX` kept an index with half a change in it off the disk; this one is whole.)
    let saved = g.saved.filter(|&at| at != i64::MAX);
    let usn = g.usn.saturating_add(REFS_SAVE_STEP);
    *g = Shared { idx, jid: REFS_JID, usn, saved };
    Ok((tracker, lost))
}

#[cfg(test)]
mod tests {
    use super::super::watch::Action;
    use super::*;
    use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};

    struct Fake(Receiver<WatchEvent>);

    impl Events for Fake {
        fn recv(&mut self, timeout_ms: u32) -> WatchEvent {
            match self.0.recv_timeout(Duration::from_millis(u64::from(timeout_ms))) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => WatchEvent::Timeout,
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(Duration::from_millis(u64::from(timeout_ms.min(50))));
                    WatchEvent::Timeout
                }
            }
        }
    }

    fn fake() -> (Sender<WatchEvent>, Fake) {
        let (tx, rx) = channel();
        (tx, Fake(rx))
    }

    fn added(path: &str) -> WatchEvent {
        WatchEvent::Changes(vec![Change { action: Action::Added, path: path.into() }])
    }

    fn index_of(names: &[&str]) -> Index {
        let mut idx = Index::new();
        for (i, name) in names.iter().enumerate() {
            idx.insert(i as u64 + 1, 0, name);
        }
        idx.current = true;
        idx
    }

    fn found(sh: &Mutex<Shared>, name: &str) -> bool {
        query(&lock(sh).idx, 'E', &[name.into()], &[]).1 == 1
    }

    fn shared(names: &[&str]) -> (Mutex<Shared>, RefsTracker) {
        let idx = index_of(names);
        let tracker = RefsTracker::from_index(&idx);
        (Mutex::new(Shared { idx, jid: REFS_JID, usn: 10, saved: Some(10) }), tracker)
    }

    // Protects: a file made while the drive is walked is found during the walk, and by the new index. Unread, the watch
    // would also fill up during a long walk and the drive would be walked once more for it.
    #[test]
    fn the_watch_is_read_while_the_drive_is_walked() {
        let (sh, tracker) = shared(&["old.txt"]);
        let (tx, mut watch) = fake();
        let seen = &sh;
        let (_, lost) = walk_into(&sh, &mut watch, Some(tracker), move || {
            tx.send(added("during.txt")).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !found(seen, "during.txt") {
                if Instant::now() > deadline {
                    return Err("nobody read the watch during the walk".into());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Ok(index_of(&["old.txt", "walked.txt"]))
        })
        .unwrap();
        assert!(!lost);
        assert!(["old.txt", "walked.txt", "during.txt"].iter().all(|n| found(&sh, n)));
        assert!(lock(&sh).idx.complete());
    }

    #[test]
    fn events_lost_during_the_walk_are_reported() {
        let (sh, tracker) = shared(&["old.txt"]);
        let (tx, mut watch) = fake();
        let (_, lost) = walk_into(&sh, &mut watch, Some(tracker), move || {
            tx.send(WatchEvent::Overflow).unwrap();
            thread::sleep(Duration::from_millis(600));
            Ok(index_of(&["walked.txt"]))
        })
        .unwrap();
        assert!(lost);
        assert!(!lock(&sh).idx.complete(), "a folder search must still walk the folder itself");
    }

    // Protects SSDs: a walk after an overflow must not write the whole index at once. The periodic writer does, paced.
    #[test]
    fn a_walk_leaves_the_snapshot_to_the_paced_writer() {
        let (sh, tracker) = shared(&["old.txt"]);
        let (_tx, mut watch) = fake();
        walk_into(&sh, &mut watch, Some(tracker), || Ok(index_of(&["walked.txt"]))).unwrap();
        assert_eq!(lock(&sh).saved, Some(10), "nothing was written by the walk itself");
        let mut wrote = false;
        save_with_step(&sh, REFS_SAVE_STEP, |_| {
            wrote = true;
            Ok(())
        })
        .unwrap();
        assert!(wrote, "due at the writer's next look");

        // An index a panic left half changed is kept off the disk; the walked one that replaces it is not.
        lock(&sh).saved = Some(i64::MAX);
        walk_into(&sh, &mut watch, None, || Ok(index_of(&["walked.txt"]))).unwrap();
        assert_eq!(lock(&sh).saved, None);
    }

    #[test]
    fn new_files_are_found_during_the_pause_after_an_overflow() {
        let (sh, mut tracker) = shared(&["old.txt"]);
        lock(&sh).idx.current = false;
        let (tx, mut watch) = fake();
        for event in [added("first.txt"), WatchEvent::Overflow, added("second.txt")] {
            tx.send(event).unwrap();
        }
        let started = Instant::now();
        during_pause(&sh, &mut watch, &mut tracker, Duration::from_millis(900)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(900), "a further loss does not end the pause");
        assert!(found(&sh, "first.txt") && found(&sh, "second.txt"));
        assert!(!lock(&sh).idx.complete());
    }

    #[test]
    fn following_stops_at_a_loss_or_an_error() {
        let (sh, mut tracker) = shared(&["old.txt"]);
        let (tx, mut watch) = fake();
        tx.send(added("new.txt")).unwrap();
        tx.send(WatchEvent::Overflow).unwrap();
        assert_eq!(until_lost(&sh, &mut watch, &mut tracker), Ok(()));
        assert!(found(&sh, "new.txt"), "what came before the loss is kept");
        assert!(!lock(&sh).idx.complete());
        tx.send(WatchEvent::Error(5)).unwrap();
        assert_eq!(until_lost(&sh, &mut watch, &mut tracker), Err(5));
    }
}
