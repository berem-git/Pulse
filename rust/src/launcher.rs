//! Runs a worker of Pulse with the rights of the normal user, through the task scheduler.
use crate::disk::Res;
use crate::programs::on_com_thread;
use serde_json::Value;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::VARIANT_FALSE;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::*;
use windows::core::{BSTR, Error, GUID, HRESULT, Interface, VARIANT};

/// The text of Windows for its error code.
fn message(code: i32) -> String {
    Some(HRESULT(code).message()).filter(|text| !text.is_empty()).unwrap_or_else(|| format!("Unknown error (0x{code:x})"))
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

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let text = |key: &str| m[key].as_str().unwrap_or_default();
    (op == "programSchedule").then(|| Ok(on_com_thread(|| schedule(text("program"), text("folder"), text("arguments"), text("user")))??.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_task_runs_as_the_normal_user() {
        let xml = on_com_thread(|| unsafe {
            let mut xml = BSTR::new();
            define(&scheduler()?.0, r"C:\Pulse.exe", r"C:\", "--user-uninstall x")?.XmlText(&mut xml)?;
            windows::core::Result::Ok(xml.to_string())
        }).unwrap().unwrap();
        for part in ["<DisallowStartIfOnBatteries>false<", "<StopIfGoingOnBatteries>false<", "<ExecutionTimeLimit>PT0S<", "<Priority>5<",
            r"<Command>C:\Pulse.exe<", "<Arguments>--user-uninstall x<", r"<WorkingDirectory>C:\<"] {
            assert!(xml.contains(part), "{part} in {xml}");
        }
        assert!(!xml.contains("Trigger>") && !xml.contains("HighestAvailable"), "{xml}");
        assert!(!message(5).is_empty() && message(0x0FFF_FFFF) == "Unknown error (0xfffffff)");
    }
}
