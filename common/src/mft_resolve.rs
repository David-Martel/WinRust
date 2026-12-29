//! Targeted path resolution for NTFS MFT records whose parent chain was incomplete during a raw scan.
//! Called only on displayed top-N rows so scan throughput is untouched.

use std::{mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileIdType, GetFinalPathNameByHandleW, OPEN_EXISTING, OpenFileById, VOLUME_NAME_DOS,
    },
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// True when `path_of()` inserted a `?` placeholder right after the drive root (e.g. `C:\?\...`).
pub fn needs_orphan_resolve(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 4 && b[0].is_ascii_alphabetic() && &b[1..4] == b":\\?"
        && (b.len() == 4 || b[4] == b'\\')
}

/// Strips Windows verbatim prefixes (`\\?\UNC\` or `\\?\`) for human-readable display.
pub fn strip_verbatim_prefix(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        raw.to_string()
    }
}

/// Resolves a 48-bit NTFS file reference number on `drive` to its DOS path via `OpenFileById`.
/// Returns `None` if the volume cannot be opened, the file disappeared, or access is denied.
pub fn resolve_record_path(drive: char, file_id: u32) -> Option<String> {
    let root: Vec<u16> = format!("{drive}:\\").encode_utf16().chain([0]).collect();
    let vol = unsafe {
        CreateFileW(
            root.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    if vol == INVALID_HANDLE_VALUE { return None; }
    let _vol = Handle(vol);
    let desc = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: i64::from(file_id) },
    };
    let fh = unsafe {
        OpenFileById(
            vol,
            &desc,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if fh == INVALID_HANDLE_VALUE { return None; }
    let _fh = Handle(fh);
    let mut buf = vec![0u16; 32768];
    let len = unsafe { GetFinalPathNameByHandleW(fh, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_DOS) };
    if len == 0 || len as usize >= buf.len() { return None; }
    Some(strip_verbatim_prefix(&String::from_utf16_lossy(&buf[..len as usize])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orphan_detection_matches_only_root_question_segment() {
        assert!(needs_orphan_resolve(r"C:\?\foo\bar"));
        assert!(needs_orphan_resolve(r"t:\?"));
        assert!(!needs_orphan_resolve(r"C:\Users\david"));
        assert!(!needs_orphan_resolve(r"C:\?something\foo"));
        assert!(!needs_orphan_resolve(r"\\server\share\?"));
    }

    #[test]
    fn verbatim_prefix_stripping_preserves_plain_and_unc_paths() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Windows\System32"), r"C:\Windows\System32");
        assert_eq!(strip_verbatim_prefix(r"\\?\UNC\server\share\dir"), r"\\server\share\dir");
        assert_eq!(strip_verbatim_prefix(r"D:\plain"), r"D:\plain");
    }

    #[test]
    fn invalid_drive_or_zero_record_returns_none() {
        assert!(resolve_record_path('?', 5).is_none());
    }
}