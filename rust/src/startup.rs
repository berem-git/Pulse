//! «Автозагрузка»: the Run keys and startup folders with the switches of Windows, and Pulse's own logon task.
use crate::disk::{Res, compare_names};
use crate::launcher::scheduler;
use crate::programs::on_com_thread;
use crate::removal::{self, system_directory};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::System::TaskScheduler::{TASK_CREATE_OR_UPDATE, TASK_CREATION, TASK_LOGON_INTERACTIVE_TOKEN};
use windows::core::{BSTR, VARIANT};
use winreg::enums::*;
use winreg::{RegKey, RegValue};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const MINE: &str = "Мой профиль";
const EVERYONE: &str = "Все пользователи";

#[derive(PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    name: String,
    scope: String,
    group: String,
    enabled: bool,
    editable: bool,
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
        let groups = [("Run", value_names(hive, RUN)?), ("Run32", run32), ("StartupFolder", file_names(folders[i].as_str().unwrap_or_default())?)];
        for (group, names) in groups {
            let states = found(hive.open_subkey(format!(r"{APPROVED}\{group}")))?;
            for name in names.into_iter().filter(|name| !name.is_empty()) {
                // One value of an unknown type must not hide the whole list.
                let state = states.as_ref().and_then(|key| key.get_raw_value(&name).ok())
                    .filter(|v| matches!(v.vtype, REG_BINARY | REG_NONE | REG_DWORD_BIG_ENDIAN)).map(|v| v.bytes);
                let enabled = state.as_ref().and_then(|s| s.first()).is_none_or(|first| first % 2 == 0);
                let editable = state.is_none_or(|s| s.len() == 12 && matches!(s[0], 2 | 3));
                entries.push(Entry { name, scope: scope.into(), group: group.into(), enabled, editable });
            }
        }
    }
    let wide = |e: &Entry| e.name.encode_utf16().collect::<Vec<_>>();
    // The same name in another case: small letters first.
    entries.sort_by(|a, b| compare_names(&wide(a), &wide(b)).then_with(|| b.name.cmp(&a.name)));
    Ok(entries)
}

fn toggle(hives: &[RegKey; 2], folders: &Value, item: &Entry) -> Res<()> {
    if !item.editable || !list(hives, folders)?.contains(item) {
        return Err("Обновите список автозагрузки.".into());
    }
    let hive = &hives[usize::from(item.scope != MINE)];
    let (states, _) = hive.create_subkey_with_flags(format!(r"{APPROVED}\{}", item.group), KEY_READ | KEY_WRITE).map_err(text)?;
    let mut bytes = vec![0; 12];
    bytes[0] = if item.enabled { 3 } else { 2 };
    if item.enabled {
        // FILETIME: when it was switched off.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(text)?.as_nanos() / 100 + 116_444_736_000_000_000;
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
        "startupList" => list(&hives, &m["folders"]).map(|entries| json!(entries)),
        "startupToggle" => serde_json::from_value(m["entry"].clone()).map_err(text).and_then(|entry| toggle(&hives, &m["folders"], &entry)).map(Value::from),
        "autostartSet" => set_autostart(m["on"] == true, word("exe"), word("user")).map(Value::from),
        "autostartEnabled" => exists(TASK).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::{HKEY, REG_VALUE_TYPE, RegSetValueExW};
    use windows::Win32::System::TaskScheduler::TASK_VALIDATE_ONLY;
    use windows::core::HSTRING;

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
    fn schtasks_errors_are_readable() {
        let (code, error) = schtasks(&["/Query", "/TN", &format!("PulseTest-{}", std::process::id())]).unwrap();
        println!("{code} {error}");
        assert!(code != 0 && !error.is_empty() && !error.contains(['\u{FFFD}', '\0']));
    }
}
