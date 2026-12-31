//! What a path lies on: a disk of this PC, or something slower that Windows may present as one. Google Drive ("FAT32") and an
//! rclone mount are both DRIVE_FIXED, so `GetDriveTypeW` alone takes a cloud for an SSD. No call here touches the volume:
//! a drive that hangs is classified as fast as any other, on a window's thread too.
use std::path::{Component, Path, Prefix};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, GetDriveTypeW, QueryDosDeviceW};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Volume {
    /// A disk, a memory stick, a CD, a RAM or encrypted disk: a driver of this PC answers.
    Local,
    /// A share, by its UNC path or a drive letter, connected or not.
    Network,
    /// A program answers instead of a disk driver: Google Drive, rclone and other WinFsp or Dokan mounts. Each question can go
    /// to the internet, files show no sign that they are not here, and changes may not be announced.
    Program,
    /// No such drive now.
    None,
}

impl Volume {
    /// Do not walk it, poll it often, read its files for a picture, nor ask it anything on a window's thread.
    pub fn slow(self) -> bool { matches!(self, Volume::Network | Volume::Program) }
}

const NO_ROOT: u32 = 1; // GetDriveTypeW
const REMOTE: u32 = 4;

/// The rule. `target` is what `QueryDosDeviceW` gives for the letter. Disk drivers name their volumes `\Device\HarddiskVolume3`
/// or after themselves (`\Device\CdRom0`, `\Device\ImDisk0`); a file system run by a program is mounted as `\Device\Volume{guid}`.
fn classify(drive_type: u32, target: &str) -> Volume {
    const PROGRAM: &str = r"\device\volume{";
    const REDIRECTORS: [&str; 5] = [r"\device\lanmanredirector\", r"\device\mup\", r"\device\webdavredirector\", r"\device\nfsrdr\", r"\device\winfsp.mup\"];
    let target = target.to_ascii_lowercase();
    // before the drive type: rclone with --network-mode calls itself a network drive, and its files are in the cloud all the same
    if target.starts_with(PROGRAM) { return Volume::Program; }
    if drive_type == REMOTE || REDIRECTORS.iter().any(|r| target.starts_with(r)) { return Volume::Network; }
    if target.is_empty() || drive_type == NO_ROOT { return Volume::None; }
    Volume::Local
}

/// What `QueryDosDeviceW` says a DOS device name (`C:`, `Volume{..}`) stands for; empty if there is none.
fn dos_target(device: &str) -> String {
    let name: Vec<u16> = device.encode_utf16().chain([0]).collect();
    let mut buf = [0u16; 1024];
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    // several strings when the letter was defined more than once: the first is the current one
    String::from_utf16_lossy(buf[..n.min(buf.len())].split(|&c| c == 0).next().unwrap_or_default())
}

/// The volume of a drive letter. A SUBST letter is what it stands for.
pub fn of_letter(letter: char) -> Volume { of_letter_deep(letter, 4) }

fn of_letter_deep(letter: char, depth: u8) -> Volume {
    let letter = letter.to_ascii_uppercase();
    if !letter.is_ascii_uppercase() { return Volume::None; }
    let target = dos_target(&format!("{letter}:"));
    if let Some(path) = target.strip_prefix(r"\??\") {
        if path.get(..4).is_some_and(|p| p.eq_ignore_ascii_case(r"UNC\")) { return Volume::Network; }
        let mut c = path.chars();
        return match (c.next(), c.next()) {
            (Some(to), Some(':')) if depth > 0 => of_letter_deep(to, depth - 1),
            _ => Volume::Local,
        };
    }
    classify(unsafe { GetDriveTypeW([letter as u16, u16::from(b':'), u16::from(b'\\'), 0].as_ptr()) }, &target)
}

/// The volume of a `\\?\Volume{guid}` name, with or without its last backslash. Such a volume has no letter to ask about.
pub fn of_volume_name(name: &str) -> Volume {
    let name = name.trim_end_matches('\\');
    let Some(device) = name.strip_prefix(r"\\?\") else { return Volume::None };
    let root: Vec<u16> = name.encode_utf16().chain([u16::from(b'\\'), 0]).collect();
    classify(unsafe { GetDriveTypeW(root.as_ptr()) }, &dos_target(device))
}

/// The volume `path` lies on. A path without a drive or server (relative, a shell name) is `Local`.
pub fn of(path: &Path) -> Volume {
    match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::UNC(server, _) if [".", "?"].iter().any(|d| server == *d) => Volume::Local,
            Prefix::UNC(..) | Prefix::VerbatimUNC(..) => Volume::Network,
            Prefix::Disk(l) | Prefix::VerbatimDisk(l) => of_letter(l as char),
            _ => Volume::Local,
        },
        _ if path.to_string_lossy().starts_with(r"\\") => Volume::Network, // a bare \\server
        _ => Volume::Local,
    }
}

/// Reading the content, or for some even opening the file, fetches it from a cloud or a tape. The attributes come with the
/// folder listing. Files on a `Program` volume never show it: ask `of` too.
pub fn recalls(attributes: u32) -> bool {
    attributes & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS) != 0
}

/// Whether the content may be read without the user asking for it: for a thumbnail, a preview, version details, a search.
pub fn may_read(path: &Path, attributes: u32) -> bool { !recalls(attributes) && of(path) != Volume::Program }

#[cfg(test)]
mod tests {
    use super::*;

    /// Measured on 31 December 2026: Windows calls the first three, the RAM disk and VeraCrypt fixed disks.
    #[test]
    fn clouds_that_look_like_disks_are_told_apart() {
        const FIXED: u32 = 3;
        for (what, kind, target, is) in [
            ("NTFS, a ReFS VHDX, a USB disk", FIXED, r"\Device\HarddiskVolume3", Volume::Local),
            ("Google Drive", FIXED, r"\Device\Volume{b3a2f0c1-0000-11f1-9d3c-806e6f6e6963}", Volume::Program),
            ("rclone through WinFsp", FIXED, r"\Device\Volume{0d6c7a30-e5b1-11f1-9d41-e8c829e1a2b3}", Volume::Program),
            ("rclone with --network-mode", REMOTE, r"\Device\Volume{0d6c7a30-e5b1-11f1-9d41-e8c829e1a2b3}\server\cloud", Volume::Program),
            ("a RAM disk", FIXED, r"\Device\ImDisk0", Volume::Local),
            ("VeraCrypt", FIXED, r"\Device\VeraCryptVolumeV", Volume::Local),
            ("a DVD", 5, r"\Device\CdRom0", Volume::Local),
            ("a memory stick", 2, r"\Device\HarddiskVolume12", Volume::Local),
            ("a share", REMOTE, r"\Device\LanmanRedirector\;Z:0000000000012345\nas\films", Volume::Network),
            ("a share whose server is off", NO_ROOT, r"\Device\LanmanRedirector\;Z:0000000000012345\nas\films", Volume::Network),
            ("a free letter", NO_ROOT, "", Volume::None),
        ] {
            assert_eq!(classify(kind, target), is, "{what}");
        }
        assert!(Volume::Program.slow() && Volume::Network.slow() && !Volume::Local.slow() && !Volume::None.slow());
    }

    #[test]
    fn a_path_is_classified_by_its_drive_or_server() {
        assert_eq!(of(Path::new(r"\\nas\films\a.mkv")), Volume::Network);
        assert_eq!(of(Path::new(r"\\?\UNC\nas\films")), Volume::Network);
        assert_eq!(of(Path::new(r"\\nas")), Volume::Network);
        assert_eq!(of(Path::new(r"\\.\pipe\x")), Volume::Local);
        assert_eq!(of(Path::new("shell:startup")), Volume::Local);
        let windows = std::env::var("SystemRoot").unwrap();
        assert_eq!(of(Path::new(&windows)), Volume::Local);
        assert_eq!(of(Path::new(&format!(r"\\?\{windows}"))), Volume::Local);
    }

    #[test]
    fn a_file_that_is_not_here_is_not_read_unasked() {
        let windows = std::env::var("SystemRoot").unwrap();
        let file = Path::new(&windows).join("explorer.exe");
        assert!(may_read(&file, 0x20));
        for a in [0x1000, 0x4_0000, 0x40_0000] { assert!(recalls(a) && !may_read(&file, a), "{a:#x}"); }
        assert!(!recalls(0x8_0000 | 0x10_0000 | 0x400), "pinned, unpinned and reparse say nothing about the content");
    }

    /// A SUBST letter for the Windows folder is the disk of that folder.
    #[test]
    fn a_subst_letter_is_what_it_stands_for() {
        use windows_sys::Win32::Storage::FileSystem::{DDD_NO_BROADCAST_SYSTEM, DDD_REMOVE_DEFINITION, DefineDosDeviceW};
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let Some(free) = ('L'..='Z').rev().find(|&l| of_letter(l) == Volume::None && dos_target(&format!("{l}:")).is_empty()) else { return };
        let (name, target) = (wide(&format!("{free}:")), wide(&std::env::var("SystemRoot").unwrap()));
        assert_ne!(unsafe { DefineDosDeviceW(DDD_NO_BROADCAST_SYSTEM, name.as_ptr(), target.as_ptr()) }, 0);
        let got = of_letter(free);
        unsafe { DefineDosDeviceW(DDD_NO_BROADCAST_SYSTEM | DDD_REMOVE_DEFINITION, name.as_ptr(), target.as_ptr()) };
        assert_eq!(got, Volume::Local);
    }

    /// Prints this PC's letters and the time of one question. By hand: `-- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_letters_of_this_pc() {
        for l in 'A'..='Z' {
            let t = std::time::Instant::now();
            let v = of_letter(l);
            if v != Volume::None { println!("{l}: {v:?} in {:?} ({})", t.elapsed(), dos_target(&format!("{l}:")).split('{').next().unwrap_or_default()); }
        }
    }
}
