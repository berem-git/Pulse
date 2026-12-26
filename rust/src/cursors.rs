//! Mouse pointers of the user: a pack of look.json is unpacked next to Pulse and entered in HKCU. What was there before is kept for the way back.
use crate::disk::Res;
use crate::removal::system_directory;
use crate::updates::fetched;
use serde_json::{Map, Value, json};
use std::io::Seek;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::{fs, io};
use windows::Win32::UI::WindowsAndMessaging::{SPI_SETCURSORS, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SYSTEM_PARAMETERS_INFO_ACTION, SystemParametersInfoW};
use winreg::enums::{KEY_READ, KEY_WRITE, REG_EXPAND_SZ};
use winreg::types::ToRegValue;
use winreg::{RegKey, RegValue};

const KEY: &str = r"Control Panel\Cursors";
/// The pointers from before the first pack, as JSON: a name to its text, a number, or null when it was not set.
const JOURNAL: (&str, &str) = (r"Software\Pulse", "CursorsBefore");
/// The default value of the key names the scheme; with this in front it is one of Pulse.
const OURS: &str = "Pulse: ";
/// The size from before the first change, in pixels.
const SIZE_JOURNAL: &str = "CursorSizeBefore";
const SIZE: &str = "CursorBaseSize";
const SOURCE: &str = "Scheme Source"; // 1: a scheme of the user

/// The pointers of Windows and what the packs call their files.
const ROLES: [(&str, &[&str]); 17] = [
    ("Arrow", &["arrow", "normal", "pointer", "default", "normal-select"]),
    ("Help", &["help", "help-select"]),
    ("AppStarting", &["appstarting", "working", "work", "working-in-background"]),
    ("Wait", &["wait", "busy"]),
    ("Crosshair", &["crosshair", "precision", "cross", "precision-select"]),
    ("IBeam", &["text", "ibeam", "text-select"]),
    ("NWPen", &["nwpen", "handwriting"]),
    ("No", &["no", "unavailable", "unavailiable"]), // sic
    ("SizeNS", &["sizens", "vert", "vertical", "vertical-resize"]),
    ("SizeWE", &["sizewe", "horz", "horizontal", "horizontal-resize"]),
    ("SizeNWSE", &["sizenwse", "diagonal1", "dgn1", "dng1", "diagonal_1", "diagonal-resize-1"]),
    ("SizeNESW", &["sizenesw", "diagonal2", "dgn2", "dng2", "diagonal_2", "diagonal-resize-2"]),
    ("SizeAll", &["sizeall", "move"]),
    ("UpArrow", &["uparrow", "alternative", "alternate", "alt-select"]),
    ("Hand", &["hand", "link", "link-select"]),
    ("Pin", &["location", "pin"]),
    ("Person", &["person"]),
];

fn text(e: io::Error) -> String {
    e.to_string()
}

fn key(user: &RegKey) -> Res<RegKey> {
    user.open_subkey_with_flags(KEY, KEY_READ | KEY_WRITE).map_err(text)
}

fn scheme(user: &RegKey) -> String {
    user.open_subkey(KEY).and_then(|key| key.get_value("")).unwrap_or_default()
}

fn saved(user: &RegKey) -> Option<Map<String, Value>> {
    let text: String = user.open_subkey(JOURNAL.0).and_then(|key| key.get_value(JOURNAL.1)).ok()?;
    serde_json::from_str(&text).ok()
}

/// 1 to 15 like in the settings of Windows: 32 pixels and 16 more for every step.
fn size(user: &RegKey) -> u32 {
    let pixels: u32 = user.open_subkey(KEY).and_then(|key| key.get_value(SIZE)).unwrap_or(32);
    (pixels / 16).saturating_sub(1).clamp(1, 15)
}

fn saved_size(user: &RegKey) -> Option<u32> {
    user.open_subkey(JOURNAL.0).and_then(|key| key.get_value(SIZE_JOURNAL)).ok()
}

/// Both values that Windows itself writes.
fn write_size(user: &RegKey, size: u32) -> Res<()> {
    key(user)?.set_value(SIZE, &(16 * (size + 1))).map_err(text)?;
    user.create_subkey(r"Software\Microsoft\Accessibility").and_then(|(key, _)| key.set_value("CursorSize", &size)).map_err(text)
}

fn enter_size(user: &RegKey, new: u32) -> Res<()> {
    if !(1..=15).contains(&new) {
        return Err("Недопустимое значение.".into());
    }
    if saved_size(user).is_none() {
        user.create_subkey(JOURNAL.0).and_then(|(journal, _)| journal.set_value(SIZE_JOURNAL, &size(user))).map_err(text)?;
    }
    write_size(user, new)
}

/// The title of the pack that is on, "" for any other pointers, the size, and the name of what comes back: "" when only the size does.
pub fn state(user: &RegKey) -> Value {
    let now = scheme(user);
    let on = now.strip_prefix(OURS).unwrap_or_default();
    let before = saved(user).filter(|_| !on.is_empty()).map(|before| before[""].as_str().unwrap_or_default().to_string());
    json!({ "on": on, "size": size(user), "before": before.or_else(|| saved_size(user).map(|_| String::new())) })
}

fn write(key: &RegKey, name: &str, value: &Value) -> Res<()> {
    match (value.as_str(), value.as_u64()) {
        (Some(path), _) if name.is_empty() => key.set_value("", &path),
        (Some(path), _) => key.set_raw_value(name, &RegValue { vtype: REG_EXPAND_SZ, ..path.to_reg_value() }),
        (_, Some(n)) => key.set_value(name, &(n as u32)),
        _ => key.delete_value(name).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
    }.map_err(text)
}

/// Puts the pointers of `folder` in. The own ones of the user are kept once: a second pack does not take the place of them.
fn enter(user: &RegKey, title: &str, folder: &Path) -> Res<()> {
    let files: Vec<_> = fs::read_dir(folder).map_err(text)?.flatten().map(|file| file.path()).collect();
    let find = |names: &[&str]| files.iter().find(|file| {
        let part = |part: Option<&std::ffi::OsStr>| part.and_then(|part| part.to_str()).unwrap_or_default().to_lowercase();
        ["cur", "ani"].contains(&part(file.extension()).as_str()) && names.contains(&part(file.file_stem()).as_str())
    });
    let new: Vec<(&str, Value)> = ROLES.iter().map(|(role, names)| (*role, find(names).map(|file| file.to_string_lossy().into_owned()).into())).collect();
    if new.iter().take(15).any(|(_, file)| file.is_null()) {
        return Err("В наборе не хватает курсоров.".into()); // Pin and Person are newer, not every pack has them
    }
    let key = key(user)?;
    if !scheme(user).starts_with(OURS) || saved(user).is_none() {
        let mut before: Map<String, Value> = ROLES.iter().map(|(role, _)| *role).chain([""]).map(|name| (name.into(), key.get_value::<String, _>(name).ok().into())).collect();
        before.insert(SOURCE.into(), key.get_value::<u32, _>(SOURCE).ok().into());
        let (journal, _) = user.create_subkey(JOURNAL.0).map_err(text)?;
        journal.set_value(JOURNAL.1, &Value::from(before).to_string()).map_err(text)?;
    }
    for (role, file) in &new {
        write(&key, role, file)?;
    }
    write(&key, SOURCE, &json!(1))?;
    write(&key, "", &json!(format!("{OURS}{title}")))
}

fn back(user: &RegKey) -> Res<()> {
    let (before, size) = (saved(user).filter(|_| scheme(user).starts_with(OURS)), saved_size(user));
    if before.is_none() && size.is_none() {
        return Err("Прежние курсоры не сохранены.".into());
    }
    let forget = |name| user.open_subkey_with_flags(JOURNAL.0, KEY_WRITE).and_then(|key| key.delete_value(name)).map_err(text);
    if let Some(before) = before {
        let key = key(user)?;
        before.iter().try_for_each(|(name, value)| write(&key, name, value))?;
        forget(JOURNAL.1)?;
    }
    if let Some(size) = size {
        write_size(user, size)?;
        forget(SIZE_JOURNAL)?;
    }
    Ok(())
}

/// Windows reads the pointers and their size again.
fn show(user: &RegKey) -> Res<()> {
    /// Not in the documentation; the settings of Windows use it. The size goes in place of the pointer.
    const SET_BASE_SIZE: SYSTEM_PARAMETERS_INFO_ACTION = SYSTEM_PARAMETERS_INFO_ACTION(0x2029);
    let pixels = 16 * (size(user) + 1);
    unsafe {
        SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_SENDCHANGE)
            .and_then(|()| SystemParametersInfoW(SET_BASE_SIZE, 0, Some(pixels as usize as _), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE))
    }.map_err(|e| e.message())
}

/// The pack in its own folder, downloaded once.
/// shortcut: codeload.github.com packs a repository on demand; if GitHub ever packs it differently the checksum stops the pack, take a new one then.
fn unpacked(entry: &Value, folder: &Path) -> Res<std::path::PathBuf> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let word = |name: &str| entry[name].as_str().unwrap_or_default();
    let home = folder.join("cursors").join(word("id"));
    if home.is_dir() {
        return Ok(home);
    }
    let new = home.with_extension("new"); // the folder gets its name when everything is in it
    fetched(word("title"), word("url"), word("sha256"), folder, |_, mut archive| {
        let _ = fs::remove_dir_all(&new);
        fs::create_dir_all(&new).map_err(text)?;
        archive.rewind().map_err(text)?;
        // As a file, not through a pipe: from a pipe tar.exe loses some of the files without an error.
        let depth = word("folder").split('/').count().to_string();
        let done = Command::new(format!(r"{}\tar.exe", system_directory())).args(["-xf", "-", "--strip-components", &depth, &format!("{}/*", word("folder"))])
            .stdin(archive).current_dir(&new).creation_flags(CREATE_NO_WINDOW).output().map_err(text)?;
        if !done.status.success() {
            return Err("Набор курсоров не распаковался.".into());
        }
        fs::rename(&new, &home).map_err(text)
    })?;
    Ok(home)
}

pub fn set(user: &RegKey, entry: &Value, folder: &Path) -> Res<()> {
    let home = unpacked(entry, folder)?;
    enter(user, entry["title"].as_str().unwrap_or_default(), &home)?;
    show(user)
}

pub fn resize(user: &RegKey, size: &Value) -> Res<()> {
    enter_size(user, size.as_u64().and_then(|size| size.try_into().ok()).unwrap_or_default())?;
    show(user)
}

pub fn restore(user: &RegKey) -> Res<()> {
    back(user)?;
    show(user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::HKEY_CURRENT_USER;

    #[test]
    fn own_pointers_come_back() {
        let hive = RegKey::predef(HKEY_CURRENT_USER);
        let root = format!(r"Software\PulseTest-cursors-{}", std::process::id());
        let (user, _) = hive.create_subkey(&root).unwrap();
        let (key, _) = user.create_subkey(KEY).unwrap();
        let own = |name: &str| format!(r"%SYSTEMROOT%\Cursors\Мои\{name}.cur");
        for (role, _) in &ROLES[..16] {
            write(&key, role, &own(role).into()).unwrap(); // no Person
        }
        write(&key, "", &json!("Мои")).unwrap();
        write(&key, SOURCE, &json!(2)).unwrap();
        write(&key, SIZE, &json!(48)).unwrap();
        let folder = std::env::temp_dir().join(format!("pulse-cursors-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        assert!(enter(&user, "macOS", &folder).is_err() && saved(&user).is_none(), "an incomplete pack changes nothing");
        for (_, names) in &ROLES[..15] {
            fs::write(folder.join(format!("{}.cur", names[names.len() - 1])), "").unwrap();
        }
        assert_eq!(state(&user), json!({ "on": "", "size": 2, "before": null }));
        for title in ["macOS", "Bibata"] {
            enter(&user, title, &folder).unwrap();
            assert_eq!(state(&user), json!({ "on": title, "size": 2, "before": "Мои" }));
            assert!(key.get_value::<String, _>("Arrow").unwrap().ends_with("normal-select.cur") && key.get_value::<String, _>("Pin").is_err());
        }
        back(&user).unwrap();
        for (role, _) in &ROLES[..16] {
            assert_eq!(key.get_value::<String, _>(role).unwrap(), own(role));
            assert_eq!(key.get_raw_value(role).unwrap().vtype, REG_EXPAND_SZ);
        }
        assert!(key.get_value::<String, _>("Person").is_err() && key.get_value::<u32, _>(SOURCE).unwrap() == 2);
        assert_eq!(state(&user), json!({ "on": "", "size": 2, "before": null }));
        assert!(back(&user).is_err(), "nothing to bring back twice");
        assert!(enter_size(&user, 0).is_err() && enter_size(&user, 16).is_err());
        for size in [15, 5] {
            enter_size(&user, size).unwrap();
            assert_eq!(state(&user), json!({ "on": "", "size": size, "before": "" }));
        }
        enter(&user, "macOS", &folder).unwrap();
        back(&user).unwrap();
        assert_eq!((state(&user), key.get_value::<u32, _>(SIZE).unwrap()), (json!({ "on": "", "size": 2, "before": null }), 48));
        assert_eq!(key.get_value::<String, _>("Arrow").unwrap(), own("Arrow"));
        fs::remove_dir_all(&folder).unwrap();
        hive.delete_subkey_all(&root).unwrap();
    }

    /// Every pack of look.json: its checksum, and that no pointer is missing. The pointers of this PC stay.
    #[test]
    #[ignore = "downloads all packs from GitHub"]
    fn packs_are_whole() {
        use rayon::prelude::*;
        let folder = std::env::temp_dir().join(format!("pulse-packs-{}", std::process::id()));
        let catalog: Value = serde_json::from_str(include_str!("look.json")).unwrap();
        let errors: Vec<String> = catalog["cursors"].as_array().unwrap().par_iter().filter_map(|entry| {
            let own = folder.join(entry["id"].as_str().unwrap()); // fetched() has one name for its file
            fs::create_dir_all(&own).unwrap();
            let home = match unpacked(entry, &own) { Ok(home) => home, Err(e) => return Some(format!("{}: {e}", entry["id"])) };
            let hive = RegKey::predef(HKEY_CURRENT_USER);
            let root = format!(r"Software\PulseTest-pack-{}-{}", entry["id"].as_str().unwrap(), std::process::id());
            let (user, _) = hive.create_subkey(&root).unwrap();
            user.create_subkey(KEY).unwrap();
            let done = enter(&user, "x", &home);
            hive.delete_subkey_all(&root).unwrap();
            done.err().map(|e| format!("{}: {e}", entry["id"]))
        }).collect();
        fs::remove_dir_all(&folder).unwrap();
        assert!(errors.is_empty(), "{errors:#?}");
    }
}
