//! Reads the shared sensor memory on demand: HWiNFO's when it runs, otherwise the one Pulse publishes.
use crate::number::decimal;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{Ordering, compiler_fence};
use windows::Win32::System::Memory::{FILE_MAP_READ, MEM_COMMIT, MEMORY_BASIC_INFORMATION, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, VirtualQuery};
use windows::core::{HSTRING, Owned};

pub(crate) const MAP: &str = r"Global\HWiNFO_SENS_SM2";
const NONE: &str = "—";

/// Names and values in the order the page shows them.
pub(crate) type Fields = Vec<(String, String)>;

/// A new name goes to the end, a known one keeps its place.
pub(crate) fn set(fields: &mut Fields, name: &str, value: String) {
    match fields.iter_mut().find(|f| f.0 == name) {
        Some(field) => field.1 = value,
        None => fields.push((name.into(), value)),
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Module {
    pub slot: String,
    pub r#type: String,
    pub manufacturer: String,
    pub model: String,
    pub capacity: String,
    pub speed: String,
    pub voltage: String,
    pub vdd: String,
    pub vddq: String,
    pub vpp: String,
    pub temperature: String,
    pub power: String,
}

struct Reading {
    device: String,
    label: String,
    value: f64,
    maximum: f64,
}

/// The names are in lower case.
#[derive(Default)]
pub(crate) struct Snapshot(Vec<Reading>);

/// A copy of the memory and whether it stayed the same meanwhile.
fn copy(name: &str) -> Option<(Vec<u8>, bool)> {
    unsafe {
        let map = Owned::new(OpenFileMappingW(FILE_MAP_READ.0, false, &HSTRING::from(name)).ok()?);
        let view = MapViewOfFile(*map, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            return None;
        }
        let mut region = MEMORY_BASIC_INFORMATION::default();
        VirtualQuery(Some(view.Value), &mut region, size_of::<MEMORY_BASIC_INFORMATION>());
        let copied = (region.State == MEM_COMMIT).then(|| {
            // Only what the header says is filled: touching the rest of these tens of megabytes would make them take up RAM.
            let limit = region.RegionSize.min(32 << 20) as i64; // at least a page
            let int = |at: usize| (view.Value.byte_add(at) as *const i32).read_unaligned() as i64;
            let end = |at: usize| int(at) + int(at + 4) * int(at + 8);
            let mut data = vec![0u8; end(20).max(end(32)).clamp(44, limit) as usize];
            // Two halves: the time is not aligned to 8 bytes.
            let time = view.Value.byte_add(12) as *const [u32; 2];
            let before = time.read_volatile();
            compiler_fence(Ordering::SeqCst);
            (view.Value as *const u8).copy_to_nonoverlapping(data.as_mut_ptr(), data.len());
            compiler_fence(Ordering::SeqCst);
            (data, time.read_volatile() == before)
        });
        let _ = UnmapViewOfFile(view);
        copied
    }
}

/// None when the data is old or wrong: another process writes it.
fn parse(data: &[u8], now: i64) -> Option<Snapshot> {
    let int = |at: usize| i32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    let real = |at: usize| f64::from_le_bytes(data[at..at + 8].try_into().unwrap());
    // SM2 v2 packed header. Bound both variable-stride tables before reading their fields.
    if data.len() < 44 || int(0) != 0x53695748 || int(4) != 2 {
        return None;
    }
    let time = i64::from_le_bytes(data[12..20].try_into().unwrap());
    if time < now - 60 || time > now + 5 {
        return None;
    }
    let table = |at: usize, minimum: i32| {
        let (start, stride, count) = (int(at), int(at + 4), int(at + 8));
        let fits = start >= 44 && stride >= minimum && (0..=32768).contains(&count) && start as i64 + stride as i64 * count as i64 <= data.len() as i64;
        fits.then(|| (0..count as usize).map(move |i| start as usize + stride as usize * i))
    };
    let name = |at: usize| -> String {
        data[at..at + 128].iter().take_while(|&&b| b != 0).map(|b| if b.is_ascii() { b.to_ascii_lowercase() as char } else { '?' }).collect()
    };
    let devices: Vec<String> = table(20, 136)?.map(|at| name(at + 8)).collect();
    // SM2 stores current, minimum, maximum and average as consecutive doubles.
    Some(Snapshot(table(32, 308)?.filter_map(|at| {
        let device = devices.get(int(at + 4) as u32 as usize)?.clone();
        Some(Reading { device, label: name(at + 12), value: real(at + 284), maximum: real(at + 300) })
    }).collect()))
}

fn between(value: Option<f64>, limit: f64) -> Option<f64> {
    value.filter(|&v| v > 0.0 && v < limit)
}

fn voltage(value: Option<f64>) -> String {
    between(value, 4.0).map_or(NONE.into(), |v| decimal(v, 3, 3) + " В")
}

fn power(value: Option<f64>) -> String {
    between(value, 2000.0).map_or(NONE.into(), |v| decimal(v, 1, 1) + " Вт")
}

fn clock(value: Option<f64>) -> String {
    between(value, 100_000.0).map_or(NONE.into(), |v| decimal(v, 0, 0) + " МГц")
}

impl Snapshot {
    /// Empty when nobody publishes the readings.
    pub(crate) fn read(name: &str) -> Snapshot {
        let mut copied = copy(name);
        // A sensor refresh crossed the read. Retry once to avoid mixing samples.
        if matches!(copied, Some((_, false))) {
            copied = copy(name);
        }
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64);
        copied.filter(|c| c.1).and_then(|(data, _)| parse(&data, now)).unwrap_or_default()
    }

    fn find(&self, label: &str, device: &str) -> Option<f64> {
        let (label, device) = (label.to_lowercase(), device.to_lowercase());
        self.0.iter().find(|r| r.value.is_finite() && r.value > 0.0 && r.label == label && r.device.contains(&device)).map(|r| r.value)
    }

    pub(crate) fn cpu(&self, fields: &mut Fields, hybrid: bool) {
        // "P-core 0 Clock"
        let peak = |kind: &str| {
            let clocks = self.0.iter().filter(|r| r.device.starts_with("cpu [#0]") && r.label.strip_prefix(kind).and_then(|l| l.strip_suffix(" clock"))
                .is_some_and(|number| !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())));
            clock(clocks.filter_map(|r| between(Some(r.maximum), 100_000.0)).reduce(f64::max))
        };
        if hybrid {
            set(fields, "Макс. частота P-ядер", peak("p-core "));
            set(fields, "Макс. частота E-ядер", peak("e-core "));
        } else {
            set(fields, "Макс. частота ядер", peak("core "));
        }
        set(fields, "Напряжение ядра (Vcore)", voltage(self.find("Vcore", "").or_else(|| self.find("CPU Core Voltage", ""))));
        set(fields, "Потребление", power(self.find("CPU Package Power", "CPU [#0]")));
    }

    pub(crate) fn gpu(&self, fields: &mut Fields, model: &str) {
        set(fields, "Частота ядра", clock(self.find("GPU Clock", model)));
        set(fields, "Частота видеопамяти", clock(self.find("GPU Memory Clock", model)));
        set(fields, "Напряжение ядра", voltage(self.find("GPU Core Voltage", model)));
        set(fields, "Потребление", power(self.find("GPU Power", model)));
    }

    pub(crate) fn memory(&self, m: &mut Module) {
        // One DIMM reading by its HWiNFO label; the device name ends with the slot, e.g. "…Controller0-DIMMA2)".
        let device = format!("{})", m.slot);
        let dimm = |label: &str| if m.slot == NONE { None } else { self.find(label, &device) };
        m.vdd = voltage(dimm("VDD (SWA) Voltage"));
        m.vddq = voltage(dimm("VDDQ (SWB) Voltage"));
        m.vpp = voltage(dimm("VPP (SWC) Voltage"));
        m.temperature = between(dimm("SPD Hub Temperature"), 150.0).map_or(NONE.into(), |t| decimal(t, 0, 1) + " °C");
        m.power = between(dimm("Total Power"), 100.0).map_or(NONE.into(), |w| decimal(w, 0, 2) + " Вт");
    }

    /// Everything HWiNFO shares about the trained memory timings, in the order they are usually quoted.
    pub(crate) fn timings(&self) -> Vec<[String; 2]> {
        let timing = |name: &str| self.find(name, "Memory Timings");
        let count = |name: &str, suffix: &str| timing(name).map_or(NONE.into(), |v| decimal(v, 0, 0) + suffix);
        [
            ("Частота", between(timing("Memory Clock"), 100_000.0)
                .map_or(NONE.into(), |v| format!("{} МГц · {} MT/s", decimal(v, 0, 0), decimal(2.0 * v, 0, 0)))),
            ("Множитель", timing("Memory Clock Ratio").map_or(NONE.into(), |v| format!("×{}", decimal(v, 0, 2)))),
            ("Gear", count("Gear Mode", "")),
            ("CL", count("Tcas", "")), ("tRCD", count("Trcd", "")), ("tRP", count("Trp", "")), ("tRAS", count("Tras", "")),
            ("tRC", count("Trc", "")), ("tRFC", count("Trfc", "")), ("Command Rate", count("Command Rate", "T")),
        ].map(|(name, value)| [name.into(), value]).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The memory as HWiNFO lays it out: 392 bytes a device, 460 a reading.
    fn memory(time: i64, devices: &[&str], readings: &[(i32, &str, f64, f64)]) -> Vec<u8> {
        let table = 48 + devices.len() * 392;
        let mut data = vec![0u8; table + readings.len() * 460];
        let mut put = |at: usize, bytes: &[u8]| data[at..at + bytes.len()].copy_from_slice(bytes);
        for (at, value) in [(0, 0x53695748), (4, 2), (20, 48), (24, 392), (28, devices.len() as i32), (32, table as i32), (36, 460), (40, readings.len() as i32)] {
            put(at, &value.to_le_bytes());
        }
        put(12, &time.to_le_bytes());
        for (i, device) in devices.iter().enumerate() {
            put(48 + i * 392 + 8, device.as_bytes());
        }
        for (i, (device, label, value, maximum)) in readings.iter().enumerate() {
            let at = table + i * 460;
            put(at + 4, &device.to_le_bytes());
            put(at + 12, label.as_bytes());
            put(at + 284, &value.to_le_bytes());
            put(at + 300, &maximum.to_le_bytes());
        }
        data
    }

    #[test]
    fn readings_are_found_by_name() {
        let data = memory(100, &["empty", "CPU [#0]: test"], &[(1, "P-core 0 Clock", 1.0, 5000.0), (1, "P-core 1 Clock", 1.0, 5200.0), (1, "P-core x Clock", 1.0, 9000.0),
            (1, "E-core 8 Clock", 1.0, f64::NAN), (9, "Vcore", 1.0, 1.0), (-1, "Vcore", 1.0, 1.0), (1, "Vcore", f64::NAN, 1.0), (0, "vcore", 1.25, 1.0), (1, "CPU Package Power", 120.5, 1.0)]);
        let mut fields = vec![("Потребление".to_string(), "старое".to_string()), ("Модель".into(), "x".into())];
        parse(&data, 100).unwrap().cpu(&mut fields, true);
        let expected = [("Потребление", decimal(120.5, 1, 1) + " Вт"), ("Модель", "x".into()), ("Макс. частота P-ядер", "5200 МГц".into()),
            ("Макс. частота E-ядер", "—".into()), ("Напряжение ядра (Vcore)", decimal(1.25, 3, 3) + " В")];
        assert_eq!(fields, expected.map(|(name, value)| (name.to_string(), value)));
    }

    #[test]
    fn wrong_memory_is_refused() {
        let good = memory(100, &["CPU"], &[(0, "Vcore", 1.0, 1.0)]);
        assert_eq!(parse(&good, 100).unwrap().0.len(), 1);
        assert!(parse(&good, 160).is_some() && parse(&good, 161).is_none() && parse(&good, 95).is_some() && parse(&good, 94).is_none());
        for length in 0..good.len() {
            assert!(parse(&good[..length], 100).is_none(), "{length}");
        }
        for (at, value) in [(0, 0), (4, 1), (20, 43), (20, -1), (24, 135), (28, -1), (28, 32769), (32, i32::MAX), (36, 307), (36, i32::MAX), (40, -1), (40, 2)] {
            let mut bad = good.clone();
            bad[at..at + 4].copy_from_slice(&i32::to_le_bytes(value));
            assert!(parse(&bad, 100).is_none(), "{at} = {value}");
        }
        assert!(Snapshot::read(r"Local\PulseTest-missing").0.is_empty());
    }
}
