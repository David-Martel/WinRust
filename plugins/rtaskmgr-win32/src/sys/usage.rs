//! What every process uses, from one call into the kernel. Opening them one by one costs three calls each, and says nothing
//! about the protected ones.
use std::{collections::HashMap, mem::size_of};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Usage {
    /// When it was started; tells a PID used again from the process that had it before.
    pub born: u64,
    /// Kernel and user time since then, in 100 ns units.
    pub cpu: u64,
    /// Private working set, bytes: what Windows' Task Manager calls memory. The whole working set has the shared pages too,
    /// so a group of processes would count them once per process.
    pub private_ws: u64,
    pub commit: u64,
    /// Bytes read and written since it was started.
    pub io: u64,
}

/// Reads what every process uses. The kernel's reply is a few megabytes and must fit in one buffer: it is kept from one
/// reading to the next, so a reading is one call and not a refused one first.
#[derive(Default)]
pub struct UsageReader {
    buf: Vec<u64>,
}

/// The buffer a reader starts with and never goes below, in `u64`: 512 KB.
const FIRST: usize = 1 << 16;

/// The buffer for a reply of `need` bytes, with room for processes that start before the next reading.
fn room(need: u32) -> usize { (need as usize / 8 + (1 << 13)).max(FIRST) }

/// `NtQuerySystemInformation(SystemProcessInformation)`: the status, and the bytes the reply takes.
fn query_kernel(buf: &mut [u64]) -> (i32, u32) {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut std::ffi::c_void, len: u32, ret: *mut u32) -> i32;
    }
    let mut need = 0u32;
    // SAFETY: the kernel writes no more than the length given, which is that of `buf`.
    let status = unsafe { NtQuerySystemInformation(5 /*SystemProcessInformation*/, buf.as_mut_ptr().cast(), size_of_val(buf) as u32, &mut need) };
    (status, need)
}

impl UsageReader {
    /// Every process by PID. Empty: the kernel did not answer.
    pub fn read(&mut self) -> HashMap<u32, Usage> { self.read_with(query_kernel) }

    fn read_with(&mut self, mut query: impl FnMut(&mut [u64]) -> (i32, u32)) -> HashMap<u32, Usage> {
        if self.buf.is_empty() { self.buf = vec![0; FIRST]; }
        for _ in 0..4 {
            let (status, need) = query(&mut self.buf);
            if status as u32 == 0xC000_0004 /*STATUS_INFO_LENGTH_MISMATCH*/ {
                self.buf = vec![0; room(need)];
                continue;
            }
            if status < 0 { break; }
            let out = parse(&self.buf);
            // after a peak of processes the buffer goes back down
            if self.buf.len() / 2 > room(need) {
                self.buf.truncate(room(need));
                self.buf.shrink_to_fit();
            }
            return out;
        }
        HashMap::new()
    }
}

fn parse(buf: &[u64]) -> HashMap<u32, Usage> {
    /// SYSTEM_PROCESS_INFORMATION without the threads that follow it.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Spi5 {
        next: u32,
        threads: u32,
        private_ws: u64,
        faults: [u32; 2],
        cycles: u64,
        created: u64,
        user: u64,
        kernel: u64,
        name: (usize, usize),
        priority: usize,
        pid: usize,
        parent: usize,
        handles: [u32; 2], // and the session
        key: usize,
        virt: [usize; 2],
        page_faults: usize,
        ws: [usize; 2],
        pools: [usize; 4],
        pagefile: usize,
        pagefile_peak: usize,
        private_pages: usize,
        ops: [u64; 3],
        read: u64,
        written: u64,
        other: u64,
    }
    let (mut out, mut at) = (HashMap::with_capacity(256), 0);
    while at + size_of::<Spi5>() <= size_of_val(buf) {
        // SAFETY: the whole struct lies inside `buf`.
        let p = unsafe { buf.as_ptr().cast::<u8>().add(at).cast::<Spi5>().read_unaligned() };
        let (cpu, io) = (p.kernel.saturating_add(p.user), p.read.saturating_add(p.written));
        out.insert(p.pid as u32, Usage { born: p.created, cpu, private_ws: p.private_ws, commit: p.pagefile as u64, io });
        if p.next == 0 {
            break;
        }
        at += p.next as usize;
    }
    out
}

/// The processes of `now` that were not there before.
pub fn started(was: &HashMap<u32, Usage>, now: &HashMap<u32, Usage>) -> Vec<u32> {
    now.iter().filter(|(pid, x)| was.get(pid).is_none_or(|y| x.born != y.born)).map(|(&pid, _)| pid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_and_the_process_itself_say_the_same() {
        use winapi::{shared::minwindef::FILETIME, um::processthreadsapi::{GetCurrentProcess, GetProcessTimes}};
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let times = || unsafe {
            let (mut born, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
            assert_ne!(GetProcessTimes(GetCurrentProcess(), &mut born, &mut exit, &mut kernel, &mut user), 0);
            let [born, kernel, user] = [born, kernel, user].map(|t| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64);
            (born, kernel + user)
        };
        let me = std::process::id();
        std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let (born, before) = times();
        let mut reader = UsageReader::default();
        reader.read();
        let all = reader.read(); // the buffer kept from the first reading
        let (u, after) = (all[&me], times().1);
        assert_eq!(u.born, born);
        assert!((before..=after).contains(&u.cpu), "{before} {} {after}", u.cpu);
        assert!(u.private_ws > 0 && u.commit > u.private_ws / 4 && u.io > 100_000, "{u:?}");
        assert!(all.len() > 20 && all[&4].cpu > 0, "the kernel's own process answers too");
    }

    /// A kernel with `need` bytes to tell; counts the questions.
    fn answer(need: u32, asked: &mut u32) -> impl FnMut(&mut [u64]) -> (i32, u32) {
        move |buf| {
            *asked += 1;
            buf.fill(0); // one process, PID 0, the last one
            (if size_of_val(buf) < need as usize { 0xC000_0004u32 as i32 } else { 0 }, need)
        }
    }

    #[test]
    fn the_buffer_is_kept_so_the_next_reading_asks_once_and_shrinks_after_a_peak() {
        let mut reader = UsageReader::default();
        let mut read = |need| {
            let mut asked = 0;
            assert_eq!(reader.read_with(answer(need, &mut asked)).len(), 1);
            (asked, reader.buf.len() * 8)
        };
        const MB: u32 = 1 << 20;
        let (asked, held) = read(3 * MB);
        assert_eq!(asked, 2, "the first reading learns the size");
        assert!(held >= 3 * MB as usize + (64 << 10), "{held}");
        assert_eq!(read(3 * MB), (1, held), "kept: one question");
        assert_eq!(read(2 * MB), (1, held), "a little less keeps it");
        let (asked, after_peak) = read(MB);
        assert!(asked == 1 && after_peak < 2 * MB as usize, "{after_peak}");
        assert_eq!(read(MB), (1, after_peak));
        assert_eq!(read(1000), (1, FIRST * 8), "never below the first size");
    }

    #[test]
    fn a_kernel_that_keeps_refusing_gives_nothing() {
        let mut asked = 0;
        let mut reader = UsageReader::default();
        assert!(reader.read_with(|_| { asked += 1; (-1, 0) }).is_empty());
        assert_eq!(asked, 1);
        asked = 0;
        assert!(reader.read_with(|_| { asked += 1; (0xC000_0004u32 as i32, 1 << 22) }).is_empty());
        assert_eq!(asked, 4);
    }

    /// Both ways in turns: `cargo test --release -p rtaskmgr-win32 -- --ignored --nocapture reading_both_ways`.
    #[test]
    #[ignore = "manual benchmark"]
    fn reading_both_ways() {
        let mut kept = UsageReader::default();
        let mut ms = [Vec::new(), Vec::new()];
        for round in 0..=31 {
            for k in [round % 2, 1 - round % 2] {
                let t = std::time::Instant::now();
                let all = if k == 0 { UsageReader::default().read() } else { kept.read() };
                let took = t.elapsed().as_secs_f64() * 1000.0;
                assert!(all.len() > 20);
                if round > 0 { ms[k].push(took); }
            }
        }
        println!("processes: {}, buffer kept: {} KB", kept.read().len(), kept.buf.len() / 128);
        for (name, mut v) in ["new buffer (before)", "kept buffer (after)"].into_iter().zip(ms) {
            v.sort_by(f64::total_cmp);
            println!("{name:<20} median {:.2} ms, quartiles {:.2} to {:.2}, min {:.2}, n={}", v[v.len() / 2], v[v.len() / 4], v[v.len() * 3 / 4], v[0], v.len());
        }
    }

    #[test]
    fn a_pid_used_again_is_another_process() {
        let list = |v: &[(u32, u64)]| v.iter().map(|&(pid, born)| (pid, Usage { born, ..Default::default() })).collect::<HashMap<_, _>>();
        let was = list(&[(1, 10), (2, 20)]);
        assert!(started(&was, &list(&[(2, 20), (1, 10)])).is_empty());
        assert!(started(&was, &list(&[(1, 10)])).is_empty());
        assert_eq!(started(&was, &list(&[(1, 10), (2, 21)])), [2]);
        assert_eq!(started(&was, &list(&[(1, 10), (2, 20), (3, 30)])), [3]);
    }
}
