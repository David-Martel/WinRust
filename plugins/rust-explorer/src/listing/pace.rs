//! How often a slow folder (a share, a cloud that poses as a disk) is listed again: as seldom as its cost asks.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(6); // the shortest wait
const LATE: Duration = Duration::from_secs(120); // the longest, whatever the cost or the failures
const SHARE: u32 = 50; // listing may take 1/50 of the time

/// What the last listing cost.
#[derive(Clone, Copy, Default)]
struct Pace { done: Option<Instant>, took: Duration, failures: u32 }

impl Pace {
    /// Twice as long after each failure in a row.
    fn wait(&self) -> Duration { self.took.saturating_mul(SHARE).max(SOON).saturating_mul(1 << self.failures.min(8)).min(LATE) }

    fn due(&self, now: Instant) -> bool { self.done.is_none_or(|done| now.saturating_duration_since(done) >= self.wait()) }

    /// Counted from the end of the listing: one longer than the wait must not run back to back.
    fn listed(&mut self, now: Instant, took: Duration, ok: bool) {
        (self.done, self.took) = (Some(now), took);
        self.failures = if ok { 0 } else { self.failures.saturating_add(1) };
    }

    /// The user asked for the folder, and it is being read for that: the failures before it are forgotten.
    fn asked(&mut self, now: Instant) { (self.done, self.failures) = (Some(now), 0); }

    /// What the listing found could not be shown: it is not worth a long wait.
    fn missed(&mut self) { self.took = Duration::ZERO; }
}

static FOLDER: Mutex<Option<(PathBuf, Pace)>> = Mutex::new(None); // the slow folder on screen

/// Whether it is time to list `dir` again. Another folder than last time has no cost yet.
pub(super) fn due(dir: &Path, now: Instant) -> bool {
    let Ok(mut folder) = FOLDER.lock() else { return false };
    if folder.as_ref().is_none_or(|f| f.0 != dir) { *folder = Some((dir.into(), Pace::default())); }
    folder.as_ref().is_some_and(|f| f.1.due(now))
}

/// From the worker: what listing `dir` cost. A listing that ends after the window went on says nothing.
pub(super) fn listed(dir: &Path, took: Duration, ok: bool) {
    if let Ok(mut folder) = FOLDER.lock() && let Some((_, pace)) = folder.as_mut().filter(|f| f.0 == dir) {
        pace.listed(Instant::now(), took, ok);
    }
}

/// F5: the folder is read now.
pub(crate) fn asked() {
    if let Ok(mut folder) = FOLDER.lock() && let Some((_, pace)) = folder.as_mut() { pace.asked(Instant::now()); }
}

/// A menu or a name box was open when the rows arrived: they are fetched again after the shortest wait.
pub(super) fn missed() {
    if let Ok(mut folder) = FOLDER.lock() && let Some((_, pace)) = folder.as_mut() { pace.missed(); }
}

/// The window came back: the next look lists the folder whatever it cost.
pub(crate) fn forget() {
    if let Ok(mut folder) = FOLDER.lock() { *folder = None; }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn after(took: Duration, results: &[bool]) -> (Pace, Instant) {
        let (mut pace, now) = (Pace::default(), Instant::now());
        for &ok in results { pace.listed(now, took, ok); }
        (pace, now)
    }

    #[test]
    fn a_cheap_listing_is_repeated_after_the_shortest_wait() {
        assert!(Pace::default().due(Instant::now()));
        let (pace, now) = after(MS, &[true]);
        assert!(!pace.due(now + SOON - MS));
        assert!(pace.due(now + SOON));
    }

    #[test]
    fn the_wait_follows_what_the_listing_cost() {
        let (pace, now) = after(500 * MS, &[true]);
        assert_eq!(pace.wait(), Duration::from_secs(25));
        assert!(!pace.due(now + SOON));
        assert_eq!(after(Duration::from_secs(60), &[true]).0.wait(), LATE);
    }

    #[test]
    fn failures_back_off_up_to_a_limit_and_a_success_or_the_user_ends_it() {
        let waits: Vec<u64> = (1..=8).map(|n| after(MS, &vec![false; n]).0.wait().as_secs()).collect();
        assert_eq!(waits, [12, 24, 48, 96, 120, 120, 120, 120]);
        assert_eq!(after(MS, &[false, false, true]).0.wait(), SOON);
        let (mut pace, now) = after(MS, &[false, false, false]);
        pace.asked(now);
        assert_eq!(pace.wait(), SOON);
        assert_eq!(after(MS, &[false; 100]).0.wait(), LATE, "no overflow");
    }

    #[test]
    fn rows_that_could_not_be_shown_are_fetched_again_soon() {
        let (mut pace, _) = after(Duration::from_secs(60), &[true]);
        pace.missed();
        assert_eq!(pace.wait(), SOON);
    }

    #[test]
    fn a_late_listing_of_another_folder_is_dropped() {
        let (a, b, now) = (Path::new(r"X:\a"), Path::new(r"X:\b"), Instant::now());
        assert!(due(a, now));
        assert!(due(b, now));
        listed(a, Duration::from_secs(60), true);
        assert!(due(b, Instant::now()), "the cost of a says nothing of b");
        listed(b, MS, true);
        assert!(!due(b, Instant::now()));
        forget();
        assert!(due(b, Instant::now()));
    }
}
