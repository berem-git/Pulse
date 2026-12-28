//! The readings of the «Мониторинг» tab, shared with RivaTuner in the layout and under the names HWiNFO uses,
//! so an overlay made for HWiNFO keeps working without it.
use crate::disk::Res;
use crate::number::decimal;
use crate::pawnio::{Driver, Get, MailboxLock, Registers};
use crate::shared::{Hardware, Sensor, running, ticks};
use crate::whea::Errors;
use crate::{drives, pcinfo};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::*;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{MUTEX_MODIFY_STATE, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS, SYNCHRONIZATION_SYNCHRONIZE};
use windows::core::{HSTRING, w};

// HWiNFO reading types.
/// The shared memory of HWiNFO.
const MAP: &str = r"Global\HWiNFO_SENS_SM2";

const TEMP: u32 = 1;
const VOLT: u32 = 2;
const FAN_RPM: u32 = 3;
const AMP: u32 = 4;
const WATT: u32 = 5;
const CLOCK: u32 = 6;
const USAGE: u32 = 7;
const OTHER: u32 = 8;
// What to read, for `collect`.
pub const CPU: u64 = 1;
pub const BOARD: u64 = 2;
pub const MEMORY: u64 = 4;
pub const GPU: u64 = 8;
pub const DISKS: u64 = 16;
pub const ALL: u64 = 31;
const PAST: u32 = 600; // seconds a graph of the page goes back

/// What a page of «Мониторинг» shows: the drives are for RivaTuner only. Vcore of the processor page is measured by the board.
pub fn parts_of(page: &str) -> u64 {
    match page {
        "Процессор" => CPU | BOARD,
        "Видеокарта" => GPU,
        "Память" => MEMORY,
        "Плата" => BOARD,
        _ => ALL & !DISKS,
    }
}

/// `label` is for RivaTuner, `title` for the page.
struct Reading {
    kind: u32,
    label: String,
    unit: &'static str,
    title: String,
    fold: Option<&'static str>, // the list on the page it is folded into (per core, flags)
    value: f64,
    min: f64,
    max: f64,
    sum: f64,
    count: u32,
    pass: u64,
    past: VecDeque<(u32, f32)>, // the second and the value then: the last ten minutes, for the graph on the page
}

struct Device {
    name: String,
    instance: i32, // RivaTuner looks readings up by this number, the type and the label
    title: String,
    pass: u64, // the last one it was read in
    readings: Vec<Reading>,
}

impl Device {
    fn set(&mut self, kind: u32, label: &str, unit: &'static str, value: Option<f64>, title: &str) {
        self.set_folded(kind, label, unit, value, title, None);
    }

    fn set_folded(&mut self, kind: u32, label: &str, unit: &'static str, value: Option<f64>, title: &str, fold: Option<&'static str>) {
        let Some(v) = value.filter(|v| v.is_finite()) else { return };
        let at = self.readings.iter().position(|r| r.kind == kind && r.label == label).unwrap_or_else(|| {
            self.readings.push(Reading { kind, label: label.into(), unit, title: title.into(), fold, value: v, min: v, max: v, sum: 0.0, count: 0, pass: 0, past: VecDeque::new() });
            self.readings.len() - 1
        });
        let r = &mut self.readings[at];
        (r.value, r.min, r.max, r.sum, r.count, r.pass) = (v, r.min.min(v), r.max.max(v), r.sum + v, r.count + 1, self.pass);
    }
}

fn device<'a>(devices: &'a mut Vec<Device>, pass: u64, name: &str, instance: i32, title: String) -> &'a mut Device {
    let at = devices.iter().position(|d| d.name == name && d.instance == instance).unwrap_or_else(|| {
        devices.push(Device { name: name.into(), instance, title, pass, readings: vec![] });
        devices.len() - 1
    });
    devices[at].pass = pass;
    &mut devices[at]
}

fn value(s: &Sensor) -> Option<f64> {
    s.value.map(f64::from).filter(|v| v.is_finite())
}

fn named(h: &Hardware, kind: &str, name: &str) -> Option<f64> {
    h.sensors.iter().find(|s| s.kind == kind && s.name == name).and_then(value)
}

/// Kind, label, unit, title, value.
type Fixed = (u32, &'static str, &'static str, &'static str, Option<f64>);

struct State {
    devices: Vec<Device>,
    pass: u64,
    map: Option<OwnedHandle>,
    status: &'static str,
    registers: Registers,
    loaded: bool, // the modules above, tried once per start
    fixed_cpu: Option<Vec<Fixed>>,
    nvidia_bus: Option<Option<u8>>, // Some(None): no card the module can read
    disks: Option<Vec<(u32, String)>>,
    counters: BTreeMap<u32, [i64; 4]>,
    smart_at: Option<Instant>,
    errors: Option<Errors>,
    remembered: Option<i64>, // the last pass that went into the graphs, ms
}

impl State {
    const NEW: State = State { devices: vec![], pass: 0, map: None, status: "", registers: Registers::NONE, loaded: false, fixed_cpu: None,
        nvidia_bus: None, disks: None, counters: BTreeMap::new(), smart_at: None, errors: None, remembered: None };

    /// One pass over sensors that are already updated, plus what the library does not read. Not on the UI thread.
    fn collect(&mut self, hardware: &[&Hardware], parts: u64, publish: bool, map_name: &str) {
        if !self.loaded {
            (self.registers, self.loaded) = (Registers::load(), true);
        }
        self.pass += 1;
        let mut cards = 0;
        for h in hardware {
            match h.kind {
                "Cpu" if parts & CPU != 0 => self.cpu(h),
                "SuperIO" if parts & BOARD != 0 => self.board(h),
                "Memory" => self.memory(h), // the graphics card and the memory come only when they are wanted
                "GpuNvidia" | "GpuAmd" => {
                    self.gpu(h, cards);
                    cards += 1;
                }
                _ => {}
            }
        }
        if parts & MEMORY != 0 {
            self.timings();
        }
        if parts & DISKS != 0 {
            self.disks();
        }
        if parts & CPU != 0 {
            self.errors();
        }
        self.frames();
        self.publish(publish, map_name);
    }

    /// Keeps the readings of this pass for the graphs: a point in two seconds at most, whatever the pace of the fan loop.
    fn remember(&mut self, now: i64) {
        if self.remembered.is_some_and(|last| now - last < 1500) {
            return;
        }
        self.remembered = Some(now);
        let (pass, second) = (self.pass, (now / 1000) as u32);
        for r in self.devices.iter_mut().flat_map(|d| &mut d.readings).filter(|r| r.pass == pass && r.unit != "Yes/No") {
            r.past.push_back((second, r.value as f32));
            while r.past.front().is_some_and(|point| point.0 + PAST < second) {
                r.past.pop_front();
            }
        }
    }

    /// The hottest graphics card of the last pass, for the warning near the clock. None when that pass did not read the cards or is long over.
    fn card_heat(&self, now: i64) -> Option<f64> {
        self.remembered.filter(|last| now - last < 5000)?;
        self.devices.iter().filter(|d| d.title.starts_with("Видеокарта")).flat_map(|d| &d.readings)
            .filter(|r| r.label == "GPU Temperature" && r.pass == self.pass).map(|r| r.value).reduce(f64::max)
    }

    /// `charts`: the rows the page draws a graph of, each as "title of the device|title of the row". They come with their past:
    /// pairs of seconds before `now` (ms) and the value.
    fn snapshot(&self, charts: &Value, now: i64) -> Value {
        let second = now / 1000;
        // Cores have the same titles in several folded lists: no graphs of those.
        let charted = |d: &Device, r: &Reading| r.fold.is_none() && charts.as_array().is_some_and(|charts| charts.contains(&format!("{}|{}", d.title, r.title).into()));
        const ORDER: [&str; 7] = ["Процессор", "Оперативная память", "Планка", "Видеокарта", "Материнская плата", "SSD", "Ошибки Windows"];
        let fresh = |r: &Reading| self.pass - r.pass <= 20;
        let mut devices: Vec<_> = self.devices.iter().filter(|d| d.name != FRAMES_DEVICE).collect();
        devices.sort_by_key(|d| ORDER.iter().position(|&kind| d.title.split(" · ").next() == Some(kind)));
        devices.iter().map(|d| {
            let mut folds: Vec<&str> = vec![];
            for fold in d.readings.iter().filter_map(|r| r.fold) {
                if !folds.contains(&fold) {
                    folds.push(fold);
                }
            }
            json!({
                "title": d.title,
                "folds": folds.iter().map(|&fold| {
                    let rows: Vec<_> = d.readings.iter().filter(|r| r.fold == Some(fold) && fresh(r)).collect();
                    json!({ "title": fold, "value": summary(&rows) })
                }).collect::<Vec<_>>(),
                // A reading that has not come for a while is a dash, not its last value.
                "rows": d.readings.iter().map(|r| {
                    let value = if fresh(r) { text(r, r.value) } else { "—".into() };
                    let mut row = json!({ "title": r.title, "fold": r.fold, "value": value, "min": text(r, r.min), "max": text(r, r.max) });
                    if charted(d, r) {
                        // Rounded: an f32 as it is would come with fifteen digits.
                        row["past"] = r.past.iter().filter(|point| second - point.0 as i64 <= PAST as i64)
                            .map(|point| json!([point.0 as i64 - second, (point.1 as f64 * 1000.0).round() / 1000.0])).collect();
                    }
                    row
                }).collect::<Vec<_>>(),
            })
        }).collect()
    }

    // ---------- processor ----------

    fn cpu(&mut self, h: &Hardware) {
        let registers = &self.registers;
        let d = device(&mut self.devices, self.pass, &format!("CPU [#0]: {}", h.name), 0, format!("Процессор · {}", h.name));
        let performance = h.sensors.iter().filter(|s| s.kind == "Clock" && s.name.starts_with("P-Core")).count() as i32;
        let highest = |kind: &str, wanted: &dyn Fn(&str) -> bool| {
            h.sensors.iter().filter(|s| s.kind == kind && wanted(&s.name)).filter_map(value).reduce(f64::max)
        };

        d.set(USAGE, "Total CPU Usage", "%", named(h, "Load", "CPU Total"), "Загрузка");
        d.set(USAGE, "Max CPU/Thread Usage", "%", named(h, "Load", "CPU Core Max"), "Самый занятый поток");
        d.set(CLOCK, "P-core Max Clock", "MHz", highest("Clock", &|name| name.starts_with("P-Core")), "Частота P-ядер");
        d.set(CLOCK, "E-core Max Clock", "MHz", highest("Clock", &|name| name.starts_with("E-Core")), "Частота E-ядер");
        d.set(CLOCK, "Core Max Clock", "MHz", highest("Clock", &|name| name.starts_with("CPU Core")), "Частота ядер"); // all of them alike
        d.set(CLOCK, "Ring/LLC Clock", "MHz", registers.msr(0x621).map(|v| (v & 0x7F) as f64 * 100.0).filter(|&clock| clock > 0.0), "Частота Ring/LLC (кэш L3)");
        d.set(TEMP, "CPU Package", "°C", named(h, "Temperature", "CPU Package"), "Температура");
        d.set(TEMP, "Core Max", "°C", named(h, "Temperature", "Core Max"), "Самое горячее ядро");
        for die in h.sensors.iter().filter(|s| s.name.starts_with("CCD")) {
            d.set(TEMP, &format!("CPU {} (Tdie)", die.name), "°C", value(die), &format!("Кристалл {}", die.name));
        }
        d.set(VOLT, "Core VID Max", "V", highest("Voltage", &|name| core_name(name, 0).is_some()), "Запрошенное напряжение (VID)");
        d.set(WATT, "CPU Package Power", "W", named(h, "Power", "CPU Package"), "Мощность всего процессора");
        d.set(WATT, "IA Cores Power", "W", named(h, "Power", "CPU Cores").filter(|&watts| watts > 0.0), "Мощность только ядер");

        if let Some(units) = registers.msr(0x606) && let Some(limits) = registers.msr(0x610) {
            let unit = 1.0 / (1 << (units & 15)) as f64;
            d.set(WATT, "PL1 Power Limit (Static)", "W", Some((limits & 0x7FFF) as f64 * unit), "Лимит PL1");
            d.set(WATT, "PL2 Power Limit (Static)", "W", Some((limits >> 32 & 0x7FFF) as f64 * unit), "Лимит PL2");
        }
        if crate::limits::CHANGED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.fixed_cpu = None;
        }
        // Set by the BIOS. shortcut: read once per start, so a change made in Windows (Intel XTU) shows after restarting Pulse.
        let fixed = self.fixed_cpu.get_or_insert_with(|| match gen12_to_14().then(MailboxLock::take).flatten() {
            Some(_lock) => fixed_cpu(registers),
            None => vec![],
        });
        for &(kind, label, unit, title, value) in fixed.iter() {
            d.set(kind, label, unit, value, title);
        }

        // The low half is the current state, the high half a log.
        if let Some(reasons) = registers.msr(0x64F) {
            for (bit, label, title) in LIMIT_REASONS {
                d.set_folded(OTHER, label, "Yes/No", Some((reasons >> bit & 1) as f64), title, Some("Причины сброса частоты"));
            }
        }
        for s in &h.sensors {
            let Some(core) = core_name(&s.name, performance) else { continue };
            match s.kind {
                "Clock" => d.set_folded(CLOCK, &format!("{core} Clock"), "MHz", value(s), &core, Some("Частота по ядрам")),
                "Voltage" => d.set_folded(VOLT, &format!("{core} VID"), "V", value(s), &core, Some("Запрошенное напряжение по ядрам")),
                "Temperature" => d.set_folded(TEMP, &core, "°C", value(s), &core, Some("Температура по ядрам")),
                _ => {}
            }
        }
    }

    // ---------- board, memory, graphics card ----------

    fn board(&mut self, h: &Hardware) {
        let parent = h.parent.as_deref().unwrap_or_default();
        let d = device(&mut self.devices, self.pass, &format!("{parent} ({})", h.name), 0, format!("Материнская плата · {parent}"));
        // The names of the inputs are known for one board only: any other shows its own.
        let other = parent != crate::board::BOARD;
        if h.sensors.is_empty() {
            d.set(OTHER, "Sensors unavailable", "Yes/No", Some(1.0), "Датчики недоступны или закрыты в BIOS");
        }
        for s in &h.sensors {
            let Some(value) = value(s) else { continue };
            if other && s.kind == "Temperature" {
                d.set(TEMP, &s.name, "°C", Some(value), &s.name);
            } else if let Some((_, _, label, title)) = BOARD_NAMES.into_iter().find(|n| n.0 == s.kind && n.1 == s.name) {
                if s.kind == "Temperature" && value > -20.0 {
                    d.set(TEMP, label, "°C", Some(value), title);
                } else if s.kind == "Voltage" && value > 0.0 {
                    d.set(VOLT, label, "V", Some(if label == "Vcore" { value * vcore_scale(parent) } else { value }), title);
                }
            }
            if s.kind == "Fan" && value > 0.0 {
                d.set(FAN_RPM, &s.name, "RPM", Some(value), &s.name);
            }
        }
        // The regulator reports its rail through the system agent, not through the board chip.
        d.set(VOLT, "SA VID", "V", gen12_to_14().then_some(&self.registers).and_then(|registers| registers.bar_wide(0x5918)).map(|agent| (agent >> 40 & 0xFFFF) as f64 / 8192.0), "System Agent (SA)");
    }

    fn memory(&mut self, h: &Hardware) {
        if h.name == "Total Memory" {
            let total = device(&mut self.devices, self.pass, "Memory", 0, "Оперативная память · загрузка".into());
            let megabytes = |name: &str| h.sensors.iter().find(|s| s.name == name).and_then(value).map(|v| v * 1024.0);
            total.set(OTHER, "Physical Memory Used", "MB", megabytes("Memory Used"), "Занято");
            total.set(OTHER, "Physical Memory Available", "MB", megabytes("Memory Available"), "Свободно");
            total.set(USAGE, "Physical Memory Load", "%", h.sensors.iter().find(|s| s.kind == "Load").and_then(value), "Загрузка");
            return;
        }
        // Index 0 is the module's own sensor.
        let (Some(slot), Some(sensor)) = (h.slot, h.sensors.iter().find(|s| s.kind == "Temperature" && s.index == 0)) else { return };
        let name = match slot {
            0..4 => ["DIMMA1", "DIMMA2", "DIMMB1", "DIMMB2"][slot as usize].to_string(),
            _ => format!("DIMM{slot}"),
        };
        let d = device(&mut self.devices, self.pass, &format!("DIMM [#{slot}] ({name})"), slot, format!("Планка · {name}"));
        d.set(TEMP, "SPD Hub Temperature", "°C", value(sensor).filter(|&v| v > 0.0), "Температура");
        let rails = h.rails.and_then(decode_rails);
        d.set(WATT, "Total Power", "W", h.meters.zip(rails).and_then(|(meters, rails)| decode_power(meters, rails)), "Мощность");
        if let Some([vdd, vddq, vpp]) = rails {
            d.set(VOLT, "VDD (SWA) Voltage", "V", Some(vdd), "VDD (заданное)");
            d.set(VOLT, "VDDQ (SWB) Voltage", "V", Some(vddq), "VDDQ (заданное)");
            d.set(VOLT, "VPP (SWC) Voltage", "V", Some(vpp), "VPP (заданное)");
        }
    }

    /// `number`: from 0, two cards may have one name.
    fn gpu(&mut self, h: &Hardware, number: i32) {
        let d = device(&mut self.devices, self.pass, &format!("dGPU [#{number}]: {}", h.name), number, format!("Видеокарта · {}", h.name));
        for (kind, name, reading, label, unit, title) in GPU_NAMES {
            let value = named(h, kind, name).or_else(|| {
                // The driver of NVIDIA stopped reporting the hot spot for RTX 50, the card's own registers still have it. The module only reads.
                // shortcut: takes the first RTX 50 on the PCI bus, match the bus number if there are ever two in one computer.
                if name != HOT_SPOT || h.kind != "GpuNvidia" {
                    return None;
                }
                let bus = (*self.nvidia_bus.get_or_insert_with(|| (0..=255).find(|&bus| self.registers.thermal(bus).is_some())))?;
                hottest_channel(self.registers.thermal(bus)?)
            });
            d.set(reading, label, unit, value, title);
        }
        for fan in h.sensors.iter().filter(|s| s.kind == "Fan") {
            d.set(FAN_RPM, &fan.name.replace("Fan ", "Fan"), "RPM", value(fan), &fan.name);
        }
    }

    // Memory controller registers of 12th–14th generation Core (Intel datasheet, volume 2).
    fn timings(&mut self) {
        let registers = &self.registers;
        if !gen12_to_14() {
            return;
        }
        let Some(pre) = registers.bar_wide(0xE000) else { return };
        let Some(cas) = registers.bar_wide(0xE070).filter(|_| pre != 0) else { return };
        let d = device(&mut self.devices, self.pass, "Memory Timings", 1, "Оперативная память · тайминги".into());
        if let Some(clock) = registers.bar(0x5E04) {
            let ratio = (clock & 0xFF) as f64;
            d.set(CLOCK, "Memory Clock", "MHz", Some(ratio * if clock >> 8 & 15 == 1 { 100.0 } else { 133.33 }), "Частота");
            d.set(OTHER, "Memory Clock Ratio", "x", Some(ratio), "Множитель");
            d.set(OTHER, "Gear Mode", "", Some((1 << (clock >> 12 & 3)) as f64), "Gear");
            d.set(VOLT, "VDDQ TX Voltage", "V", Some((clock >> 17 & 0x3FF) as f64 * 0.005), "VDDQ TX");
        }
        let (rp, ras) = (pre & 0xFF, pre >> 42 & 0x1FF);
        d.set(OTHER, "Tcas", "T", Some((cas >> 16 & 0x7F) as f64), "CL");
        d.set(OTHER, "Trcd", "T", Some((pre >> 51 & 0xFF) as f64), "tRCD");
        d.set(OTHER, "Trp", "T", Some(rp as f64), "tRP");
        d.set(OTHER, "Tras", "T", Some(ras as f64), "tRAS");
        d.set(OTHER, "Trc", "T", Some((ras + rp) as f64), "tRC");
        if let Some(refresh) = registers.bar(0xE43C) {
            d.set(OTHER, "Trfc", "T", Some((refresh >> 18 & 0x1FFF) as f64), "tRFC");
            d.set(OTHER, "Trefi", "T", Some((refresh & 0x3FFFF) as f64), "tREFI");
        }
        let rate = registers.bar_wide(0xE088).map(|config| config >> 3 & 3).filter(|&rate| rate < 3);
        d.set(OTHER, "Command Rate", "T", rate.map(|rate| rate as f64 + 1.0), "Command Rate");
        for (group, title, value) in more_timings(registers, pre, cas) {
            d.set_folded(OTHER, title, "T", Some(value as f64), title, Some(group));
        }
    }

    // ---------- drives ----------

    fn disks(&mut self) {
        // Slow values: do not keep waking an idle drive.
        let smart = self.smart_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
        if smart {
            self.smart_at = Some(Instant::now());
        }
        // At logon Windows may not answer yet.
        if smart && self.disks.as_ref().is_none_or(Vec::is_empty) {
            self.disks = Some(pcinfo::disks());
        }
        for (i, (number, model)) in self.disks.iter().flatten().enumerate() {
            let d = device(&mut self.devices, self.pass, &format!("S.M.A.R.T.: {model}"), i as i32, format!("SSD · {model}"));
            if smart && let Some(log) = drives::smart(*number) {
                d.set(TEMP, "Drive Temperature", "°C", Some(u16::from_le_bytes([log[1], log[2]]) as f64 - 273.0), "Температура");
                d.set(USAGE, "Drive Remaining Life", "%", Some(100u8.saturating_sub(log[5]) as f64), "Остаток ресурса");
                d.set(OTHER, "Total Host Writes", "GB", Some(u64::from_le_bytes(log[48..56].try_into().unwrap()) as f64 * 512000.0 / 1e9), "Записано");
            }
            let Some(now) = drives::counters(*number) else { continue };
            if let Some(last) = self.counters.insert(*number, now) && now[3] > last[3] {
                let change = |i: usize| (now[i] - last[i]) as f64;
                let seconds = change(3) / 1e7;
                d.set(OTHER, "Read Rate", "MB/s", Some(change(0) / 1e6 / seconds), "Чтение");
                d.set(OTHER, "Write Rate", "MB/s", Some(change(1) / 1e6 / seconds), "Запись");
                d.set(USAGE, "Total Activity", "%", Some((100.0 - change(2) / 1e5 / seconds).clamp(0.0, 100.0)), "Активность");
            }
        }
    }

    fn errors(&mut self) {
        self.errors = self.errors.take().or_else(Errors::since_boot);
        let count = self.errors.as_mut().and_then(Errors::count);
        if count.is_none() {
            self.errors = None; // subscribe anew on the next pass
        }
        let d = device(&mut self.devices, self.pass, "Windows Hardware Errors (WHEA)", 0, "Ошибки Windows".into());
        d.set(OTHER, "Total Errors", "", count.map(f64::from), "Всего ошибок");
    }

    fn frames(&mut self) {
        let Some([average, low1, low01]) = rtss_frames().and_then(|times| lows(&times)) else { return };
        let d = device(&mut self.devices, self.pass, FRAMES_DEVICE, 0, "Кадры".into());
        d.set(OTHER, "Framerate Presented (avg)", "FPS", Some(average), "");
        d.set(OTHER, "Framerate Presented (1% low)", "FPS", Some(low1), "");
        d.set(OTHER, "Framerate Presented (0.1% low)", "FPS", Some(low01), "");
    }

    // ---------- shared memory ----------

    fn publish(&mut self, enabled: bool, map_name: &str) {
        if !enabled {
            (self.map, self.status) = (None, "Передача выключена");
        } else if hwinfo_runs() {
            (self.map, self.status) = (None, "Сейчас данные даёт HWiNFO. Закройте его, и передавать начнёт Pulse.");
        } else {
            let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
            // Not ours to write, or too small: try again on the next pass.
            self.map = self.map.take().or_else(|| section(map_name)).filter(|map| write(map, &layout(&self.devices, time)));
            self.status = if self.map.is_some() { "Данные передаются в RivaTuner" } else { "Общая память занята другой программой" };
        }
    }
}

/// What a folded list shows beside its title: the average, for clocks of P- and E-cores apart; for flags — the ones that are set.
fn summary(rows: &[&Reading]) -> String {
    let Some(first) = rows.first() else { return "—".into() };
    if first.unit == "Yes/No" {
        let set: Vec<_> = rows.iter().filter(|r| r.value > 0.0).map(|r| r.title.as_str()).collect();
        return if set.is_empty() { "нет".into() } else { set.join(", ") };
    }
    let average = |rows: &[&Reading]| text(first, rows.iter().map(|r| r.value).sum::<f64>() / rows.len() as f64);
    let mut kinds: Vec<(&str, Vec<&Reading>)> = vec![];
    for &r in rows.iter().filter(|_| first.kind == CLOCK) {
        let kind = r.title.split('-').next().unwrap_or_default();
        match kinds.iter_mut().find(|k| k.0 == kind) {
            Some(k) => k.1.push(r),
            None => kinds.push((kind, vec![r])),
        }
    }
    match &kinds[..] {
        [(a, first), (b, second)] => format!("{a} {} · {b} {}", average(first), average(second)),
        _ => format!("ср. {}", average(rows)),
    }
}

fn text(r: &Reading, v: f64) -> String {
    let (value, least, most, unit) = match (r.kind, r.unit) {
        (_, "Yes/No") => return if v > 0.0 { "да" } else { "нет" }.into(),
        (VOLT, _) => (v, 3, 3, " В"),
        (TEMP, _) => (v, 0, 1, " °C"),
        (CLOCK, _) => (v, 0, 0, " МГц"),
        (WATT, _) => (v, 0, 1, " Вт"),
        (AMP, _) => (v, 0, 2, " А"),
        (FAN_RPM, _) => (v, 0, 0, " об/мин"),
        (USAGE, _) => (v, 0, 1, " %"),
        (_, "mOhm") => (v, 2, 2, " мОм"),
        (_, "MB") => (v / 1024.0, 1, 1, " ГБ"),
        (_, "GB") => (v / 1000.0, 2, 2, " ТБ"),
        (_, "MB/s") => (v, 1, 1, " МБ/с"),
        _ => (v, 0, 2, ""),
    };
    decimal(value, least, most) + unit
}

/// «P-Core #1» of the library is «P-core 0» in HWiNFO; E-cores continue the numbering of the P-cores.
fn core_name(name: &str, performance: i32) -> Option<String> {
    let (kind, number) = name.split_once('#')?;
    let n: i32 = number.trim().parse().ok()?;
    match kind.trim() {
        "P-Core" => Some(format!("P-core {}", n - 1)),
        "E-Core" => Some(format!("E-core {}", performance + n - 1)),
        "CPU Core" => Some(format!("Core {}", n - 1)),
        _ => None,
    }
}

const LIMIT_REASONS: [(u32, &str, &str); 7] = [
    (0, "IA: PROCHOT", "PROCHOT"),
    (1, "IA: Thermal Event", "Перегрев"),
    (6, "IA: VR Thermal Alert", "Перегрев VRM"),
    (7, "IA: VR TDC", "Длительный ток VRM"),
    (8, "IA: Electrical Design Point/Other (ICCmax,PL4,SVID,DDR RAPL)", "Лимит тока"),
    (10, "IA: Package-Level RAPL/PBM PL1", "PL1"),
    (11, "IA: Package-Level RAPL/PBM PL2,PL3", "PL2"),
];

/// Hold MailboxLock.
/// The rest of what the memory controller keeps, by the datasheet of the 12th and 13th generation (volume 2).
fn more_timings(registers: &Registers<impl Driver>, pre: u64, cas: u64) -> Vec<(&'static str, &'static str, u64)> {
    const SECOND: &str = "Вторичные тайминги";
    const THIRD: &str = "Третичные тайминги";
    const REST: &str = "Обновление и сон";
    let bits = |value: u64, at: u32, count: u32| value >> at & ((1 << count) - 1);
    let mut list = vec![(SECOND, "tCWL", bits(cas, 24, 8)), (SECOND, "tRTP", bits(pre, 13, 7))];
    let cwl = bits(cas, 24, 8);
    // Half a burst: DDR4 and LPDDR4 send 8 at once, the newer ones 16.
    let burst = registers.bar(0xD800).filter(|kind| kind & 7 < 4).map(|kind| if [0, 3].contains(&(kind & 7)) { 4 } else { 8 });
    let mut after_write = |title, delay: u64, more: u64| list.extend(burst.and_then(|burst| delay.checked_sub(cwl + burst + more)).filter(|&t| t > 0).map(|t| (SECOND, title, t)));
    after_write("tWR", bits(pre, 32, 10), 0);
    let turn = registers.bar(0xE014);
    if let Some(turn) = turn {
        after_write("tWTR_L", bits(turn, 0, 9), 2);
        after_write("tWTR_S", bits(turn, 9, 9), 2);
    }
    if let Some(act) = registers.bar(0xE008) {
        list.extend([(SECOND, "tRRD_L", bits(act, 9, 6)), (SECOND, "tRRD_S", bits(act, 15, 7)), (SECOND, "tFAW", bits(act, 0, 9))]);
    }
    let eight = [(0, 7), (8, 7), (16, 7), (24, 7)];
    // Same bank group, another group, another rank, another module. Without a second rank or module there is 1.
    for (value, titles, places) in [(registers.bar(0xE00C), ["tRDRD_sg", "tRDRD_dg", "tRDRD_dr", "tRDRD_dd"], eight), (registers.bar(0xE018), ["tWRWR_sg", "tWRWR_dg", "tWRWR_dr", "tWRWR_dd"], eight),
        (registers.bar(0xE010), ["tRDWR_sg", "tRDWR_dg", "tRDWR_dr", "tRDWR_dd"], [(0, 8), (8, 8), (16, 8), (24, 8)]), (turn, ["tWRRD_sg", "tWRRD_dg", "tWRRD_dr", "tWRRD_dd"], [(0, 9), (9, 9), (18, 7), (25, 7)])] {
        let Some(value) = value else { continue };
        list.extend(titles.into_iter().zip(places).map(|(title, (at, count))| (THIRD, title, bits(value, at, count))).filter(|t| t.2 > 1));
    }
    if let Some(bank) = registers.bar(0xE488) {
        list.push((REST, "tRFCpb", bits(bank, 10, 11)));
    }
    if let Some(sleep) = registers.bar(0xE050) {
        list.extend([(REST, "tCKE", bits(sleep, 0, 7)), (REST, "tXP", bits(sleep, 7, 7))]);
    }
    list
}

fn fixed_cpu(registers: &Registers<impl Driver>) -> Vec<Fixed> {
    let mut list: Vec<Fixed> = [(0, "IA Voltage Offset", "Офсет ядер"), (2, "CLR (CBo/LLC/Ring) Voltage Offset", "Офсет кольца"),
        (5, "L2 E-core Voltage Offset", "Офсет L2 E-ядер"), (4, "SA Voltage Offset", "Офсет SA")]
        .map(|(domain, label, title)| (VOLT, label, "V", title, registers.oc_mailbox(Get::VoltageOffset, domain).map(voltage_offset))).into();
    // Which regulator feeds the cores.
    let Some(address) = registers.core_regulator() else { return list };
    // Bit 31: no limit set.
    if let Some(icc) = registers.oc_mailbox(Get::IccMax, address).filter(|icc| icc >> 31 == 0) {
        list.push((AMP, "IA IccMax", "A", "Лимит тока (IccMax)", Some((icc & 0x7FF) as f64 * 0.25)));
    }
    if let Some(line) = registers.load_line(address) {
        let milliohm = |v: u32| Some(v as f64 * 1000.0 / (1 << 20) as f64);
        list.push((OTHER, "IA AC Loadline", "mOhm", "AC Load Line", milliohm(line & 0xFFFF)));
        list.push((OTHER, "IA DC Loadline", "mOhm", "DC Load Line", milliohm(line >> 16)));
    }
    list
}

/// Bits 31:21 — signed, in 1/1024 V.
fn voltage_offset(data: u32) -> f64 {
    (data as i32 >> 21) as f64 / 1024.0
}

/// The model of a processor of family 6.
fn family6() -> Option<u32> {
    let id = std::arch::x86_64::__cpuid(1).eax;
    (id >> 8 & 15 == 6).then_some(id >> 4 & 15 | id >> 12 & 0xF0)
}

/// Alder Lake and Raptor Lake, family 6. Other processors keep only what the library reads.
pub(crate) fn gen12_to_14() -> bool {
    matches!(family6(), Some(0x97 | 0x9A | 0xB7 | 0xBA | 0xBF))
}

/// Skylake to Rocket Lake, desktop and laptop: one kind of cores. limits.rs sets less on them.
pub(crate) fn gen6_to_11() -> bool {
    matches!(family6(), Some(0x4E | 0x5E | 0x8E | 0x9E | 0x7D | 0x7E | 0xA5 | 0xA6 | 0x8C | 0x8D | 0xA7))
}

/// Meteor, Lunar and Arrow Lake.
pub(crate) fn core_ultra() -> bool {
    matches!(family6(), Some(0xAA | 0xAC | 0xB5 | 0xBD | 0xC5 | 0xC6))
}

/// This board feeds Vcore to the chip through a divider the library does not know of: 1.014 V read is 1.217 V in HWiNFO, 0.660 is 0.792.
fn vcore_scale(board: &str) -> f64 {
    if board.contains("MS-7D86") { 1.2 } else { 1.0 }
}

// The library knows this chip but not every board: inputs it calls «Voltage #1», «CPU I/O» and so on do not match here and are left out.
const BOARD_NAMES: [(&str, &str, &str, &str); 10] = [
    ("Voltage", "Vcore", "Vcore", "Напряжение ядер (Vcore)"),
    ("Voltage", "Vcore (about)", "Vcore", "Напряжение ядер (Vcore), примерно"),
    ("Voltage", "DIMM", "VDD2", "Контроллер памяти (VDD2)"),
    ("Voltage", "+12V", "+12V", "Линия +12 В"),
    ("Voltage", "+5V", "+5V", "Линия +5 В"),
    ("Voltage", "AVCC3", "+3.3V", "Линия +3.3 В"),
    ("Temperature", "VRM MOS", "MOS", "Мосфеты (VRM)"),
    ("Temperature", "PCH", "PCH", "Чипсет"),
    ("Temperature", "CPU Socket", "CPU Socket", "Сокет"),
    ("Temperature", "System", "System", "Плата"),
];

/// VDD, VDDQ and VPP the BIOS set in a DDR5 power chip: 0.8 V + 5 mV steps, 10 mV in the extended range of an overclocked module;
/// VPP from 1.5 V. The measured voltages need a write to that chip, so they stay out.
fn decode_rails(registers: [i32; 4]) -> Option<[f64; 3]> {
    let [a, b, c, range] = registers;
    if registers.iter().any(|&r| r < 0) {
        return None; // the bus did not answer
    }
    let rail = |value: i32, extended: i32| 0.8 + (value >> 1) as f64 * if range & extended != 0 { 0.010 } else { 0.005 };
    // Bits 7:6 and 2:1 of the range register belong to the 1.8 V and 1.0 V supplies.
    let rails = [rail(a, 0x20), rail(b, 0x18), 1.5 + (c >> 1) as f64 * 0.005];
    ((1.0..=2.1).contains(&rails[0]) && (1.0..=2.1).contains(&rails[1]) && (1.6..=2.1).contains(&rails[2])).then_some(rails)
}

/// Watts of a module: its power chip counts in 0.125 A or 0.125 W, for every rail or for all together. It counts amperes unless a program
/// (HWiNFO) has switched it. The set voltages stand in for the measured ones, they differ by a percent or so.
fn decode_power([a, b, c, select, units]: [i32; 5], rails: [f64; 3]) -> Option<f64> {
    let steps = [a, b & 0x3F, c & 0x3F].map(f64::from);
    let sum = match (units & 0x40 != 0, select & 2 != 0) {
        (true, true) => steps[0],
        (true, false) => steps.iter().sum(),
        (false, _) => steps.iter().zip(rails).map(|(amperes, volts)| amperes * volts).sum(),
    };
    (sum > 0.0).then_some(sum * 0.125)
}

/// Bit 30 marks a live channel, the low half is the temperature in 1/256 °C.
fn hottest_channel(raw: [i64; 6]) -> Option<f64> {
    raw.iter().filter(|&r| r & 0x4000_0000 != 0).map(|r| (r & 0xFFFF) as f64 / 256.0).filter(|&t| t > 0.0 && t < 150.0).reduce(f64::max)
}

const HOT_SPOT: &str = "GPU Hot Spot";
const GPU_NAMES: [(&str, &str, u32, &str, &str, &str); 10] = [
    ("Load", "GPU Core", USAGE, "GPU Core Load", "%", "Загрузка"),
    ("Clock", "GPU Core", CLOCK, "GPU Clock", "MHz", "Частота ядра"),
    ("Clock", "GPU Memory", CLOCK, "GPU Memory Clock", "MHz", "Частота видеопамяти"),
    ("Voltage", "GPU Core Voltage", VOLT, "GPU Core Voltage", "V", "Напряжение ядра"),
    ("Power", "GPU Package", WATT, "GPU Power", "W", "Мощность"),
    ("Temperature", "GPU Core", TEMP, "GPU Temperature", "°C", "Температура"),
    ("Temperature", HOT_SPOT, TEMP, "GPU Hot Spot Temperature", "°C", "Hot Spot"),
    ("Temperature", "GPU Memory Junction", TEMP, "GPU Memory Junction Temperature", "°C", "Видеопамять"),
    ("Load", "GPU Memory", USAGE, "GPU Memory Usage", "%", "Заполнение видеопамяти"),
    ("SmallData", "GPU Memory Used", OTHER, "GPU Memory Allocated", "MB", "Занято видеопамяти"),
];

// ---------- frame rate: RivaTuner measures it itself, HWiNFO only added the average and the lows ----------

const FRAMES_DEVICE: &str = "PresentMon"; // not shown on the page

/// Unmapped on drop. The number is how many bytes from its start may be touched.
struct View(MEMORY_MAPPED_VIEW_ADDRESS, usize);

impl View {
    /// At least `size` bytes, 0: the whole section.
    fn open(map: &OwnedHandle, access: FILE_MAP, size: usize) -> Option<View> {
        let view = unsafe { MapViewOfFile(HANDLE(map.as_raw_handle()), access, 0, 0, size) };
        let mut view = (!view.Value.is_null()).then_some(View(view, 0))?;
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // Any program can create a section with our name, and touching pages that are only reserved ends the process.
        let known = unsafe { VirtualQuery(Some(view.0.Value), &mut region, size_of_val(&region)) } != 0;
        view.1 = region.RegionSize;
        (known && region.State == MEM_COMMIT && view.1 >= size).then_some(view)
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = unsafe { UnmapViewOfFile(self.0) };
    }
}

/// The program RivaTuner is drawing over right now: its last frame times in µs, or None when there is none.
fn rtss_frames() -> Option<Vec<i32>> {
    const FRAME_TIMES: usize = 924; // RTSS_SHARED_MEMORY_APP_ENTRY.dwStatFrameTimeBuf
    const FRAME_COUNT: usize = 1024;
    let map = unsafe { OwnedHandle::from_raw_handle(OpenFileMappingW(FILE_MAP_READ.0, false, w!("RTSSSharedMemoryV2")).ok()?.0) };
    let view = View::open(&map, FILE_MAP_READ, 0)?;
    // Every `at` is inside the view: the header is in its first page, the table is checked below.
    let int = |at: usize| unsafe { view.0.Value.byte_add(at).cast::<u32>().read_unaligned() };
    // 'RTSS'; 2.16 added the foreground program.
    if int(0) != 0x5254_5353 || int(4) < 0x20010 {
        return None;
    }
    let [size, start, count] = [8, 12, 16].map(|at| int(at) as usize);
    let foreground = int(72);
    if size < FRAME_TIMES + 4 * FRAME_COUNT || size.max(start) > i32::MAX as usize || count > 4096 || start + size * count > view.1 {
        return None;
    }
    let mut found = None;
    for at in (0..count).map(|i| start + i * size) {
        let process = int(at);
        if process == 0 || int(at + 276) == 0 || unsafe { GetTickCount() }.wrapping_sub(int(at + 272)) > 3000 {
            continue;
        }
        found = Some(at);
        if process == foreground {
            break;
        }
    }
    let times = found? + FRAME_TIMES;
    Some((0..FRAME_COUNT).map(|i| int(times + i * 4) as i32).collect())
}

/// Average and the mean of the slowest 1 % and 0.1 % of frames, in FPS.
fn lows(times: &[i32]) -> Option<[f64; 3]> {
    let mut frames: Vec<i64> = times.iter().filter(|&&t| t > 0 && t < 10_000_000).map(|&t| t as i64).collect(); // the buffer holds rare garbage
    if frames.len() < 100 {
        return None;
    }
    frames.sort_unstable_by(|a, b| b.cmp(a));
    // shortcut: 1024 frames, so 0.1 % is the single worst one
    Some([1, 100, 1000].map(|part| {
        let slowest = &frames[..(frames.len() / part).max(1)];
        1e6 / (slowest.iter().sum::<i64>() as f64 / slowest.len() as f64)
    }))
}

/// The process is there seconds before the mutex: the memory has to be free by the time HWiNFO creates its own.
fn hwinfo_runs() -> bool {
    let rights = SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0);
    // The mutex exists while HWiNFO shares its own memory.
    match unsafe { OpenMutexW(rights, false, w!(r"Global\HWiNFO_SM2_MUTEX")) } {
        Ok(mutex) => {
            drop(unsafe { OwnedHandle::from_raw_handle(mutex.0) });
            return true;
        }
        Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => return true, // it is there, only closed to us
        Err(_) => {}
    }
    running(|name| ["HWiNFO64.exe", "HWiNFO32.exe"].iter().any(|hwinfo| name.eq_ignore_ascii_case(hwinfo)))
}

/// Created or opened: RivaTuner may still hold the memory of the last game, or of HWiNFO that was closed.
fn section(name: &str) -> Option<OwnedHandle> {
    // HWiNFO started while this memory exists takes it for its own and crashes when it is smaller than it expects:
    // 33.4 MB in version 8.54. Only the pages written to take up RAM.
    const CAPACITY: u32 = 48 << 20;
    let name = HSTRING::from(name);
    let map = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, CAPACITY, &name) }
        .or_else(|_| unsafe { OpenFileMappingW((FILE_MAP_READ | FILE_MAP_WRITE).0, false, &name) }).ok()?;
    Some(unsafe { OwnedHandle::from_raw_handle(map.0) })
}

/// False when the section is not ours to write or smaller than the data.
fn write(map: &OwnedHandle, data: &[u8]) -> bool {
    let Some(view) = View::open(map, FILE_MAP_READ | FILE_MAP_WRITE, data.len()) else { return false };
    unsafe { view.0.Value.cast::<u8>().copy_from_nonoverlapping(data.as_ptr(), data.len()) };
    true
}

/// The memory of HWiNFO, version 2: the header, the devices, the readings.
fn layout(devices: &[Device], time: u64) -> Vec<u8> {
    const HEADER_SIZE: usize = 48;
    const DEVICE_SIZE: usize = 392;
    const READING_SIZE: usize = 460;
    let count: usize = devices.iter().map(|d| d.readings.len()).sum();
    let readings = HEADER_SIZE + devices.len() * DEVICE_SIZE;
    let mut data = Vec::with_capacity(readings + count * READING_SIZE);
    let ints = |data: &mut Vec<u8>, values: &[usize]| data.extend(values.iter().flat_map(|&v| (v as u32).to_le_bytes()));
    let name = |data: &mut Vec<u8>, text: &[u8], room: usize| {
        let end = data.len() + room;
        data.extend(&text[..text.len().min(room - 1)]);
        data.resize(end, 0);
    };
    let latin = |text: &str| text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect::<Vec<_>>();

    ints(&mut data, &[0x5369_5748, 2, 1]); // "HWiS"
    data.extend(time.to_le_bytes());
    ints(&mut data, &[HEADER_SIZE, DEVICE_SIZE, devices.len(), readings, READING_SIZE, count, 2000]);
    for (i, d) in devices.iter().enumerate() {
        ints(&mut data, &[i + 1, d.instance as usize]);
        name(&mut data, &latin(&d.name), 128);
        name(&mut data, &latin(&d.name), 128);
        name(&mut data, d.name.as_bytes(), 128);
    }
    for (i, d) in devices.iter().enumerate() {
        for (n, r) in d.readings.iter().enumerate() {
            ints(&mut data, &[r.kind as usize, i, (r.kind as usize) << 24 | n]);
            name(&mut data, &latin(&r.label), 128);
            name(&mut data, &latin(&r.label), 128);
            name(&mut data, &latin(r.unit), 16);
            for value in [r.value, r.min, r.max, r.sum / r.count as f64] {
                data.extend(value.to_le_bytes());
            }
            name(&mut data, r.label.as_bytes(), 128);
            name(&mut data, r.unit.as_bytes(), 16);
        }
    }
    data
}

static STATE: Mutex<State> = Mutex::new(State::NEW);

/// After a panic too: one bad reading must not end monitoring until the restart.
fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// One pass over sensors that are already updated. Not on the UI thread, one at a time.
pub fn collect(hardware: &[&Hardware], parts: u64, publish: bool) {
    let mut state = state();
    state.collect(hardware, parts, publish, MAP);
    state.remember(ticks());
}

/// The other commands of «Мониторинг»; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    Some(Ok(match op {
        "monitorSnapshot" => state().snapshot(&m["charts"], ticks()),
        "monitorStatus" => state().status.into(),
        "monitorSharing" => state().map.is_some().into(),
        "monitorFrames" => rtss_frames().is_some().into(),
        // Called from the UI thread, never waits: a pass in flight holds the state.
        "monitorCardHeat" => match STATE.try_lock() {
            Ok(state) => state.card_heat(ticks()),
            Err(TryLockError::Poisoned(e)) => e.into_inner().card_heat(ticks()),
            Err(TryLockError::WouldBlock) => None,
        }.into(),
        "monitorReset" => {
            let mut state = state();
            // The graphs stay: they are about the last minutes, not about the reset.
            for r in state.devices.iter_mut().flat_map(|d| &mut d.readings) {
                (r.min, r.max, r.sum, r.count) = (r.value, r.value, r.value, 1);
            }
            state.smart_at = None;
            Value::Null
        }
        // Called from the UI thread, never waits.
        "monitorPause" => {
            match STATE.try_lock() {
                Ok(mut state) => state.map = None,
                Err(TryLockError::Poisoned(e)) => e.into_inner().map = None,
                Err(TryLockError::WouldBlock) => {}
            }
            Value::Null
        }
        "monitorDispose" => {
            let mut state = state();
            (state.map, state.registers) = (None, Registers::NONE);
            Value::Null
        }
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio::tests::{Fake, processor};

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.001
    }

    #[test]
    fn a_page_reads_only_its_own_parts() {
        assert_eq!([parts_of("Видеокарта"), parts_of("Процессор"), parts_of("Обзор")], [GPU, CPU | BOARD, ALL & !DISKS]);
        assert_eq!(CPU | BOARD | MEMORY | GPU | DISKS, ALL);
    }

    #[test]
    fn a_pass_without_sensors() {
        let mut state = State::NEW;
        state.collect(&[], 0, false, "");
        assert!(state.status == "Передача выключена" && state.map.is_none() && state.snapshot(&Value::Null, 0).is_array());
    }

    fn card(degrees: f32) -> Hardware {
        let sensor = |kind, value| Sensor { kind, name: "GPU Core".into(), value: Some(value), ..Default::default() };
        Hardware { kind: "GpuNvidia", name: "Card".into(), sensors: vec![sensor("Temperature", degrees), sensor("Load", 40.0)], ..Default::default() }
    }

    #[test]
    fn the_hottest_card_counts_only_while_it_is_read() {
        let mut state = State::NEW;
        state.loaded = true; // without the registers of this PC
        assert_eq!(state.card_heat(0), None);
        state.collect(&[&card(50.0), &card(71.0)], GPU, false, "");
        state.remember(2000);
        assert_eq!(state.card_heat(4000), Some(71.0));
        assert_eq!(state.card_heat(9000), None); // the window went to the tray: nobody reads the card any more
        state.collect(&[], 0, false, "");
        state.remember(10_000);
        assert_eq!(state.card_heat(10_000), None);
    }

    #[test]
    fn the_page_gets_the_last_ten_minutes_of_the_rows_it_charts() {
        let mut state = State::NEW;
        state.loaded = true;
        let pass = |state: &mut State, second: i64, degrees| {
            state.collect(&[&card(degrees)], GPU, false, "");
            state.remember(second * 1000);
        };
        let past = |state: &State, second: i64, title: &str| {
            let rows = state.snapshot(&json!(["Видеокарта · Card|Температура"]), second * 1000)[0]["rows"].clone();
            rows.as_array().unwrap().iter().find(|row| row["title"] == title).unwrap()["past"].clone()
        };
        pass(&mut state, 0, 50.0);
        pass(&mut state, 2, 51.5);
        pass(&mut state, 3, 99.0); // too soon after the last one: the page asked out of turn
        assert_eq!(past(&state, 4, "Температура"), json!([[-4, 50.0], [-2, 51.5]]));
        assert!(past(&state, 4, "Загрузка").is_null()); // has its past, but no graph on the page
        pass(&mut state, 700, 60.0);
        assert_eq!(past(&state, 702, "Температура"), json!([[-2, 60.0]]));
    }

    #[test]
    fn a_card_and_a_module_get_their_rows() {
        let sensor = |kind, name: &str, value| Sensor { kind, name: name.into(), value: Some(value), ..Default::default() };
        let card = Hardware { kind: "GpuNvidia", name: "NVIDIA".into(), sensors: vec![sensor("Load", "GPU Core", 40.0), sensor("Power", "GPU Package", f32::NAN),
            sensor("Fan", "GPU Fan 1", 1200.0)], ..Default::default() };
        let module = Hardware { kind: "Memory", name: "DIMM #1".into(), slot: Some(1), rails: Some([0x82, 0xFC, 0x78, 0x62]),
            sensors: vec![sensor("Temperature", "DIMM #1", 42.25)], ..Default::default() };
        let mut state = State::NEW;
        state.collect(&[&card, &module], 0, false, "");
        let rows = |i: usize| state.devices[i].readings.iter().map(|r| (r.label.as_str(), r.value)).collect::<Vec<_>>();
        assert_eq!(rows(0), [("GPU Core Load", 40.0), ("GPU Fan1", 1200.0)]);
        assert_eq!((state.devices[1].title.as_str(), rows(1)[0], rows(1).len()), ("Планка · DIMMA2", ("SPD Hub Temperature", 42.25), 4));
    }

    #[test]
    fn a_ryzen_and_two_cards_have_their_rows() {
        let sensor = |kind, name: &str, value| Sensor { kind, name: name.into(), value: Some(value), ..Default::default() };
        let hardware = |kind, name: &str, sensors| Hardware { kind, name: name.into(), sensors, ..Default::default() };
        let cpu = hardware("Cpu", "AMD Ryzen 7 7800X3D", vec![sensor("Temperature", "CPU Package", 61.0), sensor("Temperature", "CCD1", 55.0), sensor("Clock", "CPU Core #1", 4500.0),
            sensor("Clock", "CPU Core #2", 5000.0), sensor("Power", "CPU Cores", 0.0)]);
        let cards = ["GpuNvidia", "GpuAmd"].map(|kind| hardware(kind, "Same", vec![sensor("Temperature", "GPU Core", 50.0)]));
        let mut state = State::NEW;
        state.loaded = true; // without the registers of this PC
        state.collect(&[&cpu, &cards[0], &cards[1]], CPU, false, "");
        let rows: Vec<_> = state.devices[0].readings.iter().filter(|r| r.fold.is_none()).map(|r| (r.label.as_str(), r.title.as_str(), r.value)).collect();
        assert_eq!(rows, [("Core Max Clock", "Частота ядер", 5000.0), ("CPU Package", "Температура", 61.0), ("CPU CCD1 (Tdie)", "Кристалл CCD1", 55.0)]);
        assert!(state.devices[0].readings.iter().any(|r| r.label == "Core 1 Clock"));
        let cards: Vec<_> = state.devices.iter().filter(|d| d.title.starts_with("Видеокарта")).map(|d| (d.name.as_str(), d.instance)).collect();
        assert_eq!(cards, [("dGPU [#0]: Same", 0), ("dGPU [#1]: Same", 1)]);
    }

    #[test]
    fn other_boards_show_their_own_names() {
        let sensor = |kind, name: &str, value| Sensor { kind, name: name.into(), value: Some(value), ..Default::default() };
        let rows = |sensors: Vec<Sensor>| {
            let chip = Hardware { kind: "SuperIO", name: "ITE IT8689E".into(), parent: Some("Gigabyte X".into()), sensors, ..Default::default() };
            let mut state = State::NEW;
            state.loaded = true; // no driver
            state.collect(&[&chip], BOARD, false, "");
            assert_eq!(state.devices[0].title, "Материнская плата · Gigabyte X");
            state.devices[0].readings.iter().map(|r| (r.title.clone(), r.value)).collect::<Vec<_>>()
        };
        assert_eq!(rows(vec![sensor("Temperature", "Temperature #1", 38.0), sensor("Fan", "Fan #1", 900.0), sensor("Fan", "Fan #2", 0.0)]),
            [("Temperature #1".to_string(), 38.0), ("Fan #1".to_string(), 900.0)]);
        assert_eq!(rows(vec![]), [("Датчики недоступны или закрыты в BIOS".to_string(), 1.0)]);
    }

    #[test]
    fn cores_are_numbered_as_in_hwinfo() {
        assert_eq!(core_name("P-Core #1", 8).as_deref(), Some("P-core 0"));
        assert_eq!(core_name("E-Core #1", 8).as_deref(), Some("E-core 8"));
        assert_eq!(core_name("Core Max", 8), None);
        assert_eq!(core_name("P-Core #1 Distance to TjMax", 8), None);
    }

    #[test]
    fn registers_are_decoded() {
        assert!(near(voltage_offset(0xF340_0000), -0.0996) && voltage_offset(0) == 0.0);
        let [vdd, vddq, vpp] = decode_rails([0x82, 0xFC, 0x78, 0x62]).unwrap();
        assert!(near(vdd, 1.45) && near(vddq, 1.43) && near(vpp, 1.8));
        assert_eq!(decode_rails([-1, 0xFC, 0x78, 0x62]), None);

        let rails = [1.45, 1.43, 1.8];
        assert!(near(decode_power([8, 2, 1, 0, 0x05], rails).unwrap(), (8.0 * 1.45 + 2.0 * 1.43 + 1.8) / 8.0));
        assert_eq!(decode_power([8, 0xC2, 1, 0, 0x45], rails), Some(11.0 / 8.0));
        assert_eq!(decode_power([14, 2, 1, 2, 0x45], rails), Some(14.0 / 8.0));
        assert_eq!(decode_power([0, 0, 0, 0, 0x05], rails), None);
        assert_eq!(hottest_channel([0x4000_2A80, 0x4000_3048, 0x7000, 0, 0, 0]), Some(48.28125));
        assert_eq!(hottest_channel([0; 6]), None);
        assert!(near(1.014 * vcore_scale("MSI MEG Z790 ACE (MS-7D86)"), 1.217) && vcore_scale("ASUS") == 1.0);
    }

    #[test]
    fn slow_frames_count_and_garbage_does_not() {
        let mut times = vec![10_000; 990];
        times.extend([20_000; 10]);
        times.push(1_433_423_648);
        let [average, low1, _] = lows(&times).unwrap();
        assert!((average - 99.0).abs() < 0.1 && (low1 - 50.0).abs() < 0.1);
        assert_eq!(lows(&[0; 1024]), None);
    }

    #[test]
    fn settings_of_the_bios_are_only_read() {
        let fake = Fake::default();
        let list = fixed_cpu(&processor(&fake));
        assert_eq!(list.iter().map(|f| f.1).collect::<Vec<_>>(), ["IA Voltage Offset", "CLR (CBo/LLC/Ring) Voltage Offset", "L2 E-core Voltage Offset",
            "SA Voltage Offset", "IA IccMax", "IA AC Loadline", "IA DC Loadline"]);
        assert!(near(list[0].4.unwrap(), -0.0996) && list[4].4 == Some(308.0) && near(list[5].4.unwrap(), 0.488) && near(list[6].4.unwrap(), 0.977));
        let ask = |command: u64| (0x150, (0x8000_0000 | command) << 32);
        assert_eq!(*fake.written.borrow(), [ask(0x010), ask(0x210), ask(0x510), ask(0x410), ask(0x004), ask(0x316), (0x608, 0), (0x607, 0x8003_0118)]);
    }

    fn rows(kind: u32, unit: &'static str, values: &[(&str, f64)]) -> String {
        let mut d = Device { name: "".into(), instance: 0, title: "".into(), pass: 1, readings: vec![] };
        values.iter().for_each(|(title, value)| d.set(kind, title, unit, Some(*value), title));
        summary(&d.readings.iter().collect::<Vec<_>>())
    }

    #[test]
    fn a_folded_list_has_a_summary() {
        assert_eq!(rows(CLOCK, "MHz", &[("P-core 0", 5000.0), ("P-core 1", 5200.0), ("E-core 8", 4000.0)]), "P 5100 МГц · E 4000 МГц");
        assert_eq!(rows(TEMP, "°C", &[("P-core 0", 40.0), ("E-core 8", 50.0)]), "ср. 45 °C");
        assert_eq!(rows(OTHER, "Yes/No", &[("PL1", 1.0), ("PL2", 0.0)]), "PL1");
        assert_eq!(rows(OTHER, "Yes/No", &[("PL1", 0.0)]), "нет");
        assert_eq!(rows(TEMP, "°C", &[]), "—");
    }

    #[test]
    fn all_timings_are_read() {
        // As read from DDR5-7200 with one module of one rank in every channel.
        let mut fake = Fake { fixed: vec![(0xD800, 1), (0xE008, 0x6D04_1420), (0xE00C, 0x0101_088E), (0xE010, 0x0101_1414), (0xE014, 0x0204_5C3C), (0xE018, 0x0101_080E),
            (0xE050, 0x0555_C40A), (0xE488, 0x0B49_1014)], ..Default::default() };
        let read = |fake: &Fake| more_timings(&processor(fake), 0x0158_DC56_2B41_802B, 0x1E22_0020).into_iter().map(|t| (t.1, t.2)).collect::<Vec<_>>();
        assert_eq!(read(&fake), [("tCWL", 30), ("tRTP", 12), ("tWR", 48), ("tWTR_L", 20), ("tWTR_S", 6), ("tRRD_L", 10), ("tRRD_S", 8), ("tFAW", 32), ("tRDRD_sg", 14), ("tRDRD_dg", 8),
            ("tWRWR_sg", 14), ("tWRWR_dg", 8), ("tRDWR_sg", 20), ("tRDWR_dg", 20), ("tWRRD_sg", 60), ("tWRRD_dg", 46), ("tRFCpb", 580), ("tCKE", 10), ("tXP", 8)]);
        // An unknown kind of memory: what depends on it is left out.
        fake.fixed[0].1 = 7;
        assert!(!read(&fake).iter().any(|t| ["tWR", "tWTR_L", "tWTR_S"].contains(&t.0)));
    }

    /// As administrator, on Intel's 12th to 14th generation. Only reads.
    #[test]
    #[ignore]
    fn timings_of_this_computer() {
        let registers = Registers::load();
        for offset in [0xD800, 0x5E04, 0xE000, 0xE004, 0xE008, 0xE00C, 0xE010, 0xE014, 0xE018, 0xE050, 0xE070, 0xE088, 0xE438, 0xE43C, 0xE488, 0xE4C0] {
            println!("{offset:X}: {:08X?} {:08X?} {:08X?}", registers.bar(offset), registers.bar(offset + 0x800), registers.bar(offset + 0x10000));
        }
        let wide = |offset| registers.bar_wide(offset).unwrap();
        more_timings(&registers, wide(0xE000), wide(0xE070)).iter().for_each(|t| println!("{t:?}"));
    }

    /// Never under the real name: RivaTuner reads that one.
    #[test]
    fn readings_are_shared_as_hwinfo_does_it() {
        let name = format!(r"Local\PulseTest-{}", std::process::id());
        let held = section(&name).unwrap(); // as RivaTuner holds it between games
        let mut state = State::NEW;
        let d = device(&mut state.devices, 1, "CPU [#0]: test", 7, "".into());
        d.set(TEMP, "CPU Package", "°C", Some(40.0), "");
        d.set(TEMP, "CPU Package", "°C", Some(50.0), "");
        state.publish(true, &name);
        if hwinfo_runs() {
            assert!(state.map.is_none());
            return;
        }
        assert!(state.map.is_some(), "{}", state.status);
        let view = View::open(&held, FILE_MAP_READ, 48 << 20).unwrap();
        let data = unsafe { std::slice::from_raw_parts(view.0.Value.cast::<u8>(), 48 + 392 + 460) };
        let int = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let real = |at: usize| f64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        assert_eq!([0, 4, 20, 24, 28, 32, 36, 40].map(int), [0x5369_5748, 2, 48, 392, 1, 440, 460, 1]);
        assert_eq!([int(48), int(52), int(440), int(444), int(448)], [1, 7, 1, 0, 1 << 24]);
        assert!(data[56..].starts_with(b"CPU [#0]: test\0") && data[452..].starts_with(b"CPU Package\0"));
        assert!(data[708..].starts_with(b"\xB0C\0") && data[884..].starts_with("°C\0".as_bytes()));
        assert_eq!([724, 732, 740, 748].map(real), [50.0, 40.0, 50.0, 45.0]);
        state.publish(false, &name);
        assert!(state.map.is_none());
    }

    #[test]
    fn a_section_that_is_too_small_is_not_used() {
        let name = format!(r"Local\PulseTest-{}-small", std::process::id());
        let small = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, 4096, &HSTRING::from(&name)) }.unwrap();
        let _small = unsafe { OwnedHandle::from_raw_handle(small.0) };
        assert!(!write(&section(&name).unwrap(), &[0; 8192]));

        // Large enough, but without memory behind it: a write there would end the process.
        let name = format!(r"Local\PulseTest-{}-reserved", std::process::id());
        let reserved = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE | SEC_RESERVE, 0, 48 << 20, &HSTRING::from(&name)) }.unwrap();
        let _reserved = unsafe { OwnedHandle::from_raw_handle(reserved.0) };
        assert!(!write(&section(&name).unwrap(), &[0; 8192]));
    }

    #[test]
    fn a_pause_never_waits_and_a_panic_does_not_end_monitoring() {
        let reading = state();
        assert_eq!(call("monitorPause", &Value::Null), Some(Ok(Value::Null)));
        drop(reading);
        let _ = std::thread::spawn(|| {
            let _state = state();
            panic!("expected");
        }).join();
        assert_eq!(call("monitorPause", &Value::Null), Some(Ok(Value::Null)));
        assert_eq!(call("monitorSharing", &Value::Null), Some(Ok(false.into())));
    }
}
