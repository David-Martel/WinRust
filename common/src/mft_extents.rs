//! Where all of a volume's $MFT lies. Its record 0 lists the pieces only as far as they fit into one record; a table in more
//! pieces keeps the rest in further records behind an $ATTRIBUTE_LIST. Windows puts the whole list together when asked.
use std::{mem::size_of, ptr};
use windows_sys::Win32::{Foundation::*, Storage::FileSystem::*, System::{IO::DeviceIoControl, Ioctl::FSCTL_GET_RETRIEVAL_POINTERS}};

/// Pieces per answer. 256 are 4 KB; a table in more takes further questions.
const PER_ASK: usize = 256;

/// How many bytes of the table these runs reach.
pub(crate) fn reach(runs: &[(u64, u64)], cluster: u64) -> u64 {
    runs.iter().fold(0u64, |sum, r| sum.saturating_add(r.1.saturating_mul(cluster)))
}

/// `first`, the runs of record 0, if they reach over all `bytes`; else those of `ask` when they reach further.
pub(crate) fn whole(first: Vec<(u64, u64)>, bytes: u64, cluster: u64, ask: impl FnOnce() -> Option<Vec<(u64, u64)>>) -> Vec<(u64, u64)> {
    let has = reach(&first, cluster);
    if has >= bytes { return first; }
    ask().filter(|all| reach(all, cluster) > has).unwrap_or(first)
}

/// The runs (lcn, clusters) of `X:\$MFT`, in order. None when Windows does not tell: needs an elevated process.
pub(crate) fn of_drive(drive: char) -> Option<Vec<(u64, u64)>> {
    let path: Vec<u16> = format!("{drive}:\\$MFT").encode_utf16().chain([0]).collect();
    let h = unsafe { CreateFileW(path.as_ptr(), FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE { return None; }
    let h = crate::mft::Volume(h);
    collect(|from, out| {
        let mut n = 0u32;
        let ok = unsafe { DeviceIoControl(h.0, FSCTL_GET_RETRIEVAL_POINTERS, &from as *const u64 as _, size_of::<u64>() as u32, out.as_mut_ptr() as _, size_of_val(out) as u32, &mut n, ptr::null_mut()) };
        match (ok, unsafe { GetLastError() }) {
            (0, ERROR_MORE_DATA) => Some(true),
            (0, _) => None,
            _ => Some(false),
        }
    })
}

/// Puts the answers together. `ask(first cluster wanted, buffer)` fills a RETRIEVAL_POINTERS_BUFFER (count, first cluster, then
/// pairs of next cluster and place) and says whether there are more. An answer that leaves a gap or gets nowhere is refused.
fn collect(mut ask: impl FnMut(u64, &mut [u64]) -> Option<bool>) -> Option<Vec<(u64, u64)>> {
    let (mut runs, mut at) = (vec![], 0u64);
    let mut buf = vec![0u64; 2 + 2 * PER_ASK];
    loop {
        let more = ask(at, &mut buf)?;
        let count = buf[0] as u32 as usize;
        if count == 0 || buf[1] != at { return None; }
        for pair in buf.get(2..2 + 2 * count)?.as_chunks::<2>().0 {
            let clusters = pair[0].checked_sub(at).filter(|&c| c > 0)?;
            runs.push((if pair[1] == u64::MAX { 0 } else { pair[1] }, clusters)); // -1: a hole, 0 in our lists
            at = pair[0];
        }
        if !more { return Some(runs); }
    }
}

// These protect the disk analyzers and the search from a table they can only read in part: on a C: with 258 pieces
// record 0 listed 72, and a fifth of all files was missing from the sizes without a word.
#[cfg(test)]
mod tests {
    use super::*;

    /// Answers like the ioctl does, at most `per` pieces at a time.
    fn table(pieces: &[(u64, u64)], per: usize) -> impl FnMut(u64, &mut [u64]) -> Option<bool> {
        let mut next = 0;
        let ends: Vec<(u64, u64)> = pieces.iter().map(|&(lcn, n)| { next += n; (next, lcn) }).collect();
        move |from, out| {
            let rest: Vec<_> = ends.iter().filter(|e| e.0 > from).collect();
            let now = &rest[..rest.len().min(per)];
            out[0] = now.len() as u64 | 0xDEAD_BEEF << 32; // the upper half is padding
            out[1] = from;
            for (i, e) in now.iter().enumerate() { (out[2 + 2 * i], out[3 + 2 * i]) = (e.0, e.1); }
            Some(rest.len() > per)
        }
    }

    #[test]
    fn a_table_in_many_pieces_is_put_together_from_several_answers() {
        let pieces: Vec<(u64, u64)> = (1..=700).map(|i| (i * 1000, i % 7 + 1)).collect();
        for per in [1, 72, PER_ASK] { assert_eq!(collect(table(&pieces, per)).as_ref(), Some(&pieces), "{per} at a time"); }
    }

    #[test]
    fn a_hole_is_a_run_at_zero() {
        assert_eq!(collect(table(&[(16, 4), (u64::MAX, 3), (90, 1)], 2)), Some(vec![(16, 4), (0, 3), (90, 1)]));
    }

    #[test]
    fn answers_that_do_not_fit_together_are_refused() {
        assert_eq!(collect(|_, _| None), None, "the ioctl failed");
        assert_eq!(collect(|_, out| { out.fill(0); Some(true) }), None, "no pieces, but more to come: would ask for ever");
        assert_eq!(collect(|_, out| { (out[0], out[1]) = (1, 5); Some(false) }), None, "starts elsewhere");
        assert_eq!(collect(|_, out| { (out[0], out[1], out[2]) = (1, 0, 0); Some(false) }), None, "an empty piece");
        assert_eq!(collect(|_, out| { (out[0], out[1]) = (u64::from(u32::MAX), 0); Some(false) }), None, "more than the buffer holds");
    }

    #[test]
    fn record_0_is_enough_until_it_does_not_reach_the_end() {
        let first = vec![(10, 4), (50, 4)];
        assert_eq!(whole(first.clone(), 8 * 4096, 4096, || panic!("not needed")), first);
        let all = vec![(10, 4), (50, 4), (90, 8)];
        assert_eq!(whole(first.clone(), 16 * 4096, 4096, || Some(all.clone())), all);
        assert_eq!(whole(first.clone(), 16 * 4096, 4096, || None), first, "not elevated: as much as there is");
        assert_eq!(whole(first.clone(), 16 * 4096, 4096, || Some(vec![(10, 4)])), first, "an answer that reaches less far");
    }

    #[test]
    fn a_table_cut_short_is_reported() {
        use crate::mft::ScanIssue;
        assert_eq!(ScanIssue::table_cut_short('C', 0), None);
        let i = ScanIssue::table_cut_short('C', 1024).unwrap();
        assert!(i.message().contains(r"C:\$MFT"), "{}", i.message());
    }

    /// Needs an elevated prompt, reads no file data: cargo test -p winrust-common --lib whole_table_of_a_real_drive -- --ignored --nocapture
    /// `WINRUST_MFT_DRIVE` names the drive (C without it). A drive whose table is in few pieces proves nothing about the rest.
    #[test]
    #[ignore]
    fn whole_table_of_a_real_drive() {
        let drive = std::env::var("WINRUST_MFT_DRIVE").ok().and_then(|d| d.chars().next()).unwrap_or('C');
        let path: Vec<u16> = format!("\\\\.\\{drive}:").encode_utf16().chain([0]).collect();
        let h = unsafe { CreateFileW(path.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, ptr::null(), OPEN_EXISTING, 0, ptr::null_mut()) };
        assert!(h != INVALID_HANDLE_VALUE, "run elevated");
        let h = crate::mft::Volume(h);
        let t = crate::mft_read::Table::open(h.0, drive).unwrap();
        eprintln!("{drive}: {} records, {} bytes of the table out of reach", t.records(), t.unread());
        assert_eq!(t.unread(), 0);
    }
}
