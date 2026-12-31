//! Where a fence item's file is. An item holds a name only, and the user's and the public desktop may each have a file of
//! that name: a path that is used, to open or delete, is one a disk or a listing showed, never a guess.

use super::*;
use std::collections::HashMap;

/// The names in a desktop folder, in lower case, each with "it is a folder". None: the folder could not be listed.
pub(super) type Names = Option<HashMap<String, bool>>;

/// What each desktop folder held when it was last listed (`prune.rs`, on a worker for a share or slow drive).
pub(super) static LISTED: Mutex<Vec<(PathBuf, Names)>> = Mutex::new(Vec::new());

#[cfg(test)]
thread_local! { static TEST_DESKTOPS: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) }; }

/// The user's desktop folder, then the public one.
fn desktops() -> Vec<PathBuf> {
    #[cfg(test)]
    {
        let test = TEST_DESKTOPS.with_borrow(Clone::clone);
        if !test.is_empty() { return test; }
    }
    sh::desktop_dirs()
}

/// The path of an item and, where it is known without asking a share or slow drive, whether it is a folder. None: which
/// file it is is not known, because a desktop folder that would tell has not answered.
pub(super) fn locate(sheet: &Sheet, name: &str) -> Option<(PathBuf, Option<bool>)> {
    let slow = |p: &Path| winrust_common::location::of(p).slow();
    if let Some(d) = sheet.dir() { return Some((d.join(name), slow(d).then(|| sheet.mirror.dirs.contains(name)))); }
    if Path::new(name).is_absolute() { return Some((name.into(), None)); }
    let listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let dirs = desktops();
    for d in &dirs {
        let path = d.join(name);
        if slow(d) {
            let names = listed.iter().find(|l| l.0 == *d)?.1.as_ref()?;
            if let Some(&dir) = names.get(&name.to_lowercase()) { return Some((path, Some(dir))); }
        } else if path.try_exists().ok()? {
            return Some((path, None));
        }
    }
    // no desktop has it (gone, not yet pruned): the user's path, which fails when used; not if one was only known from a list
    if dirs.iter().any(|d| slow(d)) { return None; }
    dirs.first().map(|d| (d.join(name), None))
}

pub(crate) fn item_path(sheet: &Sheet, name: &str) -> Option<PathBuf> { locate(sheet, name).map(|l| l.0) }

pub(super) fn say_unknown(h: HWND) {
    warn(h, t!("Папка рабочего стола не ответила, поэтому неизвестно, какой это файл. Ничего не сделано.",
        "The desktop folder has not answered, so which file this is is not known. Nothing was done.",
        ar: "لم يستجب مجلد سطح المكتب، لذا لا يُعرف أي ملف هذا. لم يتم فعل أي شيء.",
        ja: "デスクトップ フォルダーが応答しないため、どのファイルか分かりません。何も実行していません。",
        pt: "A pasta da área de trabalho não respondeu, por isso não se sabe qual é o arquivo. Nada foi feito.",
        zh: "桌面文件夹没有响应，无法确定是哪个文件。未执行任何操作。",
        cs: "Složka plochy neodpověděla, takže není známo, o který soubor jde. Nic se neprovedlo.",
        es: "La carpeta del escritorio no respondió, así que no se sabe qué archivo es. No se hizo nada.",
        de: "Der Desktopordner hat nicht geantwortet, daher ist unbekannt, welche Datei das ist. Es wurde nichts getan.",
        fr: "Le dossier du Bureau n’a pas répondu : on ne sait pas de quel fichier il s’agit. Rien n’a été fait.",
        tr: "Masaüstü klasörü yanıt vermedi, bu yüzden hangi dosya olduğu bilinmiyor. Hiçbir şey yapılmadı.",
        tw: "桌面資料夾沒有回應，無法確定是哪個檔案。未執行任何動作。",
        ko: "바탕 화면 폴더가 응답하지 않아 어떤 파일인지 알 수 없습니다. 아무 작업도 하지 않았습니다.",
        uk: "Тека робочого стола не відповіла, тому невідомо, який це файл. Нічого не зроблено.",
        pl: "Folder pulpitu nie odpowiedział, więc nie wiadomo, który to plik. Nic nie zrobiono."));
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::sheet_menu::selected_item_paths;

    /// The user's desktop is on a share and the public one has a file of the same name: the share was not asked, and the
    /// public file was painted, opened and deleted in its stead.
    #[test]
    fn an_item_of_a_slow_desktop_is_never_taken_from_the_other_one() {
        let _alone = FENCES_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let public = std::env::temp_dir().join(format!("winrust-place-{}", std::process::id()));
        fs::create_dir_all(&public).unwrap();
        fs::write(public.join("A.txt"), "").unwrap();
        let user = PathBuf::from(r"\\winrust.invalid\desktop"); // slow by its name; nothing here asks it
        TEST_DESKTOPS.set(vec![user.clone(), public.clone()]);
        let mut sheet = Sheet::new("items");
        sheet.items = vec!["A.txt".into()];
        *FENCES.lock().unwrap() = vec![Fence { sheets: vec![sheet], active: 0, x: 0, y: 0, w: 300, h: 260, hwnd: std::cell::Cell::new(0), sel: Default::default() }];
        // what is painted, what opening acts on, what the menu (delete) acts on
        let look = || {
            let painted = item_path(&FENCES.lock().unwrap()[0].sheets[0], "A.txt");
            (painted, open_targets(0, &[0]), selected_item_paths(0, &[0]).map(|s| s.0))
        };
        let shows = |dir: &Path| (Some(dir.join("A.txt")), Some(vec![(dir.join("A.txt"), false)]), Some(vec![dir.join("A.txt")]));
        let listed = |names: Names| *LISTED.lock().unwrap() = vec![(user.clone(), names)];
        LISTED.lock().unwrap().clear();
        assert_eq!(look(), (None, None, None), "not listed yet");
        listed(Some(HashMap::from([("a.txt".into(), false)])));
        assert_eq!(look(), shows(&user), "the user's desktop has it");
        listed(Some(HashMap::new()));
        assert_eq!(look(), shows(&public), "only the public desktop has it");
        listed(None);
        assert_eq!(look(), (None, None, None), "it could not be listed");
        // the listing that prunes is the one that is kept
        prune::prune(std::slice::from_ref(&public));
        let kept = LISTED.lock().unwrap().clone();
        assert_eq!(kept, [(public.clone(), Some(HashMap::from([("a.txt".into(), false)])))]);
        FENCES.lock().unwrap().clear();
        LISTED.lock().unwrap().clear();
        TEST_DESKTOPS.set(Vec::new());
        let _ = fs::remove_dir_all(&public);
    }
}
