//! GeForce cards from GTX 1000 on: the only place that writes to them. The curve and the memory go through NvAPI, the power limit and the fans through NVML.
//! NVIDIA does not document the curve: the numbers and offsets are those of simple-nvidia-undervolt (MIT). Read on an RTX 5070 Ti.
use crate::cards::{Block, NvApi, library};
use crate::shared::Res;
use crate::tuning::{Card, Limits, State};
use serde_json::{Value, json};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::GetProcAddress;
use windows::core::{PCSTR, s, w};

// NvAPI, only reading.
const ARCHITECTURE: u32 = 0xD826_5D24;
const CLOCKS: u32 = 0xDCB6_16C3;
const PSTATES: u32 = 0x6FF8_1213;
const VOLTAGE: u32 = 0x465F_9BCF;
const CURVE_MASK: u32 = 0x507B_4B59;
const CURVE: u32 = 0x2153_7AD4;
const OFFSETS: u32 = 0x23F1_B133;
// NvAPI, writing. The structure of SET_PSTATES has a field that raises the voltage: it is always sent as zero.
const SET_PSTATES: u32 = 0x0F4D_AE6B;
const SET_OFFSETS: u32 = 0x0733_E009;

/// mV and MHz on top for the three ready undervolts, from what owners report: about 2700 MHz at 900..950 mV on an RTX 5070 Ti, 1800..1900 at 850..925 on RTX 30.
const MODERN: [[i32; 2]; 3] = [[975, 75], [925, 200], [900, 300]];
const OLDER: [[i32; 2]; 3] = [[925, 50], [900, 100], [850, 150]];

const PASCAL: u32 = 0x130;
const ADA: u32 = 0x190;

// Sizes of the structures in words.
const MASK_WORDS: usize = 1547;
const CURVE_WORDS: usize = 1802;
const OFFSET_WORDS: usize = 2312;
const PSTATE_WORDS: usize = 1829;

// From this word on 7 for each point: kind (0 = core), clock, voltage in uV at the second to fourth of them.
const FIRST_POINT: usize = 16;
// The offset of point `i` is in entry `i - 1`; the first point has none.
fn offset_word(point: usize) -> usize {
    25 + (point - 1) * 9 + 6
}

type Count = unsafe extern "C" fn(usize, *mut u32) -> i32;
type Pair = unsafe extern "C" fn(usize, *mut u32, *mut u32) -> i32;
type OfFan = unsafe extern "C" fn(usize, u32, *mut u32) -> i32;
type Degrees = unsafe extern "C" fn(usize, u32, *mut u32) -> i32;
type Order = unsafe extern "C" fn(usize, u32) -> i32;
type OrderFan = unsafe extern "C" fn(usize, u32, u32) -> i32;

/// The functions of nvml.dll. The fans are there from driver 520 on.
struct Nvml {
    device: usize,
    pci: String,
    temperature: Degrees,
    power: Count,
    usage: Count,
    factory_power: Count,
    power_range: Pair,
    set_power: Order,
    fans: Option<Fans>,
}

struct Fans {
    count: u32,
    range: [u32; 2],
    target: OfFan,
    policy: OfFan,
    set: OrderFan,
    set_policy: OrderFan,
    release: Order,
}

/// # Safety
/// `F` is the type of this function's pointer.
unsafe fn function<F: Copy>(dll: HMODULE, name: PCSTR) -> Option<F> {
    unsafe { GetProcAddress(dll, name) }.map(|f| unsafe { std::mem::transmute_copy(&f) })
}

fn ok(status: i32, what: &str) -> Res<()> {
    if status == 0 { Ok(()) } else { Err(format!("{what}: драйвер NVIDIA ответил ошибкой {status}")) }
}

impl Nvml {
    /// NVML is never shut down here: the driver counts the starts, and the card is in use until Pulse ends.
    fn open(bus: Option<u32>) -> Option<Self> {
        unsafe {
            let dll = library(w!("nvml.dll"))?;
            let start: unsafe extern "C" fn() -> i32 = function(dll, s!("nvmlInit_v2"))?;
            if start() != 0 {
                return None;
            }
            let by_bus: unsafe extern "C" fn(*const u8, *mut usize) -> i32 = function(dll, s!("nvmlDeviceGetHandleByPciBusId_v2"))?;
            let mut device = 0;
            if by_bus(format!("0000:{:02X}:00.0\0", bus?).as_ptr(), &mut device) != 0 {
                return None;
            }
            // nvmlPciInfo_t: 16 letters, then domain, bus, device, both numbers of the hardware ID.
            let place: unsafe extern "C" fn(usize, *mut u32) -> i32 = function(dll, s!("nvmlDeviceGetPciInfo_v3"))?;
            let mut info = [0u32; 32];
            let known = place(device, info.as_mut_ptr()) == 0;
            Some(Self {
                device,
                pci: if known { format!("VEN_{:04X}&DEV_{:04X}&SUBSYS_{:08X}", info[7] & 0xFFFF, info[7] >> 16, info[8]) } else { String::new() },
                temperature: function(dll, s!("nvmlDeviceGetTemperature"))?,
                power: function(dll, s!("nvmlDeviceGetPowerManagementLimit"))?,
                usage: function(dll, s!("nvmlDeviceGetPowerUsage"))?,
                factory_power: function(dll, s!("nvmlDeviceGetPowerManagementDefaultLimit"))?,
                power_range: function(dll, s!("nvmlDeviceGetPowerManagementLimitConstraints"))?,
                set_power: function(dll, s!("nvmlDeviceSetPowerManagementLimit"))?,
                fans: Fans::open(dll, device),
            })
        }
    }

    fn power(&self) -> u32 {
        let mut power = 0;
        if unsafe { (self.power)(self.device, &mut power) } == 0 { power } else { 0 }
    }
}

impl Fans {
    fn open(dll: HMODULE, device: usize) -> Option<Self> {
        unsafe {
            let (number, range): (Count, Pair) = (function(dll, s!("nvmlDeviceGetNumFans"))?, function(dll, s!("nvmlDeviceGetMinMaxFanSpeed"))?);
            let (mut count, mut least, mut most) = (0, 0, 0);
            if number(device, &mut count) != 0 || count == 0 || range(device, &mut least, &mut most) != 0 || most == 0 || least > most || most > 100 {
                return None;
            }
            Some(Self {
                count,
                range: [least, most],
                target: function(dll, s!("nvmlDeviceGetTargetFanSpeed"))?,
                policy: function(dll, s!("nvmlDeviceGetFanControlPolicy_v2"))?,
                set: function(dll, s!("nvmlDeviceSetFanSpeed_v2"))?,
                set_policy: function(dll, s!("nvmlDeviceSetFanControlPolicy"))?,
                release: function(dll, s!("nvmlDeviceSetDefaultFanSpeed_v2"))?,
            })
        }
    }

    /// The speed somebody asked for, None while the driver drives all of them.
    fn driven(&self, device: usize) -> Option<u32> {
        (0..self.count).find_map(|fan| {
            let (mut policy, mut target) = (0, 0);
            let manual = unsafe { (self.policy)(device, fan, &mut policy) } == 0 && policy != 0;
            (manual && unsafe { (self.target)(device, fan, &mut target) } == 0).then_some(target)
        })
    }
}

pub struct GeForce {
    api: NvApi,
    handle: usize,
    nvml: Nvml,
    limits: Limits,
    mask: [u32; 8], // the points this card has: the driver refuses a question about others
    units: i32,     // of the curve in one kHz: 2 on GTX 1000
    name: String,
}

impl GeForce {
    // shortcut: only the first card, until somebody with two of them asks for more
    pub fn open() -> Res<Self> {
        let api = NvApi::open().ok_or("нет драйвера NVIDIA")?;
        let handle = api.cards().first().ok_or("видеокарта NVIDIA не найдена")?.0;
        let architecture = api.ask::<4>(ARCHITECTURE, handle, 2, 0).map_or(0, |a| a[1]);
        if architecture != 0 && architecture < PASCAL {
            return Err("эта видеокарта старше GTX 1000: кривой напряжения у неё нет".into());
        }
        let mask = api.ask::<MASK_WORDS>(CURVE_MASK, handle, 1, 0).ok_or("драйвер не даёт настраивать эту видеокарту")?;
        let nvml = Nvml::open(api.bus(handle)).ok_or("драйвер NVIDIA не отвечает (NVML)")?;
        let mut card = Self { name: api.name(handle), api, handle, nvml, limits: Limits::default(), mask: mask[1..9].try_into().unwrap_or_default(),
            units: if architecture == PASCAL { 2 } else { 1 }, };
        card.limits = card.read_limits()?;
        card.limits.undervolt = if architecture >= ADA { MODERN } else { OLDER };
        Ok(card)
    }

    fn read_limits(&self) -> Res<Limits> {
        let states = self.ask::<PSTATE_WORDS>(PSTATES, 0)?;
        let clock = |domain: u32| pstate_clock(&states, domain).ok_or("драйвер не говорит, насколько можно менять частоты");
        let ([_, core_least, core_most, _], [_, memory_least, memory_most, _]) = (clock(0)?, clock(4)?);
        let (mut least, mut most, mut factory) = (0, 0, 0);
        let known = unsafe {
            (self.nvml.power_range)(self.nvml.device, &mut least, &mut most) == 0 && (self.nvml.factory_power)(self.nvml.device, &mut factory) == 0
        };
        Ok(Limits {
            core: [core_least / 1000, core_most / 1000],
            memory: [memory_least / 1000, memory_most / 1000],
            // Only for the page.
            core_clock: self.api.ask::<66>(CLOCKS, self.handle, 2, 2).filter(|c| c[2] & 1 != 0).map_or(0, |c| c[3] as i32 / 1000),
            memory_clock: self.factory_memory()?,
            power: if known { [least, factory, most] } else { [0; 3] },
            fan: self.nvml.fans.as_ref().map(|fans| fans.range),
            ..Default::default()
        })
    }

    fn factory_memory(&self) -> Res<i32> {
        const FACTORY: u32 = 1;
        const MEMORY: usize = 4;
        let clocks = self.api.ask::<66>(CLOCKS, self.handle, 2, FACTORY).filter(|c| c[2 + MEMORY * 2] & 1 != 0).ok_or("драйвер не говорит частоту памяти")?;
        Ok(clocks[3 + MEMORY * 2] as i32 / 1000)
    }

    fn ask<const N: usize>(&self, id: u32, second: u32) -> Res<[u32; N]> {
        self.api.ask::<N>(id, self.handle, 1, second).ok_or_else(|| "драйвер NVIDIA не отвечает".into())
    }

    /// A question or an order about the points of this card.
    fn points<const N: usize>(&self, id: u32, data: &mut Block<N>) -> i32 {
        data.0[0] = size_of::<[u32; N]>() as u32 | 1 << 16;
        data.0[1..9].copy_from_slice(&self.mask);
        self.api.fill(id, self.handle, data)
    }

    fn offsets(&self) -> Res<Box<Block<OFFSET_WORDS>>> {
        let mut data = Box::new(Block([0; OFFSET_WORDS]));
        ok(self.points(OFFSETS, &mut data), "Кривая карты")?;
        Ok(data)
    }
}

/// Offset, its limits and the clock itself, in kHz, of the fastest state.
fn pstate_clock(data: &[u32; PSTATE_WORDS], domain: u32) -> Option<[i32; 4]> {
    const FASTEST: u32 = 0;
    let states = data[5..].chunks_exact(114).take(data[2] as usize);
    let clock = states.filter(|state| state[0] == FASTEST).find_map(|state| state[2..].chunks_exact(11).take((data[3] as usize).min(8)).find(|clock| clock[0] == domain))?;
    Some([clock[3], clock[4], clock[5], clock[6]].map(|v| v as i32))
}

/// mV and MHz of the points of the core: they come first, their voltage rises.
fn decode(data: &[u32; CURVE_WORDS], units: i32) -> Vec<[i32; 2]> {
    let mut before = 0;
    data[FIRST_POINT..].chunks_exact(7).take(254).map(|point| [point[1], point[2], point[3]].map(|v| v as i32)).take_while(|&[kind, _, voltage]| {
        kind == 0 && (300_000..=1_300_000).contains(&voltage) && voltage > std::mem::replace(&mut before, voltage)
    }).map(|[_, clock, voltage]| [voltage / 1000, clock.max(0) / (1000 * units)]).collect()
}

impl Card for GeForce {
    fn name(&self) -> &str {
        &self.name
    }

    fn pci(&self) -> String {
        self.nvml.pci.clone()
    }

    fn live(&self) -> Value {
        let clocks = self.api.ask::<66>(CLOCKS, self.handle, 2, 0);
        let volts = self.api.ask::<19>(VOLTAGE, self.handle, 1, 0).map(|rails| rails[10] as f64 / 1e6);
        let mut watts = 0;
        let known = unsafe { (self.nvml.usage)(self.nvml.device, &mut watts) } == 0;
        json!({ "clock": clocks.map(|c| c[3] / 1000), "volts": volts, "watts": known.then_some(watts / 1000) })
    }

    fn limits(&self) -> &Limits {
        &self.limits
    }

    fn state(&mut self) -> Res<State> {
        let mut data = Box::new(Block([0; CURVE_WORDS]));
        ok(self.points(CURVE, &mut data), "Кривая карты")?;
        let curve = decode(&data.0, self.units);
        let offsets = self.offsets()?;
        let deltas = (0..curve.len()).map(|i| if i == 0 { 0 } else { offsets.0[offset_word(i)] as i32 / self.units }).collect();
        let states = self.ask::<PSTATE_WORDS>(PSTATES, 0)?;
        let memory = pstate_clock(&states, 4).ok_or("драйвер не говорит частоту памяти")?[3] / 1000 - self.limits.memory_clock;
        Ok(State { curve, deltas, memory, power: if self.limits.power[1] == 0 { 0 } else { self.nvml.power() }, fan: self.nvml.fans.as_ref().and_then(|fans| fans.driven(self.nvml.device)) })
    }

    fn temperature(&mut self) -> Res<f32> {
        const CORE: u32 = 0;
        let mut degrees = 0;
        ok(unsafe { (self.nvml.temperature)(self.nvml.device, CORE, &mut degrees) }, "Температура карты")?;
        Ok(degrees as f32)
    }

    fn set_memory(&mut self, mhz: i32) -> Res<()> {
        if !(self.limits.memory[0]..=self.limits.memory[1]).contains(&mhz) {
            return Err("частота памяти вне пределов карты".into());
        }
        ok(self.api.fill(SET_PSTATES, self.handle, &mut memory_order(mhz)), "Частота памяти")
    }

    fn set_deltas(&mut self, khz: &[i32]) -> Res<()> {
        let mut data = self.offsets()?; // the rest of the table goes back as it was
        let mut kinds = Box::new(Block([0; CURVE_WORDS]));
        ok(self.points(CURVE, &mut kinds), "Кривая карты")?;
        if decode(&kinds.0, self.units).len() != khz.len() {
            return Err("кривая карты изменилась, попробуйте ещё раз".into());
        }
        for (i, &delta) in khz.iter().enumerate().skip(1) {
            data.0[offset_word(i)] = (delta * self.units) as u32;
        }
        ok(self.points(SET_OFFSETS, &mut data), "Кривая карты")
    }

    fn set_power(&mut self, mw: u32) -> Res<()> {
        if !(self.limits.power[0]..=self.limits.power[2]).contains(&mw) {
            return Err("лимит мощности вне пределов карты".into());
        }
        const NOT_SUPPORTED: i32 = 3; // in laptops the PC itself holds the limit
        match unsafe { (self.nvml.set_power)(self.nvml.device, mw) } {
            NOT_SUPPORTED => self.limits.power = [0; 3],
            status => ok(status, "Лимит мощности")?,
        }
        Ok(())
    }

    fn set_fans(&mut self, percent: u32) -> Res<()> {
        let fans = self.nvml.fans.as_ref().ok_or("драйвер не даёт управлять кулерами карты")?;
        let percent = percent.clamp(fans.range[0], fans.range[1]);
        // All of them, whatever the first one answers.
        let failed = (0..fans.count).map(|fan| unsafe { (fans.set)(self.nvml.device, fan, percent) }).filter(|&status| status != 0).last();
        ok(failed.unwrap_or(0), "Кулеры карты")
    }

    fn release_fans(&mut self) -> Res<()> {
        const DRIVER: u32 = 0;
        let Some(fans) = &self.nvml.fans else { return Ok(()) };
        for fan in 0..fans.count {
            unsafe {
                (fans.release)(self.nvml.device, fan);
                let mut policy = 0;
                // Some drivers take the first call and keep the speed.
                if (fans.policy)(self.nvml.device, fan, &mut policy) != 0 || policy != DRIVER {
                    (fans.set_policy)(self.nvml.device, fan, DRIVER);
                }
            }
        }
        if fans.driven(self.nvml.device).is_some() { Err("драйвер не забрал кулеры карты обратно".into()) } else { Ok(()) }
    }
}

/// Only the offset of the memory in the fastest state; those of the core and of the voltage are zero.
fn memory_order(mhz: i32) -> Block<PSTATE_WORDS> {
    let mut data = Block([0; PSTATE_WORDS]);
    data.0[0] = size_of::<[u32; PSTATE_WORDS]>() as u32 | 1 << 16;
    (data.0[2], data.0[3], data.0[4]) = (1, 2, 1); // states, clocks, voltages
    const SECOND_CLOCK: usize = 5 + 2 + 11;
    (data.0[SECOND_CLOCK], data.0[SECOND_CLOCK + 3]) = (4, (mhz * 1000) as u32);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_for_the_memory_changes_nothing_else() {
        let data = memory_order(-250).0;
        let filled: Vec<_> = data.iter().enumerate().filter(|(_, v)| **v != 0).map(|(i, v)| (i, *v as i32)).collect();
        assert_eq!(filled, [(0, 0x11C94), (2, 1), (3, 2), (4, 1), (18, 4), (21, -250_000)]);
        // Read back with the same layout.
        assert_eq!(pstate_clock(&data, 4), Some([-250_000, 0, 0, 0]));
    }

    #[test]
    fn a_curve_is_read_until_its_core_points_end() {
        let mut data = [0; CURVE_WORDS];
        for (i, point) in [[0, 210_000, 450_000], [0, 2_527_000, 850_000], [0, 2_527_000, 1_240_000], [1, 405_000, 515_000]].iter().enumerate() {
            data[FIRST_POINT + i * 7 + 1..][..3].copy_from_slice(point);
        }
        assert_eq!(decode(&data, 1), [[450, 210], [850, 2527], [1240, 2527]]);
        assert_eq!(decode(&data, 2)[1], [850, 1263]);
        // 0x64 + 0x18 bytes for the second point, 36 more for each next one; the last one is inside the table.
        assert_eq!((offset_word(1) * 4, offset_word(2) * 4), (0x64 + 0x18, 0x64 + 0x18 + 36));
        assert!(offset_word(253) < OFFSET_WORDS);
    }

    /// Only reads: `cargo test --lib geforce -- --ignored --nocapture`
    #[test]
    #[ignore = "asks the card of this PC"]
    fn the_real_card_answers() {
        let mut card = GeForce::open().unwrap();
        let (state, temperature) = (card.state().unwrap(), card.temperature().unwrap());
        println!("{} {:?} {} °C", card.name, card.limits, temperature);
        println!("memory +{} power {} fan {:?}, {} points up to {:?}", state.memory, state.power, state.fan, state.curve.len(), state.curve.last());
        for (p, d) in state.curve.iter().zip(&state.deltas).filter(|(p, _)| p[0] >= 800 && p[0] % 25 == 0) {
            println!("{} mV: {} MHz, {:+} of them asked for", p[0], p[1], d / 1000);
        }
        // Without Afterburner on this PC there is nothing to see here.
        match crate::import::afterburner(&card.pci(), &state.curve) {
            Ok(list) => list.iter().for_each(|p| println!("{}: core {}, {} points up to {:?} kHz, memory {}, power {}, fan {}", p.name, p.core, p.points.len(), p.points.iter().max(), p.memory, p.power, p.fan)),
            Err(e) => println!("{e}"),
        }
        for _ in 0..12 {
            println!("live {}", card.live());
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        assert!(state.curve.len() > 60 && state.deltas.len() == state.curve.len() && card.limits.power[1] > 0);
    }
}
