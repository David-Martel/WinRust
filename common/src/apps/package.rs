//! The Store app a packaged program belongs to, by the program's path. Its exe often carries no picture (WhatsApp.Root.exe):
//! the logo is in the package, and the shell draws it for the app id.
use quick_xml::{Reader, XmlVersion, events::{BytesStart, Event}};
use std::path::Path;

/// `...\WindowsApps\Name_Version_Arch_Resource_Publisher\rest` as (package folder, family `Name_Publisher`, `rest`).
fn split(exe: &str) -> Option<(&str, String, &str)> {
    const APPS: &str = r"\windowsapps\";
    let start = exe.to_ascii_lowercase().find(APPS)? + APPS.len(); // ASCII lower case keeps the byte positions
    let (full, rest) = exe[start..].split_once('\\')?;
    let [name, _, _, _, publisher] = full.split('_').collect::<Vec<_>>()[..] else { return None };
    Some((&exe[..start + full.len()], format!("{name}_{publisher}"), rest))
}

fn attribute(tag: &BytesStart, name: &[u8]) -> Option<String> {
    let a = tag.attributes().flatten().find(|a| a.key.local_name().as_ref() == name)?;
    Some(a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned())
}

/// The app of a manifest that starts `rest` (a path inside the package), else its first app: a helper program shows the
/// logo of the package it came with.
fn app_of(xml: &str, rest: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut first = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag) | Event::Empty(tag)) if tag.local_name().as_ref() == b"Application" => {
                let Some(id) = attribute(&tag, b"Id").filter(|id| !id.trim().is_empty()) else { continue };
                if attribute(&tag, b"Executable").is_some_and(|e| e.replace('/', "\\").eq_ignore_ascii_case(rest)) {
                    return Some(id);
                }
                first.get_or_insert(id);
            }
            Ok(Event::Eof) | Err(_) => return first,
            _ => {}
        }
    }
}

/// The id (`family!app`) of the Store app that `exe` belongs to. None for a program outside the WindowsApps folder.
pub fn id_of_exe(exe: &str) -> Option<String> {
    let (folder, family, rest) = split(exe)?;
    let xml = std::fs::read_to_string(Path::new(folder).join("AppxManifest.xml")).ok()?;
    Some(format!("{family}!{}", app_of(&xml, rest)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packaged_path_gives_its_folder_family_and_rest() {
        let exe = r"C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2649.103.0_x64__cv1g1gvanyjgm\WhatsApp.Root.exe";
        let (folder, family, rest) = split(exe).unwrap();
        assert_eq!(folder, r"C:\Program Files\WindowsApps\5319275A.WhatsAppDesktop_2.2649.103.0_x64__cv1g1gvanyjgm");
        assert_eq!((family.as_str(), rest), ("5319275A.WhatsAppDesktop_cv1g1gvanyjgm", "WhatsApp.Root.exe"));
        // a letter whose lower case has another length stands before the folder
        assert_eq!(split(r"D:\İ\WINDOWSAPPS\A.B_1_x64__p\sub\c.exe").unwrap().2, r"sub\c.exe");
        for other in [r"C:\Windows\notepad.exe", r"C:\Program Files\WindowsApps\tool.exe", r"C:\Program Files\WindowsApps\Odd\tool.exe", ""] {
            assert!(split(other).is_none(), "{other}");
        }
    }

    // Several apps of one package, as OpenAI.Codex declares them: the program picks its own, a helper gets the main one.
    #[test]
    fn the_program_picks_its_app_and_a_helper_the_first() {
        let xml = r#"<Package><Applications>
            <Application Id="App" Executable="app/Main.exe" EntryPoint="Windows.FullTrustApplication"><uap:VisualElements/></Application>
            <Application Id="Host" Executable="app\tools\host.exe"/></Applications></Package>"#;
        assert_eq!(app_of(xml, r"app\main.exe").as_deref(), Some("App"));
        assert_eq!(app_of(xml, r"app\tools\HOST.exe").as_deref(), Some("Host"));
        assert_eq!(app_of(xml, r"app\crash\reporter.exe").as_deref(), Some("App"));
        assert_eq!(app_of("<Package><Applications/></Package>", "a.exe"), None);
        assert_eq!(app_of("", "a.exe"), None);
    }
}
