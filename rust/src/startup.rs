//! «Автозагрузка»: the Run keys, startup folders, apps of the Store and scheduled tasks with the switches of Windows, and Pulse's own logon task.
use crate::disk::{Res, compare_names};
use crate::launcher::scheduler;
use crate::programs::on_com_thread;
use crate::removal::{self, expand, system_directory};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{VARIANT_BOOL, VARIANT_TRUE};
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::UI::Shell::SHLoadIndirectString;
use windows::core::{BSTR, HSTRING, Interface, VARIANT};
use winreg::enums::*;
use winreg::{RegKey, RegValue};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
/// What Windows knows about the apps of the Store: which are installed, and `State` of their startup tasks.
const APPS: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";
const MINE: &str = "Мой профиль";
const EVERYONE: &str = "Все пользователи";

#[derive(Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    scope: String,
    group: String,
    enabled: bool,
    editable: bool,
    id: String,      // where the switch is: the key of an app, the path of a task
    when: String,    // of a task that does not start together with Windows
    command: String,
    missing: bool,   // the program it starts
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn found<T>(result: io::Result<T>) -> Res<Option<T>> {
    match result {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        result => result.map(Some).map_err(text),
    }
}

fn value_names(hive: &RegKey, path: &str) -> Res<Vec<String>> {
    let Some(key) = found(hive.open_subkey(path))? else { return Ok(vec![]) };
    removal::value_names(&key).map_err(text)
}

fn file_names(folder: &str) -> Res<Vec<String>> {
    const DIRECTORY: u32 = 0x10;
    let mut names = vec![];
    if !Path::new(folder).is_dir() {
        return Ok(names);
    }
    for entry in fs::read_dir(folder).map_err(text)? {
        let entry = entry.map_err(text)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.metadata().map_err(text)?.file_attributes() & DIRECTORY == 0 && !name.to_ascii_lowercase().ends_with(".ini") {
            names.push(name);
        }
    }
    Ok(names)
}

/// `hives` and `folders`: of the current user, then of all users.
fn list(hives: &[RegKey; 2], folders: &Value) -> Res<Vec<Entry>> {
    let mut entries = vec![];
    for (i, scope) in [MINE, EVERYONE].into_iter().enumerate() {
        let hive = &hives[i];
        let run32 = if scope == EVERYONE { value_names(hive, RUN32)? } else { vec![] };
        let groups = [("Run", RUN, value_names(hive, RUN)?), ("Run32", RUN32, run32), ("StartupFolder", "", file_names(folders[i].as_str().unwrap_or_default())?)];
        for (group, path, names) in groups {
            let values = if path.is_empty() { None } else { found(hive.open_subkey(path))? };
            let states = found(hive.open_subkey(format!(r"{APPROVED}\{group}")))?;
            for name in names.into_iter().filter(|name| !name.is_empty()) {
                // One value of an unknown type must not hide the whole list.
                let state = states.as_ref().and_then(|key| key.get_raw_value(&name).ok())
                    .filter(|v| matches!(v.vtype, REG_BINARY | REG_NONE | REG_DWORD_BIG_ENDIAN)).map(|v| v.bytes);
                let enabled = state.as_ref().and_then(|s| s.first()).is_none_or(|first| first % 2 == 0);
                let editable = state.is_none_or(|s| s.len() == 12 && matches!(s[0], 2 | 3));
                let command = values.as_ref().and_then(|key| key.get_value::<String, _>(&name).ok()).unwrap_or_default();
                let missing = missing(&command);
                entries.push(Entry { name, scope: scope.into(), group: group.into(), enabled, editable, command, missing, ..Default::default() });
            }
        }
    }
    entries.extend(apps(&hives[0])?);
    sort(&mut entries);
    Ok(entries)
}

/// The file of the program is known and is not there. A disk that is not connected looks the same.
fn missing(command: &str) -> bool {
    let command = expand(command);
    let command = command.trim();
    let file = match command.strip_prefix('"') {
        Some(quoted) => quoted.split('"').next().unwrap_or_default(),
        None => command.to_ascii_lowercase().find(".exe").map_or("", |at| &command[..at + 4]),
    };
    file.as_bytes().get(1) == Some(&b':') && Path::new(file).is_absolute() && Path::new(file).try_exists().is_ok_and(|there| !there)
}

fn sort(entries: &mut [Entry]) {
    let wide = |e: &Entry| e.name.encode_utf16().collect::<Vec<_>>();
    // The same name in another case: small letters first.
    entries.sort_by(|a, b| compare_names(&wide(a), &wide(b)).then_with(|| b.name.cmp(&a.name)));
}

/// The states are those of StartupTaskState: 0 off, 1 switched off by the user, 2 on, 3 and 4 off and on by a policy.
/// An app that is on by its maker's wish starts only after it was opened once or the user has switched it on.
fn apps(hive: &RegKey) -> Res<Vec<Entry>> {
    let mut entries = vec![];
    let Some(families) = found(hive.open_subkey(format!(r"{APPS}\SystemAppData")))? else { return Ok(entries) };
    for family in families.enum_keys().flatten() {
        let Ok(key) = families.open_subkey(&family) else { continue };
        let Ok(package) = key.open_subkey("Schemas").and_then(|schemas| schemas.get_value::<String, _>("PackageFullName")) else { continue };
        let Ok(installed) = hive.open_subkey(format!(r"{APPS}\Repository\Packages\{package}")) else { continue }; // the states outlive the app
        let yes = |key: &RegKey, name: &str| key.get_value::<u32, _>(name).is_ok_and(|value| value != 0);
        for task in key.enum_keys().flatten() {
            let Ok(switch) = key.open_subkey(&task) else { continue };
            let Ok(state) = switch.get_value::<u32, _>("State") else { continue };
            entries.push(Entry {
                name: app_name(&package, &installed.get_value::<String, _>("DisplayName").unwrap_or_default()), scope: MINE.into(), group: "App".into(),
                enabled: state == 4 || state == 2 && (yes(&key, "WasEverActivated") || yes(&switch, "UserEnabledStartupOnce")), editable: state <= 2, id: format!(r"{family}\{task}"), ..Default::default()
            });
        }
    }
    Ok(entries)
}

/// `shown` may be a reference to a text inside the package.
fn app_name(package: &str, shown: &str) -> String {
    let name = package.split('_').next().unwrap_or(package);
    let Some(text) = shown.strip_prefix("ms-resource:") else { return if shown.is_empty() { name } else { shown }.into() };
    let text = match text {
        _ if text.starts_with("//") => text.into(),
        _ if text.starts_with('/') => format!("//{name}{text}"),
        _ if text.contains('/') => format!("//{name}/{text}"),
        _ => format!("//{name}/Resources/{text}"),
    };
    let mut buffer = [0; 256];
    let read = unsafe { SHLoadIndirectString(&HSTRING::from(format!("@{{{package}?ms-resource:{text}}}")), &mut buffer, None) };
    let read = read.map(|()| String::from_utf16_lossy(&buffer).trim_end_matches('\0').to_string()).unwrap_or_default();
    if read.is_empty() { name.into() } else { read }
}

/// The tasks that start a program by themselves, without those of Windows. Needs COM. One that cannot be read must not hide the rest.
fn tasks() -> windows::core::Result<Vec<Entry>> {
    let mut entries = vec![];
    let mut folders = vec![scheduler()?.1];
    while let Some(folder) = folders.pop() {
        unsafe {
            if let Ok(inner) = folder.GetFolders(0) {
                folders.extend((1..=inner.Count()?).filter_map(|i| inner.get_Item(&VARIANT::from(i)).ok())
                    .filter(|folder| folder.Path().is_ok_and(|path| !path.to_string().eq_ignore_ascii_case(r"\Microsoft\Windows"))));
            }
            if let Ok(found) = folder.GetTasks(TASK_ENUM_HIDDEN.0) {
                entries.extend((1..=found.Count()?).filter_map(|i| task(&found.get_Item(&VARIANT::from(i)).ok()?).ok()?));
            }
        }
    }
    Ok(entries)
}

/// None: it runs no program or never starts by itself.
fn task(task: &IRegisteredTask) -> windows::core::Result<Option<Entry>> {
    unsafe {
        let definition = task.Definition()?;
        let (triggers, actions) = (definition.Triggers()?, definition.Actions()?);
        let mut count = 0;
        triggers.Count(&mut count)?;
        let mut kinds = vec![];
        for i in 1..=count {
            let trigger = triggers.get_Item(i)?;
            let (mut on, mut kind) = (VARIANT_BOOL::default(), TASK_TRIGGER_TYPE2::default());
            trigger.Enabled(&mut on)?;
            trigger.Type(&mut kind)?;
            if on.as_bool() {
                kinds.push(kind);
            }
        }
        actions.Count(&mut count)?;
        let Some(program) = (1..=count).find_map(|i| actions.get_Item(i).ok()?.cast::<IExecAction>().ok()) else { return Ok(None) };
        let Some(when) = when(&kinds) else { return Ok(None) };
        let (mut path, mut arguments) = (BSTR::new(), BSTR::new());
        program.Path(&mut path)?;
        program.Arguments(&mut arguments)?;
        let id = task.Path()?.to_string();
        Ok(Some(Entry {
            name: task_name(&task.Name()?.to_string()), group: "Task".into(), enabled: task.Enabled()? == VARIANT_TRUE,
            editable: id != format!(r"\{TASK}"), // has its own switch in «Настройки Pulse»
            id, when: when.into(), command: format!("{path} {arguments}").trim().into(),
            missing: missing(&format!("\"{}\"", path.to_string().trim_matches('"'))), ..Default::default()
        }))
    }
}

/// Empty: together with Windows. None: never.
fn when(triggers: &[TASK_TRIGGER_TYPE2]) -> Option<&'static str> {
    let first = *triggers.first()?;
    Some(match first {
        _ if triggers.iter().any(|kind| matches!(*kind, TASK_TRIGGER_LOGON | TASK_TRIGGER_BOOT)) => "",
        TASK_TRIGGER_DAILY => "Каждый день",
        TASK_TRIGGER_WEEKLY => "Каждую неделю",
        TASK_TRIGGER_MONTHLY | TASK_TRIGGER_MONTHLYDOW => "Каждый месяц",
        TASK_TRIGGER_TIME => "По времени",
        TASK_TRIGGER_IDLE => "Когда компьютер простаивает",
        _ => "По событию Windows",
    })
}

/// Without the numbers of the user and of the task that programs add: `Update_{B2FE1952-…}`, `Update S-1-5-21-…`.
fn task_name(name: &str) -> String {
    let short = name.split(" S-1-5-").next().unwrap_or(name).split('{').next().unwrap_or(name).trim_end_matches(['_', '-', ' ', '.']);
    if short.is_empty() { name } else { short }.into()
}

/// What the page shows.
fn all(hives: &[RegKey; 2], folders: &Value) -> Res<Vec<Entry>> {
    let mut entries = list(hives, folders)?;
    entries.extend(on_com_thread(tasks)?.map_err(|e| format!("Планировщик заданий: {}", e.message()))?);
    sort(&mut entries);
    Ok(entries)
}

fn refused(e: windows::core::Error) -> String {
    format!("Планировщик заданий: {}", e.message())
}

/// Only with the task that was shown.
fn on_task(item: &Entry, work: impl FnOnce(&ITaskFolder, &IRegisteredTask) -> Res<()> + Send) -> Res<()> {
    on_com_thread(|| {
        if !item.editable || !tasks().map_err(refused)?.contains(item) {
            return Err(STALE.into());
        }
        let (_, root) = scheduler().map_err(refused)?;
        let task = unsafe { root.GetTask(&BSTR::from(&item.id)) }.map_err(refused)?;
        work(&root, &task)
    })?
}

fn toggle_task(item: &Entry) -> Res<()> {
    on_task(item, |_, task| unsafe { task.SetEnabled(VARIANT_BOOL::from(!item.enabled)) }.map_err(refused))
}

fn remove_task(item: &Entry, backups: &str) -> Res<()> {
    on_task(item, |root, task| {
        keep(backups, "xml", &unsafe { task.Xml() }.map_err(refused)?.to_string())?;
        unsafe { root.DeleteTask(&BSTR::from(&item.id), 0) }.map_err(refused)
    })
}

/// In UTF-16: so the editor of the registry and the scheduler read their files.
fn keep(folder: &str, kind: &str, copy: &str) -> Res<()> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(text)?.as_nanos();
    let bytes: Vec<u8> = [0xFEFF].into_iter().chain(copy.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    fs::File::create_new(format!(r"{folder}\{now}.{kind}")).and_then(|mut file| file.write_all(&bytes))
        .map_err(|e| format!("Копия не сохранилась, поэтому ничего не изменено: {e}"))
}

/// A copy of a value of the registry, as a file its editor reads back.
pub(crate) fn keep_value(folder: &str, hive: &str, path: &str, name: &str, value: &RegValue) -> Res<()> {
    let name = name.replace('\\', r"\\").replace('"', "\\\"");
    let bytes = value.bytes.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(",");
    keep(folder, "reg", &format!("Windows Registry Editor Version 5.00\r\n\r\n[{hive}\\{path}]\r\n\"{name}\"=hex({:x}):{bytes}\r\n", value.vtype.clone() as u32))
}

/// Deletes the entry, the program stays. An app of the Store has none of its own: it goes with the app.
fn remove(hives: &[RegKey; 2], folders: &Value, item: &Entry, backups: &str, owner: isize) -> Res<()> {
    if !item.editable || item.group == "App" || !list(hives, folders)?.contains(item) {
        return Err(STALE.into());
    }
    let whose = usize::from(item.scope != MINE);
    if item.group == "StartupFolder" {
        return removal::recycle(&format!(r"{}\{}", folders[whose].as_str().unwrap_or_default(), item.name), owner);
    }
    let path = if item.group == "Run32" { RUN32 } else { RUN };
    let key = hives[whose].open_subkey_with_flags(path, KEY_READ | KEY_WRITE).map_err(text)?;
    let value = key.get_raw_value(&item.name).map_err(text)?;
    let hive = ["HKEY_CURRENT_USER", "HKEY_LOCAL_MACHINE"][whose];
    keep_value(backups, hive, path, &item.name, &value)?;
    key.delete_value(&item.name).map_err(text)?;
    if let Ok(states) = hives[whose].open_subkey_with_flags(format!(r"{APPROVED}\{}", item.group), KEY_WRITE) {
        let _ = states.delete_value(&item.name); // the switch of what is no more
    }
    Ok(())
}

const STALE: &str = "Обновите список автозагрузки.";

fn toggle(hives: &[RegKey; 2], folders: &Value, item: &Entry) -> Res<()> {
    if !item.editable || !list(hives, folders)?.contains(item) {
        return Err(STALE.into());
    }
    let hive = &hives[usize::from(item.scope != MINE)];
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(text)?;
    if item.group == "App" {
        // As the Task Manager does it.
        let key = hive.open_subkey_with_flags(format!(r"{APPS}\SystemAppData\{}", item.id), KEY_READ | KEY_WRITE).map_err(text)?;
        let (extra, value) = if item.enabled { ("LastDisabledTime", now.as_secs() as u32) } else { ("UserEnabledStartupOnce", 1) };
        key.set_value(extra, &value).map_err(text)?;
        return key.set_value("State", &(if item.enabled { 1u32 } else { 2 })).map_err(text);
    }
    let (states, _) = hive.create_subkey_with_flags(format!(r"{APPROVED}\{}", item.group), KEY_READ | KEY_WRITE).map_err(text)?;
    let mut bytes = vec![0; 12];
    bytes[0] = if item.enabled { 3 } else { 2 };
    if item.enabled {
        // FILETIME: when it was switched off.
        let now = now.as_nanos() / 100 + 116_444_736_000_000_000;
        bytes[4..].copy_from_slice(&(now as u64).to_le_bytes());
    }
    states.set_raw_value(&item.name, &RegValue { bytes, vtype: REG_BINARY }).map_err(text)
}

const TASK: &str = "Pulse";
const OLD_TASK: &str = "RgbFanControl"; // the app was called RgbFanControl before

/// Start with Windows through Task Scheduler: the app needs admin, and a Run-key entry would hit UAC at every logon.
/// The task runs at the user's logon with highest privileges, no 3-day time limit, also on battery.
fn task_xml(exe: &str, user: &str) -> String {
    let e = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;");
    let folder = Path::new(exe).parent().unwrap_or(Path::new("")).to_string_lossy();
    let (exe, user, folder) = (e(exe), e(user), e(&folder));
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Pulse: кулеры, подсветка, экран водянки</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--tray</Arguments><WorkingDirectory>{folder}</WorkingDirectory></Exec></Actions>
</Task>"#)
}

/// Not from a file: any program of the user could replace it before the scheduler reads what to run as administrator.
fn register(name: &str, xml: &str, flags: TASK_CREATION) -> Res<()> {
    on_com_thread(|| {
        let none = VARIANT::default();
        let task = scheduler().and_then(|(_, root)| unsafe {
            root.RegisterTask(&BSTR::from(name), &BSTR::from(xml), flags.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none)
        });
        match task {
            Err(e) if e.code().is_err() => Err(format!("автозапуск: {}", e.message())), // success without a task is reported as an error too
            _ => Ok(()),
        }
    })?
}

/// Creates (or refreshes, so a moved exe still starts) or deletes the logon task. Needs admin.
fn set_autostart(on: bool, exe: &str, user: &str) -> Res<()> {
    if exists(OLD_TASK)? {
        change_task(&["/Delete", "/TN", OLD_TASK, "/F"])?; // would start the old exe too
    }
    if !on {
        return if exists(TASK)? { change_task(&["/Delete", "/TN", TASK, "/F"]) } else { Ok(()) };
    }
    register(TASK, &task_xml(exe, user), TASK_CREATE_OR_UPDATE)
}

fn exists(task: &str) -> Res<bool> {
    Ok(schtasks(&["/Query", "/TN", task])?.0 == 0)
}

fn change_task(arguments: &[&str]) -> Res<()> {
    match schtasks(arguments)? {
        (0, _) => Ok(()),
        (code, error) if error.is_empty() => Err(format!("автозапуск: schtasks код {code}")),
        (_, error) => Err(format!("автозапуск: {error}")),
    }
}

/// The exit code and the text of the error.
fn schtasks(arguments: &[&str]) -> Res<(i32, String)> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let done = std::process::Command::new(format!(r"{}\schtasks.exe", system_directory())).args(arguments).creation_flags(NO_WINDOW).output().map_err(text)?;
    Ok((done.status.code().unwrap_or(-1), console_text(&done.stderr).trim().to_string()))
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MultiByteToWideChar(page: u32, flags: u32, from: *const u8, from_length: i32, to: *mut u16, to_length: i32) -> i32;
}

/// Console programs write in the OEM code page.
fn console_text(bytes: &[u8]) -> String {
    const OEM: u32 = 1;
    let mut buffer = vec![0; bytes.len()];
    let length = unsafe { MultiByteToWideChar(OEM, 0, bytes.as_ptr(), bytes.len() as i32, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..length as usize])
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let hives = [RegKey::predef(HKEY_CURRENT_USER), RegKey::predef(HKEY_LOCAL_MACHINE)];
    let word = |name: &str| m[name].as_str().unwrap_or_default();
    Some(match op {
        "startupList" => all(&hives, &m["folders"]).map(|entries| json!(entries)),
        "startupToggle" => serde_json::from_value(m["entry"].clone()).map_err(text)
            .and_then(|entry: Entry| if entry.group == "Task" { toggle_task(&entry) } else { toggle(&hives, &m["folders"], &entry) }).map(Value::from),
        "startupRemove" => serde_json::from_value(m["entry"].clone()).map_err(text).and_then(|entry: Entry| {
            let backups = removal::backups(word("local"))?;
            if entry.group == "Task" { remove_task(&entry, &backups) } else { remove(&hives, &m["folders"], &entry, &backups, m["owner"].as_i64().unwrap_or(0) as isize) }
        }).map(Value::from),
        "autostartSet" => set_autostart(m["on"] == true, word("exe"), word("user")).map(Value::from),
        "autostartEnabled" => exists(TASK).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{HKEY, REG_VALUE_TYPE, RegSetValueExW};

    #[test]
    fn entries_are_listed_and_switched() {
        let id = std::process::id();
        let folder = std::env::temp_dir().join(format!("PulseStartupTest-{id}"));
        fs::create_dir_all(folder.join("folder")).unwrap();
        for file in ["desktop.INI", "Link.lnk"] {
            fs::write(folder.join(file), "").unwrap();
        }
        let folders = json!([folder, ""]);
        let parent = format!(r"Software\PulseTest-{id}");
        let current_user = RegKey::predef(HKEY_CURRENT_USER);
        let (root, _) = current_user.create_subkey(format!(r"{parent}\startup")).unwrap();
        let hives = ["user", "machine"].map(|name| root.create_subkey(name).unwrap().0);
        let set = |hive: &RegKey, path: &str, name: &str| hive.create_subkey(path).unwrap().0.set_value(name, &"x.exe").unwrap();
        set(&hives[0], RUN, "beta");
        set(&hives[0], RUN, ""); // the default value is not an entry
        set(&hives[0], RUN32, "Not read");
        set(&hives[1], RUN, "Beta");
        set(&hives[1], RUN32, "alpha");
        let long = "z".repeat(16_383);
        set(&hives[0], RUN, &long);
        assert_eq!(list(&hives, &folders).unwrap().last().unwrap().name, long);
        hives[0].open_subkey_with_flags(RUN, KEY_SET_VALUE).unwrap().delete_value(&long).unwrap();
        let odd = |key: &RegKey, name: &str| unsafe {
            RegSetValueExW(HKEY(key.raw_handle()), &HSTRING::from(name), 0, REG_VALUE_TYPE(100), Some(&[1])).ok().unwrap(); // a type Windows does not know
        };
        odd(&hives[0].open_subkey_with_flags(RUN, KEY_SET_VALUE).unwrap(), "beta");
        odd(&hives[0].create_subkey(format!(r"{APPROVED}\Run")).unwrap().0, "beta");
        let (states, _) = hives[1].create_subkey(format!(r"{APPROVED}\Run")).unwrap();
        states.set_raw_value("Beta", &RegValue { bytes: vec![7, 0], vtype: REG_BINARY }).unwrap();

        let entries = list(&hives, &folders).unwrap();
        let shown: Vec<_> = entries.iter().map(|e| (e.name.as_str(), e.scope.as_str(), e.group.as_str(), e.enabled, e.editable)).collect();
        assert_eq!(shown, [("alpha", EVERYONE, "Run32", true, true), ("beta", MINE, "Run", true, true), ("Beta", EVERYONE, "Run", false, false),
            ("Link.lnk", MINE, "StartupFolder", true, true)]);

        toggle(&hives, &folders, &entries[0]).unwrap();
        let state = || hives[1].open_subkey(format!(r"{APPROVED}\Run32")).unwrap().get_raw_value("alpha").unwrap();
        let time = |bytes: &[u8]| u64::from_le_bytes(bytes[4..].try_into().unwrap());
        assert!(state().vtype == REG_BINARY && state().bytes.len() == 12 && state().bytes[..4] == [3, 0, 0, 0]);
        assert!(time(&state().bytes) > 134_000_000_000_000_000, "2025 or later");
        assert!(toggle(&hives, &folders, &entries[0]).is_err(), "not the entry that was shown");
        assert!(toggle(&hives, &folders, &entries[2]).is_err(), "not editable");
        let entries = list(&hives, &folders).unwrap();
        assert!(!entries[0].enabled && entries[0].editable);
        toggle(&hives, &folders, &entries[0]).unwrap();
        assert_eq!(state().bytes, [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);

        let copies = folder.join("copies");
        fs::create_dir_all(&copies).unwrap();
        let gone = |item: &Entry| remove(&hives, &folders, item, copies.to_str().unwrap(), 0);
        let entries = list(&hives, &folders).unwrap();
        assert!(entries[0].command == "x.exe" && gone(&entries[2]).is_err() && gone(&Entry { enabled: false, ..serde_json::from_value(json!(entries[0])).unwrap() }).is_err());
        gone(&entries[0]).unwrap();
        assert!(hives[1].open_subkey(RUN32).unwrap().get_raw_value("alpha").is_err() && hives[1].open_subkey(format!(r"{APPROVED}\Run32")).unwrap().get_raw_value("alpha").is_err());
        assert!(gone(&entries[0]).is_err() && list(&hives, &folders).unwrap() == entries[1..]);
        let copy = fs::read(fs::read_dir(&copies).unwrap().next().unwrap().unwrap().path()).unwrap();
        let copy = String::from_utf16(&copy.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()).unwrap();
        assert_eq!(copy, format!("\u{FEFF}Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\{RUN32}]\r\n\"alpha\"=hex(1):78,00,2e,00,65,00,78,00,65,00,00,00\r\n"));

        let app = |family: &str, package: &str, task: &str, state: u32| {
            hives[0].create_subkey(format!(r"{APPS}\SystemAppData\{family}\Schemas")).unwrap().0.set_value("PackageFullName", &package).unwrap();
            hives[0].create_subkey(format!(r"{APPS}\SystemAppData\{family}\{task}")).unwrap().0.set_value("State", &state).unwrap();
        };
        for package in ["Maker.Chat_1_x64__abc", "Maker.Work_1_x64__abc"] {
            hives[0].create_subkey(format!(r"{APPS}\Repository\Packages\{package}")).unwrap();
        }
        hives[0].open_subkey_with_flags(format!(r"{APPS}\Repository\Packages\Maker.Chat_1_x64__abc"), KEY_WRITE).unwrap().set_value("DisplayName", &"Chat").unwrap();
        app("Maker.Chat_abc", "Maker.Chat_1_x64__abc", "Start", 2);
        app("Maker.Work_abc", "Maker.Work_1_x64__abc", "Start", 3);
        app("Maker.Gone_abc", "Maker.Gone_1_x64__abc", "Start", 2); // was removed
        let chat = hives[0].open_subkey_with_flags(format!(r"{APPS}\SystemAppData\Maker.Chat_abc"), KEY_READ | KEY_WRITE).unwrap();
        let shown = || list(&hives, &folders).unwrap().into_iter().filter(|e| e.group == "App").collect::<Vec<_>>();
        let state = |name: &str| hives[0].open_subkey(format!(r"{APPS}\SystemAppData\Maker.Chat_abc\Start")).unwrap().get_value::<u32, _>(name).unwrap();
        assert!(!shown()[0].enabled, "was never opened");
        chat.set_value("WasEverActivated", &1u32).unwrap();
        let entries = shown();
        assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.enabled, e.editable)).collect::<Vec<_>>(), [("Chat", true, true), ("Maker.Work", false, false)]);
        toggle(&hives, &folders, &entries[0]).unwrap();
        assert!(state("State") == 1 && state("LastDisabledTime") > 1_700_000_000);
        assert!(toggle(&hives, &folders, &entries[0]).is_err(), "not the entry that was shown");
        assert!(toggle(&hives, &folders, &entries[1]).is_err(), "a policy decides");
        assert!(gone(&shown()[0]).is_err(), "goes with the app");
        toggle(&hives, &folders, &shown()[0]).unwrap();
        assert!(state("State") == 2 && state("UserEnabledStartupOnce") == 1);

        current_user.delete_subkey_all(format!(r"{parent}\startup")).unwrap();
        let _ = current_user.delete_subkey(&parent); // stays while another test has a key there
        fs::remove_dir_all(folder).unwrap();
    }

    /// TASK_VALIDATE_ONLY registers nothing.
    #[test]
    fn windows_accepts_the_task() {
        let user = format!(r"{}\{}", std::env::var("USERDOMAIN").unwrap(), std::env::var("USERNAME").unwrap());
        register("PulseTest", &task_xml(r"D:\R&D <x>\a.exe", &user), TASK_VALIDATE_ONLY).unwrap();
        assert!(register("PulseTest", "<Task>", TASK_VALIDATE_ONLY).unwrap_err().starts_with("автозапуск: "));
        assert!(!exists("PulseTest").unwrap());
    }

    #[test]
    fn the_task_is_escaped() {
        let xml = task_xml(r"D:\R&D <x>\a.exe", r"PC\o'user");
        assert!(xml.contains(r"<Command>D:\R&amp;D &lt;x&gt;\a.exe</Command>") && xml.contains(r"<WorkingDirectory>D:\R&amp;D &lt;x&gt;</WorkingDirectory>"));
        assert!(xml.matches(r"<UserId>PC\o&apos;user</UserId>").count() == 2 && xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn tasks_are_named_and_sorted_by_their_start() {
        assert_eq!(when(&[TASK_TRIGGER_WEEKLY, TASK_TRIGGER_LOGON]), Some(""));
        assert_eq!(when(&[TASK_TRIGGER_DAILY, TASK_TRIGGER_TIME]), Some("Каждый день"));
        assert_eq!(when(&[]), None);
        assert_eq!(task_name("NvDriverUpdateCheckDaily_{B2FE1952-0186}"), "NvDriverUpdateCheckDaily");
        assert_eq!(task_name("Firefox Background Update S-1-5-21-32 308046"), "Firefox Background Update");
        assert_eq!(task_name("{B2FE1952-0186}"), "{B2FE1952-0186}");
    }

    #[test]
    fn a_missing_program_is_seen() {
        for there in [r"%windir%\System32\cmd.exe /c x", r#""C:\Windows\System32\cmd.exe" /c"#, "cmd.exe", r"C:\nowhere\run.bat x", r"\\server\x.exe", ""] {
            assert!(!missing(there), "{there}");
        }
        for gone in [r#""C:\no such\a.exe" -x"#, r"C:\no such\a.EXE -x", "C:/no such/a.exe", r#""C:\no such\a.bat""#] {
            assert!(missing(gone), "{gone}");
        }
    }

    /// Reads the real list, switches and deletes a task of its own that would start in 2099.
    #[test]
    #[ignore]
    fn a_real_task_is_switched() {
        let folder = std::env::temp_dir().join(format!("PulseTaskTest-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let name = format!(r"PulseTest-{}\Example", std::process::id()); // in a folder of the scheduler
        let xml = task_xml(r"C:\Windows\System32\whoami.exe", &format!(r"{}\{}", std::env::var("USERDOMAIN").unwrap(), std::env::var("USERNAME").unwrap()))
            .replace("HighestAvailable", "LeastPrivilege");
        let (head, tail) = (xml.split_once("<LogonTrigger>").unwrap().0, xml.split_once("</LogonTrigger>").unwrap().1);
        register(&name, &format!("{head}<TimeTrigger><StartBoundary>2099-01-01T00:00:00</StartBoundary><Enabled>true</Enabled></TimeTrigger>{tail}"), TASK_CREATE_OR_UPDATE).unwrap();
        let own = || on_com_thread(tasks).unwrap().unwrap().into_iter().find(|e| e.id == format!(r"\{name}")).unwrap();
        let before = own();
        let first = toggle_task(&before);
        let (off, stale) = (own(), toggle_task(&before));
        let second = toggle_task(&off);
        let after = own();
        let removed = remove_task(&after, folder.to_str().unwrap());
        let left = exists(&name).unwrap();
        if left {
            change_task(&["/Delete", "/TN", &name, "/F"]).unwrap();
        }
        on_com_thread(|| unsafe { scheduler().unwrap().1.DeleteFolder(&BSTR::from(name.split('\\').next().unwrap()), 0) }).unwrap().unwrap();
        let copy = fs::read(fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path()).unwrap();
        fs::remove_dir_all(&folder).unwrap();
        assert!(removed.is_ok() && !left && copy[..2] == [0xFF, 0xFE] && copy.len() > 1000, "{removed:?}");
        assert!(first.is_ok() && second.is_ok() && stale.is_err());
        assert!(before.enabled && !off.enabled && after == before && before.when == "По времени" && before.command.ends_with("whoami.exe --tray"));
        for e in all(&[RegKey::predef(HKEY_CURRENT_USER), RegKey::predef(HKEY_LOCAL_MACHINE)], &json!(["", ""])).unwrap() {
            println!("{} | {} | {} | {} | {} | {} | {}", e.name, e.group, e.enabled, e.editable, e.missing, e.when, e.command);
        }
    }

    #[test]
    fn schtasks_errors_are_readable() {
        let (code, error) = schtasks(&["/Query", "/TN", &format!("PulseTest-{}", std::process::id())]).unwrap();
        println!("{code} {error}");
        assert!(code != 0 && !error.is_empty() && !error.contains(['\u{FFFD}', '\0']));
    }
}
