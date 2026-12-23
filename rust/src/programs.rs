//! «Программы»: finds what can be launched (Steam, game folders, shortcuts, App Paths, open windows) and reads the icons.
use crate::disk::Res;
use crate::removal::{Sorted, expand, same};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_ContainerFormatPng, IWICImagingFactory, WICBitmapEncoderNoCache};
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};
use windows::Win32::UI::Shell::{IShellLinkW, SHCreateMemStream, SHDefExtractIconW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, HICON, IsWindowVisible};
use windows::core::{HSTRING, Interface, Owned};
use winreg::RegKey;
use winreg::enums::*;

const HIDDEN: u32 = 0x2;
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    path: String,
    running: bool,
    game: bool,
}

/// Runs `work` in an apartment of its own: the calling thread belongs to a pool or to the window.
pub(crate) fn on_com_thread<T: Send>(work: impl FnOnce() -> T + Send) -> Res<T> {
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let ready = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = work();
            if ready {
                unsafe { CoUninitialize() };
            }
            result
        }).join().map_err(|_| "внутренняя ошибка pulse_core".into())
    })
}

pub(crate) fn is_exe(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".exe")
}

pub(crate) fn is_file(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & DIRECTORY == 0)
}

/// Windows takes //server/share for \\server\share too. A server that does not answer holds the search up for 20 seconds.
fn remote(path: &str) -> bool {
    path.replace('/', r"\").starts_with(r"\\")
}

fn stem(path: &str) -> &str {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// Paths and sizes of the visible files (or folders) directly in `root`, links aside. Empty when it cannot be read.
fn list(root: impl AsRef<Path>, folders: bool) -> Vec<(String, u64)> {
    let Ok(entries) = fs::read_dir(root) else { return vec![] };
    entries.map_while(Result::ok).filter_map(|entry| {
        let m = entry.metadata().ok()?;
        let wanted = m.file_attributes() & (REPARSE_POINT | HIDDEN) == 0 && (m.file_attributes() & DIRECTORY != 0) == folders;
        Some((entry.path().into_os_string().into_string().ok().filter(|_| wanted)?, m.file_size()))
    }).collect()
}

/// Just the scalar fields used by libraryfolders.vdf and appmanifest_*.acf.
fn fields(file: impl AsRef<Path>) -> Vec<(String, String)> {
    let data = fs::read(file).unwrap_or_default();
    String::from_utf8_lossy(&data).lines().filter_map(|line| {
        let parts: Vec<_> = line.split('"').collect();
        (parts.len() >= 5).then(|| (parts[1].to_lowercase(), parts[3].replace(r"\\", r"\")))
    }).collect()
}

/// Only the known binary folders and Unreal projects are looked into, never asset trees.
fn executables(root: &Path) -> Vec<(String, u64)> {
    const KNOWN: [&str; 10] = ["Game", "Content", "bin", r"bin\x64", r"bin\win64", r"game\bin\win64", r"Binaries\Win64", r"Binaries\Win32", "x64", "Win64"];
    let mut folders = vec![root.to_path_buf()];
    folders.extend(KNOWN.map(|sub| root.join(sub)));
    folders.extend(list(root, true).into_iter().map(|(path, _)| PathBuf::from(path))
        .filter(|path| path.file_name().is_some_and(|name| !name.eq_ignore_ascii_case("Engine"))).map(|path| path.join(r"Binaries\Win64")));
    folders.iter().flat_map(|folder| list(folder, false)).filter(|(path, _)| is_exe(path)).collect()
}

fn game_file(root: &str, title: &str) -> Option<String> {
    const TOOLS: [&str; 12] = ["unins", "setup", "install", "crash", "vconsole", "vc_redist", "vcredist", "dxsetup", "unitycrash", "update", "cleanup",
        "easyanticheat"];
    const HELPERS: [&str; 5] = ["reporter", "helper", "protocolselector", "legacy_app", "prelauncher"];
    let letters = |name: &str| name.to_lowercase().chars().filter(|c| c.is_ascii_digit() || c.is_alphabetic() && !c.is_numeric()).collect::<String>();
    let key = letters(title);
    executables(Path::new(root)).into_iter().filter_map(|(path, size)| {
        let name = stem(&path).to_lowercase();
        if TOOLS.iter().any(|t| name.starts_with(t)) || HELPERS.iter().any(|h| name.contains(h)) {
            return None;
        }
        let score = if letters(&name) == key { 3 } else if name.ends_with("-shipping") { 2 } else { 1 };
        Some((Reverse((score, size)), path))
    }).min_by_key(|(order, _)| *order).map(|(_, path)| path)
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn K32EnumProcessModulesEx(process: isize, modules: *mut isize, size: u32, needed: *mut u32, filter: u32) -> i32;
    fn K32GetModuleFileNameExW(process: isize, module: isize, name: *mut u16, length: u32) -> u32;
}

fn fixed_drives() -> Vec<String> {
    const FIXED: u32 = 3;
    let present = unsafe { GetLogicalDrives() };
    ('A'..='Z').enumerate().filter(|(i, _)| present >> i & 1 != 0).map(|(_, letter)| format!(r"{letter}:\"))
        .filter(|root| unsafe { GetDriveTypeW(HSTRING::from(root).as_ptr()) } == FIXED && Path::new(root).is_dir()).collect()
}

/// Titles and programs of the installed games.
fn games() -> Vec<(String, String)> {
    let mut libraries: Vec<PathBuf> = vec![];
    let mut add = |path: PathBuf| if !libraries.iter().any(|l| same(&l.to_string_lossy(), &path.to_string_lossy())) { libraries.push(path) };
    let steam = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam").and_then(|key| key.get_value::<String, _>("SteamPath"));
    if let Some(steam) = steam.ok().filter(|path| !remote(path)).and_then(|path| std::path::absolute(path).ok()) {
        let known = fields(steam.join(r"steamapps\libraryfolders.vdf"));
        add(steam);
        for (_, path) in known.into_iter().filter(|(key, path)| key == "path" && Path::new(path).is_absolute() && !remote(path)) {
            add(path.into());
        }
    }
    let mut roots: Vec<(String, String)> = vec![];
    for drive in fixed_drives() {
        add(Path::new(&drive).join("SteamLibrary"));
        for folder in ["Games", "Игры", "XboxGames", "GOG Games", r"Program Files\Epic Games"] {
            roots.extend(list(Path::new(&drive).join(folder), true).into_iter().map(|(root, _)| {
                let title = root.rsplit('\\').next().unwrap_or_default().to_string();
                (root, title)
            }));
        }
    }
    for library in libraries {
        let apps = library.join("steamapps");
        for (file, _) in list(&apps, false) {
            let name = file.rsplit('\\').next().unwrap_or_default().to_lowercase();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let fields = fields(&file);
            let field = |key: &str| fields.iter().find(|f| f.0 == key).map(|f| f.1.clone()).unwrap_or_default();
            let (title, folder) = (field("name"), field("installdir"));
            // The folder must be a bare name: a manifest never leads out of the library.
            if title.trim().is_empty() || folder.trim().is_empty() || Path::new(&folder).file_name() != Some(folder.as_ref())
                || ["SteamVR", "Steamworks Shared"].contains(&folder.as_str()) {
                continue;
            }
            let root = apps.join("common").join(folder).to_string_lossy().into_owned();
            match roots.iter_mut().find(|r| same(&r.0, &root)) {
                Some(known) => known.1 = title,
                None => roots.push((root, title)),
            }
        }
    }
    roots.into_par_iter().filter_map(|(root, title)| game_file(&root, &title).map(|exe| (title, exe))).collect()
}

/// The shortcuts of a folder: of its own first, then of the folders below it.
fn shortcuts(root: &str, below: bool) -> Vec<String> {
    let (mut found, mut folders, mut next) = (vec![], vec![root.to_string()], 0);
    while next < folders.len() {
        found.extend(list(&folders[next], false).into_iter().map(|f| f.0).filter(|f| f.to_ascii_lowercase().ends_with(".lnk")));
        if below {
            let inner = list(&folders[next], true);
            folders.extend(inner.into_iter().map(|f| f.0));
        }
        next += 1;
    }
    found
}

/// Where a shortcut without arguments leads.
fn target(shortcut: &str) -> windows::core::Result<Option<String>> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?.Load(&HSTRING::from(shortcut), STGM_READ)?;
        let mut buffer = vec![0; 32_768];
        link.GetArguments(&mut buffer)?;
        if !until_zero(&buffer).trim().is_empty() {
            return Ok(None);
        }
        buffer[0] = 0;
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)?;
        Ok(Some(until_zero(&buffer)))
    }
}

fn until_zero(text: &[u16]) -> String {
    String::from_utf16_lossy(text.split(|&c| c == 0).next().unwrap_or_default())
}

/// The processes with a window of their own.
fn windowed() -> BTreeSet<u32> {
    unsafe extern "system" fn note(window: HWND, pids: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).is_err() {
                let mut pid = 0;
                GetWindowThreadProcessId(window, Some(&mut pid));
                (*(pids.0 as *mut BTreeSet<u32>)).insert(pid);
            }
        }
        TRUE
    }
    let mut pids = BTreeSet::new();
    let _ = unsafe { EnumWindows(Some(note), LPARAM(&raw mut pids as isize)) };
    pids.remove(&std::process::id());
    pids
}

fn program_of(pid: u32) -> Option<String> {
    const ALL_MODULES: u32 = 3;
    let mut name = vec![0; 32_768];
    let length = unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?);
        // The first module is the program itself.
        let mut module = 0;
        if K32EnumProcessModulesEx(process.0 as isize, &mut module, size_of::<isize>() as u32, &mut 0, ALL_MODULES) == 0 {
            return None;
        }
        K32GetModuleFileNameExW(process.0 as isize, module, name.as_mut_ptr(), name.len() as u32)
    };
    (length > 0).then(|| String::from_utf16_lossy(&name[..length as usize]))
}

#[derive(Default)]
struct Catalog {
    entries: Vec<Entry>,
    places: HashMap<String, usize>,
}

impl Catalog {
    fn add(&mut self, target: &str, label: Option<&str>, running: bool) {
        let path = expand(target.trim().trim_matches('"'));
        if !is_exe(&path) || !Path::new(&path).is_absolute() || remote(&path) || !is_file(&path) {
            return;
        }
        let file = stem(&path);
        if file.to_lowercase().starts_with("unins") || same(file, "Pulse") {
            return;
        }
        match self.places.get(&path.to_lowercase()) {
            Some(&known) => self.entries[known].running |= running,
            None => self.put(Entry { name: label.unwrap_or(file).to_string(), path, running, game: false }),
        }
    }

    fn put(&mut self, entry: Entry) {
        let place = *self.places.entry(entry.path.to_lowercase()).or_insert(self.entries.len());
        if place < self.entries.len() { self.entries[place] = entry } else { self.entries.push(entry) }
    }
}

/// One snapshot on opening the section. No background indexing or drive scan.
fn find(menus: &[&str], desktops: &[&str]) -> Vec<Entry> {
    let mut found = Catalog::default();
    let files: Vec<String> = menus.iter().flat_map(|root| shortcuts(root, true)).chain(desktops.iter().flat_map(|root| shortcuts(root, false))).collect();
    let (games, targets) = rayon::join(games, || {
        // Each part in an apartment of its own; a broken shortcut is passed over.
        let part = files.len().div_ceil(8).max(1);
        files.par_chunks(part).map(|part| on_com_thread(|| part.iter().map(|f| target(f).ok().flatten()).collect::<Vec<_>>()).unwrap_or_default())
            .collect::<Vec<_>>()
    });
    for (name, path) in games {
        found.put(Entry { name, path, running: false, game: true });
    }
    for (file, target) in files.iter().zip(targets.into_iter().flatten()) {
        found.add(&target.unwrap_or_default(), Some(stem(file)), false);
    }
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(apps) = RegKey::predef(hive).open_subkey(r"Software\Microsoft\Windows\CurrentVersion\App Paths") else { continue };
        for name in apps.enum_keys().map_while(Result::ok) {
            found.add(&apps.open_subkey(name).and_then(|key| key.get_value::<String, _>("")).unwrap_or_default(), None, false);
        }
    }
    for path in windowed().into_iter().filter_map(program_of) {
        found.add(&path, None, true);
    }
    found.entries.sort_by_cached_key(|e| Sorted(e.name.encode_utf16().collect()));
    found.entries
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ExtractAssociatedIconW(instance: isize, path: *mut u16, index: *mut u16) -> isize;
}

fn icon(path: &str) -> Option<HICON> {
    const SIZE: u32 = 32;
    let mut icon = HICON::default();
    unsafe { SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut icon), None, SIZE << 16 | SIZE) }.ok().ok()?;
    if icon.is_invalid() {
        // The function may write another path into the buffer.
        let mut buffer = [0; 260];
        for (to, from) in buffer[..259].iter_mut().zip(path.encode_utf16()) {
            *to = from;
        }
        icon = HICON(unsafe { ExtractAssociatedIconW(0, buffer.as_mut_ptr(), &mut 0) } as _);
    }
    (!icon.is_invalid()).then_some(icon)
}

fn png(icon: HICON) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(None).ok_or_else(windows::core::Error::from_win32)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::from_win32)?;
        frame.Initialize(None)?;
        frame.WriteSource(&factory.CreateBitmapFromHICON(icon)?, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut length = 0;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut length))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut data = vec![0; length as usize];
        stream.Read(data.as_mut_ptr() as _, data.len() as u32, None).ok()?;
        Ok(data)
    }
}

pub(crate) fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3).flat_map(|part| {
        let bits = part.iter().fold(0, |bits, &b| bits << 8 | b as usize) << (8 * (3 - part.len()));
        (0..4).map(move |i| if i <= part.len() { DIGITS[bits >> (18 - 6 * i) & 63] as char } else { '=' })
    }).collect()
}

/// The icon as a data: address of a PNG picture.
fn picture(path: &str) -> Option<String> {
    if remote(path) || !is_file(path) {
        return None;
    }
    let data = on_com_thread(|| {
        let icon = unsafe { Owned::new(icon(path)?) };
        png(*icon).ok()
    }).ok()??;
    Some(format!("data:image/png;base64,{}", base64(&data)))
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let paths = |key: &str| m[key].as_array().map_or(vec![], |list| list.iter().filter_map(Value::as_str).collect());
    match op {
        "programFind" => Some(Ok(json!(find(&paths("menus"), &paths("desktops"))))),
        "programIcon" => Some(Ok(json!(picture(m["path"].as_str().unwrap_or_default())))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_become_base64() {
        for (data, expected) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(data.as_bytes()), expected);
        }
        assert_eq!(base64(&[0xFB, 0xFF]), "+/8=");
    }

    #[test]
    fn the_program_of_a_game_is_found() {
        let root = std::env::temp_dir().join(format!("PulseProgramsTest-{}", std::process::id()));
        let put = |file: &str, size: usize| {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, vec![0; size]).unwrap();
        };
        let found = || game_file(root.to_str().unwrap(), "My Game™ 2").map(|path| path[root.to_str().unwrap().len() + 1..].to_string());
        put("UnityCrashHandler64.exe", 900);
        put(r"Engine\Binaries\Win64\editor.exe", 900);
        put(r"Data\deep\other.exe", 900);
        assert_eq!(found(), None);
        put("launcher.exe", 10);
        put(r"bin\x64\tool.exe", 20);
        assert_eq!(found().as_deref(), Some(r"bin\x64\tool.exe"), "the largest");
        put(r"Project\Binaries\Win64\Project-Win64-Shipping.exe", 5);
        assert_eq!(found().as_deref(), Some(r"Project\Binaries\Win64\Project-Win64-Shipping.exe"));
        put("MyGame2.exe", 1);
        assert_eq!(found().as_deref(), Some("MyGame2.exe"), "the same name");
        fs::write(root.join("a.acf"), "\u{feff}\"AppState\"\r\n{\r\n\t\"Name\"\t\t\"My \\\\ Game\"\r\n\t\"x\"\r\n}").unwrap();
        assert_eq!(fields(root.join("a.acf")), [("name".to_string(), r"My \ Game".to_string())]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_local_programs_are_listed_once() {
        assert!([r"\\server\share\a.exe", "//server/share/a.exe", r"\/server\share\a.exe"].iter().all(|path| remote(path)) && !remote("C:/a.exe"));
        let mut found = Catalog::default();
        found.add(r#" "%SystemRoot%\explorer.exe" "#, Some("Проводник"), false);
        found.add(r"C:\WINDOWS\EXPLORER.EXE", None, true);
        for bad in ["", "explorer.exe", r"C:\Windows\win.ini", r"C:\Windows\none.exe", r"\\localhost\C$\Windows\explorer.exe", r"C:\Windows"] {
            found.add(bad, None, true);
        }
        assert_eq!(found.entries.len(), 1);
        assert!(found.entries[0].name == "Проводник" && found.entries[0].running);
        assert!(picture(&found.entries[0].path).unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
        assert!(picture(r"C:\Windows\none.exe").is_none());
    }
}
