//! Thermalright AIO screen, USB 87AD:70DB (WinUSB, "USBLCDNew" bulk protocol): the device, .zt files, the thread that feeds it.
//! Protocol from the trcc-linux port: 64-byte handshake, then frames = 64-byte header + JPEG/RGB565, in 16 KiB writes.
//! The panel falls back to its logo ~2-3 s after the last frame, so frames must keep coming.
use crate::panel::{Renderer, fraction, rotate, weather_delay};
pub use crate::panel::{WEATHER_X, WEATHER_Y, frozen, weather_index};
use crate::shared::{Moment, PanelData, Res, day_ms, ticks};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{JoinHandle, sleep};
use std::time::Duration;
use windows::Win32::Devices::Usb::*;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST, WaitForSingleObject};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Widget {
    pub kind: String, // "clock", "weather", "music"
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub color: String, // "#rrggbb"
    #[serde(default = "one")]
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub background: String,
    pub widgets: Vec<Widget>,
    #[serde(default)]
    pub grid: bool,
    #[serde(default = "yes")]
    pub fade: bool,
    #[serde(default)]
    pub atmosphere: bool,
}

fn one() -> f32 {
    1.
}
fn yes() -> bool {
    true
}

impl Layout {
    pub fn has(&self, kind: &str) -> bool {
        self.widgets.iter().any(|w| w.kind == kind)
    }

    pub fn built_in(&self) -> bool {
        matches!(self.background.as_str(), "0" | "1" | "2")
    }

    /// `library`: the ids of the user's files.
    pub fn validate(&self, library: &[&str]) -> Res<()> {
        if !self.built_in() && !library.contains(&self.background.as_str()) {
            return Err("Выберите доступный фон.".into());
        }
        let good = |(i, w): (usize, &Widget)| {
            matches!(w.kind.as_str(), "clock" | "weather" | "music") && self.widgets[..i].iter().all(|other| other.kind != w.kind)
                && (0. ..=320.).contains(&w.x) && (0. ..=240.).contains(&w.y) && (0. ..=1.).contains(&w.opacity) && (0.5..=1.5).contains(&w.scale)
                && w.color.len() == 7 && w.color.starts_with('#') && w.color[1..].bytes().all(|c| c.is_ascii_hexdigit())
        };
        if self.widgets.iter().enumerate().all(good) { Ok(()) } else { Err("Проверьте настройки виджетов.".into()) }
    }
}

/// The folders of the player: `media` = lcd\, `assets` = wwwroot\.
#[derive(Clone)]
pub struct Folders {
    pub media: PathBuf,
    pub assets: PathBuf,
}

/// JPEG of the last frame drawn by a layout; `upside_down`: turned for the panel, the page turns it back.
#[derive(Clone)]
pub struct Shot {
    pub jpeg: Arc<Vec<u8>>,
    pub upside_down: bool,
}

const ID: &str = "vid_87ad&pid_70db";
const OUT: u8 = 0x01;
const IN: u8 = 0x81;
const MAGIC: [u8; 4] = [0x12, 0x34, 0x56, 0x78];

/// The USB side of the panel. Errors are Windows codes.
trait Pipes {
    fn timeout(&self, pipe: u8, ms: u32);
    /// How many bytes were taken.
    fn write(&self, data: &[u8]) -> Result<usize, i32>;
    fn read(&self, data: &mut [u8]) -> Result<usize, i32>;
}

struct WinUsb {
    usb: WINUSB_INTERFACE_HANDLE,
    _file: File,
}

impl WinUsb {
    fn open(path: &str) -> Option<Self> {
        let file = OpenOptions::new().read(true).write(true).share_mode(3).custom_flags(0x4000_0080 /* OVERLAPPED|NORMAL */).open(path).ok()?;
        let mut usb = WINUSB_INTERFACE_HANDLE::default();
        unsafe { WinUsb_Initialize(HANDLE(file.as_raw_handle()), &mut usb) }.ok()?;
        Some(Self { usb, _file: file })
    }
}

fn code(e: windows::core::Error) -> i32 {
    e.code().0 & 0xFFFF
}

// The calls wait for the end of the transfer: no OVERLAPPED is given.
impl Pipes for WinUsb {
    fn timeout(&self, pipe: u8, ms: u32) {
        let _ = unsafe { WinUsb_SetPipePolicy(self.usb, pipe, PIPE_TRANSFER_TIMEOUT, 4, (&raw const ms).cast()) };
    }

    fn write(&self, data: &[u8]) -> Result<usize, i32> {
        let mut sent = 0;
        unsafe { WinUsb_WritePipe(self.usb, OUT, data, Some(&mut sent), None) }.map_err(code)?;
        Ok(sent as usize)
    }

    fn read(&self, data: &mut [u8]) -> Result<usize, i32> {
        let mut read = 0;
        unsafe { WinUsb_ReadPipe(self.usb, IN, Some(data), Some(&mut read), None) }.map_err(code)?;
        Ok(read as usize)
    }
}

impl Drop for WinUsb {
    fn drop(&mut self) {
        let _ = unsafe { WinUsb_Free(self.usb) };
    }
}

struct Panel {
    pipes: Box<dyn Pipes>,
    pm: u8,
    sub: u8,
    width: i32,
    height: i32,
}

/// Opens the first connected screen that answers.
fn open_panel() -> Option<Panel> {
    device_paths().iter().find_map(|path| Panel::connect(Box::new(WinUsb::open(path)?)))
}

fn device_paths() -> Vec<String> {
    let mut paths = vec![];
    let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!(r"SYSTEM\CurrentControlSet\Enum\USB\{ID}")) else { return paths };
    for serial in root.enum_keys().take(1 << 16).flatten() {
        let Ok(key) = root.open_subkey(format!(r"{serial}\Device Parameters")) else { continue };
        let guids = key.get_value::<Vec<String>, _>("DeviceInterfaceGUIDs").or_else(|_| key.get_value::<String, _>("DeviceInterfaceGUID").map(|g| vec![g]));
        paths.extend(guids.unwrap_or_default().iter().map(|guid| format!(r"\\?\usb#{ID}#{serial}#{guid}")));
    }
    paths
}

impl Panel {
    /// The handshake. None: the device does not answer or answers something else.
    fn connect(pipes: Box<dyn Pipes>) -> Option<Self> {
        pipes.timeout(OUT, 1000);
        pipes.timeout(IN, 1000);
        let mut panel = Self { pipes, pm: 0, sub: 0, width: 0, height: 0 };
        let mut request = [0; 64];
        request[..4].copy_from_slice(&MAGIC);
        request[56] = 1;
        panel.write(&request).ok()?;
        let mut answer = [0; 1024];
        let length = panel.pipes.read(&mut answer).ok()?;
        if length < 41 || answer[24] == 0 {
            return None;
        }
        (panel.pm, panel.sub) = (answer[24], answer[36]);
        (panel.width, panel.height) = resolution(panel.pm, panel.sub);
        panel.pipes.timeout(OUT, 5000);
        Some(panel)
    }

    fn jpeg(&self) -> bool {
        !matches!(self.pm, 32 | 50)
    }

    /// Header for one frame: magic, cmd (2 = JPEG, 3 = RGB565), size, 2 at 56, payload length at 60.
    fn frame(&self, payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(64 + payload.len());
        frame.extend(MAGIC);
        for value in [if self.jpeg() { 2 } else { 3 }, self.width, self.height] {
            frame.extend(value.to_le_bytes());
        }
        frame.resize(56, 0);
        frame.extend(2i32.to_le_bytes());
        frame.extend((payload.len() as i32).to_le_bytes());
        frame.extend(payload);
        frame
    }

    fn write(&self, data: &[u8]) -> Res<()> {
        for chunk in data.chunks(16384) {
            let error = match self.pipes.write(chunk) {
                Ok(sent) if sent == chunk.len() => continue,
                Ok(_) => 0,
                Err(code) => code,
            };
            return Err(format!("экран не принял кадр ({error})"));
        }
        if data.len() % 512 == 0 {
            let _ = self.pipes.write(&[]); // zero-length packet ends the transfer
        }
        Ok(())
    }
}

/// Panel size by model byte (table from trcc-linux core/protocol.py); unknown models are 480x480.
fn resolution(pm: u8, sub: u8) -> (i32, i32) {
    match (pm, sub) {
        (5 | 50, _) => (320, 240),
        (7 | 14, _) => (640, 480),
        (32, _) => (320, 320),
        (9 | 11 | 20, _) => (854, 480),
        (12, _) => (800, 480),
        (10 | 16, _) => (960, 540),
        (13 | 17 | 18, _) => (960, 320),
        (15, _) => (640, 172),
        (63 | 64, _) | (1, 48) => (1600, 720),
        (65 | 66, _) | (1, 49) => (1920, 462),
        (68, _) => (1280, 480),
        (69, _) => (1920, 440),
        _ => (480, 480),
    }
}

/// What the thread has to show. A new `version` interrupts the old job.
#[derive(Clone, Default)]
struct Job {
    version: u64,
    media: Option<String>,
    layout: Option<Layout>,
    bounce: bool,
    speed: f64,
    rotation: i32,
}

#[derive(Default)]
struct State {
    stop: bool,
    job: Job,
    data: PanelData,
    size: Option<(i32, i32)>,
    error: Option<String>,
    match_weather: bool,
    animals: bool,
    weather_color: Option<u32>,
    shot: Option<Shot>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Until `ms` pass or something changes. False: the job is no longer wanted.
    fn wait(&self, ms: i64, version: u64) -> bool {
        let mut state = self.lock();
        if !state.stop && state.job.version == version {
            state = self.wake.wait_timeout(state, Duration::from_millis(ms.max(0) as u64)).unwrap_or_else(PoisonError::into_inner).0;
        }
        !state.stop && state.job.version == version
    }
}

/// A timeline event can change timestamps without moving the progress bar a single pixel.
fn same_content(a: &PanelData, b: &PanelData) -> bool {
    a.track == b.track && a.artist == b.artist && a.art == b.art && a.weather == b.weather
}

/// Background thread that keeps the screen fed: plays lcd\<id>.zt in a loop or draws a layout, resends even static pictures
/// (the panel drops to its logo without frames), reconnects when the cable/device comes back.
/// Dropping it stops the thread (waits up to 2 s), the panel goes back to its logo.
pub struct Player {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    /// `changed` is called on the player's thread when `size` or `error` change.
    pub fn new(folders: Folders, changed: Box<dyn Fn() + Send>) -> Self {
        Self::start(folders, changed, Box::new(open_panel))
    }

    fn start(folders: Folders, changed: Box<dyn Fn() + Send>, open: Box<dyn Fn() -> Option<Panel> + Send>) -> Self {
        let shared = Arc::<Shared>::default();
        let worker = Worker { shared: shared.clone(), folders, changed, open };
        let thread = std::thread::Builder::new().name("LCD".into()).spawn(move || worker.run()).ok();
        Self { shared, thread }
    }

    /// A file of the library, a layout, or neither (the panel's own logo).
    /// `bounce`: play 0→N→0 instead of 0→N, 0→N: no jump at the loop point. `speed`: 2 = twice as fast.
    pub fn play(&self, id: Option<&str>, bounce: bool, speed: f64, design: Option<Layout>) {
        let mut state = self.shared.lock();
        let job = &mut state.job;
        *job = Job { version: job.version + 1, media: id.map(String::from), layout: design, bounce, speed: speed.clamp(0.25, 4.), rotation: job.rotation };
        (state.weather_color, state.error) = (None, None);
        self.shared.wake.notify_all();
    }

    /// None = no screen.
    pub fn size(&self) -> Option<(i32, i32)> {
        self.shared.lock().size
    }

    pub fn error(&self) -> Option<String> {
        self.shared.lock().error.clone()
    }

    pub fn current(&self) -> Option<String> {
        self.shared.lock().job.media.clone()
    }

    pub fn rotation(&self) -> i32 {
        self.shared.lock().job.rotation
    }

    /// Clockwise, 0/90/180/270: for an AIO mounted turned. Frames are re-rendered when it changes.
    pub fn set_rotation(&self, degrees: i32) {
        let mut state = self.shared.lock();
        state.job.rotation = degrees;
        state.job.version += 1;
        self.shared.wake.notify_all();
    }

    pub fn data(&self) -> PanelData {
        self.shared.lock().data.clone()
    }

    /// Changes the data and redraws when something visible changed.
    pub fn change(&self, edit: &mut dyn FnMut(&mut PanelData)) {
        let mut state = self.shared.lock();
        let old = state.data.clone();
        edit(&mut state.data);
        if state.job.layout.is_some() && !(same_content(&old, &state.data) && old.sky == state.data.sky) {
            self.shared.wake.notify_all();
        }
    }

    pub fn set_match_weather(&self, on: bool) {
        self.shared.lock().match_weather = on;
    }

    /// Whether they live in the landscapes.
    pub fn set_animals(&self, on: bool) {
        self.shared.lock().animals = on;
    }

    /// The colour of the lake of the landscape on the screen (0xRRGGBB), for the PC lighting.
    pub fn weather_color(&self) -> Option<u32> {
        self.shared.lock().weather_color
    }

    pub fn shot(&self) -> Option<Shot> {
        self.shared.lock().shot.clone()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.wake.notify_all();
        if let Some(thread) = &self.thread {
            unsafe { WaitForSingleObject(HANDLE(thread.as_raw_handle()), 2000) };
        }
    }
}

const KEEP_ALIVE: i64 = 700; // the panel returns to its logo after about 2–3 seconds

/// Why the picture stopped: the screen is lost (reconnect), or the picture itself cannot be made (the text is for the user).
#[derive(Debug, PartialEq)]
enum Fault {
    Screen(String),
    Picture(String),
}

impl From<String> for Fault {
    fn from(text: String) -> Self {
        Self::Picture(text)
    }
}

impl From<std::io::Error> for Fault {
    fn from(e: std::io::Error) -> Self {
        // Another failure of the disk may pass: start over instead of an error that stays.
        if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::PermissionDenied) { Self::Picture(e.to_string()) } else { Self::Screen(e.to_string()) }
    }
}

struct Worker {
    shared: Arc<Shared>,
    folders: Folders,
    changed: Box<dyn Fn() + Send>,
    open: Box<dyn Fn() -> Option<Panel> + Send>,
}

impl Worker {
    fn run(self) {
        // Under full load frames came too late and the panel went dark.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
        let mut panel = None;
        loop {
            let job = {
                let state = self.shared.lock();
                if state.stop {
                    return;
                }
                state.job.clone()
            };
            // A panic counts as a lost screen.
            if !matches!(catch_unwind(AssertUnwindSafe(|| self.turn(&mut panel, &job))), Ok(Ok(()))) {
                panel = None; // unplugged or busy (TRCC running?): retry
                let _ = catch_unwind(AssertUnwindSafe(|| self.set(|state| (state.size, state.error) = (None, None))));
                self.shared.wait(2000, job.version);
            }
        }
    }

    /// Changes `size` and `error`, tells about it.
    fn set(&self, edit: impl FnOnce(&mut State)) {
        let mut state = self.shared.lock();
        let old = (state.size, state.error.clone());
        edit(&mut state);
        let same = old == (state.size, state.error.clone());
        drop(state);
        if !same {
            (self.changed)();
        }
    }

    fn turn(&self, panel: &mut Option<Panel>, job: &Job) -> Res<()> {
        if panel.is_none() {
            *panel = (self.open)();
        }
        let Some(panel) = panel else {
            self.set(|state| (state.size, state.error) = (None, None));
            self.shared.wait(3000, job.version);
            return Ok(());
        };
        // shortcut: RGB565 panels (PM 32/50) are not handled, only JPEG ones like the user's PM 5; add a JPEG->RGB565 step if one shows up.
        if !panel.jpeg() {
            self.set(|state| (state.size, state.error) = (None, Some(format!("модель экрана {} не поддерживается", panel.pm))));
            self.shared.wait(10_000, job.version);
            return Ok(());
        }
        self.set(|state| state.size = Some((panel.width, panel.height)));
        if let Some(layout) = &job.layout {
            return match self.design(panel, layout, job) {
                Err(Fault::Picture(e)) => {
                    self.set(|state| if state.job.version == job.version { state.error = Some(format!("Оформление. {e}")) });
                    self.shared.wait(5000, job.version);
                    Ok(())
                }
                Err(Fault::Screen(e)) => Err(e),
                Ok(()) => Ok(()),
            };
        }
        self.shared.lock().shot = None;
        let Some(id) = &job.media else {
            self.shared.wait(1000, job.version); // nothing chosen: the panel shows its own logo
            return Ok(());
        };
        // Prepare once. Repeats and reverse playback reuse the same USB packets.
        let prepare = |jpeg: Vec<u8>| Ok(panel.frame(&if job.rotation == 0 { jpeg } else { rotate(&jpeg, job.rotation, panel.width, panel.height)? }));
        let frames = match read_zt(&self.folders.media.join(format!("{id}.zt")), prepare) {
            Ok(frames) => frames,
            Err(Fault::Screen(e) | Fault::Picture(e)) => {
                self.set(|state| if state.job.version == job.version {
                    state.job.media = None;
                    state.error = Some(format!("файл не открывается: {e}"));
                });
                return Ok(());
            }
        };
        for i in play_order(frames.len(), job.bounce).into_iter().cycle() {
            let (packet, delay) = &frames[i];
            let until = ticks() + if job.speed == 1. { *delay } else { ((*delay as f64 / job.speed) as i32).max(10) } as i64;
            loop {
                panel.write(packet)?;
                if !self.shared.wait(KEEP_ALIVE.min(until - ticks()), job.version) {
                    return Ok(());
                }
                if ticks() >= until {
                    break;
                }
            }
        }
        Ok(())
    }

    fn design(&self, panel: &Panel, layout: &Layout, job: &Job) -> Result<(), Fault> {
        let mut renderer = Renderer::new(&self.folders, layout, true)?;
        let shot = self.shared.lock().shot.clone();
        if let Some(shot) = shot {
            renderer.transition_from(&shot)?;
        }
        let built_in = layout.built_in();
        let frames = if built_in { vec![] } else { read_zt(&self.folders.media.join(format!("{}.zt", layout.background)), Ok)? };
        let native = (panel.width, panel.height) == (320, 240);
        let upside_down = native && job.rotation == 180;
        let clock = layout.has("clock");
        let (mut index, mut next, mut packet) = (0, 0, vec![]);
        // What the last picture showed.
        let mut previous: Option<(PanelData, i64, i32)> = None;
        let mut weather = -1;
        loop {
            let ms = ticks();
            let (data, match_weather, animals) = {
                let state = self.shared.lock();
                (state.data.clone(), state.match_weather, state.animals)
            };
            let now = Moment::now();
            let minute = day_ms(now.local) / 60_000;
            let bar = (fraction(&data, ms) * 217.) as i32;
            let current = if built_in && layout.atmosphere { weather_index(data.sky.as_ref(), now) } else { -1 };
            let pause = weather_delay(current, animals);
            let animate = pause > 0 || built_in && !layout.atmosphere || frames.len() > 1;
            let same = previous.as_ref().is_some_and(|(shown, at, progress)| same_content(shown, &data) && (!clock || *at == minute) && *progress == bar);
            if !same || renderer.fading || animate && ms >= next || current != weather || current >= 0 && (renderer.match_lighting, renderer.show_animals) != (match_weather, animals) {
                if current != weather {
                    next = ms;
                }
                weather = current;
                (renderer.match_lighting, renderer.show_animals) = (match_weather, animals);
                let jpeg = Arc::new(renderer.draw(&data, now, ms, frames.get(index).map(|f| f.0.as_slice()), upside_down)?);
                self.shared.lock().shot = Some(Shot { jpeg: jpeg.clone(), upside_down });
                packet = if !native || matches!(job.rotation, 90 | 270) {
                    panel.frame(&rotate(&jpeg, job.rotation, panel.width, panel.height)?)
                } else {
                    panel.frame(&jpeg)
                };
                if ms >= next {
                    next = ms + if pause > 0 { pause } else { frames.get(index).map_or(500, |f| f.1 as i64) };
                    index = (index + 1) % frames.len().max(1);
                }
                previous = Some((data.clone(), minute, bar));
            }
            {
                let mut state = self.shared.lock();
                if state.stop || state.job.version != job.version {
                    return Ok(());
                }
                state.weather_color = renderer.accent.filter(|_| renderer.match_lighting && state.match_weather);
            }
            panel.write(&packet).map_err(Fault::Screen)?;
            let mut delay = if animate { (next - ticks()).clamp(16, KEEP_ALIVE) } else { KEEP_ALIVE };
            if renderer.fading {
                delay = delay.min(150);
            } else if data.playing_since != 0 && data.duration > 0 {
                delay = delay.min((data.duration / 217).clamp(150, KEEP_ALIVE));
            }
            if !self.shared.wait(delay, job.version) {
                return Ok(());
            }
        }
    }
}

/// 0 1 2 3 or, there and back, 0 1 2 3 2 1 (the ends are not doubled, so the turn is smooth).
fn play_order(frames: usize, bounce: bool) -> Vec<usize> {
    let back = if bounce { 1..frames.max(1) - 1 } else { 0..0 };
    (0..frames).chain(back.rev()).collect()
}

/// JPEG of a layout for the preview in the window.
pub fn preview(folders: &Folders, layout: &Layout, data: &PanelData, animals: bool) -> Res<Vec<u8>> {
    let mut renderer = Renderer::new(folders, layout, false)?;
    renderer.show_animals = animals;
    renderer.draw(data, Moment::now(), ticks(), None, false)
}

/// TRCC ".zt" animation: 0xDC, int32 n, n x int32 end time (ms), then n x (int32 length + JPEG). Returns the frames with their delays.
fn read_zt(path: &Path, prepare: impl Fn(Vec<u8>) -> Res<Vec<u8>>) -> Result<Vec<(Vec<u8>, i32)>, Fault> {
    let broken = || Fault::Picture("битый .zt файл".into());
    let file = File::open(path)?;
    let mut remaining = file.metadata()?.len() as i64;
    let mut file = std::io::BufReader::new(file);
    let mut kind = [0];
    if remaining >= 5 {
        file.read_exact(&mut kind)?;
    }
    if kind != [0xDC] {
        return Err(Fault::Picture("не .zt файл".into()));
    }
    let mut number = || -> std::io::Result<i32> {
        let mut bytes = [0; 4];
        file.read_exact(&mut bytes)?;
        Ok(i32::from_le_bytes(bytes))
    };
    let n = number()?;
    remaining -= 5 + n as i64 * 4;
    if !(1..=100_000).contains(&n) || remaining < 0 {
        return Err(broken());
    }
    let ends = (0..n).map(|_| number()).collect::<Result<Vec<_>, _>>()?;
    let mut frames = Vec::with_capacity(ends.len());
    let mut previous = 0i32;
    for end in ends {
        if remaining < 4 {
            return Err(broken());
        }
        let mut bytes = [0; 4];
        file.read_exact(&mut bytes)?;
        let length = i32::from_le_bytes(bytes) as i64;
        if length <= 0 || length > remaining - 4 {
            return Err(broken());
        }
        remaining -= 4 + length;
        let mut jpeg = vec![0; length as usize];
        file.read_exact(&mut jpeg)?;
        frames.push((prepare(jpeg)?, end.wrapping_sub(previous).clamp(10, 10_000)));
        previous = end;
    }
    Ok(frames)
}

/// Writes a .zt animation: JPEG frames with their delays in ms.
pub fn write_zt(path: &Path, frames: &[(Vec<u8>, i32)]) -> Res<()> {
    let mut bytes = vec![0xDC];
    bytes.extend((frames.len() as i32).to_le_bytes());
    let mut time = 0i32;
    for (_, delay) in frames {
        time = time.wrapping_add(*delay);
        bytes.extend(time.to_le_bytes());
    }
    for (jpeg, _) in frames {
        bytes.extend((jpeg.len() as i32).to_le_bytes());
        bytes.extend(jpeg);
    }
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

/// `--lcdprobe`: plays a file for 6 s, prints what the panel said: dev check on real hardware. The exit code.
pub fn probe(file: &Path) -> i32 {
    let Some(panel) = open_panel() else {
        println!("экран не найден");
        return 1;
    };
    println!("PM={} SUB={} {}x{} jpeg={}", panel.pm, panel.sub, panel.width, panel.height, panel.jpeg());
    let play = || -> Result<usize, Fault> {
        let frames = read_zt(file, |jpeg| Ok(panel.frame(&jpeg)))?;
        let until = ticks() + 6000;
        for (packet, delay) in frames.iter().cycle().take_while(|_| ticks() < until) {
            panel.write(packet)?;
            sleep(Duration::from_millis(*delay as u64));
        }
        Ok(frames.len())
    };
    match play() {
        Ok(count) => println!("ok, {count} кадров"),
        Err(Fault::Screen(e) | Fault::Picture(e)) => {
            println!("{e}");
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::time::Instant;

    /// What the fake panel was sent, and how it behaves.
    #[derive(Default)]
    struct Wire {
        sent: Mutex<Vec<Vec<u8>>>,
        timeouts: Mutex<Vec<(u8, u32)>>,
        unplugged: AtomicBool,
        opened: AtomicUsize,
    }

    struct Fake {
        wire: Arc<Wire>,
        answer: Vec<u8>,
        most: usize,
    }

    impl Pipes for Fake {
        fn timeout(&self, pipe: u8, ms: u32) {
            self.wire.timeouts.lock().unwrap().push((pipe, ms));
        }

        fn write(&self, data: &[u8]) -> Result<usize, i32> {
            if self.wire.unplugged.load(SeqCst) {
                return Err(31);
            }
            self.wire.sent.lock().unwrap().push(data.to_vec());
            Ok(data.len().min(self.most))
        }

        fn read(&self, data: &mut [u8]) -> Result<usize, i32> {
            data[..self.answer.len()].copy_from_slice(&self.answer);
            if self.answer.is_empty() { Err(121) } else { Ok(self.answer.len()) }
        }
    }

    fn answer(pm: u8, sub: u8) -> Vec<u8> {
        let mut answer = vec![0; 41];
        (answer[24], answer[36]) = (pm, sub);
        answer
    }

    fn connect(wire: &Arc<Wire>, answer: Vec<u8>, most: usize) -> Option<Panel> {
        Panel::connect(Box::new(Fake { wire: wire.clone(), answer, most }))
    }

    impl Wire {
        /// The pictures that arrived whole.
        fn frames(&self) -> Vec<Vec<u8>> {
            let all = self.sent.lock().unwrap().concat();
            let (mut rest, mut frames) = (&all[..], vec![]);
            while rest.len() >= 64 {
                let length = 64 + i32::from_le_bytes(rest[60..64].try_into().unwrap()) as usize;
                if rest.len() < length {
                    break;
                }
                if length > 64 {
                    frames.push(rest[64..length].to_vec()); // not a handshake
                }
                rest = &rest[length..];
            }
            frames
        }
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(8), "{what}");
            sleep(Duration::from_millis(5));
        }
    }

    /// Its own folder for .zt files, removed at the end.
    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("PulseTest-{name}-{}", std::process::id()));
            std::fs::create_dir(&folder).unwrap();
            Self(folder)
        }
        fn folders(&self) -> Folders {
            Folders { media: self.0.clone(), assets: Path::new(env!("CARGO_MANIFEST_DIR")).join("../wwwroot") }
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn player(temp: &Temp, wire: &Arc<Wire>, pm: u8) -> (Player, Arc<AtomicUsize>) {
        let (wire, changes) = (wire.clone(), Arc::new(AtomicUsize::new(0)));
        let count = changes.clone();
        let open = move || {
            // The first attempt panics: the thread must survive it.
            assert!(wire.opened.fetch_add(1, SeqCst) > 0);
            if wire.unplugged.load(SeqCst) { None } else { connect(&wire, answer(pm, 0), usize::MAX) }
        };
        (Player::start(temp.folders(), Box::new(move || { count.fetch_add(1, SeqCst); }), Box::new(open)), changes)
    }

    fn layout(background: &str, kinds: &[&str]) -> Layout {
        let widgets = kinds.iter().map(|k| Widget { kind: k.to_string(), x: 10., y: 10., scale: 1., color: "#ffffff".into(), opacity: 1. }).collect();
        Layout { background: background.into(), widgets, grid: false, fade: false, atmosphere: false }
    }

    #[test]
    fn handshake() {
        let wire = Arc::<Wire>::default();
        let panel = connect(&wire, answer(5, 1), usize::MAX).unwrap();
        assert_eq!((panel.pm, panel.sub, panel.width, panel.height, panel.jpeg()), (5, 1, 320, 240, true));
        let mut request = vec![0; 64];
        request[..4].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        request[56] = 1;
        assert_eq!(*wire.sent.lock().unwrap(), [request]);
        assert_eq!(*wire.timeouts.lock().unwrap(), [(0x01, 1000), (0x81, 1000), (0x01, 5000)]);
        for bad in [vec![], answer(0, 1), answer(5, 1)[..40].to_vec()] {
            assert!(connect(&wire, bad, usize::MAX).is_none());
        }
        assert!(!connect(&wire, answer(32, 0), usize::MAX).unwrap().jpeg());
        assert_eq!([resolution(5, 1), resolution(99, 0), resolution(1, 48), resolution(1, 0)], [(320, 240), (480, 480), (1600, 720), (480, 480)]);
    }

    #[test]
    fn packets() {
        let wire = Arc::<Wire>::default();
        let panel = connect(&wire, answer(5, 1), usize::MAX).unwrap();
        let frame = panel.frame(&[7, 8, 9]);
        let mut header = [0x12, 0x34, 0x56, 0x78, 2, 0, 0, 0, 64, 1, 0, 0, 240].to_vec();
        header.resize(56, 0);
        header.extend([2, 0, 0, 0, 3, 0, 0, 0, 7, 8, 9]);
        assert_eq!(frame, header);
        let sizes = |length: usize| {
            wire.sent.lock().unwrap().clear();
            panel.write(&vec![1; length]).unwrap();
            wire.sent.lock().unwrap().iter().map(Vec::len).collect::<Vec<_>>()
        };
        assert_eq!(sizes(40_000), [16_384, 16_384, 7232]);
        assert_eq!(sizes(32_768), [16_384, 16_384, 0], "an empty packet ends a transfer of full packets");
        assert_eq!(sizes(511), [511]);
        assert_eq!(connect(&wire, answer(5, 1), 64).unwrap().write(&[0; 100]), Err("экран не принял кадр (0)".into()));
        wire.unplugged.store(true, SeqCst);
        assert_eq!(panel.write(&[0; 100]), Err("экран не принял кадр (31)".into()));
    }

    #[test]
    fn plays_a_file_and_reconnects() {
        let (temp, wire) = (Temp::new("play"), Arc::<Wire>::default());
        write_zt(&temp.0.join("four.zt"), &[(vec![1], 30), (vec![2], 30), (vec![3], 30), (vec![4], 30)]).unwrap();
        write_zt(&temp.0.join("still.zt"), &[(vec![9], 5000)]).unwrap();
        let (player, changes) = player(&temp, &wire, 5);
        player.play(Some("four"), true, 1., None);
        until("frames after a panic", || wire.frames().len() >= 8);
        assert_eq!(wire.frames()[..8], [[1], [2], [3], [4], [3], [2], [1], [2]]);
        assert_eq!((player.size(), player.error(), player.current().as_deref()), (Some((320, 240)), None, Some("four")));

        player.play(Some("still"), false, 1., None);
        until("another file", || wire.frames().last() == Some(&vec![9]));
        let (start, count) = (Instant::now(), wire.frames().len());
        until("a still picture is sent again", || wire.frames().len() >= count + 2);
        assert!((1200..2500).contains(&start.elapsed().as_millis()));

        let before = changes.load(SeqCst);
        wire.unplugged.store(true, SeqCst);
        until("unplugged", || player.size().is_none());
        wire.unplugged.store(false, SeqCst);
        until("back", || player.size().is_some());
        assert_eq!(changes.load(SeqCst), before + 2);

        player.play(Some("none"), false, 1., None);
        until("no such file", || player.error().is_some_and(|e| e.starts_with("файл не открывается: ")));
        assert_eq!(player.current(), None);
        player.play(None, false, 1., None);
        assert_eq!(player.error(), None);
        let start = Instant::now();
        drop(player);
        assert!(start.elapsed().as_millis() < 1000);
        assert_eq!(Arc::strong_count(&wire), 1, "the thread and the panel are gone");
    }

    #[test]
    fn unknown_panels_are_refused() {
        let (temp, wire) = (Temp::new("refuse"), Arc::<Wire>::default());
        let (player, _) = player(&temp, &wire, 50);
        until("refused", || player.error().as_deref() == Some("модель экрана 50 не поддерживается"));
        assert_eq!((player.size(), wire.frames().len()), (None, 0));
    }

    #[test]
    fn draws_a_layout() {
        let (temp, wire) = (Temp::new("draw"), Arc::<Wire>::default());
        let picture = std::fs::read(temp.folders().assets.join("weather/0-day.jpg")).unwrap();
        write_zt(&temp.0.join("back.zt"), &[(picture, 100)]).unwrap();
        let (player, _) = player(&temp, &wire, 5);
        player.play(None, false, 1., Some(layout("back", &["music"])));
        until("the first picture", || !wire.frames().is_empty());
        // Nothing moves: a picture every 700 ms, sooner only when something visible changes.
        let next = |edit: &mut dyn FnMut(&mut PanelData)| {
            let count = wire.frames().len();
            until("a repeat", || wire.frames().len() > count);
            let (start, last) = (Instant::now(), wire.frames().pop());
            player.change(edit);
            until("the next picture", || wire.frames().len() > count + 1);
            (start.elapsed().as_millis(), wire.frames().pop() == last)
        };
        let (time, same) = next(&mut |data| data.position = 5);
        assert!(time > 500 && same, "{time}");
        let (time, same) = next(&mut |data| data.track = Some("Трек".into()));
        assert!(time < 400 && !same, "{time}");
        let shot = player.shot().unwrap();
        assert!(!shot.upside_down && Some(&*shot.jpeg) == wire.frames().last());
        player.set_rotation(180);
        until("upside down", || player.shot().is_some_and(|s| s.upside_down));

        player.set_match_weather(true);
        player.play(None, false, 1., Some(Layout { atmosphere: true, ..layout("1", &[]) }));
        until("the colour of the lake", || player.weather_color().is_some());
        player.set_match_weather(false);
        until("no colour", || player.weather_color().is_none());

        player.play(None, false, 1., Some(layout("missing", &[])));
        until("no background", || player.error().is_some_and(|e| e.starts_with("Оформление. ")));
        assert_eq!(player.size(), Some((320, 240)));
    }

    #[test]
    fn zt_files() {
        let temp = Temp::new("zt");
        let file = temp.0.join("a.zt");
        let frames = [(vec![0xFF, 0xD8, 1], 40), (vec![0xFF, 0xD8, 2, 3], 1000)];
        write_zt(&file, &frames).unwrap();
        assert_eq!(read_zt(&file, Ok).unwrap(), frames);
        let prepared = read_zt(&file, |jpeg| Ok([vec![42], jpeg].concat())).unwrap();
        assert_eq!(prepared[1], (vec![42, 0xFF, 0xD8, 2, 3], 1000));
        for (bytes, error) in [
            (&[0xDCu8, 5, 0, 0, 0][..], "битый .zt файл"),
            (&[0xDC, 1, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 7], "битый .zt файл"),
            (&[0xDC, 1, 0], "не .zt файл"),
            (b"GIF89a", "не .zt файл"),
        ] {
            std::fs::write(&file, bytes).unwrap();
            assert_eq!(read_zt(&file, Ok), Err(Fault::Picture(error.into())));
        }
        assert_eq!((play_order(4, true), play_order(2, true), play_order(3, false), play_order(1, true)), (vec![0, 1, 2, 3, 2, 1], vec![0, 1], vec![0, 1, 2], vec![0]));
    }

    #[test]
    fn layouts() {
        let good = layout("0", &["clock", "music"]);
        assert!(good.validate(&[]).is_ok() && good.has("music") && !good.has("weather"));
        assert!(layout("../unknown", &[]).validate(&["mine"]).is_err() && layout("mine", &[]).validate(&["mine"]).is_ok());
        assert!(layout("0", &["clock", "clock"]).validate(&[]).is_err() && layout("0", &["date"]).validate(&[]).is_err());
        let mut far = good.clone();
        far.widgets[0].x = 321.;
        assert!(far.validate(&[]).is_err());
        let saved: Layout = serde_json::from_str(r##"{"background":"1","widgets":[{"kind":"clock","x":1,"y":2,"scale":1,"color":"#ffffff"}]}"##).unwrap();
        assert!(saved.fade && !saved.atmosphere && saved.widgets[0].opacity == 1.);
    }
}
