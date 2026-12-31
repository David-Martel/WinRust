//! Item sheets hold references to desktop files: one leaves its fence only when its file is really gone.

use super::*;
use place::{LISTED, Names};

static PRUNING: readers::Readers = Mutex::new(Vec::new());

/// One desktop folder's listing. Whether a name is a folder comes with it, at no further question.
fn listed_names(dir: &Path) -> Names {
    let folder = |e: &fs::DirEntry| e.metadata().is_ok_and(|m| m.file_attributes() & 0x10 != 0); // FILE_ATTRIBUTE_DIRECTORY
    fs::read_dir(dir).ok()?.map(|e| e.ok().map(|e| (e.file_name().to_string_lossy().to_lowercase(), folder(&e)))).collect()
}

/// Whether an item stays in its fence: its desktop folder has it, or gave no answer. An item is the name of a file on one
/// of the `desktops` or, for a row of the public desktop, its whole path.
fn still_there(name: &str, desktops: &[(PathBuf, Names)]) -> bool {
    let has = |listed: &Names, name: &str| listed.as_ref().is_none_or(|l| l.contains_key(&name.to_lowercase()));
    let path = Path::new(name);
    if !path.is_absolute() { return desktops.iter().any(|d| has(&d.1, name)); }
    let Some((dir, file)) = path.parent().zip(path.file_name()) else { return true };
    let here = desktops.iter().find(|d| d.0.as_os_str().eq_ignore_ascii_case(dir.as_os_str()));
    here.is_none_or(|d| has(&d.1, &file.to_string_lossy()))
}

/// Drops item-sheet members whose real desktop file no longer exists (deleted, cut/moved or renamed through a Shell
/// menu opened from the fence). They were only references, so keeping a ghost icon after a successful Shell verb
/// would misrepresent the filesystem. The timer reconciles shortly after the Shell's asynchronous verb completes.
/// A link whose target is offline is still a file of the desktop, and a desktop that cannot be listed removes nothing.
pub(crate) fn prune_missing_item_members() {
    let dirs: Vec<PathBuf> = sh::desktop_dirs();
    if dirs.is_empty() { return; }
    // a desktop redirected to a share or slow drive is listed by a worker
    if dirs.iter().any(|d| winrust_common::location::of(d).slow()) {
        // the worker keeps this closure, so it asks for the folders itself: the desktop may be moved meanwhile
        readers::ask(&PRUNING, PathBuf::new(), true, |_| prune(&sh::desktop_dirs()));
    } else {
        prune(&dirs);
    }
}

pub(super) fn prune(dirs: &[PathBuf]) {
    let desktops: Vec<_> = dirs.iter().map(|d| (d.clone(), listed_names(d))).collect();
    let mut changed = vec![];
    if let Ok(mut fences) = FENCES.lock() {
        for f in fences.iter_mut() {
            let mut dirty = false;
            let mut active_changed = false;
            for (k, sh) in f.sheets.iter_mut().enumerate() {
                if sh.folder.is_some() { continue; }
                let before = sh.items.len();
                sh.items.retain(|name| still_there(name, &desktops));
                if sh.items.len() != before {
                    dirty = true;
                    if k == f.active { active_changed = true; }
                }
            }
            if active_changed { f.sel.borrow_mut().clear(); }
            if dirty { changed.push(f.hwnd.get()); }
        }
    }
    *LISTED.lock().unwrap_or_else(|e| e.into_inner()) = desktops;
    invalidate_hwnds(&changed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_that_does_not_answer_removes_no_item() {
        let (mine, public) = (PathBuf::from(r"C:\Users\me\Desktop"), PathBuf::from(r"C:\Users\Public\Desktop"));
        let names = |n: &str| Some(std::collections::HashMap::from([(n.to_string(), false)]));
        let both = [(mine.clone(), names("a.lnk")), (public.clone(), names("game.lnk"))];
        assert!(still_there("A.lnk", &both) && !still_there("b", &both));
        assert!(still_there(r"C:\Users\Public\Desktop\Game.lnk", &both), "a public-desktop item is named by its path");
        assert!(!still_there(r"C:\Users\Public\Desktop\gone.lnk", &both));
        let silent = [(mine, names("a.lnk")), (public, None)];
        assert!(still_there("b", &silent) && still_there(r"C:\Users\Public\Desktop\gone.lnk", &silent));
        assert_eq!(listed_names(&std::env::temp_dir().join(format!("winrust-no-such-desktop-{}", std::process::id()))), None);
    }
}
