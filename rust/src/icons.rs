//! Windows keeps the pictures of folders in its icon cache. The mod with icon themes does not touch it when it is switched on, so the old
//! pictures stayed: here the cache is deleted while Explorer is closed.
use crate::shared::Res;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME, WIN32_ERROR};
use windows::Win32::System::RestartManager::{CCH_RM_SESSION_KEY, RM_UNIQUE_PROCESS, RmEndSession, RmRegisterResources, RmRestart, RmShutdown, RmStartSession};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{Owned, PWSTR};

/// `local`, `windows`: the folders of that name.
pub fn refresh(local: &Path, windows: &Path) -> Res<()> {
    let shell = || unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut process));
        process
    };
    let mut left = 0;
    let done = match shell() {
        0 => { left = clear(local); Ok(()) }
        process => reopen(process, || left = clear(local)),
    };
    // The PC must not stay without its taskbar, whatever has happened.
    let start = Instant::now();
    while shell() == 0 && start.elapsed() < Duration::from_secs(10) {
        sleep(Duration::from_millis(200));
    }
    if shell() == 0 {
        Command::new(windows.join("explorer.exe")).spawn().map_err(|e| format!("Проводник не запустился: {e}"))?;
    }
    done.map_err(|e| format!("Тема включена, но Проводник не закрылся ({}). Перезагрузите компьютер, чтобы увидеть новые значки.", e.0))?;
    if left > 0 { Err("Тема включена, но кеш значков занят другой программой. Нажмите на тему ещё раз.".into()) } else { Ok(()) }
}

/// Closes a program the way installers do, without force, runs `between` and opens it again with its own rights.
fn reopen(process: u32, between: impl FnOnce()) -> Result<(), WIN32_ERROR> {
    let told = |code: WIN32_ERROR| if code == ERROR_SUCCESS { Ok(()) } else { Err(code) };
    let failed = |e: windows::core::Error| WIN32_ERROR::from_error(&e).unwrap_or(WIN32_ERROR(u32::MAX));
    unsafe {
        let (mut created, mut other) = (FILETIME::default(), [FILETIME::default(); 3]);
        let handle = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).map_err(failed)?);
        let [exit, kernel, user] = &mut other;
        GetProcessTimes(*handle, &mut created, exit, kernel, user).map_err(failed)?;
        let (mut session, mut key) = (0, [0u16; CCH_RM_SESSION_KEY as usize + 1]);
        told(RmStartSession(&mut session, 0, PWSTR(key.as_mut_ptr())))?;
        let program = RM_UNIQUE_PROCESS { dwProcessId: process, ProcessStartTime: created };
        let done = told(RmRegisterResources(session, None, Some(&[program]), None)).and_then(|()| {
            let closed = told(RmShutdown(session, 0, None));
            if closed.is_ok() {
                between();
            }
            let _ = RmRestart(session, 0, None); // also after a refusal: something may be closed already; `refresh` looks whether it is back
            closed
        });
        let _ = RmEndSession(session);
        done
    }
}

fn caches(local: &Path) -> Vec<PathBuf> {
    let folder = local.join(r"Microsoft\Windows\Explorer");
    let named = |path: &PathBuf| path.file_name().is_some_and(|name| {
        let name = name.to_string_lossy().to_lowercase();
        (name.starts_with("iconcache_") || name.starts_with("thumbcache_")) && name.ends_with(".db")
    });
    fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).filter(named).chain([local.join("IconCache.db")]).collect()
}

/// Windows makes these files again. Returns how many of the icons could not be deleted; the thumbnails may be in use by others.
fn clear(local: &Path) -> usize {
    let mut left = 0;
    for attempt in 0..10 {
        if attempt > 0 {
            sleep(Duration::from_millis(200)); // Explorer lets go of them a moment after its end
        }
        left = caches(local).iter().filter(|path| fs::remove_file(path).is_err() && path.exists())
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with("iconcache"))).count();
        if left == 0 {
            break;
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn only_the_caches_go() {
        let local = std::env::temp_dir().join(format!("pulse-icons-{}", std::process::id()));
        let folder = local.join(r"Microsoft\Windows\Explorer");
        fs::create_dir_all(&folder).unwrap();
        for name in ["iconcache_16.db", "iconcache_idx.db", "thumbcache_96.db", "ExplorerStartupLog.etl", "notes.db"] {
            fs::write(folder.join(name), "").unwrap();
        }
        fs::write(local.join("IconCache.db"), "").unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(folder.join("iconcache_16.db")).unwrap();
        assert_eq!(clear(&local), 1);
        drop(held);
        assert_eq!(clear(&local), 0);
        let mut names: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["ExplorerStartupLog.etl", "notes.db"]);
        assert!(!local.join("IconCache.db").exists());
        fs::remove_dir_all(&local).unwrap();
    }

    /// Not with Explorer: that would close the folders of whoever runs the tests.
    #[test]
    #[ignore = "opens and closes a window"]
    fn a_program_is_closed() {
        let mut program = Command::new(r"C:\Windows\System32\charmap.exe").spawn().unwrap();
        sleep(Duration::from_secs(2));
        let mut closed = false;
        let done = reopen(program.id(), || closed = true);
        let ended = program.try_wait().unwrap().is_some();
        let _ = program.kill();
        assert!(done.is_ok() && closed && ended, "{done:?} {closed} {ended}");
    }
}
