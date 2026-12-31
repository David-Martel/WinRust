//! What each item a context menu is opened on is, without asking a share or slow drive.

use super::*;
use std::collections::HashSet;
use winrust_common::location;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Kind { Folder, File, Gone }

/// What each of `paths` is. On a share or slow drive the rows on screen say it (`folders`: those that are one): a question
/// to the volume holds the menu for seconds (#4878).
fn kinds_on(paths: &[PathBuf], slow: impl Fn(&Path) -> bool, folders: impl FnOnce() -> HashSet<PathBuf>, ask: impl Fn(&Path) -> Kind) -> Vec<Kind> {
    let mut folders = Some(folders);
    let mut known = None;
    paths.iter().map(|p| {
        if !slow(p) { return ask(p); }
        let known = known.get_or_insert_with(|| folders.take().map_or_else(HashSet::new, |f| f()));
        if known.contains(p) { Kind::Folder } else { Kind::File }
    }).collect()
}

pub(super) fn kinds_of(paths: &[PathBuf]) -> Vec<Kind> {
    let rows = || ST.with_borrow(|st| st.rows.iter().filter(|r| r.dir).map(|r| crate::exact::row_path(&st.dir, &r.name)).collect());
    let ask = |p: &Path| fs::metadata(p).map_or(Kind::Gone, |m| if m.is_dir() { Kind::Folder } else { Kind::File });
    kinds_on(paths, |p| location::of(p).slow(), rows, ask)
}

#[cfg(test)]
#[test]
fn a_menu_on_a_cloud_drive_takes_folders_from_the_rows() {
    let paths = [PathBuf::from(r"G:\a"), PathBuf::from(r"G:\b.txt")];
    let got = kinds_on(&paths, |_| true, || HashSet::from([paths[0].clone()]), |_| panic!("asked the volume"));
    assert_eq!(got, [Kind::Folder, Kind::File]);
    let local = kinds_on(&paths, |_| false, || panic!("rows not needed"), |_| Kind::Gone);
    assert_eq!(local, [Kind::Gone, Kind::Gone]);
}
