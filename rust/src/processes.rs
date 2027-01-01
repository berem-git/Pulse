//! «Процессы»: what runs at this moment, together for every program, and the end of a program. «Оптимизация» takes from here what runs in the background.
use crate::board::NtQuerySystemInformation;
use crate::disk::Res;
use crate::programs::windowed;
use crate::removal::wide;
use crate::shared::process_path;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::Threading::{
    IsProcessCritical, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, HWND_MESSAGE};
use windows::core::{HSTRING, Owned, PCWSTR, w};

/// «Оптимизация»: the file, a part of its path, "junk" or the setting it goes with, and what it is.
const KNOWN: &[(&str, &str, &str, &str)] = &[
    ("widgetservice.exe", r"\windowsapps\", "widgetsApp", "Виджеты Windows"),
    ("widgetboard.exe", r"\windowsapps\", "widgetsApp", "Виджеты Windows"),
    ("widgets.exe", r"\windowsapps\", "widgetsApp", "Виджеты Windows"),
    ("microsoftstartfeedprovider.exe", r"\windowsapps\", "widgetsApp", "Лента новостей для виджетов"),
    ("phoneexperiencehost.exe", r"\windowsapps\", "phoneApp", "Связь с телефоном"),
    ("crossdeviceservice.exe", r"\windowsapps\", "phoneApp", "Связь с телефоном"),
    ("msedge.exe", r"\microsoft\edge", "edgeBackground", "Microsoft Edge без открытого окна"),
    ("microsoftedgeupdate.exe", r"\microsoft\edgeupdate\", "junk", "Проверяет обновления Edge, запустится сама по расписанию"),
    ("googleupdate.exe", r"\google\", "junk", "Проверяет обновления Google, запустится сама по расписанию"),
    ("updater.exe", r"\google\", "junk", "Проверяет обновления Google, запустится сама по расписанию"),
    ("googlecrashhandler.exe", r"\google\", "junk", "Отчёты об ошибках Google"),
    ("googlecrashhandler64.exe", r"\google\", "junk", "Отчёты об ошибках Google"),
    ("adobearm.exe", r"\adobe\", "junk", "Проверяет обновления Adobe Acrobat"),
    ("armsvc.exe", r"\adobe\", "junk", "Проверяет обновления Adobe Acrobat"),
    ("jusched.exe", r"\java\", "junk", "Проверяет обновления Java"),
    ("jucheck.exe", r"\java\", "junk", "Проверяет обновления Java"),
    ("auepmaster.exe", r"\amd\", "junk", "Статистика для AMD"),
    ("esrv.exe", r"\intel\", "junk", "Статистика для Intel"),
    ("esrv_svc.exe", r"\intel\", "junk", "Статистика для Intel"),
    ("touchpointanalyticsclientservice.exe", r"\hp", "junk", "Статистика для HP"),
    ("nvtelemetrycontainer.exe", r"\nvidia corporation\", "junk", "Статистика для NVIDIA"),
    ("mailruupdater.exe", r"\mail.ru\", "junk", "Проверяет обновления Mail.ru"),
    ("browser_assistant.exe", r"\opera", "junk", "Помощник браузера Opera"),
];
/// What is lost with a program the user is asked about.
const LOST: &[(&str, &str)] = &[
    ("onedrive.exe", "Файлы перестанут синхронизироваться, пока OneDrive не запустится снова."),
    ("nvidia overlay.exe", "Перестанут работать Alt + Z, запись игр и фильтры NVIDIA."),
    ("nvsphelper64.exe", "Перестанут работать Alt + Z, запись игр и фильтры NVIDIA."),
    ("ms-teams.exe", "Не придут сообщения и звонки."),
    ("olk.exe", "Не придут письма и напоминания."),
    ("telegram.exe", "Не придут сообщения и звонки."),
    ("discord.exe", "Не придут сообщения и звонки."),
    ("whatsapp.exe", "Не придут сообщения и звонки."),
    ("steam.exe", "Прервутся загрузки. Если игра из Steam запущена, она может закрыться."),
    ("epicgameslauncher.exe", "Прервутся загрузки. Если игра из Epic Games запущена, она может закрыться."),
];
/// Never offered: a game closes without its anti-cheat, the settings of the card go with its containers, the look of Windows with Windhawk, and WebView2 is
/// the page of several programs at once, the search of Windows among them.
const KEPT: &[&str] = &["vgtray.exe", "vgc.exe", "easyanticheat.exe", "easyanticheat_eos.exe", "beservice.exe", "faceitservice.exe", "nvcontainer.exe", "gamingservices.exe",
    "gamingservicesnet.exe", "xboxservice.exe", "gameinputredistservice.exe", "tabtip.exe", "windhawk.exe", "windhawk-mod.exe", "pulse.exe", "msedgewebview2.exe"];
/// Bytes: an unknown program below that is not worth a question.
const LITTLE: u64 = 10 << 20;

struct Process {
    id: u32,
    parent: u32,
    created: i64,
    name: String,
    session: u32,
    time: i64, // of the processor, in 100 ns
    memory: u64,
}

#[derive(Serialize)]
struct Program {
    id: String,
    name: String,
    file: String,
    path: String,
    count: usize,
    cpu: Option<f32>, // %, None: the first reading
    memory: u64,
    windows: bool, // a part of Windows: only shown
    own: bool,     // Pulse with its page
    service: bool, // works without a window, Windows may start it again
    ends: bool,
    #[serde(skip)]
    helper: bool, // started by another program outside Windows
    #[serde(skip)]
    processes: Vec<u32>,
}

/// A program in the background, for «Оптимизация».
#[derive(Serialize)]
struct Idle<'a> {
    id: &'a str,
    name: &'a str,
    hint: &'a str,
    mark: &'a str, // "junk", "ask" or the setting it goes with
    memory: u64,
}

type Key = (u32, i64); // Windows gives the number of a process that has ended to a new one

#[derive(Default)]
struct Seen {
    times: Option<(Instant, HashMap<Key, i64>)>,
    about: HashMap<Key, (String, bool)>,
    names: HashMap<String, String>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// All of them with one question to Windows: no process is opened.
fn snapshot() -> Res<Vec<Process>> {
    const PROCESSES: i32 = 5;
    const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;
    let mut data = vec![0u64; 1 << 17];
    loop {
        let mut length = 0;
        match unsafe { NtQuerySystemInformation(PROCESSES, data.as_mut_ptr().cast(), size_of_val(&data[..]) as u32, &mut length) } {
            0 => break,
            TOO_SMALL => data = vec![0; length as usize / 8 + 8192], // new ones may start meanwhile
            status => return Err(format!("Windows не отдаёт список процессов (код {status:X}).")),
        }
    }
    let (mut list, mut at) = (vec![], 0);
    loop {
        // SAFETY: Windows has filled the block with a chain of these records, each aligned to 8 bytes; the names lie in the same block.
        let entry = unsafe { &*data.as_ptr().byte_add(at).cast::<SYSTEM_PROCESS_INFORMATION>() };
        let name = if entry.ImageName.Buffer.is_null() { String::new() } else {
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(entry.ImageName.Buffer.0, entry.ImageName.Length as usize / 2) })
        };
        // The private working set, three more numbers, the start, the time in programs and in Windows.
        let number = |i: usize| i64::from_le_bytes(entry.Reserved1[i * 8..][..8].try_into().unwrap());
        let id = entry.UniqueProcessId.0 as usize as u32;
        if id != 0 { // the idle time
            list.push(Process { id, parent: entry.Reserved2 as usize as u32, created: number(3), name, session: entry.SessionId, time: number(4) + number(5), memory: number(0) as u64 });
        }
        if entry.NextEntryOffset == 0 {
            return Ok(list);
        }
        at += entry.NextEntryOffset as usize;
    }
}

/// The file, and whether this process may be ended: Windows stops with a blue screen without a critical one.
fn about(id: u32) -> (String, bool) {
    let mut critical = BOOL(1);
    let ends = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, false, id)
            .is_ok_and(|process| IsProcessCritical(*Owned::new(process), &mut critical).is_ok() && !critical.as_bool())
    };
    (process_path(id).filter(|path| path.get(1..2) == Some(":")).unwrap_or_default(), ends)
}

/// The browser that draws the page of Pulse; it names its window after its folder.
pub(crate) fn page_window() -> Option<HWND> {
    let folder = std::env::current_exe().ok()?.with_file_name(r"WebView2Data\EBWebView");
    unsafe { FindWindowExW(HWND_MESSAGE, None, w!("Chrome_MessageWindow"), &HSTRING::from(folder.as_path())) }.ok().filter(|window| !window.is_invalid())
}

/// `about` for every process, `own`: the number of this one, `page`: of the browser with its page, 0 without one, `windows`: the folder of Windows.
fn grouped(list: &mut [Process], own: u32, page: u32, windows: &str, mut about: impl FnMut(&Process) -> (String, bool)) -> Vec<Program> {
    list.sort_by_key(|p| p.created); // parents first
    let windows = format!(r"{}\", windows.to_lowercase());
    let mut family: HashMap<u32, i64> = HashMap::new();
    let mut found: HashMap<String, usize> = HashMap::new();
    let mut programs: Vec<Program> = vec![];
    let mut places: HashMap<u32, (i64, usize)> = HashMap::new();
    let mut home = String::new(); // the file of Pulse
    for p in list.iter() {
        let (path, ends) = about(p);
        let lower = path.to_lowercase();
        // The page of Pulse runs in WebView2, as that of many programs: its processes are not to be ended together with theirs. Nor is the other process of Pulse, which draws the wallpaper.
        // The parent says it only without administrator rights: with them Explorer starts the browser.
        let mine = p.id == own || p.id == page || !path.is_empty() && lower == home || p.name.eq_ignore_ascii_case("msedgewebview2.exe") && family.get(&p.parent).is_some_and(|&born| born <= p.created);
        if p.id == own {
            home = lower.clone();
        }
        if mine {
            family.insert(p.id, p.created);
        }
        let id = if mine { "pulse".into() } else if path.is_empty() { format!("?{}", p.name) } else { lower.clone() };
        let at = *found.entry(id.clone()).or_insert_with(|| {
            programs.push(Program {
                id, name: String::new(), file: if mine { "Pulse.exe".into() } else { p.name.clone() }, windows: !mine && (path.is_empty() || lower.starts_with(&windows)), path,
                count: 0, cpu: None, memory: 0, own: mine, service: true, ends: true, helper: false, processes: vec![],
            });
            programs.len() - 1
        });
        places.insert(p.id, (p.created, at));
        let helper = places.get(&p.parent).is_some_and(|&(born, parent)| parent != at && born <= p.created && !programs[parent].windows);
        let program = &mut programs[at];
        program.helper |= helper;
        program.count += 1;
        program.memory += p.memory;
        program.service &= p.session == 0;
        program.ends &= ends && !program.windows && !program.own;
        program.processes.push(p.id);
    }
    programs
}

fn read(seen: &mut Seen) -> Res<Vec<Program>> {
    const OLD: f64 = 10.0; // s: the page was away, a mean over that time says nothing
    let (mut list, now) = (snapshot()?, Instant::now());
    let mut known = HashMap::new();
    let windows = crate::removal::expand("%SystemRoot%");
    let mut page = 0;
    if let Some(window) = page_window() {
        unsafe { GetWindowThreadProcessId(window, Some(&mut page)) };
    }
    let mut programs = grouped(&mut list, std::process::id(), page, &windows, |p| {
        let key = (p.id, p.created);
        let about = seen.about.remove(&key).unwrap_or_else(|| about(p.id));
        known.insert(key, about.clone());
        about
    });
    seen.about = known; // without those that have ended
    let times: HashMap<Key, i64> = list.iter().map(|p| ((p.id, p.created), p.time)).collect();
    let before = seen.times.replace((now, times)).map(|(then, times)| (now.duration_since(then).as_secs_f64(), times)).filter(|(passed, _)| (0.2..OLD).contains(passed));
    if let Some((passed, before)) = before {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let used: HashMap<u32, i64> = list.iter().map(|p| (p.id, before.get(&(p.id, p.created)).map_or(0, |then| p.time - then))).collect();
        for program in &mut programs {
            let time: i64 = program.processes.iter().map(|id| used[id]).sum();
            program.cpu = Some((time as f64 / 1e7 / passed / threads * 100.0).clamp(0.0, 100.0) as f32);
        }
    }
    for program in &mut programs {
        program.name = if program.own { "Pulse".into() } else if program.path.is_empty() { program.file.clone() } else {
            seen.names.entry(program.id.clone()).or_insert_with(|| file_text(&program.path, "FileDescription").unwrap_or_else(|| Path::new(&program.file).file_stem().unwrap_or_default().to_string_lossy().into())).clone()
        };
    }
    Ok(programs)
}

/// What the maker wrote into the file. FileDescription: «Steam Client WebHelper», as in the Task Manager.
pub(crate) fn file_text(path: &str, field: &str) -> Option<String> {
    let path = wide(path);
    let path = PCWSTR(path.as_ptr());
    unsafe {
        let size = GetFileVersionInfoSizeW(path, None);
        let mut data = vec![0u8; size as usize];
        if size == 0 || GetFileVersionInfoW(path, 0, size, data.as_mut_ptr().cast()).is_err() {
            return None;
        }
        let value = |name: PCWSTR| {
            let (mut value, mut length) = (std::ptr::null_mut(), 0);
            (VerQueryValueW(data.as_ptr().cast(), name, &mut value, &mut length).as_bool() && length > 0 && !value.is_null()).then_some((value.cast::<u16>(), length as usize))
        };
        let (language, _) = value(w!(r"\VarFileInfo\Translation")).filter(|(_, bytes)| *bytes >= 4)?;
        let name = wide(&format!(r"\StringFileInfo\{:04x}{:04x}\{field}", language.read_unaligned(), language.add(1).read_unaligned()));
        let (text, length) = value(PCWSTR(name.as_ptr()))?;
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
        Some(text.trim_matches(['\0', ' ']).to_string()).filter(|text| !text.is_empty())
    }
}

/// Ends all processes of a program as they are at this moment.
fn end(programs: &[Program], id: &str) -> Res<usize> {
    const WAIT: u32 = 2000;
    let program = programs.iter().find(|p| p.id == id).ok_or("Программа уже завершена.")?;
    if !program.ends {
        return Err("Эту программу Pulse не завершает: она нужна Windows.".into());
    }
    let mut left = None;
    for &process in &program.processes {
        let done = unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, process) else { continue }; // went with another one
            let handle = Owned::new(handle);
            if !process_path(process).is_some_and(|path| path.to_lowercase() == program.id) {
                continue; // the number belongs to another program by now
            }
            TerminateProcess(*handle, 1).map(|()| WaitForSingleObject(*handle, WAIT))
        };
        if let Err(e) = done && process_path(process).is_some() {
            left = Some(e.message());
        }
    }
    left.map_or(Ok(program.count), |e| Err(format!("«{}» завершилась не вся: {e}", program.name)))
}

/// The processes that show something: also an app of the Store, which lies inside a frame that belongs to Windows.
fn with_windows() -> BTreeSet<u32> {
    let mut pids = windowed();
    let mut frame = Default::default();
    unsafe {
        while let Ok(next) = FindWindowExW(None, frame, w!("ApplicationFrameWindow"), None) && !next.is_invalid() {
            frame = next;
            let mut pid = 0;
            if let Ok(app) = FindWindowExW(frame, None, w!("Windows.UI.Core.CoreWindow"), None) {
                GetWindowThreadProcessId(app, Some(&mut pid));
            }
            pids.insert(pid);
        }
    }
    pids
}

/// What may be closed without a trace on the screen. Only what `end` agrees to.
fn idle<'a>(programs: &'a [Program], shown: &BTreeSet<u32>) -> Vec<Idle<'a>> {
    programs.iter().filter(|p| p.ends && !p.processes.iter().any(|id| shown.contains(id))).filter_map(|p| {
        let file = p.file.to_lowercase();
        let (mark, hint) = match KNOWN.iter().find(|(name, part, ..)| *name == file && p.id.contains(part)) {
            Some(&(_, _, mark, hint)) => (mark, hint),
            None if p.service || p.helper || p.memory < LITTLE || KEPT.contains(&file.as_str()) => return None,
            None => ("ask", LOST.iter().find(|(name, _)| *name == file).map_or("Закроется вместе со всем, что делает в фоне. Несохранённое пропадёт.", |(_, hint)| hint)),
        };
        Some(Idle { id: &p.id, name: &p.name, hint, mark, memory: p.memory })
    }).collect()
}

/// {ended, memory, failed}. A program that has opened a window since then is left alone: the user is at work there.
fn end_many(programs: &[Program], shown: &BTreeSet<u32>, ids: &[&str]) -> Value {
    let (mut ended, mut memory, mut failed) = (0, 0, vec![]);
    for program in idle(programs, shown).iter().filter(|p| ids.contains(&p.id)) {
        match end(programs, program.id) {
            Ok(_) => (ended, memory) = (ended + 1, memory + program.memory),
            Err(e) => failed.push(e),
        }
    }
    json!({ "ended": ended, "memory": memory, "failed": failed })
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    if !matches!(op, "processList" | "processEnd" | "processIdle" | "processEndMany") {
        return None;
    }
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    let programs = match read(seen.get_or_insert_default()) {
        Ok(programs) => programs,
        Err(e) => return Some(Err(e)),
    };
    Some(match op {
        "processList" => Ok(json!(programs)),
        "processIdle" => Ok(json!(idle(&programs, &with_windows()))),
        "processEndMany" => Ok(end_many(&programs, &with_windows(), &m["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>())),
        _ => end(&programs, m["id"].as_str().unwrap_or_default()).map(Value::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;

    fn process(id: u32, parent: u32, created: i64, name: &str) -> Process {
        Process { id, parent, created, name: name.into(), session: 1, time: 0, memory: 10 }
    }

    #[test]
    fn processes_are_put_together_by_their_program() {
        let mut list = vec![process(7, 5, 3, "msedgewebview2.exe"), process(5, 1, 2, "Pulse.exe"), process(8, 1, 4, "msedgewebview2.exe"), process(9, 5, 1, "msedgewebview2.exe"),
            process(10, 1, 5, "svchost.exe"), process(11, 1, 6, "a.exe"), process(12, 11, 7, "A.exe"), process(13, 5, 8, "a.exe"), process(4, 0, 0, "System"), process(14, 1, 9, "guard.exe"),
            process(15, 1, 10, "Pulse.exe"), process(16, 15, 11, "msedgewebview2.exe"), // the wallpaper
            process(17, 1, 12, "msedgewebview2.exe"), process(18, 17, 13, "msedgewebview2.exe")]; // the page, started by Explorer
        let about = |p: &Process| match p.name.as_str() {
            "System" => (String::new(), false),
            "svchost.exe" => (r"C:\WINDOWS\System32\svchost.exe".into(), true),
            "guard.exe" => (r"D:\Guard\guard.exe".into(), false),
            name => (format!(r"D:\Apps\{name}"), true),
        };
        let programs = grouped(&mut list, 5, 17, r"C:\Windows", about);
        let shown: Vec<_> = programs.iter().map(|p| (p.id.as_str(), p.count, p.memory, p.windows, p.own, p.ends)).collect();
        assert_eq!(shown, [("?System", 1, 10, true, false, false), (r"d:\apps\msedgewebview2.exe", 2, 20, false, false, true), ("pulse", 6, 60, false, true, false),
            (r"c:\windows\system32\svchost.exe", 1, 10, true, false, false), (r"d:\apps\a.exe", 3, 30, false, false, true), (r"d:\guard\guard.exe", 1, 10, false, false, false)]);
        for id in ["?System", "pulse", r"c:\windows\system32\svchost.exe", r"d:\guard\guard.exe", "no such"] {
            assert!(end(&programs, id).is_err(), "{id}");
        }
    }

    #[test]
    fn only_what_shows_nothing_and_is_not_needed_is_offered() {
        let mut list = vec![process(4, 0, 0, "explorer.exe"), process(5, 4, 1, "Pulse.exe"), process(6, 5, 2, "child.exe"), process(10, 4, 3, "WidgetService.exe"), process(11, 4, 4, "updater.exe"),
            process(12, 4, 5, "updater.exe"), process(13, 4, 6, "chat.exe"), process(14, 13, 7, "chathelper.exe"), process(15, 4, 8, "editor.exe"), process(16, 4, 9, "vgtray.exe"),
            process(21, 4, 10, "guard.exe"), process(17, 4, 10, "msedgewebview2.exe"), process(22, 4, 14, "msedgewebview2.exe"), process(18, 1, 11, "database.exe"), process(19, 1, 12, "armsvc.exe"), process(20, 4, 13, "small.exe")];
        for p in &mut list {
            p.session = u32::from(!matches!(p.id, 18 | 19));
            p.memory = if p.id == 20 { 1 } else { LITTLE };
        }
        let about = |p: &Process| (match p.id {
            4 => r"C:\Windows\explorer.exe".into(),
            10 => r"C:\Program Files\WindowsApps\Web\WidgetService.exe".into(),
            11 => r"C:\Program Files (x86)\Google\GoogleUpdater\updater.exe".into(),
            19 => r"C:\Program Files (x86)\Common Files\Adobe\ARM\armsvc.exe".into(),
            _ => format!(r"D:\Apps\{}", p.name),
        }, p.id != 21);
        let programs = grouped(&mut list, 5, 17, r"C:\Windows", about);
        let offered = |shown: &[u32]| idle(&programs, &shown.iter().copied().collect()).iter().map(|p| (p.id.rsplit('\\').next().unwrap().to_string(), p.mark.to_string())).collect::<Vec<_>>();
        let found = [("widgetservice.exe", "widgetsApp"), ("updater.exe", "junk"), ("updater.exe", "ask"), ("chat.exe", "ask"), ("armsvc.exe", "junk")].map(|(file, mark)| (file.to_string(), mark.to_string()));
        assert_eq!(offered(&[15]), found, "not Windows, Pulse, the helper of another program, a window, an anti-cheat, a guarded one, a service or a small one");
        assert!(!offered(&[13, 15]).iter().any(|(file, _)| file == "chat.exe"));
        let nothing = end_many(&programs, &BTreeSet::from([13]), &["pulse", r"c:\windows\explorer.exe", r"d:\apps\chat.exe", r"d:\apps\chathelper.exe", r"d:\apps\vgtray.exe", r"d:\apps\guard.exe", r"d:\apps\msedgewebview2.exe"]);
        assert_eq!(nothing, json!({ "ended": 0, "memory": 0, "failed": [] }));
    }

    /// Starts two copies of a program of its own and ends only them.
    #[test]
    fn a_program_of_the_test_is_ended() {
        let folder = std::env::temp_dir().join(format!("PulseProcessTest-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("pulse-example.exe");
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &file).unwrap();
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut children = [0; 2].map(|_| std::process::Command::new(&file).args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null()).creation_flags(NO_WINDOW).spawn().unwrap());
        let mut seen = Seen::default();
        let programs = read(&mut seen).unwrap();
        assert!(programs.iter().all(|p| p.cpu.is_none()));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let programs = read(&mut seen).unwrap();
        let mine = programs.iter().find(|p| p.file == "pulse-example.exe").unwrap();
        assert!(mine.count == 2 && mine.memory > 100_000 && mine.ends && !mine.service && mine.cpu.is_some_and(|cpu| cpu < 50.0), "{} {} {:?}", mine.count, mine.memory, mine.cpu);
        assert_eq!(end(&programs, &mine.id), Ok(2));
        assert!(children.iter_mut().all(|child| child.wait().unwrap().code() == Some(1)));
        assert!(!read(&mut seen).unwrap().iter().any(|p| p.file == "pulse-example.exe"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Only reads.
    #[test]
    #[ignore]
    fn the_real_list() {
        let mut seen = Seen::default();
        let start = Instant::now();
        read(&mut seen).unwrap();
        println!("first {:?}", start.elapsed());
        std::thread::sleep(std::time::Duration::from_secs(1));
        let start = Instant::now();
        let mut programs = read(&mut seen).unwrap();
        println!("next {:?}", start.elapsed());
        programs.sort_by_key(|p| std::cmp::Reverse(p.memory));
        println!("{} processes, {} programs, {:.1} %", programs.iter().map(|p| p.count).sum::<usize>(), programs.len(), programs.iter().filter_map(|p| p.cpu).sum::<f32>());
        for p in &programs {
            println!("{} | {} | {} | {:.1} % | {} MB | {}{}{}{}", p.name, p.file, p.count, p.cpu.unwrap_or(-1.0), p.memory >> 20, if p.windows { "windows " } else { "" }, if p.own { "own " } else { "" },
                if p.service { "service " } else { "" }, if p.ends { "ends" } else { "" });
        }
        println!("\n«Оптимизация»");
        for p in idle(&programs, &with_windows()) {
            println!("{} | {} | {} MB | {} | {}", p.mark, p.name, p.memory >> 20, p.id, p.hint);
        }
    }
}
