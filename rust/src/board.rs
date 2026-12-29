//! The processor and the board's Super I/O chip through PawnIO. Ported from LibreHardwareMonitorLib 0.9.6 (MPL-2.0): GenericCpu, IntelCpu,
//! CpuLoad, LpcIO, Nct677X, SuperIOHardware. The fans were checked only on this PC: MSI MEG Z790 ACE with its
//! NCT6687D. On other boards the owner switches them on, see chips.rs. The processors: Intel Core from the 8th
//! generation to Core Ultra and Ryzen (Amd17Cpu, addresses of the dies as in Linux k10temp). Only Raptor Lake was checked on a real one.
use crate::chips::{self, Found, Trusted};
use crate::cpu;
use crate::pawnio::{Driver, MailboxLock, Module, Registers, SharedMutex, load_lpc};
use crate::shared::{Hardware, Header, Machine, Res, Sensor, ticks};
use serde_json::{Value, json};
use std::arch::x86_64::__cpuid;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
use windows::core::w;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

pub(crate) const BOARD: &str = "MSI MEG Z790 ACE (MS-7D86)";
const CHIP: &str = "/lpc/nct6687d/0";

pub(crate) fn sensor(hardware: &str, kind: &'static str, index: usize, name: &str, value: Option<f32>) -> Sensor {
    Sensor { kind, name: name.into(), index: index as i32, id: format!("{hardware}/{}/{index}", kind.to_lowercase()), value }
}

// ---------------------------------------------------------------- the chip

/// What the chip needs from the PC: ports, the lock shared with other tools, time. The tests put a fake chip behind it.
pub(crate) trait Bus: Driver {
    fn lock(&self, timeout: u32) -> bool;
    fn unlock(&self);
    fn sleep(&self, ms: u64);
    fn now(&self) -> i64;
}

pub(crate) struct Lpc {
    module: Module,
    mutex: SharedMutex,
}

impl Lpc {
    pub(crate) fn open() -> Option<Self> {
        let module = load_lpc();
        module.as_ref()?;
        // Open to everyone, as every tool creates it.
        Some(Self { module, mutex: SharedMutex::open(w!(r"Global\Access_ISABUS.HTP.Method"), w!("D:(A;;GA;;;WD)"))? })
    }
}

impl Driver for Lpc {
    fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
        self.module.execute(function, input, output)
    }
}

impl Bus for Lpc {
    fn lock(&self, timeout: u32) -> bool {
        self.mutex.lock(timeout)
    }
    fn unlock(&self) {
        self.mutex.unlock();
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    fn now(&self) -> i64 {
        ticks()
    }
}

/// The bus is ours until this is dropped.
pub(crate) struct Held<'a, B: Bus>(&'a B);

impl<'a, B: Bus> Held<'a, B> {
    pub(crate) fn take(bus: &'a B, timeout: u32) -> Option<Self> {
        bus.lock(timeout).then(|| Self(bus))
    }
}

impl<B: Bus> Drop for Held<'_, B> {
    fn drop(&mut self) {
        self.0.unlock();
    }
}

pub(crate) fn get(bus: &impl Bus, function: &str, argument: u16) -> Res<u16> {
    let mut output = [0];
    bus.execute(function, &[argument as i64], &mut output).then_some(output[0] as u16).ok_or_else(|| "драйвер PawnIO не прочитал чип платы".into())
}

pub(crate) fn put(bus: &impl Bus, function: &str, input: &[i64]) -> Res<()> {
    bus.execute(function, input, &mut []).then_some(()).ok_or_else(|| "драйвер PawnIO не записал в чип платы".into())
}

const PAGE: u16 = 4; // offsets from the address of the chip
const INDEX: u16 = 5;
const DATA: u16 = 6;
const FREE: u8 = 0xFF; // in the page register: nobody uses the chip

const MODE: u16 = 0xA00; // a bit per fan: 1 = the speed is set by hand
const SPEED: u16 = 0xA28; // a register per fan, 0..255

/// Everything that can be written to the registers of the chip.
#[derive(Clone, Copy)]
enum Write {
    /// The old value with the monitoring switched on.
    Monitoring(u8),
    /// Switches on one of the five voltage inputs.
    Input(u8),
    Mode(u8),
    /// Fan settings are about to change…
    Request,
    /// …and are ready to be used.
    Complete,
    Speed(usize, u8),
}

impl Write {
    /// The register and its value.
    fn raw(self) -> (u16, u8) {
        match self {
            Write::Monitoring(old) => (0x180, old | 0x80),
            Write::Input(i) => (0x1BB + (i % 5) as u16, 0x61 + i % 5),
            Write::Mode(bits) => (MODE, bits),
            Write::Request => (0xA01, 0x80),
            Write::Complete => (0xA01, 0x40),
            Write::Speed(fan, value) => (SPEED + (fan % FANS.len()) as u16, value),
        }
    }
}

// The library does not know this board and uses its general list for the chip. (name, register, factor)
const VOLTAGES: [(&str, u16, f32); 14] = [("+12V", 0x120, 12.0), ("+5V", 0x122, 5.0), ("Vcore", 0x124, 1.0),
    ("Voltage #1", 0x126, 1.0), ("DIMM", 0x128, 2.0),
    ("CPU I/O", 0x12A, 1.0), ("CPU System Agent", 0x12C, 1.0), ("Voltage #2", 0x12E, 1.0), ("AVCC3", 0x130, 1.0), ("CPU Termination", 0x13A, 1.0),
    ("VRef", 0x13E, 1.0), ("VSB", 0x136, 1.0), ("AVSB", 0x138, 1.0), ("CMOS Battery", 0x13C, 1.0)];
pub(crate) const TEMPERATURES: [&str; 7] = ["CPU", "System", "VRM MOS", "PCH", "CPU Socket", "PCIe x1", "M2 #1"]; // from 0x100, two registers each
const FANS: [&str; 8] = ["CPU Fan", "Pump Fan", "System Fan #1", "System Fan #2", "System Fan #3", "System Fan #4", "System Fan #5", "System Fan #6"];
const RPM: u16 = 0x140; // two registers a fan
pub(crate) const DUTY: u16 = 0x160;

/// A fan taken from the BIOS, with what its registers had before.
#[derive(Default)]
pub(crate) struct Taken {
    pub(crate) speed: u8,
    pub(crate) percent: f32, // set by us
    pub(crate) mode: u8,  // Nuvoton NCT67xx and ITE only
    pub(crate) on: bool,  // ITE only
}

struct Chip<B: Bus> {
    bus: B,
    port: u16,
    taken: [Option<Taken>; FANS.len()],
}

impl<B: Bus> Chip<B> {
    /// None unless exactly this chip answers at one of the two places a Super I/O can be.
    fn find(bus: B) -> Option<Self> {
        let mut chip = Self { bus, port: 0, taken: Default::default() };
        // Asked only once per start: without the chip there is no fan control until the next one, so outwait the other tools of the logon.
        let held = Held::take(&chip.bus, 2000)?;
        chip.port = [0x2E, 0x4E].iter().enumerate().find_map(|(slot, &config)| address(&chip.bus, slot, config).ok().flatten())?;
        chip.start().ok()?;
        drop(held);
        Some(chip)
    }

    fn start(&self) -> Res<()> {
        let old = self.read(0x180)?;
        if old & 0x80 == 0 {
            self.write(Write::Monitoring(old))?;
        }
        (0..5).try_for_each(|i| self.write(Write::Input(i)))
    }

    fn pages(&self) -> Pages<'_, B> {
        Pages { bus: &self.bus, port: self.port }
    }

    fn read(&self, register: u16) -> Res<u8> {
        self.pages().read(register)
    }

    fn write(&self, what: Write) -> Res<()> {
        self.pages().write(what)
    }

    /// In the order of `chip_sensors`. None: the bus is taken by another tool.
    fn values(&self, timeout: u32) -> Option<Res<Vec<Option<f32>>>> {
        let _held = Held::take(&self.bus, timeout)?;
        let all = || {
            let pair = |register: u16| Ok::<_, String>((self.read(register)?, self.read(register + 1)?));
            let mut values = vec![];
            for (_, register, factor) in VOLTAGES {
                let (high, low) = pair(register)?;
                values.push(Some(0.001f32 * (16 * high as i32 + (low >> 4) as i32) as f32 * factor));
            }
            for i in 0..TEMPERATURES.len() as u16 {
                let (whole, half) = pair(0x100 + 2 * i)?;
                values.push(Some(whole as i8 as f32 + 0.5 * (half >> 7) as f32));
            }
            for i in 0..FANS.len() as u16 {
                let (high, low) = pair(RPM + 2 * i)?;
                values.push(Some(u16::from_be_bytes([high, low]) as f32));
            }
            for i in 0..FANS.len() as u16 {
                values.push(Some(((self.read(DUTY + i)? as f32 / 2.55) as f64).round_ties_even() as f32));
            }
            Ok(values)
        };
        Some(all())
    }

    /// Does nothing when the bus is taken: `taken` stays as it was, so the fan loop tries again on its next pass.
    fn set(&mut self, fan: usize, percent: f32) -> Res<()> {
        let Some(_held) = Held::take(&self.bus, 10) else { return Ok(()) };
        Pages { bus: &self.bus, port: self.port }.set(&mut self.taken[fan], fan, percent)
    }

    /// Does nothing when the bus is taken: the fan stays in `taken`.
    fn release(&mut self, fan: usize, timeout: u32) -> Res<()> {
        if self.taken[fan].is_none() {
            return Ok(());
        }
        let Some(_held) = Held::take(&self.bus, timeout) else { return Ok(()) };
        Pages { bus: &self.bus, port: self.port }.release(&mut self.taken[fan], fan)
    }
}

/// The registers of an NCT668x, reached page by page. Hold the bus.
pub(crate) struct Pages<'a, B: Bus> {
    pub(crate) bus: &'a B,
    pub(crate) port: u16,
}

impl<B: Bus> Pages<'_, B> {
    fn port_in(&self, offset: u16) -> Res<u8> {
        Ok(get(self.bus, "ioctl_pio_inb", self.port + offset)? as u8)
    }

    fn port_out(&self, offset: u16, value: u8) -> Res<()> {
        put(self.bus, "ioctl_pio_outb", &[(self.port + offset) as i64, value as i64])
    }

    /// Someone uses the chip at this moment.
    pub(crate) fn busy(&self) -> bool {
        self.port_in(PAGE).is_ok_and(|page| page != FREE)
    }

    /// One access to a register: `data` reads or writes the data port. Hold the bus.
    fn access<T>(&self, register: u16, data: impl FnOnce() -> Res<T>) -> Res<T> {
        // Someone who ignores the lock may be using the chip: wait up to 500 ms, then go on by force.
        let end = self.bus.now() + 500;
        let mut page = self.port_in(PAGE)?;
        while page != FREE && self.bus.now() <= end {
            self.bus.sleep(1);
            page = self.port_in(PAGE)?;
        }
        if page != FREE {
            self.port_out(PAGE, FREE)?;
        }
        let result = self.port_out(PAGE, (register >> 8) as u8).and_then(|()| self.port_out(INDEX, register as u8)).and_then(|()| data());
        self.port_out(PAGE, FREE)?;
        result
    }

    pub(crate) fn read(&self, register: u16) -> Res<u8> {
        self.access(register, || self.port_in(DATA))
    }

    /// The only place that writes to the registers.
    fn write(&self, what: Write) -> Res<()> {
        let (register, value) = what.raw();
        self.access(register, || self.port_out(DATA, value))
    }

    /// Between the two writes the chip accepts new fan settings; the second one must follow whatever happens.
    fn settings(&self, work: impl FnOnce() -> Res<()>) -> Res<()> {
        let done = self.write(Write::Request).and_then(|()| {
            self.bus.sleep(50);
            work()
        });
        let ready = self.write(Write::Complete);
        self.bus.sleep(50);
        done.and(ready)
    }

    pub(crate) fn set(&self, taken: &mut Option<Taken>, fan: usize, percent: f32) -> Res<()> {
        possible(percent)?;
        let bit = 1 << fan;
        match taken {
            Some(taken) => taken.percent = percent,
            // Without the settings of the BIOS there would be nothing to go back to: an error here ends before the first write.
            None => *taken = Some(Taken { speed: self.read(SPEED + fan as u16)?, percent, ..Default::default() }),
        }
        self.settings(|| {
            let mode = self.read(MODE)?;
            self.write(Write::Mode(mode | bit))?;
            self.write(Write::Speed(fan, (percent * 2.55) as u8))
        })
    }

    pub(crate) fn release(&self, taken: &mut Option<Taken>, fan: usize) -> Res<()> {
        let Some(Taken { speed, .. }) = *taken else { return Ok(()) };
        // Always cleared. A bit that was set before us is left from a Pulse that was killed or from the C# version (its library returns a fan
        // with the bit set), and with it the fan would stay at a fixed speed, however hot the processor gets.
        let mode = self.read(MODE)? & !(1 << fan);
        self.write(Write::Mode(mode))?;
        self.settings(|| self.write(Write::Speed(fan, speed)))?;
        *taken = None;
        Ok(())
    }
}

/// The speed a fan can be given.
pub(crate) fn possible(percent: f32) -> Res<()> {
    (0.0..=100.0).contains(&percent).then_some(()).ok_or_else(|| format!("неверная скорость кулера: {percent}"))
}

impl<B: Bus> Drop for Chip<B> {
    fn drop(&mut self) {
        // The last chance: other tools hold the bus for a moment, so ask more than once.
        for _ in 0..3 {
            for fan in 0..FANS.len() {
                let _ = self.release(fan, 100);
            }
        }
    }
}

/// The address of the chip, None when another one or nothing answers. Hold the bus.
fn address(bus: &impl Bus, slot: usize, config: u16) -> Res<Option<u16>> {
    let command = |value: i64| put(bus, "ioctl_pio_outb", &[config as i64, value]);
    put(bus, "ioctl_select_slot", &[slot as i64])?;
    let find = || -> Res<Option<u16>> {
        command(0x87)?;
        command(0x87)?;
        if (get(bus, "ioctl_superio_inb", 0x20)?, get(bus, "ioctl_superio_inb", 0x21)?) != (0xD5, 0x92) {
            return Ok(None);
        }
        put(bus, "ioctl_find_bars", &[])?; // from now on the driver lets us at the ports of the chip
        put(bus, "ioctl_superio_outb", &[0x07, 0x0B])?; // the hardware monitor among the devices of the chip
        let address = get(bus, "ioctl_superio_inw", 0x60)?;
        bus.sleep(1);
        Ok((address == get(bus, "ioctl_superio_inw", 0x60)?).then_some(address))
    };
    let found = find();
    command(0xAA)?; // leaves the configuration mode, also after a failure
    Ok(found?.filter(|address| *address >= 0x100 && address & 0xF007 == 0))
}

/// The controls come first, as in the library.
fn chip_sensors() -> Vec<Sensor> {
    let list = |kind, names: Vec<&str>| names.into_iter().enumerate().map(|(i, name)| sensor(CHIP, kind, i, name, None)).collect::<Vec<_>>();
    [list("Control", FANS.into()), list("Voltage", VOLTAGES.map(|v| v.0).into()),
        list("Temperature", TEMPERATURES.into()), list("Fan", FANS.into())].concat()
}

/// `values` as `Chip::values` gives them, the controls at the end.
fn fill(sensors: &mut [Sensor], mut values: Vec<Option<f32>>) {
    values.rotate_right(FANS.len());
    for (sensor, value) in sensors.iter_mut().zip(values) {
        sensor.value = value;
    }
}

// ---------------------------------------------------------------- the processor

/// Keeps this thread on one logical processor until dropped.
struct Pinned(usize);

fn pin(thread: u32) -> Option<Pinned> {
    let before = unsafe { SetThreadAffinityMask(GetCurrentThread(), 1usize.checked_shl(thread)?) };
    (before != 0).then_some(Pinned(before))
}

impl Drop for Pinned {
    fn drop(&mut self) {
        unsafe { SetThreadAffinityMask(GetCurrentThread(), self.0) };
    }
}

const THERMAL: u32 = 0x19C;
const PACKAGE_THERMAL: u32 = 0x1B1;
const PERFORMANCE: u32 = 0x198;
const CYCLES: [u32; 2] = [0xE8, 0xE7]; // APERF and MPERF: both count only while the core works, at its own pace and at the base clock
const THERMAL_TARGET: u32 = 0x1A2;
const PLATFORM: u32 = 0xCE;
const ENERGY_UNIT: u32 = 0x606;
/// (index of the sensor, name, energy counter)
const ENERGY: [(usize, &str, u32); 4] = [(0, "CPU Package", 0x611), (1, "CPU Cores", 0x639), (3, "CPU Memory", 0x619), (4, "CPU Platform", 0x64D)];

// Ryzen.
const RYZEN_CYCLES: [u32; 2] = [0xC000_00E8, 0xC000_00E7];
const RYZEN_BASE: u32 = 0xC001_0064;
const RYZEN_STATE: u32 = 0xC001_0293;
const RYZEN_ENERGY_UNIT: u32 = 0xC001_0299;
const RYZEN_CORE_ENERGY: u32 = 0xC001_029A;
const RYZEN_ENERGY: u32 = 0xC001_029B;
const RYZEN_THERMAL: u32 = 0x59800; // not an MSR; the dies have theirs a little further on

struct Core {
    name: String, // "P-Core #1"
    threads: Vec<u32>,
    limit: f32, // TjMax
}

struct Counter {
    index: usize,
    name: &'static str,
    energy: u32,
    at: Instant,
    watts: Option<f32>,
}

/// What the registers of a processor are and mean.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Model {
    Intel,
    /// `dies`: where the temperatures of the dies are, from RYZEN_THERMAL. `above`: how much the reported temperature is above the real one.
    Ryzen { zen5: bool, volts: bool, dies: Option<u32>, above: f32 },
}

/// `id` is EAX of CPUID 1. None: a processor whose registers are not known.
fn model(vendor: &[u8], id: u32, name: &str) -> Option<Model> {
    let family = (id >> 8 & 15) + if id >> 8 & 15 == 15 { id >> 20 & 0xFF } else { 0 };
    let number = id >> 4 & 15 | id >> 12 & 0xF0;
    match (vendor, family) {
        (b"GenuineIntel", 6) => matches!(number,
            0x4E | 0x5E | 0x8E | 0x9E | 0x7D | 0x7E | 0xA5 | 0xA6 // 6th–10th generation
            | 0x8C | 0x8D | 0xA7 // 11th
            | 0x97 | 0x9A | 0xBE | 0xB7 | 0xBA | 0xBF // 12th–14th
            | 0xAA | 0xAC | 0xB5 | 0xBD | 0xC5 | 0xC6 // Core Ultra: Meteor, Lunar and Arrow Lake
        ).then_some(Model::Intel),
        // With 3D cache they have the numbers of the usual ones.
        (b"AuthenticAMD", 0x17 | 0x19 | 0x1A) => {
            let dies = match (family, number) {
                (0x17, 0x01 | 0x08 | 0x11 | 0x18 | 0x31 | 0x60 | 0x68 | 0x71) | (0x19, 0x08 | 0x21 | 0x50..=0x5F) => Some(0x154),
                (0x17, 0xA0..=0xAF) | (0x19, 0x40..=0x4F) => Some(0x300),
                (0x19, 0x60..=0x7F) | (0x1A, 0x40..=0x4F) => Some(0x308),
                _ => None,
            };
            let above = [("1600X", 20.0), ("1700X", 20.0), ("1800X", 20.0), ("2700X", 10.0), ("Threadripper 19", 27.0), ("Threadripper 29", 27.0)];
            let above = above.iter().find(|a| family == 0x17 && name.contains(a.0)).map_or(0.0, |a| a.1);
            // Zen 4 and 5 ask for the voltage in another way that is not known for sure, so theirs is left out.
            let volts = family == 0x17 || family == 0x19 && matches!(number, 0x00..=0x0F | 0x20..=0x2F | 0x50..=0x5F);
            Some(Model::Ryzen { zen5: family == 0x1A, volts, dies, above })
        }
        _ => None,
    }
}

/// MHz of the base clock, by which the second counter of RYZEN_CYCLES counts.
fn ryzen_base(state: u32, zen5: bool) -> f64 {
    match (zen5, state >> 8 & 0x3F) {
        (true, _) => (state & 0xFFF) as f64 * 5.0,
        (_, 0) => 0.0,
        (_, divider) => (state & 0xFF) as f64 * 200.0 / divider as f64,
    }
}

/// °C of the processor as a whole, and of its die.
fn ryzen_celsius(raw: u32) -> f32 {
    let shifted = raw & 1 << 19 != 0 || raw >> 16 & 3 == 3;
    (raw >> 21) as f32 * 0.125 - if shifted { 49.0 } else { 0.0 }
}

fn die_celsius(raw: u32) -> Option<f32> {
    (raw >> 11 & 1 != 0 && raw != u32::MAX).then_some((raw & 0x7FF) as f32 * 0.125 - 49.0)
}

/// What one visit to a core brings.
struct Visit {
    below: Option<f32>, // °C to its limit
    state: u64,
    cycles: Option<[u64; 2]>,
    energy: u32, // only of a Ryzen, the others count all the cores together
}

struct Processor<D: Driver = Module> {
    registers: Registers<D>,
    model: Model,
    name: String,
    cores: Vec<Core>,
    base: f64, // the base clock, MHz
    cycles: Vec<Option<[u64; 2]>>, // of every core at the last reading
    joules: f32, // in one unit of the energy counters
    counters: Vec<Counter>,
    times: Vec<[i64; 2]>, // idle and total of every thread
    loads: Vec<f32>, // of every thread, then the total
}

fn cpu_name() -> String {
    let brand: Vec<u8> = (0x8000_0002..=0x8000_0004).map(__cpuid).flat_map(|r| [r.eax, r.ebx, r.ecx, r.edx]).flat_map(u32::to_le_bytes).collect();
    let name = String::from_utf8_lossy(&brand).replace('\0', " ").replace("(R)", "").replace("(TM)", "").replace("CPU", "");
    name.split('@').next().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The cores in the order of their numbers in the processor, each with its threads.
fn cores() -> Vec<Core> {
    let mut found: BTreeMap<u8, (u32, Vec<u32>)> = BTreeMap::new();
    for thread in cpu::topology().unwrap_or_default() {
        let Some(_pinned) = pin(thread.id) else { continue };
        let kind = if __cpuid(0).eax >= 0x1A { __cpuid(0x1A).eax >> 24 } else { 0 };
        found.entry(thread.core).or_insert((kind, vec![])).1.push(thread.id);
    }
    let mut numbers = [0; 2];
    found.into_values().enumerate().map(|(i, (kind, threads))| {
        let mut next = |of: usize| { numbers[of] += 1; numbers[of] };
        let name = match kind {
            0x40 => format!("P-Core #{}", next(0)),
            0x20 => format!("E-Core #{}", next(1)),
            _ => format!("CPU Core #{}", i + 1),
        };
        Core { name, threads, limit: 100.0 }
    }).collect()
}

#[link(name = "ntdll")]
unsafe extern "system" {
    pub(crate) fn NtQuerySystemInformation(class: i32, data: *mut c_void, size: u32, length: *mut u32) -> i32;
}

/// Idle and total time of every logical processor.
fn times() -> Vec<[i64; 2]> {
    const PROCESSOR_PERFORMANCE: i32 = 8;
    // Idle, kernel (with the idle), user, two reserved, a counter of 32 bits.
    let mut data = [[0i64; 6]; 64];
    let mut length = 0;
    let status = unsafe { NtQuerySystemInformation(PROCESSOR_PERFORMANCE, data.as_mut_ptr().cast(), size_of_val(&data) as u32, &mut length) };
    let count = if status == 0 { length as usize / size_of_val(&data[0]) } else { 0 };
    data.iter().take(count).map(|t| [t[0], t[1] + t[2]]).collect()
}

/// Percent for every thread and in total. None: too little time has passed.
fn loads(old: &[[i64; 2]], new: &[[i64; 2]]) -> Option<Vec<f32>> {
    if new.is_empty() || old.iter().zip(new).any(|(old, new)| new[1] - old[1] < 100_000) {
        return None;
    }
    let percent = |part: f64| ((part * 100.0 * 100.0).round_ties_even() / 100.0) as f32;
    let idle: Vec<f64> = old.iter().zip(new).map(|(old, new)| ((new[0] - old[0]) as f64 / (new[1] - old[1]) as f64).clamp(0.0, 1.0)).collect();
    let total = 1.0 - idle.iter().sum::<f64>() / idle.len().max(1) as f64;
    Some(idle.iter().map(|idle| percent(1.0 - idle)).chain([percent(total)]).collect())
}

/// MHz, on average over the time the core worked between two readings.
fn frequency(old: Option<[u64; 2]>, new: Option<[u64; 2]>, base: f64) -> Option<f32> {
    let ([old, old_base], [new, new_base]) = (old?, new?);
    // Both start from 0 again after sleep.
    let (own, passed) = (new.checked_sub(old)?, new_base.checked_sub(old_base).filter(|&passed| passed > 0)?);
    Some((own as f64 / passed as f64 * base) as f32)
}

/// Below the limit by bits 22:16, when bit 31 says the reading is valid.
fn below_limit(status: u32) -> Option<f32> {
    (status >> 31 != 0).then_some((status >> 16 & 0x7F) as f32)
}

impl<D: Driver> Processor<D> {
    fn new(registers: Registers<D>) -> Option<Self> {
        let vendor = __cpuid(0);
        let vendor = [vendor.ebx, vendor.edx, vendor.ecx].map(u32::to_le_bytes).concat();
        let name = cpu_name();
        Self::with(registers, model(&vendor, __cpuid(1).eax, &name)?, name)
    }

    fn with(registers: Registers<D>, model: Model, name: String) -> Option<Self> {
        let (cores, times) = (cores(), times());
        cores.first()?;
        let loads = vec![0.0; times.len() + 1];
        let mut cpu = Self { registers, model, name, cores, base: 0.0, cycles: vec![], joules: 0.0, counters: vec![], times, loads };
        let unit = match model {
            Model::Intel => {
                cpu.base = (cpu.msr(PLATFORM) >> 8 & 0xFF) as f64 * 100.0; // measured here: 100.01 MHz of the bus
                ENERGY_UNIT
            }
            Model::Ryzen { zen5, .. } => {
                cpu.base = ryzen_base(cpu.msr(RYZEN_BASE), zen5);
                RYZEN_ENERGY_UNIT
            }
        };
        cpu.joules = 1.0 / (1u32 << (cpu.msr(unit) >> 8 & 0x1F)) as f32;
        let visits: Vec<_> = (0..cpu.cores.len()).map(|i| {
            let _pinned = pin(cpu.cores[i].threads[0]);
            // 0 would show a hot processor as a cold one.
            if model == Model::Intel && let limit @ 1.. = cpu.msr(THERMAL_TARGET) >> 16 & 0xFF {
                cpu.cores[i].limit = limit as f32;
            }
            cpu.visit()
        }).collect();
        cpu.counters = cpu.energies(&visits).into_iter().map(|(index, name, energy)| Counter { index, name, energy, at: Instant::now(), watts: None }).collect();
        cpu.cycles = visits.into_iter().map(|v| v.cycles).collect();
        Some(cpu)
    }

    /// The low half. 0 when it cannot be read, as in the library: no valid temperature, no load.
    fn msr(&self, register: u32) -> u32 {
        self.registers.msr(register).unwrap_or(0) as u32
    }

    /// To the core this thread runs on.
    fn visit(&self) -> Visit {
        let cycles = |[own, base]: [u32; 2]| Some([self.registers.msr(own)?, self.registers.msr(base)?]);
        match self.model {
            Model::Intel => Visit { below: below_limit(self.msr(THERMAL)), state: self.registers.msr(PERFORMANCE).unwrap_or(0), cycles: cycles(CYCLES), energy: 0 },
            Model::Ryzen { .. } => Visit { below: None, state: self.registers.msr(RYZEN_STATE).unwrap_or(0), cycles: cycles(RYZEN_CYCLES), energy: self.msr(RYZEN_CORE_ENERGY) },
        }
    }

    /// Index of the sensor, name and value of every energy counter.
    fn energies(&self, visits: &[Visit]) -> Vec<(usize, &'static str, u32)> {
        match self.model {
            Model::Intel => ENERGY.map(|(index, name, register)| (index, name, self.msr(register))).into(),
            // Counters that start again from 0 at 32 bits can be added up the same way.
            Model::Ryzen { .. } => vec![(0, "CPU Package", self.msr(RYZEN_ENERGY)), (1, "CPU Cores", visits.iter().fold(0, |sum, v| sum.wrapping_add(v.energy)))],
        }
    }

    /// Of a Ryzen and of each of its dies. None: another tool has the bus.
    fn ryzen_temperatures(&self, dies: Option<u32>, above: f32) -> Option<(Option<f32>, Vec<Option<f32>>)> {
        let _lock = MailboxLock::named(w!(r"Global\Access_PCI"), w!("D:(A;;GA;;;WD)"))?;
        let whole = self.registers.smn(RYZEN_THERMAL).filter(|&raw| raw != 0 && raw != u32::MAX).map(|raw| ryzen_celsius(raw) - above);
        let die = |i: u32| self.registers.smn(RYZEN_THERMAL + dies? + i * 4).and_then(die_celsius);
        Some((whole, (0..8).map(die).collect()))
    }

    fn read(&mut self) -> Vec<Sensor> {
        let times = times();
        if let Some(loads) = loads(&self.times, &times) {
            (self.loads, self.times) = (loads, times);
        }
        // One visit to every core instead of the library's three: each of them can wait for a busy core.
        let cores: Vec<Visit> = self.cores.iter().map(|core| {
            std::thread::sleep(Duration::from_millis(1)); // or the reading itself would raise the clocks
            let _pinned = pin(core.threads[0]);
            self.visit()
        }).collect();
        let cycles = std::mem::replace(&mut self.cycles, cores.iter().map(|core| core.cycles).collect());
        for (i, (_, _, energy)) in self.energies(&cores).into_iter().enumerate() {
            let (counter, now) = (&mut self.counters[i], Instant::now());
            let passed = (now - counter.at).as_secs_f32();
            if passed >= 0.01 {
                counter.watts = Some(self.joules * energy.wrapping_sub(counter.energy) as f32 / passed);
                (counter.energy, counter.at) = (energy, now);
            }
        }

        let mut list = vec![];
        let hardware = if self.model == Model::Intel { "/intelcpu/0" } else { "/amdcpu/0" };
        let mut add = |kind, index, name: &str, value| list.push(sensor(hardware, kind, index, name, value));
        let load = |thread: usize| self.loads.get(thread).copied();
        for (i, core) in self.cores.iter().enumerate() {
            for (n, &thread) in core.threads.iter().enumerate() {
                let suffix = if core.threads.len() > 1 { format!(" Thread #{}", n + 1) } else { String::new() };
                add("Load", thread as usize + 2, &format!("CPU Core #{}{suffix}", i + 1), load(thread as usize));
            }
        }
        add("Load", 0, "CPU Total", self.loads.last().copied());
        add("Load", 1, "CPU Core Max", self.loads.split_last().and_then(|(_, threads)| threads.iter().copied().reduce(f32::max)));

        match self.model {
            Model::Intel => {
                let package = { let _pinned = pin(self.cores[0].threads[0]); below_limit(self.msr(PACKAGE_THERMAL)) };
                let count = self.cores.len();
                let temperatures: Vec<Option<f32>> = self.cores.iter().zip(&cores).map(|(core, read)| read.below.map(|below| core.limit - below)).collect();
                let valid = || temperatures.iter().flatten().copied();
                add("Temperature", 0, "Core Max", valid().reduce(f32::max));
                add("Temperature", 1, "Core Average", valid().reduce(|a, b| a + b).map(|sum| sum / count as f32));
                for (i, core) in self.cores.iter().enumerate() {
                    add("Temperature", 2 + i, &core.name, temperatures[i]);
                }
                add("Temperature", 2 + count, "CPU Package", package.map(|below| self.cores[0].limit - below));
                for (i, core) in self.cores.iter().enumerate() {
                    add("Temperature", 3 + count + i, &format!("{} Distance to TjMax", core.name), cores[i].below);
                }
            }
            Model::Ryzen { dies, above, .. } => {
                let (whole, dies) = self.ryzen_temperatures(dies, above).unwrap_or_default();
                add("Temperature", 0, "CPU Package", whole);
                for (i, die) in dies.into_iter().enumerate().filter(|die| die.1.is_some()) {
                    add("Temperature", 1 + i, &format!("CCD{}", i + 1), die);
                }
            }
        }

        for (i, core) in self.cores.iter().enumerate() {
            add("Clock", 1 + i, &core.name, frequency(cycles[i], cores[i].cycles, self.base));
        }
        for counter in &self.counters {
            add("Power", counter.index, counter.name, counter.watts);
        }
        // A voltage that is not there is left out.
        let volts = |state: u64| match self.model {
            Model::Intel => (state >> 32 & 0xFFFF) as f32 / 8192.0,
            Model::Ryzen { volts: true, .. } if state != 0 => 1.55 - (state >> 14 & 0xFF) as f32 * 0.00625,
            Model::Ryzen { .. } => 0.0,
        };
        if self.model == Model::Intel && cores[0].state & 0xFFFF != 0 {
            add("Voltage", 0, "CPU Core", Some(volts(cores[0].state)));
        }
        for (i, core) in self.cores.iter().enumerate() {
            if volts(cores[i].state) > 0.0 {
                add("Voltage", 1 + i, &core.name, Some(volts(cores[i].state)));
            }
        }
        list
    }
}

// ---------------------------------------------------------------- both together

pub struct Board {
    name: String,
    hardware: Vec<Hardware>, // the board, its chip and the processor, without what is not there
    chip: Option<Chip<Lpc>>,
    others: Vec<Found<Lpc>>, // the chips of any other board
    trusted: Option<PathBuf>, // the file with the fans its owner has switched on
    processor: Option<Processor>,
}

/// None: nothing was switched on, or on another board.
fn read_trusted(text: &str, board: &str) -> Option<Vec<Trusted>> {
    let saved: Value = serde_json::from_str(text).ok()?;
    if saved["board"] == board { serde_json::from_value(saved["fans"].clone()).ok() } else { None }
}

/// "ASUS ROG STRIX B650-A" from what the BIOS says, MSI as LibreHardwareMonitor names it. "" when the board has no name.
fn board_name(maker: &str, product: &str) -> String {
    let low = maker.to_lowercase();
    let known = [("micro-star international", "MSI"), ("msi", "MSI"), ("asus", "ASUS"), ("gigabyte", "Gigabyte"), ("asrock", "ASRock")];
    let maker = known.iter().find(|k| low.starts_with(k.0)).map_or(maker, |k| k.1);
    if product.is_empty() { String::new() } else { format!("{maker} {product}").trim().to_string() }
}

fn number(control: &str) -> Res<usize> {
    let number = control.strip_prefix(CHIP).and_then(|rest| rest.strip_prefix("/control/")).and_then(|n| n.parse().ok());
    number.filter(|&n| n < FANS.len()).ok_or_else(|| format!("нет такого кулера: {control}"))
}

/// "ASUS TUF GAMING B760M-PLUS"
pub fn name() -> String {
    let bios = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS");
    let text = |name: &str| bios.as_ref().ok().and_then(|key| key.get_value::<String, _>(name).ok()).unwrap_or_default().trim().to_string();
    board_name(&text("BaseBoardManufacturer"), &text("BaseBoardProduct"))
}

impl Board {
    /// `memory`: the file that remembers the chips of another board. None: look for them again, and leave all fans to the BIOS.
    pub fn open(memory: Option<&Path>) -> Self {
        let name = name();
        let (chip, mut others) = if name == BOARD { (Lpc::open().and_then(Chip::find), vec![]) } else { (None, chips::find(Lpc::open, &name, memory)) };
        let mut processor = Processor::new(Registers::load_msr());
        let trusted = memory.filter(|_| name != BOARD).map(|file| file.with_file_name("board-fans.json"));
        // The curves need the temperature of the processor, and an unknown input of the board cannot stand in for it.
        let measured = processor.as_mut().is_some_and(|p| p.read().iter().any(|s| s.kind == "Temperature" && s.value.is_some()));
        if let Some(list) = trusted.as_ref().filter(|_| measured).and_then(|file| read_trusted(&std::fs::read_to_string(file).ok()?, &name)) {
            others.iter_mut().for_each(|chip| chip.trust(&list));
        }

        let mut hardware = vec![Hardware { kind: "Motherboard", name: name.clone(), ..Default::default() }];
        if chip.is_some() {
            let (parent, sensors) = (Some(name.clone()), chip_sensors());
            hardware.push(Hardware { kind: "SuperIO", name: "Nuvoton NCT6687D".into(), parent, sensors, ..Default::default() });
        }
        // Only what was switched on has controls, the rest cannot be driven by the rules.
        let names: Vec<String> = others.iter().filter_map(Found::name).collect();
        if !names.is_empty() {
            let (parent, sensors) = (Some(name.clone()), chips::sensors(&others, name.starts_with("MSI ")));
            hardware.push(Hardware { kind: "SuperIO", name: names.join(" + "), parent, sensors, ..Default::default() });
        }
        if let Some(processor) = &processor {
            hardware.push(Hardware { kind: "Cpu", name: processor.name.clone(), ..Default::default() });
        }
        let mut board = Self { name, hardware, chip, others, trusted, processor };
        // The temperatures worth showing are chosen by the first values: do not leave without them if another tool has the bus.
        let _ = (0..5).any(|_| board.read_chip(100));
        board.update(false);
        board
    }

    fn sensors(&mut self, kind: &str) -> Option<&mut Vec<Sensor>> {
        self.hardware.iter_mut().find(|h| h.kind == kind).map(|h| &mut h.sensors)
    }

    /// False: the bus is taken, the old values stay.
    fn read_chip(&mut self, timeout: u32) -> bool {
        if self.chip.is_none() {
            let Some(values) = chips::values(&self.others, timeout) else { return false };
            if let Some(sensors) = self.sensors("SuperIO") {
                sensors.iter_mut().zip(values).for_each(|(sensor, value)| sensor.value = value);
            }
            return true;
        }
        let Some(values) = self.chip.as_ref().and_then(|chip| chip.values(timeout)) else { return false };
        if let Some(sensors) = self.sensors("SuperIO") {
            let count = sensors.len();
            fill(sensors, values.unwrap_or_else(|_| vec![None; count]));
        }
        true
    }
}

impl Machine for Board {
    fn update(&mut self, chip: bool) {
        if chip {
            self.read_chip(10);
        }
        if let Some(read) = self.processor.as_mut().map(Processor::read) && let Some(sensors) = self.sensors("Cpu") {
            *sensors = read;
        }
    }

    fn hardware(&self) -> &[Hardware] {
        &self.hardware
    }

    /// Asked without the lock: it is about those who ignore it.
    fn chip_busy(&mut self) -> bool {
        self.chip.as_ref().is_some_and(|chip| chip.pages().busy()) || self.others.iter().any(Found::busy)
    }

    fn set(&mut self, control: &str, percent: f32) -> Res<()> {
        if let Some((chip, fan)) = chips::chosen(&mut self.others, control) {
            return chip.set(fan, percent);
        }
        let fan = number(control)?;
        self.chip.as_mut().ok_or("чип платы не найден")?.set(fan, percent)
    }

    fn release(&mut self, control: &str) -> Res<()> {
        if let Some((chip, fan)) = chips::chosen(&mut self.others, control) {
            return chip.release(fan, 10);
        }
        let fan = number(control)?;
        self.chip.as_mut().map_or(Ok(()), |chip| chip.release(fan, 10))
    }

    fn sent(&self, control: &str) -> Option<f32> {
        if let Some(chip) = &self.chip {
            return chip.taken[number(control).ok()?].as_ref().map(|taken| taken.percent);
        }
        self.others.iter().find_map(|chip| chip.sent(control))
    }

    fn headers(&self) -> Vec<Header> {
        chips::headers(&self.others)
    }

    fn trust(&mut self, fans: &[(String, bool)]) -> Res<()> {
        let file = self.trusted.as_ref().ok_or("этой платой Pulse управляет и так")?;
        if fans.is_empty() {
            return match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let list = fans.iter().map(|(id, pump)| chips::chosen(&mut self.others, id).and_then(|(chip, fan)| chip.proven(fan, *pump)));
        let list = list.collect::<Option<Vec<Trusted>>>().ok_or("сначала проверь разъёмы")?;
        std::fs::write(file, json!({ "board": self.name, "fans": list }).to_string()).map_err(|e| e.to_string())
    }
}

/// Everything as it reads now, for comparing with other tools. The fans are not touched; opening switches the monitoring of the chip on, as
/// every start of Pulse does.
pub fn check() -> Value {
    let start = Instant::now();
    let mut board = Board::open(None);
    let opened = start.elapsed().as_millis() as u64;
    board.update(true);
    std::thread::sleep(Duration::from_secs(1));
    let start = Instant::now();
    board.update(true);
    let updated = start.elapsed().as_millis() as u64;
    // Shows who drives the fans at this moment: a bit of `mode` is a fan set by hand.
    let fans = board.chip.as_ref().and_then(|chip| {
        let _held = Held::take(&chip.bus, 100)?;
        let speeds: Res<Vec<u8>> = (0..FANS.len() as u16).map(|i| chip.read(SPEED + i)).collect();
        Some(json!({ "mode": format!("{:08b}", chip.read(MODE).ok()?), "speeds": speeds.ok()? }))
    });
    // On this PC too: it shows whether the reader for other boards agrees with the one that drives the fans.
    let found = chips::find(Lpc::open, &board.name, None);
    let read = chips::sensors(&found, board.name.starts_with("MSI ")).into_iter().zip(chips::values(&found, 500).unwrap_or_default());
    let others = json!({ "found": found.iter().map(Found::about).collect::<Vec<_>>(),
        "values": read.map(|(s, value)| json!({ "id": s.id, "name": s.name, "value": value })).collect::<Vec<_>>() });
    let hardware: Vec<Value> = board.hardware.iter().map(|h| {
        let sensors: Vec<Value> = h.sensors.iter()
            .map(|s| json!({ "id": s.id, "kind": s.kind, "index": s.index, "name": s.name, "value": s.value })).collect();
        json!({ "kind": h.kind, "name": h.name, "parent": h.parent, "sensors": sensors })
    }).collect();
    json!({ "board": board.name, "chip": board.chip.is_some(), "otherChips": others, "busy": board.chip_busy(), "openMs": opened,
        "updateMs": updated, "fans": fans, "hardware": hardware })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio;
    use std::cell::RefCell;

    const PORT: u16 = 0xA20;

    #[test]
    fn remembers_the_fans_of_one_board() {
        let list = vec![Trusted { id: "/lpc/nct6798d/0/control/1".into(), pump: true, mode: 0x40 }];
        let text = json!({ "board": "ASUS A", "fans": list }).to_string();
        assert_eq!(read_trusted(&text, "ASUS A"), Some(list));
        assert!(read_trusted(&text, "ASUS B").is_none() && read_trusted("{", "ASUS A").is_none() && read_trusted("{\"board\":\"A\",\"fans\":3}", "A").is_none());
    }

    /// The chip behind its ports. Any use of it the real one would not understand is a panic.
    struct Fake(RefCell<State>);

    struct State {
        registers: Vec<u8>,
        id: (u8, u8),
        config: u16, // where it answers
        address: [u16; 2], // read twice
        page: u8,
        index: u8,
        keys: u8, // 2: the configuration mode is open
        device: u8,
        bars: bool,
        slot: usize,
        locked: bool,
        lock: bool, // the mutex can be taken
        time: i64,
        busy_until: i64, // someone else keeps the page register
        calls: usize,
        broken: std::ops::Range<usize>, // calls the driver refuses
        log: Vec<String>, // ports and pauses
        written: Vec<(u16, u8)>,
    }

    fn fake() -> Fake {
        let mut registers = vec![0; 0x1000];
        for fan in 0..8 {
            registers[0x160 + fan] = 100 + fan as u8;
            registers[SPEED as usize + fan] = 60 + fan as u8;
        }
        registers[MODE as usize] = 0b1000_0100; // two fans were set by hand before us
        Fake(RefCell::new(State { registers, id: (0xD5, 0x92), config: 0x2E, address: [PORT; 2], page: FREE, index: 0, keys: 0, device: 0, bars: false, slot: 9,
            locked: false, lock: true, time: 0, busy_until: 0, calls: 0, broken: 0..0, log: vec![], written: vec![] }))
    }

    impl State {
        fn call(&mut self, function: &str, input: &[i64]) -> Option<i64> {
            self.calls += 1;
            if self.broken.contains(&(self.calls - 1)) {
                return None;
            }
            let hex: Vec<String> = input.iter().map(|v| format!("{v:X}")).collect();
            self.log.push(format!("{} {}", function.trim_start_matches("ioctl_"), hex.join(" ")).trim_end().to_string());
            let config = [0x2E, 0x4E].get(self.slot).copied().unwrap_or(0);
            let here = config == self.config;
            let register = (self.page as usize) << 8 | self.index as usize;
            let free = self.time >= self.busy_until;
            Some(match (function, input) {
                ("ioctl_select_slot", &[slot]) => { self.slot = slot as usize; 0 }
                ("ioctl_pio_outb", &[port, value]) if port == config as i64 => {
                    assert!(self.locked);
                    self.keys = if value == 0x87 { self.keys + 1 } else { assert_eq!(value, 0xAA); 0 };
                    0
                }
                ("ioctl_superio_inb" | "ioctl_superio_inw", _) if !here => 0xFFFF,
                ("ioctl_superio_inb", &[0x20]) => { assert_eq!(self.keys, 2); self.id.0 as i64 }
                ("ioctl_superio_inb", &[0x21]) => { assert_eq!(self.keys, 2); self.id.1 as i64 }
                ("ioctl_superio_outb", &[7, device]) => { assert_eq!(self.keys, 2); self.device = device as u8; 0 }
                ("ioctl_superio_inw", &[0x60]) => {
                    assert_eq!((self.keys, self.device), (2, 0x0B));
                    self.address.swap(0, 1);
                    self.address[1] as i64
                }
                ("ioctl_find_bars", &[]) => { assert_eq!(self.keys, 2); self.bars = true; 0 }
                ("ioctl_pio_inb", &[port]) => {
                    assert!(self.bars);
                    match port as u16 - self.address[0] {
                        PAGE => if free { self.page as i64 } else { 3 },
                        DATA => { assert!(self.locked && self.page != FREE); self.registers[register] as i64 }
                        other => panic!("reads port {other}"),
                    }
                }
                ("ioctl_pio_outb", &[port, value]) => {
                    assert!(self.bars && self.locked && self.keys == 0);
                    let value = value as u8;
                    match port as u16 - self.address[0] {
                        PAGE => { self.busy_until = 0; self.page = value }
                        INDEX => self.index = value,
                        DATA => {
                            assert!(matches!(register, 0x180 | 0x1BB..=0x1BF | 0xA00 | 0xA01 | 0xA28..=0xA2F), "writes {register:X}");
                            self.registers[register] = value;
                            self.written.push((register as u16, value));
                        }
                        other => panic!("writes port {other}"),
                    }
                    0
                }
                other => panic!("{other:?}"),
            })
        }
    }

    impl Driver for &Fake {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            let result = self.0.borrow_mut().call(function, input);
            if let (Some(value), Some(output)) = (result, output.first_mut()) {
                *output = value;
            }
            result.is_some()
        }
    }

    impl Bus for &Fake {
        fn lock(&self, timeout: u32) -> bool {
            let mut state = self.0.borrow_mut();
            assert!(!state.locked);
            state.locked = state.lock;
            if !state.lock {
                state.time += timeout as i64;
            }
            state.locked
        }
        fn unlock(&self) {
            assert!(std::mem::take(&mut self.0.borrow_mut().locked));
        }
        fn sleep(&self, ms: u64) {
            let mut state = self.0.borrow_mut();
            state.time += ms as i64;
            state.log.push(format!("sleep {ms}"));
        }
        fn now(&self) -> i64 {
            self.0.borrow().time
        }
    }

    impl Fake {
        fn taken_log(&self) -> Vec<String> {
            std::mem::take(&mut self.0.borrow_mut().log)
        }
        fn written(&self) -> Vec<(u16, u8)> {
            std::mem::take(&mut self.0.borrow_mut().written)
        }
        /// The settings of the fans: the bits and the speeds.
        fn fans(&self) -> (u8, Vec<u8>) {
            let state = self.0.borrow();
            (state.registers[MODE as usize], state.registers[SPEED as usize..][..8].to_vec())
        }
    }

    // One access as the library does it.
    fn read_log(register: u16) -> Vec<String> {
        vec!["pio_inb A24".into(), format!("pio_outb A24 {:X}", register >> 8), format!("pio_outb A25 {:X}", register & 0xFF), "pio_inb A26".into(), "pio_outb A24 FF".into()]
    }
    fn write_log(register: u16, value: u8) -> Vec<String> {
        let mut log = read_log(register);
        log[3] = format!("pio_outb A26 {value:X}");
        log
    }

    #[test]
    fn finds_the_chip_as_the_library_does() {
        let fake = fake();
        let chip = Chip::find(&fake).unwrap();
        assert_eq!(chip.port, PORT);
        let mut expected: Vec<String> = ["select_slot 0", "pio_outb 2E 87", "pio_outb 2E 87", "superio_inb 20", "superio_inb 21", "find_bars", "superio_outb 7 B",
            "superio_inw 60", "sleep 1", "superio_inw 60", "pio_outb 2E AA"].map(String::from).into();
        expected.extend(read_log(0x180));
        expected.extend(write_log(0x180, 0x80));
        expected.extend((0..5).flat_map(|i| write_log(0x1BB + i, 0x61 + i as u8)));
        assert_eq!(fake.taken_log(), expected);
        drop(chip);
        assert_eq!(fake.taken_log(), [""; 0]); // nothing was set, nothing to give back

        // The monitoring is on already: only the voltage inputs.
        fake.0.borrow_mut().written.clear();
        Chip::find(&fake).unwrap();
        assert_eq!(fake.written(), [(0x1BB, 0x61), (0x1BC, 0x62), (0x1BD, 0x63), (0x1BE, 0x64), (0x1BF, 0x65)]);
    }

    #[test]
    fn leaves_everything_else_alone() {
        let absent = |change: fn(&mut State)| {
            let fake = fake();
            change(&mut fake.0.borrow_mut());
            assert!(Chip::find(&fake).is_none());
            let state = fake.0.borrow();
            assert!(state.written.is_empty() && state.keys == 0 && !state.locked && state.page == FREE);
        };
        absent(|s| s.id = (0xD4, 0x50));
        absent(|s| s.id = (0xD5, 0x91));
        absent(|s| s.config = 0x6E);
        absent(|s| s.address = [PORT, PORT + 0x10]);
        absent(|s| s.address = [0; 2]);
        absent(|s| s.address = [0xFFFF; 2]);
        absent(|s| s.address = [PORT + 5; 2]);
        absent(|s| s.lock = false);
        let fake = fake();
        fake.0.borrow_mut().config = 0x4E;
        assert_eq!(Chip::find(&fake).unwrap().port, PORT);
    }

    #[test]
    fn drives_a_fan_as_the_library_does() {
        let fake = fake();
        let mut chip = Chip::find(&fake).unwrap();
        fake.taken_log();
        chip.set(3, 40.0).unwrap();
        let change = |mode: u8, speed: u8| [write_log(0xA01, 0x80), vec!["sleep 50".into()], read_log(0xA00), write_log(0xA00, mode), write_log(0xA2B, speed),
            write_log(0xA01, 0x40), vec!["sleep 50".into()]].concat();
        assert_eq!(fake.taken_log(), [read_log(0xA2B), change(0b1000_1100, 102)].concat());
        chip.set(3, 100.0).unwrap(); // the settings of the BIOS are saved only once
        assert_eq!(fake.taken_log(), change(0b1000_1100, 255));
        assert_eq!(chip.taken[3].as_ref().unwrap().percent, 100.0);

        chip.release(3, 10).unwrap();
        assert_eq!(fake.taken_log(), [read_log(0xA00), write_log(0xA00, 0b1000_0100), write_log(0xA01, 0x80), vec!["sleep 50".into()], write_log(0xA2B, 63),
            write_log(0xA01, 0x40), vec!["sleep 50".into()]].concat());
        assert!(chip.taken[3].is_none());
        chip.release(3, 10).unwrap();
        assert_eq!(fake.taken_log(), [""; 0]);

        // One left set by hand by a Pulse that was killed goes to the BIOS too. The other one was never ours.
        chip.set(2, 0.0).unwrap();
        drop(chip);
        assert_eq!(fake.fans(), (0b1000_0000, (60..68).collect()));
        for percent in [-1.0, 100.1, f32::NAN, f32::INFINITY] {
            fake.0.borrow_mut().written.clear();
            assert!(Chip::find(&fake).unwrap().set(0, percent).is_err());
            assert_eq!(fake.written().len(), 5);
        }
    }

    #[test]
    fn writes_only_to_known_registers() {
        let all = (0..=255).flat_map(|v| [Write::Monitoring(v), Write::Input(v), Write::Mode(v), Write::Request, Write::Complete].into_iter()
            .chain((0..20).map(move |fan| Write::Speed(fan, v))));
        for write in all {
            assert!(match write.raw() {
                (0x180, value) => value & 0x80 != 0,
                (register @ 0x1BB..=0x1BF, value) => value as u16 == register - 0x1BB + 0x61,
                (0xA01, value) => value == 0x80 || value == 0x40,
                (register, _) => register == 0xA00 || (0xA28..=0xA2F).contains(&register),
            });
        }
    }

    #[test]
    fn waits_for_a_busy_chip_then_forces_it() {
        let fake = fake();
        let chip = Chip::find(&fake).unwrap();
        let held = Held::take(&chip.bus, 10).unwrap();
        let start = fake.0.borrow().time;
        fake.0.borrow_mut().busy_until = start + 30;
        fake.taken_log();
        assert_eq!(chip.read(SPEED).unwrap(), 60);
        assert_eq!(fake.0.borrow().time, start + 30);
        assert_eq!(fake.taken_log().iter().filter(|l| *l == "pio_outb A24 FF").count(), 1);
        fake.0.borrow_mut().busy_until = i64::MAX;
        assert_eq!(chip.read(SPEED).unwrap(), 60);
        assert_eq!(fake.0.borrow().time, start + 30 + 501);
        assert_eq!(fake.taken_log().iter().filter(|l| *l == "pio_outb A24 FF").count(), 2);
        drop(held);
    }

    #[test]
    fn reads_the_sensors() {
        let fake = fake();
        {
            let registers = &mut fake.0.borrow_mut().registers;
            for (at, bytes) in [(0x120, [0x3F, 0x80]), (0x122, [0x3E, 0x90]), (0x124, [0x4B, 0x0F]), (0x100, [45, 0x80]), (0x10A, [0xD8, 0]), (0x142, [0x0A, 0xF0])] {
                registers[at..at + 2].copy_from_slice(&bytes);
            }
        }
        let chip = Chip::find(&fake).unwrap();
        let mut sensors = chip_sensors();
        fill(&mut sensors, chip.values(10).unwrap().unwrap());
        let value = |id: &str| sensors.iter().find(|s| s.id == format!("{CHIP}/{id}")).map(|s| (s.name.as_str(), s.value.unwrap()));
        assert_eq!(value("voltage/0"), Some(("+12V", 0.001f32 * 1016.0 * 12.0)));
        assert_eq!(value("voltage/1"), Some(("+5V", 0.001f32 * 1001.0 * 5.0)));
        assert_eq!(value("voltage/2"), Some(("Vcore", 1.2)));
        assert_eq!(value("temperature/0"), Some(("CPU", 45.5)));
        assert_eq!(value("temperature/5"), Some(("PCIe x1", -40.0)));
        assert_eq!(value("fan/1"), Some(("Pump Fan", 2800.0)));
        assert_eq!(value("control/7"), Some(("System Fan #6", 42.0)));
        assert_eq!(sensors.len(), 8 + 14 + 7 + 8);
        fake.0.borrow_mut().lock = false;
        assert!(chip.values(10).is_none());
    }

    /// Whatever call the driver refuses, and for how long: nothing is written before the old settings are known, and once it works again
    /// everything is as the BIOS had it.
    #[test]
    fn gives_everything_back_after_any_failure() {
        for length in [1, 2, 7, 40] {
            for first in 0..150 {
                let fake = fake();
                let mut chip = Chip::find(&fake).unwrap();
                let before = fake.fans();
                fake.written();
                let start = fake.0.borrow().calls;
                fake.0.borrow_mut().broken = start + first..start + first + length;
                let work = |chip: &mut Chip<&Fake>| -> Res<()> {
                    chip.set(1, 80.0)?;
                    chip.set(4, 30.0)?;
                    chip.set(1, 20.0)?;
                    chip.release(4, 10)
                };
                let result = work(&mut chip);
                assert!(result.is_err() || first >= 40);
                let untouched = chip.taken.iter().all(Option::is_none) && result.is_err();
                if untouched {
                    assert_eq!(fake.written(), []);
                }
                fake.0.borrow_mut().broken = 0..0;
                drop(chip);
                assert_eq!(fake.fans(), before, "{first} {length}");
                let state = fake.0.borrow();
                // A page register the driver refused to free is freed by the next access, if there is one.
                assert!(state.registers[0xA01] != 0x80 && (state.page == FREE || untouched) && !state.locked, "{first} {length}");
            }
        }
    }

    #[test]
    fn does_nothing_without_the_lock() {
        let fake = fake();
        let mut chip = Chip::find(&fake).unwrap();
        fake.written();
        fake.0.borrow_mut().lock = false;
        chip.set(0, 50.0).unwrap();
        assert!(chip.taken[0].is_none() && fake.written().is_empty());
        fake.0.borrow_mut().lock = true;
        chip.set(0, 50.0).unwrap();
        fake.0.borrow_mut().lock = false;
        chip.set(0, 90.0).unwrap();
        chip.release(0, 10).unwrap();
        assert_eq!(chip.taken[0].as_ref().unwrap().percent, 50.0); // still known as ours, at the speed it really has
        fake.0.borrow_mut().lock = true;
        drop(chip);
        assert_eq!(fake.fans(), (0b1000_0100, (60..68).collect()));
    }

    #[test]
    fn names_the_board() {
        assert_eq!(board_name("Micro-Star International Co., Ltd.", "MEG Z790 ACE (MS-7D86)"), BOARD);
        assert_eq!(board_name("ASUSTeK COMPUTER INC.", "ROG STRIX B650-A"), "ASUS ROG STRIX B650-A");
        assert_eq!(board_name("Gigabyte Technology Co., Ltd.", "B650 AORUS"), "Gigabyte B650 AORUS");
        assert_eq!(board_name("BIOSTAR Group", "B550"), "BIOSTAR Group B550");
        assert_eq!(board_name("ASRock", ""), "");
    }

    #[test]
    fn knows_its_controls() {
        assert_eq!(number("/lpc/nct6687d/0/control/7"), Ok(7));
        for other in ["/lpc/nct6687d/0/control/8", "/lpc/nct6687d/0/control/", "/lpc/nct6687d/0/fan/1", "/lpc/nct6687dr/0/control/1", "/lpc/nct6687d/0/control/-1", ""] {
            assert!(number(other).is_err());
        }
    }

    #[test]
    fn reads_the_processor() {
        let mask = || unsafe { let mask = SetThreadAffinityMask(GetCurrentThread(), 1); SetThreadAffinityMask(GetCurrentThread(), mask); mask };
        let before = mask();
        let fake = pawnio::tests::Fake { fixed: vec![(PLATFORM, 34 << 8), (ENERGY_UNIT, 14 << 8), (THERMAL_TARGET, 100 << 16), (THERMAL, 1 << 31 | 58 << 16),
            (PACKAGE_THERMAL, 1 << 31 | 40 << 16), (PERFORMANCE, 9830 << 32 | 55 << 8 | 1), (CYCLES[0], 5_498_000), (CYCLES[1], 3_400_000), (0x611, 5)], ..Default::default() };
        let Some(mut cpu) = Processor::new(pawnio::tests::processor(&fake)) else { return }; // another processor
        std::thread::sleep(Duration::from_millis(20));
        cpu.cycles.fill(Some([0, 0]));
        let sensors = cpu.read();
        assert_eq!(mask(), before);
        assert!(fake.written.borrow().is_empty());
        let value = |id: &str| sensors.iter().find(|s| s.id == format!("/intelcpu/0/{id}")).map(|s| (s.name.as_str(), s.value.unwrap()));
        assert_eq!(value("temperature/0"), Some(("Core Max", 42.0)));
        assert_eq!(value("temperature/1"), Some(("Core Average", 42.0)));
        assert_eq!(value("temperature/2"), Some(("P-Core #1", 42.0)));
        assert_eq!(value("voltage/0"), Some(("CPU Core", 9830.0 / 8192.0)));
        assert_eq!(value("power/0"), Some(("CPU Package", 0.0)));
        assert_eq!(value("clock/1"), Some(("P-Core #1", 5498.0)));
        assert_eq!(frequency(Some([500, 100]), Some([5, 1]), 3400.0), None, "the counters began again");
        if cpu.cores.len() == 16 {
            assert_eq!(value("temperature/18"), Some(("CPU Package", 60.0)));
            assert_eq!(value("temperature/34"), Some(("E-Core #8 Distance to TjMax", 58.0)));
        }
        let mut ids: Vec<&str> = sensors.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), sensors.len());
    }

    #[test]
    fn knows_the_processors() {
        let intel = |id| model(b"GenuineIntel", id, "");
        // i7-6700K, i9-10900K, i9-11900K, i5-12400, i7-13700K, Core Ultra 7 155H, Core Ultra 9 285K.
        for id in [0x506E3, 0xA0655, 0xA0671, 0x90672, 0xB0671, 0xA06A4, 0xC0662] {
            assert_eq!(intel(id), Some(Model::Intel), "{id:X}");
        }
        assert_eq!(intel(0x306C3), None); // 4th generation
        let ryzen = |id, name| match model(b"AuthenticAMD", id, name) {
            Some(Model::Ryzen { zen5, volts, dies, above }) => (zen5, volts, dies, above),
            other => panic!("{other:?}"),
        };
        assert_eq!(ryzen(0x800F82, "AMD Ryzen 7 2700X Eight-Core Processor"), (false, true, Some(0x154), 10.0));
        assert_eq!(ryzen(0x870F10, "AMD Ryzen 5 3600 6-Core Processor"), (false, true, Some(0x154), 0.0));
        assert_eq!(ryzen(0xA20F12, "AMD Ryzen 7 5800X3D 8-Core Processor"), (false, true, Some(0x154), 0.0));
        assert_eq!(ryzen(0xA60F12, "AMD Ryzen 7 7800X3D 8-Core Processor"), (false, false, Some(0x308), 0.0));
        assert_eq!(ryzen(0xB40F40, "AMD Ryzen 7 9800X3D 8-Core Processor"), (true, false, Some(0x308), 0.0));
        assert_eq!(model(b"AuthenticAMD", 0x600F20, "AMD FX-8350"), None);
        assert_eq!(model(b"GenuineIntel", 0xA20F12, ""), None);
    }

    #[test]
    fn reads_a_ryzen() {
        let fake = pawnio::tests::Fake { fixed: vec![(RYZEN_BASE, 8 << 8 | 0x88), (RYZEN_ENERGY_UNIT, 16 << 8), (RYZEN_STATE, 40 << 14 | 8 << 8 | 0x88),
            (RYZEN_CYCLES[0], 4_500_000), (RYZEN_CYCLES[1], 3_400_000), (0x59800, (49 + 61) * 8 << 21 | 1 << 19),
            (0x59954, 1 << 11 | (49 + 55) * 8), (0x59958, (49 + 90) * 8), (0x5995C, 0xFFFF_FFFF)], ..Default::default() };
        let read = |model| {
            let Some(mut cpu) = Processor::with(pawnio::tests::processor(&fake), model, "Ryzen".into()) else { return None };
            std::thread::sleep(Duration::from_millis(20));
            cpu.cycles.fill(Some([0, 0]));
            Some((cpu.base, cpu.read()))
        };
        let Some((base, sensors)) = read(Model::Ryzen { zen5: false, volts: true, dies: Some(0x154), above: 0.0 }) else { return };
        assert_eq!(base, 3400.0);
        let value = |id: &str| sensors.iter().find(|s| s.id == format!("/amdcpu/0/{id}")).and_then(|s| s.value);
        assert_eq!((value("temperature/0"), value("clock/1"), value("voltage/1"), value("power/0")), (Some(61.0), Some(4500.0), Some(1.3), Some(0.0)));
        // The second die is not marked as there, the third did not answer.
        let dies: Vec<_> = sensors.iter().filter(|s| s.name.starts_with("CCD")).map(|s| (s.name.as_str(), s.value)).collect();
        assert_eq!(dies, [("CCD1", Some(55.0))]);
        let (_, sensors) = read(Model::Ryzen { zen5: true, volts: false, dies: None, above: 10.0 }).unwrap();
        assert_eq!(sensors.iter().filter(|s| s.kind == "Temperature").map(|s| s.value).collect::<Vec<_>>(), [Some(51.0)]);
        assert!(!sensors.iter().any(|s| s.kind == "Voltage"));
        assert!(fake.written.borrow().is_empty());
        assert_eq!((ryzen_base(0x2D0, true), ryzen_base(0x88, false)), (3600.0, 0.0));
    }

    #[test]
    fn counts_the_load() {
        let old = [[0, 0], [1000, 5000]];
        assert_eq!(loads(&old, &[[750_000, 1_000_000], [1000, 1_005_000]]), Some(vec![25.0, 100.0, 62.5]));
        assert_eq!(loads(&old, &[[333_333, 1_000_000], [2_001_000, 1_005_000]]).unwrap()[..2], [66.67, 0.0]); // idle for longer than there was time
        assert_eq!(loads(&old, &[[0, 1_000_000], [1000, 104_999]]), None);
        assert_eq!(loads(&old, &[]), None);
    }

    #[test]
    fn reads_the_thermal_status() {
        assert_eq!(below_limit(0x8842_0000), Some(66.0));
        assert_eq!(below_limit(0x0842_0000), None);
    }
}
