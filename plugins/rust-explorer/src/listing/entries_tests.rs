//! The batched listing against the `read_dir` loop it replaced: same rows, order, attributes, times and names.

use super::*;
use std::{os::windows::ffi::OsStrExt, path::PathBuf, process::Command};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, SetFileAttributesW};

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self) { let _ = fs::remove_dir_all(format!(r"\\?\{}", self.0.display())); }
}

fn folder(tag: &str) -> Folder {
    let d = std::env::temp_dir().join(format!("winrust-entries-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(format!(r"\\?\{}", d.display()));
    fs::create_dir_all(&d).unwrap();
    Folder(d)
}

fn mark(p: &Path, attributes: u32) {
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), attributes) }, 0, "{}", p.display());
}

fn junction(link: &Path, to: &Path) {
    let made = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap();
    assert!(made.status.success(), "mklink /J: {}", String::from_utf8_lossy(&made.stderr));
}

/// Links, junctions (one leads nowhere), hidden and protected files, long and odd names, more than one buffer of them.
fn fill(d: &Path) {
    let write = |name: &str, bytes: &[u8]| fs::write(exact::exact(&d.join(name)), bytes).unwrap();
    for (name, bytes) in [("plain.txt", &b"1234"[..]), ("empty", b""), ("Ünïcode 文件 🎉.md", b"x"), (".dot", b"y")] { write(name, bytes); }
    for name in ["ends in a dot.", "ends in a space ", "nul.txt"] { write(name, b"odd"); }
    fs::write(d.join(OsString::from_wide(&[b'h' as u16, 0xD83D, b'h' as u16])), "half a pair").unwrap();
    write(&format!("{}.bin", "n".repeat(251)), b"long name");
    for n in 0..900 { write(&format!("filler-{n:04}-{}", "x".repeat(n % 90)), &[0; 7][..n % 7]); }
    for (name, attributes) in [("hidden", FILE_ATTRIBUTE_HIDDEN), ("protected", FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM), ("read-only", FILE_ATTRIBUTE_READONLY)] {
        write(name, b"marked");
        mark(&d.join(name), attributes);
    }
    fs::create_dir(d.join("sub")).unwrap();
    fs::write(d.join(r"sub\inside"), "in").unwrap();
    junction(&d.join("to sub"), &d.join("sub"));
    fs::create_dir(d.join("gone")).unwrap();
    junction(&d.join("to nowhere"), &d.join("gone"));
    fs::remove_dir(d.join("gone")).unwrap();
    junction(&d.join("hidden junction"), &d.join("sub"));
    let _ = Command::new("attrib").args(["+h", "+s", "/L"]).arg(d.join("hidden junction")).output();
    // these two need Developer Mode or administrator rights: compared where they can be made
    let _ = std::os::windows::fs::symlink_file(d.join("plain.txt"), d.join("file link"));
    let _ = std::os::windows::fs::symlink_dir(d.join("sub"), d.join("folder link"));
}

type Seen = (u32, String, bool, u64, u64, u8);
fn seen(attributes: u32, r: &Row) -> Seen { (attributes, r.name.clone(), r.dir, r.size, r.time, r.avail) }

/// The loop of `read_sorted` before the batched listing, unchanged but for what it collects.
fn before(d: &Path, full: bool) -> Vec<Seen> {
    exact::read_dir(d).unwrap().map(|e| {
        let e = e.unwrap();
        let m = e.metadata().ok();
        let own = m.as_ref().map_or(0, |m| m.file_attributes());
        let m = if m.as_ref().is_none_or(|m| m.is_symlink() || (m.file_attributes() & 0x400 != 0)) {
            fs::metadata(e.path()).ok().or(m)
        } else {
            m
        };
        let path = e.path();
        let name = if full { exact::show_name(path.as_os_str()) } else { exact::show_name(&e.file_name()) };
        seen(own, &row_at(name, &path, m.as_ref()))
    }).collect()
}

fn after(d: &Path, full: bool) -> Vec<Seen> {
    let d = exact::exact(d);
    let listing = read(&d).unwrap();
    assert_eq!(listing.broke, None);
    listing.entries.into_iter().map(|e| seen(e.attributes, &row(&d, e, full))).collect()
}

#[test]
fn the_batched_listing_gives_the_rows_the_old_loop_gave() {
    let f = folder("same");
    fill(&f.0);
    // the control: the batched reader is what answered, and its entries are the entries read_dir has
    let batched = by_handle(&f.0).expect("this file system answers");
    assert_eq!(batched.entries, by_std(&f.0).unwrap().entries);
    assert!(batched.entries.len() > 900);
    for full in [false, true] {
        let (old, new) = (before(&f.0, full), after(&f.0, full));
        assert_eq!(old.len(), new.len());
        for (old, new) in old.iter().zip(&new) { assert_eq!(old, new); }
    }
    let rows = after(&f.0, false);
    let of = |name: &str| rows.iter().find(|r| r.1 == name).unwrap_or_else(|| panic!("no row {name}"));
    assert!(of("to sub").2, "a junction shows the folder it leads to");
    assert!(!of("to nowhere").2, "one that leads nowhere is no folder");
    assert!(of("hidden junction").0 & FILE_ATTRIBUTE_HIDDEN != 0, "its own attributes, not the target's");
}

#[test]
fn a_folder_reached_through_a_junction_and_one_deeper_than_max_path_are_listed() {
    let f = folder("paths");
    fill(&f.0);
    let through = f.0.join("to sub");
    assert_eq!(by_handle(&through).expect("opens the target").entries, by_std(&through).unwrap().entries);
    let deep = f.0.join("d".repeat(120)).join("e".repeat(120)).join("f".repeat(60));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("there"), "x").unwrap();
    assert!(deep.as_os_str().len() > 300);
    assert_eq!(by_handle(&deep).expect("a long path opens").entries, by_std(&deep).unwrap().entries);
    assert_eq!(before(&deep, false), after(&deep, false));
    let empty = f.0.join("empty folder");
    fs::create_dir(&empty).unwrap();
    assert_eq!(by_handle(&empty).unwrap().entries, []);
}

#[test]
fn where_the_call_is_refused_read_dir_answers_as_before() {
    let f = folder("refused");
    let file = f.0.join("a file");
    fs::write(&file, "x").unwrap();
    assert!(by_handle(&file).is_none(), "a file opens but cannot be listed");
    for path in [file, f.0.join("missing")] {
        let std_code = fs::read_dir(&path).unwrap_err().raw_os_error();
        assert_eq!(read(&path).unwrap_err(), std_code, "{}", path.display());
    }
}

/// The root of a volume has no "." and "..": names only, as files there change while the test runs.
#[test]
fn the_root_of_the_system_drive_has_the_same_names() {
    let root = PathBuf::from(format!(r"{}\", std::env::var("SystemDrive").unwrap()));
    let names = |l: Listing| l.entries.into_iter().map(|e| e.name).collect::<Vec<_>>();
    assert_eq!(names(by_handle(&root).unwrap()), names(by_std(&root).unwrap()));
}

#[test]
fn a_reply_that_does_not_hold_its_records_is_refused() {
    const NAME: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let record = |name: &str, next: u32| {
        let units: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut r = vec![0u8; (NAME + units.len()).next_multiple_of(8)];
        r[..4].copy_from_slice(&next.to_le_bytes());
        r[offset_of!(FILE_FULL_DIR_INFO, FileNameLength)..][..4].copy_from_slice(&(units.len() as u32).to_le_bytes());
        r[NAME..NAME + units.len()].copy_from_slice(&units);
        r
    };
    let names = |reply: &[u8]| {
        let mut out = Vec::new();
        parse(reply, &mut Vec::new(), &mut out).map(|()| out.into_iter().map(|e| e.name).collect::<Vec<_>>())
    };
    let dot = record(".", 0).len() as u32;
    let mut two = record(".", dot);
    two.extend(record("abc", 0));
    assert_eq!(names(&two), Some(vec![OsString::from("abc")]));
    assert_eq!(names(&record("abc", 4096)), None, "the next record is past the reply");
    assert_eq!(names(&two[..two.len() - 8]), None, "half a name");
    assert_eq!(names(&two[..20]), None, "half a record");
}

/// Both ways in turns, and the same rows from each, for any folder (a share, say):
/// `WINRUST_BENCH_FOLDER=<folder> cargo test --release -p rust-explorer -- --ignored --nocapture listing_both_ways`.
#[test]
#[ignore = "manual benchmark"]
fn listing_both_ways() {
    let Some(d) = std::env::var_os("WINRUST_BENCH_FOLDER").map(PathBuf::from) else { return };
    let rounds = 31;
    assert_eq!(before(&d, false), after(&d, false));
    assert_eq!(before(&d, true), after(&d, true));
    let mut ms = [Vec::new(), Vec::new()];
    for round in 0..=rounds {
        for k in [round % 2, 1 - round % 2] {
            let t = std::time::Instant::now();
            let rows = if k == 0 { before(&d, false) } else { after(&d, false) };
            let took = t.elapsed().as_secs_f64() * 1000.0;
            assert!(!std::hint::black_box(rows).is_empty());
            if round > 0 { ms[k].push(took); } // the first round warms the cache
        }
    }
    for (name, mut v) in ["read_dir (before)", "batched (after)"].into_iter().zip(ms) {
        v.sort_by(f64::total_cmp);
        println!("{name:<18} median {:.2} ms, quartiles {:.2} to {:.2}, min {:.2}, n={}", v[v.len() / 2], v[v.len() / 4], v[v.len() * 3 / 4], v[0], v.len());
    }
}
