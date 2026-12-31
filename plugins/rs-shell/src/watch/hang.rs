//! When a program that stops answering its window is taken for hung and restarted. Pure: no Win32 calls.
//! A wrong restart loses what the user was doing and a late one costs seconds, so every doubt waits.
use std::time::Duration;

/// No answer for at least this long, over at least `PROBES` probes in a row.
pub(crate) const HUNG_AFTER: Duration = Duration::from_secs(30);
const PROBES: u32 = 3;
/// Nothing is restarted this soon after rs-shell or the program started, or after sleep, a lock or a change of the
/// screens: each of them can keep a healthy program busy for a while.
pub(crate) const GRACE: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    /// The probe ran into its time limit.
    No,
    /// The probe itself failed (the window went away, access denied): proves nothing.
    Unknown,
}

/// The session as it is at a probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Around {
    /// How long the PC has slept since it started.
    pub(crate) asleep: Duration,
    /// A number that changes with the monitors.
    pub(crate) screens: u64,
    /// Locked, at the secure desktop or disconnected.
    pub(crate) locked: bool,
}

/// One probe. Times are since rs-shell started, on a clock of its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Probe {
    pub(crate) asked: Duration,
    pub(crate) done: Duration,
    pub(crate) pid: u32,
    pub(crate) answer: Answer,
    pub(crate) around: Around,
    pub(crate) debugger: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    /// Something started or changed less than `GRACE` ago.
    Unsettled,
    Debugger,
}

/// What to do after a probe. Everything but `Nothing` is a decision worth a line in the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Nothing,
    /// Silent this long, and left alone.
    Held(Duration, Why),
    /// It answered again after being held.
    Recovered(Duration),
    /// Silent this long: restart it.
    Restart(Duration),
}

#[derive(Default)]
pub(crate) struct Hang {
    pid: u32,
    since: Option<Duration>, // the first unanswered probe of this silence
    probes: u32,
    calm: Duration, // no restart before
    around: Option<Around>,
    held: Option<Why>, // said already for this silence
}

impl Hang {
    pub(crate) fn new() -> Self {
        Self { calm: GRACE, ..Self::default() }
    }

    /// No window to probe: what was counted of a silence is dropped.
    pub(crate) fn forget(&mut self) {
        (self.since, self.probes, self.held) = (None, 0, None);
    }

    pub(crate) fn observe(&mut self, p: Probe) -> Verdict {
        if p.pid != self.pid {
            self.pid = p.pid;
            self.forget();
            self.calm = self.calm.max(p.done + GRACE);
        }
        let before = self.around.replace(p.around);
        // Two seconds: the two clocks that give the time asleep do not step together.
        let slept = |was: Around| p.around.asleep > was.asleep + Duration::from_secs(2) || p.around.screens != was.screens;
        if p.around.locked || before.is_some_and(|was| was.locked || slept(was)) {
            self.forget();
            self.calm = p.done + GRACE;
            return Verdict::Nothing;
        }
        match p.answer {
            Answer::Yes => {
                let back = self.held.and(self.since).map(|since| Verdict::Recovered(p.done.saturating_sub(since)));
                self.forget();
                back.unwrap_or(Verdict::Nothing)
            }
            Answer::Unknown => {
                self.forget();
                Verdict::Nothing
            }
            Answer::No => self.silent(p),
        }
    }

    fn silent(&mut self, p: Probe) -> Verdict {
        let silent = p.done.saturating_sub(*self.since.get_or_insert(p.asked));
        self.probes = self.probes.saturating_add(1);
        if silent < HUNG_AFTER || self.probes < PROBES {
            return Verdict::Nothing;
        }
        let why = if p.debugger {
            // after the debugger has let go, it gets as long again
            self.calm = self.calm.max(p.done + HUNG_AFTER);
            Why::Debugger
        } else if p.done < self.calm {
            Why::Unsettled
        } else {
            self.forget();
            self.calm = p.done + GRACE; // also when it could not be ended: not again at once
            return Verdict::Restart(silent);
        };
        if self.held.replace(why) == Some(why) { Verdict::Nothing } else { Verdict::Held(silent, why) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    /// One probe every 10 s from `from` to `to`; returns what was decided and when.
    fn run(hang: &mut Hang, from: u64, to: u64, with: impl Fn(u64) -> (Answer, Around, bool)) -> Vec<(u64, Verdict)> {
        (from..to).step_by(10).filter_map(|t| {
            let (answer, around, debugger) = with(t);
            let v = hang.observe(Probe { asked: s(t), done: s(t + 10), pid: 7, answer, around, debugger });
            (v != Verdict::Nothing).then_some((t + 10, v))
        }).collect()
    }

    fn silent(_: u64) -> (Answer, Around, bool) {
        (Answer::No, Around::default(), false)
    }

    fn healthy(_: u64) -> (Answer, Around, bool) {
        (Answer::Yes, Around::default(), false)
    }

    /// A program that answered until well past the grace time.
    fn settled() -> Hang {
        let mut hang = Hang::new();
        assert!(run(&mut hang, 0, 600, healthy).is_empty());
        hang
    }

    #[test]
    fn thirty_seconds_without_an_answer_restart_it() {
        let mut hang = settled();
        assert_eq!(run(&mut hang, 600, 630, silent), [(630, Verdict::Restart(s(30)))]);
        // one that could not be ended is not asked to end again at once
        assert!(run(&mut hang, 630, 660, silent).iter().all(|(_, v)| !matches!(v, Verdict::Restart(_))));
    }

    #[test]
    fn a_slow_but_living_program_is_left_alone() {
        let mut hang = settled();
        // answers only every third time, for an hour
        let slow = |t: u64| (if t % 30 == 20 { Answer::Yes } else { Answer::No }, Around::default(), false);
        assert!(run(&mut hang, 600, 4200, slow).is_empty());
    }

    #[test]
    fn two_long_probes_are_not_several() {
        let mut hang = settled();
        for (asked, done) in [(600, 620), (620, 640)] {
            let p = Probe { asked: s(asked), done: s(done), pid: 7, answer: Answer::No, around: Around::default(), debugger: false };
            assert_eq!(hang.observe(p), Verdict::Nothing);
        }
    }

    #[test]
    fn nothing_is_restarted_soon_after_a_start() {
        let mut hang = Hang::new();
        assert_eq!(run(&mut hang, 0, 200, silent), [(30, Verdict::Held(s(30), Why::Unsettled)), (190, Verdict::Restart(s(190)))]);
        // a new process of the same program starts the grace time again
        let mut hang = settled();
        let p = |t| Probe { asked: s(t), done: s(t + 10), pid: 8, answer: Answer::No, around: Around::default(), debugger: false };
        let decided: Vec<Verdict> = (600..780).step_by(10).map(|t| hang.observe(p(t))).filter(|v| *v != Verdict::Nothing).collect();
        assert_eq!(decided, [Verdict::Held(s(30), Why::Unsettled)]);
    }

    #[test]
    fn sleep_a_lock_and_a_screen_change_start_the_grace_time_again() {
        let awake = Around::default();
        for after in [Around { asleep: s(3600), ..awake }, Around { screens: 2, ..awake }] {
            let mut hang = settled();
            let changed = move |_| (Answer::No, after, false);
            let decided = run(&mut hang, 600, 800, changed);
            assert_eq!(decided.first().map(|d| d.1), Some(Verdict::Held(s(30), Why::Unsettled)), "{after:?}");
            assert!(matches!(decided.last(), Some((t, Verdict::Restart(_))) if *t >= 790), "{decided:?}");
        }
        // while locked nothing is counted; after unlocking, the grace time and a fresh silence
        let mut hang = settled();
        assert!(run(&mut hang, 600, 1200, |_| (Answer::No, Around { locked: true, ..Around::default() }, false)).is_empty());
        let decided = run(&mut hang, 1200, 1400, silent);
        assert!(matches!(decided.last(), Some((t, Verdict::Restart(_))) if *t >= 1380), "{decided:?}");
    }

    #[test]
    fn a_program_in_a_debugger_is_left_alone() {
        let mut hang = settled();
        let debugged = |_| (Answer::No, Around::default(), true);
        assert_eq!(run(&mut hang, 600, 1200, debugged), [(630, Verdict::Held(s(30), Why::Debugger))]);
        assert_eq!(run(&mut hang, 1200, 1210, healthy), [(1210, Verdict::Recovered(s(610)))]);
    }

    #[test]
    fn a_failed_probe_proves_nothing() {
        let mut hang = settled();
        let flaky = |t: u64| (if t % 30 == 20 { Answer::Unknown } else { Answer::No }, Around::default(), false);
        assert!(run(&mut hang, 600, 1200, flaky).is_empty());
        assert!(run(&mut hang, 1200, 1500, |_| (Answer::Unknown, Around::default(), false)).is_empty());
    }
}
