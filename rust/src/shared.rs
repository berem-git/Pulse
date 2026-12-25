//! Types and small helpers that several modules use.
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GetSystemTimePreciseAsFileTime, GetTickCount64};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

pub type Res<T> = Result<T, String>;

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
