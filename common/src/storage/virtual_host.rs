//! What lies under a VHD or VHDX (a Dev Drive is one). The virtual disk reports nothing useful about itself; `virtdisk.dll`
//! names the volume that holds its file, and that volume's disks say how fast it is. No administrator rights are needed.

use super::parse::{BUS_FILE_BACKED_VIRTUAL, BUS_VIRTUAL};
use super::{MediaKind, PhysicalDiskProfile, open_device, probe_physical_disk, volume_extents};
use std::{mem::{offset_of, size_of}, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HANDLE},
    Storage::Vhd::{
        GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES, STORAGE_DEPENDENCY_INFO,
        STORAGE_DEPENDENCY_INFO_TYPE_2, STORAGE_DEPENDENCY_INFO_VERSION_2,
    },
    System::LibraryLoader::GetProcAddress,
};

/// Virtual disks inside virtual disks followed before giving up.
const DEPTH: u8 = 4;

/// The physical disks under a virtual one, and the slowest of their classes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Host {
    media: MediaKind,
    disks: Vec<u32>,
}

/// The questions to Windows, passed in so that the rule is tested without a virtual disk. None = no answer.
struct Ask<'a> {
    /// The volumes that hold the files of a virtual disk. None for a disk that is not virtual.
    hosts: &'a dyn Fn(u32) -> Option<Vec<String>>,
    /// The disks of a volume by its `\\?\Volume{..}` name. None for a share or a cloud, which is never opened.
    disks: &'a dyn Fn(&str) -> Option<Vec<u32>>,
    probe: &'a dyn Fn(u32) -> Option<PhysicalDiskProfile>,
}

fn is_unresolved_virtual(p: &PhysicalDiskProfile) -> bool {
    p.media == MediaKind::UnknownConservative && matches!(p.bus_type, Some(BUS_VIRTUAL | BUS_FILE_BACKED_VIRTUAL))
}

/// The disks under `disk`. None when it is not virtual, or when any link of the chain gives no answer: a guess would turn a
/// spinning disk into eight parallel readers.
fn under(disk: u32, ask: &Ask, depth: u8) -> Option<Host> {
    let volumes = (ask.hosts)(disk)?;
    let depth = depth.checked_sub(1)?;
    let mut all: Option<Host> = None;
    for volume in &volumes {
        for n in (ask.disks)(volume)? {
            let host = match under(n, ask, depth) {
                Some(h) => h,
                None => {
                    let p = (ask.probe)(n)?;
                    if is_unresolved_virtual(&p) { return None; }
                    Host { media: p.media, disks: vec![n] }
                }
            };
            match &mut all {
                None => all = Some(host),
                Some(all) => {
                    all.media = all.media.conservative(host.media);
                    for n in host.disks {
                        if !all.disks.contains(&n) { all.disks.push(n); }
                    }
                }
            }
        }
    }
    all
}

fn media_on_host(mut p: PhysicalDiskProfile, ask: &Ask) -> PhysicalDiskProfile {
    if is_unresolved_virtual(&p)
        && let Some(host) = p.disk_number.and_then(|n| under(n, ask, DEPTH))
    {
        p.media = host.media;
    }
    p
}

fn disks_on_host(disks: &[u32], ask: &Ask) -> Vec<u32> {
    let mut out = Vec::with_capacity(disks.len());
    for &n in disks {
        for n in under(n, ask, DEPTH).map_or_else(|| vec![n], |h| h.disks) {
            if !out.contains(&n) { out.push(n); }
        }
    }
    out
}

const WINDOWS: Ask = Ask { hosts: &host_volumes, disks: &disks_of_volume, probe: &|n| probe_physical_disk(n).ok() };

/// `profile` with the class of the disk under it, if it is a virtual disk and Windows says which that is.
pub(super) fn with_host_media(profile: PhysicalDiskProfile) -> PhysicalDiskProfile { media_on_host(profile, &WINDOWS) }

/// `disks` with each virtual one replaced by those under it: two volumes on one spindle share it, VHDX or not.
pub(super) fn host_disks(disks: &[u32]) -> Vec<u32> { disks_on_host(disks, &WINDOWS) }

/// The host volume of every entry of a version 2 `STORAGE_DEPENDENCY_INFO`; `base` is the address the reply was written
/// to, as the names are pointers into it. None when an entry names no volume or points outside the reply.
fn parse_host_volumes(reply: &[u8], base: usize) -> Option<Vec<String>> {
    const ENTRIES: usize = offset_of!(STORAGE_DEPENDENCY_INFO, Anonymous);
    const ENTRY: usize = size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
    let count = super::parse::u32_at(reply, offset_of!(STORAGE_DEPENDENCY_INFO, NumberEntries))? as usize;
    let mut out: Vec<String> = Vec::new();
    for i in 0..count {
        let entry = reply.get(ENTRIES + i.checked_mul(ENTRY)?..)?.get(..ENTRY)?;
        let pointer = entry.get(offset_of!(STORAGE_DEPENDENCY_INFO_TYPE_2, HostVolumeName)..)?.get(..size_of::<usize>())?;
        let at = usize::from_le_bytes(pointer.try_into().ok()?).checked_sub(base)?;
        let mut name = Vec::new();
        let mut chars = reply.get(at..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
        loop {
            match chars.next()? {
                0 => break,
                c => name.push(c),
            }
        }
        let name = String::from_utf16(&name).ok()?;
        let name = name.trim_end_matches('\\');
        if !name.starts_with(r"\\?\Volume{") { return None; }
        if !out.iter().any(|v| v == name) { out.push(name.to_owned()); }
    }
    (!out.is_empty()).then_some(out)
}

type Query = unsafe extern "system" fn(HANDLE, i32, u32, *mut STORAGE_DEPENDENCY_INFO, *mut u32) -> u32;

/// `GetStorageDependencyInformation`, loaded on first use: a static import would put virtdisk.dll, which is not a
/// KnownDLL, into the search path of every program that links this crate.
fn query() -> Option<Query> {
    static QUERY: OnceLock<Option<Query>> = OnceLock::new();
    *QUERY.get_or_init(|| {
        let dll = crate::load_system_dll("virtdisk.dll");
        if dll.is_null() { return None; }
        let f = unsafe { GetProcAddress(dll, c"GetStorageDependencyInformation".as_ptr().cast()) }?;
        // SAFETY: the export has this signature (virtdisk.h); the DLL stays loaded for the life of the process.
        Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(f) })
    })
}

fn host_volumes(disk: u32) -> Option<Vec<String>> {
    let query = query()?;
    let h = open_device(&format!(r"\\.\PhysicalDrive{disk}")).ok()?;
    let mut bytes = 4096usize;
    for _ in 0..2 {
        let mut reply = vec![0u64; bytes.div_ceil(8)]; // aligned for the struct
        let info = reply.as_mut_ptr().cast::<STORAGE_DEPENDENCY_INFO>();
        let mut used = 0u32;
        // SAFETY: `info` points to `reply`, zeroed, aligned and at least `bytes` long; the version is set as required.
        let rc = unsafe {
            (*info).Version = STORAGE_DEPENDENCY_INFO_VERSION_2;
            query(h.0, GET_STORAGE_DEPENDENCY_FLAG_HOST_VOLUMES | GET_STORAGE_DEPENDENCY_FLAG_DISK_HANDLE, bytes as u32, info, &mut used)
        };
        if rc == ERROR_SUCCESS {
            // SAFETY: the same allocation, viewed as bytes.
            let view = unsafe { std::slice::from_raw_parts(reply.as_ptr().cast::<u8>(), reply.len() * 8) };
            return parse_host_volumes(view, view.as_ptr() as usize);
        }
        if rc != ERROR_INSUFFICIENT_BUFFER || used as usize <= bytes || used > 1 << 16 { return None; }
        bytes = used as usize;
    }
    None
}

fn disks_of_volume(name: &str) -> Option<Vec<u32>> {
    if crate::location::of_volume_name(name) != crate::location::Volume::Local { return None; }
    let h = open_device(name).ok()?;
    volume_extents(h.0).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST: &str = r"\\?\Volume{c1d15428-38f8-4cf0-927c-a8331311a7e9}";

    fn disk(n: u32, bus: i32, media: MediaKind) -> PhysicalDiskProfile {
        PhysicalDiskProfile { media, bus_type: Some(bus), ..PhysicalDiskProfile::unknown(Some(n)) }
    }

    fn virtual_disk(n: u32) -> PhysicalDiskProfile { disk(n, BUS_FILE_BACKED_VIRTUAL, MediaKind::UnknownConservative) }

    /// `vhds`: virtual disk -> the volumes its files are on. `volumes`: name -> disks. `real`: disk -> class.
    fn run<T>(vhds: &[(u32, &[&str])], volumes: &[(&str, &[u32])], real: &[(u32, MediaKind)], f: impl FnOnce(&Ask) -> T) -> T {
        f(&Ask {
            hosts: &|n| vhds.iter().find(|(d, _)| *d == n).map(|(_, v)| v.iter().map(|v| v.to_string()).collect()),
            disks: &|name| volumes.iter().find(|(v, _)| *v == name).map(|(_, d)| d.to_vec()),
            probe: &|n| {
                if vhds.iter().any(|(d, _)| *d == n) { return Some(virtual_disk(n)); }
                real.iter().find(|(d, _)| *d == n).map(|&(n, media)| disk(n, super::super::parse::BUS_SATA, media))
            },
        })
    }

    #[test]
    fn a_virtual_disk_has_the_class_of_the_disk_under_it() {
        for media in [MediaKind::Nvme, MediaKind::Ssd, MediaKind::Hdd, MediaKind::UnknownConservative] {
            let p = run(&[(2, &[HOST])], &[(HOST, &[0])], &[(0, media)], |ask| media_on_host(virtual_disk(2), ask));
            assert_eq!(p.media, media);
            assert_eq!((p.disk_number, p.bus_type), (Some(2), Some(BUS_FILE_BACKED_VIRTUAL)), "it is still the virtual disk");
        }
    }

    #[test]
    fn without_a_full_answer_it_stays_unknown() {
        let unknown = |vhds: &[(u32, &[&str])], volumes: &[(&str, &[u32])], real: &[(u32, MediaKind)]| {
            run(vhds, volumes, real, |ask| {
                assert_eq!(media_on_host(virtual_disk(2), ask).media, MediaKind::UnknownConservative);
                assert_eq!(disks_on_host(&[2], ask), [2]);
            });
        };
        unknown(&[], &[], &[]); // the query failed
        unknown(&[(2, &[HOST])], &[], &[]); // the host volume is a share or a cloud, or did not open
        unknown(&[(2, &[HOST])], &[(HOST, &[0])], &[]); // its disk told nothing
        unknown(&[(2, &[HOST])], &[(HOST, &[2])], &[]); // a disk under itself ends
        unknown(&[(2, &[HOST, r"\\?\Volume{gone}"])], &[(HOST, &[0])], &[(0, MediaKind::Nvme)]); // one parent of two is missing
    }

    #[test]
    fn a_chain_and_several_parents_take_the_disks_at_the_bottom() {
        let (a, b) = (r"\\?\Volume{a}", r"\\?\Volume{b}");
        // a VHDX (2) on a volume that is a VHDX (3) on an NVMe disk
        run(&[(2, &[a]), (3, &[b])], &[(a, &[3]), (b, &[0])], &[(0, MediaKind::Nvme)], |ask| {
            assert_eq!(media_on_host(virtual_disk(2), ask).media, MediaKind::Nvme);
            assert_eq!(disks_on_host(&[2], ask), [0]);
        });
        // a differencing disk with its parent on a spinning disk
        run(&[(2, &[a, b])], &[(a, &[0]), (b, &[1])], &[(0, MediaKind::Nvme), (1, MediaKind::Hdd)], |ask| {
            assert_eq!(media_on_host(virtual_disk(2), ask).media, MediaKind::Hdd);
            assert_eq!(disks_on_host(&[2], ask), [0, 1]);
        });
    }

    #[test]
    fn a_volume_on_a_vhd_shares_the_disk_with_the_volume_that_holds_it() {
        run(&[(2, &[HOST])], &[(HOST, &[0])], &[(0, MediaKind::Nvme)], |ask| {
            assert_eq!(disks_on_host(&[2], ask), [0]);
            assert_eq!(disks_on_host(&[0], ask), [0]);
            assert_eq!(disks_on_host(&[0, 2], ask), [0], "one disk once");
        });
    }

    #[test]
    fn a_disk_that_is_not_virtual_is_not_asked_about() {
        let ask = Ask { hosts: &|_| panic!("asked"), disks: &|_| panic!("asked"), probe: &|_| panic!("asked") };
        for p in [disk(0, super::super::parse::BUS_NVME, MediaKind::Nvme), disk(1, super::super::parse::BUS_USB, MediaKind::UnknownConservative)] {
            assert_eq!(media_on_host(p.clone(), &ask), p);
        }
    }

    #[test]
    fn host_volume_names_are_read_from_the_reply() {
        const BASE: usize = 0x1000;
        const ENTRIES: usize = offset_of!(STORAGE_DEPENDENCY_INFO, Anonymous);
        const ENTRY: usize = size_of::<STORAGE_DEPENDENCY_INFO_TYPE_2>();
        #[cfg(target_pointer_width = "64")]
        assert_eq!((ENTRIES, ENTRY), (8, 64));
        let reply = |names: &[Option<&str>]| {
            let mut b = vec![0u8; ENTRIES + names.len() * ENTRY];
            b[4..8].copy_from_slice(&(names.len() as u32).to_le_bytes());
            for (i, name) in names.iter().enumerate() {
                let Some(name) = name else { continue };
                let pointer = (BASE + b.len()).to_le_bytes();
                let at = ENTRIES + i * ENTRY + offset_of!(STORAGE_DEPENDENCY_INFO_TYPE_2, HostVolumeName);
                b[at..at + pointer.len()].copy_from_slice(&pointer);
                b.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            }
            b
        };
        let other = r"\\?\Volume{0}";
        assert_eq!(parse_host_volumes(&reply(&[Some(HOST)]), BASE), Some(vec![HOST.into()]));
        let both = reply(&[Some(&format!(r"{HOST}\")), Some(other), Some(HOST)]);
        assert_eq!(parse_host_volumes(&both, BASE), Some(vec![HOST.into(), other.into()]), "without the slash, once each");
        assert_eq!(parse_host_volumes(&reply(&[]), BASE), None);
        assert_eq!(parse_host_volumes(&reply(&[Some(HOST), None]), BASE), None, "an entry without a volume");
        assert_eq!(parse_host_volumes(&reply(&[Some(r"\\server\share")]), BASE), None);
        assert_eq!(parse_host_volumes(&reply(&[Some(HOST)]), BASE + 4096), None, "the name before the reply");
        assert_eq!(parse_host_volumes(&reply(&[Some(HOST)]), 0), None, "the name past the reply");
        let whole = reply(&[Some(HOST)]);
        assert_eq!(parse_host_volumes(&whole[..whole.len() - 2], BASE), None, "no end of the name");
        assert_eq!(parse_host_volumes(&whole[..ENTRIES + 10], BASE), None, "half an entry");
    }

    /// The host volume is opened by its name, not by a letter: it must answer as the letter does.
    #[test]
    fn a_volume_has_the_same_disks_by_name_as_by_letter() {
        use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
        let windows = std::env::var("SystemRoot").unwrap();
        let letter = windows.chars().next().unwrap();
        let root: Vec<u16> = format!(r"{letter}:\").encode_utf16().chain([0]).collect();
        let mut name = [0u16; 64];
        assert_ne!(unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) }, 0);
        let name = String::from_utf16_lossy(name.split(|&c| c == 0).next().unwrap());
        let by_letter = super::super::volume_physical_disks(letter).unwrap();
        assert_eq!(disks_of_volume(name.trim_end_matches('\\')), Some(by_letter));
    }

    /// Prints this PC's drives: the disks of each letter, those under them, and the class. `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_hosts_of_this_pc() {
        for l in 'A'..='Z' {
            let Ok(disks) = super::super::volume_physical_disks(l) else { continue };
            let t = std::time::Instant::now();
            let under = host_disks(&disks);
            let media = super::super::probe_volume(l).map(|p| p.media);
            println!("{l}: disks {disks:?} on {under:?}, {media:?} in {:?}", t.elapsed());
        }
    }
}
