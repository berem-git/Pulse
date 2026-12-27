//! The program itself: command line, start and end. The window is in window.rs, its page in web.rs and page.rs, the settings in settings.rs,
//! what the sections «Мониторинг», «Диски», «Программы» and the like do for the page in tools.rs.
use crate::disk::Res;
use crate::{board, cards, cleanup, launcher, look, monitor, pcinfo, programs, removal, screen, startup, tweaks, winget};
use page::App;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetErrorMode};
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{GUID, HSTRING, Owned, PWSTR, w};

mod gpu;
mod limits;
mod persona;
mod page;
mod settings;
mod tools;
mod updates;
mod web;
mod window;

/// Where Pulse.exe, wwwroot, lcd and config.json are.
fn folder() -> &'static Path {
    static FOLDER: LazyLock<PathBuf> = LazyLock::new(|| exe().parent().map(PathBuf::from).unwrap_or_default());
    &FOLDER
}

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// "" when there is no such folder.
fn known(id: &GUID) -> String {
    unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.map(webview2_com::take_pwstr).unwrap_or_default()
}

/// The folders the sections work in.
fn folders() -> Value {
    json!({ "local": known(&FOLDERID_LocalAppData), "low": known(&FOLDERID_LocalAppDataLow), "roaming": known(&FOLDERID_RoamingAppData),
        "windows": known(&FOLDERID_Windows), "programData": known(&FOLDERID_ProgramData) })
}

/// "PC\User"
fn user() -> String {
    let mut name = [0; 512];
    let mut length = name.len() as u32;
    let known = unsafe { GetUserNameExW(NameSamCompatible, PWSTR(name.as_mut_ptr()), &mut length) }.as_bool();
    if known { String::from_utf16_lossy(&name[..length as usize]) } else { String::new() }
}

/// One command of a section.
fn core(op: &str, m: Value) -> Res<Value> {
    [removal::call, startup::call, tweaks::call, look::call, winget::call, programs::call, launcher::call, pcinfo::call, monitor::call].iter().find_map(|call| call(op, &m))
        .unwrap_or(Err("Неизвестная команда.".into()))
}

/// The name of an object other copies of Pulse look for. A test copy has its own and runs without administrator rights.
fn shared_name(name: &str) -> HSTRING {
    HSTRING::from(if testing() { format!("PulseTest.{name}") } else { format!("Pulse.{name}") })
}

fn testing() -> bool {
    cfg!(debug_assertions) && std::env::var_os("PULSE_TEST").is_some()
}

pub fn run() -> i32 {
    // An empty card reader is an error, not a message box.
    unsafe { SetErrorMode(SEM_FAILCRITICALERRORS) };
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let admin = unsafe { IsUserAnAdmin() }.as_bool();
    match args[..] {
        ["--selftest"] => return report(selftest()),
        ["--check-system"] => return report(core("systemCards", json!({})).map(|cards| serde_json::to_string(&tools::ordered(cards)).unwrap_or_default())),
        ["--check-tools"] => return report(check_tools()),
        // The workers run with the rights of a normal user.
        ["--user-uninstall", identity] => return if admin { 5 } else { exit_code(core("appStart", json!({ "identity": identity }))) },
        ["--user-launch", payload] => {
            let request = || serde_json::from_slice::<Value>(&settings::unbase64(payload)?).map_err(|e| e.to_string());
            return if admin { 5 } else { exit_code(request().and_then(|request| core("programWorker", json!({ "request": request })))) };
        }
        _ => {}
    }
    if !admin && !testing() {
        // The same arguments as this copy got.
        let started = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(exe().as_path()), PathGetArgsW(GetCommandLineW()), None, SW_SHOWNORMAL) };
        return if started.0 as isize > 32 { 0 } else { 1 };
    }
    match args[..] {
        ["--check-sensors"] => return report(Ok(format!("{}\n{}", board::check(), cards::check()))),
        ["--gpu-guard", process] => return gpu::guard(|| if let Ok(process) = process.parse() { wait_for_exit(process, INFINITE); }),
        ["--lcdprobe", file] => return screen::probe(Path::new(file)),
        ["--after-exit", process, ..] => if let Ok(process) = process.parse() && !wait_for_exit(process, 30_000) {
            return 1;
        },
        _ => {}
    }
    // This thread drives the fans: under full load one read of the sensors took up to 50 s.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
    start(admin, args.contains(&"--tray"), args.contains(&"--restart"))
}

fn report(result: Res<String>) -> i32 {
    match result {
        Ok(text) => { println!("{text}"); 0 }
        Err(text) => { println!("{text}"); 1 }
    }
}

fn exit_code(result: Res<Value>) -> i32 {
    result.ok().and_then(|code| code.as_i64()).unwrap_or(87) as i32 // ERROR_INVALID_PARAMETER
}

/// Parts of the program answer and its files are in place. The logic is checked by `cargo test`.
fn selftest() -> Res<String> {
    for file in ["index.html", "programs.css", "studio.css", "programs.js", "studio.js", "disks.js", "tools.js", "tweaks.js", "look.js", "gpu.js", "limits.js", "icon.png", "scenes/0.png", "weather/landscapes.png", "weather/banks.png",
        "weather/winter.png"] {
        if !folder().join("wwwroot").join(file).is_file() {
            return Err(format!("selftest: нет файла wwwroot/{file}"));
        }
    }
    for (op, m) in [("appList", json!({})), ("startupList", json!({ "folders": startup_folders() })), ("tweakRows", json!({})), ("programTopology", json!({})), ("systemCards", json!({}))] {
        if core(op, m).map_err(|e| format!("selftest: {op}: {e}"))?.as_array().is_none() {
            return Err(format!("selftest: {op}: нет ответа"));
        }
    }
    Ok("selftest ok".into())
}

fn check_tools() -> Res<String> {
    let (cards, drives) = (core("systemCards", json!({}))?, core("driveCards", json!({}))?);
    let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let word = |value: &Value| value.as_str().map_or_else(|| if value.is_null() { String::new() } else { value.to_string() }, String::from);
    let (cards, drives) = (rows(&cards), rows(&drives));
    let mut text = format!("System cards: {}, drives: {}", cards.len(), drives.len());
    for drive in &drives {
        let fields: Vec<_> = rows(&drive["fields"]).iter().map(|field| word(&field[1])).collect();
        text += &format!("\n{} · {}", word(&drive["title"]), fields.join(" · "));
    }
    let found = cleanup::scan(&json!({ "days": 7, "oldCacheOnly": false, "folders": folders(), "system": true }), &mut |_| true)?;
    for group in rows(&found) {
        text += &format!("\n{}: {} files, {} bytes", word(&group["category"]), word(&group["count"]), word(&group["bytes"]));
    }
    if cards.is_empty() || drives.is_empty() { Err(text) } else { Ok(text) }
}

fn startup_folders() -> Value {
    json!([known(&FOLDERID_Startup), known(&FOLDERID_CommonStartup)])
}

/// False when it still runs after so many ms.
fn wait_for_exit(process: u32, ms: u32) -> bool {
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, process) else { return true };
        let process = Owned::new(process);
        WaitForSingleObject(*process, ms) == WAIT_OBJECT_0
    }
}

fn start(admin: bool, hidden: bool, restart: bool) -> i32 {
    unsafe {
        // Two copies would fight over the same fans.
        let single = CreateMutexW(None, true, &shared_name("SingleInstance"));
        if single.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            let signal = |name: &str| OpenEventW(EVENT_MODIFY_STATE, false, &shared_name(name)).and_then(|event| SetEvent(*Owned::new(event)));
            if restart {
                return if signal("Restart").is_ok() { 0 } else { 2 };
            }
            if !hidden { // started by Windows at logon otherwise: stay in the tray
                // Opened again by hand: bring up the running copy's window instead. This copy got focus from the user's click;
                // it lets the running one take it, or its window opens behind others.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                if signal("Show").is_err() {
                    MessageBoxW(None, w!("Программа уже запущена — она в трее."), w!("Pulse"), MB_OK);
                }
            }
            return 1;
        }
        let event = |name: &str| CreateEventW(None, false, false, &shared_name(name));
        let (Ok(show), Ok(again)) = (event("Show"), event("Restart")) else { return 1 };
        let events = [show.0 as isize, again.0 as isize];
        let _ = OleInitialize(None);
        if admin && !hidden && !testing() {
            updates::offer_pawnio();
        }
        if let Err(e) = window::create(folder()) {
            MessageBoxW(None, &HSTRING::from(e.message()), w!("Pulse"), MB_ICONERROR);
            return 1;
        }
        let _end = End; // a panic below gives the fans back too
        if !hidden {
            web::load(); // starts while the hardware is looked for
        }
        let _ = crate::shared::LISTENER.set(|text, done, total| web::working(text, done, total, false));
        App::start(admin);
        window::tray(NIM_ADD, None);
        std::thread::spawn(move || loop {
            let message = match WaitForMultipleObjects(&events.map(|event| windows::Win32::Foundation::HANDLE(event as _)), false, INFINITE).0 {
                0 => window::SHOW,
                1 => window::RESTART,
                _ => return,
            };
            let _ = PostMessageW(window::handle(), message, None, None);
        });
        if !hidden {
            window::show();
        }
        window::run_messages();
    }
    0
}

struct End;
impl Drop for End {
    fn drop(&mut self) { close() }
}

/// Gives the hardware back: the fans first. Safe to call again.
fn close() {
    if let Some(app) = window::APP.with(|app| app.try_borrow_mut().ok().and_then(|mut app| app.take())) {
        app.close();
        web::unload();
        window::tray(NIM_DELETE, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_and_folders_are_known() {
        assert!(user().contains('\\'), "{}", user());
        let folders = folders();
        assert!(folders.as_object().unwrap().values().all(|path| Path::new(path.as_str().unwrap()).is_dir()), "{folders}");
    }
}
