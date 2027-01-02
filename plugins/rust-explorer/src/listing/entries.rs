//! The entries of a folder, taken from the file system a buffer at a time (`FileFullDirectoryInfo`), with one allocation
//! a name. Rows of 10,000 files take two thirds of the time they took through `std::fs::read_dir`, a quarter over SMB.
//! Where a file system refuses the call, `read_dir` reads the folder as before.

use crate::{Row, availability, exact, state::{row_at, row_fields}};
use std::{
    ffi::OsString, fs, mem::offset_of, path::Path,
    os::windows::{ffi::OsStringExt, fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle},
};
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, GetLastError},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO,
        FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo,
        GetFileInformationByHandleEx,
    },
};

#[derive(Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) name: OsString,
    pub(super) attributes: u32,
    size: u64,
    time: u64,
    /// A symbolic link or a junction: what `std::fs::Metadata::is_symlink` says.
    link: bool,
}

#[derive(Debug)]
pub(super) struct Listing {
    pub(super) entries: Vec<Entry>,
    /// The OS code of a failure after the listing had begun: these are not all the entries.
    pub(super) broke: Option<Option<i32>>,
}

/// All of `dir` but "." and "..", in the file system's order. `dir` as `exact::exact` gives it.
/// Err: the folder cannot be read, with the OS code.
pub(super) fn read(dir: &Path) -> Result<Listing, Option<i32>> {
    match by_handle(dir) {
        Some(listing) => Ok(listing),
        None => by_std(dir),
    }
}

/// None: the folder did not open, or the file system does not answer this question about it.
fn by_handle(dir: &Path) -> Option<Listing> {
    let folder = fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(dir)
        .ok()?;
    let mut buf = vec![0u64; 8 << 10]; // 64 KB, aligned as the records are
    let len = size_of_val(buf.as_slice());
    let mut listing = Listing { entries: Vec::new(), broke: None };
    let (mut name, mut begun) = (Vec::new(), false);
    loop {
        // SAFETY: the handle is open for listing and `buf` is writable for `len` bytes.
        let ok = unsafe { GetFileInformationByHandleEx(folder.as_raw_handle(), FileFullDirectoryInfo, buf.as_mut_ptr().cast(), len as u32) };
        if ok == 0 {
            match unsafe { GetLastError() } {
                ERROR_NO_MORE_FILES => break,
                _ if !begun => return None,
                code => {
                    listing.broke = Some(Some(code as i32));
                    break;
                }
            }
        }
        begun = true;
        // SAFETY: the same allocation, viewed as bytes.
        let reply = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len) };
        parse(reply, &mut name, &mut listing.entries)?;
    }
    Some(listing)
}

fn field<const N: usize>(record: &[u8], at: usize) -> Option<[u8; N]> { record.get(at..at + N)?.try_into().ok() }

/// Adds the records of one reply to `out`; `name` is room for one name at a time. None: a record does not fit the reply.
fn parse(reply: &[u8], name: &mut Vec<u16>, out: &mut Vec<Entry>) -> Option<()> {
    const NAME: usize = offset_of!(FILE_FULL_DIR_INFO, FileName);
    let mut at = 0usize;
    loop {
        let record = reply.get(at..)?;
        let number = |o| field(record, o).map(u32::from_le_bytes);
        let long = |o| field(record, o).map(u64::from_le_bytes);
        let next = number(offset_of!(FILE_FULL_DIR_INFO, NextEntryOffset))? as usize;
        let length = number(offset_of!(FILE_FULL_DIR_INFO, FileNameLength))? as usize;
        name.clear();
        name.extend(record.get(NAME..NAME.checked_add(length)?)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])));
        if !matches!(name[..], [0x2e] | [0x2e, 0x2e]) {
            let attributes = number(offset_of!(FILE_FULL_DIR_INFO, FileAttributes))?;
            // of a reparse point the field for the size of the extended attributes holds the tag; bit 29 = it stands for another file
            let link = attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && number(offset_of!(FILE_FULL_DIR_INFO, EaSize))? & 0x2000_0000 != 0;
            out.push(Entry {
                name: OsString::from_wide(name),
                attributes,
                size: long(offset_of!(FILE_FULL_DIR_INFO, EndOfFile))?,
                time: long(offset_of!(FILE_FULL_DIR_INFO, LastWriteTime))?,
                link,
            });
        }
        if next == 0 { return Some(()); }
        at = at.checked_add(next)?;
    }
}

fn by_std(dir: &Path) -> Result<Listing, Option<i32>> {
    let mut listing = Listing { entries: Vec::new(), broke: None };
    for e in exact::read_dir(dir).map_err(|e| e.raw_os_error())? {
        match e.and_then(|e| Ok((e.metadata()?, e.file_name()))) {
            Ok((m, name)) => listing.entries.push(Entry { name, attributes: m.file_attributes(), size: m.len(), time: m.last_write_time(), link: m.is_symlink() }),
            Err(e) => { listing.broke.get_or_insert(e.raw_os_error()); }
        }
    }
    Ok(listing)
}

/// The row of an entry of `dir`; `full` names it by its whole path, as the public desktop's rows are. A link or another
/// reparse point shows what it leads to, or its own facts if it leads nowhere.
pub(super) fn row(dir: &Path, e: Entry, full: bool) -> Row {
    let reparse = e.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let path = (full || reparse).then(|| dir.join(&e.name)); // most entries need none
    let name = match &path {
        Some(path) if full => exact::show_name(path.as_os_str()),
        _ => e.name.into_string().unwrap_or_else(|odd| exact::show_name(&odd)), // the name itself, not a copy of it
    };
    let folder = e.attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    let Some(path) = path.filter(|_| reparse) else {
        return row_fields(name, folder, e.size, e.time, availability::state(e.attributes));
    };
    match fs::metadata(&path) {
        Ok(target) => row_at(name, &path, Some(&target)),
        Err(_) => row_fields(name, folder && !e.link, e.size, e.time, availability::state_at(&path, e.attributes)),
    }
}

#[cfg(test)]
#[path = "entries_tests.rs"]
mod tests;
