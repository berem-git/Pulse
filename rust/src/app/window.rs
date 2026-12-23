//! The window, the tray icon, the dialogs, and the way of other threads back to the thread of the window.
use super::page::{self, App};
use super::web;
use crate::shared::Res;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, mpsc};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCSTR, PCWSTR, w};

const BACKGROUND: COLORREF = COLORREF(0x00120B0A); // #0A0B12
const QUEUED: u32 = WM_APP + 1;
const TRAY: u32 = WM_APP + 2;
pub const SHOW: u32 = WM_APP + 3;
pub const RESTART: u32 = WM_APP + 4;
/// Timers.
pub const TICK: usize = 1;
pub const CHECK: usize = 2;
pub const WEB: usize = 3;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR: AtomicU32 = AtomicU32::new(0); // the message of a new taskbar
type Task = Box<dyn FnOnce() + Send>;
static TASKS: Mutex<Option<VecDeque<Task>>> = Mutex::new(None); // None: no window

thread_local! {
    /// Never borrowed while a dialog or anything else that handles messages runs.
    pub static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

pub fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle() -> HWND {
    HWND(WINDOW.load(Relaxed) as _)
}

/// The state of the app, on the thread of the window. None before the start and after the end.
pub fn app<T>(work: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(work))
}

/// Runs `work` on the thread of the window later, outside of what runs there now.
pub fn post(work: impl FnOnce() + Send + 'static) {
    if let Some(tasks) = lock(&TASKS).as_mut() {
        tasks.push_back(Box::new(work));
        let _ = unsafe { PostMessageW(handle(), QUEUED, WPARAM(0), LPARAM(0)) };
    }
}

/// From another thread: runs `work` on the thread of the window and waits. None when the window is gone.
pub fn ask<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (sender, receiver) = mpsc::channel();
    post(move || {
        let _ = sender.send(work());
    });
    receiver.recv().ok()
}

/// `ask` for the state of the app.
pub fn with<T: Send + 'static>(work: impl FnOnce(&mut App) -> T + Send + 'static) -> Option<T> {
    ask(move || app(work)).flatten()
}

/// A panic becomes the text of an error.
pub fn attempt<T>(work: impl FnOnce() -> Res<T>) -> Res<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().map(String::as_str).or(panic.downcast_ref::<&str>().copied());
        Err(format!("внутренняя ошибка: {}", text.unwrap_or("?")))
    })
}

/// Runs a handler; what goes wrong is told by the page.
pub fn guard(work: impl FnOnce() -> Res<()>) {
    if let Err(text) = attempt(work) {
        web::toast(&text, true);
    }
}

pub fn visible() -> bool {
    unsafe { IsWindowVisible(handle()) }.as_bool()
}

fn load_icon(file: &Path, metric: SYSTEM_METRICS_INDEX) -> HICON {
    unsafe {
        let size = GetSystemMetrics(metric);
        LoadImageW(None, &HSTRING::from(file), IMAGE_ICON, size, size, LR_LOADFROMFILE).map(|icon| HICON(icon.0))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION)).unwrap_or_default()
    }
}

pub fn create(folder: &Path) -> windows::core::Result<()> {
    const SIZE: (i32, i32) = (1280, 860);
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let icon = folder.join("app.ico");
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: instance.into(),
            hIcon: load_icon(&icon, SM_CXICON),
            hIconSm: load_icon(&icon, SM_CXSMICON),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: CreateSolidBrush(BACKGROUND),
            lpszClassName: w!("Pulse"),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_win32());
        }
        TASKBAR.store(RegisterWindowMessageW(w!("TaskbarCreated")), Relaxed);
        // In the middle of the screen the mouse is on.
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST), &mut monitor);
        let area = monitor.rcWork;
        let x = area.left + ((area.right - area.left - SIZE.0) / 2).max(0);
        let y = area.top + ((area.bottom - area.top - SIZE.1) / 2).max(0);
        let window = CreateWindowExW(WS_EX_APPWINDOW, w!("Pulse"), w!("Pulse"), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, SIZE.0, SIZE.1, None, None, instance, None)?;
        WINDOW.store(window.0 as isize, Relaxed);
        *lock(&TASKS) = Some(VecDeque::new());
        let (dark, caption) = (TRUE, BACKGROUND);
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
        let _ = WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION);
        // Explorer runs without administrator rights: Windows would keep its message from the elevated window.
        let _ = ChangeWindowMessageFilterEx(window, TASKBAR.load(Relaxed), MSGFLT_ALLOW, None);
        dark_menus();
    }
    Ok(())
}

/// The menus of Windows in the colours of its dark theme. By number: uxtheme.dll does not name the functions.
/// shortcut: undocumented, unchanged since Windows 10 1903; without them the menu is light.
unsafe fn dark_menus() {
    const FORCE_DARK: i32 = 2;
    unsafe {
        let Ok(library) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else { return };
        if let (Some(set_mode), Some(flush)) = (GetProcAddress(library, PCSTR(135 as _)), GetProcAddress(library, PCSTR(136 as _))) {
            std::mem::transmute::<_, unsafe extern "system" fn(i32) -> i32>(set_mode)(FORCE_DARK);
            std::mem::transmute::<_, unsafe extern "system" fn()>(flush)();
        }
    }
}

/// Until the window is gone.
pub fn run_messages() {
    let mut message = MSG::default();
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let handled = attempt(|| Ok(handle_message(message, w, l))).unwrap_or_else(|text| {
        web::toast(&text, true);
        Some(0)
    });
    match handled {
        Some(result) => LRESULT(result),
        None => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

/// None: Windows does the rest.
fn handle_message(message: u32, w: WPARAM, l: LPARAM) -> Option<isize> {
    match message {
        QUEUED => {
            while let Some(task) = { let task = lock(&TASKS).as_mut().and_then(VecDeque::pop_front); task } {
                guard(|| { task(); Ok(()) });
            }
        }
        WM_TIMER => match w.0 {
            TICK => { app(App::tick); }
            CHECK => {
                let _ = unsafe { KillTimer(handle(), CHECK) };
                app(App::check_step);
            }
            _ => {
                let _ = unsafe { KillTimer(handle(), WEB) };
                web::revive();
            }
        },
        SHOW => show(),
        RESTART => page::restart(),
        TRAY => match l.0 as u32 {
            WM_LBUTTONDBLCLK => show(),
            WM_RBUTTONUP => tray_menu(),
            _ => {}
        },
        _ if message == TASKBAR.load(Relaxed) && message != 0 => tray(NIM_ADD, None),
        WM_GETMINMAXINFO => unsafe { (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 1000, y: 680 } },
        WM_SIZE => {
            if w.0 != SIZE_MINIMIZED as usize {
                web::resize();
            }
        }
        WM_MOVE => {
            web::moved();
            return None;
        }
        WM_SETFOCUS => web::focus(),
        // The X button hides to tray so the curves keep running; shutdown, logoff and "Выход" really exit.
        WM_SYSCOMMAND if w.0 & 0xFFF0 == SC_CLOSE as usize => {
            let _ = unsafe { ShowWindow(handle(), SW_HIDE) };
            post(|| if !visible() { web::unload() });
        }
        WM_WTSSESSION_CHANGE if matches!(w.0 as u32, WTS_SESSION_LOCK | WTS_SESSION_UNLOCK) => {
            app(|a| a.darken(Some(w.0 as u32 == WTS_SESSION_LOCK), None));
        }
        // At once: on suspend the PC is about to sleep, a queued call could run only after waking.
        WM_POWERBROADCAST if matches!(w.0 as u32, PBT_APMSUSPEND | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL) => {
            app(|a| a.darken(None, Some(w.0 as u32 == PBT_APMSUSPEND)));
            return Some(1);
        }
        WM_QUERYENDSESSION => return Some(1),
        // Windows may end the process as soon as this returns.
        WM_ENDSESSION if w.0 != 0 => close(),
        WM_CLOSE => close(),
        WM_DESTROY => {
            *lock(&TASKS) = None; // threads that wait for an answer give up
            unsafe { PostQuitMessage(0) };
        }
        _ => return None,
    }
    Some(0)
}

pub fn show() {
    web::load();
    unsafe {
        let _ = ShowWindow(handle(), SW_SHOWNORMAL);
        let _ = SetForegroundWindow(handle());
    }
}

/// Adds, changes or removes the icon near the clock; `balloon` is the title, the text and the kind of a notification.
pub fn tray(action: NOTIFY_ICON_MESSAGE, balloon: Option<(&str, &str, NOTIFY_ICON_INFOTIP_FLAGS)>) {
    fn copy<const N: usize>(text: &str) -> [u16; N] {
        let mut buffer = [0; N];
        buffer[..N - 1].iter_mut().zip(text.encode_utf16()).for_each(|(to, from)| *to = from);
        buffer
    }
    let mut data = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: handle(), uID: 1, ..Default::default() };
    if action == NIM_ADD {
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = TRAY;
        data.hIcon = HICON(unsafe { GetClassLongPtrW(handle(), GCLP_HICONSM) } as _);
        data.szTip = copy("Pulse");
    }
    if let Some((title, text, kind)) = balloon {
        data.uFlags = NIF_INFO;
        (data.szInfoTitle, data.szInfo, data.dwInfoFlags) = (copy(title), copy(text), kind);
    }
    let _ = unsafe { Shell_NotifyIconW(action, &data) };
}

/// Open, every fan profile (one click to switch), restart, exit.
fn tray_menu() {
    const OPEN: usize = 1;
    const AGAIN: usize = 2;
    const EXIT: usize = 3;
    const FIRST: usize = 10;
    let Some((profiles, current)) = app(|a| (a.tray_profiles(), a.config.preset.clone())) else { return };
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let add = |id: usize, text: &str| { let _ = AppendMenuW(menu, MF_STRING, id, &HSTRING::from(text.replace('&', "&&"))); };
        let line = || { let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None); };
        add(OPEN, "Открыть");
        line();
        for (i, (id, name)) in profiles.iter().enumerate() {
            add(FIRST + i, name);
            if current.as_ref() == Some(id) {
                let at = (FIRST + i) as u32;
                let _ = CheckMenuRadioItem(menu, at, at, at, MF_BYCOMMAND.0); // a dot, not a tick
            }
        }
        if !profiles.is_empty() {
            line();
        }
        add(AGAIN, "Перезапустить Pulse");
        add(EXIT, if profiles.is_empty() { "Выход" } else { "Выход (кулеры вернутся BIOS)" });
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        let _ = SetForegroundWindow(handle()); // or a click elsewhere would not close the menu
        let chosen = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0, mouse.x, mouse.y, handle(), None);
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    };
    match chosen {
        OPEN => show(),
        AGAIN => page::restart(),
        EXIT => { let _ = unsafe { PostMessageW(handle(), WM_CLOSE, WPARAM(0), LPARAM(0)) }; }
        FIRST.. => if let Some((id, _)) = profiles.get(chosen - FIRST) {
            page::tray_preset(id);
        },
        _ => {}
    }
}

/// Message box of Windows in front of the window.
pub fn message(text: &str, title: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe { MessageBoxW(handle(), &HSTRING::from(text), &HSTRING::from(title), style) }
}

/// From another thread: a question that is answered with «Нет» unless the user chooses otherwise.
pub fn confirm(text: String, title: &'static str, icon: MESSAGEBOX_STYLE) -> bool {
    ask(move || message(&text, title, MB_YESNO | icon | MB_DEFBUTTON2) == IDYES) == Some(true)
}

pub enum Pick {
    Folder(PCWSTR),
    Open(PCWSTR, PCWSTR, PCWSTR), // title, name and mask of the files
    Save(PCWSTR, PCWSTR, String), // name and mask of the files, the proposed name
}

/// None when the user gave up. On the thread of the window, never inside `app`.
pub fn pick(what: Pick) -> Res<Option<String>> {
    let show = || -> windows::core::Result<String> { unsafe {
        let class = if matches!(what, Pick::Save(..)) { &FileSaveDialog } else { &FileOpenDialog };
        let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
        match &what {
            Pick::Folder(title) => {
                options |= FOS_PICKFOLDERS;
                dialog.SetTitle(*title)?;
            }
            Pick::Open(title, name, mask) => {
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: *name, pszSpec: *mask }])?;
                if !title.is_null() {
                    dialog.SetTitle(*title)?;
                }
            }
            Pick::Save(name, mask, file) => {
                dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: *name, pszSpec: *mask }])?;
                dialog.SetDefaultExtension(w!("zip"))?;
                dialog.SetFileName(&HSTRING::from(file))?;
            }
        }
        dialog.SetOptions(options)?;
        dialog.Show(handle())?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.0 as _));
        Ok(text?)
    } };
    match show() {
        Ok(path) => Ok(Some(path)),
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => Ok(None),
        Err(e) => Err(e.message()),
    }
}

/// On the thread of the window, never inside `app`.
pub fn copy_text(text: &str) -> Res<()> {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let copy = || unsafe {
        OpenClipboard(handle())?;
        let put = || {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            std::ptr::copy_nonoverlapping(text.as_ptr(), GlobalLock(memory) as *mut u16, text.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(memory.0)).map(drop) // Windows owns the memory now
        };
        let done = put();
        let _ = CloseClipboard();
        done
    };
    copy().map_err(|e: windows::core::Error| e.message())
}

/// Ends the program: the hardware is given back, then the window goes.
pub fn close() {
    super::close();
    let _ = unsafe { DestroyWindow(handle()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_becomes_an_error() {
        assert_eq!(attempt::<()>(|| panic!("пример {}", 1)), Err("внутренняя ошибка: пример 1".into()));
        assert_eq!(ask(|| 1), None); // no window: the thread does not wait for ever
    }
}
