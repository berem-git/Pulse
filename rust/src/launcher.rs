//! Starts a program on the chosen processor threads and keeps the profiles of «Программы».
use crate::cpu::{Cpu, hybrid, mask, topology};
use crate::disk::Res;
use crate::programs::{is_exe, is_file, on_com_thread};
use crate::removal::same;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, VARIANT_FALSE};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::*;
use windows::core::{BSTR, Error, GUID, HRESULT, HSTRING, Interface, Owned, PCWSTR, PWSTR, VARIANT};

/// As programs.json stores it; the aliases are for what comes from C#.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Profile {
    #[serde(alias = "path")]
    path: String,
    #[serde(alias = "priority")]
    priority: String,
    #[serde(alias = "threads")]
    threads: Vec<u32>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Store {
    cpus: Vec<Cpu>,
    profiles: Vec<Profile>,
}

/// The exit code of the worker and the text for the user.
type Failure = (i32, String);

/// The text of Windows for its error code.
fn message(code: i32) -> String {
    Some(HRESULT(code).message()).filter(|text| !text.is_empty()).unwrap_or_else(|| format!("Unknown error (0x{code:x})"))
}

fn failure(e: Error) -> Failure {
    let code = e.code().0 & 0xFFFF; // the errors below all come from GetLastError
    (code, message(code))
}

fn restrict(process: HANDLE, mask: usize) -> windows::core::Result<()> {
    // Keep apps that reset their own affinity inside this set. Let child processes leave the job.
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_AFFINITY | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
    limits.BasicLimitInformation.Affinity = mask;
    unsafe {
        // No KILL_ON_JOB_CLOSE: the limit survives the handle, together with the process.
        let job = Owned::new(CreateJobObjectW(None, PCWSTR::null())?);
        SetInformationJobObject(*job, JobObjectExtendedLimitInformation, &raw const limits as _, size_of_val(&limits) as u32)?;
        AssignProcessToJobObject(*job, process)?;
        SetProcessAffinityMask(process, mask)
    }
}

fn start(request: &Profile) -> Result<(), Failure> {
    const FILE_NOT_FOUND: i32 = 2;
    let invalid = |text: String| (87, text); // ERROR_INVALID_PARAMETER
    let path = &request.path;
    if !Path::new(path).is_absolute() || !is_exe(path) || !is_file(path) {
        return Err((FILE_NOT_FOUND, "Выберите существующий файл .exe.".into()));
    }
    let cpus = topology().map_err(invalid)?;
    let mask = if request.threads.is_empty() && cpus.is_empty() { 0 } else { mask(&cpus, &request.threads).map_err(invalid)? };
    let priority = match request.priority.as_str() {
        "default" => PROCESS_CREATION_FLAGS(0),
        "idle" => IDLE_PRIORITY_CLASS,
        "below" => BELOW_NORMAL_PRIORITY_CLASS,
        "normal" => NORMAL_PRIORITY_CLASS,
        "above" => ABOVE_NORMAL_PRIORITY_CLASS,
        "high" => HIGH_PRIORITY_CLASS,
        _ => return Err(invalid("Неизвестный приоритет.".into())),
    };
    let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let folder = HSTRING::from(Path::new(path).parent().unwrap_or(Path::new("")));
    let mut command: Vec<u16> = format!("\"{path}\"\0").encode_utf16().collect();
    let mut child = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(&HSTRING::from(path), PWSTR(command.as_mut_ptr()), None, None, false, CREATE_SUSPENDED | priority, None, &folder, &startup, &mut child)
            .map_err(failure)?;
        let (process, thread) = (Owned::new(child.hProcess), Owned::new(child.hThread));
        let limited = if mask != 0 { restrict(*process, mask) } else { Ok(()) };
        limited.and_then(|()| if ResumeThread(*thread) == u32::MAX { Err(Error::from_win32()) } else { Ok(()) }).map_err(|e| {
            let _ = TerminateProcess(*process, 1);
            failure(e)
        })
    }
}

/// The task scheduler and its root folder.
pub(crate) fn scheduler() -> windows::core::Result<(ITaskService, ITaskFolder)> {
    unsafe {
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let none = VARIANT::default();
        scheduler.Connect(&none, &none, &none, &none)?;
        let root = scheduler.GetFolder(&BSTR::from(r"\"))?;
        Ok((scheduler, root))
    }
}

/// Runs the program through a temporary task under the user's normal account: no triggers or saved credentials.
fn schedule(program: &str, folder: &str, arguments: &str, user: &str) -> Res<()> {
    const ACCESS: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)"; // only the system and administrators may touch the task
    let text = |e: Error| e.message();
    unsafe {
        let (scheduler, root) = scheduler().map_err(text)?;
        let none = VARIANT::default();
        let name = BSTR::from(format!("Pulse-Launch-{:032x}", GUID::new().map_err(text)?.to_u128()));
        let task = define(&scheduler, program, folder, arguments).map_err(text)?;
        let task = root.RegisterTaskDefinition(&name, &task, TASK_CREATE.0, &VARIANT::from(user), &none, TASK_LOGON_INTERACTIVE_TOKEN, &VARIANT::from(ACCESS))
            .map_err(text)?;
        let result = match task.Run(&none) {
            Err(e) if e.code().is_err() => Err(e.message()), // success without an instance is reported as an error too
            _ => wait(&task),
        };
        root.DeleteTask(&name, 0).map_err(text)?;
        result
    }
}

fn define(scheduler: &ITaskService, program: &str, folder: &str, arguments: &str) -> windows::core::Result<ITaskDefinition> {
    unsafe {
        let task = scheduler.NewTask(0)?;
        let settings = task.Settings()?;
        settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
        settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
        settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;
        settings.SetPriority(5)?;
        let action: IExecAction = task.Actions()?.Create(TASK_ACTION_EXEC)?.cast()?;
        action.SetPath(&BSTR::from(program))?;
        action.SetWorkingDirectory(&BSTR::from(folder))?;
        action.SetArguments(&BSTR::from(arguments))?;
        task.Principal()?.SetRunLevel(TASK_RUNLEVEL_LUA)?;
        Ok(task)
    }
}

/// Until the task has run; its result is the exit code of the worker.
fn wait(task: &IRegisteredTask) -> Res<()> {
    const HAS_NOT_RUN: i32 = 0x41303;
    const RUNNING: i32 = 0x41301;
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let (result, state) = unsafe { (task.LastTaskResult().map_err(|e| e.message())?, task.State().map_err(|e| e.message())?) };
        if state == TASK_STATE_READY && result != HAS_NOT_RUN && result != RUNNING {
            return if result == 0 { Ok(()) } else { Err(message(result)) };
        }
        if started.elapsed() > Duration::from_secs(20) {
            return Err("Не удалось подтвердить запуск программы.".into());
        }
    }
}

/// Profiles saved on another processor keep the priority and get all threads.
fn load(file: &str, cpus: &[Cpu]) -> Res<Vec<Profile>> {
    if !is_file(file) {
        return Ok(vec![]);
    }
    let text = fs::read_to_string(file).map_err(|e| e.to_string())?;
    let store: Store = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let all = |p: Profile| Profile { threads: cpus.iter().map(|c| c.id).collect(), ..p };
    Ok(if store.cpus == cpus { store.profiles } else { store.profiles.into_iter().map(all).collect() })
}

fn save(file: &str, cpus: &[Cpu], items: &[Profile]) -> Res<()> {
    let text = serde_json::to_vec(&Store { cpus: cpus.to_vec(), profiles: items.to_vec() }).map_err(|e| e.to_string())?;
    let new = format!("{file}.tmp");
    fs::create_dir_all(Path::new(file).parent().unwrap_or(Path::new(""))).and_then(|()| fs::write(&new, text)).and_then(|()| fs::rename(&new, file))
        .map_err(|e| e.to_string())
}

/// Changes the list, saves it and returns which profile is selected now.
fn edit(op: &str, m: &Value, cpus: &[Cpu], items: &mut Vec<Profile>) -> Res<Option<usize>> {
    let selected = m["selected"].as_u64().map(|i| i as usize).filter(|&i| i < items.len());
    let selected = match op {
        "programAdd" => {
            let path = m["path"].as_str().unwrap_or_default();
            if let Some(known) = items.iter().position(|p| same(&p.path, path)) {
                return Ok(Some(known));
            }
            items.insert(0, Profile { path: path.into(), priority: "default".into(), threads: cpus.iter().map(|c| c.id).collect() });
            Some(0)
        }
        "programRemove" => {
            if let Some(i) = selected {
                items.remove(i);
            }
            (!items.is_empty()).then_some(0)
        }
        _ => {
            let Some(i) = selected else { return Ok(None) };
            let threads: Vec<u32> = serde_json::from_value(m["threads"].clone()).map_err(|_| "Проверьте выбор потоков.")?;
            if !cpus.is_empty() {
                mask(cpus, &threads)?;
            }
            items[i] = Profile { priority: m["priority"].as_str().unwrap_or_default().into(), threads, ..items[i].clone() };
            selected
        }
    };
    save(m["file"].as_str().unwrap_or_default(), cpus, items)?;
    Ok(selected)
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let text = |key: &str| m[key].as_str().unwrap_or_default();
    let cpus = || serde_json::from_value::<Vec<Cpu>>(m["cpus"].clone()).map_err(|e| e.to_string());
    let request = || serde_json::from_value::<Profile>(m["request"].clone()).map_err(|e| (87, e.to_string()));
    let work = || -> Res<Value> {
        Ok(match op {
            "programTopology" => json!(topology()?),
            "programHybrid" => hybrid(&cpus()?).into(),
            "programMask" => {
                let threads: Vec<u32> = serde_json::from_value(m["threads"].clone()).map_err(|_| "Проверьте выбор потоков.")?;
                mask(&cpus()?, &threads)?.into()
            }
            "programStart" => request().and_then(|r| start(&r)).map_err(|(_, text)| text)?.into(),
            "programWorker" => request().and_then(|r| start(&r)).map_or_else(|(code, _)| code, |()| 0).into(),
            "programSchedule" => on_com_thread(|| schedule(text("program"), text("folder"), text("arguments"), text("user")))??.into(),
            "programLoad" => json!(load(text("file"), &topology()?)?),
            _ => {
                let mut items = serde_json::from_value(m["items"].clone()).map_err(|e| e.to_string())?;
                let selected = edit(op, m, &topology()?, &mut items)?;
                json!({ "items": items, "selected": selected })
            }
        })
    };
    ["programTopology", "programHybrid", "programMask", "programStart", "programWorker", "programSchedule", "programLoad", "programAdd", "programRemove",
        "programChange"].contains(&op).then(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(path: &str, priority: &str, threads: &[u32]) -> Profile {
        Profile { path: path.into(), priority: priority.into(), threads: threads.into() }
    }

    #[test]
    fn profiles_are_kept_in_the_file() {
        let cpus = [(0, 0, 1), (1, 0, 1), (2, 2, 0)].map(|(id, core, efficiency)| Cpu { id, core, efficiency });
        let folder = std::env::temp_dir().join(format!("PulseProfilesTest-{}", std::process::id()));
        let file = folder.join("programs.json").to_str().unwrap().to_string();
        let mut items = vec![];
        let mut act = |op: &str, more: Value| {
            let mut m = json!({ "file": file });
            m.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            edit(op, &m, &cpus, &mut items).map(|selected| (selected, items.clone()))
        };
        assert_eq!(load(&file, &cpus), Ok(vec![]));
        act("programAdd", json!({ "path": r"C:\a.exe" })).unwrap();
        let (selected, items) = act("programAdd", json!({ "path": r"C:\б.exe" })).unwrap();
        assert_eq!((selected, items[0].clone()), (Some(0), profile(r"C:\б.exe", "default", &[0, 1, 2])));
        assert_eq!(act("programAdd", json!({ "path": r"c:\A.exe" })).unwrap().0, Some(1), "known already");
        for bad in [json!([]), json!([0, 0]), json!([4]), json!([-1]), json!(null)] {
            assert!(act("programChange", json!({ "selected": 1, "priority": "high", "threads": bad })).is_err());
        }
        assert_eq!(act("programChange", json!({ "selected": null, "priority": "high", "threads": [0] })).unwrap().0, None);
        act("programChange", json!({ "selected": 1, "priority": "high", "threads": [0, 2] })).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), concat!(
            r#"{"Cpus":[{"Id":0,"Core":0,"Efficiency":1},{"Id":1,"Core":0,"Efficiency":1},{"Id":2,"Core":2,"Efficiency":0}],"#,
            r#""Profiles":[{"Path":"C:\\б.exe","Priority":"default","Threads":[0,1,2]},{"Path":"C:\\a.exe","Priority":"high","Threads":[0,2]}]}"#));
        assert_eq!(load(&file, &cpus).unwrap()[1], profile(r"C:\a.exe", "high", &[0, 2]));
        assert_eq!(load(&file, &cpus[..2]).unwrap()[1], profile(r"C:\a.exe", "high", &[0, 1]), "another processor");
        assert_eq!(act("programRemove", json!({ "selected": 0 })).unwrap(), (Some(0), vec![profile(r"C:\a.exe", "high", &[0, 2])]));
        assert_eq!(act("programRemove", json!({ "selected": 0 })).unwrap(), (None, vec![]));
        fs::write(&file, "{").unwrap();
        assert!(load(&file, &cpus).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_wrong_request_starts_nothing() {
        let code = |path: &str, priority: &str, threads: &[u32]| start(&profile(path, priority, threads)).unwrap_err().0;
        let own = std::env::current_exe().unwrap();
        let own = own.to_str().unwrap();
        assert_eq!(code(r"C:\Windows\none.exe", "default", &[0]), 2);
        assert_eq!(code("notepad.exe", "default", &[0]), 2);
        assert_eq!(code(own, "default", &[]), 87);
        assert_eq!(code(own, "realtime", &[0]), 87);
        let text = std::env::temp_dir().join(format!("PulseNotAProgram-{}.exe", std::process::id()));
        fs::write(&text, "text").unwrap();
        assert!(![0, 2, 87].contains(&code(text.to_str().unwrap(), "default", &[0])), "the error of Windows");
        fs::remove_file(&text).unwrap();
        assert!(!message(5).is_empty() && message(0x0FFF_FFFF) == "Unknown error (0xfffffff)");
    }

    #[test]
    fn the_task_runs_as_the_normal_user() {
        let xml = on_com_thread(|| unsafe {
            let mut xml = BSTR::new();
            define(&scheduler()?.0, r"C:\Pulse.exe", r"C:\", "--user-launch x")?.XmlText(&mut xml)?;
            windows::core::Result::Ok(xml.to_string())
        }).unwrap().unwrap();
        for part in ["<DisallowStartIfOnBatteries>false<", "<StopIfGoingOnBatteries>false<", "<ExecutionTimeLimit>PT0S<", "<Priority>5<",
            r"<Command>C:\Pulse.exe<", "<Arguments>--user-launch x<", r"<WorkingDirectory>C:\<"] {
            assert!(xml.contains(part), "{part} in {xml}");
        }
        assert!(!xml.contains("Trigger>") && !xml.contains("HighestAvailable"), "{xml}");
    }
}
