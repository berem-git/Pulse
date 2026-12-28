//! Settings of Radeon cards: the only place that writes to them. RX 400, 500 and Vega have a table of clocks and voltages (Overdrive N),
//! Radeon VII, RX 5000 and newer a list of numbered settings (Overdrive 8). Structures and numbers are those of AMD's display-library.
//! Not yet checked on a real card. The voltage only goes down from the factory one.
use crate::radeon::{ACTIVITY, Adl, FAMILY, INTEGRATED, Library, POWER, ROOM, SENSORS, TEMPERATURE, adapter, hardware_id};
use crate::shared::Res;
use crate::tuning::{Card, Limits, State};
use serde_json::{Value, json};
use std::ffi::CStr;
use windows::Win32::Foundation::{HLOCAL, LocalFree};

type Words = [u32; ROOM];

const FAN_INFO: &CStr = c"ADL2_Overdrive5_FanSpeedInfo_Get";
const FAN_GET: &CStr = c"ADL2_Overdrive5_FanSpeed_Get";
const FAN_SET: &CStr = c"ADL2_Overdrive5_FanSpeed_Set";
const FAN_RELEASE: &CStr = c"ADL2_Overdrive5_FanSpeedToDefault_Set";
const TABLE_LIMITS: &CStr = c"ADL2_OverdriveN_CapabilitiesX2_Get";
const CORE_GET: &CStr = c"ADL2_OverdriveN_SystemClocksX2_Get";
const CORE_SET: &CStr = c"ADL2_OverdriveN_SystemClocksX2_Set";
const MEMORY_GET: &CStr = c"ADL2_OverdriveN_MemoryClocksX2_Get";
const MEMORY_SET: &CStr = c"ADL2_OverdriveN_MemoryClocksX2_Set";
const POWER_GET: &CStr = c"ADL2_OverdriveN_PowerLimit_Get";
const POWER_SET: &CStr = c"ADL2_OverdriveN_PowerLimit_Set";
const SETTINGS_SET: &CStr = c"ADL2_Overdrive8_Setting_Set";

/// What the driver answers about one card.
trait Driver {
    fn hardware_id(&self) -> String;
    fn ask(&self, function: &CStr, part: Option<i32>, data: &mut Words) -> bool;
    /// Every write goes through here. The answer is ADL's status, 0 is good.
    fn tell(&self, function: &CStr, data: &mut Words) -> i32;
    /// Overdrive 8: the abilities, [ability, least, most, factory] of every setting, and what they are now.
    fn settings(&self) -> Option<(u32, Vec<[i32; 4]>, Vec<i32>)>;
}

struct Amd {
    adl: Adl,
    adapter: i32,
    id: String,
}

/// Takes over a list the driver has made with the memory function it was given.
unsafe fn take<T: Copy>(list: *mut T, count: i32) -> Vec<T> {
    if list.is_null() {
        return vec![];
    }
    unsafe {
        let copy = std::slice::from_raw_parts(list, count.clamp(0, SETTINGS as i32) as usize).to_vec();
        let _ = LocalFree(HLOCAL(list.cast()));
        copy
    }
}

impl Driver for Amd {
    fn hardware_id(&self) -> String {
        self.id.clone()
    }

    fn ask(&self, function: &CStr, part: Option<i32>, data: &mut Words) -> bool {
        self.adl.ask(function, self.adapter, part, data)
    }

    fn tell(&self, function: &CStr, data: &mut Words) -> i32 {
        type Set = unsafe extern "C" fn(usize, i32, *mut u32) -> i32;
        type SetPart = unsafe extern "C" fn(usize, i32, i32, *mut u32) -> i32;
        type Release = unsafe extern "C" fn(usize, i32, i32) -> i32;
        type SetAll = unsafe extern "C" fn(usize, i32, *mut u32, *mut u32) -> i32;
        const MISSING: i32 = -8; // ADL_ERR_NOT_SUPPORTED
        let (context, adapter, first) = (self.adl.context, self.adapter, data.as_mut_ptr());
        unsafe {
            if function == SETTINGS_SET {
                let mut now = [0u32; ROOM];
                now[0] = SETTINGS as u32;
                self.adl.function::<SetAll>(function).map(|f| f(context, adapter, first, now.as_mut_ptr()))
            } else if function == FAN_SET {
                self.adl.function::<SetPart>(function).map(|f| f(context, adapter, 0, first))
            } else if function == FAN_RELEASE {
                self.adl.function::<Release>(function).map(|f| f(context, adapter, 0))
            } else {
                self.adl.function::<Set>(function).map(|f| f(context, adapter, first))
            }
        }.unwrap_or(MISSING)
    }

    fn settings(&self) -> Option<(u32, Vec<[i32; 4]>, Vec<i32>)> {
        type Factory = unsafe extern "C" fn(usize, i32, *mut u32, *mut i32, *mut *mut [i32; 4]) -> i32;
        type Now = unsafe extern "C" fn(usize, i32, *mut i32, *mut *mut i32) -> i32;
        let (mut abilities, mut count, mut list) = (0, SETTINGS as i32, std::ptr::null_mut());
        let (context, adapter) = (self.adl.context, self.adapter);
        unsafe {
            let status = self.adl.function::<Factory>(c"ADL2_Overdrive8_Init_SettingX2_Get")?(context, adapter, &mut abilities, &mut count, &mut list);
            let factory = take(list, count);
            let (mut count, mut list) = (SETTINGS as i32, std::ptr::null_mut());
            let second = self.adl.function::<Now>(c"ADL2_Overdrive8_Current_SettingX2_Get")?(context, adapter, &mut count, &mut list);
            let mut now = if second == 0 { take(list, count) } else { vec![] };
            if now.len() < factory.len() {
                // The older question, a structure with the count in front. It may know more of them.
                let mut data = [0; ROOM];
                data[0] = SETTINGS as u32;
                if self.ask(c"ADL2_Overdrive8_Current_Setting_Get", None, &mut data) && data[0] as usize > now.len() {
                    now = data[1..].iter().take((data[0] as usize).min(SETTINGS)).map(|&v| v as i32).collect();
                }
            }
            (status == 0).then_some((abilities, factory, now))
        }
    }
}

/// None: there is no Radeon to drive. The graphics inside a Ryzen are left alone.
pub fn open() -> Option<Res<Box<dyn Card>>> {
    let list: Vec<_> = Adl::open()?.adapters().iter().filter_map(|info| Some((adapter(info)?, hardware_id(info)))).collect();
    let mut answer = None;
    // A card has an adapter for each of its outputs, not all of them answer.
    // shortcut: only the first card, until somebody with two of them asks for more
    for ((adapter, _, name), id) in list {
        let driver = Amd { adl: Adl::open()?, adapter, id };
        let mut info = [0; ROOM];
        if !driver.ask(FAMILY, None, &mut info) || INTEGRATED.contains(&(info[3] as i32)) {
            continue;
        }
        let card: Res<Box<dyn Card>> = match driver.adl.overdrive(adapter).filter(|o| o.0).map(|o| o.1) {
            Some(7) => Table::open(driver, name).map(|card| Box::new(card) as _),
            Some(8..) => Numbered::open(driver, name).map(|card| Box::new(card) as _),
            _ => Err("драйвер AMD не даёт настраивать эту видеокарту".into()),
        };
        if card.is_ok() {
            return Some(card);
        }
        answer = Some(card);
    }
    answer
}

/// For --check-sensors: what the driver tells about the settings of every Radeon. Only reads.
pub fn check() -> Value {
    let Some(adl) = Adl::open() else { return Value::Null };
    let adapters = adl.adapters();
    let list = adapters.iter().filter_map(|info| Some((adapter(info)?, hardware_id(info)))).filter_map(|((adapter, _, name), id)| {
        let driver = Amd { adl: Adl::open()?, adapter, id };
        let version = driver.adl.overdrive(adapter);
        let settings = driver.settings().map(|(abilities, factory, now)| json!({ "abilities": format!("{abilities:X}"), "factory": factory, "now": now }));
        Some(json!({ "name": name, "overdrive": version, "settings": settings }))
    });
    list.collect()
}

fn ok(status: i32, what: &str) -> Res<()> {
    if status >= 0 { Ok(()) } else { Err(format!("{what}: драйвер AMD ответил ошибкой {status}")) }
}

fn missing(limits: &Limits) -> bool {
    limits.core == [0; 2] && limits.memory == [0; 2] && limits.volts == Some([0; 2]) && limits.power == [0; 3]
}

const NOTHING: &str = "драйвер AMD не даёт менять ни частоты, ни напряжение этой видеокарты";

/// The whole voltage offset at the fastest point, nothing at the slowest one: a card at rest has no voltage to spare.
fn lowered(volts: &[i32], offset: i32, least: i32) -> Vec<i32> {
    let (low, high) = (volts.iter().copied().min().unwrap_or(0), volts.iter().copied().max().unwrap_or(0));
    volts.iter().map(|&v| if high == low { v + offset } else { v + offset * (v - low) / (high - low) }.max(least.min(v))).collect()
}

/// kHz and uV, the two numbers Pulse changes on a Radeon.
fn wished(deltas: &[i32], limits: &Limits) -> Res<[i32; 2]> {
    let &[core, volts] = deltas else { return Err("профиль сохранён на другой карте".into()) };
    let (core, volts) = (core / 1000, volts / 1000);
    let inside = |value: i32, [least, most]: [i32; 2]| (least..=most).contains(&value);
    if inside(core, limits.core) && inside(volts, limits.volts.unwrap_or_default()) { Ok([core, volts]) } else { Err("частота или напряжение вне пределов карты".into()) }
}

fn percent(mw: u32) -> i32 {
    (mw / 1000) as i32 - 100
}

// ---- Radeon VII, RX 5000 and newer

const SETTINGS: usize = 77;
// Bits of the abilities.
const CLOCK_LIMITS: u32 = 1;
const CLOCK_POINTS: u32 = 1 << 1;
const MEMORY_MOST: u32 = 1 << 2;
const POWER_LIMIT: u32 = 1 << 3;
const FAN_STOP: u32 = 1 << 9;
const FAN_CURVE: u32 = 1 << 13;
const POWER_MODE: u32 = 1 << 16;
const VOLTAGE_OFFSET: u32 = 1 << 17;
const VOLTAGE_ZONES: u32 = 1 << 19;
// Numbers of the settings.
const MOST: usize = 0;
const LEAST: usize = 1;
const POINT: usize = 2; // three times a clock and its voltage
const MEMORY: usize = 8;
const LIMIT: usize = 9;
const STOP: usize = 15; // 1: the fans stand still while the card is cool
const FANS: std::ops::RangeInclusive<usize> = 19..=28; // five times a temperature and a speed
const MEMORY_LEAST: usize = 34;
const MODE: usize = 36;
const OFFSET: usize = 37;
const ZONES: std::ops::RangeInclusive<usize> = 39..=44;

struct Numbered<D: Driver> {
    driver: D,
    name: String,
    abilities: u32,
    factory: Vec<[i32; 4]>,
    limits: Limits,
}

impl<D: Driver> Numbered<D> {
    fn open(driver: D, name: String) -> Res<Self> {
        let (abilities, factory, _) = driver.settings().filter(|s| s.1.len() > *FANS.end()).ok_or("драйвер AMD не показывает настройки карты")?;
        let mut card = Self { driver, name, abilities, factory, limits: Limits::default() };
        let part = |wanted: u32, number| if abilities & wanted != 0 { card.range(number) } else { [0; 2] };
        let volts = card.voltage().into_iter().map(|number| card.range(number)).reduce(|a, b| [a[0].max(b[0]), a[1].min(b[1])]).unwrap_or_default();
        let power = part(POWER_LIMIT, LIMIT);
        let speed = card.factory[*FANS.end()];
        let limits = Limits {
            core: part(CLOCK_LIMITS | CLOCK_POINTS, MOST),
            memory: part(MEMORY_MOST, MEMORY),
            core_clock: card.factory[MOST][3], // 0 on RX 9000: there it is an offset itself
            memory_clock: card.factory[MEMORY][3],
            power: if power == [0; 2] { [0; 3] } else { [100 + power[0], 100, 100 + power[1]].map(|p| p.max(1) as u32 * 1000) },
            fan: (abilities & FAN_CURVE != 0 && speed[1] >= 0 && speed[2] > speed[1]).then_some([speed[1] as u32, speed[2].min(100) as u32]),
            volts: Some([volts[0].min(0), 0]),
            undervolt: UNDERVOLT,
        };
        card.limits = limits;
        if missing(&card.limits) { Err(NOTHING.into()) } else { Ok(card) }
    }

    /// The settings that hold the voltage, all of them get the same offset.
    fn voltage(&self) -> Vec<usize> {
        if self.points() {
            vec![POINT + 5]
        } else if self.abilities & VOLTAGE_OFFSET != 0 && self.factory.len() > OFFSET {
            vec![OFFSET]
        } else if self.abilities & VOLTAGE_ZONES != 0 && self.factory.len() > *ZONES.end() {
            ZONES.collect()
        } else {
            vec![]
        }
    }

    fn points(&self) -> bool {
        self.abilities & CLOCK_POINTS != 0
    }

    /// How far a setting may go from its factory value.
    fn range(&self, number: usize) -> [i32; 2] {
        let [_, least, most, factory] = self.factory[number];
        if least < most { [(least - factory).min(0), (most - factory).max(0)] } else { [0; 2] }
    }

    fn now(&self) -> Res<Vec<i32>> {
        let (_, _, mut now) = self.driver.settings().ok_or("драйвер AMD не отвечает")?;
        if now.len() <= *FANS.end() {
            return Err(format!("драйвер AMD показал только {} настроек карты из {}: обновите драйвер", now.len(), self.factory.len()));
        }
        // The two lists of the driver differ in length on some cards. What is missing counts as untouched: a write that cannot be read back is reported.
        now.extend(self.factory.iter().skip(now.len()).map(|f| f[3]));
        Ok(now)
    }

    fn set(&self, changes: &[(usize, i32)], what: &str) -> Res<()> {
        let now = self.now()?;
        // While the driver follows one of its own modes it does not look at the numbers.
        const MANUAL: i32 = 3;
        if self.abilities & POWER_MODE != 0 && now.get(MODE).is_some_and(|&mode| mode != MANUAL) {
            ok(self.driver.tell(SETTINGS_SET, &mut self.order(&[(MODE, MANUAL)])), "Режим карты")?;
        }
        if let Some((number, value)) = changes.iter().find(|&&(number, value)| {
            let [_, least, most, factory] = self.factory[number];
            // What the card holds already is only sent along.
            !(least..=most).contains(&value) && value != factory && value != now[number]
        }) {
            return Err(format!("{what}: значение {value} вне пределов карты (настройка {number})"));
        }
        ok(self.driver.tell(SETTINGS_SET, &mut self.order(changes)), what)
    }

    fn order(&self, changes: &[(usize, i32)]) -> Words {
        let mut data = [0; ROOM];
        data[0] = SETTINGS as u32; // the size of the structure, as in AMD's sample, not what this card has
        let factory = |&(number, value): &(usize, i32)| value == self.factory[number][3];
        // The fan curve goes back as a whole or not at all, as in AMD's sample. An RX 6800 did not follow one with only its temperatures going back.
        let curve = changes.iter().filter(|change| FANS.contains(&change.0)).all(factory);
        for change @ &(number, value) in changes {
            // Value, "this one is asked for", "back to the factory".
            let back = factory(change) && number != MODE && (curve || !FANS.contains(&number));
            data[1 + number * 3..][..3].copy_from_slice(&[value as u32, 1, back as u32]);
        }
        data
    }

    fn sensor(&self, number: usize) -> Option<i32> {
        let mut data = [0; ROOM];
        data[0] = 513 * 4;
        (self.driver.ask(SENSORS, None, &mut data) && data[1 + number * 2] != 0).then_some(data[2 + number * 2] as i32)
    }
}

impl<D: Driver> Card for Numbered<D> {
    fn name(&self) -> &str {
        &self.name
    }

    fn pci(&self) -> String {
        self.driver.hardware_id()
    }

    fn limits(&self) -> &Limits {
        &self.limits
    }

    fn live(&self) -> Value {
        json!({ "clock": self.sensor(1), "volts": self.sensor(21).map(|mv| mv as f64 / 1000.0), "watts": self.sensor(73).or(self.sensor(23)) })
    }

    fn state(&mut self) -> Res<State> {
        let now = self.now()?;
        let moved = |number: usize| now[number] - self.factory[number][3];
        let volts = self.voltage().first().map_or(0, |&number| moved(number));
        let speeds: Vec<usize> = FANS.skip(1).step_by(2).collect();
        let same = speeds.iter().all(|&s| now[s] == now[speeds[0]]) && speeds.iter().any(|&s| moved(s) != 0);
        Ok(State {
            curve: if self.points() { (0..3).map(|i| [now[POINT + i * 2 + 1], now[POINT + i * 2]]).collect() } else { vec![] },
            deltas: vec![moved(MOST) * 1000, volts * 1000],
            memory: moved(MEMORY),
            power: if self.limits.power == [0; 3] { 0 } else { (100 + moved(LIMIT)).max(0) as u32 * 1000 },
            fan: (self.limits.fan.is_some() && same).then(|| now[speeds[0]] as u32),
        })
    }

    fn temperature(&mut self) -> Res<f32> {
        self.sensor(8).filter(|t| (1..=150).contains(t)).map(|t| t as f32).ok_or("температура карты неизвестна".into())
    }

    fn set_memory(&mut self, mhz: i32) -> Res<()> {
        if self.limits.memory == [0; 2] {
            return if mhz == 0 { Ok(()) } else { Err("память этой карты не настраивается".into()) };
        }
        let mut changes = vec![(MEMORY, self.factory[MEMORY][3] + mhz)];
        // Its lower end goes along where there is one.
        if !self.points() && self.factory.get(MEMORY_LEAST).is_some_and(|f| f[1] < f[2]) {
            changes.push((MEMORY_LEAST, self.now()?[MEMORY_LEAST]));
        }
        self.set(&changes, "Частота памяти")
    }

    fn set_deltas(&mut self, deltas: &[i32]) -> Res<()> {
        let [core, volts] = wished(deltas, &self.limits)?;
        let factory = |number: usize| self.factory[number][3];
        if self.points() {
            let mut changes: Vec<_> = (MOST..POINT + 6).map(|number| (number, factory(number))).collect();
            changes[MOST].1 += core;
            let old = [0, 1, 2].map(|i| factory(POINT + i * 2 + 1));
            for (i, volts) in lowered(&old, volts, self.factory[POINT + 5][1]).into_iter().enumerate() {
                let clock = &mut changes[POINT + i * 2].1;
                *clock = if i == 2 { *clock + core } else { (*clock).min(factory(POINT + 4) + core) };
                changes[POINT + i * 2 + 1].1 = volts;
            }
            return self.set(&changes, "Частота и напряжение");
        }
        if self.limits.core != [0; 2] {
            self.set(&[(MOST, factory(MOST) + core), (LEAST, self.now()?[LEAST])], "Частота")?;
        }
        let changes: Vec<_> = self.voltage().into_iter().map(|number| (number, factory(number) + volts)).collect();
        if changes.is_empty() { Ok(()) } else { self.set(&changes, "Напряжение") }
    }

    fn set_power(&mut self, mw: u32) -> Res<()> {
        self.set(&[(LIMIT, self.factory[LIMIT][3] + percent(mw))], "Лимит мощности")
    }

    /// The same speed at all five temperatures, as AMD's own sample does it.
    fn set_fans(&mut self, percent: u32) -> Res<()> {
        let [least, most] = self.limits.fan.ok_or("драйвер не даёт управлять кулерами карты")?;
        let percent = percent.clamp(least, most) as i32;
        // A card that stops its fans does not look at the curve while it is cool (below 55 °C on an RX 6800). The curve is written even if the stop stays.
        if self.abilities & FAN_STOP != 0 && self.now()?[STOP] != 0 {
            let _ = self.set(&[(STOP, 0)], "Остановка кулеров");
        }
        let changes: Vec<_> = FANS.map(|number| (number, if number % 2 == 0 { percent } else { self.factory[number][3] })).collect();
        self.set(&changes, "Кулеры карты")
    }

    fn release_fans(&mut self) -> Res<()> {
        if self.limits.fan.is_none() {
            return Ok(());
        }
        let curve = self.set(&FANS.map(|number| (number, self.factory[number][3])).collect::<Vec<_>>(), "Кулеры карты");
        if self.abilities & FAN_STOP != 0 {
            let _ = self.set(&[(STOP, self.factory[STOP][3])], "Остановка кулеров");
        }
        curve
    }
}

// ---- RX 400, RX 500, Vega 56 and 64

const NOW: u32 = 0;
const FACTORY: u32 = 1;
const MANUAL: u32 = 3;
const FAN_PERCENT: u32 = 1;
const FAN_USER: u32 = 1; // the flag: a program has set it
// Words of the ranges in ADLODNCapabilitiesX2: mode, least, most, step, factory.
const CORE_RANGE: usize = 2;
const MEMORY_RANGE: usize = 7;
const VOLTAGE_RANGE: usize = 12;
const POWER_RANGE: usize = 17;

/// Clock in 10 kHz, mV, enabled, what may be changed.
type Level = [i32; 4];

struct Table<D: Driver> {
    driver: D,
    name: String,
    info: Words,
    core: Vec<Level>, // of the factory
    memory: Vec<Level>,
    limits: Limits,
}

/// The fastest state that exists.
fn fastest(levels: &[Level]) -> Level {
    levels.iter().copied().filter(|level| level[0] > 0).max_by_key(|level| level[0]).unwrap_or_default()
}

impl<D: Driver> Table<D> {
    fn open(driver: D, name: String) -> Res<Self> {
        let mut info = [0; ROOM];
        if !driver.ask(TABLE_LIMITS, None, &mut info) || !(1..=16).contains(&info[0]) {
            return Err("драйвер AMD не показывает настройки карты".into());
        }
        let mut card = Self { driver, name, info, core: vec![], memory: vec![], limits: Limits::default() };
        (card.core, card.memory) = (card.levels(CORE_GET, FACTORY)?, card.levels(MEMORY_GET, FACTORY)?);
        let (core, memory) = (fastest(&card.core), fastest(&card.memory));
        let range = |ability: u32, word: usize, factory: i32| {
            let [least, most] = [info[word + 1], info[word + 2]].map(|v| v as i32);
            if info[1] & ability != 0 && least < most && factory > 0 { [(least - factory).min(0), (most - factory).max(0)] } else { [0; 2] }
        };
        let (power, volts) = ([1, 2, 4].map(|i| info[POWER_RANGE + i] as i32), range(1 << 2, VOLTAGE_RANGE, core[1]));
        // The structure of the fans: size, flags, least and most %.
        let mut fan = [0; ROOM];
        fan[0] = 24;
        let fan = (card.driver.ask(FAN_INFO, Some(0), &mut fan) && fan[3] > fan[2] && fan[3] <= 100).then_some([fan[2].max(20), fan[3]]);
        card.limits = Limits {
            core: range(1, CORE_RANGE, core[0]).map(|v| v / 100),
            memory: range(1 << 1, MEMORY_RANGE, memory[0]).map(|v| v / 100),
            core_clock: core[0] / 100,
            memory_clock: memory[0] / 100,
            power: if info[1] & 1 << 9 != 0 && power[0] < power[1] { [100 + power[0] - power[2], 100, 100 + power[1] - power[2]].map(|p| p.max(1) as u32 * 1000) } else { [0; 3] },
            fan,
            volts: Some([if (500..=1500).contains(&core[1]) { volts[0] } else { 0 }, 0]),
            undervolt: UNDERVOLT,
        };
        if missing(&card.limits) { Err(NOTHING.into()) } else { Ok(card) }
    }

    fn levels(&self, function: &CStr, mode: u32) -> Res<Vec<Level>> {
        let count = self.info[0] as usize;
        let mut data = [0; ROOM];
        data[..3].copy_from_slice(&[12 + 16 * count as u32, mode, count as u32]);
        if !self.driver.ask(function, None, &mut data) {
            return Err("драйвер AMD не показывает частоты карты".into());
        }
        Ok(data[3..].chunks_exact(4).take(count).map(|level| [level[0], level[1], level[2], level[3]].map(|v| v as i32)).collect())
    }

    fn set_levels(&self, function: &CStr, levels: &[Level], mode: u32, what: &str) -> Res<()> {
        let mut data = [0; ROOM];
        data[..3].copy_from_slice(&[12 + 16 * levels.len() as u32, mode, levels.len() as u32]);
        for (words, level) in data[3..].chunks_exact_mut(4).zip(levels) {
            words.copy_from_slice(&[level[0], level[1], (level[2] > 0) as i32, level[3]].map(|v| v as u32));
        }
        ok(self.driver.tell(function, &mut data), what)
    }

    fn limit(&self) -> Res<Words> {
        let mut data = [0; ROOM];
        if self.driver.ask(POWER_GET, None, &mut data) { Ok(data) } else { Err("драйвер AMD не показывает лимит мощности".into()) }
    }

    /// The factory limit in % on top of what AMD calls 100.
    fn factory_limit(&self) -> i32 {
        self.info[POWER_RANGE + 4] as i32
    }
}

/// The states with the fastest one moved: slower ones never get above it.
fn moved(levels: &[Level], clock: i32) -> Vec<Level> {
    let top = fastest(levels)[0];
    levels.iter().map(|&[c, v, on, control]| [if c == top { c + clock } else { c.min(top + clock) }, v, on, control]).collect()
}

impl<D: Driver> Card for Table<D> {
    fn name(&self) -> &str {
        &self.name
    }

    fn pci(&self) -> String {
        self.driver.hardware_id()
    }

    fn limits(&self) -> &Limits {
        &self.limits
    }

    fn live(&self) -> Value {
        let (mut activity, mut power) = ([0; ROOM], [0; ROOM]);
        activity[0] = 40;
        let known = self.driver.ask(ACTIVITY, None, &mut activity);
        json!({ "clock": known.then_some(activity[1] / 100), "volts": known.then_some(activity[3] as f64 / 1000.0), "watts": self.driver.ask(POWER, Some(0), &mut power).then_some(power[0] >> 8) })
    }

    fn state(&mut self) -> Res<State> {
        let core = self.levels(CORE_GET, NOW)?;
        let (now, factory) = (fastest(&core), fastest(&self.core));
        let memory = fastest(&self.levels(MEMORY_GET, NOW)?)[0] - fastest(&self.memory)[0];
        let mut fan = [0; ROOM];
        fan[..2].copy_from_slice(&[16, FAN_PERCENT]);
        let driven = self.limits.fan.is_some() && self.driver.ask(FAN_GET, Some(0), &mut fan) && fan[3] & FAN_USER != 0;
        Ok(State {
            curve: core.iter().filter(|level| level[0] > 0).map(|level| [level[1], level[0] / 100]).collect(),
            deltas: vec![(now[0] - factory[0]) * 10, if self.limits.volts == Some([0; 2]) { 0 } else { (now[1] - factory[1]) * 1000 }],
            memory: memory / 100,
            power: if self.limits.power == [0; 3] { 0 } else { (100 + self.limit()?[1] as i32 - self.factory_limit()).max(0) as u32 * 1000 },
            fan: driven.then_some(fan[2]),
        })
    }

    fn temperature(&mut self) -> Res<f32> {
        let mut data = [0; ROOM];
        data[0] = 8;
        let known = self.driver.ask(TEMPERATURE, Some(0), &mut data);
        Some(data[1] as i32 as f32 / 1000.0).filter(|t| known && (1.0..=150.0).contains(t)).ok_or("температура карты неизвестна".into())
    }

    fn set_memory(&mut self, mhz: i32) -> Res<()> {
        if !(self.limits.memory[0]..=self.limits.memory[1]).contains(&mhz) {
            return Err("частота памяти вне пределов карты".into());
        }
        if self.limits.memory == [0; 2] {
            return Ok(());
        }
        self.set_levels(MEMORY_SET, &moved(&self.memory, mhz * 100), if mhz == 0 { FACTORY } else { MANUAL }, "Частота памяти")
    }

    fn set_deltas(&mut self, deltas: &[i32]) -> Res<()> {
        let [core, volts] = wished(deltas, &self.limits)?;
        let mut levels = moved(&self.core, core * 100);
        if volts != 0 {
            let used: Vec<usize> = (0..levels.len()).filter(|&i| levels[i][0] > 0).collect();
            let old: Vec<i32> = used.iter().map(|&i| levels[i][1]).collect();
            for (&i, volts) in used.iter().zip(lowered(&old, volts, self.info[VOLTAGE_RANGE + 1] as i32)) {
                levels[i][1] = volts;
            }
        }
        self.set_levels(CORE_SET, &levels, if [core, volts] == [0; 2] { FACTORY } else { MANUAL }, "Частота и напряжение")
    }

    fn set_power(&mut self, mw: u32) -> Res<()> {
        if !(self.limits.power[0]..=self.limits.power[2]).contains(&mw) {
            return Err("лимит мощности вне пределов карты".into());
        }
        let mut data = self.limit()?;
        (data[0], data[1]) = (MANUAL, (self.factory_limit() + percent(mw)) as u32);
        ok(self.driver.tell(POWER_SET, &mut data), "Лимит мощности")
    }

    fn set_fans(&mut self, percent: u32) -> Res<()> {
        let [least, most] = self.limits.fan.ok_or("драйвер не даёт управлять кулерами карты")?;
        let mut data = [0; ROOM];
        data[..4].copy_from_slice(&[16, FAN_PERCENT, percent.clamp(least, most), FAN_USER]);
        ok(self.driver.tell(FAN_SET, &mut data), "Кулеры карты")
    }

    fn release_fans(&mut self) -> Res<()> {
        if self.limits.fan.is_none() { Ok(()) } else { ok(self.driver.tell(FAN_RELEASE, &mut [0; ROOM]), "Кулеры карты") }
    }
}

/// mV for the three ready undervolts. Owners report 30..100 as usual, every chip is different.
const UNDERVOLT: [[i32; 2]; 3] = [[-30, 0], [-50, 0], [-75, 0]];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::{Engine, Profile, presets};
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct Pc {
        abilities: u32,
        factory: Vec<[i32; 4]>,
        now: Vec<i32>,
        tables: [Vec<Level>; 4], // core and memory of the factory, then as they are
        limit: i32,
        fan: Option<u32>,
        writes: usize,
        refuses: bool,
    }

    #[derive(Clone, Default)]
    struct Fake(Rc<RefCell<Pc>>);

    const VOLTS: [i32; 2] = [750, 1200];

    impl Driver for Fake {
        fn hardware_id(&self) -> String { String::new() }
        fn ask(&self, function: &CStr, _: Option<i32>, data: &mut Words) -> bool {
            let pc = self.0.borrow();
            let table = |at: usize, data: &mut Words| {
                let levels = &pc.tables[if data[1] == FACTORY { at } else { at + 2 }];
                assert_eq!((data[0], data[2]), (12 + 16 * 8, 8));
                data[3..3 + 32].copy_from_slice(&levels.concat().iter().map(|&v| v as u32).collect::<Vec<_>>());
            };
            match function {
                f if f == TABLE_LIMITS => {
                    data[..2].copy_from_slice(&[8, 0b10_0000_0111]);
                    for (word, range) in [(CORE_RANGE, [0, 30_000, 200_000, 100, 0]), (MEMORY_RANGE, [0, 30_000, 225_000, 100, 0]), (VOLTAGE_RANGE, [0, VOLTS[0], VOLTS[1], 1, 0]), (POWER_RANGE, [0, -50, 50, 1, 0])] {
                        data[word..word + 5].copy_from_slice(&range.map(|v| v as u32));
                    }
                }
                f if f == CORE_GET => table(0, data),
                f if f == MEMORY_GET => table(1, data),
                f if f == POWER_GET => data[1] = pc.limit as u32,
                f if f == FAN_INFO => data[..4].copy_from_slice(&[24, 7, 0, 100]),
                f if f == FAN_GET => data[..4].copy_from_slice(&[16, 1, pc.fan.unwrap_or(33), pc.fan.is_some() as u32]),
                f if f == TEMPERATURE => data[1] = 61_000,
                f if f == SENSORS => (data[17], data[18]) = (1, 58),
                _ => return false,
            }
            true
        }

        fn tell(&self, function: &CStr, data: &mut Words) -> i32 {
            let mut pc = self.0.borrow_mut();
            pc.writes += 1;
            if pc.refuses {
                return -1;
            }
            match function {
                f if f == SETTINGS_SET => {
                    assert_eq!(data[0] as usize, SETTINGS);
                    let back = FANS.filter(|number| data[1 + number * 3 + 2] == 1).count();
                    assert!(back == 0 || back == FANS.count(), "{back} points of the fan curve go back");
                    for number in 0..pc.factory.len() {
                        let [value, asked, back] = [0, 1, 2].map(|i| data[1 + number * 3 + i] as i32);
                        if asked == 1 {
                            let [_, least, most, factory] = pc.factory[number];
                            assert!(((least..=most).contains(&value) || value == factory || pc.now.get(number) == Some(&value)) && (back == 0 || value == factory), "{number}: {value}");
                            if let Some(now) = pc.now.get_mut(number) {
                                *now = value;
                            }
                        }
                    }
                }
                f if f == CORE_SET || f == MEMORY_SET => {
                    let at = (f == MEMORY_SET) as usize;
                    let levels: Vec<Level> = data[3..3 + 32].chunks_exact(4).map(|l| [l[0], l[1], l[2], l[3]].map(|v| v as i32)).collect();
                    if at == 0 {
                        assert!(levels.iter().all(|l| (VOLTS[0]..=VOLTS[1]).contains(&l[1])) && levels.is_sorted_by_key(|l| (l[0], l[1])), "{levels:?}");
                    }
                    pc.tables[at + 2] = if data[1] == FACTORY { pc.tables[at].clone() } else { levels };
                }
                f if f == POWER_SET => pc.limit = data[1] as i32,
                f if f == FAN_SET => pc.fan = Some(data[2]),
                f if f == FAN_RELEASE => pc.fan = None,
                _ => panic!("{function:?}"),
            }
            0
        }

        fn settings(&self) -> Option<(u32, Vec<[i32; 4]>, Vec<i32>)> {
            let pc = self.0.borrow();
            Some((pc.abilities, pc.factory.clone(), pc.now.clone()))
        }
    }

    fn numbered(abilities: u32, settings: &[(usize, [i32; 3])]) -> Fake {
        let mut factory = vec![[0; 4]; SETTINGS];
        for (i, number) in FANS.enumerate() {
            factory[number] = if number % 2 == 1 { [0, 25, 100, 40 + i as i32 * 5] } else { [0, 15, 100, 30 + i as i32 * 7] };
        }
        factory[STOP] = [0, 0, 1, 1];
        settings.iter().for_each(|&(number, [least, most, value])| factory[number] = [0, least, most, value]);
        let now = factory.iter().map(|f| f[3]).collect();
        Fake(Rc::new(RefCell::new(Pc { abilities, factory, now, ..Default::default() })))
    }

    /// The clock is an offset here, the voltage is given for six parts of the curve.
    fn rx_9070() -> Fake {
        let mut settings = vec![(MOST, [-500, 1000, 0]), (LEAST, [0, 1000, 0]), (MEMORY, [2400, 2800, 2518]), (LIMIT, [-30, 10, 0]), (MODE, [0, 3, 1])];
        settings.extend(ZONES.map(|zone| (zone, [-200, 0, 0])));
        numbered(CLOCK_LIMITS | MEMORY_MOST | POWER_LIMIT | FAN_CURVE | POWER_MODE | VOLTAGE_ZONES, &settings)
    }

    fn rx_7800() -> Fake {
        numbered(CLOCK_LIMITS | MEMORY_MOST | POWER_LIMIT | FAN_STOP | FAN_CURVE | VOLTAGE_OFFSET,
            &[(MOST, [500, 3000, 2565]), (LEAST, [500, 3000, 500]), (MEMORY, [2400, 2600, 2438]), (MEMORY_LEAST, [97, 2600, 97]), (LIMIT, [-10, 15, 0]), (OFFSET, [-150, 0, 0])])
    }

    fn rx_5700() -> Fake {
        numbered(CLOCK_LIMITS | CLOCK_POINTS | MEMORY_MOST | POWER_LIMIT | FAN_CURVE, &[(MOST, [800, 2150, 2050]), (LEAST, [800, 2150, 800]), (2, [800, 2150, 800]), (3, [750, 1200, 750]),
            (4, [800, 2150, 1425]), (5, [750, 1200, 850]), (6, [800, 2150, 2050]), (7, [750, 1200, 1200]), (MEMORY, [625, 930, 875]), (LIMIT, [-50, 20, 0])])
    }

    fn rx_580() -> Fake {
        let core = [(300, 750), (600, 769), (900, 912), (1145, 1125), (1215, 1150), (1257, 1150), (1300, 1150), (1366, 1150)].map(|(mhz, mv)| [mhz * 100, mv, 1, 3]).to_vec();
        let mut memory = vec![[30_000, 750, 1, 3], [100_000, 800, 1, 3], [200_000, 950, 1, 3]];
        memory.resize(8, [0; 4]);
        Fake(Rc::new(RefCell::new(Pc { tables: [core.clone(), memory.clone(), core, memory], ..Default::default() })))
    }

    fn cards() -> Vec<(Fake, Box<dyn Card>)> {
        let new = |fake: Fake| (fake.clone(), Box::new(Numbered::open(fake, "Radeon".into()).unwrap()) as Box<dyn Card>);
        let old = rx_580();
        vec![new(rx_9070()), new(rx_7800()), new(rx_5700()), (old.clone(), Box::new(Table::open(old, "RX 580".into()).unwrap()))]
    }

    #[test]
    fn every_ready_profile_fits_every_card_and_goes_away_again() {
        for (fake, card) in cards() {
            let limits = card.limits().clone();
            let before = (fake.0.borrow().now.clone(), fake.0.borrow().tables.clone());
            let mut engine = Engine::new(card, Box::new(|_| {}));
            engine.on = true;
            for (i, profile) in presets(&limits).into_iter().enumerate() {
                engine.active = Some(profile.clone());
                engine.tick(i as i64 * 2000, false);
                assert_eq!((engine.blocked.as_ref(), engine.applied()), (None, Some(&profile)));
                let state = engine.card.state().unwrap();
                assert_eq!((state.deltas, state.memory), (vec![profile.core * 1000, profile.volts * 1000], profile.memory));
                assert_eq!(state.fan.is_some(), !profile.fan.is_empty());
            }
            engine.on = false;
            engine.tick(100_000, false);
            let state = engine.card.state().unwrap();
            assert!(state.deltas == [0, 0] && state.memory == 0 && state.power == 100_000 && state.fan.is_none(), "{state:?}");
            let after = &fake.0.borrow();
            let same = |number: usize| number == MODE || after.now[number] == before.0[number];
            assert!((0..after.now.len()).all(same) && after.tables == before.1);
        }
    }

    #[test]
    fn clocks_and_voltages_land_where_they_should() {
        let wish = Profile { core: -100, volts: -60, memory: 40, power: 110, ..Default::default() };
        let apply = |(fake, card): (Fake, Box<dyn Card>)| {
            let mut engine = Engine::new(card, Box::new(|_| {}));
            (engine.on, engine.active) = (true, Some(wish.clone()));
            engine.tick(0, false);
            assert_eq!(engine.blocked, None);
            fake
        };
        let [new, middle, first, old] = <[_; 4]>::try_from(cards().into_iter().map(apply).collect::<Vec<_>>()).ok().unwrap();
        let at = |fake: &Fake, numbers: &[usize]| numbers.iter().map(|&n| fake.0.borrow().now[n]).collect::<Vec<_>>();
        assert_eq!(at(&new, &[MOST, 39, 44, MEMORY, LIMIT, MODE]), [-100, -60, -60, 2558, 10, 3]);
        assert_eq!(at(&middle, &[MOST, LEAST, OFFSET, MEMORY, MEMORY_LEAST, LIMIT]), [2465, 500, -60, 2478, 97, 10]);
        assert_eq!(at(&first, &[MOST, 2, 3, 4, 5, 6, 7]), [1950, 800, 750, 1425, 837, 1950, 1140]);
        let old = old.0.borrow();
        assert_eq!(old.tables[2].iter().map(|l| [l[0] / 100, l[1]]).collect::<Vec<_>>(), [[300, 750], [600, 767], [900, 888], [1145, 1069], [1215, 1090], [1257, 1090], [1266, 1090], [1266, 1090]]);
        assert_eq!((old.tables[3][2][0], old.limit), (204_000, 10));
    }

    #[test]
    fn nothing_leaves_the_limits() {
        for (fake, mut card) in cards() {
            let writes = fake.0.borrow().writes;
            assert!(card.set_deltas(&[0, 10_000]).is_err() && card.set_deltas(&[0, -900_000]).is_err() && card.set_deltas(&[9_000_000, 0]).is_err() && card.set_deltas(&[0; 127]).is_err());
            assert!(card.set_memory(9000).is_err() && card.set_power(400_000).is_err());
            assert_eq!(fake.0.borrow().writes - writes, if fake.0.borrow().abilities & POWER_MODE != 0 { 1 } else { 0 });
            card.set_fans(3).unwrap();
            assert!(card.state().unwrap().fan.is_some_and(|fan| fan >= 15));
        }
        // A driver that offers nothing, and one that says no.
        assert!(Numbered::open(numbered(0, &[]), String::new()).is_err());
        let (fake, card) = cards().remove(0);
        fake.0.borrow_mut().refuses = true;
        let mut engine = Engine::new(card, Box::new(|_| {}));
        (engine.on, engine.active) = (true, Some(Profile { volts: -50, ..Default::default() }));
        engine.tick(0, false);
        assert!(engine.blocked.is_some() && engine.applied().is_none());
    }

    /// The driver of a real card gave lists of different lengths: nothing could be applied or imported.
    #[test]
    fn a_shorter_list_is_no_reason_to_stop() {
        let wish = Profile { core: -100, volts: -60, memory: 40, power: 110, ..Default::default() };
        let apply = |fake: &Fake| {
            let mut engine = Engine::new(Box::new(Numbered::open(fake.clone(), "Radeon".into()).unwrap()), Box::new(|_| {}));
            (engine.on, engine.active) = (true, Some(wish.clone()));
            engine.tick(0, false);
            engine.blocked.clone()
        };
        for (factory, now) in [(SETTINGS, SETTINGS - 2), (SETTINGS - 2, SETTINGS), (SETTINGS, OFFSET + 1)] {
            let fake = rx_7800();
            fake.0.borrow_mut().factory.truncate(factory);
            fake.0.borrow_mut().now.truncate(now);
            assert_eq!(apply(&fake), None);
            assert_eq!([MOST, OFFSET, MEMORY, LIMIT].map(|n| fake.0.borrow().now[n]), [2465, -60, 2478, 10]);
        }
        // The voltage cannot be read back: it is not taken for set.
        let blind = rx_7800();
        blind.0.borrow_mut().now.truncate(OFFSET);
        assert!(apply(&blind).unwrap().contains("не принял"));
        let empty = rx_7800();
        empty.0.borrow_mut().now.clear();
        assert!(apply(&empty).unwrap().contains("только 0 настроек"));
        // A lower end of the clock without a range is sent along as it is.
        let bare = rx_7800();
        (bare.0.borrow_mut().factory[LEAST], bare.0.borrow_mut().now[LEAST]) = ([0; 4], 500);
        assert_eq!(apply(&bare), None);
    }

    /// A real RX 6800 took the undervolt and left its fans to the driver.
    #[test]
    fn the_fans_follow_pulse_also_on_a_cool_card() {
        let fake = rx_7800();
        let mut card = Numbered::open(fake.clone(), "Radeon".into()).unwrap();
        let at = |number: usize| fake.0.borrow().now[number];
        card.set_fans(55).unwrap();
        assert_eq!((at(STOP), at(20), at(28), card.state().unwrap().fan), (0, 55, 55, Some(55)));
        card.release_fans().unwrap();
        assert_eq!((at(STOP), at(20), card.state().unwrap().fan), (1, 37, None));
        // A card without the switch is driven all the same.
        let (plain, mut card) = cards().remove(0);
        card.set_fans(40).unwrap();
        assert_eq!((plain.0.borrow().now[STOP], card.state().unwrap().fan), (1, Some(40)));
    }

    #[test]
    fn points_of_a_geforce_are_refused() {
        let (_, card) = cards().remove(1);
        let mut engine = Engine::new(card, Box::new(|_| {}));
        (engine.on, engine.active) = (true, Some(Profile { points: vec![5; 127], ..Default::default() }));
        engine.tick(0, false);
        assert!(engine.blocked.as_ref().unwrap().contains("другой карте"));
    }
}
