//! What the service did on a ReFS drive, kept next to its index: it has no console, and without this nothing on the PC
//! says how long a walk of the drive takes.
use crate::*;
use std::{fs::OpenOptions, path::Path};

/// The file is started anew past this size.
const MOST: u64 = 64 << 10;

pub(crate) fn add(drive: char, line: &str) {
    eprintln!("{line}");
    if let Some(path) = index_path(drive).map(|p| p.with_file_name(format!("refs-{drive}.log"))) {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let _ = append(&path, &format!("[{at}] {line}"));
    }
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let full = std::fs::metadata(path).is_ok_and(|m| m.len() > MOST);
    let mut file = OpenOptions::new().create(true).write(true).append(!full).truncate(full).open(path)?;
    writeln!(file, "{line}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_kept_until_the_file_is_full() {
        let path = env::temp_dir().join(format!("rs-refs-note-{}", std::process::id())).join("refs-T.log");
        append(&path, "first").unwrap();
        append(&path, "second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\nsecond\n");
        append(&path, &"x".repeat(MOST as usize)).unwrap();
        append(&path, "after").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "after\n");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
