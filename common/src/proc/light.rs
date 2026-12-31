//! Every running process with its parent and name. Toolhelp collects the threads of all processes too: with 1,455 processes
//! one snapshot took 66 ms of CPU time, and several parts of the shell ask every few seconds. Windows 11 24H2 can answer
//! with names only, in 4 ms; older versions refuse that question and get the snapshot.
use std::{ffi::c_void, sync::atomic::{AtomicBool, Ordering::Relaxed}};
use windows_sys::Win32::{
    Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
    System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

const BASIC_PROCESS_INFORMATION: u32 = 252; // not in the SDK: SystemBasicProcessInformation
const TOO_SHORT: i32 = 0xC000_0004u32 as i32; // STATUS_INFO_LENGTH_MISMATCH
const IDLE: &str = "[System Process]"; // the name Toolhelp gives pid 0, which has none

/// Calls `f` with the pid, the parent's pid and the exe name of every running process.
pub(super) fn each(mut f: impl FnMut(u32, u32, &str)) {
    static REFUSED: AtomicBool = AtomicBool::new(false);
    if !REFUSED.load(Relaxed) {
        match names_only() {
            Some(v) => return v.iter().for_each(|(pid, parent, name)| f(*pid, *parent, name)),
            None => REFUSED.store(true, Relaxed),
        }
    }
    snapshot(&mut f);
}

type Entry = (u32, u32, String);

fn names_only() -> Option<Vec<Entry>> {
    let mut buf = vec![0u64; 24 << 10]; // 192 KB: about 2,400 processes
    for _ in 0..4 {
        let (len, mut need) = (size_of_val(&buf[..]) as u32, 0u32);
        let status = unsafe { NtQuerySystemInformation(BASIC_PROCESS_INFORMATION, buf.as_mut_ptr().cast(), len, &mut need) };
        if status == 0 {
            let used = (need.min(len)) as usize;
            let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), used) };
            return parse(bytes, buf.as_ptr() as usize);
        }
        if status != TOO_SHORT { return None; }
        buf.resize((need.max(len) as usize + (32 << 10)) / 8, 0); // new processes may start in between
    }
    None
}

/// The entries of an answer that lies at address `base`. None when it does not have the expected shape.
/// Layout: next entry u32, pid at 8, parent at 16, sequence number at 24, name as UNICODE_STRING at 32 (bytes u16, address at 40).
fn parse(bytes: &[u8], base: usize) -> Option<Vec<Entry>> {
    let word = |at: usize| bytes.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    let (mut v, mut at) = (vec![], 0usize);
    loop {
        let (next, pid, parent) = (word(at)? as u32 as usize, word(at + 8)? as u32, word(at + 16)? as u32);
        let (len, address) = (word(at + 32)? as u16 as usize, word(at + 40)? as usize);
        let name = if len == 0 {
            if pid == 0 { IDLE.to_string() } else { String::new() }
        } else {
            let from = address.checked_sub(base)?;
            let raw = bytes.get(from..from.checked_add(len)?)?;
            String::from_utf16_lossy(&raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>())
        };
        v.push((pid, parent, name));
        if next == 0 { return Some(v); }
        at = at.checked_add(next)?;
    }
}

fn snapshot(f: &mut impl FnMut(u32, u32, &str)) {
    unsafe {
        let s = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if s == INVALID_HANDLE_VALUE { return; }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(s, &mut e) != 0;
        while ok {
            let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            f(e.th32ProcessID, e.th32ParentProcessID, &String::from_utf16_lossy(&e.szExeFile[..n]));
            ok = Process32NextW(s, &mut e) != 0;
        }
        CloseHandle(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn entry(next: u32, pid: u64, parent: u64, len: u16, address: u64) -> Vec<u8> {
        [u64::from(next), pid, parent, 9, u64::from(len), address].iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn an_answer_is_read_and_a_strange_one_refused() {
        let base = 0x1000;
        let mut b = entry(48, 0, 0, 0, 0);
        b.extend(entry(0, 42, 7, 10, base as u64 + 96));
        b.extend("a.exe".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(parse(&b, base), Some(vec![(0, 0, IDLE.into()), (42, 7, "a.exe".into())]));
        assert_eq!(parse(&b[..90], base), None, "cut off");
        assert_eq!(parse(&b, base + 0x100), None, "a name before the answer");
        assert_eq!(parse(&b, base - 8), None, "a name past its end");
        assert_eq!(parse(&[], base), None);
    }

    /// Both ways name the same processes; those that start or end in between are left out by asking twice.
    #[test]
    fn both_ways_agree() {
        let Some(before) = names_only() else { return }; // an older Windows
        let mut old = HashMap::new();
        snapshot(&mut |pid, parent, name| { old.insert(pid, (parent, name.to_string())); });
        let after: HashMap<_, _> = names_only().unwrap().into_iter().map(|(pid, parent, name)| (pid, (parent, name))).collect();
        let steady: Vec<_> = before.into_iter().filter(|(pid, parent, name)| after.get(pid) == Some(&(*parent, name.clone()))).collect();
        assert!(steady.len() > 20, "{}", steady.len());
        for (pid, parent, name) in steady { assert_eq!(old.get(&pid), Some(&(parent, name)), "{pid}"); }
        assert!(after.contains_key(&std::process::id()));
    }

    /// By hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn both_ways_timed_on_this_pc() {
        let time = |f: &dyn Fn()| { let t = std::time::Instant::now(); (0..20).for_each(|_| f()); t.elapsed() / 20 };
        println!("names only {:?}, snapshot {:?}", time(&|| { names_only(); }), time(&|| snapshot(&mut |_, _, _| {})));
    }
}
