//! Targeted path resolution for NTFS MFT records whose parent chain was incomplete during a raw scan.
//! Called only on displayed top-N rows so scan throughput is untouched.

use std::{mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileIdType, GetFinalPathNameByHandleW, OPEN_EXISTING, OpenFileById,
        VOLUME_NAME_DOS,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_GET_NTFS_FILE_RECORD, NTFS_FILE_RECORD_INPUT_BUFFER},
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

/// True when `resolved_path`'s final component matches the `scan_name` recorded during the MFT scan.
/// Used to avoid displaying a different file's path if an MFT slot was recycled between scan and lookup.
pub fn resolved_matches_scan_name(resolved_path: &str, scan_name: &str) -> bool {
    let trimmed = resolved_path.trim_end_matches(['\\', '/']);
    let scan = scan_name.trim();
    if trimmed.is_empty() || scan.is_empty() {
        return false;
    }
    let leaf = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    !leaf.is_empty() && leaf.eq_ignore_ascii_case(scan)
}

/// Extracts the non-zero NTFS sequence number from an in-use `FILE` record segment header.
pub fn extract_record_sequence(record: &[u8]) -> Option<u16> {
    if record.len() < 0x18 || &record[0..4] != b"FILE" {
        return None;
    }
    let flags = u16::from_le_bytes([record[0x16], record[0x17]]);
    if (flags & 0x0001) == 0 {
        return None;
    }
    let seq = u16::from_le_bytes([record[0x10], record[0x11]]);
    (seq != 0).then_some(seq)
}

/// Combines a 32-bit MFT record index and non-zero 16-bit sequence number into a 64-bit NTFS file reference.
pub fn build_file_reference(file_id: u32, seq: u16) -> Option<i64> {
    if seq == 0 {
        return None;
    }
    Some((((seq as u64) << 48) | u64::from(file_id)) as i64)
}

fn query_record_sequence(drive: char, file_id: u32) -> Option<u16> {
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let dev: Vec<u16> = format!(r"\\.\{drive}:").encode_utf16().chain([0]).collect();
    let vol = unsafe {
        CreateFileW(
            dev.as_ptr(),
            FILE_READ_DATA,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        )
    };
    if vol == INVALID_HANDLE_VALUE { return None; }
    let _vol = Handle(vol);
    let input = NTFS_FILE_RECORD_INPUT_BUFFER { FileReferenceNumber: i64::from(file_id) };
    let mut out_buf = vec![0u64; 520]; // 8-byte aligned 4160B buffer: 12B header + up to 4096B record
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            vol,
            FSCTL_GET_NTFS_FILE_RECORD,
            (&input as *const NTFS_FILE_RECORD_INPUT_BUFFER).cast(),
            size_of::<NTFS_FILE_RECORD_INPUT_BUFFER>() as u32,
            out_buf.as_mut_ptr().cast(),
            (out_buf.len() * size_of::<u64>()) as u32,
            &mut bytes_returned,
            ptr::null_mut(),
        )
    };
    if ok == 0 || (bytes_returned as usize) < 12 {
        return None;
    }
    let out_bytes = unsafe { std::slice::from_raw_parts(out_buf.as_ptr().cast::<u8>(), bytes_returned as usize) };
    let returned_ref = u64::from_le_bytes(out_bytes[0..8].try_into().ok()?);
    // FSCTL_GET_NTFS_FILE_RECORD falls back to the highest in-use record <= requested id.
    if (returned_ref & 0x0000_FFFF_FFFF_FFFF) != u64::from(file_id) {
        return None;
    }
    let rec_len = u32::from_le_bytes(out_bytes[8..12].try_into().ok()?) as usize;
    let rec = out_bytes.get(12..12usize.checked_add(rec_len)?)?;
    extract_record_sequence(rec)
}

/// Resolves an NTFS MFT record index on `drive` to its DOS path via `FSCTL_GET_NTFS_FILE_RECORD` + `OpenFileById`.
/// Strictly display-only: a post-scan sequence lookup cannot prove scan-time identity after slot reuse and must never
/// authorize destructive actions. Returns `None` if the record is unused, the volume cannot be opened, the file
/// disappeared, or access is denied.
pub fn resolve_record_path(drive: char, file_id: u32) -> Option<String> {
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let seq = query_record_sequence(drive, file_id)?;
    let full_ref = build_file_reference(file_id, seq)?;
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
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: full_ref },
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

    fn fake_record(magic: &[u8; 4], seq: u16, flags: u16) -> Vec<u8> {
        let mut r = vec![0u8; 0x30];
        r[0..4].copy_from_slice(magic);
        r[0x10..0x12].copy_from_slice(&seq.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&flags.to_le_bytes());
        r
    }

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
    fn extract_sequence_validates_magic_length_in_use_and_nonzero() {
        assert_eq!(extract_record_sequence(&fake_record(b"FILE", 7, 0x0001)), Some(7));
        assert_eq!(extract_record_sequence(&fake_record(b"FILE", 42, 0x0003)), Some(42));
        assert_eq!(extract_record_sequence(&fake_record(b"BAAD", 7, 0x0001)), None);
        assert_eq!(extract_record_sequence(&fake_record(b"FILE", 7, 0x0000)), None);
        assert_eq!(extract_record_sequence(&fake_record(b"FILE", 0, 0x0001)), None);
        assert_eq!(extract_record_sequence(&[0u8; 0x17]), None);
    }

    #[test]
    fn build_file_reference_packs_sequence_in_upper_16_bits() {
        assert_eq!(build_file_reference(0x1234_5678, 0), None);
        let packed = build_file_reference(0x0012_3456, 0x0007).unwrap() as u64;
        assert_eq!(packed, 0x0007_0000_0012_3456);
    }

    #[test]
    fn resolved_name_guard_rejects_recycled_slot_mismatch() {
        assert!(resolved_matches_scan_name(r"C:\Users\david\data.bin", "data.bin"));
        assert!(resolved_matches_scan_name(r"C:\Users\david\Data.BIN", "data.bin"));
        assert!(resolved_matches_scan_name(r"C:\Users\david\folder\", "folder"));
        assert!(!resolved_matches_scan_name(r"C:\Users\david\other.bin", "data.bin"));
        assert!(!resolved_matches_scan_name("", "data.bin"));
        assert!(!resolved_matches_scan_name(r"C:\Users\david\data.bin", ""));
        assert!(!resolved_matches_scan_name(r"\\\", "data.bin"));
    }

    #[test]
    fn invalid_drive_or_zero_record_returns_none() {
        assert!(resolve_record_path('?', 5).is_none());
    }
}
