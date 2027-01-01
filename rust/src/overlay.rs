//! The readings over a game, in a window of Pulse that lets the mouse through. Nothing is put into the game, so nothing is seen over the old exclusive
//! full screen. Runs on a thread of its own: once a second it looks what is in front, and only over a game it counts frames, asks for sensors,
//! listens for its key and draws: the numbers twice a second, the graph with every tick of the clock of Windows. A game stays one until its
//! window is gone: the Start menu, a screenshot or a chat over it change nothing, minimized or behind a maximized window it only has the readings hidden.
use crate::cpu;
use crate::disk::Res;
use crate::frames::Frames;
use crate::gdi::gdi_start;
use crate::monitor::{self, BOARD, CPU, Found, GPU, MEMORY, MODULES, lows};
use crate::programs::base64;
use crate::removal::expand;
use crate::shared::{hurry, process_path};
use crate::panel::{Bitmap, Brush, Family, Font, Format, Graphics, Pen, argb, check, made};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::ptr::null_mut;
use std::result::Result::Ok; // not the status of GDI+
use std::sync::atomic::{AtomicIsize, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};
use winreg::RegKey;
use winreg::enums::HKEY_CURRENT_USER;

/// Behind the settings on the page: «Мониторинг», «В играх».
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub on: bool,
    pub key: u32,    // the virtual key, in the high half MOD_ALT, MOD_CONTROL and MOD_SHIFT
    pub corner: u8,  // 0 top left, 1 top right, 2 bottom left, 3 bottom right
    pub size: i32,   // %
    pub shade: i32,  // how dark the background is, %
    pub every: i32,  // ms between two changes of the numbers
    pub rows: Vec<Row>,
    pub games: BTreeMap<String, bool>, // what the owner said of a program: a game or not
}

const CTRL_Z: u32 = 0x0002_005A;

impl Default for Settings {
    fn default() -> Self { Self { on: false, key: CTRL_Z, corner: 0, size: 100, shade: 50, every: 500, rows: standard(), games: BTreeMap::new() } }
}

impl Settings {
    /// What the page or a file changed by hand may hold is brought into its limits.
    pub fn sane(mut self) -> Self {
        if !(1..=254).contains(&(self.key & 0xFFFF)) || self.key >> 16 > 7 {
            self.key = CTRL_Z;
        }
        (self.corner, self.size, self.shade, self.every) = (self.corner.min(3), self.size.clamp(50, 200), self.shade.clamp(0, 100), self.every.clamp(500, 5000));
        self.rows.truncate(30);
        for row in &mut self.rows {
            row.name = row.name.chars().take(24).collect();
            for cell in &mut row.cells {
                if !ITEMS.iter().any(|item| item.id == cell) {
                    cell.clear();
                }
            }
        }
        self
    }

    fn shown(&self) -> Vec<&Row> {
        self.rows.iter().filter(|row| row.on).collect()
    }

    /// The word of the owner goes first.
    fn is_game(&self, path: &str) -> bool {
        self.games.get(path).copied().unwrap_or_else(|| is_game(path))
    }
}

// ---------- what is shown ----------

/// A line of the overlay, made on the page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    #[serde(default = "yes")]
    on: bool,
    kind: Kind,
    #[serde(default)]
    name: String, // `PROCESSOR_NAME` and `CARD_NAME` stand for the hardware
    #[serde(default)]
    cells: [String; 3], // ids of the items, "" for an empty place
    #[serde(default)]
    color: String, // "#rrggbb", anything else is white
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Values,
    Threads, // a bar for every thread of the processor
    Graph,   // the time of the last frames
    Gap,
}

fn yes() -> bool { true }

const WHITE: u32 = 0xFF_FFFF;
const PROCESSOR_NAME: &str = "{cpu}";
const CARD_NAME: &str = "{card}";

impl Row {
    fn new(kind: Kind, name: &str, cells: [&str; 3]) -> Self {
        Self { on: true, kind, name: name.into(), cells: cells.map(String::from), color: "#ffffff".into() }
    }

    fn lines(&self) -> usize {
        if matches!(self.kind, Kind::Threads | Kind::Graph) { 3 } else { 1 }
    }

    fn ink(&self) -> u32 {
        self.color.strip_prefix('#').filter(|hex| hex.len() == 6).and_then(|hex| u32::from_str_radix(hex, 16).ok()).unwrap_or(WHITE)
    }
}

/// The overlay the owner had in RivaTuner.
fn standard() -> Vec<Row> {
    let values = |name, cells| Row::new(Kind::Values, name, cells);
    let other = |kind| Row::new(kind, "", [""; 3]);
    vec![
        values(PROCESSOR_NAME, ["cpuClock", "vcore", "cpuHeat"]),
        values("S/M usage", ["cpuBusiest", "cpuLoad", "cpuPower"]),
        values("RAM/temp", ["ramUsed", "ramSpeed", "ramHeat"]),
        other(Kind::Threads),
        values(CARD_NAME, ["gpuClock", "gpuLoad", "gpuPower"]),
        values("GPU/Hot spot", ["", "gpuHeat", "gpuHotSpot"]),
        values("VRAM/temp", ["vramUsed", "", "vramHeat"]),
        other(Kind::Gap),
        values("AVG/1%/0,1%", ["fpsAverage", "fpsLow1", "fpsLow01"]),
        other(Kind::Graph),
    ]
}

/// Where a value comes from: the start of the device's title, its label (see `monitor::find`), what to multiply it by, digits after the point.
type Source = (&'static str, &'static str, f64, usize);

/// Something a cell can show.
struct Item {
    id: &'static str,    // in config.json
    group: &'static str, // on the page, the title too
    title: &'static str,
    unit: &'static str, // small; «#» in it is the second value
    first: Source,
    second: Option<Source>, // after a slash
}

const fn item(id: &'static str, group: &'static str, title: &'static str, unit: &'static str, first: Source) -> Item {
    Item { id, group, title, unit, first, second: None }
}

impl Item {
    const fn and(self, second: Source) -> Self {
        Self { second: Some(second), ..self }
    }
}

const PROCESSOR: &str = "Процессор";
const LOAD: &str = "Оперативная память · загрузка";
const TIMINGS: &str = "Оперативная память · тайминги";
const CARD: &str = "Видеокарта";
const PLATE: &str = "Материнская плата";
const FRAMES: &str = "Кадры"; // no sensor: counted here
const RAM: &str = "Память"; // the last two are only groups
const COOLING: &str = "Плата и кулеры";

const ITEMS: [Item; 35] = [
    item("fps", FRAMES, "FPS сейчас", "FPS", (FRAMES, "fps", 1.0, 0)),
    item("fpsAverage", FRAMES, "FPS средний", "FPS", (FRAMES, "0", 1.0, 0)),
    item("fpsLow1", FRAMES, "FPS: худший 1 %", "FPS", (FRAMES, "1", 1.0, 0)),
    item("fpsLow01", FRAMES, "FPS: худшие 0,1 %", "FPS", (FRAMES, "2", 1.0, 0)),
    item("frameTime", FRAMES, "Время кадра", "ms", (FRAMES, "ms", 1.0, 1)),
    item("cpuClock", PROCESSOR, "Частота P- и E-ядер", "GHz", (PROCESSOR, "P-core # Clock|Core # Clock", 0.001, 1)).and((PROCESSOR, "E-core # Clock", 0.001, 1)),
    item("cpuTopClock", PROCESSOR, "Частота самого быстрого ядра", "MHz", (PROCESSOR, "P-core Max Clock|Core Max Clock", 1.0, 0)),
    item("ringClock", PROCESSOR, "Частота Ring (кеш L3)", "MHz", (PROCESSOR, "Ring/LLC Clock", 1.0, 0)),
    item("cpuLoad", PROCESSOR, "Загрузка", "%", (PROCESSOR, "Total CPU Usage", 1.0, 0)),
    item("cpuBusiest", PROCESSOR, "Самый занятый поток", "%", (PROCESSOR, "Max CPU/Thread Usage", 1.0, 0)),
    item("cpuHeat", PROCESSOR, "Температура процессора и E-ядра", "C", (PROCESSOR, "CPU Package", 1.0, 0)).and((PROCESSOR, "E-core #", 1.0, 0)),
    item("cpuPackage", PROCESSOR, "Температура процессора", "C", (PROCESSOR, "CPU Package", 1.0, 0)),
    item("cpuHottest", PROCESSOR, "Самое горячее ядро", "C", (PROCESSOR, "Core Max", 1.0, 0)),
    item("cpuPower", PROCESSOR, "Мощность", "W", (PROCESSOR, "CPU Package Power", 1.0, 0)),
    item("vcore", PROCESSOR, "Напряжение (Vcore)", "V", (PLATE, "Vcore", 1.0, 2)),
    item("vid", PROCESSOR, "Запрошенное напряжение (VID)", "V", (PROCESSOR, "Core VID Max", 1.0, 2)),
    item("ramUsed", RAM, "Занято", "MB", (LOAD, "Physical Memory Used", 1.0, 0)),
    item("ramFree", RAM, "Свободно", "MB", (LOAD, "Physical Memory Available", 1.0, 0)),
    item("ramLoad", RAM, "Занято, %", "%", (LOAD, "Physical Memory Load", 1.0, 0)),
    item("ramSpeed", RAM, "Частота и CL", "CL#", (TIMINGS, "Memory Clock", 2.0, 0)).and((TIMINGS, "Tcas", 1.0, 0)),
    item("ramHeat", RAM, "Температура планок", "C", (MODULES, "SPD Hub Temperature", 1.0, 0)),
    item("gpuClock", CARD, "Частота ядра", "MHz", (CARD, "GPU Clock", 1.0, 0)),
    item("gpuLoad", CARD, "Загрузка", "%", (CARD, "GPU Core Load", 1.0, 0)),
    item("gpuHeat", CARD, "Температура", "C", (CARD, "GPU Temperature", 1.0, 0)),
    item("gpuHotSpot", CARD, "Hot Spot", "C", (CARD, "GPU Hot Spot Temperature", 1.0, 0)),
    item("gpuPower", CARD, "Мощность", "W", (CARD, "GPU Power", 1.0, 1)),
    item("gpuVoltage", CARD, "Напряжение ядра", "V", (CARD, "GPU Core Voltage", 1.0, 3)),
    item("gpuFan", CARD, "Обороты кулера", "RPM", (CARD, "GPU Fan#|GPU Fan|GPU", 1.0, 0)),
    item("vramUsed", CARD, "Занято видеопамяти", "MB", (CARD, "GPU Memory Allocated", 1.0, 0)),
    item("vramClock", CARD, "Частота видеопамяти", "MHz", (CARD, "GPU Memory Clock", 1.0, 0)),
    item("vramHeat", CARD, "Температура видеопамяти", "C", (CARD, "GPU Memory Junction Temperature", 1.0, 0)),
    item("vrmHeat", COOLING, "Мосфеты (VRM)", "C", (PLATE, "MOS", 1.0, 0)),
    item("chipsetHeat", COOLING, "Чипсет", "C", (PLATE, "PCH", 1.0, 0)),
    item("cpuFan", COOLING, "Кулер процессора", "RPM", (PLATE, "CPU Fan", 1.0, 0)),
    item("pump", COOLING, "Помпа", "RPM", (PLATE, "Pump Fan", 1.0, 0)),
];

/// What the sensors have to be read for. The processor always: its name and the bars.
fn parts(rows: &[&Row]) -> u64 {
    let part = |source: Source| match source.0 {
        CARD => GPU,
        PLATE => BOARD,
        LOAD | TIMINGS | MODULES => MEMORY,
        _ => 0,
    };
    rows.iter().fold(CPU, |parts, row| {
        let cells = row.cells.iter().filter_map(|cell| ITEMS.iter().find(|item| item.id == cell));
        cells.fold(parts | if row.name == CARD_NAME { GPU } else { 0 }, |parts, item| parts | part(item.first))
    })
}

/// The frames of the game: how many in the last second, average and lows of the last ones, and for the graph this moment in seconds
/// with the moment and the ms of every frame, the newest first.
#[derive(Default)]
struct Pace {
    fps: usize,
    lows: Option<[f64; 3]>,
    now: f64,
    frames: Vec<(f64, f32)>,
}

/// The sensors behind the items, in the order `Data::value` looks them up.
fn sources() -> impl Iterator<Item = Source> {
    ITEMS.iter().flat_map(|item| [Some(item.first), item.second]).flatten().filter(|source| source.0 != FRAMES)
}

struct Data<'a> {
    found: &'a Found,
    pace: &'a Pace,
}

impl Data<'_> {
    fn value(&self, source: Source) -> Option<String> {
        let (device, label, scale, digits) = source;
        let value = match device {
            FRAMES => match label {
                "fps" | "ms" if self.pace.fps == 0 => return None,
                "fps" => self.pace.fps as f64,
                "ms" => 1000.0 / self.pace.fps as f64,
                place => self.pace.lows?[place.parse::<usize>().ok()?],
            },
            _ => (*self.found.values.get(sources().position(|s| s == source)?)?)?,
        };
        Some(format!("{:.digits$}", value * scale))
    }

    /// The value and the small unit after it.
    fn cell(&self, id: &str) -> (String, String) {
        let Some(item) = ITEMS.iter().find(|item| item.id == id) else { return Default::default() };
        let Some(first) = self.value(item.first) else { return ("—".into(), String::new()) };
        let second = item.second.and_then(|source| self.value(source));
        match (item.unit.split_once('#'), second) {
            (Some((start, end)), Some(second)) => (first, format!("{start}{second}{end}")),
            (Some(_), None) => (first, String::new()),
            (None, Some(second)) => (format!("{first}/{second}"), item.unit.into()),
            (None, None) => (first, item.unit.into()),
        }
    }

    fn name(&self, name: &str) -> String {
        match name {
            PROCESSOR_NAME => short_processor(&self.found.cpu),
            CARD_NAME => short_card(&self.found.card),
            _ => name.into(),
        }
    }
}

/// «Intel Core i7-13700KF» → «13700KF», «AMD Ryzen 7 9800X3D 8-Core Processor» → «9800X3D».
fn short_processor(name: &str) -> String {
    name.split([' ', '-']).find(|word| word.bytes().filter(u8::is_ascii_digit).count() > 2).unwrap_or("CPU").into()
}

/// «NVIDIA GeForce RTX 5070 Ti» → «RTX 5070 Ti»
fn short_card(name: &str) -> String {
    let words: Vec<_> = name.split_whitespace().filter(|word| !["NVIDIA", "GeForce", "AMD", "Radeon", "Intel", "(TM)"].contains(word)).collect();
    if words.is_empty() { "GPU".into() } else { words.join(" ") }
}

// ---------- drawing ----------

const COLUMNS: f32 = 36.0; // the width, in digits
const ENDS: [f32; 3] = [19.0, 26.0, 33.0]; // where the three values end
const GRAPH_MS: f32 = 50.0;
const GRAPH_SECONDS: f64 = 3.0;
/// The graph shows what was so many seconds ago: Windows hands the frames over in batches, and at its edge the line would jump with each.
const BEHIND: f64 = 0.1;

/// The font at one size.
struct Look {
    scale: f32,
    big: Font,
    small: Font,
    format: Format,
    em: f32,
    digit: f32, // width of a digit
    line: f32,
    top: f32,  // of the text in its line
    drop: f32, // the small text stands on the same base line
}

impl Look {
    fn new(scale: f32) -> Res<Self> {
        gdi_start();
        let em = 30.0 * scale;
        let named = |name| made(|f| unsafe { GdipCreateFontFamilyFromName(name, null_mut(), f) });
        let family = Family(named(w!("Bahnschrift SemiBold Condensed")).or_else(|_| named(w!("Segoe UI")))?);
        let font = |size: f32| Res::Ok(Font(made(|f| unsafe { GdipCreateFont(family.0, size, FontStyleRegular.0, UnitPixel, f) })?));
        let (mut ascent, mut descent, mut height) = (0, 0, 0);
        check(unsafe { GdipGetCellAscent(family.0, FontStyleRegular.0, &mut ascent) })?;
        check(unsafe { GdipGetCellDescent(family.0, FontStyleRegular.0, &mut descent) })?;
        check(unsafe { GdipGetEmHeight(family.0, FontStyleRegular.0, &mut height) })?;
        let part = |units: u16| em * units as f32 / height.max(1) as f32;
        let typographic = made(|f| unsafe { GdipStringFormatGetGenericTypographic(f) })?; // belongs to GDI+
        let format = Format(made(|f| unsafe { GdipCloneStringFormat(typographic, f) })?);
        check(unsafe { GdipSetStringFormatFlags(format.0, StringFormatFlagsNoWrap.0 | StringFormatFlagsMeasureTrailingSpaces.0) })?;
        let line = (em * 1.2).round();
        let mut look = Look { scale, big: font(em)?, small: font(em / 2.0)?, format, em, digit: 0.0, line, top: (line - part(ascent + descent)) / 2.0, drop: part(ascent) / 2.0 };
        let canvas = Bitmap::over(1, 1, null_mut())?;
        look.digit = look.width(&canvas.graphics()?, &look.big, "0000000000")? / 10.0;
        Ok(look)
    }

    fn size(&self, rows: &[&Row]) -> (i32, i32) {
        ((self.digit * COLUMNS).ceil() as i32, (self.line * rows.iter().map(|row| row.lines()).sum::<usize>() as f32) as i32)
    }

    fn width(&self, g: &Graphics, font: &Font, text: &str) -> Res<f32> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let (room, mut bounds) = (RectF { X: 0.0, Y: 0.0, Width: 1e5, Height: 1e4 }, RectF::default());
        check(unsafe { GdipMeasureString(g.0, PCWSTR(text.as_ptr()), text.len() as i32, font.0, &room, self.format.0, &mut bounds, null_mut(), null_mut()) })?;
        Ok(bounds.Width)
    }

    fn text(&self, g: &Graphics, font: &Font, ink: &Brush, text: &str, x: f32, y: f32) -> Res<()> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let place = RectF { X: x, Y: y, Width: 0.0, Height: 0.0 }; // as wide as it is
        check(unsafe { GdipDrawString(g.0, PCWSTR(text.as_ptr()), text.len() as i32, font.0, &place, self.format.0, ink.0.cast()) })
    }

    fn draw(&self, canvas: &Bitmap, rows: &[&Row], data: &Data, shade: i32) -> Res<()> {
        let g = canvas.graphics()?;
        g.clear(argb(shade * 255 / 100, 0))?;
        g.text_hint()?;
        check(unsafe { GdipSetSmoothingMode(g.0, SmoothingModeAntiAlias) })?;
        let (left, mut y) = (self.digit, 0.0);
        for row in rows {
            let ink = Brush::new(argb(255, row.ink()))?;
            match row.kind {
                Kind::Values => {
                    self.text(&g, &self.big, &ink, &data.name(&row.name), left, y + self.top)?;
                    for (id, end) in row.cells.iter().zip(ENDS) {
                        let (value, unit) = data.cell(id);
                        self.value(&g, &ink, &value, &unit, left + end * self.digit, y)?;
                    }
                }
                Kind::Threads => self.threads(&g, row.ink(), &data.found.threads, y)?,
                Kind::Gap => {}
                Kind::Graph => {
                    self.text(&g, &self.big, &ink, "Frametime", left, y + self.top)?;
                    self.graph(&g, row.ink(), data.pace, shade, y + self.line)?;
                    let (ms, unit) = data.cell("frameTime");
                    self.value(&g, &ink, &ms, &unit, left + ENDS[2] * self.digit, y + self.line)?;
                }
            }
            y += self.line * row.lines() as f32;
        }
        Ok(())
    }

    /// Ends at `right`.
    fn value(&self, g: &Graphics, ink: &Brush, value: &str, unit: &str, right: f32, y: f32) -> Res<()> {
        if value.is_empty() {
            return Ok(());
        }
        let x = right - if unit.is_empty() { 0.0 } else { self.width(g, &self.small, unit)? };
        self.text(g, &self.big, ink, value, x - self.width(g, &self.big, value)?, y + self.top)?;
        if unit.is_empty() { Ok(()) } else { self.text(g, &self.small, ink, unit, x, y + self.top + self.drop) }
    }

    /// A bar for every thread; those of the E-cores stand apart and are thinner.
    fn threads(&self, g: &Graphics, ink: u32, loads: &[f32], y: f32) -> Res<()> {
        let bars = bars(loads, &EFFICIENT, self.digit * 34.0);
        let (empty, full) = (Brush::new(argb(50, ink))?, Brush::new(argb(255, ink))?);
        let (top, height) = (y + self.line * 0.25, self.line * 2.5);
        for (x, width, load) in bars {
            let (x, busy) = (self.digit + x, height * load.clamp(0.0, 100.0) / 100.0);
            g.rectangle(&empty, x, top, width, height)?;
            g.rectangle(&full, x, top + height - busy, width, busy)?;
        }
        Ok(())
    }

    /// Only the graphs, over those of a picture that has everything else already. The place that has changed.
    fn graphs(&self, canvas: &Bitmap, rows: &[&Row], pace: &Pace, shade: i32) -> Res<RECT> {
        let g = canvas.graphics()?;
        check(unsafe { GdipSetSmoothingMode(g.0, SmoothingModeAntiAlias) })?;
        let (mut changed, mut y) = (RECT::default(), 0.0);
        for row in rows {
            if row.kind == Kind::Graph {
                let place = self.graph(&g, row.ink(), pace, shade, y + self.line)?;
                let before = changed;
                let _ = unsafe { UnionRect(&mut changed, &before, &place) };
            }
            y += self.line * row.lines() as f32;
        }
        Ok(changed)
    }

    /// Clears its place first and leaves the rest alone.
    fn graph(&self, g: &Graphics, ink: u32, pace: &Pace, shade: i32, y: f32) -> Res<RECT> {
        let (left, width, height, thick) = (self.digit.round(), (self.digit * 27.0).round(), self.line * 1.7, (self.em / 18.0).max(1.0));
        let floor = self.scale.max(1.0);
        let place = RECT { left: left as i32, top: (y - thick).floor() as i32, right: (left + width) as i32, bottom: (y + height + floor).ceil() as i32 };
        g.clip(place)?;
        g.clear(argb(shade * 255 / 100, 0))?;
        g.rectangle(&Brush::new(argb(70, ink))?, left, y + height, width, floor)?;
        // It moves by whole pixels, or a dense line would flicker on its way.
        let speed = width as f64 / GRAPH_SECONDS;
        let edge = ((pace.now - BEHIND) * speed).round();
        let points: Vec<PointF> = pace.frames.iter().map(|&(at, ms)| {
            PointF { X: left + width - (edge - at * speed) as f32, Y: y + height * (1.0 - (ms / GRAPH_MS).min(1.0)) }
        }).collect();
        if points.len() > 1 {
            let pen = Pen::new(argb(255, ink), thick)?;
            check(unsafe { GdipDrawLines(g.0, pen.0, points.as_ptr(), points.len() as i32) })?;
        }
        g.unclip()?;
        Ok(place)
    }
}

/// Which threads belong to E-cores; empty where there are none.
static EFFICIENT: LazyLock<Vec<bool>> = LazyLock::new(|| {
    let cpus = cpu::topology().unwrap_or_default();
    if cpus.is_empty() || !cpu::hybrid(&cpus) {
        return vec![];
    }
    let least = cpus.iter().map(|c| c.efficiency).min();
    cpus.iter().map(|c| Some(c.efficiency) == least).collect()
});

/// Place, width and load of every bar, `room` wide in all.
fn bars(loads: &[f32], efficient: &[bool], room: f32) -> Vec<(f32, f32, f32)> {
    const APART: f32 = 2.0;
    let thin = |i: usize| efficient.get(i) == Some(&true);
    let mut order: Vec<usize> = (0..loads.len()).collect();
    order.sort_by_key(|&i| thin(i)); // stable: P-cores first
    let slot = |i| if thin(i) { 0.9 } else { 1.5 };
    let split = order.iter().any(|&i| thin(i)) && order.iter().any(|&i| !thin(i));
    let unit = room / (order.iter().map(|&i| slot(i)).sum::<f32>() + if split { APART } else { 0.0 }).max(1.0);
    let mut x = 0.0;
    order.iter().enumerate().map(|(at, &i)| {
        if split && thin(i) && !thin(order[at - 1]) {
            x += APART * unit;
        }
        let bar = (x, slot(i) * unit * 0.8, loads[i]);
        x += slot(i) * unit;
        bar
    }).collect()
}

/// The picture the window gets.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *mut u8,
    size: (i32, i32),
}

impl Canvas {
    fn new(size: (i32, i32)) -> windows::core::Result<Self> {
        unsafe {
            let header = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: size.0, biHeight: -size.1, biPlanes: 1, biBitCount: 32, ..Default::default() };
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(None, &BITMAPINFO { bmiHeader: header, ..Default::default() }, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let before = SelectObject(dc, bitmap);
            Ok(Self { dc, bitmap, before, bits: bits.cast(), size })
        }
    }

    /// Goes before `self` does.
    fn picture(&self) -> Res<Bitmap> {
        Bitmap::over(self.size.0, self.size.1, self.bits)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

// ---------- for the page ----------

impl Pace {
    /// There is no game while the page is looked at.
    fn example() -> Self {
        let times: Vec<i32> = (0..1024).map(|i| if i % 90 == 0 { 21_000 } else { 7000 + i * 7919 % 1500 }).collect();
        let mut at = 0.0;
        let frames = times.iter().map(|&time| {
            let frame = (at, time as f32 / 1000.0);
            at -= time as f64 / 1e6;
            frame
        }).collect();
        Self { fps: 131, lows: lows(&times), now: BEHIND, frames }
    }
}

/// The settings with what the constructor needs: the items, the layout to go back to, the picture of the overlay with the readings of this moment.
pub fn page(settings: &Settings) -> Value {
    let found = monitor::find(&sources().map(|source| (source.0, source.1)).collect::<Vec<_>>());
    let names = found.as_ref().map(|found| json!({ PROCESSOR_NAME: short_processor(&found.cpu), CARD_NAME: short_card(&found.card) }));
    // Null: the sensors are being read right now, the page keeps the last one. "" when every line is switched off.
    let picture = found.and_then(|found| picture(settings, &found).ok()).map(|png| if png.is_empty() { String::new() } else { format!("data:image/png;base64,{}", base64(&png)) });
    json!({ "settings": settings, "status": status(), "standard": standard(), "items": ITEMS.iter().map(|item| [item.id, item.group, item.title]).collect::<Vec<_>>(), "names": names, "picture": picture })
}

/// PNG; nothing when every line is switched off.
fn picture(settings: &Settings, found: &Found) -> Res<Vec<u8>> {
    let rows = settings.shown();
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let look = Look::new(1.5)?; // sharp on a scaled display
    let (width, height) = look.size(&rows);
    let canvas = Bitmap::over(width, height, null_mut())?;
    look.draw(&canvas, &rows, &Data { found, pace: &Pace::example() }, settings.shade)?;
    canvas.png()
}

// ---------- the window ----------

const CHANGED: u32 = WM_APP + 1;
const TIMER: usize = 1;
const SLOW: u32 = 1000; // ms between two looks at what is in front
const CALM: u32 = 100; // the same over a game, and while the game is out of sight: they are back at once
const FAST: u32 = 15; // with a graph: every tick of the clock of Windows, 64 a second
const FIRST: u32 = 6; // changes of the numbers that come every half a second: right after the start the sensors are still being read
const BATCH: Duration = Duration::from_millis(40); // of frames: well below `BEHIND`
/// Frames a second that make a program a game: one that draws only when something changes has fewer.
const PLAYING: usize = 10;

static WINDOW: AtomicIsize = AtomicIsize::new(0);
static NEEDS: AtomicU64 = AtomicU64::new(0);
static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);
static EVERY: AtomicU64 = AtomicU64::new(500);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static STATUS: Mutex<Status> = Mutex::new(Status { game: String::new(), last: String::new(), is_game: false, hidden: false, error: String::new() });

struct Status {
    game: String, // the last one and its frame rate
    last: String, // the last program that filled the screen, not one of Windows
    is_game: bool, // and what it was taken for
    hidden: bool, // by the key
    error: String,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the sensors have to be read for right now.
pub fn needs() -> u64 {
    NEEDS.load(Relaxed)
}

/// How often, in ms.
pub fn every() -> i64 {
    EVERY.load(Relaxed) as i64
}

fn status() -> Value {
    let status = lock(&STATUS);
    json!({ "game": status.game, "last": status.last, "isGame": status.is_game, "hidden": status.hidden, "error": status.error })
}

pub fn set(settings: &Settings) {
    let settings = settings.clone().sane();
    EVERY.store(settings.every as u64, Relaxed);
    *lock(&SETTINGS) = Some(settings.clone());
    let mut thread = lock(&THREAD);
    if thread.is_none() && settings.on {
        *thread = Some(thread::spawn(run));
    }
    let _ = unsafe { PostMessageW(HWND(WINDOW.load(Relaxed) as _), CHANGED, None, None) };
}

/// At the end of the program: Windows would keep counting frames for nobody.
pub fn stop() {
    let Some(thread) = lock(&THREAD).take() else { return };
    let _ = unsafe { PostMessageW(HWND(WINDOW.load(Relaxed) as _), WM_CLOSE, None, None) };
    let until = Instant::now() + Duration::from_secs(2);
    while !thread.is_finished() && Instant::now() < until {
        thread::sleep(Duration::from_millis(10));
    }
}

fn run() {
    hurry();
    // Real pixels on every monitor.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let window = match create() {
        Ok(window) => window,
        Err(e) => {
            lock(&STATUS).error = e.message();
            return;
        }
    };
    let mut overlay = Overlay { window, settings: Settings::default(), game: HWND::default(), process: 0, judged: 0, playing: false, hidden: false, frames: None, canvas: None, look: None, found: Found::default(), pace: Pace::default(),
        flushed: None, drawn: None, changes: 0, pause: 0, shown: false, listening: false, pressed: false };
    WINDOW.store(window.0 as isize, Relaxed);
    overlay.change();
    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
        match message.message {
            WM_TIMER => overlay.tick(),
            WM_INPUT => overlay.key(HRAWINPUT(message.lParam.0 as _)),
            CHANGED => overlay.change(),
            WM_CLOSE => break,
            _ => {}
        }
        unsafe { DispatchMessageW(&message) };
    }
    WINDOW.store(0, Relaxed);
    overlay.rest();
}

fn create() -> windows::core::Result<HWND> {
    unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(window, message, w, l) }
    }
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance.into(), lpszClassName: w!("PulseOverlay"), ..Default::default() };
        RegisterClassW(&class);
        CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("PulseOverlay"), w!("Pulse"), WS_POPUP, 0, 0, 1, 1, None, None, instance, None)
    }
}

/// 0 when the window is gone.
fn owner(window: HWND) -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
    process
}

/// A maximized window reaches over the edges where the taskbar hides itself.
fn maximized(window: HWND) -> bool {
    unsafe { IsZoomed(window).as_bool() && GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0 }
}

/// The screen a window fills; a minimized one fills none.
fn filled(window: HWND) -> Option<RECT> {
    let (mut place, mut monitor) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
    unsafe {
        GetWindowRect(window, &mut place).ok()?;
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor).ok().ok()?;
        (IsWindowVisible(window).as_bool() && !maximized(window) && fills(place, monitor.rcMonitor)).then_some(monitor.rcMonitor)
    }
}

/// The program that fills a screen with this window. Not the desktop, not Pulse.
fn program_over_screen(window: HWND) -> Option<u32> {
    let process = owner(window);
    (process != 0 && process != unsafe { GetCurrentProcessId() } && process != owner(unsafe { GetShellWindow() }) && filled(window).is_some()).then_some(process)
}

/// Nothing of the game can be seen behind a maximized window on its screen.
fn covered(game: HWND, front: HWND) -> bool {
    front != game && maximized(front) && unsafe { MonitorFromWindow(front, MONITOR_DEFAULTTONEAREST) == MonitorFromWindow(game, MONITOR_DEFAULTTONEAREST) }
}

/// Keeps `window` over the game. In front the game has it on top of everything, again and again: a game may put its own window there. Else it is
/// right above the game: what is open over the game is over the readings too, as if the game had drawn them.
fn raise(window: HWND, game: HWND, front: HWND) {
    let above = |window| unsafe { GetWindow(window, GW_HWNDPREV) }.ok();
    let place = if front == game {
        // A walk through windows that come and go may never end.
        if !std::iter::successors(above(window), |&next| above(next)).take(1000).any(|next| next == game) {
            return;
        }
        HWND_TOPMOST
    } else {
        match above(game) {
            Some(next) if next == window => return,
            next => next.unwrap_or(HWND_TOPMOST),
        }
    };
    let _ = unsafe { SetWindowPos(window, place, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
}

fn fills(window: RECT, screen: RECT) -> bool {
    window.left <= screen.left && window.top <= screen.top && window.right >= screen.right && window.bottom >= screen.bottom
}

fn corner(corner: u8, screen: RECT, size: (i32, i32)) -> POINT {
    POINT { x: if corner % 2 == 0 { screen.left } else { screen.right - size.0 }, y: if corner < 2 { screen.top } else { screen.bottom - size.1 } }
}

/// "Game.exe"
fn program(process: u32) -> Option<String> {
    Some(Path::new(&process_path(process)?).file_name()?.to_string_lossy().into_owned())
}

/// The file of a program that is no part of Windows.
fn foreign(process: u32) -> Option<String> {
    process_path(process).filter(|path| !Path::new(&path.to_lowercase()).starts_with(expand("%SystemRoot%").to_lowercase()))
}

/// For the search line, whether the readings are switched on or not. A game that does not fill the screen is one too; the launcher of games is none.
pub fn is_game_window(window: HWND) -> bool {
    let process = owner(window);
    process != 0 && foreign(process).is_some_and(|path| {
        let launcher = Path::new(&path).file_stem().is_some_and(|name| name.to_string_lossy().to_lowercase().contains("launcher"));
        !launcher && lock(&SETTINGS).clone().unwrap_or_default().is_game(&path)
    })
}

/// Many programs fill the screen and draw all the time, a photo in a messenger too. So a game has to be known as one: by its folder,
/// by what its engine puts beside it or by the list Windows keeps for its game mode.
fn is_game(path: &str) -> bool {
    const OTHERS: [&str; 16] = ["snippingtool", "sharex", "lightshot", "greenshot", "flameshot", "picpick", "snipaste", "microsoft.media.player", "vlc", "mpv",
        "mpc-hc", "mpc-hc64", "mpc-be", "mpc-be64", "potplayermini", "potplayermini64"];
    const BESIDE: [&str; 4] = ["UnityPlayer.dll", "steam_api64.dll", "steam_api.dll", "MicrosoftGame.config"];
    let lower = path.to_lowercase();
    let (Some(folder), Some(name)) = (Path::new(&lower).parent(), Path::new(&lower).file_stem().and_then(|name| name.to_str())) else { return false };
    !OTHERS.contains(&name) && (lower.contains(r"\steamapps\common\") || name.ends_with("-shipping")
        || folder.iter().filter_map(|part| part.to_str()).any(|part| part.ends_with("games") || part == "игры")
        || BESIDE.iter().any(|file| folder.join(file).exists()) || known_to_windows(path))
}

fn known_to_windows(path: &str) -> bool {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"System\GameConfigStore\Children").is_ok_and(|games| games.enum_keys().flatten()
        .any(|game| games.open_subkey(game).and_then(|game| game.get_value::<String, _>("MatchedExeFullPath")).is_ok_and(|known| known.eq_ignore_ascii_case(path))))
}

/// MOD_ALT, MOD_CONTROL and MOD_SHIFT that are held down.
fn held() -> u32 {
    [(VK_MENU, MOD_ALT), (VK_CONTROL, MOD_CONTROL), (VK_SHIFT, MOD_SHIFT)].iter().filter(|(key, _)| unsafe { GetAsyncKeyState(key.0 as i32) } < 0).map(|(_, modifier)| modifier.0).sum()
}

struct Overlay {
    window: HWND,
    settings: Settings,
    game: HWND,    // the last one that was in front, until it is gone
    process: u32,  // its program, 0: no game
    judged: u32,   // the last program that filled the screen in front: is_game is not asked about it again
    playing: bool, // the game draws frames all the time
    hidden: bool,  // by the key, until Pulse starts anew
    frames: Option<Frames>,
    canvas: Option<Canvas>,
    look: Option<Look>,
    found: Found,
    pace: Pace,
    flushed: Option<Instant>, // the last batch of frames
    drawn: Option<Instant>,   // the last time with new numbers; None: everything has to be drawn
    changes: u32,             // of the numbers since the readings are shown
    pause: u32,               // of the timer
    shown: bool,
    listening: bool,
    pressed: bool,
}

impl Overlay {
    fn change(&mut self) {
        let settings = lock(&SETTINGS).clone().unwrap_or_default();
        if settings.games != self.settings.games {
            self.rest(); // the game may be none any more
        }
        self.settings = settings;
        self.drawn = None;
        if self.settings.on {
            self.tick();
        } else {
            self.rest();
            let _ = unsafe { KillTimer(self.window, TIMER) };
            self.pause = 0;
        }
    }

    fn every(&mut self, pause: u32) {
        if self.pause != pause {
            self.pause = pause;
            unsafe { SetTimer(self.window, TIMER, pause, None) };
        }
    }

    /// No game: nothing is counted, read or listened to.
    fn rest(&mut self) {
        self.hide();
        self.listen(false);
        (self.game, self.process, self.judged, self.playing, self.frames, self.canvas) = (HWND::default(), 0, 0, false, None, None);
    }

    /// The frames are still counted: to start that anew takes seconds.
    fn hide(&mut self) {
        NEEDS.store(0, Relaxed);
        if std::mem::take(&mut self.shown) {
            let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        }
        (self.drawn, self.changes) = (None, 0);
    }

    fn tick(&mut self) {
        let front = unsafe { GetForegroundWindow() };
        if self.process != 0 && owner(self.game) != self.process {
            self.rest();
        }
        if let Some(process) = program_over_screen(front) {
            if process != self.judged {
                let path = foreign(process);
                let game = path.as_ref().is_some_and(|path| self.settings.is_game(path));
                if game && process != self.process {
                    self.rest();
                    self.process = process;
                }
                self.judged = process;
                if let Some(path) = path {
                    let mut status = lock(&STATUS);
                    (status.last, status.is_game) = (path, game);
                }
            }
            if process == self.process {
                self.game = front;
            }
        }
        self.listen(self.playing && front == self.game);
        if self.process == 0 || self.playing && self.hidden {
            self.every(SLOW);
            return;
        }
        let Some(screen) = filled(self.game).filter(|_| !covered(self.game, front)) else {
            self.hide();
            self.every(CALM);
            return;
        };
        let result = self.show(screen);
        raise(self.window, self.game, front);
        let graph = self.settings.shown().iter().any(|row| row.kind == Kind::Graph);
        self.every(if !self.playing { SLOW } else if graph { FAST } else { CALM });
        lock(&STATUS).error = result.err().unwrap_or_default();
    }

    fn show(&mut self, screen: RECT) -> Res<()> {
        if self.frames.is_none() {
            let frames = Frames::start("Pulse frames")?;
            frames.watch(self.process);
            self.frames = Some(frames);
        }
        let Some(frames) = &self.frames else { return Ok(()) };
        if self.flushed.is_none_or(|last| last.elapsed() >= BATCH) {
            frames.flush();
            self.flushed = Some(Instant::now());
        }
        let every = Duration::from_millis(if self.changes < FIRST { 500 } else { self.settings.every as u64 });
        if self.drawn.is_none_or(|last| last.elapsed() >= every) {
            self.drawn = None;
            let (fps, times) = frames.times();
            (self.pace.fps, self.pace.lows) = (fps, lows(&times));
            if fps >= PLAYING {
                self.playing = true;
            }
            if !self.playing {
                return Ok(());
            }
            self.changes += 1;
            NEEDS.store(parts(&self.settings.shown()), Relaxed);
            if fps > 0 && let Some(name) = program(self.process) {
                lock(&STATUS).game = format!("{name} · {fps} FPS");
            }
            if let Some(found) = monitor::find(&sources().map(|source| (source.0, source.1)).collect::<Vec<_>>()) {
                self.found = found; // a pass is running otherwise: the last values stay
            }
        }
        (self.pace.now, self.pace.frames) = frames.recent(GRAPH_SECONDS + BEHIND);
        self.draw(screen)
    }

    /// Everything when `drawn` is None, else only the graphs.
    fn draw(&mut self, screen: RECT) -> Res<()> {
        let scale = (screen.bottom - screen.top) as f32 / 2160.0 * self.settings.size as f32 / 100.0;
        if self.look.as_ref().is_none_or(|look| look.scale != scale) {
            (self.look, self.drawn) = (Some(Look::new(scale)?), None);
        }
        let Some(look) = &self.look else { return Ok(()) };
        let rows = self.settings.shown();
        if rows.is_empty() {
            self.drawn = Some(Instant::now());
            if std::mem::take(&mut self.shown) {
                let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
            }
            return Ok(());
        }
        let size = look.size(&rows);
        if self.canvas.as_ref().is_none_or(|canvas| canvas.size != size) {
            (self.canvas, self.drawn) = (Some(Canvas::new(size).map_err(|e| e.message())?), None);
        }
        let Some(canvas) = &self.canvas else { return Ok(()) };
        let whole = self.drawn.is_none();
        let changed = if whole {
            look.draw(&canvas.picture()?, &rows, &Data { found: &self.found, pace: &self.pace }, self.settings.shade)?;
            RECT { left: 0, top: 0, right: size.0, bottom: size.1 }
        } else {
            look.graphs(&canvas.picture()?, &rows, &self.pace, self.settings.shade)?
        };
        if unsafe { IsRectEmpty(&changed) }.as_bool() {
            return Ok(());
        }
        let (place, from, extent) = (corner(self.settings.corner, screen, size), POINT::default(), SIZE { cx: size.0, cy: size.1 });
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let update = UPDATELAYEREDWINDOWINFO { cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32, pptDst: &place, psize: &extent, hdcSrc: canvas.dc, pptSrc: &from, pblend: &blend, dwFlags: ULW_ALPHA, prcDirty: &changed, ..Default::default() };
        unsafe {
            UpdateLayeredWindowIndirect(self.window, &update).ok().map_err(|e| e.message())?;
            if !std::mem::replace(&mut self.shown, true) {
                let _ = ShowWindow(self.window, SW_SHOWNA);
            }
        }
        if whole {
            self.drawn = Some(Instant::now());
        }
        Ok(())
    }

    /// Raw input: the game and other overlays get the key as well.
    fn listen(&mut self, on: bool) {
        if self.listening == on {
            return;
        }
        let keyboard = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 6, dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE }, hwndTarget: if on { self.window } else { HWND::default() } };
        self.listening = unsafe { RegisterRawInputDevices(&[keyboard], size_of::<RAWINPUTDEVICE>() as u32) }.is_ok() == on;
        self.pressed = false;
    }

    fn key(&mut self, input: HRAWINPUT) {
        let (mut raw, mut size) = (RAWINPUT::default(), size_of::<RAWINPUT>() as u32);
        let read = unsafe { GetRawInputData(input, RID_INPUT, Some((&raw mut raw).cast()), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
        if read == u32::MAX || raw.header.dwType != RIM_TYPEKEYBOARD.0 {
            return;
        }
        let key = unsafe { raw.data.keyboard };
        if key.VKey as u32 != self.settings.key & 0xFFFF {
            return;
        }
        let down = key.Flags as u32 & RI_KEY_BREAK == 0;
        let repeated = std::mem::replace(&mut self.pressed, down);
        if down && !repeated && held() == self.settings.key >> 16 {
            self.hidden = !self.hidden;
            lock(&STATUS).hidden = self.hidden;
            if self.hidden {
                self.hide();
                self.frames = None;
            } else {
                self.tick();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> (Found, Pace) {
        let value = |source: Source| Some(match (source.0, source.1) {
            (_, "P-core # Clock|Core # Clock") => 5400.0,
            (_, "E-core # Clock") => 4300.0,
            (_, "Vcore") => 1.238,
            (_, "CPU Package") => 71.0,
            (_, "E-core #") => 63.0,
            (_, "Memory Clock") => 3600.0,
            (_, "Tcas") => 34.0,
            (_, "Physical Memory Used") => 21480.0,
            (_, "GPU Clock") => 2932.0,
            (_, "GPU Power") => 287.46,
            (_, "GPU Memory Allocated") => 11873.0,
            (_, "GPU Memory Junction Temperature") => return None,
            _ => 58.0,
        });
        let found = Found { values: sources().map(value).collect(), threads: (0..24).map(|i| (i * 37 % 100) as f32).collect(), cpu: "13th Gen Intel Core i7-13700KF".into(), card: "NVIDIA GeForce RTX 5070 Ti".into() };
        (found, Pace::example())
    }

    #[test]
    fn values_look_as_in_rivatuner() {
        let (found, pace) = example();
        let data = Data { found: &found, pace: &pace };
        let cell = |id| { let (value, unit) = data.cell(id); format!("{value} {unit}") };
        assert_eq!(["cpuClock", "vcore", "cpuHeat", "ramSpeed", "ramUsed", "gpuPower", "vramHeat", ""].map(cell),
            ["5.4/4.3 GHz", "1.24 V", "71/63 C", "7200 CL34", "21480 MB", "287.5 W", "— ", " "]);
        assert_eq!((cell("fpsAverage"), data.cell("fpsLow01").1), ("126 FPS".into(), "FPS".into()));
        // No game yet and no sensors read: dashes, never old numbers.
        let empty = (Found::default(), Pace::default());
        let data = Data { found: &empty.0, pace: &empty.1 };
        assert!(ITEMS.iter().all(|item| data.cell(item.id).0 == "—"));
        // A processor without E-cores.
        let mut found = found;
        found.values[1] = None;
        assert_eq!(Data { found: &found, pace: &pace }.cell("cpuClock"), ("5.4".into(), "GHz".into()));
    }

    #[test]
    fn every_cell_of_the_layout_is_known() {
        let settings = Settings::default();
        assert_eq!(settings.clone().sane(), settings); // or a cell would have been emptied
        let ids: std::collections::HashSet<_> = ITEMS.iter().map(|item| item.id).collect();
        assert_eq!(ids.len(), ITEMS.len());
        // They stay in config.json: as they are written there.
        let row = serde_json::to_string(&settings.rows[0]).unwrap();
        assert_eq!(row, r##"{"on":true,"kind":"values","name":"{cpu}","cells":["cpuClock","vcore","cpuHeat"],"color":"#ffffff"}"##);
        assert_eq!(serde_json::from_str::<Row>(r#"{"kind":"gap"}"#).unwrap().ink(), WHITE);
    }

    #[test]
    fn only_what_is_shown_is_read() {
        let mut settings = Settings::default();
        assert_eq!(parts(&settings.shown()), CPU | BOARD | MEMORY | GPU);
        settings.rows.iter_mut().for_each(|row| row.on = row.name == "S/M usage" || row.name.starts_with("AVG"));
        assert_eq!((settings.shown().len(), parts(&settings.shown())), (2, CPU));
        settings.rows.iter_mut().for_each(|row| row.on = row.name == "RAM/temp");
        assert_eq!(parts(&settings.shown()), CPU | MEMORY);
        let found = example().0;
        assert!(picture(&settings, &found).unwrap().starts_with(b"\x89PNG"));
        settings.rows.clear();
        assert!(picture(&settings, &found).unwrap().is_empty());
    }

    /// Between two changes of the numbers only the graph is drawn: the picture has to be the same as if everything had been.
    #[test]
    fn a_graph_moves_alone() {
        let ((found, mut pace), settings, look) = (example(), Settings::default(), Look::new(0.7).unwrap());
        let rows = settings.shown();
        let (width, height) = look.size(&rows);
        let mut bits = [vec![0u8; (width * height * 4) as usize], vec![0u8; (width * height * 4) as usize]];
        let [moved, whole] = &mut bits;
        let canvas = |bits: &mut Vec<u8>| Bitmap::over(width, height, bits.as_mut_ptr()).unwrap();
        look.draw(&canvas(moved), &rows, &Data { found: &found, pace: &pace }, settings.shade).unwrap();
        let before = moved.clone();
        pace.now += 0.5;
        let changed = look.graphs(&canvas(moved), &rows, &pace, settings.shade).unwrap();
        look.draw(&canvas(whole), &rows, &Data { found: &found, pace: &pace }, settings.shade).unwrap();
        assert!(*moved == *whole && *moved != before);
        assert!(changed.left > 0 && changed.right < width && changed.top > 0 && changed.bottom <= height);
        let outside = |i: usize| { let (x, y) = ((i / 4) as i32 % width, (i / 4) as i32 / width); x < changed.left || x >= changed.right || y < changed.top || y >= changed.bottom };
        assert!((0..moved.len()).all(|i| moved[i] == before[i] || !outside(i)));
        // No graph in the layout: nothing to move.
        assert_eq!(look.graphs(&canvas(moved), &rows[..1], &pace, settings.shade).unwrap(), RECT::default());
    }

    #[test]
    fn hardware_has_short_names() {
        for (long, short) in [("13th Gen Intel Core i7-13700KF", "13700KF"), ("AMD Ryzen 7 9800X3D 8-Core Processor", "9800X3D"), ("Intel Core Ultra 7 265K", "265K"), ("", "CPU")] {
            assert_eq!(short_processor(long), short);
        }
        for (long, short) in [("NVIDIA GeForce RTX 5070 Ti", "RTX 5070 Ti"), ("AMD Radeon RX 6800 XT", "RX 6800 XT"), ("", "GPU")] {
            assert_eq!(short_card(long), short);
        }
    }

    #[test]
    fn bars_of_e_cores_stand_apart() {
        let list = bars(&[10.0, 20.0, 30.0], &[true, false, true], 100.0);
        assert_eq!(list.iter().map(|bar| bar.2).collect::<Vec<_>>(), [20.0, 10.0, 30.0]); // the P-core first
        assert!(list[1].1 < list[0].1 && list[1].0 - list[0].0 > list[2].0 - list[1].0);
        let last = list[2];
        assert!(last.0 + last.1 <= 100.0);
        assert!(bars(&[], &[], 100.0).is_empty());
        assert_eq!(bars(&[1.0, 2.0], &[], 100.0)[1].0, 50.0);
    }

    #[test]
    fn a_window_has_to_fill_the_screen() {
        let screen = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
        assert!(fills(screen, screen) && !fills(RECT { bottom: 2110, ..screen }, screen));
        assert_eq!([0, 1, 2, 3].map(|at| corner(at, screen, (500, 400))).map(|p| (p.x, p.y)), [(0, 0), (3340, 0), (0, 1760), (3340, 1760)]);
    }

    /// With windows that are never shown: their order is the same as of those on the screen.
    #[test]
    fn what_is_open_over_the_game_is_over_the_readings() {
        let window = |style| unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP | style, 0, 0, 9, 9, None, None, None, None) }.unwrap();
        let (readings, game, chat) = (create().unwrap(), window(WS_POPUP), window(WS_POPUP));
        let order = |window, after| unsafe { SetWindowPos(window, after, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }.unwrap();
        let over = |upper, lower| std::iter::successors(Some(lower), |&next| unsafe { GetWindow(next, GW_HWNDPREV) }.ok()).skip(1).take(1000).any(|next| next == upper);
        for kind in [HWND_NOTOPMOST, HWND_TOPMOST] { // of the game
            order(game, kind);
            order(readings, HWND_BOTTOM);
            raise(readings, game, game);
            assert!(over(readings, game));
            for chat_kind in [kind, HWND_TOPMOST] {
                order(chat, chat_kind);
                raise(readings, game, chat);
                assert!(over(chat, readings) && over(readings, game));
            }
            order(game, kind); // the game comes back to the front
            raise(readings, game, game);
            assert!(over(readings, game));
            order(chat, HWND_BOTTOM);
        }
        let browser = window(WS_CAPTION | WS_MAXIMIZE);
        assert!(covered(game, browser) && !covered(game, chat) && !covered(game, game) && !covered(browser, browser));
        assert!(filled(game).is_none() && owner(game) == std::process::id());
        for window in [readings, game, chat, browser] {
            unsafe { DestroyWindow(window) }.unwrap();
        }
        assert_eq!(owner(game), 0);
    }

    #[test]
    fn only_a_known_game_is_one() {
        for path in [r"C:\Users\a\AppData\Roaming\Telegram Desktop\Telegram.exe", r"C:\Program Files\Google\Chrome\Application\chrome.exe", r"C:\Program Files\VideoLAN\VLC\vlc.exe",
            r"D:\SteamLibrary\steamapps\common\ShareX\ShareX.exe", r"E:\Client.exe", r"D:\Apps\Games.exe", ""] {
            assert!(!is_game(path), "{path}");
        }
        for path in [r"D:\SteamLibrary\steamapps\common\Counter-Strike\cs2.exe", r"E:\Игры\Game\game.exe", r"C:\Program Files\Epic Games\Game\game.exe", r"C:\XboxGames\Game\Content\Game.exe",
            r"F:\Own folder\Binaries\Win64\Game-Win64-Shipping.exe"] {
            assert!(is_game(path), "{path}");
        }
        let folder = std::env::temp_dir().join(format!("pulse-game-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("Own.exe").to_string_lossy().into_owned();
        assert!(!is_game(&program));
        std::fs::write(folder.join("UnityPlayer.dll"), "").unwrap();
        let found = is_game(&program);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(found);
    }

    /// What Windows knows as a game and what runs here: `cargo test --lib the_real_games -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn the_real_games() {
        let known = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"System\GameConfigStore\Children").unwrap();
        for path in known.enum_keys().flatten().filter_map(|key| known.open_subkey(key).ok()?.get_value::<String, _>("MatchedExeFullPath").ok()) {
            println!("{}: {path}", if is_game(&path) { "game" } else { "MISSED" });
        }
        let mut running: Vec<_> = (4..60_000).step_by(4).filter_map(process_path).filter(|path| !path.to_lowercase().starts_with(r"c:\windows")).collect();
        running.sort();
        running.dedup();
        running.iter().for_each(|path| println!("runs, {}: {path}", if is_game(path) { "GAME" } else { "no game" }));
    }

    #[test]
    fn settings_are_brought_into_their_limits() {
        assert_eq!(Settings { on: true, key: 0x0009_005A, corner: 9, size: 5, shade: 900, every: 0, rows: vec![Row::new(Kind::Values, &"я".repeat(99), ["fps", "неизвестно", ""])], ..Default::default() }.sane(),
            Settings { on: true, key: CTRL_Z, corner: 3, size: 50, shade: 100, every: 500, rows: vec![Row::new(Kind::Values, &"я".repeat(24), ["fps", "", ""])], ..Default::default() });
        assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), Settings::default());
        let own = Settings { on: true, key: 0x79, corner: 1, size: 120, shade: 0, every: 2500, rows: vec![], games: BTreeMap::from([(r"C:\Own.exe".into(), true)]) }; // F10 alone
        assert_eq!(own.clone().sane(), own);
    }

    /// Shows the example on the screen for a moment: `cargo test --lib overlay -- --ignored`
    #[test]
    #[ignore]
    fn the_window_lets_everything_through() {
        let before = unsafe { GetForegroundWindow() };
        let mut overlay = Overlay { window: create().unwrap(), settings: Settings { corner: 3, ..Default::default() }, game: HWND::default(), process: 0, judged: 0, playing: true, hidden: false, frames: None, canvas: None, look: None,
            found: example().0, pace: example().1, flushed: None, drawn: None, changes: 0, pause: 0, shown: false, listening: false, pressed: false };
        let screen = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        overlay.draw(screen).unwrap();
        overlay.drawn = None;
        overlay.draw(screen).unwrap(); // the second time into the same picture
        assert!(overlay.drawn.is_some());
        let started = Instant::now();
        (0..100).for_each(|_| overlay.draw(screen).unwrap());
        println!("a graph alone: {:?}", started.elapsed() / 100);
        let started = Instant::now();
        (0..100).for_each(|_| { overlay.drawn = None; overlay.draw(screen).unwrap(); });
        println!("everything: {:?}", started.elapsed() / 100);
        overlay.every(FAST);
        let (started, mut message, mut ticks) = (Instant::now(), MSG::default(), 0);
        while started.elapsed() < Duration::from_secs(2) && unsafe { GetMessageW(&mut message, overlay.window, WM_TIMER, WM_TIMER) }.0 > 0 {
            ticks += 1;
        }
        println!("{} pictures a second", ticks / 2);
        assert!((50..=70).contains(&(ticks / 2)));
        let mut place = RECT::default();
        unsafe {
            GetWindowRect(overlay.window, &mut place).unwrap();
            assert!(IsWindowVisible(overlay.window).as_bool() && GetForegroundWindow() == before);
            assert!(WindowFromPoint(POINT { x: place.left + 5, y: place.top + 5 }) != overlay.window);
        }
        assert_eq!((place.right, place.bottom), (1920, 1080));
        overlay.listen(true);
        assert!(overlay.listening);
        overlay.rest();
        assert!(!overlay.listening && !unsafe { IsWindowVisible(overlay.window) }.as_bool());
    }

    /// Draws an example into the file named by PULSE_PICTURE: `cargo test --lib overlay -- --ignored`
    #[test]
    #[ignore]
    fn a_picture_of_the_overlay() {
        let file = std::env::var("PULSE_PICTURE").unwrap();
        let mut settings = Settings::default();
        settings.rows[4].color = "#76b900".into();
        let started = Instant::now();
        let png = picture(&settings, &example().0).unwrap();
        println!("{:?}", started.elapsed());
        std::fs::write(file, png).unwrap();
    }
}
