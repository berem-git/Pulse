//! The page of wwwroot in WebView2. Loaded only while the window is open: in the tray it is unloaded (~400 MB of browser processes).
use super::folder;
use super::tools::background;
use super::window::{WEB, app, attempt, handle, lock, message, post, visible};
use crate::processes::page_window;
use crate::programs::on_com_thread;
use crate::shared::{Res, ticks};
use serde::Serialize;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::sync::{Mutex, Once};
use std::thread::{self, ThreadId};
use std::time::Duration;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    WebMessageReceivedEventHandler, take_pwstr};
use windows::Win32::Foundation::{LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoAllowSetForegroundWindow, CoCreateInstance, IDispatch, IServiceProvider};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::Shell::{IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetForegroundWindow, GetWindowThreadProcessId, KillTimer, MB_OK, SMTO_NORMAL,
    SendMessageTimeoutW, SetTimer, WM_NULL};
use windows::core::{BSTR, HSTRING, Interface, Owned, PCWSTR, PWSTR, VARIANT, w};

const PAGE: &str = "https://app.local/index.html";

struct Web {
    number: u32,
    parts: Option<(ICoreWebView2Controller, ICoreWebView2)>, // None while it starts
}

thread_local! {
    static CURRENT: RefCell<Option<Web>> = const { RefCell::new(None) };
    static LAST: Cell<u32> = const { Cell::new(0) };
    static RESTARTS: Cell<(i64, u32)> = const { Cell::new((0, 0)) }; // since when and how many in these five minutes
}

/// Of the loaded page, 0 when there is none: an answer for an older page is dropped.
pub fn number() -> u32 {
    CURRENT.with(|web| web.borrow().as_ref().map_or(0, |web| web.number))
}

fn parts() -> Option<(ICoreWebView2Controller, ICoreWebView2)> {
    CURRENT.with(|web| web.borrow().as_ref()?.parts.clone())
}

pub fn send(message: impl Serialize) {
    if let Some((_, view)) = parts() && let Ok(text) = serde_json::to_string(&message) {
        let _ = unsafe { view.PostWebMessageAsJson(&HSTRING::from(text)) };
    }
}

pub fn ready() -> bool {
    parts().is_some()
}

pub fn toast(text: &str, error: bool) {
    send(json!({ "type": "toast", "text": text, "error": error }));
}

/// What slow work does now, one line for each thread. Kept here: the page may be loaded in the middle of it.
static WORK: Mutex<Vec<(ThreadId, Value)>> = Mutex::new(vec![]);

/// The work of this thread, shown with a bar in every section of the page until it is dropped.
pub struct Working;

impl Working {
    pub fn start(text: &str) -> Self {
        working(text, 0, 0, false);
        Self
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        lock(&WORK).retain(|(id, _)| *id != thread::current().id());
        post(send_work);
    }
}

/// Only while a `Working` of this thread is alive. `total` 0: not known. `stop`: the page offers to stop it.
pub fn working(text: &str, done: u64, total: u64, stop: bool) {
    let own = thread::current().id();
    let row = json!({ "id": format!("{own:?}"), "text": text, "done": done, "total": total, "stop": stop });
    let mut work = lock(&WORK);
    match work.iter_mut().find(|(id, _)| *id == own) {
        Some((_, old)) => *old = row,
        None => work.push((own, row)),
    }
    drop(work);
    post(send_work);
}

/// Another thread is in the middle of slow work.
pub fn others_work() -> bool {
    lock(&WORK).iter().any(|(id, _)| *id != thread::current().id())
}

pub fn send_work() {
    let rows: Vec<Value> = lock(&WORK).iter().map(|(_, row)| row.clone()).collect();
    send(json!({ "type": "work", "rows": rows }));
}

/// The page has started or is no longer wanted: no second try.
pub fn started() {
    let _ = unsafe { KillTimer(handle(), WEB) };
}

/// A stuck browser holds up the thread of the window inside almost any call to it, and the fans with it. The one of this folder, also when it is
/// left from an earlier run, is ended when it is silent twice in a row (once may be the PC waking up). WebView2 reports that and the page starts again.
fn watch() {
    let mut silent = 0;
    loop {
        unsafe {
            let browser = page_window().unwrap_or_default();
            let answers = browser.is_invalid() || SendMessageTimeoutW(browser, WM_NULL, WPARAM(0), LPARAM(0), SMTO_NORMAL, 5000, None).0 != 0;
            silent = if answers { 0 } else { silent + 1 };
            if silent == 2 {
                let mut process = 0;
                GetWindowThreadProcessId(browser, Some(&mut process));
                let _ = OpenProcess(PROCESS_TERMINATE, false, process).and_then(|process| TerminateProcess(*Owned::new(process), 1));
                silent = 0;
            }
        }
        if silent == 0 {
            std::thread::sleep(Duration::from_secs(3));
        }
    }
}

pub fn load() {
    static WATCH: Once = Once::new();
    if number() != 0 {
        return;
    }
    WATCH.call_once(|| { std::thread::spawn(watch); });
    unsafe { SetTimer(handle(), WEB, 60_000, None) }; // until `started`
    let number = LAST.get() + 1;
    LAST.set(number);
    CURRENT.with(|web| *web.borrow_mut() = Some(Web { number, parts: None }));
    let created = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, environment| {
        callback(number, || {
            result.map_err(|e| e.message())?;
            let environment = environment.ok_or("нет среды")?;
            let ready = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |result, controller| {
                callback(number, || {
                    result.map_err(|e| e.message())?;
                    let controller = controller.ok_or("нет окна")?;
                    if self::number() != number { // hidden again while starting
                        let _ = unsafe { controller.Close() };
                        return Ok(());
                    }
                    start(number, controller).map_err(|e| e.message())
                });
                Ok(())
            }));
            if self::number() != number {
                return Ok(());
            }
            unsafe { environment.CreateCoreWebView2Controller(handle(), &ready) }.map_err(|e| e.message())
        });
        Ok(())
    }));
    let data = HSTRING::from(folder().join("WebView2Data").as_path());
    callback(number, || unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, None, &created) }.map_err(|e| e.message()));
}

/// A failed step of the start. The dialog it may lead to is not allowed inside a call of WebView2.
fn callback(number: u32, work: impl FnOnce() -> Res<()>) {
    if let Err(reason) = attempt(work) {
        post(move || restart(number, &reason));
    }
}

fn start(number: u32, controller: ICoreWebView2Controller) -> windows::core::Result<()> {
    unsafe {
        let view = controller.CoreWebView2()?;
        // Known to `close` from here on, whatever fails below.
        CURRENT.with(|web| *web.borrow_mut() = Some(Web { number, parts: Some((controller.clone(), view.clone())) }));
        controller.cast::<ICoreWebView2Controller2>()?.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: 10, G: 11, B: 18 })?;
        resize();
        let settings = view.Settings()?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        settings.cast::<ICoreWebView2Settings3>()?.SetAreBrowserAcceleratorKeysEnabled(false)?;
        let hosts = view.cast::<ICoreWebView2_3>()?;
        hosts.SetVirtualHostNameToFolderMapping(w!("app.local"), &HSTRING::from(folder().join("wwwroot").as_path()), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS)?;
        hosts.SetVirtualHostNameToFolderMapping(w!("lcd.local"), &HSTRING::from(folder().join("lcd").as_path()), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW)?; // thumbnails
        hosts.SetVirtualHostNameToFolderMapping(w!("wall.local"), &HSTRING::from(super::wallpaper::library().as_path()), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_DENY_CORS)?;
        let mut token = Default::default();
        view.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(|_, event| {
            if let Some(event) = event {
                let (mut source, mut text) = (PWSTR::null(), PWSTR::null());
                event.Source(&mut source)?;
                if take_pwstr(source) == PAGE {
                    event.WebMessageAsJson(&mut text)?;
                    let text = take_pwstr(text);
                    post(move || super::page::on_message(&text));
                }
            }
            Ok(())
        })), &mut token)?;
        view.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(move |_, event| {
            let mut kind = Default::default();
            if let Some(event) = event {
                event.ProcessFailedKind(&mut kind)?;
                // The browser restarts its GPU and utility processes itself. Without the process of the page an error page stays.
                if [COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED].contains(&kind) {
                    post(move || restart(number, "процесс браузера завершился"));
                }
            }
            Ok(())
        })), &mut token)?;
        view.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(|_, event| {
            if let Some(event) = event {
                let mut address = PWSTR::null();
                event.SetHandled(true)?; // never a window of Pulse
                event.Uri(&mut address)?;
                let address = take_pwstr(address);
                if address.starts_with("https://") {
                    background(move || browse(&address));
                }
            }
            Ok(())
        })), &mut token)?;
        view.Navigate(&HSTRING::from(PAGE))?;
    }
    if unsafe { GetForegroundWindow() } == handle() {
        focus();
    }
    Ok(())
}

/// A link in the default browser. Explorer opens it, through its desktop: a browser started from here would run as administrator.
fn browse(address: &str) -> Res<()> {
    let open = || unsafe {
        let (desktop, none, mut window) = (VARIANT::from(0), VARIANT::default(), 0);
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop = windows.FindWindowSW(&desktop, &none, SWC_DESKTOP, &mut window, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        let view: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let shell: IShellDispatch2 = view.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
        let _ = CoAllowSetForegroundWindow(&shell, None); // the browser comes to the front
        shell.ShellExecute(&BSTR::from(address), &none, &none, &none, &none)
    };
    on_com_thread(|| open().map_err(|e: windows::core::Error| format!("Браузер не открылся: {}", e.message())))?
}

pub fn resize() {
    if let Some((controller, _)) = parts() {
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(handle(), &mut area) };
        let _ = unsafe { controller.SetBounds(area) };
    }
}

pub fn moved() {
    if let Some((controller, _)) = parts() {
        let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
    }
}

pub fn focus() {
    if let Some((controller, _)) = parts() {
        let _ = unsafe { controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    }
}

/// Closes the browser processes; the next «Открыть» starts them again.
pub fn unload() {
    started();
    let web = CURRENT.with(|web| web.borrow_mut().take());
    if web.is_some() {
        app(|a| a.forget_page());
    }
    if let Some((controller, _)) = web.and_then(|web| web.parts) {
        let _ = unsafe { controller.Close() };
    }
}

/// The browser process can die on its own: RivaTuner's overlay hook (RTSSHooks64.dll) crashes it now and then a few
/// seconds after start, and the window stays empty. Start the interface again; if it keeps dying, say so and stop.
fn restart(failed: u32, reason: &str) {
    if failed != number() {
        return;
    }
    unload();
    let now = ticks();
    let (since, count) = RESTARTS.get();
    let (since, count) = if now - since > 300_000 { (now, 1) } else { (since, count + 1) };
    RESTARTS.set((since, count));
    if count > 3 {
        message(&format!("Не удалось запустить интерфейс (WebView2): {reason}"), "Pulse", MB_OK);
        return;
    }
    // The dead browser still holds the data folder for a moment.
    unsafe { SetTimer(handle(), WEB, 500, None) };
}

/// Half a second after `restart`, or the page has not started within a minute after `load`.
pub fn revive() {
    if number() != 0 {
        restart(number(), "страница не отвечает");
    } else if visible() {
        app(|a| { a.notice.get_or_insert("Интерфейс перезапущен после сбоя WebView2".into()); });
        load();
    }
}

#[cfg(test)]
mod tests {
    /// cargo test --lib a_link_opens -- --ignored
    #[test]
    #[ignore = "opens a page in the default browser"]
    fn a_link_opens() {
        super::browse("https://motionbgs.com/search?q=rain&x=1").unwrap();
    }
}
