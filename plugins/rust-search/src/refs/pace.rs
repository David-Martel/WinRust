//! When a ReFS drive is walked again after its change watch lost events, and how large the next watch is.
//! Windows does not say which folders an overflow was in, so the whole drive is walked: these rules keep that rare.
//! Pure: the caller measures the times. Without them build output had T: walked 45 times in 66 minutes.
use std::time::Duration;

/// A file whose notification was lost is found at most this long after, while a walk takes under a minute.
pub(crate) const LONGEST_DELAY: Duration = Duration::from_secs(120);
/// The pause after a single overflow: the burst is let through, then walked.
pub(crate) const SETTLE: Duration = Duration::from_secs(2);
/// After this long without an overflow, the next one is a single one again.
const QUIET: Duration = Duration::from_secs(300);
/// The watch of a drive that keeps up; after overflows it is made four times larger each time, up to sixteen times.
pub(crate) const WATCH_BYTES: usize = 512 << 10;

#[derive(Default)]
pub(crate) struct Pace {
    row: u32, // overflows since the last quiet time
    walk: Duration,
}

impl Pace {
    /// How long the walk just finished took.
    pub(crate) fn walked(&mut self, took: Duration) {
        self.walk = took;
    }

    /// The watch lost events `quiet` after the last walk: how long to wait before the next one. It doubles with each
    /// overflow in a row, starting from what a walk costs. The wait, the rest of a walk that was running when the events
    /// were lost and the next walk together stay within `LONGEST_DELAY`; a walk of a minute or more leaves no room for that.
    pub(crate) fn overflow(&mut self, quiet: Duration) -> Duration {
        if quiet >= QUIET {
            self.row = 0;
        }
        let grown = match self.row {
            0 => SETTLE,
            n => self.walk.max(SETTLE * 2).saturating_mul(1 << (n - 1).min(16)),
        };
        self.row = self.row.saturating_add(1);
        grown.min(LONGEST_DELAY.saturating_sub(self.walk.saturating_mul(2))).max(SETTLE)
    }

    /// The size of the next watch: Windows holds a second buffer of the same size, so a drive that has not overflowed
    /// keeps the small one.
    pub(crate) fn watch_bytes(&self) -> usize {
        WATCH_BYTES << (2 * self.row.min(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    fn pauses(walk: Duration, n: usize) -> Vec<Duration> {
        let mut pace = Pace::default();
        pace.walked(walk);
        (0..n).map(|_| pace.overflow(s(1))).collect()
    }

    // Protects the CPU: a drive that overflows again and again must not be walked again and again.
    #[test]
    fn the_pause_grows_with_repeated_overflows_and_with_the_walk() {
        assert_eq!(pauses(s(14), 6), [2, 14, 28, 56, 92, 92].map(s));
        assert_eq!(pauses(Duration::from_millis(500), 8), [2, 4, 8, 16, 32, 64, 119, 119].map(s));
        assert!(pauses(s(30), 2)[1] > pauses(s(14), 2)[1], "a dearer walk is waited for longer");
    }

    // Protects search: however long the drive keeps overflowing, a lost file is found within two minutes.
    #[test]
    fn a_lost_file_is_found_within_two_minutes() {
        for walk in [0, 1, 5, 14, 30, 45, 59].map(s) {
            let longest = pauses(walk, 40).into_iter().max().unwrap();
            assert!(walk + longest + walk <= LONGEST_DELAY, "walk {walk:?}, pause {longest:?}");
        }
        // Two walks of a minute are two minutes already: no pause is added to them.
        assert_eq!(pauses(s(300), 5), [SETTLE; 5]);
    }

    #[test]
    fn the_pause_and_the_watch_fall_back_after_quiet() {
        let mut pace = Pace::default();
        pace.walked(s(14));
        assert_eq!(pace.watch_bytes(), 512 << 10);
        assert_eq!(pace.overflow(s(1)), SETTLE);
        assert_eq!(pace.watch_bytes(), 2 << 20);
        assert_eq!(pace.overflow(s(299)), s(14));
        assert_eq!(pace.watch_bytes(), 8 << 20);
        assert_eq!(pace.overflow(s(1)), s(28));
        assert_eq!(pace.watch_bytes(), 8 << 20, "no larger than that");
        assert_eq!(pace.overflow(QUIET), SETTLE);
        assert_eq!(pace.watch_bytes(), 2 << 20);
    }
}
