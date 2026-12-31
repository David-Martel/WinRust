//! What may be made of a file that the user has not asked to open: reading one that is not on this PC downloads it.

use std::{fs, os::windows::fs::MetadataExt, path::Path};
use windows::Win32::UI::Shell::{SIIGBF, SIIGBF_INCACHEONLY, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
use winrust_common::location::{self, Volume};

/// Where a picture of a file may come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The file itself.
    File,
    /// The cloud that holds the file: its provider has a picture of it.
    Provider,
    /// Only what Windows has kept already: anything else would download the file.
    Stored,
}

impl Source {
    /// The rule. A cloud that looks like a disk (Google Drive, rclone) gives its files no sign that they are not here.
    pub(crate) fn of(volume: Volume, attributes: u32) -> Self {
        if volume == Volume::Program { return Self::Stored; }
        if attributes & FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS != 0 { return Self::Provider; } // a cloud placeholder
        if location::recalls(attributes) { Self::Stored } else { Self::File } // offline: no cloud that keeps pictures
    }

    /// Of the file at `path`. Asks for its attributes: not on a window's thread.
    pub(crate) fn at(path: &Path) -> Self {
        let volume = location::of(path);
        let attributes = if volume == Volume::Program { 0 } else { fs::metadata(path).map_or(0, |m| m.file_attributes()) };
        Self::of(volume, attributes)
    }

    /// What one request to the shell may ask for. Only the file itself may stand in with its icon, which can mean reading it.
    pub(crate) fn flags(self) -> SIIGBF {
        match self {
            Self::File => SIIGBF_RESIZETOFIT,
            Self::Provider => SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY,
            Self::Stored => SIIGBF_RESIZETOFIT | SIIGBF_THUMBNAILONLY | SIIGBF_INCACHEONLY,
        }
    }
}

/// Pictures for the tests of the places that ask for one.
#[cfg(test)]
pub(crate) mod fixtures {
    use std::path::{Path, PathBuf};

    /// A 16 x 16 bitmap that the thumbnail cache has never seen; `away` marks it as kept elsewhere (OFFLINE).
    pub(crate) fn picture(dir: &Path, name: &str, away: bool) -> PathBuf {
        const SIDE: u32 = 16;
        let len = SIDE * SIDE * 4;
        let mut b = b"BM".to_vec();
        [54 + len, 0, 54, 40, SIDE, SIDE, 1 | 32 << 16, 0, len, 0, 0, 0, 0].iter().for_each(|v| b.extend(v.to_le_bytes()));
        b.extend(std::iter::repeat_n([10u8, 200, 30, 255], (SIDE * SIDE) as usize).flatten());
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, b).unwrap();
        if away { mark_away(&path); }
        path
    }

    pub(crate) fn mark_away(path: &Path) {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW};
        assert_ne!(unsafe { SetFileAttributesW(crate::w(&path.to_string_lossy()).as_ptr(), FILE_ATTRIBUTE_OFFLINE) }, 0);
    }

    /// A folder of its own for one test.
    pub(crate) fn dir(test: &str) -> PathBuf { std::env::temp_dir().join(format!("rx-{test}-{}", std::process::id())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_of_a_file_that_is_not_here_is_not_made_from_it() {
        const HERE: u32 = 0x20;
        const DATA_ACCESS: u32 = 0x40_0000;
        for (volume, attributes, want) in [
            (Volume::Local, HERE, Source::File),
            (Volume::Network, HERE, Source::File), // a share stays as it was
            (Volume::None, 0, Source::File),
            (Volume::Program, HERE, Source::Stored),
            (Volume::Program, DATA_ACCESS, Source::Stored),
            (Volume::Local, DATA_ACCESS, Source::Provider),
            (Volume::Local, DATA_ACCESS | 0x1000, Source::Provider),
            (Volume::Local, 0x1000, Source::Stored),
            (Volume::Local, 0x4_0000, Source::Stored),
            (Volume::Network, 0x1000, Source::Stored),
        ] {
            assert_eq!(Source::of(volume, attributes), want, "{volume:?} {attributes:#x}");
        }
    }

    #[test]
    fn only_the_file_itself_may_stand_in_with_its_icon() {
        let asks = |s: Source, f: SIIGBF| s.flags().0 & f.0 != 0;
        assert!(!asks(Source::File, SIIGBF_THUMBNAILONLY) && !asks(Source::File, SIIGBF_INCACHEONLY));
        assert!(asks(Source::Provider, SIIGBF_THUMBNAILONLY) && !asks(Source::Provider, SIIGBF_INCACHEONLY));
        assert!(asks(Source::Stored, SIIGBF_THUMBNAILONLY) && asks(Source::Stored, SIIGBF_INCACHEONLY));
    }

    #[test]
    fn an_offline_file_is_known_by_its_path() {
        let dir = fixtures::dir("source");
        assert_eq!(Source::at(&fixtures::picture(&dir, "here.bmp", false)), Source::File);
        assert_eq!(Source::at(&fixtures::picture(&dir, "away.bmp", true)), Source::Stored);
        let _ = fs::remove_dir_all(&dir);
    }
}
