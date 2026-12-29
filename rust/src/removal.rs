//! «Удаление программ»: the list of installed programs, their uninstallers and what they leave behind. Also the recycle bin.
use crate::disk::{Res, compare_names};
use crate::programs::on_com_thread;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use windows::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::RegEnumValueW;
use windows::core::PWSTR;
use winreg::enums::*;
use winreg::{HKEY, RegKey};

const ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct App {
    name: String,
    vendor: String,
    version: String,
    user: bool,
    view32: bool,
    key: String,
    msi: bool,
    location: String,
    command: String,
}

/// `stamp` tells whether the object is still the one that was shown.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Remnant {
    path: String,
    registry_entry: bool,
    stamp: String,
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn uninstall_root(user: bool, view32: bool) -> std::io::Result<RegKey> {
    let hive: HKEY = if user { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE };
    RegKey::predef(hive).open_subkey_with_flags(ROOT, KEY_READ | if view32 { KEY_WOW64_32KEY } else { KEY_WOW64_64KEY })
}

fn installed() -> Vec<App> {
    let mut apps: Vec<App> = vec![];
    for (view32, user) in [(false, false), (false, true), (true, false), (true, true)] {
        let Ok(root) = uninstall_root(user, view32) else { continue };
        // A key deleted meanwhile answers every one of 2^32 indexes with an error.
        for id in root.enum_keys().take(1 << 16).flatten() {
            let Ok(key) = root.open_subkey(&id) else { continue };
            // Variables in the value stay unexpanded.
            let read = |name: &str| key.get_value::<String, _>(name).unwrap_or_default().trim().to_string();
            let set = |name: &str| key.get_value::<u32, _>(name).is_ok_and(|v| v == 1);
            let (name, command) = (read("DisplayName"), read("UninstallString"));
            if name.is_empty() || command.is_empty() || set("SystemComponent") || set("NoRemove") || !read("ParentKeyName").is_empty()
                || read("ReleaseType").contains("Update") {
                continue;
            }
            let msi = !user && set("WindowsInstaller") && is_guid(&id);
            let app = App { name, vendor: read("Publisher"), version: read("DisplayVersion"), user, view32, key: id, msi, location: read("InstallLocation"), command };
            if !apps.iter().any(|a| (a.user, &a.key, &a.name, &a.version) == (app.user, &app.key, &app.name, &app.version)) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_cached_key(|a| Sorted(a.name.encode_utf16().collect()));
    apps
}

#[derive(PartialEq, Eq)]
pub(crate) struct Sorted(pub(crate) Vec<u16>);
impl Ord for Sorted {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering { compare_names(&self.0, &other.0) }
}
impl PartialOrd for Sorted {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> { Some(self.cmp(other)) }
}

/// {xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}
fn is_guid(id: &str) -> bool {
    id.len() == 38 && id.bytes().enumerate().all(|(i, c)| match i {
        0 => c == b'{',
        37 => c == b'}',
        9 | 14 | 19 | 24 => c == b'-',
        _ => c.is_ascii_hexdigit(),
    })
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ExpandEnvironmentStringsW(from: *const u16, to: *mut u16, length: u32) -> u32;
    fn GetSystemDirectoryW(to: *mut u16, length: u32) -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub(crate) fn system_directory() -> String {
    let mut buffer = [0; 260];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), 260) } as usize;
    String::from_utf16_lossy(&buffer[..length.min(260)])
}

pub(crate) fn expand(text: &str) -> String {
    let mut buffer = vec![0; 32_768];
    let length = unsafe { ExpandEnvironmentStringsW(wide(text).as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    String::from_utf16_lossy(&buffer[..length.saturating_sub(1).min(buffer.len())])
}

/// The program and its arguments. Only a local executable that looks like an uninstaller: a registry command never reaches a shell.
fn wizard(app: &App) -> Option<(String, String)> {
    if app.msi {
        return is_guid(&app.key).then(|| (format!(r"{}\msiexec.exe", system_directory()), format!("/x {}", app.key)));
    }
    let command = expand(&app.command);
    let command = command.trim();
    if command.is_empty() || command.contains(char::is_control) {
        return None;
    }
    let (file, tail) = match command.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => command.split_at(command.to_ascii_lowercase().find(".exe")? + 4),
    };
    if !tail.is_empty() && !tail.starts_with(' ') {
        return None;
    }
    let arguments = tail.trim();
    let bytes = file.as_bytes();
    if bytes.len() < 7 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != br":\" || file[3..].contains(':') || !file.to_ascii_lowercase().ends_with(".exe")
        || !std::path::absolute(file).ok()?.to_str().is_some_and(|full| same(full, file)) {
        return None;
    }
    let name = Path::new(file).file_stem()?.to_str()?.to_lowercase();
    let known = name.starts_with("unins") || name.ends_with("uninstall")
        || ["helper", "setup", "setupme", "setupserialio", "officeclicktorun"].contains(&name.as_str())
        || ["update", "steam", "epicgameslaunchersetup"].contains(&name.as_str()) && arguments.to_lowercase().contains("uninstall");
    known.then(|| (file.to_string(), arguments.to_string()))
}

/// Handed to the worker of the normal user instead of a command.
fn identity(app: &App) -> Res<String> {
    Ok(hex(&Sha256::digest(serde_json::to_vec(app).map_err(text)?)))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn fixed_drive(path: &str) -> bool {
    const FIXED: u32 = 3;
    path.get(..3).is_some_and(|root| root.ends_with(r":\") && unsafe { GetDriveTypeW(wide(root).as_ptr()) } == FIXED)
}

const RESERVED: [&str; 27] = ["microsoft", "windows", "programs", "packages", "temp", "local", "roaming", "pulse", "classes", "policies", "clients",
    "common", "common files", "application data", "software", "google", "mozilla", "intel", "amd", "nvidia", "nvidia corporation", "drivers", "system",
    "documents", "cache", "data", "apps"];

/// A name distinctive enough to be looked for as a folder.
fn segment(s: &str) -> bool {
    (3..=100).contains(&s.encode_utf16().count()) && s == s.trim().trim_end_matches('.') && !s.contains(|c: char| c.is_control() || "~\"<>|:*?\\/".contains(c))
        && !RESERVED.contains(&s.to_lowercase().as_str()) && s.to_lowercase() != "vendor" && s.contains(char::is_alphabetic)
}

/// A folder on a local drive with no links on the way to it.
fn regular(path: &str) -> bool {
    fixed_drive(path) && Path::new(path).ancestors().all(|p| {
        fs::symlink_metadata(p).is_ok_and(|m| m.file_attributes() & DIRECTORY != 0 && m.file_attributes() & REPARSE_POINT == 0)
    })
}

fn remnants(app: &App, after: bool, folders: &Value) -> Res<Vec<Remnant>> {
    let apps = installed();
    if after {
        if registered(app) || apps.iter().any(|a| same(&a.name, &app.name)) {
            return Err("Программа ещё зарегистрирована. Дождитесь окончания удаления и повторите проверку.".into());
        }
    } else if !apps.contains(app) {
        return Err("Обновите список программ.".into());
    }
    leftovers(app, &apps, folders)
}

fn leftovers(app: &App, apps: &[App], folders: &Value) -> Res<Vec<Remnant>> {
    let mut found: Vec<Remnant> = vec![];
    let name = app.name.to_lowercase();
    if !segment(&app.name) || same(&app.name, &app.vendor)
        || apps.iter().any(|a| a != app && (a.name.to_lowercase().starts_with(&name) || same(&a.vendor, &app.name))) {
        return Ok(found);
    }
    let own = std::env::current_exe().map_err(text)?.to_string_lossy().to_lowercase();
    // Another program may live inside.
    let shared = |path: &str| apps.iter().filter(|a| *a != app).flat_map(|a| [&a.location, &a.command])
        .any(|place| (expand(place).to_lowercase() + r"\").contains(&format!(r"{}\", path.to_lowercase())));
    // A bare AppData name is insufficient evidence without a matching installation path.
    let location = Path::new(&app.location);
    let bare = location.is_absolute() && location.file_name().is_some_and(|f| same(&f.to_string_lossy(), &app.name));
    let below_vendor = segment(&app.vendor).then(|| format!(r"{}\{}", app.vendor, app.name));
    for relative in bare.then(|| app.name.clone()).iter().chain(&below_vendor) {
        for root in ["local", "roaming"].iter().filter_map(|folder| folders[*folder].as_str()) {
            let path = format!(r"{root}\{relative}");
            if regular(&path) && !own.starts_with(&format!(r"{}\", path.to_lowercase())) && !shared(&path) {
                let stamp = fs::symlink_metadata(&path).map_err(text)?.creation_time().to_string();
                found.push(Remnant { path, registry_entry: false, stamp });
            }
        }
    }
    // Only a product leaf under its publisher. Never remove vendor or machine-wide trees.
    if let Some(relative) = below_vendor && let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(r"Software\{relative}")) && key.enum_keys().next().is_none() {
        found.push(Remnant { path: format!(r"HKCU\Software\{relative}"), registry_entry: true, stamp: key_stamp(&key)? });
    }
    Ok(found)
}

fn registered(app: &App) -> bool {
    uninstall_root(app.user, app.view32).and_then(|root| root.open_subkey(&app.key)).is_ok()
}

/// Instead of enum_values of winreg: a name of 2048 characters or more makes it write past the end of its buffer.
pub(crate) fn value_names(key: &RegKey) -> std::io::Result<Vec<String>> {
    let (mut names, mut name) = (vec![], vec![0; 16_384]); // the longest name of Windows and its zero
    loop {
        let mut length = name.len() as u32;
        let key = windows::Win32::System::Registry::HKEY(key.raw_handle());
        match unsafe { RegEnumValueW(key, names.len() as u32, PWSTR(name.as_mut_ptr()), &mut length, None, None, None, None) } {
            ERROR_SUCCESS => names.push(String::from_utf16_lossy(&name[..length as usize])),
            ERROR_NO_MORE_ITEMS => return Ok(names),
            error => return Err(std::io::Error::from_raw_os_error(error.0 as i32)),
        }
    }
}

fn key_stamp(key: &RegKey) -> Res<String> {
    let read = |name: String| key.get_raw_value(&name).map(|value| (name, value));
    let mut values = value_names(key).and_then(|names| names.into_iter().map(read).collect::<Result<Vec<_>, _>>()).map_err(text)?;
    values.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash = Sha256::new();
    for (name, value) in values {
        for part in [name.as_bytes(), &[value.vtype as u8], &value.bytes] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
    }
    Ok(hex(&hash.finalize()))
}

/// Where copies of what is deleted from the registry and the task scheduler are kept.
pub(crate) fn backups(local: &str) -> Res<String> {
    let folder = format!(r"{local}\Pulse\RegistryBackups");
    if !Path::new(&folder).is_absolute() || fs::create_dir_all(&folder).is_err() || !regular(&folder) {
        return Err("Папка для копии недоступна.".into());
    }
    Ok(folder)
}

/// Returns the .reg file with the copy.
fn remove_key(item: &Remnant, folders: &Value) -> Res<String> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let key = item.path.strip_prefix(r"HKCU\").filter(|key| key.starts_with(r"Software\")).ok_or("Обновите список программ.")?;
    let folder = backups(folders["local"].as_str().unwrap_or_default())?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(text)?;
    let file = format!(r"{folder}\{}.reg", now.as_nanos());
    let saved = std::process::Command::new(format!(r"{}\reg.exe", system_directory())).args(["export", &item.path, &file]).creation_flags(NO_WINDOW).output();
    if !saved.is_ok_and(|done| done.status.success()) || !fs::metadata(&file).is_ok_and(|m| m.file_size() >= 64) {
        return Err("Не удалось сохранить ключ. Удаление отменено.".into());
    }
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let unchanged = user.open_subkey(key).is_ok_and(|k| k.enum_keys().next().is_none() && key_stamp(&k).is_ok_and(|stamp| stamp == item.stamp));
    if !unchanged {
        return Err("Ключ изменился. Повторите проверку.".into());
    }
    user.delete_subkey(key).map_err(text)?;
    Ok(file)
}

fn check_folder(item: &Remnant) -> Res<()> {
    if !regular(&item.path) || fs::symlink_metadata(&item.path).map_err(text)?.creation_time().to_string() != item.stamp {
        return Err("Папка изменилась.".into());
    }
    let mut pending = vec![Path::new(&item.path).to_path_buf()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).map_err(text)? {
            let entry = entry.map_err(text)?;
            let attributes = entry.metadata().map_err(text)?.file_attributes();
            if attributes & REPARSE_POINT != 0 {
                return Err("В папке есть ссылки. Очистка пропущена.".into());
            }
            if attributes & DIRECTORY != 0 {
                pending.push(entry.path());
            }
        }
    }
    Ok(())
}

#[repr(C)]
struct FileOperation {
    owner: isize,
    function: u32,
    from: *const u16,
    to: *const u16,
    flags: u16,
    aborted: i32,
    mappings: isize,
    title: *const u16,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHFileOperationW(operation: *mut FileOperation) -> i32;
    fn ShellExecuteW(owner: isize, verb: *const u16, file: *const u16, arguments: *const u16, folder: *const u16, show: i32) -> isize;
}

/// Moves one file or folder to the recycle bin. `owner` is the window the prompts of Windows belong to.
pub(crate) fn recycle(path: &str, owner: isize) -> Res<()> {
    if !fixed_drive(path) || path.encode_utf16().count() >= 260 || path.contains(['*', '?', '\0']) {
        return Err("Для этого пути корзина недоступна.".into());
    }
    let from: Vec<u16> = path.encode_utf16().chain([0, 0]).collect();
    let (code, aborted) = on_com_thread(move || {
        // FO_DELETE, FOF_ALLOWUNDO | FOF_WANTNUKEWARNING. The prompts of Windows stay on.
        let mut operation = FileOperation { owner, function: 3, from: from.as_ptr(), to: std::ptr::null(), flags: 0x4040, aborted: 0, mappings: 0, title: std::ptr::null() };
        (unsafe { SHFileOperationW(&mut operation) }, operation.aborted != 0)
    })?;
    match (aborted, code) {
        (true, _) => Err("cancelled".into()),
        (_, 0) => Ok(()),
        _ => Err(format!("Windows не удалось удалить объект (код {code}).")),
    }
}

/// Runs in the worker with the rights of a normal user. Returns the exit code for it.
fn start(wanted: &str) -> Res<i32> {
    const FILE_NOT_FOUND: i32 = 2;
    const SHOW_NORMAL: i32 = 1;
    let app = installed().into_iter().find(|app| identity(app).is_ok_and(|id| id == wanted)).ok_or("Список изменился. Обновите его.")?;
    let Some((file, arguments)) = wizard(&app).filter(|(file, _)| fixed_drive(file) && Path::new(file).is_file()) else { return Ok(FILE_NOT_FOUND) };
    on_com_thread(move || {
        let folder = &file[..file.rfind('\\').unwrap_or(0)];
        // Through the shell, so that Windows asks for elevation when the uninstaller needs it.
        let started = unsafe { ShellExecuteW(0, wide("open").as_ptr(), wide(&file).as_ptr(), wide(&arguments).as_ptr(), wide(folder).as_ptr(), SHOW_NORMAL) };
        if started > 32 { 0 } else { std::io::Error::last_os_error().raw_os_error().filter(|&code| code != 0).unwrap_or(started as i32) }
    })
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let app = || serde_json::from_value::<App>(m["app"].clone()).map_err(text);
    let item = || serde_json::from_value::<Remnant>(m["item"].clone()).map_err(text);
    let folders = &m["folders"];
    let work = || -> Res<Value> {
        Ok(match op {
            "appList" => installed().iter().map(|app| {
                let mut row = json!(app);
                row["direct"] = wizard(app).is_some().into();
                row
            }).collect::<Vec<_>>().into(),
            "appWizard" => wizard(&app()?).map_or(Value::Null, |(file, arguments)| json!({ "file": file, "arguments": arguments })),
            "appIdentity" => {
                let app = app()?;
                if !installed().contains(&app) {
                    return Err("Список изменился. Обновите его.".into());
                }
                identity(&app)?.into()
            }
            "appStart" => start(m["identity"].as_str().unwrap_or_default())?.into(),
            "appRegistered" => registered(&app()?).into(),
            "appFind" => json!(remnants(&app()?, m["after"] == true, folders)?),
            "appRemoveKey" => remove_key(&item()?, folders)?.into(),
            "appCheckFolder" => check_folder(&item()?)?.into(),
            _ => recycle(m["path"].as_str().unwrap_or_default(), m["owner"].as_i64().unwrap_or(0) as isize)?.into(),
        })
    };
    (op == "recycle" || op.starts_with("app")).then(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(command: &str) -> App {
        App { name: "Example".into(), vendor: "Example Vendor".into(), version: "1".into(), user: true, view32: false, key: "Example".into(),
            msi: false, location: "".into(), command: command.into() }
    }

    #[test]
    fn only_distinctive_names_are_looked_for() {
        assert!(segment("Example App"));
        for bad in ["Temp", "Microsoft", "Packages", "Pulse", "Vendor", "..", r"..\Other", "C:dir", "Apps.", "APP~1", "a/b"] {
            assert!(!segment(bad), "{bad}");
        }
    }

    #[test]
    fn only_local_uninstallers_run_directly() {
        let run = |command: &str| wizard(&example(command));
        assert_eq!(run(r#""C:\Program Files\Example\unins000.exe" /remove"#), Some((r"C:\Program Files\Example\unins000.exe".into(), "/remove".into())));
        assert_eq!(run(r"C:\My App\uninstall.exe"), Some((r"C:\My App\uninstall.exe".into(), "".into())));
        assert!(run(r"%SystemRoot%\uninstall.exe").is_some());
        for bad in ["cmd.exe /c setup.exe", r"\\server\share\setup.exe", r"C:\Windows\System32\rundll32.exe x", r"C:\bad\setup.exe.bat",
            r"C:\test\..\setup.exe", "uninstall.exe", r"C:\Steam\steam.exe", "\"C:\\a\\setup.exe", "", r"Я:\setup.exe"] {
            assert!(run(bad).is_none(), "{bad}");
        }
        let msi = App { msi: true, key: "{12345678-1234-1234-1234-1234567890AB}".into(), ..example("") };
        assert!(wizard(&msi).unwrap().0.to_lowercase().ends_with(r"\msiexec.exe"));
        assert!(wizard(&App { key: "{12345678-1234-1234-1234-1234567890AB} /i x".into(), ..msi }).is_none());
    }

    #[test]
    fn leftovers_are_saved_checked_and_removed() {
        let id = std::process::id();
        let root = std::env::temp_dir().join(format!("PulseRemovalTest-{id}"));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(&root).unwrap().to_str().unwrap().trim_start_matches(r"\\?\").to_string();
        let (vendor, name) = (format!("PulseTestVendor{id}"), "PulseTestApp".to_string());
        let app = App { name: name.clone(), vendor: vendor.clone(), ..example("") };
        let folders = json!({ "local": format!(r"{root}\local"), "roaming": format!(r"{root}\roaming") });
        let data = format!(r"{root}\roaming\{vendor}\{name}");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(format!(r"{root}\local\{name}")).unwrap(); // the name alone proves nothing
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let path = format!(r"Software\{vendor}\{name}");
        let (key, _) = user.create_subkey(&path).unwrap();
        key.set_value("Setting", &"one").unwrap();

        let found = leftovers(&app, &[], &folders).unwrap();
        assert_eq!(found.iter().map(|r| r.path.clone()).collect::<Vec<_>>(), [data.clone(), format!(r"HKCU\{path}")]);
        check_folder(&found[0]).unwrap();
        assert!(check_folder(&Remnant { stamp: "1".into(), ..found[0].clone() }).is_err());
        assert!(leftovers(&app, &[App { name: format!("{name} 2"), ..example("") }], &folders).unwrap().is_empty(), "shared with another program");
        for (location, command) in [(format!(r"{data}\editor"), ""), ("".into(), &*format!(r#""{}\editor\unins000.exe" /S"#, data.to_uppercase()))] {
            let guest = App { name: "Editor".into(), location, ..example(command) };
            assert_eq!(leftovers(&app, &[guest], &folders).unwrap().len(), 1, "another program lives inside: only the key is left over");
        }
        assert_eq!(leftovers(&app, &[App { name: "Editor".into(), location: format!("{data}2"), ..example("") }], &folders).unwrap().len(), 2);

        let long = "n".repeat(16_383);
        key.set_value(&long, &"x").unwrap();
        assert_eq!(value_names(&key).unwrap(), ["Setting", &long]);
        assert!(key_stamp(&key).unwrap() != found[1].stamp);
        key.delete_value(&long).unwrap();
        assert_eq!(key_stamp(&key).unwrap(), found[1].stamp);
        key.set_value("Setting", &"two").unwrap();
        assert!(remove_key(&found[1], &folders).is_err() && user.open_subkey(&path).is_ok(), "a changed key stays");
        let found = leftovers(&app, &[], &folders).unwrap();
        let copy = remove_key(&found[1], &folders).unwrap();
        assert!(user.open_subkey(&path).is_err() && fs::metadata(copy).unwrap().file_size() > 64);

        user.delete_subkey(format!(r"Software\{vendor}")).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}
