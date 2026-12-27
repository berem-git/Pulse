//! Radeon cards through ADL, the library of AMD's driver. Ported from LibreHardwareMonitorLib 0.9.6 (MPL-2.0): AmdGpuGroup, AmdGpu, AtiAdlxx.
//! From Polaris (RX 400 and 500) on. Not yet checked on a real card.
use crate::cards::{library, set};
use crate::shared::Hardware;
use std::ffi::{CStr, c_void};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::Win32::System::Memory::{LPTR, LocalAlloc};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::core::{PCSTR, w};

// Everything that is asked of a card. All of it only reads: what sets something is in radeon_tuning.rs alone.
pub(crate) const FAMILY: &CStr = c"ADL2_GcnAsicInfo_Get";
const MEMORY: &CStr = c"ADL2_Adapter_MemoryInfoX4_Get";
const MEMORY_USED: &CStr = c"ADL2_Adapter_DedicatedVRAMUsage_Get";
pub(crate) const TEMPERATURE: &CStr = c"ADL2_Overdrive5_Temperature_Get";
const FAN: &CStr = c"ADL2_Overdrive5_FanSpeed_Get";
pub(crate) const ACTIVITY: &CStr = c"ADL2_Overdrive5_CurrentActivity_Get";
pub(crate) const POWER: &CStr = c"ADL2_Overdrive6_CurrentPower_Get";
const TEMPERATURES: &CStr = c"ADL2_OverdriveN_Temperature_Get";
const LOGGED: &CStr = c"ADL2_Adapter_PMLog_Support_Get";
pub(crate) const SENSORS: &CStr = c"ADL2_New_QueryPMLogData_Get";

const VEGA: i32 = 141; // the first family whose driver keeps a log
const NAVI_3: i32 = 145; // RX 7000
/// Graphics inside a processor.
pub(crate) const INTEGRATED: [i32; 7] = [142, 144, 146, 148, 149, 150, 151];

/// Words of an ADLAdapterInfo.
const INFO: usize = 393;
/// Words for an answer, more than the largest structure (ADLPMLogDataOutput, 513) has.
pub(crate) const ROOM: usize = 1024;
/// Words of an ADLPMLogData up to its reserve: version, rate, time in two, then 256 pairs of a sensor and its value.
const LOG: usize = 4 + 512;

pub(crate) trait Library {
    /// An ADLAdapterInfo of every adapter: a card has one for each of its outputs.
    fn adapters(&self) -> Vec<Vec<u32>>;
    /// Whether the card has the Overdrive functions and of which version.
    fn overdrive(&self, adapter: i32) -> Option<(bool, i32)>;
    /// `part`: of the functions that take one more number.
    fn ask(&self, function: &CStr, adapter: i32, part: Option<i32>, data: &mut [u32; ROOM]) -> bool;
    /// Has the driver write these sensors down every second: a handle and the address where they will be.
    fn start(&self, adapter: i32, sensors: &[u16]) -> Option<(u32, usize)>;
    fn stop(&self, adapter: i32, log: u32);
}

pub(crate) struct Adl {
    dll: usize, // an HMODULE is not allowed on other threads
    pub context: usize,
}

unsafe extern "C" fn allocate(size: i32) -> *mut c_void {
    unsafe { LocalAlloc(LPTR, size.max(0) as usize) }.map_or(std::ptr::null_mut(), |memory| memory.0)
}

impl Adl {
    pub fn open() -> Option<Self> {
        let mut adl = Self { dll: library(w!("atiadlxx.dll"))?.0 as usize, context: 0 };
        type Create = unsafe extern "C" fn(unsafe extern "C" fn(i32) -> *mut c_void, i32, *mut usize) -> i32;
        const CONNECTED: i32 = 1;
        let mut context = 0;
        let created = unsafe { adl.function::<Create>(c"ADL2_Main_Control_Create")?(allocate, CONNECTED, &mut context) } == 0;
        adl.context = context;
        created.then_some(adl)
    }

    /// # Safety
    /// `F` is the type of this function's pointer.
    pub unsafe fn function<F: Copy>(&self, name: &CStr) -> Option<F> {
        unsafe { GetProcAddress(HMODULE(self.dll as *mut c_void), PCSTR(name.as_ptr().cast())) }.map(|f| unsafe { std::mem::transmute_copy(&f) })
    }
}

impl Drop for Adl {
    fn drop(&mut self) {
        type Destroy = unsafe extern "C" fn(usize) -> i32;
        if self.context != 0 && let Some(destroy) = unsafe { self.function::<Destroy>(c"ADL2_Main_Control_Destroy") } {
            unsafe { destroy(self.context) };
        }
    }
}

impl Library for Adl {
    fn adapters(&self) -> Vec<Vec<u32>> {
        type Count = unsafe extern "C" fn(usize, *mut i32) -> i32;
        type Infos = unsafe extern "C" fn(usize, *mut u32, i32) -> i32;
        let (Some(number), Some(infos)) =
            (unsafe { self.function::<Count>(c"ADL2_Adapter_NumberOfAdapters_Get") }, unsafe { self.function::<Infos>(c"ADL2_Adapter_AdapterInfo_Get") }) else { return vec![] };
        let mut count = 0;
        if unsafe { number(self.context, &mut count) } != 0 || !(1..=1024).contains(&count) {
            return vec![];
        }
        let mut data = vec![0; INFO * count as usize];
        let done = unsafe { infos(self.context, data.as_mut_ptr(), (data.len() * 4) as i32) } == 0;
        if done { data.chunks_exact(INFO).map(<[u32]>::to_vec).collect() } else { vec![] }
    }

    fn overdrive(&self, adapter: i32) -> Option<(bool, i32)> {
        type Caps = unsafe extern "C" fn(usize, i32, *mut i32, *mut i32, *mut i32) -> i32;
        let (mut supported, mut enabled, mut version) = (0, 0, 0);
        let status = unsafe { self.function::<Caps>(c"ADL2_Overdrive_Caps")?(self.context, adapter, &mut supported, &mut enabled, &mut version) };
        (status == 0).then_some((supported == 1, version))
    }

    fn ask(&self, function: &CStr, adapter: i32, part: Option<i32>, data: &mut [u32; ROOM]) -> bool {
        type Fill = unsafe extern "C" fn(usize, i32, *mut u32) -> i32;
        type FillPart = unsafe extern "C" fn(usize, i32, i32, *mut u32) -> i32;
        // Some of the structures hold 64-bit fields.
        #[repr(C, align(8))]
        struct Aligned([u32; ROOM]);
        let mut answer = Aligned(*data);
        let pointer = answer.0.as_mut_ptr();
        let status = match part {
            Some(part) => unsafe { self.function::<FillPart>(function) }.map(|f| unsafe { f(self.context, adapter, part, pointer) }),
            None => unsafe { self.function::<Fill>(function) }.map(|f| unsafe { f(self.context, adapter, pointer) }),
        };
        *data = answer.0;
        status == Some(0)
    }

    fn start(&self, adapter: i32, sensors: &[u16]) -> Option<(u32, usize)> {
        type Create = unsafe extern "C" fn(usize, i32, *mut u32) -> i32;
        type Start = unsafe extern "C" fn(usize, i32, *mut u32, *mut u64, u32) -> i32;
        const EVERY_MS: u32 = 1000;
        let start = unsafe { self.function::<Start>(c"ADL2_Adapter_PMLog_Start") }?;
        let mut log = 0;
        if unsafe { self.function::<Create>(c"ADL2_Device_PMLog_Device_Create")?(self.context, adapter, &mut log) } != 0 {
            return None;
        }
        // ADLPMLogStartInput: 256 sensors of 16 bits, the rate, a reserve.
        let (mut input, mut output) = ([0u32; 144], [0u64; 16]);
        for (i, &sensor) in sensors.iter().take(255).enumerate() {
            input[i / 2] |= (sensor as u32) << (i % 2 * 16);
        }
        input[128] = EVERY_MS;
        if unsafe { start(self.context, adapter, input.as_mut_ptr(), output.as_mut_ptr(), log) } != 0 || output[0] == 0 {
            self.stop(adapter, log);
            return None;
        }
        Some((log, output[0] as usize))
    }

    fn stop(&self, adapter: i32, log: u32) {
        type Stop = unsafe extern "C" fn(usize, i32, u32) -> i32;
        type Destroy = unsafe extern "C" fn(usize, u32) -> i32;
        unsafe {
            self.function::<Stop>(c"ADL2_Adapter_PMLog_Stop").map(|f| f(self.context, adapter, log));
            self.function::<Destroy>(c"ADL2_Device_PMLog_Device_Destroy").map(|f| f(self.context, log));
        }
    }
}

/// What the driver last wrote at this address. A copy made by Windows: after a reset of the driver the address may be gone.
fn logged(address: usize) -> Option<[u32; LOG]> {
    let mut data = [0u32; LOG];
    unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const c_void, data.as_mut_ptr().cast(), size_of_val(&data), None) }.ok()?;
    // The time is a FILETIME of an unknown time zone; anything else is not a log yet.
    const TWO_DAYS: i64 = 48 * 3600;
    let written = ((data[3] as u64) << 32 | data[2] as u64) as i64 / 10_000_000 - 11_644_473_600;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64);
    ((now - written).abs() < TWO_DAYS).then_some(data)
}

struct Card {
    adapter: i32,
    place: [u32; 2], // bus and device
    family: i32,
    memory: f32, // MB
    log: Option<(u32, usize)>,
    id: String, // "/gpu-amd/0"
    hardware: Hardware,
}

/// Its hardware ID with the card in it.
pub(crate) fn hardware_id(info: &[u32]) -> String {
    text(info, 2).to_ascii_uppercase()
}

fn text(info: &[u32], word: usize) -> String {
    let bytes: Vec<u8> = info[word..word + 64].iter().flat_map(|v| v.to_le_bytes()).take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// Index of the adapter, its place on the PCI bus and its name. None: not of AMD.
pub(crate) fn adapter(info: &[u32]) -> Option<(i32, [u32; 2], String)> {
    let name = text(info, 70);
    hardware_id(info).contains("PCI_VEN_1002").then(|| (info[1] as i32, [info[66], info[67]], if name.is_empty() { "AMD Radeon".into() } else { name }))
}

impl Card {
    fn open(library: &impl Library, (adapter, place, name): (i32, [u32; 2], String)) -> Self {
        let ask = |function| {
            let mut data = [0; ROOM];
            library.ask(function, adapter, None, &mut data).then_some(data)
        };
        let family = ask(FAMILY).map_or(0, |info| info[3] as i32);
        let memory = ask(MEMORY).map_or(0.0, |info| (((info[1] as u64) << 32 | info[0] as u64) >> 20) as f32);
        let sensors: Vec<u16> = ask(LOGGED).filter(|_| family >= VEGA).map_or(vec![], |list| {
            list[..128].iter().flat_map(|v| [*v as u16, (v >> 16) as u16]).take_while(|&sensor| sensor != 0).collect()
        });
        let log = if sensors.is_empty() { None } else { library.start(adapter, &sensors) };
        Self { adapter, place, family, memory, log, id: format!("/gpu-amd/{adapter}"), hardware: Hardware { kind: "GpuAmd", name, ..Default::default() } }
    }

    fn read(&mut self, library: &impl Library) {
        let (h, id, adapter) = (&mut self.hardware, self.id.as_str(), self.adapter);
        h.sensors.clear();
        let ask = |function, part, first: &[u32]| {
            let mut data = [0; ROOM];
            data[..first.len()].copy_from_slice(first);
            library.ask(function, adapter, part, &mut data).then_some(data)
        };
        let mut add = |kind, name, index, value: f32| set(h, id, kind, name, index, value);

        // The first word of a structure is its size in bytes.
        let overdrive = library.overdrive(adapter).filter(|o| o.0).map(|o| o.1);
        if let Some(version) = overdrive {
            if let Some(data) = ask(TEMPERATURE, Some(0), &[8]) {
                add("Temperature", "GPU Core", 0, data[1] as i32 as f32 / 1000.0);
            }
            const RPM: u32 = 2;
            if let Some(data) = ask(FAN, Some(0), &[16, RPM]) {
                add("Fan", "GPU Fan", 0, data[2] as i32 as f32);
            }
            if let Some(data) = ask(ACTIVITY, None, &[40]) {
                let [core, memory, millivolts, load] = [1, 2, 3, 4].map(|i| data[i] as i32 as f32);
                for (kind, name, index, value) in [("Clock", "GPU Core", 0, core / 100.0), ("Clock", "GPU Memory", 2, memory / 100.0), ("Voltage", "GPU Core Voltage", 0, millivolts / 1000.0)] {
                    if value > 0.0 {
                        add(kind, name, index, value);
                    }
                }
                add("Load", "GPU Core", 0, load.min(100.0));
            }
            if version >= 6 && let Some(data) = ask(POWER, Some(0), &[]) {
                add("Power", "GPU Package", 3, (data[0] >> 8) as f32);
            }
            if version >= 7 {
                // The first in 1/1000 °C. A card without the sensor may answer 0 or 54000 °C.
                for (part, name, index, scale) in [(1, "GPU Core", 0, 1000.0), (2, "GPU Memory Junction", 1, 1.0), (7, "GPU Hot Spot", 7, 1.0)] {
                    if let Some(value) = ask(TEMPERATURES, Some(part), &[]).map(|data| data[0] as i32 as f32 / scale).filter(|v| (0.1..=256.0).contains(v)) {
                        add("Temperature", name, index, value);
                    }
                }
            }
        }

        // Vega 20 and newer. What the log has is preferred.
        if overdrive.is_none_or(|version| version >= 8) {
            let log = self.log.and_then(|log| logged(log.1));
            let all = ask(SENSORS, None, &[513 * 4]);
            let value = |sensor: usize| {
                let written = log.as_ref().and_then(|log| log[4..].chunks_exact(2).take_while(|pair| pair[0] != 0).find(|pair| pair[0] == sensor as u32).map(|pair| pair[1]));
                written.or_else(|| all.as_ref().filter(|all| all[1 + sensor * 2] != 0).map(|all| all[2 + sensor * 2])).map(|v| v as i32 as f32)
            };
            // Numbers of ADLPMLogSensors.
            for (sensor, kind, name, index, scale) in [(1, "Clock", "GPU Core", 0, 1.0), (2, "Clock", "GPU Memory", 2, 1.0), (14, "Fan", "GPU Fan", 0, 1.0),
                (19, "Load", "GPU Core", 0, 1.0), (21, "Voltage", "GPU Core Voltage", 0, 1000.0)] {
                if let Some(value) = value(sensor) {
                    add(kind, name, index, value / scale);
                }
            }
            for (sensor, name, index) in [(8, "GPU Core", 0), (9, "GPU Memory Junction", 1), (27, "GPU Hot Spot", 7)] {
                if let Some(value) = value(sensor).filter(|v| (0.1..=256.0).contains(v)) {
                    add("Temperature", name, index, value);
                }
            }
            // From RX 7000 on the whole card is measured, before that only its chip.
            let (chip, board) = (value(23), value(73));
            if let Some(watts) = if self.family >= NAVI_3 { board.or(chip) } else { chip.or(board) } {
                add("Power", "GPU Package", 3, watts);
            }
        }

        if let Some(data) = ask(MEMORY_USED, None, &[]) {
            let used = data[0] as i32 as f32;
            add("SmallData", "GPU Memory Used", 0, used);
            if self.memory > 0.0 {
                add("Load", "GPU Memory", 1, used / self.memory * 100.0);
            }
        }
    }
}

struct Radeons<L: Library> {
    library: L,
    cards: Vec<Card>,
}

impl<L: Library> Radeons<L> {
    fn find(library: L) -> Self {
        let mut found = Self { library, cards: vec![] };
        for (adapter, place, name) in found.library.adapters().iter().filter_map(|info| adapter(info)) {
            let same = found.cards.iter().position(|card| card.place == place);
            if same.is_some_and(|i| found.cards[i].log.is_some()) {
                continue;
            }
            // Not every adapter of a card answers: the one that says most is taken.
            let mut card = Card::open(&found.library, (adapter, place, name));
            card.read(&found.library);
            match same {
                None => found.cards.push(card),
                Some(i) if card.log.is_some() || card.hardware.sensors.len() > found.cards[i].hardware.sensors.len() => found.cards[i] = card,
                _ => {}
            }
        }
        found.cards.sort_by_key(|card| INTEGRATED.contains(&card.family));
        found
    }

    /// False when a card did not answer at all.
    fn read(&mut self, list: &mut Vec<Hardware>) -> bool {
        for card in &mut self.cards {
            card.read(&self.library);
            list.push(card.hardware.clone());
        }
        !self.cards.is_empty() && self.cards.iter().all(|card| !card.hardware.sensors.is_empty())
    }
}

impl<L: Library> Drop for Radeons<L> {
    fn drop(&mut self) {
        for card in &self.cards {
            if let Some((log, _)) = card.log {
                self.library.stop(card.adapter, log);
            }
        }
    }
}

pub(crate) struct Radeon {
    cards: Radeons<Adl>,
    pub answers: bool, // in the last read
}

impl Radeon {
    /// None: no driver of AMD.
    pub fn open() -> Option<Self> {
        Some(Self { cards: Radeons::find(Adl::open()?), answers: true })
    }

    pub fn read(&mut self, list: &mut Vec<Hardware>) {
        self.answers = self.cards.read(list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        infos: Vec<Vec<u32>>,
        overdrive: i32,
        answers: Vec<(i32, &'static CStr, Option<i32>, Vec<u32>)>, // adapter, function, part
        log: Vec<u32>,
        running: RefCell<Vec<i32>>,
    }

    impl Library for &Fake {
        fn adapters(&self) -> Vec<Vec<u32>> {
            self.infos.clone()
        }
        fn overdrive(&self, _: i32) -> Option<(bool, i32)> {
            (self.overdrive > 0).then_some((true, self.overdrive))
        }
        fn ask(&self, function: &CStr, adapter: i32, part: Option<i32>, data: &mut [u32; ROOM]) -> bool {
            assert!(function.to_str().unwrap().ends_with("_Get"));
            let Some(answer) = self.answers.iter().find(|a| (a.0, a.1, a.2) == (adapter, function, part)) else { return false };
            data[..answer.3.len()].copy_from_slice(&answer.3);
            true
        }
        fn start(&self, adapter: i32, sensors: &[u16]) -> Option<(u32, usize)> {
            assert_eq!(sensors, [1, 8, 73]);
            self.running.borrow_mut().push(adapter);
            Some((7, self.log.as_ptr() as usize))
        }
        fn stop(&self, adapter: i32, log: u32) {
            assert_eq!(log, 7);
            self.running.borrow_mut().retain(|&a| a != adapter);
        }
    }

    fn info(index: u32, bus: u32, vendor: &str, name: &str) -> Vec<u32> {
        let mut bytes = vec![0; INFO * 4];
        bytes[4..8].copy_from_slice(&index.to_le_bytes());
        bytes[264..268].copy_from_slice(&bus.to_le_bytes());
        for (at, text) in [(8, format!("PCI_VEN_{vendor}&DEV_1")), (280, name.to_string())] {
            bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
        }
        bytes.chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect()
    }

    fn values(h: &Hardware) -> Vec<(&str, &str, f32)> {
        h.sensors.iter().map(|s| (s.kind, s.name.as_str(), s.value.unwrap())).collect()
    }

    #[test]
    fn an_rx_580_is_read() {
        let fake = Fake { overdrive: 7, infos: vec![info(3, 1, "1002", "Radeon RX 580 Series "), info(4, 1, "1002", "Radeon RX 580 Series"), info(5, 2, "10DE", "GeForce")],
            answers: vec![(4, FAMILY, None, vec![36, 144, 32, 130]), (4, MEMORY, None, vec![0, 2]), (4, MEMORY_USED, None, vec![2048]), (4, TEMPERATURE, Some(0), vec![8, 61000]),
                (4, FAN, Some(0), vec![16, 2, 1450]), (4, ACTIVITY, None, vec![40, 136_600, 200_000, 1150, 99]), (4, POWER, Some(0), vec![145 << 8]),
                (4, TEMPERATURES, Some(1), vec![62000]), (4, TEMPERATURES, Some(2), vec![0]), (4, TEMPERATURES, Some(7), vec![54000])], ..Default::default() };
        let (mut cards, mut list) = (Radeons::find(&fake), vec![]);
        assert!(cards.read(&mut list));
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].kind, list[0].name.as_str(), list[0].sensors[0].id.as_str()), ("GpuAmd", "Radeon RX 580 Series", "/gpu-amd/4/temperature/0"));
        assert_eq!(values(&list[0]), [("Temperature", "GPU Core", 62.0), ("Fan", "GPU Fan", 1450.0), ("Clock", "GPU Core", 1366.0), ("Clock", "GPU Memory", 2000.0),
            ("Voltage", "GPU Core Voltage", 1.15), ("Load", "GPU Core", 99.0), ("Power", "GPU Package", 145.0), ("SmallData", "GPU Memory Used", 2048.0), ("Load", "GPU Memory", 25.0)]);
    }

    #[test]
    fn new_cards_are_read_from_the_log() {
        let time = (SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 11_644_473_600) * 10_000_000;
        let mut log = vec![0; LOG];
        log[..10].copy_from_slice(&[1, 1000, time as u32, (time >> 32) as u32, 1, 2970, 8, 54, 73, 304]);
        let mut all = vec![0; 513];
        for (sensor, value) in [(1, 1), (9, 88), (14, 1200), (19, 97), (21, 1050), (23, 250), (27, 76)] {
            (all[1 + sensor * 2], all[2 + sensor * 2]) = (1, value);
        }
        // The graphics of the processor come first in the driver, a second output of the card is not opened.
        let mut fake = Fake { overdrive: 8, infos: vec![info(0, 9, "1002", "AMD Radeon(TM) Graphics"), info(1, 3, "1002", "AMD Radeon RX 9070 XT"), info(2, 3, "1002", "AMD Radeon RX 9070 XT")],
            answers: vec![(0, FAMILY, None, vec![0, 0, 0, 149]), (0, MEMORY_USED, None, vec![100]), (1, FAMILY, None, vec![0, 0, 0, 152]),
                (1, LOGGED, None, vec![8 << 16 | 1, 73]), (1, SENSORS, None, all)], log, ..Default::default() };
        let expected = [("Clock", "GPU Core", 2970.0), ("Fan", "GPU Fan", 1200.0), ("Load", "GPU Core", 97.0), ("Voltage", "GPU Core Voltage", 1.05), ("Temperature", "GPU Core", 54.0),
            ("Temperature", "GPU Memory Junction", 88.0), ("Temperature", "GPU Hot Spot", 76.0), ("Power", "GPU Package", 304.0)];
        let (mut cards, mut list) = (Radeons::find(&fake), vec![]);
        assert!(cards.read(&mut list));
        assert_eq!(list.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["AMD Radeon RX 9070 XT", "AMD Radeon(TM) Graphics"]);
        assert_eq!(values(&list[0]), expected);
        assert_eq!(*fake.running.borrow(), [1]);
        drop(cards);
        assert!(fake.running.borrow().is_empty());

        // Nothing written yet: the other function has the chip's power and no temperature.
        fake.log[2..4].fill(0);
        list.clear();
        Radeons::find(&fake).read(&mut list);
        assert_eq!((values(&list[0])[0], *values(&list[0]).last().unwrap()), (("Clock", "GPU Core", 1.0), ("Power", "GPU Package", 250.0)));
        assert!(logged(16).is_none(), "an address that is gone");
    }

    #[test]
    fn without_a_card_there_is_nothing() {
        let fake = Fake::default();
        let mut list = vec![];
        assert!(!Radeons::find(&fake).read(&mut list) && list.is_empty());
    }
}
