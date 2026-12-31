// Shared by rs and rs-launcher: drive discovery and the pipe client.
#![allow(dead_code)]
use windows_sys::Win32::{
    Foundation::GetLastError,
    Storage::FileSystem::{GetDriveTypeW, GetVolumeInformationW},
};

pub const DRIVE_FIXED: u32 = 3;

#[allow(unused_imports)] // each binary uses its own part
pub use winrust_common::search::{ask, drive_letters, pipe_name};
use winrust_common::location::{self, Volume};

/// Volume file systems supported by rust-search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeFs {
    Ntfs,
    Refs,
}

/// Maps a Windows volume filesystem name (`GetVolumeInformationW`) to a supported backend.
pub fn parse_volume_fs(fs_name: &str) -> Option<VolumeFs> {
    let name = fs_name.trim_end_matches('\0');
    if name.eq_ignore_ascii_case("NTFS") {
        Some(VolumeFs::Ntfs)
    } else if name.eq_ignore_ascii_case("ReFS") {
        Some(VolumeFs::Refs)
    } else {
        None
    }
}

/// Fixed (non-removable, non-network) NTFS or ReFS disks are auto-indexed. A cloud that Windows takes for such a disk (an
/// rclone mount can even call itself NTFS) is not: reading all of it would go to the internet.
pub fn classify_fixed_volume(drive_type: u32, volume: Volume, fs_name: &str) -> Option<VolumeFs> {
    (drive_type == DRIVE_FIXED && !volume.slow()).then(|| parse_volume_fs(fs_name)).flatten()
}

/// What the boot task of `drive` indexes: nothing on a cloud that looks like a disk, so a task registered before this was
/// known does not walk it.
pub fn service_fs(volume: Volume, probe: impl FnOnce() -> Result<Option<VolumeFs>, u32>) -> Result<Option<VolumeFs>, u32> {
    if volume.slow() { Ok(None) } else { probe() }
}

/// Queries the filesystem type of `drive` (`Ok(None)` = mounted but unsupported, e.g. FAT32/exFAT).
pub fn volume_fs(drive: char) -> Result<Option<VolumeFs>, u32> {
    let root: Vec<u16> = format!("{drive}:\\").encode_utf16().chain([0]).collect();
    let mut fs = [0u16; 32];
    let ok = unsafe {
        let null = std::ptr::null_mut();
        GetVolumeInformationW(root.as_ptr(), null, 0, null as _, null as _, null as _, fs.as_mut_ptr(), fs.len() as u32)
    };
    if ok == 0 {
        return Err(unsafe { GetLastError() });
    }
    let len = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
    Ok(parse_volume_fs(&String::from_utf16_lossy(&fs[..len])))
}

/// Fixed (non-removable, non-network) drives formatted as NTFS or ReFS: the ones the service can index.
pub fn fixed_indexed_drives() -> Vec<char> {
    drive_letters()
        .into_iter()
        .filter(|&d| {
            let volume = location::of_letter(d);
            if volume.slow() { return false; } // without asking it anything
            let root: Vec<u16> = format!("{d}:\\").encode_utf16().chain([0]).collect();
            let mut fs = [0u16; 32];
            let (ty, ok) = unsafe {
                let ty = GetDriveTypeW(root.as_ptr());
                let null = std::ptr::null_mut();
                (ty, GetVolumeInformationW(root.as_ptr(), null, 0, null as _, null as _, null as _, fs.as_mut_ptr(), fs.len() as u32))
            };
            if ok == 0 {
                return false;
            }
            let len = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
            classify_fixed_volume(ty, volume, &String::from_utf16_lossy(&fs[..len])).is_some()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_fs_classification_accepts_ntfs_and_refs_only() {
        assert_eq!(parse_volume_fs("NTFS"), Some(VolumeFs::Ntfs));
        assert_eq!(parse_volume_fs("ntfs\0\0"), Some(VolumeFs::Ntfs));
        assert_eq!(parse_volume_fs("ReFS"), Some(VolumeFs::Refs));
        assert_eq!(parse_volume_fs("refs"), Some(VolumeFs::Refs));
        assert_eq!(parse_volume_fs("REFS\0"), Some(VolumeFs::Refs));
        assert_eq!(parse_volume_fs("FAT32"), None);
        assert_eq!(parse_volume_fs("exFAT"), None);
        assert_eq!(parse_volume_fs(""), None);
    }

    #[test]
    fn a_cloud_that_looks_like_a_disk_is_not_indexed_unasked() {
        for volume in [Volume::Program, Volume::Network] {
            assert_eq!(classify_fixed_volume(DRIVE_FIXED, volume, "NTFS"), None, "{volume:?}");
        }
        assert_eq!(service_fs(Volume::Program, || panic!("the mount is not asked")), Ok(None));
        assert_eq!(service_fs(Volume::Local, || Ok(Some(VolumeFs::Ntfs))), Ok(Some(VolumeFs::Ntfs)));
        assert_eq!(service_fs(Volume::None, || Err(21)), Err(21), "a disk that is not there yet is waited for");
    }

    #[test]
    fn fixed_volume_filter_requires_drive_fixed() {
        assert_eq!(classify_fixed_volume(DRIVE_FIXED, Volume::Local, "NTFS"), Some(VolumeFs::Ntfs));
        assert_eq!(classify_fixed_volume(DRIVE_FIXED, Volume::Local, "ReFS"), Some(VolumeFs::Refs));
        assert_eq!(classify_fixed_volume(DRIVE_FIXED, Volume::Local, "refs"), Some(VolumeFs::Refs));
        assert_eq!(classify_fixed_volume(DRIVE_FIXED, Volume::Local, "FAT32"), None);
        assert_eq!(classify_fixed_volume(DRIVE_FIXED, Volume::Local, "exFAT"), None);
        for non_fixed in [0, 1, 2, 4, 5, 6] {
            assert_eq!(classify_fixed_volume(non_fixed, Volume::Local, "NTFS"), None);
            assert_eq!(classify_fixed_volume(non_fixed, Volume::Local, "ReFS"), None);
        }
    }
}
