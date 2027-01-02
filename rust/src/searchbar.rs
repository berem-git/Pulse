//! The search line: Ctrl+Space opens it in the middle of the screen, also while Pulse sits in the tray. A window of Windows itself, not a page:
//! it is there at once and costs nothing while it is closed. Runs on a thread of its own. Over a game the key is given back to Windows, so the game gets it.
use crate::app::{ask, copy_text, reveal};
use crate::disk::Res;
use crate::gdi::gdi_start;
use crate::overlay::is_game_window;
use crate::panel::{Brush, Graphics, Outline, argb, check, made};
use crate::programs::{on_com_thread, open_as_admin, open_as_user};
use crate::search::{self, Found, Kind};
use crate::shared::hurry;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::result::Result::Ok; // not the status of GDI+
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, Once, PoisonError, mpsc};
use std::thread;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_GETSEL, EM_REPLACESEL, EM_SETCUEBANNER, EM_SETLIMITTEXT, EM_SETSEL, ODS_SELECTED};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Owned, PCWSTR, w};

// From other threads and from `set`.
const SWITCHED: u32 = WM_APP + 1;
const ANSWERED: u32 = WM_APP + 2;
const MORE: u32 = WM_APP + 3; // to search in
const PICTURE: u32 = WM_APP + 4;
const OPENED: u32 = WM_APP + 5;

const KEY: i32 = 1;
const FORGET: usize = 1; // timers
const LOOK: usize = 2;
/// The list of files takes some 100 MB: after so many ms it is let go.
const KEPT: u32 = 5 * 60_000;

/// The key it opens with: the virtual key, in the high half MOD_ALT, MOD_CONTROL and MOD_SHIFT. 0: switched off.
static WANTED: AtomicU32 = AtomicU32::new(0);
const CTRL_SPACE: u32 = MOD_CONTROL.0 << 16 | VK_SPACE.0 as u32;
static TAKEN: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static ASKED: AtomicU32 = AtomicU32::new(0); // number of the last search: older ones give up
static ANSWER: Mutex<Option<Answer>> = Mutex::new(None);
static RESULT: Mutex<Option<Res<()>>> = Mutex::new(None); // of opening
static PICTURES: Mutex<BTreeMap<String, Option<Picture>>> = Mutex::new(BTreeMap::new());

struct Answer {
    number: u32,
    keep: bool, // what was selected
    found: Vec<Found>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tell(message: u32) {
    let _ = unsafe { PostMessageW(HWND(WINDOW.load(Relaxed) as _), message, None, None) };
}

/// A key that other programs need alone is not taken from them.
pub fn sane(key: u32) -> u32 {
    let (held, code) = (key >> 16, VIRTUAL_KEY(key as u16));
    let alone = (VK_F1.0..=VK_F24.0).contains(&code.0) || [VK_PAUSE, VK_SCROLL].contains(&code);
    if (1..=254).contains(&code.0) && held <= 7 && (alone || held & (MOD_CONTROL | MOD_ALT).0 != 0) { key } else { CTRL_SPACE }
}

/// Another program has the key.
pub fn taken() -> bool {
    TAKEN.load(Relaxed)
}

/// Waits for the thread of the search, so that `taken` is right after it: not for the thread of the window.
pub fn set(on: bool, key: u32) {
    static THREAD: Once = Once::new();
    WANTED.store(if on { key } else { 0 }, Relaxed);
    if on {
        THREAD.call_once(|| {
            let (ready, started) = mpsc::channel();
            thread::spawn(move || run(ready));
            let _ = started.recv();
        });
    }
    unsafe { SendMessageTimeoutW(HWND(WINDOW.load(Relaxed) as _), SWITCHED, None, None, SMTO_ABORTIFHUNG, 1000, None) };
}

thread_local! {
    static BAR: RefCell<Option<Rc<Bar>>> = const { RefCell::new(None) };
}

fn bar() -> Option<Rc<Bar>> {
    BAR.with(|bar| bar.borrow().clone())
}

fn run(ready: mpsc::Sender<()>) {
    hurry();
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    gdi_start();
    let Ok(new) = Bar::new() else { return };
    WINDOW.store(new.window.0 as isize, Relaxed);
    let new = Rc::new(new);
    BAR.with(|bar| *bar.borrow_mut() = Some(new.clone()));
    unsafe extern "system" fn front(_: HWINEVENTHOOK, _: u32, window: HWND, _: i32, _: i32, _: u32, _: u32) {
        if let Some(bar) = bar() {
            bar.listen(window);
            // In the middle of a change there may be no window in front, and the end of a program is not always told.
            unsafe { SetTimer(bar.window, LOOK, 500, None) };
        }
    }
    // Without a game nothing is asked again and again: Windows tells when another window comes to the front.
    unsafe { SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(front), 0, 0, WINEVENT_OUTOFCONTEXT) };
    new.listen(unsafe { GetForegroundWindow() });
    let _ = ready.send(());
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        if !new.before(&message) {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}

// ---------- the look ----------

const BACK: u32 = 0x12141E;
const EDGE: u32 = 0x2C3044;
const LINE: u32 = 0x232738;
const CHOSEN: u32 = 0x262A3D;
const TEXT: u32 = 0xECEEF6;
const MUTED: u32 = 0x9A9FB8;
const BAD: u32 = 0xFF8095;
const ACCENT: u32 = 0xA64DFF;
const THUMB: u32 = 0x3D4359;
const HELD: u32 = 0x6A7191; // the thumb under the mouse button

// At 100 %.
const WIDTH: i32 = 720;
const TOP: i32 = 62;    // the field
const FILTERS: i32 = 46;
const ROW: i32 = 52;
const ROWS: i32 = 7;
const FOOT: i32 = 38;
const SIDE: i32 = 20;
const ICON: i32 = 32;
const STRIP: i32 = 20; // at the right edge, for the thumb of the list

const KINDS: [(Kind, PCWSTR, i32); 4] = [(Kind::All, w!("Всё"), 56), (Kind::Programs, w!("Приложения"), 116), (Kind::Folders, w!("Папки"), 74), (Kind::Files, w!("Файлы"), 76)];

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Open,
    Admin,
    Show,
    Copy,
}
const ACTS: [(Act, PCWSTR); 4] = [(Act::Open, w!("Открыть")), (Act::Admin, w!("Запуск от имени администратора")), (Act::Show, w!("Показать в Проводнике")), (Act::Copy, w!("Копировать путь"))];

impl Act {
    fn run(self, found: &Found) -> Res<()> {
        let folder = if found.kind == Kind::Files { &found.folder } else { "" };
        match self {
            Act::Open => open_as_user(&found.target, folder),
            Act::Admin => open_as_admin(&found.target, folder),
            Act::Copy => {
                let place = search::place(found)?;
                ask(move || copy_text(&place)).unwrap_or(Ok(()))
            }
            Act::Show => match search::place(found)? {
                place if found.kind == Kind::Programs && Path::new(&place).is_dir() => open_as_user(&place, ""), // nobody may look into the folder around it
                place => reveal(&place),
            },
        }
    }
}

fn colour(rgb: u32) -> COLORREF {
    COLORREF(rgb >> 16 | rgb & 0xFF00 | (rgb & 0xFF) << 16)
}

/// A picture of Windows; freed with it.
enum Picture {
    Icon(Owned<HICON>),
    Bitmap(Owned<HBITMAP>),
}
unsafe impl Send for Picture {} // these belong to the process, not to a thread

/// Files of these kinds have a picture of their own, all others that of their kind: nothing of another program is loaded for it.
const OWN: [&str; 4] = ["exe", "ico", "lnk", "url"];

fn picture_key(found: &Found) -> String {
    let ending = search::ending(&found.name);
    match found.kind {
        Kind::Files if !OWN.contains(&ending.as_str()) => format!(".{ending}"),
        Kind::Folders => String::new(),
        _ => found.target.clone(),
    }
}

/// `AlphaBlend` wants the colours multiplied by the alpha; some icons come so, some do not, and those get coloured edges.
fn multiply(pixels: &mut [[u8; 4]]) {
    if pixels.iter().any(|pixel| pixel[..3].iter().any(|&part| part > pixel[3])) {
        for [b, g, r, alpha] in pixels {
            for part in [b, g, r] {
                *part = (*part as u32 * *alpha as u32 / 255) as u8;
            }
        }
    }
}

/// On a COM thread.
fn picture(found: &Found, size: i32) -> Option<Picture> {
    unsafe {
        if found.kind == Kind::Programs {
            let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(&found.target), None).ok()?;
            let bitmap = Owned::new(item.GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY).ok()?);
            let mut about = BITMAP::default();
            GetObjectW(*bitmap, size_of::<BITMAP>() as i32, Some((&raw mut about).cast()));
            if about.bmBitsPixel == 32 && !about.bmBits.is_null() {
                let _ = GdiFlush();
                multiply(std::slice::from_raw_parts_mut(about.bmBits.cast(), (about.bmWidth * about.bmHeight) as usize));
            }
            return Some(Picture::Bitmap(bitmap));
        }
        let key = picture_key(found);
        let (path, kind) = match found.kind {
            Kind::Folders => ("x", FILE_ATTRIBUTE_DIRECTORY),
            _ => (key.as_str(), FILE_ATTRIBUTE_NORMAL),
        };
        let own = found.kind == Kind::Files && OWN.contains(&search::ending(&found.name).as_str());
        let flags = SHGFI_ICON | SHGFI_LARGEICON | if own { SHGFI_FLAGS(0) } else { SHGFI_USEFILEATTRIBUTES };
        let mut info = SHFILEINFOW::default();
        SHGetFileInfoW(&HSTRING::from(path), kind, Some(&mut info), size_of::<SHFILEINFOW>() as u32, flags);
        (!info.hIcon.is_invalid()).then(|| Picture::Icon(Owned::new(info.hIcon)))
    }
}

struct Fonts {
    field: Owned<HFONT>,
    name: Owned<HFONT>,
    small: Owned<HFONT>,
    signs: Owned<HFONT>,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        let font = |size: f32, weight: FONT_WEIGHT, name| unsafe {
            Owned::new(CreateFontW(-(size * scale).round() as i32, 0, 0, 0, weight.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32,
                CLEARTYPE_QUALITY.0 as u32, 0, name))
        };
        let text = w!("Segoe UI Variable Text");
        Self { field: font(20.0, FW_NORMAL, text), name: font(15.0, FW_NORMAL, text), small: font(12.5, FW_NORMAL, text), signs: font(18.0, FW_NORMAL, w!("Segoe Fluent Icons")) }
    }
}

/// Drawn beside the screen and put there at once: nothing flickers.
struct Canvas {
    to: HDC,
    place: RECT,
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
}

impl Canvas {
    fn new(to: HDC, place: RECT) -> Self {
        unsafe {
            let (dc, bitmap) = (CreateCompatibleDC(to), CreateCompatibleBitmap(to, place.right - place.left, place.bottom - place.top));
            let before = SelectObject(dc, bitmap);
            let _ = SetViewportOrgEx(dc, -place.left, -place.top, None);
            SetBkMode(dc, TRANSPARENT);
            let brush = Owned::new(CreateSolidBrush(colour(BACK)));
            FillRect(dc, &place, *brush);
            Self { to, place, dc, bitmap, before }
        }
    }

    fn text(&self, font: &HFONT, ink: u32, text: &str, mut place: RECT, how: DRAW_TEXT_FORMAT) {
        let mut text: Vec<u16> = text.encode_utf16().collect();
        if text.is_empty() {
            return;
        }
        unsafe {
            SelectObject(self.dc, *font);
            SetTextColor(self.dc, colour(ink));
            DrawTextW(self.dc, &mut text, &mut place, how | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        }
    }

    fn round(&self, rgb: u32, place: RECT, radius: f32) -> Res<()> {
        let g = Graphics(made(|g| unsafe { GdipCreateFromHDC(self.dc, g) })?);
        let path = Outline(made(|p| unsafe { GdipCreatePath(FillModeAlternate, p) })?);
        let (x, y, size) = (place.left as f32, place.top as f32, radius * 2.0);
        let (right, bottom) = (place.right as f32 - size - 1.0, place.bottom as f32 - size - 1.0);
        for (x, y, from) in [(x, y, 180.0), (right, y, 270.0), (right, bottom, 0.0), (x, bottom, 90.0)] {
            check(unsafe { GdipAddPathArc(path.0, x, y, size, size, from, 90.0) })?;
        }
        check(unsafe { GdipClosePathFigure(path.0) })?;
        check(unsafe { GdipSetSmoothingMode(g.0, SmoothingModeAntiAlias) })?;
        check(unsafe { GdipFillPath(g.0, Brush::new(argb(255, rgb))?.0.cast(), path.0) })
    }

    fn picture(&self, picture: &Picture, x: i32, y: i32, size: i32) {
        unsafe {
            match picture {
                Picture::Icon(icon) => { let _ = DrawIconEx(self.dc, x, y, **icon, size, size, 0, None, DI_NORMAL); }
                Picture::Bitmap(bitmap) => {
                    let mut about = BITMAP::default();
                    GetObjectW(**bitmap, size_of::<BITMAP>() as i32, Some((&raw mut about).cast()));
                    let from = CreateCompatibleDC(self.dc);
                    let before = SelectObject(from, **bitmap);
                    let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                    let _ = AlphaBlend(self.dc, x, y, size, size, from, 0, 0, about.bmWidth, about.bmHeight, blend);
                    SelectObject(from, before);
                    let _ = DeleteDC(from);
                }
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        let RECT { left, top, right, bottom } = self.place;
        unsafe {
            let _ = BitBlt(self.to, left, top, right - left, bottom - top, self.dc, left, top, SRCCOPY);
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Where the thumb starts and how long it is. None: all rows are seen.
fn thumb(rows: i32, seen: i32, top: i32, high: i32, least: i32) -> Option<(i32, i32)> {
    (rows > seen).then(|| {
        let length = (high * seen / rows).max(least);
        ((high - length) * top.min(rows - seen) / (rows - seen), length)
    })
}

// ---------- the window ----------

/// Every field is held only for a moment: Windows calls `procedure` from inside of most of its functions.
struct Bar {
    window: HWND,
    field: HWND,
    list: HWND,
    filters: [HWND; 4],
    back: HBRUSH,
    scale: Cell<f32>,
    fonts: RefCell<Rc<Fonts>>,
    kind: Cell<usize>, // in `KINDS`
    rows: RefCell<Vec<Found>>,
    shown: Cell<u32>,  // number of the search the rows are of
    enter: Cell<Option<Act>>, // wanted before the answer to what was typed
    error: RefCell<String>,
    listening: Cell<u32>, // the key that is ours now, 0: none
    pressed: Cell<Option<usize>>, // the row under the mouse button
    game: Cell<HWND>, // in front
    top: Cell<isize>,  // the first row that is seen
    held: Cell<Option<i32>>, // where the mouse has taken the thumb
    mouse: Cell<POINT>, // a list that appears under a mouse at rest is not pointed at
}

impl Bar {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)?;
            let back = CreateSolidBrush(colour(BACK));
            let class = WNDCLASSW { style: CS_DROPSHADOW, lpfnWndProc: Some(procedure), hInstance: instance.into(), hCursor: LoadCursorW(None, IDC_ARROW)?, hbrBackground: back,
                lpszClassName: w!("PulseSearch"), ..Default::default() };
            RegisterClassW(&class);
            let window = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("PulseSearch"), w!("Поиск Pulse"), WS_POPUP | WS_CLIPCHILDREN, 0, 0, 1, 1, None, None, instance, None)?;
            let (corners, edge) = (DWMWCP_ROUND, colour(EDGE));
            let _ = DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corners).cast(), 4);
            let _ = DwmSetWindowAttribute(window, DWMWA_BORDER_COLOR, (&raw const edge).cast(), 4);
            let child = |class, name, style: i32| CreateWindowExW(WINDOW_EX_STYLE(0), class, name, WS_CHILD | WINDOW_STYLE(style as u32), 0, 0, 1, 1, window, None, instance, None);
            let visible = WS_VISIBLE.0 as i32;
            let field = child(w!("EDIT"), w!(""), visible | ES_AUTOHSCROLL)?;
            SendMessageW(field, EM_SETLIMITTEXT, WPARAM(200), None);
            SendMessageW(field, EM_SETCUEBANNER, WPARAM(1), LPARAM(w!("Приложение, файл, папка или /путь").0 as isize));
            let list = child(w!("LISTBOX"), w!("Найденное"), WS_VSCROLL.0 as i32 | LBS_DISABLENOSCROLL | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT)?;
            let mut filters = [HWND::default(); 4];
            for (filter, (_, name, _)) in filters.iter_mut().zip(KINDS) {
                *filter = child(w!("BUTTON"), name, visible | BS_OWNERDRAW)?;
            }
            Ok(Self { window, field, list, filters, back, scale: Cell::new(0.0), fonts: RefCell::new(Rc::new(Fonts::new(1.0))), kind: Cell::new(0), rows: Default::default(), shown: Cell::new(0),
                enter: Cell::new(None), error: Default::default(), listening: Cell::new(0), pressed: Cell::new(None), game: Default::default(), top: Cell::new(0), held: Cell::new(None), mouse: Default::default() })
        }
    }

    fn fonts(&self) -> Rc<Fonts> {
        self.fonts.borrow().clone()
    }

    fn px(&self, size: i32) -> i32 {
        (size as f32 * self.scale.get()).round() as i32
    }

    /// Takes the key or gives it back: what is registered never reaches the program in front.
    fn listen(&self, front: HWND) {
        let game = is_game_window(front);
        self.game.set(if game { front } else { HWND::default() });
        let wanted = if game { 0 } else { WANTED.load(Relaxed) };
        if wanted != self.listening.get() {
            if self.listening.take() != 0 {
                let _ = unsafe { UnregisterHotKey(self.window, KEY) };
            }
            let taken = wanted != 0 && unsafe { RegisterHotKey(self.window, KEY, HOT_KEY_MODIFIERS(wanted >> 16) | MOD_NOREPEAT, wanted & 0xFFFF) }.is_err();
            self.listening.set(if taken { 0 } else { wanted });
            TAKEN.store(taken, Relaxed);
        }
    }

    /// Half a second after a change, and as long as a game or nothing is in front.
    fn look(&self) {
        let front = unsafe { GetForegroundWindow() };
        if front.is_invalid() {
            return;
        }
        if front != self.game.get() {
            self.listen(front);
        }
        if self.game.get().is_invalid() {
            let _ = unsafe { KillTimer(self.window, LOOK) };
        } else {
            unsafe { SetTimer(self.window, LOOK, 1000, None) };
        }
    }

    fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.window) }.as_bool()
    }

    fn open(&self) {
        unsafe {
            let _ = KillTimer(self.window, FORGET);
            // In the middle of the screen the mouse is on.
            let (mut mouse, mut screen, mut dpi) = (POINT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() }, (96, 96));
            let _ = GetCursorPos(&mut mouse);
            let monitor = MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut screen);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi.0, &mut dpi.1);
            self.mouse.set(mouse);
            self.place(screen.rcWork, dpi.0 as f32 / 96.0);
            self.kind.set(0);
            self.error.borrow_mut().clear();
            let _ = SetWindowTextW(self.field, w!(""));
            self.fill(vec![]);
            self.ask(false);
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
            let _ = SetFocus(self.field);
        }
        thread::spawn(|| search::read(|| tell(MORE)));
    }

    fn place(&self, area: RECT, scale: f32) {
        if self.scale.replace(scale) != scale {
            *self.fonts.borrow_mut() = Rc::new(Fonts::new(scale));
            lock(&PICTURES).clear();
        }
        let fonts = self.fonts();
        let px = |size| self.px(size);
        // A low screen has fewer rows.
        let rows = ((area.bottom - area.top - px(TOP + FILTERS + FOOT + 40)) / px(ROW)).clamp(1, ROWS);
        let (width, height) = (px(WIDTH), px(TOP + FILTERS + FOOT) + rows * px(ROW));
        unsafe {
            let dc = GetDC(self.field);
            let before = SelectObject(dc, *fonts.field);
            let mut about = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut about);
            SelectObject(dc, before);
            ReleaseDC(self.field, dc);
            SendMessageW(self.field, WM_SETFONT, WPARAM(fonts.field.0 as usize), None);
            let left = px(SIDE + 34);
            let _ = MoveWindow(self.field, left, (px(TOP) - about.tmHeight) / 2, width - left - px(SIDE), about.tmHeight, true);
            let mut x = px(SIDE);
            for (filter, (_, _, wide)) in self.filters.iter().zip(KINDS) {
                let _ = MoveWindow(*filter, x, px(TOP + 8), px(wide), px(30), true);
                x += px(wide + 6);
            }
            SendMessageW(self.list, LB_SETITEMHEIGHT, None, LPARAM(px(ROW) as isize));
            // The list scrolls with a bar of Windows, which is cut off: `paint` draws one that fits.
            let (wide, high) = (width - px(8) - px(STRIP), rows * px(ROW));
            let _ = MoveWindow(self.list, px(8), px(TOP + FILTERS), wide + GetSystemMetricsForDpi(SM_CXVSCROLL, (96.0 * scale) as u32), high, true);
            SetWindowRgn(self.list, CreateRectRgn(0, 0, wide, high), true); // Windows owns the region now
            let (x, y) = ((area.left + area.right - width) / 2, (area.top + area.bottom - height) / 2);
            let _ = SetWindowPos(self.window, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
        }
    }

    fn hide(&self) {
        if self.visible() {
            ASKED.fetch_add(1, Relaxed); // what is still looked for is not wanted any more
            self.enter.set(None);
            unsafe {
                let _ = EndMenu();
                let _ = ShowWindow(self.window, SW_HIDE);
                SetTimer(self.window, FORGET, KEPT, None);
            }
        }
    }

    fn forget(&self) {
        if search::forget() {
            let _ = unsafe { KillTimer(self.window, FORGET) };
            self.fill(vec![]);
            lock(&PICTURES).clear();
        }
    }

    fn text(&self) -> String {
        let mut text = [0; 256];
        let length = unsafe { GetWindowTextW(self.field, &mut text) } as usize;
        String::from_utf16_lossy(&text[..length])
    }

    /// Searches for what is in the field. `keep`: only more files are known, the selection stays.
    fn ask(&self, keep: bool) {
        let number = ASKED.fetch_add(1, Relaxed) + 1;
        let (text, kind, size) = (self.text(), KINDS[self.kind.get()].0, self.px(ICON));
        thread::spawn(move || {
            let current = || ASKED.load(Relaxed) == number;
            if !current() {
                return;
            }
            let found = search::find(&text, kind);
            let _ = on_com_thread(|| {
                let pictures = found.clone();
                if current() {
                    *lock(&ANSWER) = Some(Answer { number, keep, found });
                    tell(ANSWERED);
                }
                for found in pictures {
                    let key = picture_key(&found);
                    if !current() {
                        return;
                    }
                    if !lock(&PICTURES).contains_key(&key) {
                        let picture = picture(&found, size);
                        lock(&PICTURES).insert(key, picture);
                        tell(PICTURE);
                    }
                }
            });
        });
    }

    fn answered(&self) {
        let Some(answer) = lock(&ANSWER).take().filter(|answer| answer.number == ASKED.load(Relaxed)) else { return };
        // The first one was not chosen by anybody: a better one takes its place.
        let first = self.rows.borrow().first().cloned();
        let selected = self.selected().filter(|found| answer.keep && first.as_ref() != Some(found));
        let at = answer.found.iter().position(|found| selected.as_ref() == Some(found)).unwrap_or(0);
        self.shown.set(answer.number);
        self.fill(answer.found);
        unsafe { SendMessageW(self.list, LB_SETCURSEL, WPARAM(at), None) };
        if let Some(act) = self.enter.take() {
            self.start(act);
        }
    }

    fn fill(&self, found: Vec<Found>) {
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, WPARAM(0), None);
            SendMessageW(self.list, LB_RESETCONTENT, None, None);
            for found in &found {
                SendMessageW(self.list, LB_ADDSTRING, None, LPARAM(HSTRING::from(&found.name).as_ptr() as isize));
            }
            let empty = found.is_empty();
            *self.rows.borrow_mut() = found;
            self.top.set(0);
            SendMessageW(self.list, WM_SETREDRAW, WPARAM(1), None);
            let _ = ShowWindow(self.list, if empty { SW_HIDE } else { SW_SHOWNA });
            let _ = InvalidateRect(self.list, None, true);
            let _ = InvalidateRect(self.window, None, false);
        }
    }

    fn selected(&self) -> Option<Found> {
        let at = unsafe { SendMessageW(self.list, LB_GETCURSEL, None, None) }.0;
        self.rows.borrow().get(usize::try_from(at).ok()?).cloned()
    }

    /// With what is selected.
    fn start(&self, act: Act) {
        if self.shown.get() != ASKED.load(Relaxed) {
            self.enter.set(Some(act)); // the rows are of an older text
        } else if let Some(found) = self.selected() {
            // Who types a path looks for a place.
            self.work(found.clone(), if act == Act::Open && found.kind == Kind::Files && search::is_path(&self.text()) { Act::Show } else { act });
        }
    }

    /// The line goes when Explorer has taken it: only from a window in front it may bring another one there.
    fn work(&self, found: Found, act: Act) {
        thread::spawn(move || {
            *lock(&RESULT) = Some(act.run(&found));
            tell(OPENED);
        });
    }

    /// For the selected row, at a place of the screen.
    fn menu(&self, place: POINT) {
        let Some(found) = self.selected() else { return };
        let elevates = search::elevates(&found);
        let chosen = unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (i, (_, name)) in ACTS.iter().enumerate().filter(|(_, (act, _))| *act != Act::Admin || elevates) {
                let _ = AppendMenuW(menu, MF_STRING, i + 1, *name);
            }
            let chosen = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0, place.x, place.y, self.window, None);
            let _ = DestroyMenu(menu);
            // The press that only closed the menu is not one on the row under it.
            let _ = PeekMessageW(&mut MSG::default(), None, WM_LBUTTONDOWN, WM_LBUTTONDOWN, PM_REMOVE);
            chosen.0 as usize
        };
        if let Some((act, _)) = chosen.checked_sub(1).and_then(|i| ACTS.get(i)) {
            self.work(found, *act); // the rows may be others by now
        }
    }

    /// As by the keyboard: under the selected row.
    fn menu_below(&self) {
        let mut row = RECT::default();
        unsafe {
            SendMessageW(self.list, LB_GETITEMRECT, WPARAM(SendMessageW(self.list, LB_GETCURSEL, None, None).0 as usize), LPARAM(&raw mut row as isize));
            let mut place = POINT { x: row.left + self.px(56), y: row.bottom };
            let _ = ClientToScreen(self.list, &mut place);
            self.menu(place);
        }
    }

    fn opened(&self) {
        match lock(&RESULT).take() {
            Some(Err(e)) => {
                *self.error.borrow_mut() = format!("Не получилось: {e}");
                let _ = unsafe { InvalidateRect(self.window, None, false) };
            }
            _ => self.hide(),
        }
    }

    fn choose(&self, kind: usize) {
        self.kind.set(kind);
        unsafe {
            self.filters.iter().for_each(|filter| { let _ = InvalidateRect(*filter, None, false); });
            let _ = SetFocus(self.field);
        }
        self.ask(false);
    }

    /// Where the list stands beside its rows, and its thumb: place and length. None: every row is seen.
    fn strip(&self) -> (RECT, Option<(i32, i32)>) {
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(self.window, &mut area) };
        let strip = RECT { left: area.right - self.px(STRIP), top: self.px(TOP + FILTERS), right: area.right, bottom: area.bottom - self.px(FOOT) };
        let high = strip.bottom - strip.top;
        (strip, thumb(self.rows.borrow().len() as i32, high / self.px(ROW), self.top.get() as i32, high, self.px(36)))
    }

    /// The mouse beside the list, `y` in the window: takes the thumb, or brings it there.
    fn take(&self, x: i32, y: i32) {
        let (strip, Some((from, length))) = self.strip() else { return };
        let y = y - strip.top;
        if x >= strip.left && (0..strip.bottom - strip.top).contains(&y) {
            self.held.set(Some(if (from..from + length).contains(&y) { y - from } else { length / 2 }));
            unsafe { SetCapture(self.window) };
            self.drag(y + strip.top);
        }
    }

    fn drag(&self, y: i32) {
        if let (Some(held), (strip, Some((_, length)))) = (self.held.get(), self.strip()) {
            let (high, hidden) = (strip.bottom - strip.top, self.rows.borrow().len() as i32 - (strip.bottom - strip.top) / self.px(ROW));
            let top = ((y - strip.top - held) as f32 / (high - length).max(1) as f32 * hidden as f32).round().clamp(0.0, hidden as f32);
            unsafe { SendMessageW(self.list, LB_SETTOPINDEX, WPARAM(top as usize), None) };
            let _ = unsafe { InvalidateRect(self.window, Some(&strip), false) };
        }
    }

    fn release(&self) {
        if self.held.take().is_some() {
            let _ = unsafe { ReleaseCapture() };
            let _ = unsafe { InvalidateRect(self.window, Some(&self.strip().0), false) };
        }
    }

    /// Of the list, under the mouse.
    fn pointed(&self, place: LPARAM) -> Option<usize> {
        let item = unsafe { SendMessageW(self.list, LB_ITEMFROMPOINT, None, place) }.0 as usize;
        (item >> 16 == 0 && item < self.rows.borrow().len()).then_some(item)
    }

    /// The field of Windows has no such keys: deletes what is selected, or the word before or after the caret.
    fn erase(&self, back: bool) {
        let (mut from, mut to, mut text) = (0u32, 0u32, [0; 256]);
        unsafe {
            SendMessageW(self.field, EM_GETSEL, WPARAM(&mut from as *mut _ as usize), LPARAM(&mut to as *mut _ as isize));
            if from == to {
                let length = GetWindowTextW(self.field, &mut text) as usize;
                let (before, after) = text[..length].split_at(length.min(to as usize));
                if back {
                    from -= word(before.iter().rev()) as u32;
                } else {
                    to += word(after.iter()) as u32;
                }
                SendMessageW(self.field, EM_SETSEL, WPARAM(from as usize), LPARAM(to as isize));
            }
            SendMessageW(self.field, EM_REPLACESEL, WPARAM(1), LPARAM(w!("").0 as isize));
        }
    }

    /// The keys and the mouse before the controls get them. True: done.
    fn before(&self, message: &MSG) -> bool {
        unsafe {
            let down = |key: VIRTUAL_KEY| GetKeyState(key.0 as i32) < 0;
            let ctrl = down(VK_CONTROL) && !down(VK_MENU); // both are AltGr
            match message.message {
                WM_KEYDOWN if message.hwnd == self.field => match VIRTUAL_KEY(message.wParam.0 as u16) {
                    key @ (VK_BACK | VK_DELETE) if ctrl => self.erase(key == VK_BACK),
                    VK_A if ctrl => { SendMessageW(self.field, EM_SETSEL, WPARAM(0), LPARAM(-1)); }
                    VK_ESCAPE => self.hide(),
                    VK_RETURN => self.start(Act::Open),
                    VK_TAB => self.choose((self.kind.get() + if down(VK_SHIFT) { KINDS.len() - 1 } else { 1 }) % KINDS.len()),
                    VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT => { SendMessageW(self.list, WM_KEYDOWN, message.wParam, message.lParam); }
                    _ => return false,
                },
                // The field has a menu of its own, for the mouse.
                WM_KEYUP if message.hwnd == self.field && VIRTUAL_KEY(message.wParam.0 as u16) == VK_APPS => self.menu_below(),
                WM_SYSKEYDOWN if message.hwnd == self.field && VIRTUAL_KEY(message.wParam.0 as u16) == VK_F10 && down(VK_SHIFT) => self.menu_below(),
                WM_MOUSEWHEEL if message.hwnd != self.list => { SendMessageW(self.list, WM_MOUSEWHEEL, message.wParam, message.lParam); }
                WM_MOUSEMOVE if message.hwnd == self.list => {
                    if self.mouse.replace(message.pt) != message.pt && let Some(item) = self.pointed(message.lParam) {
                        if SendMessageW(self.list, LB_GETCURSEL, None, None).0 != item as isize {
                            SendMessageW(self.list, LB_SETCURSEL, WPARAM(item), None);
                        }
                    }
                }
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if message.hwnd == self.list => self.pressed.set(self.pointed(message.lParam)), // the keyboard stays with the field
                WM_LBUTTONUP | WM_RBUTTONUP if message.hwnd == self.list => if let Some(item) = self.pointed(message.lParam) {
                    SendMessageW(self.list, LB_SETCURSEL, WPARAM(item), None);
                    if message.message == WM_RBUTTONUP {
                        self.menu(message.pt);
                    } else if self.pressed.take() == Some(item) {
                        self.start(Act::Open);
                    }
                },
                _ => return false,
            }
        }
        true
    }

    fn draw(&self, item: &DRAWITEMSTRUCT) {
        let canvas = Canvas::new(item.hDC, item.rcItem);
        let (fonts, place, px) = (self.fonts(), item.rcItem, |size| self.px(size));
        if let Some(at) = self.filters.iter().position(|filter| *filter == item.hwndItem) {
            let on = at == self.kind.get();
            if on {
                let _ = canvas.round(ACCENT, place, px(15) as f32 - 1.0);
            }
            canvas.text(&fonts.name, if on { 0xFFFFFF } else { MUTED }, &unsafe { KINDS[at].1.to_string() }.unwrap_or_default(), place, DT_CENTER);
            return;
        }
        // However the list was scrolled, new rows come into sight.
        let top = unsafe { SendMessageW(self.list, LB_GETTOPINDEX, None, None) }.0;
        if self.top.replace(top) != top {
            let _ = unsafe { InvalidateRect(self.window, Some(&self.strip().0), false) };
        }
        let rows = self.rows.borrow();
        let Some(found) = rows.get(item.itemID as usize) else { return };
        if item.itemState.0 & ODS_SELECTED.0 != 0 { // the list still names the row that is just left
            let _ = canvas.round(CHOSEN, RECT { top: place.top + px(1), bottom: place.bottom - px(1), ..place }, px(9) as f32);
        }
        if let Some(Some(picture)) = lock(&PICTURES).get(&picture_key(found)) {
            canvas.picture(picture, place.left + px(12), place.top + (place.bottom - place.top - px(ICON)) / 2, px(ICON));
        }
        let text = RECT { left: place.left + px(56), right: place.right - px(14), ..place };
        let about = if found.kind == Kind::Programs { "Приложение" } else { &found.folder };
        canvas.text(&fonts.name, TEXT, &found.name, RECT { top: place.top + px(6), bottom: place.top + px(29), ..text }, DT_END_ELLIPSIS);
        canvas.text(&fonts.small, MUTED, about, RECT { top: place.top + px(27), bottom: place.top + px(46), ..text }, DT_PATH_ELLIPSIS);
    }

    /// Everything around the controls.
    fn paint(&self) {
        unsafe {
            let (mut paint, mut area) = (PAINTSTRUCT::default(), RECT::default());
            let dc = BeginPaint(self.window, &mut paint);
            let _ = GetClientRect(self.window, &mut area);
            {
                let (canvas, fonts, px) = (Canvas::new(dc, area), self.fonts(), |size| self.px(size));
                canvas.text(&fonts.signs, MUTED, "\u{E721}", RECT { left: px(SIDE), right: px(SIDE + 30), top: 0, bottom: px(TOP) }, DT_LEFT);
                let line = Owned::new(CreateSolidBrush(colour(LINE)));
                FillRect(canvas.dc, &RECT { top: px(TOP), bottom: px(TOP) + 1, ..area }, *line);
                let foot = RECT { left: px(SIDE), top: area.bottom - px(FOOT), right: area.right - px(SIDE), bottom: area.bottom };
                FillRect(canvas.dc, &RECT { top: foot.top, bottom: foot.top + 1, ..area }, *line);
                if let (strip, Some((from, length))) = self.strip() {
                    let (left, wide) = (strip.left + px(8), px(4));
                    let place = RECT { left, top: strip.top + from, right: left + wide + 1, bottom: strip.top + from + length };
                    let _ = canvas.round(if self.held.get().is_some() { HELD } else { THUMB }, place, wide as f32 / 2.0);
                }
                let error = self.error.borrow();
                if error.is_empty() {
                    canvas.text(&fonts.small, MUTED, "Enter — открыть    Правая кнопка — меню    Tab — фильтр    Esc — закрыть", foot, DT_LEFT);
                    canvas.text(&fonts.small, MUTED, if search::reading() { "Читаю список файлов…" } else { "" }, foot, DT_RIGHT);
                } else {
                    canvas.text(&fonts.small, BAD, &error, foot, DT_END_ELLIPSIS);
                }
                if self.rows.borrow().is_empty() && self.shown.get() == ASKED.load(Relaxed) {
                    let typed = GetWindowTextLengthW(self.field) > 0;
                    let text = match (typed, search::reading()) {
                        (false, _) => "Начните вводить название",
                        (true, true) => "Пока ничего не найдено, список файлов ещё читается",
                        (true, false) => "Ничего не найдено",
                    };
                    canvas.text(&fonts.name, MUTED, text, RECT { top: px(TOP + FILTERS), bottom: foot.top, ..area }, DT_CENTER);
                }
            }
            let _ = EndPaint(self.window, &paint);
        }
    }
}

/// How much goes with Ctrl+Backspace or Ctrl+Delete: what is between the words, and one word.
fn word<'a>(units: impl Iterator<Item = &'a u16>) -> usize {
    let mut begun = false;
    units.take_while(|unit| {
        let letter = char::from_u32(**unit as u32).is_some_and(char::is_alphanumeric);
        begun |= letter;
        letter || !begun
    }).count()
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let Some(bar) = bar() else { return unsafe { DefWindowProcW(window, message, w, l) } };
    match message {
        WM_HOTKEY => if bar.visible() {
            bar.hide();
        } else {
            bar.listen(unsafe { GetForegroundWindow() }); // a game may be there since a moment
            if bar.listening.get() != 0 {
                bar.open();
            }
        },
        SWITCHED => {
            bar.listen(unsafe { GetForegroundWindow() });
            if WANTED.load(Relaxed) == 0 {
                bar.hide();
            }
        }
        ANSWERED => bar.answered(),
        MORE => if bar.visible() {
            let _ = unsafe { InvalidateRect(window, None, false) };
            bar.ask(true);
        },
        PICTURE => { let _ = unsafe { InvalidateRect(bar.list, None, false) }; }
        OPENED => bar.opened(),
        WM_COMMAND => {
            let from = HWND(l.0 as _);
            if from == bar.field && (w.0 >> 16) as u32 == EN_CHANGE && bar.visible() {
                bar.error.borrow_mut().clear();
                bar.enter.set(None);
                bar.ask(false);
            } else if (w.0 >> 16) as u32 == BN_CLICKED && let Some(kind) = bar.filters.iter().position(|filter| *filter == from) {
                bar.choose(kind);
            }
        }
        WM_DRAWITEM => bar.draw(unsafe { &*(l.0 as *const DRAWITEMSTRUCT) }),
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => unsafe {
            let dc = HDC(w.0 as _);
            SetTextColor(dc, colour(TEXT));
            SetBkColor(dc, colour(BACK));
            return LRESULT(bar.back.0 as isize);
        },
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => bar.take(l.0 as i16 as i32, (l.0 >> 16) as i16 as i32),
        WM_MOUSEMOVE => bar.drag((l.0 >> 16) as i16 as i32),
        WM_LBUTTONUP | WM_CAPTURECHANGED => bar.release(),
        WM_PAINT => bar.paint(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => if w.0 == LOOK { bar.look() } else { bar.forget() },
        WM_ACTIVATE if w.0 & 0xFFFF == WA_INACTIVE as usize => bar.hide(),
        WM_CLOSE => bar.hide(),
        _ => return unsafe { DefWindowProcW(window, message, w, l) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Dwm::DWMWA_CLOAK;

    static ONE: Mutex<()> = Mutex::new(()); // the number of the last search is shared

    /// Takes Ctrl+Space of this computer for a moment: not with a game in front or with Pulse open.
    #[test]
    #[ignore]
    fn a_taken_key_is_told_about() {
        unsafe { RegisterHotKey(None, KEY, MOD_CONTROL, VK_SPACE.0 as u32) }.unwrap();
        set(true, CTRL_SPACE);
        assert!(taken());
        unsafe { UnregisterHotKey(None, KEY) }.unwrap();
        set(true, CTRL_SPACE);
        assert!(!taken());
        assert!(unsafe { RegisterHotKey(None, KEY, MOD_CONTROL, VK_SPACE.0 as u32) }.is_err());
        set(true, 5 << 16 | VK_F9.0 as u32); // Alt + Shift + F9: the one before is free again
        assert!(!taken() && unsafe { RegisterHotKey(None, KEY, MOD_ALT | MOD_SHIFT, VK_F9.0 as u32) }.is_err());
        unsafe { RegisterHotKey(None, KEY, MOD_CONTROL, VK_SPACE.0 as u32) }.unwrap();
        set(false, CTRL_SPACE);
        unsafe { RegisterHotKey(None, KEY + 1, MOD_ALT | MOD_SHIFT, VK_F9.0 as u32) }.unwrap();
    }

    #[test]
    fn a_key_others_need_is_not_taken() {
        for key in [0x20020, 0x10020, 0x60041, 0x70, 0x13, 0x40087] { // Ctrl+Space, Alt+Space, Ctrl+Shift+A, F1, Pause, Shift+F24
            assert_eq!(sane(key), key);
        }
        for key in [0, 0x20, 0x41, 0x40041, 0x2E, 0x20000, 0x80041, u32::MAX] { // Space, A, Shift+A, Delete, Ctrl alone, Win+A
            assert_eq!(sane(key), CTRL_SPACE);
        }
    }

    fn found(name: &str, kind: Kind) -> Found {
        Found { name: name.into(), folder: r"C:\A & B".into(), target: format!(r"C:\A & B\{name}"), kind }
    }

    /// Shown but cloaked: the rows are really painted, and nobody sees them.
    #[test]
    fn one_row_is_marked() {
        let _one = lock(&ONE);
        gdi_start();
        let bar = Rc::new(Bar::new().unwrap());
        BAR.with(|own| *own.borrow_mut() = Some(bar.clone()));
        unsafe { DwmSetWindowAttribute(bar.window, DWMWA_CLOAK, &TRUE as *const BOOL as _, 4) }.unwrap();
        bar.place(RECT { left: 0, top: 0, right: 1000, bottom: 900 }, 1.0);
        bar.fill(["a", "b", "c"].map(|name| found(name, Kind::Files)).to_vec());
        let marked = || unsafe {
            let dc = GetDC(bar.list);
            let marked: Vec<_> = (0..3).filter(|row| GetPixel(dc, 600, row * ROW + ROW / 2) == colour(CHOSEN)).collect();
            ReleaseDC(bar.list, dc);
            marked
        };
        unsafe {
            let _ = ShowWindow(bar.window, SW_SHOWNA);
            SendMessageW(bar.list, LB_SETCURSEL, WPARAM(0), None);
            let _ = UpdateWindow(bar.list);
        }
        assert_eq!(marked(), [0]);
        for (key, row) in [(VK_DOWN, 1), (VK_DOWN, 2), (VK_UP, 1)] {
            bar.before(&MSG { hwnd: bar.field, message: WM_KEYDOWN, wParam: WPARAM(key.0 as usize), ..Default::default() });
            assert_eq!(marked(), [row]);
        }
        unsafe { SendMessageW(bar.list, LB_SETCURSEL, WPARAM(0), None) }; // as by the mouse
        assert_eq!(marked(), [0]);
        BAR.with(|own| own.borrow_mut().take());
        unsafe { DestroyWindow(bar.window) }.unwrap();
    }

    #[test]
    fn keys_with_ctrl_change_the_text() {
        let _one = lock(&ONE);
        let bar = Bar::new().unwrap();
        let mut keys = [0; 256];
        keys[VK_CONTROL.0 as usize] = 0x80;
        unsafe { SetKeyboardState(&keys) }.unwrap(); // of this thread only
        let after = |text: &str, from: usize, to: usize, key: VIRTUAL_KEY| unsafe {
            SetWindowTextW(bar.field, &HSTRING::from(text)).unwrap();
            SendMessageW(bar.field, EM_SETSEL, WPARAM(from), LPARAM(to as isize));
            let message = MSG { hwnd: bar.field, message: WM_KEYDOWN, wParam: WPARAM(key.0 as usize), ..Default::default() };
            if !bar.before(&message) {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
                let mut next = MSG::default();
                while PeekMessageW(&mut next, bar.field, WM_CHAR, WM_CHAR, PM_REMOVE).as_bool() {
                    DispatchMessageW(&next);
                }
            }
            let mut text = [0; 64];
            let length = GetWindowTextW(bar.field, &mut text) as usize;
            let chosen = SendMessageW(bar.field, EM_GETSEL, None, None).0;
            (String::from_utf16_lossy(&text[..length]), chosen & 0xFFFF, chosen >> 16)
        };
        assert_eq!(after("a way out", 9, 9, VK_BACK), ("a way ".into(), 6, 6));
        assert_eq!(after("a way ", 6, 6, VK_BACK), ("a ".into(), 2, 2));
        assert_eq!(after("отчёт_2026.pdf", 14, 14, VK_BACK), ("отчёт_2026.".into(), 11, 11));
        assert_eq!(after("a way out", 5, 5, VK_BACK), ("a  out".into(), 2, 2));
        assert_eq!(after("a way out", 1, 4, VK_BACK), ("ay out".into(), 1, 1), "what is selected goes, no more");
        assert_eq!(after("", 0, 0, VK_BACK), ("".into(), 0, 0));
        assert_eq!(after("a way out", 2, 2, VK_DELETE), ("a  out".into(), 2, 2));
        assert_eq!(after("a way", 5, 5, VK_DELETE), ("a way".into(), 5, 5));
        assert_eq!(after("a way", 5, 5, VK_A), ("a way".into(), 0, 5));
        assert_eq!(after("a way out", 9, 9, VK_LEFT), ("a way out".into(), 6, 6), "the field does this itself");
        unsafe { DestroyWindow(bar.window) }.unwrap();
    }

    /// Never shown: made, filled and asked as by the keyboard.
    #[test]
    fn the_window_lists_and_selects() {
        let _one = lock(&ONE);
        gdi_start();
        let bar = Bar::new().unwrap();
        bar.place(RECT { left: 0, top: 0, right: 1920, bottom: 1040 }, 1.0);
        let mut place = RECT::default();
        unsafe { GetWindowRect(bar.window, &mut place) }.unwrap();
        assert_eq!((place.left, place.right, place.top, 1040 - place.bottom), (600, 1320, 265, 265), "in the middle");
        bar.fill(vec![found("one.txt", Kind::Files), found("two", Kind::Folders), found("three.exe", Kind::Files)]);
        assert!(bar.selected().is_none() && !bar.visible());
        let press = |key: VIRTUAL_KEY| bar.before(&MSG { hwnd: bar.field, message: WM_KEYDOWN, wParam: WPARAM(key.0 as usize), ..Default::default() });
        unsafe { SendMessageW(bar.list, LB_SETCURSEL, WPARAM(0), None) };
        assert!(press(VK_DOWN) && !press(VK_A), "a letter goes to the field");
        assert_eq!(bar.selected().unwrap().name, "two");
        assert!(press(VK_NEXT) && press(VK_DOWN));
        assert_eq!(bar.selected().unwrap().name, "three.exe", "it stays on the last one");
        ASKED.fetch_add(1, Relaxed);
        assert!(press(VK_RETURN) && bar.enter.get() == Some(Act::Open), "nothing of an older text is opened");
        bar.fill(vec![]);
        assert!(bar.selected().is_none());
        unsafe { DestroyWindow(bar.window) }.unwrap();
    }

    #[test]
    fn the_thumb_reaches_both_ends() {
        assert_eq!((thumb(7, 7, 0, 364, 36), thumb(0, 7, 0, 364, 36)), (None, None));
        assert_eq!((thumb(14, 7, 0, 364, 36), thumb(14, 7, 7, 364, 36)), (Some((0, 182)), Some((182, 182))));
        assert_eq!(thumb(1000, 7, 993, 364, 36), Some((328, 36)), "long enough to be taken");
    }

    #[test]
    fn colours_are_multiplied_once() {
        let mut plain = [[200, 100, 0, 128], [255, 255, 255, 0], [9, 8, 7, 255]];
        multiply(&mut plain);
        assert_eq!(plain, [[100, 50, 0, 128], [0, 0, 0, 0], [9, 8, 7, 255]]);
        multiply(&mut plain);
        assert_eq!(plain[0], [100, 50, 0, 128]);
    }

    #[test]
    fn a_better_row_takes_the_place_of_the_first() {
        let _one = lock(&ONE);
        let bar = Bar::new().unwrap();
        let rows = |names: &[&str]| names.iter().map(|name| Found { name: (*name).into(), folder: String::new(), target: (*name).into(), kind: Kind::Files }).collect::<Vec<_>>();
        let answer = |names: &[&str]| {
            *lock(&ANSWER) = Some(Answer { number: ASKED.load(Relaxed), keep: true, found: rows(names) });
            bar.answered();
            bar.selected().unwrap().name
        };
        assert_eq!(answer(&["b", "c"]), "b");
        assert_eq!(answer(&["a", "b", "c"]), "a");
        unsafe { SendMessageW(bar.list, LB_SETCURSEL, WPARAM(2), None) };
        assert_eq!(answer(&["0", "a", "b", "c"]), "c", "chosen with the keys or the mouse");
        unsafe { DestroyWindow(bar.window) }.unwrap();
    }

    #[test]
    fn files_share_a_picture_by_their_kind() {
        let key = |name: &str, kind| picture_key(&Found { name: name.into(), folder: String::new(), target: format!(r"C:\{name}"), kind });
        assert_eq!([key("a.PDF", Kind::Files), key("b.pdf", Kind::Files), key("a.b", Kind::Folders), key("none", Kind::Files)], [".pdf", ".pdf", "", "."]);
        assert_eq!([key("Setup.EXE", Kind::Files), key("Word", Kind::Programs)], [r"C:\Setup.EXE", r"C:\Word"]);
        let drawn = on_com_thread(|| [("a.txt", Kind::Files), ("a", Kind::Folders)].iter().all(|(name, kind)| picture(&Found { name: (*name).into(), folder: String::new(), target: String::new(), kind: *kind }, 32).is_some()));
        assert_eq!(drawn, Ok(true));
    }
}
