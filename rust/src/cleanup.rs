//! «Очистка»: finds caches, logs and other leftovers, deletes what the user ticked. Nothing here goes to the recycle bin.
use crate::disk::{Progress, Res, long_path, run};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{SystemTime, UNIX_EPOCH};

const READONLY: u32 = 0x1;
const SYSTEM: u32 = 0x4;
const DIRECTORY: u32 = 0x10;
const REPARSE_POINT: u32 = 0x400;
const OFFLINE: u32 = 0x1000;

struct Found {
    path: String,
    bytes: u64,
    modified: u64, // FILETIME, as everywhere below
}

struct Category {
    id: &'static str,
    name: &'static str,
    note: &'static str,
    ticked: bool,
    files: Vec<Found>,
    folders: Vec<String>, // of the temporary files: removed when nothing is left in them
}

/// What the last analysis found; only that can be deleted.
static FOUND: Mutex<Vec<Category>> = Mutex::new(vec![]);

const CATEGORIES: [(&str, &str, &str, bool); 13] = [
    ("temp", "Временные файлы", "Папки Temp: ваша и Windows", true),
    ("chrome", "Кеш Chrome", "Пароли, история и вход на сайты остаются", true),
    ("edge", "Кеш Edge", "Пароли, история и вход на сайты остаются", true),
    ("firefox", "Кеш Firefox", "Пароли, история и вход на сайты остаются", true),
    ("browsers", "Кеш других браузеров", "Яндекс, Opera, Brave, Vivaldi", true),
    ("discord", "Кеш Discord", "Вход в аккаунт остаётся", true),
    ("steam", "Кеш Steam", "Страницы магазина. Игры и вход остаются", true),
    ("updates", "Кеш обновлений Windows", "Уже скачанные файлы обновлений", true),
    ("logs", "Логи Windows", "Журналы установки, обновлений и отчёты об ошибках", true),
    ("shaders", "Кеш шейдеров", "DirectX, NVIDIA, AMD, Intel. Первый запуск игр после очистки будет дольше", false),
    ("dumps", "Дампы сбоев", "Нужны, чтобы разобраться в причине вылетов и синих экранов", false),
    ("events", "Журналы событий", "Все, кроме журнала безопасности. Нужны для поиска причин сбоев", false),
    ("bin", "Корзина", "Всё, что в ней лежит, на всех дисках", false),
];
const WINSXS: &str = "winsxs";

/// What Chromium can always rebuild. Cookies, local storage and service workers are not on the list.
const CHROMIUM: [&str; 9] = ["Cache", "Code Cache", "GPUCache", "DawnGraphiteCache", "DawnWebGPUCache", "GraphiteDawnCache",
    "GrShaderCache", "ShaderCache", "GPUPersistentCache"];

/// Category → the folder (or file) to look in.
fn places(folders: &Value) -> Vec<(&'static str, String)> {
    let mut list = vec![];
    let mut add = |id, folder: &str, below: &[&str]| {
        if let Some(root) = folders[folder].as_str().filter(|root| Path::new(root).is_absolute()) {
            list.extend(below.iter().map(|path| (id, format!(r"{root}\{path}"))));
        }
    };
    add("temp", "local", &["Temp"]);
    add("temp", "windows", &["Temp"]);
    add("updates", "windows", &[r"SoftwareDistribution\Download", r"SoftwareDistribution\DeliveryOptimization",
        r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache"]);
    // Only the folders known to be plain logs: MeasuredBoot is for the TPM, Panther\Rollback for undoing an upgrade.
    add("logs", "windows", &[r"Logs\CBS", r"Logs\DISM", r"Logs\MoSetup", r"Logs\NetSetup", r"Logs\waasmedic", r"Logs\WindowsUpdate", "Panther"]);
    add("logs", "programData", &[r"Microsoft\Windows\WER\ReportArchive", r"Microsoft\Windows\WER\ReportQueue"]);
    add("logs", "local", &[r"Microsoft\Windows\WER\ReportArchive", r"Microsoft\Windows\WER\ReportQueue"]);
    add("dumps", "local", &["CrashDumps"]);
    add("dumps", "windows", &["Minidump", "LiveKernelReports", "MEMORY.DMP"]);
    add("shaders", "local", &["D3DSCache", r"NVIDIA\DXCache", r"NVIDIA\GLCache", r"AMD\DxCache", r"AMD\DxcCache", r"AMD\VkCache", r"AMD\GLCache"]);
    add("shaders", "low", &[r"NVIDIA\DXCache", r"NVIDIA\PerDriverVersion\DXCache", r"AMD\DxCache", r"Intel\ShaderCache"]);
    add("shaders", "programData", &[r"NVIDIA Corporation\NV_Cache"]);

    let subfolders = |path: &str| -> Vec<String> {
        let names = fs::read_dir(path).into_iter().flatten().flatten().filter(|d| d.file_type().is_ok_and(|t| t.is_dir()));
        names.filter_map(|d| d.file_name().into_string().ok()).collect()
    };
    for (id, folder, path) in [
        ("chrome", "local", r"Google\Chrome\User Data"), ("edge", "local", r"Microsoft\Edge\User Data"),
        ("browsers", "local", r"Yandex\YandexBrowser\User Data"), ("browsers", "local", r"BraveSoftware\Brave-Browser\User Data"),
        ("browsers", "local", r"Vivaldi\User Data"), ("browsers", "local", r"Opera Software\Opera Stable"),
        ("browsers", "local", r"Opera Software\Opera GX Stable"), ("discord", "roaming", "discord"), ("steam", "local", r"Steam\htmlcache"),
    ] {
        let Some(root) = folders[folder].as_str() else { continue };
        let root = format!(r"{root}\{path}");
        let profiles = subfolders(&root).into_iter().filter(|name| name == "Default" || name.starts_with("Profile ")).map(|name| format!(r"{root}\{name}"));
        for base in profiles.chain([root.clone()]) {
            list.extend(CHROMIUM.iter().map(|cache| (id, format!(r"{base}\{cache}"))));
        }
    }
    if let Some(root) = folders["local"].as_str() {
        let root = format!(r"{root}\Mozilla\Firefox\Profiles");
        for profile in subfolders(&root) {
            list.extend(["cache2", "startupCache"].map(|cache| ("firefox", format!(r"{root}\{profile}\{cache}"))));
        }
    }
    list
}

/// The path itself, not a link somewhere on the way to it.
fn genuine(path: &str) -> bool {
    fs::canonicalize(path).is_ok_and(|real| real.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase() == path.to_lowercase())
}

struct Search<'a> {
    cutoff: Option<u64>, // only what is older
    keep_folders: bool,
    progress: &'a Progress,
    out: Mutex<(Vec<Found>, Vec<String>)>,
}

impl Search<'_> {
    fn old(&self, meta: &fs::Metadata) -> bool {
        self.cutoff.is_none_or(|cutoff| meta.last_write_time() < cutoff && meta.creation_time() < cutoff)
    }

    fn file(&self, path: String, meta: &fs::Metadata) -> Option<Found> {
        let usable = meta.file_attributes() & (READONLY | SYSTEM | REPARSE_POINT | OFFLINE) == 0 && self.old(meta);
        usable.then(|| Found { path, bytes: meta.file_size(), modified: meta.last_write_time() })
    }

    fn walk(&self, folder: &str, depth: usize) {
        let (mut files, mut below) = (vec![], vec![]);
        if self.progress.check().is_err() || depth > 32 {
            return;
        }
        for item in fs::read_dir(long_path(folder)).into_iter().flatten().flatten() {
            // A name that is not valid Unicode cannot be shown, so it is not offered.
            let (Ok(name), Ok(meta)) = (item.file_name().into_string(), item.metadata()) else { continue };
            let path = format!(r"{folder}\{name}");
            if meta.file_attributes() & DIRECTORY == 0 {
                files.extend(self.file(path, &meta));
            } else if meta.file_attributes() & (SYSTEM | REPARSE_POINT | OFFLINE) == 0 && !name.eq_ignore_ascii_case("Rollback") {
                below.push((path, self.keep_folders || !self.old(&meta)));
            }
        }
        self.progress.files.fetch_add(files.len() as u64, Relaxed);
        self.out.lock().unwrap().0.append(&mut files);
        below.par_iter().for_each(|(path, _)| self.walk(path, depth + 1));
        self.out.lock().unwrap().1.extend(below.into_iter().filter(|(_, keep)| !keep).map(|(path, _)| path));
    }
}

/// {days, oldCacheOnly, folders: {local, low, roaming, windows, programData}, system}. `system` adds what is not a set of files.
pub fn scan(m: &Value, report: &mut dyn FnMut(&Value) -> bool) -> Res<Value> {
    clear();
    let days = m["days"].as_u64().filter(|days| [1, 3, 7, 30].contains(days)).ok_or("Неизвестный срок.")?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
    let cutoff = (now + 11_644_473_600 - days * 86_400) * 10_000_000;
    let mut places = places(&m["folders"]);
    let system = m["system"].as_bool() == Some(true);
    if system && update_waits_for_restart() {
        places.retain(|(id, _)| *id != "updates"); // Windows still needs these files
    }
    let found = run(report, |progress| {
        let mut found: Vec<Category> = CATEGORIES.iter()
            .map(|&(id, name, note, ticked)| Category { id, name, note, ticked, files: vec![], folders: vec![] }).collect();
        for (id, path) in places {
            progress.check()?;
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if !genuine(&path) {
                continue;
            }
            let temp = id == "temp";
            let cutoff = (temp || m["oldCacheOnly"].as_bool() == Some(true)).then_some(cutoff);
            let search = Search { cutoff, keep_folders: !temp, progress, out: Default::default() };
            if meta.is_dir() {
                search.walk(&path, 0);
            } else {
                search.out.lock().unwrap().0.extend(search.file(path, &meta));
            }
            let (files, folders) = search.out.into_inner().unwrap();
            let category = found.iter_mut().find(|c| c.id == id).unwrap();
            category.files.extend(files);
            category.folders.extend(folders);
        }
        progress.check()?;
        found.par_iter_mut().for_each(|c| c.files.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path))));
        Ok(found)
    })?;
    *FOUND.lock().unwrap() = found;
    Ok(list(m))
}

pub fn clear() {
    *FOUND.lock().unwrap() = vec![];
}

/// What the page shows. Takes the same command as `scan`.
pub fn list(m: &Value) -> Value {
    let system = m["system"].as_bool() == Some(true);
    let mut rows = vec![];
    for c in FOUND.lock().unwrap().iter() {
        let (bytes, count) = match c.id {
            "events" if system => (log_files(&m["folders"]), None),
            "bin" if system => recycle_bin().map_or((0, None), |(bytes, count)| (bytes, Some(count))),
            _ => (c.files.iter().map(|f| f.bytes).sum(), Some(c.files.len() as u64)),
        };
        if bytes > 0 || count.is_some_and(|n| n > 0) {
            rows.push(json!({ "id": c.id, "category": c.name, "note": c.note, "ticked": c.ticked, "bytes": bytes, "count": count, "files": !c.files.is_empty() }));
        }
    }
    if system {
        rows.push(json!({ "id": WINSXS, "category": "Старые версии компонентов (WinSxS)", "ticked": false, "bytes": null, "count": null, "files": false,
            "note": "Средствами Windows (DISM), занимает несколько минут. Размер будет известен после очистки" }));
    }
    rows.into()
}

pub fn page(id: &str, offset: usize) -> Value {
    let found = FOUND.lock().unwrap();
    let files = found.iter().find(|c| c.id == id).map_or(&[][..], |c| &c.files);
    files.iter().skip(offset).take(50).map(|f| json!({ "path": f.path, "bytes": f.bytes })).collect::<Vec<_>>().into()
}

/// {ids, folders}. A stop keeps the rest; what has been deleted is still reported.
pub fn remove(m: &Value, report: &mut dyn FnMut(&Value) -> bool) -> Res<Value> {
    let ids: Vec<&str> = m["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let mut found = std::mem::take(&mut *FOUND.lock().unwrap());
    let chosen: Vec<&mut Category> = found.iter_mut().filter(|c| ids.contains(&c.id)).collect();
    let result = run(report, |progress| {
        let mut notes: Vec<String> = vec![];
        for c in chosen {
            let left = std::mem::take(&mut c.files).into_par_iter().filter(|f| {
                if progress.check().is_err() {
                    return true;
                }
                if delete(&f.path, Some(f)).is_err() {
                    // Already gone is not a failure.
                    let left = fs::symlink_metadata(&f.path).is_ok();
                    if left { progress.skip(); }
                    return left;
                }
                progress.files.fetch_add(1, Relaxed);
                progress.bytes.fetch_add(f.bytes, Relaxed);
                false
            }).collect();
            c.files = left;
            c.folders.sort_unstable_by_key(|path| std::cmp::Reverse(path.len())); // the inner ones first
            for path in c.folders.drain(..) {
                let _ = delete(&path, None);
            }
        }
        let mut step = |id: &str, work: &mut dyn FnMut() -> Res<u64>| {
            if ids.contains(&id) && progress.check().is_ok() {
                match work() {
                    Ok(bytes) => { progress.bytes.fetch_add(bytes, Relaxed); }
                    Err(message) => notes.push(message),
                }
            }
        };
        step("events", &mut || clear_logs(&m["folders"]));
        step("bin", &mut empty_recycle_bin);
        step(WINSXS, &mut || clean_components(&m["folders"]));
        Ok(json!({ "freed": progress.bytes.load(Relaxed), "deleted": progress.files.load(Relaxed),
            "skipped": progress.skipped.load(Relaxed), "stopped": progress.check().is_err(), "notes": notes }))
    });
    *FOUND.lock().unwrap() = found;
    result
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFinalPathNameByHandleW(file: isize, path: *mut u16, length: u32, flags: u32) -> u32;
    fn SetFileInformationByHandle(file: isize, class: i32, info: *const u8, size: u32) -> i32;
    fn GetDiskFreeSpaceExW(path: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    fn LoadLibraryExW(name: *const u16, reserved: isize, flags: u32) -> isize;
    fn GetProcAddress(module: isize, name: *const u8) -> Option<unsafe extern "system" fn()>;
}

#[repr(C)]
struct BinInfo {
    size: u32,
    bytes: i64,
    count: i64,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHQueryRecycleBinW(root: *const u16, info: *mut BinInfo) -> i32;
    fn SHEmptyRecycleBinW(owner: isize, root: *const u16, flags: u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Deletes a file (unchanged since the analysis) or an empty folder, for good. Pulse runs elevated while others can write
/// to these folders, so everything is checked on the opened object itself: a link put in its place leads nowhere.
fn delete(path: &str, expected: Option<&Found>) -> io::Result<()> {
    const DELETE_AND_READ_ATTRIBUTES: u32 = 0x0001_0080;
    const BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT: u32 = 0x0220_0000;
    const FILE_DISPOSITION_INFO: i32 = 4;
    let changed = || io::Error::other("изменился");
    // Not shared: a file any program has open stays.
    let file = OpenOptions::new().access_mode(DELETE_AND_READ_ATTRIBUTES).share_mode(0)
        .custom_flags(BACKUP_SEMANTICS_AND_OPEN_REPARSE_POINT).open(long_path(path))?;
    let meta = file.metadata()?;
    let same = match expected {
        Some(f) => meta.file_attributes() & (DIRECTORY | READONLY | SYSTEM) == 0 && meta.file_size() == f.bytes && meta.last_write_time() == f.modified,
        None => meta.file_attributes() & DIRECTORY != 0,
    };
    if !same || meta.file_attributes() & REPARSE_POINT != 0 {
        return Err(changed());
    }
    let handle = file.as_raw_handle() as isize;
    let mut real = vec![0; 32_768];
    let length = unsafe { GetFinalPathNameByHandleW(handle, real.as_mut_ptr(), real.len() as u32, 0) } as usize;
    let real = String::from_utf16_lossy(real.get(..length).ok_or_else(changed)?);
    if real.to_lowercase() != long_path(path).to_lowercase() {
        return Err(changed());
    }
    if unsafe { SetFileInformationByHandle(handle, FILE_DISPOSITION_INFO, &1, 1) } == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

fn update_waits_for_restart() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired").is_ok()
}

fn windows(folders: &Value) -> Res<&str> {
    folders["windows"].as_str().ok_or("Папка Windows не найдена.".into())
}

const SECURITY: &str = "Security"; // the audit log is not ours to clear

fn log_files(folders: &Value) -> u64 {
    let Ok(root) = windows(folders) else { return 0 };
    fs::read_dir(format!(r"{root}\System32\winevt\Logs")).into_iter().flatten().flatten()
        .filter(|f| f.file_name() != "Security.evtx").filter_map(|f| fs::metadata(f.path()).ok()).map(|m| m.file_size()).sum()
}

fn clear_logs(folders: &Value) -> Res<u64> {
    type Open = unsafe extern "system" fn(isize, u32) -> isize;
    type Next = unsafe extern "system" fn(isize, u32, *mut u16, *mut u32) -> i32;
    type Clear = unsafe extern "system" fn(isize, *const u16, *const u16, u32) -> i32;
    type Close = unsafe extern "system" fn(isize) -> i32;
    const SEARCH_SYSTEM32: u32 = 0x800;
    let before = log_files(folders);
    let failed = "Не удалось очистить журналы событий.";
    // Loaded by hand: the Rust toolchain without Visual Studio has no import library for wevtapi.
    unsafe {
        let library = LoadLibraryExW(wide("wevtapi.dll").as_ptr(), 0, SEARCH_SYSTEM32);
        let load = |name: &std::ffi::CStr| if library == 0 { None } else { GetProcAddress(library, name.as_ptr().cast()) };
        let (Some(open), Some(next), Some(clear), Some(close)) =
            (load(c"EvtOpenChannelEnum"), load(c"EvtNextChannelPath"), load(c"EvtClearLog"), load(c"EvtClose")) else { return Err(failed.into()) };
        let open: Open = std::mem::transmute(open);
        let next: Next = std::mem::transmute(next);
        let clear: Clear = std::mem::transmute(clear);
        let close: Close = std::mem::transmute(close);
        let channels = open(0, 0);
        if channels == 0 {
            return Err(failed.into());
        }
        let (mut name, mut length, mut cleared) = ([0u16; 512], 0, 0);
        while next(channels, name.len() as u32, name.as_mut_ptr(), &mut length) != 0 {
            let text = String::from_utf16_lossy(&name[..(length as usize).saturating_sub(1).min(name.len())]);
            // Some channels cannot be cleared while they are on; that is normal.
            if text != SECURITY && clear(0, name.as_ptr(), std::ptr::null(), 0) != 0 {
                cleared += 1;
            }
        }
        close(channels);
        if cleared == 0 { Err(failed.into()) } else { Ok(before.saturating_sub(log_files(folders))) }
    }
}

fn recycle_bin() -> Option<(u64, u64)> {
    let mut info = BinInfo { size: size_of::<BinInfo>() as u32, bytes: 0, count: 0 };
    (unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) } == 0).then_some((info.bytes as u64, info.count as u64))
}

fn empty_recycle_bin() -> Res<u64> {
    const NO_CONFIRMATION_PROGRESS_SOUND: u32 = 7; // Pulse has already asked
    let before = recycle_bin().map_or(0, |bin| bin.0);
    if unsafe { SHEmptyRecycleBinW(0, std::ptr::null(), NO_CONFIRMATION_PROGRESS_SOUND) } != 0 {
        return Err("Не удалось очистить корзину.".into());
    }
    Ok(before.saturating_sub(recycle_bin().map_or(0, |bin| bin.0)))
}

/// The only supported way to shrink WinSxS. Without /ResetBase, so installed updates can still be removed.
fn clean_components(folders: &Value) -> Res<u64> {
    const NO_WINDOW: u32 = 0x0800_0000;
    const RESTART_NEEDED: i32 = 3010;
    let root = windows(folders)?;
    let free = || {
        let mut free = 0;
        unsafe { GetDiskFreeSpaceExW(wide(root).as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut free) };
        free
    };
    let before: u64 = free();
    let done = std::process::Command::new(format!(r"{root}\System32\Dism.exe"))
        .args(["/Online", "/Cleanup-Image", "/StartComponentCleanup", "/Quiet", "/NoRestart"]).creation_flags(NO_WINDOW).status();
    match done.map(|status| status.code().unwrap_or(-1)) {
        Ok(0 | RESTART_NEEDED) => Ok(free().saturating_sub(before)),
        Ok(code) => Err(format!("DISM не смог очистить WinSxS (код {code}).")),
        Err(e) => Err(format!("DISM не запустился: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_what_was_offered() {
        let root = std::env::temp_dir().join(format!("PulseCleanTest-{}", std::process::id()));
        let root = fs::canonicalize(fs::create_dir_all(&root).map(|_| &root).unwrap()).unwrap();
        let root = root.to_str().unwrap().trim_start_matches(r"\\?\").to_string();
        let old = SystemTime::now() - std::time::Duration::from_secs(40 * 86_400);
        let put = |path: &str, aged: bool| {
            let path = format!(r"{root}\{path}");
            fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
            fs::write(&path, "data").unwrap();
            if aged { age(&path, old); }
            path
        };
        fn age(path: &str, to: SystemTime) {
            use std::os::windows::fs::FileTimesExt;
            const BACKUP_SEMANTICS: u32 = 0x0200_0000;
            OpenOptions::new().write(true).custom_flags(BACKUP_SEMANTICS).open(path).unwrap()
                .set_times(fs::FileTimes::new().set_modified(to).set_created(to)).unwrap();
        }
        let fresh = put(r"local\Temp\fresh.tmp", false);
        let stale = put(r"local\Temp\gone\stale.tmp", true);
        let changed = put(r"local\Temp\changed.tmp", true);
        let busy = put(r"local\Temp\busy.tmp", true);
        let cache = put(r"local\Google\Chrome\User Data\Default\Cache\Cache_Data\f_1", false);
        let cookies = put(r"local\Google\Chrome\User Data\Default\Network\Cookies", false);
        let session = put(r"roaming\discord\Local Storage\login", false);
        let rollback = put(r"windows\Panther\Rollback\undo.bin", true);
        let outside = put(r"outside\Cache\keep.txt", true);
        let dump = put(r"local\CrashDumps\app.dmp", false);
        age(&format!(r"{root}\local\Temp\gone"), old);
        // A junction instead of a cache folder must not lead the cleaner out.
        fs::create_dir_all(format!(r"{root}\roaming\discord")).unwrap();
        assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J", &format!(r"{root}\roaming\discord\Cache"), &format!(r"{root}\outside\Cache")])
            .output().unwrap().status.success());

        let command = json!({ "days": 7, "oldCacheOnly": false, "folders":
            { "local": format!(r"{root}\local"), "roaming": format!(r"{root}\roaming"), "windows": format!(r"{root}\windows") } });
        let shown = scan(&command, &mut |_| true).unwrap();
        let count = |id: &str| shown.as_array().unwrap().iter().find(|c| c["id"] == id).map(|c| c["count"].as_u64().unwrap());
        assert_eq!((count("temp"), count("chrome"), count("discord"), count("logs"), count("dumps")), (Some(3), Some(1), None, None, Some(1)));
        assert_eq!(page("chrome", 0)[0]["path"], cache.as_str());

        fs::write(&changed, "other data").unwrap();
        let open = fs::File::open(&busy).unwrap();
        let mut request = command.clone();
        request["ids"] = json!(["temp", "chrome", "discord", "logs"]);
        let result = remove(&request, &mut |_| true).unwrap();
        assert_eq!((&result["deleted"], &result["freed"], &result["skipped"]), (&json!(2), &json!(8), &json!(2)), "{result}");
        assert!(!Path::new(&stale).exists() && !Path::new(&stale).parent().unwrap().exists() && !Path::new(&cache).exists());
        for kept in [&fresh, &changed, &busy, &cookies, &session, &rollback, &outside, &dump] {
            assert!(Path::new(kept).exists(), "{kept}");
        }

        // The folder above an offered file turns into a link to another place with the same file.
        let folder = format!(r"{root}\outside\Cache");
        let (dressed, victim) = (Found { path: format!(r"{root}\roaming\discord\Cache\keep.txt"), ..found(&outside) }, found(&outside));
        assert!(delete(&dressed.path, Some(&dressed)).is_err() && Path::new(&outside).exists());
        assert!(delete(&folder, None).is_err(), "a folder with files stays");
        delete(&victim.path, Some(&victim)).unwrap();

        // Stopped at once: everything stays and is still offered.
        drop(open);
        request["ids"] = json!(["dumps"]);
        let mut calls = 0;
        let _ = remove(&request, &mut |_| { calls += 1; false });
        assert!(Path::new(&dump).exists() && page("dumps", 0)[0]["path"] == dump.as_str());
        clear();
        fs::remove_dir(format!(r"{root}\roaming\discord\Cache")).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    fn found(path: &str) -> Found {
        let meta = fs::metadata(path).unwrap();
        Found { path: path.into(), bytes: meta.file_size(), modified: meta.last_write_time() }
    }
}
