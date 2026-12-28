//! Pure-Rust PE/COFF section size inspection and SHA-256 provenance hashing.
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

/// Returns lowercase hex SHA-256 digest of a byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Streams a file through SHA-256 without loading the entire file into memory.
pub fn sha256_file(path: &Path) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return None,
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    Some(out)
}

fn read_u16(bytes: &[u8], off: usize) -> Option<u16> {
    let s: [u8; 2] = bytes.get(off..off.checked_add(2)?)?.try_into().ok()?;
    Some(u16::from_le_bytes(s))
}

fn read_u32(bytes: &[u8], off: usize) -> Option<u32> {
    let s: [u8; 4] = bytes.get(off..off.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(s))
}

/// Parses PE32/PE32+ section virtual sizes from raw executable bytes into a sorted map.
/// Returns `None` for non-PE or truncated inputs.
pub fn parse_pe_sections(bytes: &[u8]) -> Option<BTreeMap<String, u64>> {
    if bytes.get(0..2) != Some(b"MZ") {
        return None;
    }
    let pe_off = read_u32(bytes, 0x3C)? as usize;
    if bytes.get(pe_off..pe_off.checked_add(4)?) != Some(b"PE\0\0") {
        return None;
    }
    let coff_off = pe_off.checked_add(4)?;
    let num_sections = read_u16(bytes, coff_off.checked_add(2)?)? as usize;
    let opt_hdr_size = read_u16(bytes, coff_off.checked_add(16)?)? as usize;
    if num_sections == 0 || num_sections > 96 {
        return None;
    }
    let sec_table = coff_off.checked_add(20)?.checked_add(opt_hdr_size)?;
    let mut out = BTreeMap::new();
    for i in 0..num_sections {
        let entry = sec_table.checked_add(i.checked_mul(40)?)?;
        let name_raw = bytes.get(entry..entry.checked_add(8)?)?;
        let end = name_raw.iter().position(|&b| b == 0).unwrap_or(8);
        let name = String::from_utf8_lossy(&name_raw[..end]).trim().to_owned();
        let vsize = read_u32(bytes, entry.checked_add(8)?)? as u64;
        let raw_size = read_u32(bytes, entry.checked_add(16)?)? as u64;
        let size = if vsize > 0 { vsize } else { raw_size };
        if !name.is_empty() {
            *out.entry(name).or_insert(0) += size;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Reads section sizes from a PE file on disk (capped to header region for fast inspection).
pub fn inspect_pe_sections(path: &Path) -> Option<BTreeMap<String, u64>> {
    let mut f = fs::File::open(path).ok()?;
    let mut header = vec![0u8; 64 * 1024];
    let n = f.read(&mut header).ok()?;
    header.truncate(n);
    parse_pe_sections(&header)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Protects PE/COFF section header parsing and SHA-256 provenance hashing on real Windows binaries.
    // Detects broken MZ/PE offset math, missing .text section, or accepting non-PE data.
    // Needs: none. Breadcrumb: tools/winrust-bench/src/pe.rs.
    #[test]
    fn parses_current_exe_pe_sections_and_rejects_non_pe() {
        let me = std::env::current_exe().expect("current_exe");
        let sections = inspect_pe_sections(&me).expect("current_exe must be a valid PE");
        assert!(sections.get(".text").is_some_and(|&s| s > 0), "missing .text in {sections:?}");
        assert!(parse_pe_sections(b"not a PE file").is_none());
        assert!(parse_pe_sections(b"MZ").is_none());
        let h1 = sha256_bytes(b"winrust-bench");
        assert_eq!(h1.len(), 64);
        assert_eq!(sha256_file(&me).as_deref().map(str::len), Some(64));
    }
}
