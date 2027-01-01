//! Types and small helpers that several modules use.
use serde::{Deserialize, Serialize};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::SystemInformation::{GetSystemTimePreciseAsFileTime, GetTickCount64};
use windows::Win32::System::Threading::{GetCurrentThread, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows::core::{Owned, PWSTR};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

pub type Res<T> = Result<T, String>;

/// Where slow work says what it does now: the text, then how much of how much is done (0 of 0: not known). Set by the window; without it nobody listens.
pub static LISTENER: OnceLock<fn(&str, u64, u64)> = OnceLock::new();

pub fn tell(text: &str, done: u64, total: u64) {
    if let Some(listener) = LISTENER.get() {
        listener(text, done, total);
    }
}

/// "Скачиваю Windhawk · 3 из 19 МБ"
pub fn loading_text(name: &str, done: u64, total: u64) -> String {
    const MB: u64 = 1 << 20;
    match (done, total) {
        (0, 0) => format!("Скачиваю {name}…"),
        (_, 0) => format!("Скачиваю {name} · {} МБ", done.div_ceil(MB)),
        _ => format!("Скачиваю {name} · {} из {} МБ", done.div_ceil(MB), total.div_ceil(MB)),
    }
}

pub fn tell_loading(name: &str, done: u64, total: u64) {
    tell(&loading_text(name, done, total), done, total);
}

/// One reading. `kind`, `name`, `index` and `id` are those of LibreHardwareMonitorLib 0.9.6: settings and `monitor.rs` know them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sensor {
    pub kind: &'static str, // "Temperature", "Fan", "Control", "Voltage", "Clock", "Load", "Power", "Data", "SmallData", "Factor", "Timing"…
    pub name: String,
    pub index: i32,
    pub id: String, // "/lpc/nct6687d/0/control/0"
    pub value: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub kind: &'static str, // "Cpu", "Motherboard", "SuperIO", "GpuNvidia", "Memory"…
    pub name: String,
    pub parent: Option<String>, // name of the hardware it belongs to
    pub slot: Option<i32>,      // of a memory module, from 0
    pub rails: Option<[i32; 4]>, // registers 0x21, 0x25, 0x27, 0x2B of its power chip, DDR5 only
    pub meters: Option<[i32; 5]>, // registers 0x0C, 0x0E, 0x0F, 0x1A, 0x1B of the same chip
    pub sensors: Vec<Sensor>,
}

/// The processor and the board's chip: what the fan loop reads and drives. Dropping it gives every fan back to the BIOS.
/// A fan of a board nobody has tried Pulse on: `on` once its owner has switched it on. `id`: of its control.
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub id: String,
    pub name: String,
    pub on: bool,
}

pub trait Machine {
    /// Reads the sensors. `chip` false: leaves the board's chip alone, its old values stay.
    fn update(&mut self, chip: bool);
    fn hardware(&self) -> &[Hardware];
    /// Someone outside the shared bus lock uses the chip at this moment.
    fn chip_busy(&mut self) -> bool;
    /// Sets the speed of a control (0..100 %) by the id of its sensor.
    fn set(&mut self, control: &str, percent: f32) -> Res<()>;
    /// Back to the BIOS.
    fn release(&mut self, control: &str) -> Res<()>;
    /// The speed set by us, None while the BIOS drives.
    fn sent(&self, control: &str) -> Option<f32>;
    /// Only on a board that has to be switched on first.
    fn headers(&self) -> Vec<Header> {
        vec![]
    }
    /// Switches on these fans (id, is it a pump), from the next start on. An empty list: none any more.
    fn trust(&mut self, _fans: &[(String, bool)]) -> Res<()> {
        Err("этой платой Pulse управляет и так".into())
    }
}

/// `sunrise`, `sunset`: minutes after local midnight; sunset not later than sunrise = unknown. `offset`: of the city from UTC, seconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Sky {
    pub condition: String, // "Ясно", "Облачно", "Дождь", "Гроза", "Снег", "Туман"
    pub temperature: f64,
    pub offset: i32,
    #[serde(default)]
    pub sunrise: i32,
    #[serde(default)]
    pub sunset: i32,
}

/// What the widgets of the AIO screen show. Times are in ms, `playing_since` is `ticks()` or 0 while paused.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PanelData {
    pub track: Option<String>,
    pub artist: Option<String>,
    pub art: Option<Arc<Vec<u8>>>, // JPEG
    pub position: i64,
    pub duration: i64,
    pub playing_since: i64,
    pub weather: Option<String>, // "−3° · Ясно|Бишкек"
    pub sky: Option<Sky>,
}

/// Is there a process whose file name is accepted?
pub fn running(mut accepted: impl FnMut(&str) -> bool) -> bool {
    let Ok(processes) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else { return false };
    let _owner = unsafe { OwnedHandle::from_raw_handle(processes.0) };
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    let mut more = unsafe { Process32FirstW(processes, &mut entry) }.is_ok();
    while more {
        if accepted(&String::from_utf16_lossy(entry.szExeFile.split(|&c| c == 0).next().unwrap_or_default())) {
            return true;
        }
        more = unsafe { Process32NextW(processes, &mut entry) }.is_ok();
    }
    false
}

/// The file of a process. None: it has ended or Windows keeps it to itself.
pub fn process_path(process: u32) -> Option<String> {
    let (mut path, mut length) = ([0; 1024], 1024);
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process).ok()?);
        QueryFullProcessImageNameW(*process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut length).ok()?;
    }
    Some(String::from_utf16_lossy(&path[..length as usize]))
}

/// For a thread that works a little and often. The task scheduler, or a rule of the owner in another program, may give Pulse less than a game has:
/// under full load such a thread waited for up to 2.6 s, and the readings over the game stood still.
pub fn hurry() {
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

/// Milliseconds since Windows started.
pub fn ticks() -> i64 {
    unsafe { GetTickCount64() as i64 }
}

/// A moment, counted in ms from 1970: in UTC and on the clock of this PC.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moment {
    pub utc: i64,
    pub local: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Date {
    pub year: i32,
    pub month: u32, // 1..12
    pub day: u32,
    pub weekday: usize, // 0 = Sunday
}

const EPOCH: i64 = 11_644_473_600_000; // 1601 → 1970
const DAY: i64 = 86_400_000;

impl Moment {
    pub fn now() -> Self {
        Self::at(unsafe { filetime_ms(GetSystemTimePreciseAsFileTime()) } - EPOCH)
    }

    pub fn at(utc: i64) -> Self {
        let raw = ((utc + EPOCH) * 10_000) as u64;
        let time = FILETIME { dwLowDateTime: raw as u32, dwHighDateTime: (raw >> 32) as u32 };
        let (mut system, mut there, mut local) = Default::default();
        let known = unsafe {
            FileTimeToSystemTime(&time, &mut system).is_ok()
                && SystemTimeToTzSpecificLocalTime(None, &system, &mut there).is_ok()
                && SystemTimeToFileTime(&there, &mut local).is_ok()
        };
        Self { utc, local: if known { filetime_ms(local) - EPOCH } else { utc } }
    }
}

fn filetime_ms(t: FILETIME) -> i64 {
    (((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) / 10_000) as i64
}

/// The calendar day of `ms` (one of the two clocks of `Moment`, or `utc` moved by an offset).
pub fn date(ms: i64) -> Date {
    // Civil from days, by Howard Hinnant.
    let days = ms.div_euclid(DAY);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Date {
        year: (yoe + era * 400 + (month <= 2) as i64) as i32,
        month,
        day: (doy - (153 * mp + 2) / 5 + 1) as u32,
        weekday: (days + 4).rem_euclid(7) as usize,
    }
}

/// Milliseconds after midnight.
pub fn day_ms(ms: i64) -> i64 {
    ms.rem_euclid(DAY)
}

/// "HH:mm"
pub fn clock(ms: i64) -> String {
    let minutes = day_ms(ms) / 60_000;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_of_a_download() {
        const MB: u64 = 1 << 20;
        assert_eq!(loading_text("X", 0, 0), "Скачиваю X…");
        assert_eq!(loading_text("X", 3 * MB, 0), "Скачиваю X · 3 МБ");
        assert_eq!(loading_text("X", 3 * MB, 18 * MB + 1), "Скачиваю X · 3 из 19 МБ");
    }

    #[test]
    fn the_calendar() {
        let ms = 1_798_016_523_000; // 2026-12-23 09:02:03 UTC
        assert_eq!(date(ms), Date { year: 2026, month: 12, day: 23, weekday: 3 });
        assert_eq!(date(951_782_400_000), Date { year: 2000, month: 2, day: 29, weekday: 2 });
        assert_eq!(date(-1), Date { year: 1969, month: 12, day: 31, weekday: 3 });
        assert_eq!(clock(ms), "09:02");
        let now = Moment::now();
        assert!((now.local - now.utc).abs() <= 14 * 3_600_000 && (Moment::now().utc - now.utc) < 1000);
    }
}
