//! When a ReFS drive is walked again after its change watch lost events, and how large the next watch is.
//! Windows does not say which folders an overflow was in, so the whole drive is walked: these rules keep that rare.
//! Pure: the caller measures the times. Without them build output had T: walked 45 times in 66 minutes.
use std::time::Duration;

/// How soon a lost file should be found. It holds for a single overflow while a walk takes under a minute, and for
/// repeated ones while it takes under 25 s. Longer walks are paced by their cost instead: see `overflow`.
const SOON: Duration = Duration::from_secs(120);
/// However much a walk costs, no pause is longer than this.
pub(crate) const LONGEST_PAUSE: Duration = Duration::from_secs(15 * 60);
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

    /// The watch lost events `quiet` after the last walk: how long to wait before the next one.
    ///
    /// The first overflow after quiet waits `SETTLE`. Under repeated ones walking takes at most a quarter of the time: from
    /// the third in a row the pause is at least three walks (the second waits one), never over `LONGEST_PAUSE`. Cheap walks
    /// wait longer than that, doubling each time, as long as a lost file is still found within two minutes.
    ///
    /// A lost file is found by the next walk: after the pause, the walk and, if a walk was running when the event was lost,
    /// the rest of that one. So at most `2 s + 2 walks` for a single overflow and `5 walks` under repeated ones (the pause
    /// being 3): about 5 minutes with 55 s walks, 25 minutes with 300 s walks. That is acceptable because the live watch
    /// finds nearly all new files at once, and a folder search walks the folder itself while the index is not complete.
    pub(crate) fn overflow(&mut self, quiet: Duration) -> Duration {
        if quiet >= QUIET {
            self.row = 0;
        }
        let row = self.row;
        self.row = self.row.saturating_add(1);
        if row == 0 {
            return SETTLE;
        }
        let doubled = SETTLE.saturating_mul(1 << row.min(16)).min(SOON.saturating_sub(self.walk.saturating_mul(2)));
        let share = self.walk.saturating_mul(if row == 1 { 1 } else { 3 });
        doubled.max(share).max(SETTLE).min(LONGEST_PAUSE)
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
        assert_eq!(pauses(s(14), 8), [2, 14, 42, 42, 42, 64, 92, 92].map(s));
        assert_eq!(pauses(s(55), 5), [2, 55, 165, 165, 165].map(s));
        assert_eq!(pauses(s(300), 5), [2, 300, 900, 900, 900].map(s));
        assert_eq!(pauses(Duration::from_millis(500), 8), [2, 4, 8, 16, 32, 64, 119, 119].map(s));
    }

    // The limit that matters on a drive whose walk costs most of a minute: walking takes a quarter of the time at most.
    #[test]
    fn under_repeated_overflows_walking_takes_a_quarter_of_the_time_at_most() {
        for walk in [1, 14, 55, 300].map(s) {
            let all = pauses(walk, 20);
            let share = |pauses: &[Duration]| {
                let walking = walk * pauses.len() as u32;
                walking.as_secs_f64() / (walking + pauses.iter().sum::<Duration>()).as_secs_f64()
            };
            assert!(share(&all[2..]) <= 0.25, "from the third overflow, walk {walk:?}: {}", share(&all[2..]));
            assert!(share(&all) < 0.27, "the first two wait less, walk {walk:?}: {}", share(&all));
        }
        // a walk of over 5 minutes meets the longest pause first
        assert_eq!(pauses(s(400), 3)[2], LONGEST_PAUSE);
    }

    // Protects search: after a single overflow, and on a drive with short walks, a lost file is found within two minutes.
    #[test]
    fn a_lost_file_is_found_within_two_minutes_while_walks_are_short() {
        for walk in [0, 1, 5, 14, 24].map(s) {
            let longest = pauses(walk, 40).into_iter().max().unwrap();
            assert!(walk + longest + walk <= SOON, "walk {walk:?}, pause {longest:?}");
        }
        for walk in [30, 55, 59].map(s) {
            assert!(walk + pauses(walk, 1)[0] + walk <= SOON, "a single overflow, walk {walk:?}");
        }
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
        assert_eq!(pace.overflow(s(1)), s(42));
        assert_eq!(pace.watch_bytes(), 8 << 20, "no larger than that");
        assert_eq!(pace.overflow(QUIET), SETTLE);
        assert_eq!(pace.watch_bytes(), 2 << 20);
        assert_eq!(pace.overflow(s(1)), s(14), "counted from the start again");
    }
}
