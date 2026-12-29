//! The graphics card and the memory modules, only for «Мониторинг». Kinds, names, indexes and rules are those of
//! LibreHardwareMonitorLib 0.9.6 and RAMSPDToolkit-NDD 1.4.2 (both MPL-2.0), from which this is ported; readings nobody shows are left out.
//! NVIDIA cards and DDR5 modules: finding DDR4 needs writes to the bus. The cards of AMD are in radeon.rs.
use crate::pawnio::{self, Driver, MailboxLock, Module};
use crate::radeon::Radeon;
use crate::shared::{Hardware, Sensor};
use serde_json::{Value, json};
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::core::{PCSTR, PCWSTR, s, w};

#[derive(Default)]
pub struct Cards {
    nvidia: Option<Nvidia>, // None: no driver
    opened: Option<Instant>, // the last attempt
    radeon: Option<Radeon>,
    radeon_opened: Option<Instant>,
    memory: Option<Memory>,
}

impl Cards {
    /// Opens nothing yet: each part is opened by its first `read`.
    pub fn new() -> Self {
        Self::default()
    }

    /// `dimms` false: the modules keep their last temperatures (the SMBus is slow).
    pub fn read(&mut self, gpu: bool, memory: bool, dimms: bool) -> Vec<Hardware> {
        const RETRY: Duration = Duration::from_secs(60);
        let mut list = vec![];
        if gpu {
            // At logon the driver may not be ready; its reset, its update or another monitor make the handles invalid.
            if self.nvidia.as_ref().is_none_or(|n| !n.answers) && self.opened.is_none_or(|at| at.elapsed() >= RETRY) {
                self.nvidia = None; // NVML has to be shut down before it starts anew
                (self.nvidia, self.opened) = (Nvidia::open(), Some(Instant::now()));
            }
            if let Some(nvidia) = &mut self.nvidia {
                nvidia.read(&mut list);
            }
            if self.radeon.as_ref().is_none_or(|r| !r.answers) && self.radeon_opened.is_none_or(|at| at.elapsed() >= RETRY) {
                self.radeon = None; // its log has to be stopped before it starts anew
                (self.radeon, self.radeon_opened) = (Radeon::open(), Some(Instant::now()));
            }
            if let Some(radeon) = &mut self.radeon {
                radeon.read(&mut list);
            }
        }
        if memory {
            self.memory.get_or_insert_default().read(dimms, &mut list);
        }
        list
    }
}

/// The sensor appears with its first value and keeps the last one when a read fails, as in the library.
pub(crate) fn set(h: &mut Hardware, id: &str, kind: &'static str, name: &str, index: i32, value: f32) {
    let at = h.sensors.iter().position(|s| s.kind == kind && s.index == index).unwrap_or_else(|| {
        let id = format!("{id}/{}/{index}", kind.to_ascii_lowercase());
        h.sensors.push(Sensor { kind, name: name.into(), index, id, value: None });
        h.sensors.len() - 1
    });
    h.sensors[at].value = Some(value);
}

// ---------- NVIDIA: NvAPI and NVML, both from System32 ----------

/// Loaded until the process ends: the driver has threads of its own in there.
pub(crate) fn library(name: PCWSTR) -> Option<HMODULE> {
    unsafe { LoadLibraryExW(name, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()
}

type Query = unsafe extern "C" fn(u32) -> *const c_void;
type Initialize = unsafe extern "C" fn() -> i32;
type Cards64 = unsafe extern "C" fn(*mut [usize; 64], *mut u32) -> i32;
type Display = unsafe extern "C" fn(i32, *mut usize) -> i32;
type DisplayCards = unsafe extern "C" fn(usize, *mut [usize; 64], *mut u32) -> i32;
type Fill = unsafe extern "C" fn(usize, *mut u32) -> i32;
type FillTarget = unsafe extern "C" fn(usize, i32, *mut u32) -> i32;

// Every function of NvAPI that is called here. All of them only read: what sets something is in geforce.rs, never add it here.
const INITIALIZE: u32 = 0x0150_E828;
const ENUM_CARDS: u32 = 0xE5AC_921F;
const ENUM_DISPLAYS: u32 = 0x9ABD_D40D;
const CARDS_OF_DISPLAY: u32 = 0x34EF_9506;
const FULL_NAME: u32 = 0xCEEE_8E9F;
const BUS_ID: u32 = 0x1BE0_B8E5;
const THERMAL_SETTINGS: u32 = 0xE364_0A56;
const THERMAL_SENSORS: u32 = 0x65FE_3AAD;
const CLOCKS: u32 = 0xDCB6_16C3;
const FAN_COOLERS: u32 = 0x35AE_D5E8;
const TACHOMETER: u32 = 0x5F60_8315;
const PSTATES: u32 = 0x60DE_D2ED;
const USAGES: u32 = 0x189A_1FDF;
const VOLTAGE_RAILS: u32 = 0x465F_9BCF;
const MEMORY_INFO: u32 = 0x774A_A982;

/// Some of the structures hold 64-bit fields.
#[repr(C, align(8))]
pub(crate) struct Block<const N: usize>(pub [u32; N]);

pub(crate) struct NvApi(Query);

impl NvApi {
    pub(crate) fn open() -> Option<Self> {
        let query = unsafe { GetProcAddress(library(w!("nvapi64.dll"))?, s!("nvapi_QueryInterface")) }?;
        let api = Self(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(query) });
        let initialize = unsafe { api.function::<Initialize>(INITIALIZE) }?;
        (unsafe { initialize() } == 0).then_some(api)
    }

    /// # Safety
    /// `F` is the type of the function pointer with this number.
    unsafe fn function<F: Copy>(&self, id: u32) -> Option<F> {
        let pointer = unsafe { (self.0)(id) };
        (!pointer.is_null()).then(|| unsafe { std::mem::transmute_copy(&pointer) })
    }

    /// Handles of the cards, each with its first display (0 when it has none).
    pub(crate) fn cards(&self) -> Vec<(usize, usize)> {
        let (mut cards, mut count) = ([0; 64], 0);
        if unsafe { self.function::<Cards64>(ENUM_CARDS) }.is_none_or(|f| unsafe { f(&mut cards, &mut count) } != 0) {
            return vec![];
        }
        let mut found: Vec<_> = cards.iter().take(count as usize).map(|&card| (card, 0)).collect();
        let (Some(display), Some(of_display)) =
            (unsafe { self.function::<Display>(ENUM_DISPLAYS) }, unsafe { self.function::<DisplayCards>(CARDS_OF_DISPLAY) }) else { return found };
        for i in 0.. {
            let mut handle = 0;
            if unsafe { display(i, &mut handle) } != 0 {
                break;
            }
            let (mut cards, mut count) = ([0; 64], 0);
            if unsafe { of_display(handle, &mut cards, &mut count) } != 0 {
                continue;
            }
            for card in cards.iter().take(count as usize) {
                if let Some(entry) = found.iter_mut().find(|f| f.0 == *card && f.1 == 0) {
                    entry.1 = handle;
                }
            }
        }
        found
    }

    /// Fills a structure of `N` words: its first word is the size and the version (a wrong one is refused), `second` goes into the next.
    pub(crate) fn ask<const N: usize>(&self, id: u32, handle: usize, version: u32, second: u32) -> Option<[u32; N]> {
        let mut data = Block([0; N]);
        data.0[0] = size_of::<[u32; N]>() as u32 | version << 16;
        if N > 1 {
            data.0[1] = second;
        }
        let pointer = data.0.as_mut_ptr();
        let status = if id == THERMAL_SETTINGS {
            const ALL_TARGETS: i32 = 15;
            unsafe { self.function::<FillTarget>(id)?(handle, ALL_TARGETS, pointer) }
        } else {
            unsafe { self.function::<Fill>(id)?(handle, pointer) }
        };
        (status == 0).then_some(data.0)
    }

    /// The same with a structure of the caller. Returns the status, 0 is success.
    pub(crate) fn fill<const N: usize>(&self, id: u32, handle: usize, data: &mut Block<N>) -> i32 {
        const NO_FUNCTION: i32 = -3;
        unsafe { self.function::<Fill>(id) }.map_or(NO_FUNCTION, |f| unsafe { f(handle, data.0.as_mut_ptr()) })
    }

    pub(crate) fn bus(&self, card: usize) -> Option<u32> {
        self.ask::<1>(BUS_ID, card, 0, 0).map(|bus| bus[0])
    }

    pub(crate) fn name(&self, card: usize) -> String {
        const ROOM: usize = 64; // NvAPI_ShortString
        let text = self.ask::<{ ROOM / 4 }>(FULL_NAME, card, 0, 0).unwrap_or([0; ROOM / 4]);
        let bytes: Vec<u8> = text.iter().flat_map(|v| v.to_le_bytes()).chain([0]).collect();
        let name = CStr::from_bytes_until_nul(&bytes).map(|n| n.to_string_lossy()).unwrap_or_default();
        full_name(name.trim())
    }
}

fn full_name(name: &str) -> String {
    match name {
        "" => "NVIDIA".into(),
        _ if starts_with(name, "NVIDIA") => name.into(),
        _ => format!("NVIDIA {name}"),
    }
}

fn starts_with(text: &str, start: &str) -> bool {
    text.get(..start.len()).is_some_and(|t| t.eq_ignore_ascii_case(start))
}

type NvmlHandleByBus = unsafe extern "C" fn(*const c_char, *mut usize) -> i32;
type NvmlHandleByIndex = unsafe extern "C" fn(u32, *mut usize) -> i32;
type NvmlPower = unsafe extern "C" fn(usize, *mut u32) -> i32;

/// The library of nvidia-smi, only for the power draw.
struct Nvml {
    by_bus: NvmlHandleByBus,
    by_index: NvmlHandleByIndex,
    power: NvmlPower,
    shutdown: Initialize,
}

impl Nvml {
    fn open() -> Option<Self> {
        let dll = library(w!("nvml.dll"))?;
        /// # Safety
        /// `F` is the type of this function's pointer.
        unsafe fn function<F: Copy>(dll: HMODULE, name: PCSTR) -> Option<F> {
            unsafe { GetProcAddress(dll, name) }.map(|f| unsafe { std::mem::transmute_copy(&f) })
        }
        let (initialize, nvml) = unsafe {
            (function::<Initialize>(dll, s!("nvmlInit_v2"))?, Self {
                by_bus: function(dll, s!("nvmlDeviceGetHandleByPciBusId_v2"))?,
                by_index: function(dll, s!("nvmlDeviceGetHandleByIndex_v2"))?,
                power: function(dll, s!("nvmlDeviceGetPowerUsage"))?,
                shutdown: function(dll, s!("nvmlShutdown"))?,
            })
        };
        if unsafe { initialize() } != 0 {
            std::mem::forget(nvml); // nothing to shut down
            return None;
        }
        Some(nvml)
    }

    fn device(&self, bus: Option<u32>, index: u32) -> Option<usize> {
        let mut device = 0;
        let found = bus.and_then(|bus| CString::new(format!("0000:{bus:02X}:00.0")).ok())
            .is_some_and(|bus| unsafe { (self.by_bus)(bus.as_ptr(), &mut device) } == 0);
        (found || unsafe { (self.by_index)(index, &mut device) } == 0).then_some(device)
    }

    fn milliwatts(&self, device: usize) -> Option<u32> {
        let mut power = 0;
        (unsafe { (self.power)(device, &mut power) } == 0).then_some(power)
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe { (self.shutdown)() };
    }
}

struct Nvidia {
    api: NvApi,
    nvml: Option<Nvml>,
    cards: Vec<Card>,
    answers: bool, // to everything in the last read
}

struct Card {
    handle: usize,
    display: usize,
    device: Option<usize>, // of NVML
    thermal_mask: u32,     // the channels THERMAL_SENSORS knows, 0 = none
    clock_version: u32,
    id: String, // "/gpu-nvidia/0"
    hardware: Hardware,
}

impl Nvidia {
    fn open() -> Option<Self> {
        let api = NvApi::open()?;
        let handles = api.cards();
        let nvml = if handles.is_empty() { None } else { Nvml::open() };
        let cards = handles.into_iter().enumerate().map(|(i, (handle, display))| Card {
            handle,
            display,
            device: nvml.as_ref().and_then(|n| n.device(api.bus(handle), i as u32)),
            thermal_mask: thermal_mask(|mask| api.ask::<42>(THERMAL_SENSORS, handle, 2, mask).is_some()),
            clock_version: (1..=3).find(|&v| api.ask::<66>(CLOCKS, handle, v, 0).is_some()).unwrap_or(3),
            id: format!("/gpu-nvidia/{i}"),
            hardware: Hardware { kind: "GpuNvidia", name: api.name(handle), ..Default::default() },
        }).collect();
        Some(Self { api, nvml, cards, answers: true })
    }

    fn read(&mut self, list: &mut Vec<Hardware>) {
        self.answers = !self.cards.is_empty();
        for card in &mut self.cards {
            self.answers &= card.read(&self.api);
            if let (Some(nvml), Some(device)) = (&self.nvml, card.device) {
                match nvml.milliwatts(device) {
                    Some(power) => set(&mut card.hardware, &card.id, "Power", "GPU Package", 0, power as f32 / 1000.0),
                    None => self.answers = false,
                }
            }
            list.push(card.hardware.clone());
        }
    }
}

/// All channels from the first one that are accepted alone.
fn thermal_mask(accepted: impl Fn(u32) -> bool) -> u32 {
    (0..32).map(|bit| 1 << bit).take_while(|&mask| accepted(mask)).fold(0, |all, mask| all | mask)
}

/// Where THERMAL_SENSORS keeps the core, the hot spot and the memory junction. RTX 50 has no hot spot here: monitor.rs takes it from the registers.
fn thermal_channels(name: &str) -> [Option<usize>; 3] {
    if starts_with(name, "NVIDIA GeForce RTX 50") {
        [Some(1), None, Some(2)]
    } else if starts_with(name, "NVIDIA GeForce RTX 40") {
        [None, Some(1), Some(7)]
    } else {
        [None, Some(1), Some(9)]
    }
}

impl Card {
    /// False when the card did not answer what every card does.
    fn read(&mut self, api: &NvApi) -> bool {
        let (h, id, handle) = (&mut self.hardware, self.id.as_str(), self.handle);

        // NV_GPU_THERMAL_SETTINGS: count, then controller, minimum, maximum, current, target (1 = the chip) of each.
        let settings = api.ask::<17>(THERMAL_SETTINGS, handle, 2, 3);
        if let Some(settings) = settings {
            for (i, sensor) in settings[2..].chunks_exact(5).take(settings[1] as usize).enumerate().filter(|s| s.1[4] == 1) {
                set(h, id, "Temperature", "GPU Core", i as i32, sensor[3] as f32);
            }
        }
        if self.thermal_mask != 0 && let Some(raw) = api.ask::<42>(THERMAL_SENSORS, handle, 2, self.thermal_mask) {
            let [core, hot_spot, junction] = thermal_channels(&h.name).map(|channel| channel.map(|c| raw[10 + c] as i32 as f32 / 256.0));
            if let Some(value) = core {
                set(h, id, "Temperature", "GPU Core", 0, value);
            }
            // The library counts these after the sensors of the settings, of which there is one.
            for (name, index, value) in [("GPU Hot Spot", 2, hot_spot), ("GPU Memory Junction", 3, junction)] {
                if let Some(value) = value.filter(|&v| v != 0.0 || h.sensors.iter().any(|s| s.name == name)) {
                    set(h, id, "Temperature", name, index, value);
                }
            }
        }

        // For each clock: a flag that it is there, kHz.
        let clocks = api.ask::<66>(CLOCKS, handle, self.clock_version, 0);
        if let Some(clocks) = clocks {
            for (name, clock) in [("GPU Core", 0), ("GPU Memory", 4)] {
                if clocks[2 + clock * 2] & 1 != 0 {
                    set(h, id, "Clock", name, clock as i32, clocks[3 + clock * 2] as f32 / 1000.0);
                }
            }
        }

        // From word 10, 13 for each fan: its number, rpm.
        if let Some(fans) = api.ask::<426>(FAN_COOLERS, handle, 1, 0).filter(|fans| fans[1] > 0) {
            for (i, fan) in fans[10..].chunks_exact(13).take(fans[1] as usize).enumerate() {
                let name = if fans[1] > 1 { format!("GPU Fan {}", i + 1) } else { "GPU Fan".into() };
                set(h, id, "Fan", &name, fan[0] as i32, fan[1] as f32);
            }
        } else if !h.sensors.iter().any(|s| s.kind == "Fan" && s.name != "GPU") && let Some([rpm]) = api.ask::<1>(TACHOMETER, handle, 0, 0) {
            set(h, id, "Fan", "GPU", 1, rpm as i32 as f32); // cards before the fan list
        }

        // For each engine, the core is the first: a flag that it is there, %. The second call is for cards before the first one.
        let load = api.ask::<18>(PSTATES, handle, 1, 0).map(|p| (p[2], p[3])).or_else(|| api.ask::<34>(USAGES, handle, 1, 0).map(|u| (u[2], u[3])));
        if let Some((_, percent)) = load.filter(|l| l.0 != 0) {
            set(h, id, "Load", "GPU Core", 0, percent as i32 as f32);
        }

        if let Some(rails) = api.ask::<19>(VOLTAGE_RAILS, handle, 1, 0) {
            let microvolts = (rails[11] as u64) << 32 | rails[10] as u64;
            set(h, id, "Voltage", "GPU Core Voltage", 0, microvolts as f32 / 1e6);
        }

        // In KB: 1 is all of the dedicated memory, 5 what is free of it now.
        let memory = api.ask::<6>(MEMORY_INFO, self.display, 2, 0);
        if let Some(memory) = memory.filter(|m| m[1] > 0) {
            let (total, used) = (memory[1], memory[1].wrapping_sub(memory[5]));
            set(h, id, "SmallData", "GPU Memory Used", 1, (used / 1024) as f32);
            set(h, id, "Load", "GPU Memory", 3, used as f32 / total as f32 * 100.0);
        }
        settings.is_some() && clocks.is_some() && memory.is_some()
    }
}

// ---------- memory modules ----------

// Registers of the DDR5 SPD hub (JESD300-5). Commands from 0x80 on are its flash memory.
const DEVICE_TYPE: u8 = 0x00; // 0x51, 0x18 in the next one
const CAPABILITY: u8 = 0x05; // bit 1: has a thermometer
const PAGE: u8 = 0x0B;
const THERMOMETER_OFF: u8 = 0x1A;
const TEMPERATURE: u8 = 0x31;
/// Set voltages in the power chip of a module, see `decode_rails` in monitor.rs.
pub(crate) const RAILS: [u8; 4] = [0x21, 0x25, 0x27, 0x2B];
/// VDD and VDDQ may go this many steps away from the BIOS: 50 mV in the extended range. It is 25 mV in the usual one, and still not
/// more than 50 if the chip of some maker tells its range in another place. The owner allowed 50 mV on 29.12.2026, do not make it more.
pub(crate) const MOST_STEPS: i32 = 5;

/// Millivolts of one step of VDD (0) and VDDQ (1) by the range register, whose bits 7:6 and 2:1 belong to other supplies.
pub(crate) fn rail_step(rail: usize, range: i32) -> i32 {
    if range & [0x20, 0x18][rail] != 0 { 10 } else { 5 }
}

/// Set when a voltage was written: the monitoring reads them once more.
static RAILS_MOVED: AtomicBool = AtomicBool::new(false);
/// What the same chip measures at its outputs and in which units, see `decode_power`. It measures all the time, nothing has to be switched on.
const METERS: [u8; 5] = [0x0C, 0x0E, 0x0F, 0x1A, 0x1B];
/// Bit 2 of the same chip: 1 = its voltages may be changed, 0 = closed until the power is removed (datasheet of the Richtek RTQ5132, 15.3).
const MODE: u8 = 0x2F;

const HUBS: u8 = 0x50; // slot 0
const POWER_CHIPS: u8 = 0x48;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Transfer {
    ReadByte,
    ReadWord,
    WriteByte(u8),
    /// VDD or VDDQ. `bios`: what the register held before Pulse.
    SetRail { value: u8, bios: u8 },
}

/// Everything that may go over the bus. A wrong write to a module can destroy it: there are only two here, the one that selects the
/// first page of the hub's memory and VDD and VDDQ close to the BIOS. Never add another without the owner's word.
fn allowed(address: u8, command: u8, what: Transfer) -> bool {
    match (address, command) {
        (0x50..=0x57, DEVICE_TYPE | 0x01 | CAPABILITY | THERMOMETER_OFF) => what == Transfer::ReadByte,
        (0x50..=0x57, PAGE) => matches!(what, Transfer::ReadByte | Transfer::WriteByte(0)),
        (0x50..=0x57, TEMPERATURE) => what == Transfer::ReadWord,
        // Bit 0 is no part of the voltage.
        (0x48..=0x4F, 0x21 | 0x25) if let Transfer::SetRail { value, bios } = what => value & 1 == bios & 1 && (value as i32 - bios as i32).abs() <= 2 * MOST_STEPS,
        (0x48..=0x4F, command) if RAILS.contains(&command) || METERS.contains(&command) || command == MODE => what == Transfer::ReadByte,
        _ => false,
    }
}

pub(crate) struct Bus<D = Module> {
    driver: D,
    write_protected: bool, // the BIOS closed the modules for writing; it stays so
}

struct Dimm {
    slot: u8,
    measures: bool,
    hardware: Hardware,
}

impl<D: Driver> Bus<D> {
    pub fn new(driver: D) -> Self {
        let mut answer = [1];
        let known = driver.execute("ioctl_write_protection", &[0], &mut answer);
        Self { driver, write_protected: !known || answer[0] != 0 }
    }

    /// The only place that uses the bus. Hold its lock.
    fn transfer(&self, address: u8, command: u8, what: Transfer) -> Option<u16> {
        if !allowed(address, command, what) {
            return None;
        }
        // Direction (1 = read), protocol, data.
        let (read, protocol, data) = match what {
            Transfer::ReadByte => (1, 2, 0),
            Transfer::ReadWord => (1, 3, 0),
            Transfer::WriteByte(value) | Transfer::SetRail { value, .. } => (0, 2, value as i64),
        };
        let mut answer = [0];
        self.driver.execute("ioctl_smbus_xfer", &[address as i64, read, command as i64, protocol, data], &mut answer).then_some(answer[0] as u16)
    }

    fn hub(&self, slot: u8, command: u8) -> Option<u8> {
        self.transfer(HUBS + slot, command, Transfer::ReadByte).map(|v| v as u8)
    }

    /// Some hubs hide the registers while another program has left a different page selected. Only for a module known to be a hub.
    fn select_first_page(&self, slot: u8) {
        // Above the page number is the addressing mode: with it on this is not the register we know.
        if !self.write_protected && self.hub(slot, PAGE).is_some_and(|page| (1..=7).contains(&page)) {
            self.transfer(HUBS + slot, PAGE, Transfer::WriteByte(0));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// None: no DDR5 module with a thermometer, or the bus did not answer.
    fn dimm(&self, slot: u8) -> Option<Dimm> {
        if self.hub(slot, DEVICE_TYPE)? != 0x51 || self.hub(slot, DEVICE_TYPE + 1)? != 0x18 || self.hub(slot, CAPABILITY)? & 2 == 0 {
            return None;
        }
        let measures = self.hub(slot, THERMOMETER_OFF)? == 0;
        let name = format!("DIMM #{slot}");
        let sensor = Sensor { kind: "Temperature", name: name.clone(), index: 0, id: format!("/memory/dimm/{slot}/temperature/0"), value: None };
        Some(Dimm { slot, measures, hardware: Hardware { kind: "Memory", name, slot: Some(slot as i32), sensors: vec![sensor], ..Default::default() } })
    }

    pub fn has_module(&self, slot: u8) -> bool {
        self.dimm(slot).is_some()
    }

    /// The BIOS left the voltages of this module open.
    pub fn rails_open(&self, slot: u8) -> bool {
        self.power_chip(slot, [MODE]).is_some_and(|[mode]| mode & 4 != 0)
    }

    /// `rail`: 0 is VDD, 1 is VDDQ. Only rails.rs calls it.
    pub fn set_rail(&self, slot: u8, rail: usize, value: u8, bios: u8) -> bool {
        RAILS_MOVED.store(true, SeqCst);
        self.transfer(POWER_CHIPS + slot, RAILS[rail], Transfer::SetRail { value, bios }).is_some()
    }

    pub fn power_chip<const N: usize>(&self, slot: u8, commands: [u8; N]) -> Option<[i32; N]> {
        let mut values = [0; N];
        for (value, command) in values.iter_mut().zip(commands) {
            *value = self.transfer(POWER_CHIPS + slot, command, Transfer::ReadByte)? as u8 as i32;
        }
        Some(values)
    }

    /// One pass. While `searching`, looks for modules not found yet and reads the rails of those that are.
    fn read(&self, dimms: &mut Vec<Dimm>, searching: bool) {
        let moved = RAILS_MOVED.swap(false, SeqCst);
        for slot in (0..8).filter(|_| searching) {
            if !dimms.iter().any(|d| d.slot == slot) {
                dimms.extend(self.dimm(slot));
            }
        }
        for dimm in dimms {
            if moved || searching && dimm.hardware.rails.is_none() {
                dimm.hardware.rails = self.power_chip(dimm.slot, RAILS);
            }
            dimm.hardware.meters = self.power_chip(dimm.slot, METERS);
            if dimm.measures {
                self.select_first_page(dimm.slot);
                if let Some(raw) = self.transfer(HUBS + dimm.slot, TEMPERATURE, Transfer::ReadWord) {
                    dimm.hardware.sensors[0].value = Some(celsius(raw));
                }
            }
        }
    }
}

/// 1/16 °C, bit 12 is the sign.
fn celsius(raw: u16) -> f32 {
    if raw & 0x1000 != 0 { (raw & !0x1000) as f32 * 0.0625 - 256.0 } else { raw as f32 * 0.0625 }
}

pub(crate) fn bus_lock() -> Option<MailboxLock> {
    MailboxLock::named(w!(r"Global\Access_SMBUS.HTP.Method"), w!("D:(A;;GA;;;WD)"))
}

#[derive(Default)]
struct Memory {
    bus: Option<Option<Bus>>, // Some(None): no driver, no rights or no such controller
    searches: u32,
    dimms: Vec<Dimm>,
    hardware: [Hardware; 2],
}

impl Memory {
    fn read(&mut self, dimms: bool, list: &mut Vec<Hardware>) {
        // A module that did not answer the first time (another tool used the bus) gets a few more chances.
        const SEARCHES: u32 = 5;
        if dimms
            && let Some(bus) = self.bus.get_or_insert_with(|| Some(pawnio::smbus()).filter(Option::is_some).map(Bus::new))
            && let Some(_lock) = bus_lock()
        {
            bus.read(&mut self.dimms, self.searches < SEARCHES);
            self.searches += 1;
        }
        let mut status = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if unsafe { GlobalMemoryStatusEx(&mut status) }.is_ok() {
            let [total, paged] = &mut self.hardware;
            used(total, "Total Memory", "/ram", 0, status.ullTotalPhys, status.ullAvailPhys);
            used(paged, "Virtual Memory", "/vram", 1, status.ullTotalPageFile, status.ullAvailPageFile);
            list.extend(self.hardware.iter().cloned());
        }
        list.extend(self.dimms.iter().map(|d| d.hardware.clone()));
    }
}

fn used(h: &mut Hardware, name: &str, id: &str, order: i32, total: u64, free: u64) {
    const GIGABYTE: f32 = (1 << 30) as f32;
    (h.kind, h.name) = ("Memory", name.into());
    set(h, id, "Data", "Memory Used", order * 2, (total - free) as f32 / GIGABYTE);
    set(h, id, "Data", "Memory Available", order * 2 + 1, free as f32 / GIGABYTE);
    set(h, id, "Load", "Memory", order, 100.0 - 100.0 * free as f32 / total as f32);
}

// ---------- for a check with administrator rights ----------

/// Two reads a second apart and the registers behind them.
pub fn check() -> Value {
    let mut cards = Cards::new();
    let passes: Vec<_> = (0..2).map(|i| {
        std::thread::sleep(Duration::from_secs(i));
        let start = Instant::now();
        let hardware = cards.read(true, true, true);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        json!({ "ms": ms, "hardware": hardware.iter().map(|h| json!({
            "kind": h.kind, "name": h.name, "slot": h.slot, "rails": h.rails, "meters": h.meters,
            "sensors": h.sensors.iter().map(|s| json!({ "id": s.id, "kind": s.kind, "name": s.name, "index": s.index, "value": s.value })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>() })
    }).collect();
    let bus = cards.memory.as_ref().and_then(|m| m.bus.as_ref()?.as_ref());
    let slots = bus.and_then(|bus| {
        let _lock = bus_lock()?;
        Some((0..8).map(|slot| {
            let hub = [DEVICE_TYPE, DEVICE_TYPE + 1, CAPABILITY, PAGE, THERMOMETER_OFF].map(|command| bus.hub(slot, command));
            json!({ "slot": slot, "registers 0, 1, 5, 11, 26": hub, "temperature": bus.transfer(HUBS + slot, TEMPERATURE, Transfer::ReadWord), "rails": bus.power_chip(slot, RAILS), "meters": bus.power_chip(slot, METERS),
                "register 47": bus.power_chip(slot, [MODE]), "voltagesOpen": bus.power_chip(slot, [MODE]).map(|[mode]| mode & 4 != 0) })
        }).collect::<Vec<_>>())
    });
    json!({ "passes": passes, "smbus": { "open": bus.is_some(), "writeProtected": bus.map(|b| b.write_protected), "slots": slots } })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A bus with DDR5 modules that behave like the strictest hubs: with another page selected their registers read as 0.
    #[derive(Default)]
    pub(crate) struct Fake {
        registers: RefCell<Vec<(u8, u8, u16)>>, // address, command, value
        written: RefCell<Vec<(i64, i64, i64)>>,
        protected: bool,
        deaf: RefCell<Option<i64>>, // the address that takes no writes
    }

    impl Fake {
        pub fn with(modules: &[u8]) -> Self {
            let fake = Fake::default();
            for slot in modules {
                let hub = [(DEVICE_TYPE, 0x51), (1, 0x18), (CAPABILITY, 3), (PAGE, 0), (THERMOMETER_OFF, 0), (TEMPERATURE, 0x02A4)];
                fake.registers.borrow_mut().extend(hub.map(|(command, value)| (0x50 + slot, command, value)));
                fake.registers.borrow_mut().extend([(0x21, 0x82), (0x25, 0xFC), (0x27, 0x78), (0x2B, 0x62), (0x2F, 0x5E)].map(|(c, v)| (0x48 + slot, c, v)));
                fake.registers.borrow_mut().extend([(0x0C, 8), (0x0E, 2), (0x0F, 1), (0x1A, 0), (0x1B, 5)].map(|(c, v)| (0x48 + slot, c, v)));
            }
            fake
        }

        pub fn put(&self, address: u8, command: u8, value: u16) {
            self.registers.borrow_mut().iter_mut().find(|r| r.0 == address && r.1 == command).unwrap().2 = value;
        }

        pub fn get(&self, address: u8, command: u8) -> u16 {
            self.registers.borrow().iter().find(|r| r.0 == address && r.1 == command).unwrap().2
        }

        pub fn written(&self) -> Vec<(i64, i64, i64)> {
            self.written.borrow().clone()
        }

        pub fn refuse(&self, address: i64) {
            *self.deaf.borrow_mut() = Some(address);
        }
    }

    impl Driver for &Fake {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            if function == "ioctl_write_protection" {
                output[0] = self.protected as i64;
                return true;
            }
            assert_eq!(function, "ioctl_smbus_xfer");
            let &[address, read, command, protocol, data] = input else { panic!("{input:?}") };
            assert!(allowed(address as u8, command as u8, match (read, protocol) {
                (1, 2) => Transfer::ReadByte,
                (1, 3) => Transfer::ReadWord,
                // All modules here start with the same voltages.
                (0, 2) if address < 0x50 => Transfer::SetRail { value: data as u8, bios: if command == 0x21 { 0x82 } else { 0xFC } },
                (0, 2) => Transfer::WriteByte(data as u8),
                _ => panic!("{input:?}"),
            }));
            if read == 0 && *self.deaf.borrow() == Some(address) {
                return false;
            }
            if read == 0 {
                self.written.borrow_mut().push((address, command, data));
                self.put(address as u8, command as u8, data as u16);
                return true;
            }
            let registers = self.registers.borrow();
            let find = |command: u8| registers.iter().find(|r| r.0 == address as u8 && r.1 == command).map(|r| r.2);
            let hidden = command as u8 != PAGE && find(PAGE).is_some_and(|page| page != 0);
            let Some(value) = find(command as u8) else { return false };
            output[0] = if hidden { 0 } else { value as i64 };
            true
        }
    }

    #[test]
    fn the_only_write_selects_the_first_page_of_a_hub() {
        let bytes = 0..=255;
        for (address, command) in bytes.clone().flat_map(|a| bytes.clone().map(move |c| (a, c))) {
            for value in 0..=255 {
                assert_eq!(allowed(address, command, Transfer::WriteByte(value)), (0x50..=0x57).contains(&address) && command == 0x0B && value == 0);
            }
            // Neither the flash memory of a hub nor anything besides hubs and power chips.
            if command >= 0x80 || !(0x48..=0x57).contains(&address) {
                assert!(!allowed(address, command, Transfer::ReadByte) && !allowed(address, command, Transfer::ReadWord));
            }
        }
        assert!((0x48..=0x4F).all(|chip| allowed(chip, MODE, Transfer::ReadByte)));
        // The voltages: only those two registers of a power chip and only close to the BIOS, bit 0 as it was.
        for (address, command) in bytes.clone().flat_map(|a| bytes.clone().map(move |c| (a, c))) {
            for (value, bios) in [(0x82, 0x82), (0x8C, 0x82), (0x78, 0x82), (0x8E, 0x82), (0x76, 0x82), (0x83, 0x82), (0, 0xFF), (0xFF, 0)] {
                let close = [0x82, 0x8C, 0x78].contains(&value);
                assert_eq!(allowed(address, command, Transfer::SetRail { value, bios }), close && (0x48..=0x4F).contains(&address) && [0x21, 0x25].contains(&command));
            }
        }
        let refused = Fake::with(&[0]);
        let bus = Bus::new(&refused);
        for (command, value) in [(0x0C, 0), (PAGE, 1), (0x80, 0), (THERMOMETER_OFF, 0)] {
            assert_eq!(bus.transfer(0x50, command, Transfer::WriteByte(value)), None);
        }
        assert!(refused.written.borrow().is_empty());
    }

    #[test]
    fn modules_are_found_and_read() {
        let fake = Fake::with(&[1, 3]);
        let (bus, mut dimms) = (Bus::new(&fake), vec![]);
        bus.read(&mut dimms, true);
        assert_eq!(dimms.iter().map(|d| d.hardware.slot).collect::<Vec<_>>(), [Some(1), Some(3)]);
        let h = &dimms[1].hardware;
        assert_eq!((h.name.as_str(), h.rails, h.meters), ("DIMM #3", Some([0x82, 0xFC, 0x78, 0x62]), Some([8, 2, 1, 0, 5])));
        assert_eq!((h.sensors[0].id.as_str(), h.sensors[0].value), ("/memory/dimm/3/temperature/0", Some(42.25)));

        // A module that does not answer keeps its last temperature.
        fake.registers.borrow_mut().retain(|r| r.0 != 0x51);
        fake.put(0x53, TEMPERATURE, 0x02B0);
        bus.read(&mut dimms, false);
        assert_eq!(dimms.iter().map(|d| d.hardware.sensors[0].value).collect::<Vec<_>>(), [Some(42.25), Some(43.0)]);
        assert!(fake.written.borrow().is_empty());
    }

    #[test]
    fn a_page_left_by_another_program_is_put_back_to_the_first() {
        let fake = Fake::with(&[0]);
        let (bus, mut dimms) = (Bus::new(&fake), vec![]);
        bus.read(&mut dimms, true);
        fake.put(0x50, PAGE, 4);
        fake.put(0x50, TEMPERATURE, 0x0300);
        bus.read(&mut dimms, false);
        assert_eq!(dimms[0].hardware.sensors[0].value, Some(48.0));
        assert_eq!(*fake.written.borrow(), [(0x50, 0x0B, 0)]);
        // The addressing mode bit: not ours to touch.
        fake.put(0x50, PAGE, 0x0C);
        bus.read(&mut dimms, false);
        assert_eq!(fake.written.borrow().len(), 1);
    }

    #[test]
    fn nothing_is_written_to_what_is_no_known_hub_or_is_protected() {
        // Byte 11 of a DDR4 module looks like a page.
        let ddr4 = Fake::default();
        ddr4.registers.borrow_mut().extend([(0x50, 0, 0x23), (0x50, 1, 0x11), (0x50, PAGE, 3)]);
        let mut dimms = vec![];
        Bus::new(&ddr4).read(&mut dimms, true);
        assert!(dimms.is_empty() && ddr4.written.borrow().is_empty());

        let mut protected = Fake::with(&[0]);
        protected.protected = true;
        let bus = Bus::new(&protected);
        bus.read(&mut dimms, true);
        protected.put(0x50, PAGE, 4);
        bus.read(&mut dimms, false);
        assert!(dimms.len() == 1 && protected.written.borrow().is_empty());
    }

    #[test]
    fn a_module_without_a_working_thermometer() {
        let fake = Fake::with(&[0, 1]);
        fake.put(0x50, CAPABILITY, 1);
        fake.put(0x51, THERMOMETER_OFF, 1);
        let mut dimms = vec![];
        Bus::new(&fake).read(&mut dimms, true);
        assert!(dimms.len() == 1 && dimms[0].hardware.sensors[0].value.is_none() && dimms[0].hardware.rails.is_some());
    }

    #[test]
    fn raw_values_are_decoded() {
        assert_eq!([0x02A4, 0x0008, 0x1FF0, 0x1E70].map(celsius), [42.25, 0.5, -1.0, -25.0]);
        assert_eq!(thermal_mask(|mask| mask < 1 << 10), 0x3FF);
        assert_eq!((thermal_mask(|_| false), thermal_mask(|_| true)), (0, u32::MAX));
        assert_eq!(thermal_channels("NVIDIA GeForce RTX 5070 Ti"), [Some(1), None, Some(2)]);
        for name in ["NVIDIA GeForce RTX 4080", "NVIDIA GeForce RTX 4060 Laptop GPU"] {
            assert_eq!(thermal_channels(name), [None, Some(1), Some(7)]);
        }
        assert_eq!(thermal_channels("NVIDIA GeForce RTX 3080"), [None, Some(1), Some(9)]);
        assert_eq!([full_name("GeForce RTX 3080"), full_name("NVIDIA GeForce RTX 3080"), full_name("")], ["NVIDIA GeForce RTX 3080", "NVIDIA GeForce RTX 3080", "NVIDIA"]);
    }

    #[test]
    fn a_value_stays_in_its_sensor() {
        let mut h = Hardware::default();
        set(&mut h, "/gpu-nvidia/0", "SmallData", "GPU Memory Used", 1, 5.0);
        set(&mut h, "/gpu-nvidia/0", "SmallData", "GPU Memory Used", 1, 6.0);
        assert_eq!((h.sensors.len(), h.sensors[0].id.as_str(), h.sensors[0].value), (1, "/gpu-nvidia/0/smalldata/1", Some(6.0)));
    }

    #[test]
    fn a_card_with_dead_handles_is_opened_again() {
        let mut cards = Cards::new();
        cards.read(true, false, false);
        let Some(card) = cards.nvidia.as_mut().and_then(|n| n.cards.first_mut()) else { return }; // no such card here
        let real = (card.handle, card.display);
        for dead in [(0x7777, real.1), (real.0, 0x7777)] {
            let nvidia = cards.nvidia.as_mut().unwrap();
            (nvidia.cards[0].handle, nvidia.cards[0].display) = dead;
            for age in [59, 61] {
                cards.read(true, false, false); // noticed
                cards.opened = Instant::now().checked_sub(Duration::from_secs(age));
                cards.read(true, false, false);
                let nvidia = cards.nvidia.as_ref().unwrap();
                assert_eq!(((nvidia.cards[0].handle, nvidia.cards[0].display) == real, nvidia.answers), (age == 61, age == 61));
            }
        }
    }

    /// Runs on any PC: without a card, a driver or rights there are simply fewer readings.
    #[test]
    fn this_computer_is_read_on_another_thread() {
        let mut cards = Cards::new();
        let list = std::thread::spawn(move || cards.read(true, true, false)).join().unwrap();
        let total = list.iter().find(|h| h.name == "Total Memory").unwrap();
        assert!(total.sensors.iter().all(|s| s.value.is_some_and(|v| v > 0.0)) && total.sensors[2].value < Some(100.0));
        assert!(Cards::new().read(false, false, true).is_empty());
    }
}
