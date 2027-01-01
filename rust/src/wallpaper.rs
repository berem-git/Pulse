//! Live wallpapers: a film, a picture or a web page between the icons of the desktop and the wallpaper of Windows, which stays as it is.
//! Drawn by a process of its own (`Pulse.exe --wallpaper`) with the rights of a normal user: a broken film or page cannot reach the process that drives the fans.
use crate::shared::{Moment, Res, day_ms};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, DownloadStartingEventHandler,
    NavigationCompletedEventHandler, NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler, WebMessageReceivedEventHandler, take_pwstr};
use windows::Win32::Foundation::{BOOL, COLORREF, E_FAIL, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, POWERBROADCAST_SETTING, RegisterPowerSettingNotification, SYSTEM_POWER_STATUS};
use windows::Win32::System::RemoteDesktop::{NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Shell::UrlCreateFromPathW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w};

// ---------- what to show ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub source: String, // a file or the address of a page
    #[serde(default)]
    pub look: Look,
}

/// What every item has of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub volume: i64, // %, as the two below
    pub speed: i64,
    pub brightness: i64,
    pub fit: Fit,
    pub seconds: i64, // on the desktop before the next one of `Round`
}

impl Default for Look {
    fn default() -> Self {
        Self { volume: 0, speed: 100, brightness: 100, fit: Fit::Cover, seconds: 60 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Off,
    Round, // the whole list, one after another
    Night, // one of its own from dusk till dawn
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit { // the words of CSS
    Cover,
    Contain,
    Fill,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub on: bool,
    pub items: Vec<Item>,
    pub current: String,
    pub since: i64, // when `current` was chosen, ms in UTC
    pub screens: BTreeMap<String, String>, // monitors with an item of their own
    pub change: Change,
    pub night: String,
    pub dusk: i64, // minutes after midnight
    pub dawn: i64,
    // For all the items at once: from the page or a file of 2.17.3 and before. `sane` hands them out.
    #[serde(skip_serializing)]
    pub volume: Option<i64>,
    #[serde(skip_serializing)]
    pub speed: Option<i64>,
    #[serde(skip_serializing)]
    pub brightness: Option<i64>,
    #[serde(skip_serializing)]
    pub fit: Option<Fit>,
    #[serde(skip_serializing)]
    pub seconds: Option<i64>,
    #[serde(skip_serializing)]
    pub minutes: i64, // `seconds` in the files of 2.16.0 and before, 0: none
}

impl Default for Settings {
    fn default() -> Self {
        Self { on: false, items: vec![], current: String::new(), since: 0, screens: BTreeMap::new(), change: Change::Off, night: String::new(), dusk: 21 * 60, dawn: 7 * 60,
            volume: None, speed: None, brightness: None, fit: None, seconds: None, minutes: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub enum Kind {
    Film,
    Picture,
    Page,
}

/// The files Pulse offers to open.
pub const FILES: PCWSTR = w!("*.mp4;*.m4v;*.mov;*.webm;*.mkv;*.gif;*.jpg;*.jpeg;*.png;*.webp;*.avif;*.bmp;*.html;*.htm");

/// Addresses of sites are only in the lists of 2.17.3 and before.
pub fn kind(source: &str) -> Option<Kind> {
    if is_address(source) {
        return Some(Kind::Page);
    }
    match Path::new(source).extension()?.to_str()?.to_lowercase().as_str() {
        "mp4" | "m4v" | "mov" | "webm" | "mkv" => Some(Kind::Film),
        "gif" | "jpg" | "jpeg" | "png" | "webp" | "avif" | "bmp" => Some(Kind::Picture),
        "html" | "htm" => Some(Kind::Page),
        _ => None,
    }
}

fn is_address(source: &str) -> bool {
    ["https://", "http://"].iter().any(|scheme| source.strip_prefix(scheme).is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/') && !rest.contains(char::is_whitespace)))
}

impl Settings {
    pub fn sane(mut self) -> Self {
        self.items.retain(|item| kind(&item.source).is_some());
        let known = |id: &String| self.items.iter().any(|item| item.id == *id);
        self.screens.retain(|_, id| known(id));
        if !known(&self.current) {
            self.current = self.items.first().map(|item| item.id.clone()).unwrap_or_default();
        }
        if !known(&self.night) {
            self.night = self.current.clone();
        }
        self.on &= !self.items.is_empty();
        if self.change == Change::Round && self.minutes > 0 {
            self.seconds = Some(self.minutes.saturating_mul(60));
        }
        self.minutes = 0;
        let (volume, speed, brightness, fit, seconds) = (self.volume.take(), self.speed.take(), self.brightness.take(), self.fit.take(), self.seconds.take());
        for Item { look, .. } in &mut self.items {
            *look = Look {
                volume: volume.unwrap_or(look.volume).clamp(0, 100),
                speed: speed.unwrap_or(look.speed).clamp(25, 200),
                brightness: brightness.unwrap_or(look.brightness).clamp(20, 100),
                fit: fit.unwrap_or(look.fit),
                seconds: seconds.unwrap_or(look.seconds).clamp(10, 24 * 60 * 60),
            };
        }
        (self.dusk, self.dawn) = (self.dusk.clamp(0, 24 * 60 - 1), self.dawn.clamp(0, 24 * 60 - 1));
        self
    }

    /// The item `Round` has come to, and when it did.
    fn turn(&self, now: Moment) -> Option<(&Item, i64)> {
        let first = self.items.iter().position(|item| item.id == self.current)?;
        let round: i64 = self.items.iter().map(|item| item.look.seconds * 1000).sum();
        let mut since = self.since + (now.utc - self.since).max(0) / round * round;
        self.items.iter().cycle().skip(first).find_map(|item| {
            let next = since + item.look.seconds * 1000;
            if now.utc < next { Some((item, since)) } else { since = next; None }
        })
    }

    /// Until `Round` goes on, ms.
    pub fn left(&self, now: Moment) -> Option<i64> {
        self.turn(now).filter(|_| self.change == Change::Round).map(|(item, since)| since + item.look.seconds * 1000 - now.utc)
    }

    /// Changes the settings. `Round` goes on from what is on the desktop, whatever happens to the list.
    pub fn edit(&self, now: Moment, edit: impl FnOnce(&mut Self) -> Res<()>) -> Res<Self> {
        let mut old = self.clone();
        if let Some((item, since)) = self.turn(now).filter(|_| self.change == Change::Round) {
            (old.current, old.since) = (item.id.clone(), since);
        }
        let mut new = old.clone();
        edit(&mut new)?;
        new = new.sane();
        let time = |settings: &Self| settings.items.iter().find(|item| item.id == settings.current).map(|item| item.look.seconds);
        if (&new.current, new.change, time(&new)) != (&old.current, old.change, time(&old)) {
            new.since = now.utc;
        }
        Ok(new)
    }

    /// What a monitor shows at this moment. Counted from the clock alone: a restart changes nothing.
    pub fn choice(&self, screen: &str, now: Moment) -> Option<&Item> {
        let find = |id: &str| self.items.iter().find(|item| item.id == id);
        if let Some(own) = self.screens.get(screen) {
            return find(own);
        }
        match self.change {
            Change::Off => find(&self.current),
            Change::Round => self.turn(now).map(|(item, _)| item),
            Change::Night => {
                let minute = day_ms(now.local) / 60_000;
                let dark = if self.dusk <= self.dawn { (self.dusk..self.dawn).contains(&minute) } else { minute >= self.dusk || minute < self.dawn };
                find(if dark { &self.night } else { &self.current })
            }
        }
    }
}

// ---------- the process ----------

pub const CLASS: PCWSTR = w!("PulseWallpaper"); // the window that takes the messages of Pulse
pub const CHANGED: u32 = WM_APP + 1;
/// Answered with the bits below.
pub const STATUS: u32 = WM_APP + 2;
pub const FAILED: isize = 1;
pub const PAUSED: isize = 2;
/// Exit code: the desktop or the monitors are not what they were, start anew.
pub const AGAIN: i32 = 3;

const SCREEN: PCWSTR = w!("PulseWallpaperScreen");
const LOOK_EVERY: u32 = 500; // ms

// Set by the windows and by WebView2, read after every message. A bit for every monitor.
static READY: AtomicU32 = AtomicU32::new(0); // the page has loaded and waits for what to show
static BROKEN: AtomicU32 = AtomicU32::new(0);
static STATE: AtomicU32 = AtomicU32::new(0); // PAUSED
static LOCKED: AtomicBool = AtomicBool::new(false);
static DARK: AtomicBool = AtomicBool::new(false); // Windows has switched the monitors off
static NEWS: AtomicBool = AtomicBool::new(false);
static LOST: AtomicBool = AtomicBool::new(false); // the browser has gone
static OVER: AtomicBool = AtomicBool::new(false);

/// Until Pulse closes it. The exit code: 0, `AGAIN` or the error of Windows. `player`: wallpaper.html; `data`: a folder for the browser.
pub fn run(read: impl Fn() -> Res<Settings>, player: &Path, data: &Path) -> i32 {
    // Windows may fail without saying why: that is not the 0 of an ordinary end.
    work(&read, player, data).unwrap_or_else(|e| if e.code().is_ok() { E_FAIL.0 } else { e.code().0 })
}

fn work(read: &dyn Fn() -> Res<Settings>, player: &Path, data: &Path) -> Result<i32> {
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); // real pixels on every monitor
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let instance = GetModuleHandleW(None)?;
        for (name, procedure) in [(CLASS, control as WindowProcedure), (SCREEN, screen)] {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: name, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
        }
        let window = CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!("Pulse"), WS_POPUP, 0, 0, 0, 0, None, None, instance, None)?;
        WTSRegisterSessionNotification(window, NOTIFY_FOR_THIS_SESSION)?;
        RegisterPowerSettingNotification(HANDLE(window.0), &DISPLAY, DEVICE_NOTIFY_WINDOW_HANDLE)?; // tells how it is now, too
        let Ok(mut settings) = read() else { return Ok(E_FAIL.0) };
        let (parent, environment, player) = (desktop()?, environment(data)?, file_address(player)?);
        let screens = monitors().into_iter().enumerate().map(|(i, monitor)| Screen::open(&environment, parent, monitor, &player, i)).collect::<Result<Vec<_>>>();
        let mut screens = screens?;
        SetTimer(window, 1, LOOK_EVERY, None);
        let mut message = MSG::default();
        let mut code = 0;
        while !OVER.load(Relaxed) && GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
            let news = NEWS.swap(false, Relaxed);
            if news && let Ok(new) = read() {
                settings = new;
            }
            if news || READY.load(Relaxed) != 0 || message.hwnd == window && message.message == WM_TIMER {
                if LOST.load(Relaxed) || !look(&mut screens, &settings, parent, news)? {
                    code = AGAIN;
                    break;
                }
            }
        }
        for screen in &screens {
            let _ = screen.controller.Close();
            let _ = DestroyWindow(screen.window);
        }
        let _ = RedrawWindow(parent, None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
        Ok(code)
    }
}

const DISPLAY: GUID = GUID::from_u128(0x6fe69556_704a_47a0_8f24_c28d936fda47); // GUID_CONSOLE_DISPLAY_STATE: 0 off, 1 on, 2 dimmed

type WindowProcedure = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

unsafe extern "system" fn screen(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, w, l) }
}

unsafe extern "system" fn control(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        CHANGED => NEWS.store(true, Relaxed),
        WM_CLOSE => OVER.store(true, Relaxed),
        WM_WTSSESSION_CHANGE => match w.0 as u32 {
            WTS_SESSION_LOCK => LOCKED.store(true, Relaxed),
            WTS_SESSION_UNLOCK => LOCKED.store(false, Relaxed),
            _ => {}
        },
        // Only `DISPLAY` is asked for, but what comes is looked at.
        WM_POWERBROADCAST if w.0 as u32 == PBT_POWERSETTINGCHANGE => {
            if let Some(news) = unsafe { (l.0 as *const POWERBROADCAST_SETTING).as_ref() } && news.PowerSetting == DISPLAY {
                DARK.store(news.Data[0] == 0, Relaxed);
            }
            return LRESULT(1);
        }
        STATUS => return LRESULT(STATE.load(Relaxed) as isize | if BROKEN.load(Relaxed) != 0 { FAILED } else { 0 }),
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    }
    LRESULT(0)
}

/// The window of Explorer the wallpapers belong in.
fn desktop() -> Result<HWND> {
    const RAISE: u32 = 0x052C; // undocumented, used by every program of this kind: Explorer puts the icons and its wallpaper on layers of their own
    unsafe {
        let desktop = FindWindowW(w!("Progman"), None)?;
        SendMessageTimeoutW(desktop, RAISE, WPARAM(0xD), LPARAM(1), SMTO_ABORTIFHUNG, 1000, None);
        // Since Windows 11 24H2 both layers are inside this window, ours goes between them.
        let raised = GetWindowLongW(desktop, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0 != 0;
        if raised || inside(desktop, w!("WorkerW")).is_some() {
            return Ok(desktop);
        }
        // Before that the wallpaper is a window of its own, right behind the one with the icons.
        let mut owner = desktop;
        while inside(owner, ICONS).is_none() {
            owner = FindWindowExW(None, if owner == desktop { HWND::default() } else { owner }, w!("WorkerW"), None).unwrap_or_default();
            if owner.is_invalid() {
                return Ok(desktop);
            }
        }
        Ok(FindWindowExW(None, owner, w!("WorkerW"), None).unwrap_or(desktop))
    }
}

const ICONS: PCWSTR = w!("SHELLDLL_DefView");

fn inside(parent: HWND, class: PCWSTR) -> Option<HWND> {
    unsafe { FindWindowExW(parent, None, class, None) }.ok().filter(|window| !window.is_invalid())
}

fn class(window: HWND) -> String {
    let mut name = [0; 64];
    let length = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..length as usize])
}

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub name: String,
    place: RECT,
    free: RECT, // without the taskbar
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
        let mut about = MONITORINFOEXW { monitorInfo: MONITORINFO { cbSize: size_of::<MONITORINFOEXW>() as u32, ..Default::default() }, ..Default::default() };
        unsafe {
            if GetMonitorInfoW(monitor, (&raw mut about).cast()).as_bool() {
                let name = String::from_utf16_lossy(about.szDevice.split(|&c| c == 0).next().unwrap_or_default());
                (*(list.0 as *mut Vec<Monitor>)).push(Monitor { name, place: about.monitorInfo.rcMonitor, free: about.monitorInfo.rcWork });
            }
        }
        TRUE
    }
    let mut list: Vec<Monitor> = vec![];
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Is all of `free` under `window`? A maximized window may miss an edge by a pixel.
fn covers(window: RECT, free: RECT) -> bool {
    window.left <= free.left + 2 && window.top <= free.top + 2 && window.right >= free.right - 2 && window.bottom >= free.bottom - 2
}

/// The windows of programs that are on the screen now: not the desktop, not what lets the mouse through, like the readings over a game.
fn windows() -> Vec<RECT> {
    unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
        unsafe {
            let style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
            if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() || style & (WS_EX_TRANSPARENT.0 | WS_EX_TOOLWINDOW.0) != 0 {
                return TRUE;
            }
            let (mut hidden, mut place) = (0u32, RECT::default());
            let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut hidden).cast(), 4); // of another desktop or asleep
            if hidden == 0 && !["Progman", "WorkerW"].contains(&class(window).as_str())
                && DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut place).cast(), size_of::<RECT>() as u32).is_ok() {
                (*(list.0 as *mut Vec<RECT>)).push(place);
            }
        }
        TRUE
    }
    let mut list: Vec<RECT> = vec![];
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut list as isize)) };
    list
}

fn saving_battery() -> bool {
    let mut power = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.SystemStatusFlag == 1
}

/// False when the windows of the wallpapers have to be made anew. `news`: the settings have changed.
fn look(screens: &mut [Screen], settings: &Settings, parent: HWND, news: bool) -> Result<bool> {
    let (idle, windows, now) = (LOCKED.load(Relaxed) || DARK.load(Relaxed) || saving_battery(), windows(), Moment::now());
    let ready = READY.swap(0, Relaxed);
    let mut covered = 0;
    for (i, screen) in screens.iter_mut().enumerate() {
        if !unsafe { IsWindow(screen.window) }.as_bool() { // Explorer has gone and took it along
            return Ok(false);
        }
        let paused = idle || windows.iter().any(|window| covers(*window, screen.monitor.free));
        covered += paused as usize;
        if ready >> i & 1 != 0 {
            (screen.ready, screen.told) = (true, String::new());
        }
        if let Some(item) = settings.choice(&screen.monitor.name, now) {
            // Behind a game nothing is loaded by the clock: the next one comes when the desktop is back.
            let held = settings.items.iter().find(|item| paused && !news && item.source == screen.source);
            screen.show(held.unwrap_or(item), paused, i)?;
        }
        screen.keep_behind_icons(parent);
    }
    STATE.store(if covered == screens.len() { PAUSED as u32 } else { 0 }, Relaxed);
    // A game may change the resolution for itself: that is looked at when it is over.
    Ok(covered > 0 || monitors().iter().map(|monitor| &monitor.place).eq(screens.iter().map(|screen| &screen.monitor.place)))
}

struct Screen {
    monitor: Monitor,
    window: HWND,
    controller: ICoreWebView2Controller,
    view: ICoreWebView2,
    player: String, // address of wallpaper.html
    source: String,
    at: String,   // the page that is open
    ready: bool,  // it has loaded
    told: String, // what it was told last
    shown: bool,
}

/// file:///C:/… of a path
fn file_address(path: &Path) -> Result<String> {
    let mut address = vec![0u16; 4096];
    let mut length = address.len() as u32;
    unsafe { UrlCreateFromPathW(&HSTRING::from(path), PWSTR(address.as_mut_ptr()), &mut length, 0)? };
    Ok(String::from_utf16_lossy(&address[..length as usize]))
}

fn environment(data: &Path) -> Result<ICoreWebView2Environment> {
    let options = CoreWebView2EnvironmentOptions::default();
    // The browser takes the desktop for a covered window and would stop drawing. When to stop is decided by `look`.
    unsafe { options.set_additional_browser_arguments("--autoplay-policy=no-user-gesture-required --disable-features=CalculateNativeWinOcclusion".into()) };
    let options: ICoreWebView2EnvironmentOptions = options.into();
    let data = HSTRING::from(data);
    let (sender, receiver) = std::sync::mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |done| unsafe { CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &data, &options, &done) }.map_err(webview2_com::Error::WindowsError)),
        Box::new(move |result, environment| { let _ = sender.send(result.map(|()| environment)); Ok(()) })).map_err(error)?;
    receiver.recv().map_err(|_| Error::from(E_FAIL))??.ok_or(E_FAIL.into())
}

fn error(e: webview2_com::Error) -> Error {
    if let webview2_com::Error::WindowsError(e) = e { e } else { E_FAIL.into() }
}

impl Screen {
    fn open(environment: &ICoreWebView2Environment, parent: HWND, monitor: Monitor, player: &str, number: usize) -> Result<Self> {
        unsafe {
            let (mut corner, size) = (POINT { x: monitor.place.left, y: monitor.place.top }, (monitor.place.right - monitor.place.left, monitor.place.bottom - monitor.place.top));
            let _ = ScreenToClient(parent, &mut corner);
            // Layered: the desktop of 24H2 shows nothing else. Hidden until there is something to see.
            let window = CreateWindowExW(WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, SCREEN, None, WS_CHILD | WS_CLIPCHILDREN, corner.x, corner.y, size.0, size.1,
                parent, None, GetModuleHandleW(None)?, None)?;
            SetLayeredWindowAttributes(window, COLORREF(0), 255, LWA_ALPHA)?;
            let (environment, (sender, receiver)) = (environment.clone(), std::sync::mpsc::channel());
            CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                Box::new(move |done| environment.CreateCoreWebView2Controller(window, &done).map_err(webview2_com::Error::WindowsError)),
                Box::new(move |result, controller| { let _ = sender.send(result.map(|()| controller)); Ok(()) })).map_err(error)?;
            let controller = receiver.recv().map_err(|_| Error::from(E_FAIL))??.ok_or(Error::from(E_FAIL))?;
            controller.cast::<ICoreWebView2Controller2>()?.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: 0, G: 0, B: 0 })?;
            controller.SetBounds(RECT { left: 0, top: 0, right: size.0, bottom: size.1 })?;
            let view = controller.CoreWebView2()?;
            guard(&view, player, number)?;
            Ok(Self { monitor, window, controller, view, player: player.into(), source: String::new(), at: String::new(), ready: false, told: String::new(), shown: false })
        }
    }

    fn show(&mut self, Item { source, look, .. }: &Item, paused: bool, number: usize) -> Result<()> {
        let kind = kind(source).unwrap_or(Kind::Page);
        if self.source != *source {
            self.source = source.clone();
            BROKEN.fetch_and(!(1 << number), Relaxed);
            let at = if kind == Kind::Page { self.page(source)? } else { self.player.clone() };
            if self.at != at {
                (self.at, self.ready) = (at, false);
                unsafe { self.view.Navigate(&HSTRING::from(self.at.as_str()))? };
            }
        }
        if !self.ready {
            return Ok(());
        }
        if kind == Kind::Page {
            // The picture of a page cannot be stopped from outside, only hidden.
            let told = format!("document.documentElement.style.filter='brightness({}%)'", look.brightness);
            if self.told != told {
                unsafe {
                    self.view.ExecuteScript(&HSTRING::from(told.as_str()), None)?;
                }
                self.told = told;
            }
            unsafe { self.view.cast::<ICoreWebView2_8>()?.SetIsMuted(look.volume == 0)? };
        } else {
            let told = json!({ "source": file_address(Path::new(source))?, "film": kind == Kind::Film, "paused": paused, "volume": look.volume, "speed": look.speed,
                "brightness": look.brightness, "fit": look.fit }).to_string();
            if self.told != told {
                unsafe {
                    self.view.cast::<ICoreWebView2_8>()?.SetIsMuted(false)?;
                    self.view.PostWebMessageAsJson(&HSTRING::from(told.as_str()))?;
                }
                self.told = told;
            }
        }
        // A film stands still by itself and stays in view: nothing blinks when the window over it goes.
        let shown = kind == Kind::Film || !paused;
        if self.shown != shown {
            self.shown = shown;
            unsafe {
                self.controller.SetIsVisible(shown)?;
                let _ = ShowWindow(self.window, if shown { SW_SHOWNA } else { SW_HIDE });
            }
        }
        Ok(())
    }

    /// The address of a web page: a file gets a site of its own, or its scripts could not read what lies next to it.
    fn page(&self, source: &str) -> Result<String> {
        if is_address(source) {
            return Ok(source.into());
        }
        let path = Path::new(source);
        let (folder, name) = (path.parent().unwrap_or(path), path.file_name().unwrap_or_default().to_string_lossy());
        unsafe { self.view.cast::<ICoreWebView2_3>()?.SetVirtualHostNameToFolderMapping(w!("page.local"), &HSTRING::from(folder), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW)? };
        Ok(format!("https://page.local/{}", crate::feeds::escape(&name)))
    }

    /// Explorer now and then puts its wallpaper in front, or the icons behind.
    fn keep_behind_icons(&self, parent: HWND) {
        let Some(icons) = inside(parent, ICONS) else { return };
        unsafe {
            let (mut above, mut in_place) = (self.window, false);
            while let Ok(next) = GetWindow(above, GW_HWNDPREV) {
                above = next;
                match class(above).as_str() {
                    "WorkerW" => { in_place = false; break }
                    "SHELLDLL_DefView" => in_place = true,
                    _ => {}
                }
            }
            if !in_place {
                let _ = SetWindowPos(self.window, icons, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

/// A page from the network is only looked at: no windows, files, questions or permissions.
fn guard(view: &ICoreWebView2, player: &str, number: usize) -> Result<()> {
    let (mut token, player) = (Default::default(), player.to_string());
    unsafe {
        let settings = view.Settings()?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        view.add_NewWindowRequested(&NewWindowRequestedEventHandler::create(Box::new(|_, event| event.map_or(Ok(()), |event| event.SetHandled(true)))), &mut token)?;
        view.add_PermissionRequested(&PermissionRequestedEventHandler::create(Box::new(|_, event| event.map_or(Ok(()), |event| event.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)))), &mut token)?;
        view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(&DownloadStartingEventHandler::create(Box::new(|_, event| event.map_or(Ok(()), |event| event.SetCancel(true)))), &mut token)?;
        view.add_NavigationCompleted(&NavigationCompletedEventHandler::create(Box::new(move |_, event| {
            let mut done = BOOL(0);
            if let Some(event) = event {
                event.IsSuccess(&mut done)?;
            }
            if !done.as_bool() {
                BROKEN.fetch_or(1 << number, Relaxed);
            }
            READY.fetch_or(1 << number, Relaxed);
            Ok(())
        })), &mut token)?;
        // The player has only one thing to say: the file cannot be shown.
        view.add_WebMessageReceived(&WebMessageReceivedEventHandler::create(Box::new(move |_, event| {
            let mut source = PWSTR::null();
            if let Some(event) = event {
                event.Source(&mut source)?;
                if take_pwstr(source) == player {
                    BROKEN.fetch_or(1 << number, Relaxed);
                }
            }
            Ok(())
        })), &mut token)?;
        view.add_ProcessFailed(&ProcessFailedEventHandler::create(Box::new(|_, event| {
            let mut kind = Default::default();
            if let Some(event) = event {
                event.ProcessFailedKind(&mut kind)?;
                if [COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED, COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED].contains(&kind) {
                    LOST.store(true, Relaxed);
                }
            }
            Ok(())
        })), &mut token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        let item = |id: &str| Item { id: id.into(), name: id.into(), source: format!(r"C:\{id}.mp4"), look: Look { seconds: 600, ..Default::default() } };
        Settings { on: true, items: ["a", "b", "c"].map(item).into(), current: "b".into(), night: "c".into(), ..Default::default() }
    }

    fn shown(settings: &Settings, screen: &str, minute: i64) -> String {
        settings.choice(screen, Moment { utc: minute * 60_000, local: minute * 60_000 }).map(|item| item.id.clone()).unwrap_or_default()
    }

    #[test]
    fn what_can_be_shown() {
        for (source, expected) in [(r"D:\Кино\a.MP4", Some(Kind::Film)), ("a.gif", Some(Kind::Picture)), (r"C:\web\index.html", Some(Kind::Page)), ("https://a.com/x.mp4", Some(Kind::Page)),
            ("a.exe", None), ("https://", None), ("https:///x", None), ("file:///C:/a", None), ("javascript:alert(1)", None), ("https://a.com/ b", None), ("", None)] {
            assert_eq!(kind(source), expected, "{source}");
        }
    }

    #[test]
    fn wallpapers_change_by_the_clock() {
        let mut s = settings();
        assert_eq!(shown(&s, "1", 5000), "b");
        (s.change, s.since) = (Change::Round, 100 * 60_000);
        assert_eq!([90, 100, 109, 110, 120, 130].map(|minute| shown(&s, "1", minute)), ["b", "b", "b", "c", "a", "b"]);
        (s.change, s.dusk, s.dawn) = (Change::Night, 21 * 60, 7 * 60);
        assert_eq!([0, 419, 420, 1259, 1260].map(|minute| shown(&s, "1", minute)), ["c", "c", "b", "b", "c"]);
        (s.dusk, s.dawn) = (60, 120); // both after midnight
        assert_eq!([59, 60, 119, 120].map(|minute| shown(&s, "1", minute)), ["b", "c", "c", "b"]);
        s.screens.insert("2".into(), "a".into());
        assert_eq!((shown(&s, "2", 60), shown(&s, "1", 60)), ("a".into(), "c".into()), "a monitor with its own does not change");
    }

    #[test]
    fn the_round_goes_on_from_what_is_shown() {
        let at = |second: i64| Moment { utc: second * 1000, local: second * 1000 };
        let on = |s: &Settings, second| s.choice("1", at(second)).unwrap().id.clone();
        let s = settings().edit(at(5000), |s| { (s.change, s.seconds) = (Change::Round, Some(10)); Ok(()) }).unwrap();
        assert_eq!([5000, 5009, 5010, 5020, 5030].map(|second| on(&s, second)), ["b", "b", "c", "a", "b"], "starts with what is chosen");
        // «c» since 5010: it stays and is followed by its new neighbour, and the time it has left is the same.
        let moved = s.edit(at(5014), |s| { s.items.rotate_left(2); s.items.swap(1, 2); Ok(()) }).unwrap();
        assert_eq!([5014, 5019, 5020, 5030, 5040].map(|second| on(&moved, second)), ["c", "c", "b", "a", "c"]);
        let slower = s.edit(at(5014), |s| { s.seconds = Some(60); Ok(()) }).unwrap();
        assert_eq!([5014, 5073, 5074].map(|second| on(&slower, second)), ["c", "c", "a"]);
        // Only «c», the one in view, for 60 seconds: it starts them anew. The others keep their 10, and it its time when one of them gets another.
        let long = s.edit(at(5014), |s| { s.items[2].look.seconds = 60; Ok(()) }).unwrap();
        assert_eq!([5014, 5073, 5074, 5083, 5084, 5093, 5094, 5153, 5154].map(|second| on(&long, second)), ["c", "c", "a", "a", "b", "b", "c", "c", "a"]);
        assert_eq!([5014, 5074, 5083].map(|second| long.left(at(second))), [Some(60_000), Some(10_000), Some(1000)]);
        let other = s.edit(at(5014), |s| { s.items[0].look.seconds = 30; Ok(()) }).unwrap();
        assert_eq!([5019, 5020, 5049, 5050].map(|second| on(&other, second)), ["c", "a", "a", "b"]);
        // The one the round began with, pressed while another is shown.
        let pressed = s.edit(at(5014), |s| { s.current = "b".into(); Ok(()) }).unwrap();
        assert_eq!([5014, 5023, 5024].map(|second| on(&pressed, second)), ["b", "b", "c"]);
        let without = s.edit(at(5014), |s| { s.items.retain(|item| item.id != "b"); Ok(()) }).unwrap();
        assert_eq!([5014, 5020].map(|second| on(&without, second)), ["c", "a"]);
        let off = s.edit(at(5014), |s| { s.change = Change::Off; Ok(()) }).unwrap();
        assert_eq!((on(&off, 9000).as_str(), off.left(at(9000))), ("c", None));
    }

    #[test]
    fn settings_of_older_versions() {
        let read = |rest: &str| serde_json::from_str::<Settings>(&format!(r#"{{"items":[{{"id":"a","name":"a","source":"a.mp4"}},{{"id":"b","name":"b","source":"b.mp4"}}],{rest}}}"#)).unwrap().sane();
        let seconds = |rest: &str| read(rest).items[1].look.seconds;
        assert_eq!(seconds(r#""change":"round","minutes":180"#), 3 * 60 * 60);
        assert_eq!(seconds(r#""change":"off","minutes":60"#), 60, "nobody has chosen that hour");
        // What was one for all becomes the own of each, and is written as such.
        let old = read(r#""change":"round","seconds":10,"volume":30,"speed":140,"brightness":80,"fit":"contain""#);
        let look = Look { volume: 30, speed: 140, brightness: 80, fit: Fit::Contain, seconds: 10 };
        assert_eq!(old.items.iter().map(|item| &item.look).collect::<Vec<_>>(), [&look, &look]);
        let mut new = old.clone();
        new.items[0].look.speed = 50;
        let again: Settings = serde_json::from_str(&serde_json::to_string(&new).unwrap()).unwrap();
        assert_eq!((again.speed, again.sane()), (None, new));
    }

    #[test]
    fn strange_settings_become_sane() {
        let mut s = settings();
        s.items[1].source = r"C:\virus.exe".into();
        s.screens = [("1".to_string(), "b".to_string()), ("2".into(), "c".into())].into();
        s.items[0].look = Look { volume: 900, speed: 1, brightness: 0, seconds: 0, fit: Fit::Fill };
        s.dusk = 5000;
        let s = s.sane();
        assert_eq!((s.items.len(), s.current.as_str(), s.screens.len(), s.on), (2, "a", 1, true));
        assert_eq!((&s.items[0].look, s.dusk), (&Look { volume: 100, speed: 25, brightness: 20, seconds: 10, fit: Fit::Fill }, 1439));
        let empty = Settings { on: true, change: Change::Round, ..Default::default() }.sane();
        assert!(!empty.on && empty.choice("1", Moment::now()).is_none());
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), Settings::default());
        let text = serde_json::to_string(&settings()).unwrap();
        assert!(text.contains(r#""change":"off""#) && text.contains(r#""fit":"cover""#), "{text}");
    }

    #[test]
    fn a_film_stops_when_the_monitors_go_dark() {
        let tell = |state| {
            let news = POWERBROADCAST_SETTING { PowerSetting: DISPLAY, DataLength: 4, Data: [state] };
            unsafe { control(HWND::default(), WM_POWERBROADCAST, WPARAM(PBT_POWERSETTINGCHANGE as usize), LPARAM(&raw const news as isize)) };
            DARK.load(Relaxed)
        };
        assert_eq!([0, 1, 0, 2].map(tell), [true, false, true, false]);
    }

    #[test]
    fn a_window_over_the_desktop() {
        let free = RECT { left: 0, top: 0, right: 3840, bottom: 2100 };
        let window = |left, top, right, bottom| covers(RECT { left, top, right, bottom }, free);
        assert!(window(0, 0, 3840, 2160) && window(-8, -8, 3848, 2108) && window(1, 0, 3840, 2099));
        assert!(!window(0, 0, 1920, 2100) && !window(100, 100, 3840, 2100) && !window(3840, 0, 7680, 2160));
    }

    #[test]
    fn addresses_of_files() {
        assert_eq!(file_address(Path::new(r"C:\a b\100%#.mp4")).unwrap(), "file:///C:/a%20b/100%25%23.mp4");
        assert!(!monitors().is_empty());
    }
}
