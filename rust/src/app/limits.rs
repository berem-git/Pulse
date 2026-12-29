//! «Процессор»: the thread that keeps the limits the user chose, the messages of the page.
use super::page::App;
use super::window::{app, attempt, lock, post};
use super::{folder, web};
use crate::limits::{Engine, LEAST, MOST, Settings, open};
use crate::ryzen;
use crate::shared::{Res, ticks};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

const PASS: Duration = Duration::from_secs(30);
const TRIAL: i64 = 60_000; // a crash this soon after a write counts as caused by it
const QUARREL: i64 = 300_000;

/// Of an Intel and of a Ryzen. Only those of the processor in this PC are ever filled, the others wait in config.json.
#[derive(Clone, Copy, Default, PartialEq)]
struct Chosen {
    intel: Settings,
    ryzen: ryzen::Settings,
}

impl Chosen {
    fn of(intel: &Settings, ryzen: &ryzen::Settings) -> Self {
        if ryzen::amd() { Self { ryzen: *ryzen, ..Self::default() } } else { Self { intel: *intel, ..Self::default() } }
    }
}

enum Order {
    Show,
    Set(Chosen, bool), // true: the user pressed «Применить»
    Quit(Sender<()>),
}

static ORDERS: Mutex<Option<Sender<Order>>> = Mutex::new(None);

/// The thread starts with the first order.
fn order(order: Order) {
    let mut orders = lock(&ORDERS);
    let thread = orders.get_or_insert_with(|| {
        let (sender, receiver) = channel();
        thread::spawn(move || {
            let mut keeper = Keeper::new();
            while let Err(e) = attempt(|| { keeper.run(&receiver); Ok(()) }) {
                keeper = Keeper { stopped: Some(format!("Ошибка: {e}")), ..Keeper::new() };
            }
        });
        sender
    });
    let _ = thread.send(order);
}

/// After config.json was read.
pub fn set(intel: &Settings, ryzen: &ryzen::Settings) {
    let chosen = Chosen::of(intel, ryzen);
    if chosen != Chosen::default() || lock(&ORDERS).is_some() {
        order(Order::Set(chosen, false));
    }
}

/// The processor gets back what the BIOS set.
pub fn stop() {
    let Some(orders) = lock(&ORDERS).take() else { return };
    let (sender, done) = channel();
    if orders.send(Order::Quit(sender)).is_ok() {
        let _ = done.recv_timeout(Duration::from_secs(2));
    }
}

/// Is there for a minute after every write, and as long as something goes beyond the BIOS. Found at the start: Pulse or the PC crashed
/// with these settings, they do not come back by themselves.
fn mark() -> PathBuf {
    folder().join("cpu-trying.txt")
}

/// What the BIOS set and what Pulse sent, of an Intel and of a Ryzen.
const INTEL: &str = "cpu-bios.json";
const RYZEN: &str = "ryzen-bios.json";

fn keep(file: &str, memory: &impl Serialize) -> Res<()> {
    let text = serde_json::to_string(memory).map_err(|e| e.to_string())?;
    fs::write(folder().join(file), text).map_err(|e| format!("{file} не записался: {e}"))
}

pub fn kept<M: DeserializeOwned + Default>(file: &str) -> M {
    fs::read_to_string(folder().join(file)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Windows counts its starts.
pub fn boot() -> u32 {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters")
        .and_then(|key| key.get_value("BootId")).unwrap_or(0)
}

/// The processor of this PC.
enum Cpu {
    Intel(Engine),
    Ryzen(ryzen::Engine),
}

impl Cpu {
    fn open() -> Res<Self> {
        if ryzen::amd() { ryzen::open(kept(RYZEN), boot()).map(Cpu::Ryzen) } else { open(kept(INTEL), boot()).map(Cpu::Intel) }
    }

    fn is_reset(&self) -> bool {
        match self {
            Cpu::Intel(cpu) => cpu.is_reset(),
            Cpu::Ryzen(cpu) => cpu.is_reset(),
        }
    }

    fn holds(&self) -> bool {
        match self {
            Cpu::Intel(cpu) => cpu.holds(),
            Cpu::Ryzen(cpu) => cpu.holds(),
        }
    }

    fn risky(&self, chosen: &Chosen) -> bool {
        match self {
            Cpu::Intel(cpu) => cpu.risky(&chosen.intel),
            Cpu::Ryzen(cpu) => cpu.risky(&chosen.ryzen),
        }
    }

    /// See Engine::apply of an Intel, a Ryzen takes everything or nothing.
    fn apply(&mut self, chosen: &Chosen) -> Res<Option<(Chosen, String)>> {
        match self {
            Cpu::Intel(cpu) => Ok(cpu.apply(&chosen.intel, |memory| keep(INTEL, memory))?.map(|(intel, refused)| (Chosen { intel, ..*chosen }, refused))),
            Cpu::Ryzen(cpu) => cpu.apply(&chosen.ryzen, |memory| keep(RYZEN, memory)).map(|()| None),
        }
    }

    /// On leaving. An Intel gets the BIOS back whole, and only while it still holds all Pulse sent. On a Ryzen laptop the firmware moves
    /// single limits by itself: there every setting that is still as Pulse sent it goes back, the others are left alone.
    fn leave(&mut self) {
        match self {
            Cpu::Intel(cpu) if cpu.is_reset() || !cpu.holds() => {}
            Cpu::Intel(_) => self.restore(),
            Cpu::Ryzen(cpu) => {
                cpu.release();
                let _ = keep(RYZEN, &cpu.memory);
            }
        }
    }

    /// What the BIOS set, and the file knows of it.
    fn restore(&mut self) {
        let _ = match self {
            Cpu::Intel(cpu) => { cpu.restore(); keep(INTEL, &cpu.memory) }
            Cpu::Ryzen(cpu) => { cpu.restore(); keep(RYZEN, &cpu.memory) }
        };
    }
}

struct Keeper {
    settings: Chosen,
    engine: Option<Cpu>,
    error: Option<String>,   // nothing can be set on this PC
    stopped: Option<String>, // until the user presses «Применить»
    refused: Option<String>, // the rest is in force
    trial: Option<i64>,      // when the mark goes
    rewrites: (u32, i64),
}

impl Keeper {
    fn new() -> Self {
        let stopped = mark().is_file().then(|| "В прошлый раз Pulse или компьютер завершились аварийно, поэтому ваши настройки не включены, действуют настройки BIOS. Если были сбои, выберите значения осторожнее.".into());
        Self { settings: Chosen::default(), engine: None, error: None, stopped, refused: None, trial: None, rewrites: (0, 0) }
    }

    fn active(&self) -> bool {
        self.stopped.is_none() && self.settings != Chosen::default()
    }

    fn run(&mut self, orders: &Receiver<Order>) {
        loop {
            // Nothing to keep: the thread sleeps until somebody asks.
            let got = if self.active() || self.trial.is_some() { orders.recv_timeout(PASS) } else { orders.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            match got {
                Ok(Order::Show) => self.show(),
                Ok(Order::Set(settings, user)) => {
                    self.settings = settings;
                    if user {
                        (self.stopped, self.refused) = (None, None);
                        self.rewrites = (0, 0);
                    }
                    if user || self.active() {
                        self.write();
                    }
                    self.show();
                }
                Ok(Order::Quit(done)) => {
                    if let Some(engine) = &mut self.engine {
                        engine.leave();
                    }
                    if self.trial.is_some() {
                        let _ = fs::remove_file(mark());
                    }
                    let _ = done.send(());
                    return;
                }
                Err(RecvTimeoutError::Timeout) => self.pass(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    fn open(&mut self) {
        if self.engine.is_none() {
            match Cpu::open() {
                Ok(mut engine) => {
                    // Pulse was killed, the PC runs on: the processor still holds the old settings.
                    if self.stopped.is_some() && !engine.is_reset() {
                        engine.restore();
                    }
                    (self.engine, self.error) = (Some(engine), None);
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(Cpu::Intel(engine)) = &self.engine {
            self.settings.intel = engine.possible(&self.settings.intel);
        }
    }

    fn write(&mut self) {
        let asked = self.settings.intel; // as in config.json
        self.open();
        let Some(engine) = &mut self.engine else { return };
        let done = fs::write(mark(), "").map_err(|e| e.to_string()).and_then(|()| engine.apply(&self.settings));
        if let Ok(Some((rest, _))) = &done {
            self.settings = *rest;
            let rest = rest.intel;
            // What was refused must not come to life by itself after an update of the BIOS. Newer settings of the user stay.
            post(move || {
                let saved = app(|a| if a.config.cpu == asked { a.config.cpu = rest; a.save() } else { Ok(()) });
                if let Some(Err(e)) = saved {
                    web::toast(&e, true);
                }
            });
        }
        let risky = done.is_ok() && engine.risky(&self.settings);
        self.trial = Some(if risky { i64::MAX } else { ticks() + TRIAL });
        match done {
            Ok(Some((_, refused))) => self.refused = Some(refused),
            Ok(None) => {}
            Err(e) => self.stopped = Some(e),
        }
    }

    fn pass(&mut self) {
        if self.trial.is_some_and(|end| ticks() >= end) {
            self.trial = None;
            let _ = fs::remove_file(mark());
        }
        if !self.active() {
            return;
        }
        let Some(engine) = &self.engine else { return };
        if engine.holds() {
            return;
        }
        // Waking up brings back the numbers of the BIOS. Somebody who does it all the time is another program.
        self.rewrites = if ticks() - self.rewrites.1 < QUARREL { (self.rewrites.0 + 1, ticks()) } else { (1, ticks()) };
        if !engine.is_reset() || self.rewrites.0 > 3 {
            self.stopped = Some("Настройки процессора меняет другая программа, Pulse их больше не трогает. Закройте её и нажмите «Применить».".into());
            // Not touched must not mean left behind: a Ryzen gets back what is still as Pulse sent it, its curve first of all.
            if let Some(ryzen @ Cpu::Ryzen(_)) = &mut self.engine {
                ryzen.leave();
                self.stopped = Some("Лимиты процессора меняет прошивка ноутбука или другая программа. Остальные настройки Pulse вернул к значениям BIOS и больше их не трогает. Чтобы включить снова, нажмите «Применить».".into());
            }
            return;
        }
        self.write();
    }

    fn show(&mut self) {
        self.open();
        let settings = if ryzen::amd() { json!(self.settings.ryzen) } else { json!(self.settings.intel) };
        let mut message = json!({ "type": "limits", "settings": settings, "least": LEAST, "most": MOST, "offsets": {} });
        if let Some(Cpu::Ryzen(engine)) = &self.engine {
            (message["bios"], message["cards"]) = cards(engine.rows());
        }
        if let Some(Cpu::Intel(engine)) = &self.engine {
            let ([long, short, performance, efficient, ring, amperes], [power, ratios, current]) = (engine.bios(), engine.open_to());
            message["bios"] = json!({ "long": long, "short": short, "performance": performance, "efficient": efficient, "ring": ring, "current": amperes });
            let [cores, cache, l2] = engine.offsets(); // of the BIOS, the lowest, the highest
            message["offsets"] = json!({ "offset": cores, "cache": cache, "l2": l2 });
            message["power"] = power.into();
            message["ratios"] = ratios.into();
            message["faster"] = engine.faster.into();
            message["current"] = current.into();
            message["least"] = json!(engine.least());
            message["unknownVolts"] = engine.unknown_voltage().into();
        }
        message["error"] = json!(self.error);
        message["stopped"] = json!(self.stopped);
        message["refused"] = json!(self.refused);
        message["active"] = (self.active() && self.error.is_none()).into();
        post(move || web::send(message));
    }
}

/// What the page shows of a Ryzen: the values of the BIOS by the names of its settings, and the three cards with their sliders. A row is the
/// value of the BIOS, the lowest and the highest that can be chosen; None: this processor has no such setting.
fn cards(rows: [Option<[i32; 3]>; 7]) -> (Value, Value) {
    const KEYS: [&str; 7] = ["stapm", "fast", "slow", "tdc", "edc", "heat", "curve"];
    let bios: serde_json::Map<_, _> = KEYS.iter().zip(rows).map(|(key, row)| (key.to_string(), json!(row.map(|row| row[0])))).collect();
    let line = |i: usize, title: &str, unit: &str, usual: [i32; 2]| rows[i].map(|[_, least, most]| json!({ "key": KEYS[i], "title": title, "unit": unit, "least": least, "most": most, "usual": usual }));
    let card = |title: &str, note: &str, closed: &str, lines: Vec<Option<Value>>| json!({ "title": title, "note": note, "closed": closed, "rows": lines.into_iter().flatten().collect::<Vec<_>>() });
    // A desktop Ryzen 3000 or 5000 has one power limit.
    let power = if rows[0].is_none() && rows[2].is_none() { "Мощность (PPT)" } else { "Быстрый (PPT)" };
    let cards = json!([
        card("Мощность и ток", "Сколько ватт процессор может потреблять и сколько ампер брать, долго и в коротком рывке. Упрётся — сбросит частоту. Ток можно только снижать.",
            "Pulse не нашёл у этого процессора лимитов мощности и тока.",
            vec![line(0, "Долгий (STAPM)", "Вт", [0, 400]), line(1, power, "Вт", [0, 400]), line(2, "Медленный", "Вт", [0, 400]), line(3, "Ток долгий (TDC)", "А", [0, 400]), line(4, "Ток пиковый (EDC)", "А", [0, 400])]),
        card("Температура", "Выше неё процессор сам сбрасывает частоту. Ниже — тише и холоднее, но медленнее под нагрузкой. Поднять её выше, чем в BIOS, нельзя.",
            "Pulse не знает, где этот процессор хранит лимит температуры.",
            vec![line(5, "Лимит", "°C", [0, 125])]),
        card("Curve Optimizer", "Меньше напряжения всем ядрам сразу: холоднее и часто быстрее, но слишком глубокий минус даёт зависания и перезагрузки. Меняйте по 5 шагов и проверяйте.",
            "Недоступен: его нет у этого процессора, Pulse не умеет прочитать его обратно, или в BIOS у ядер разные значения либо часть ядер выключена — тогда Pulse их не трогает.",
            vec![line(6, "Все ядра", "шаг., один — это 3–5 мВ", [-50, 0])]),
    ]);
    (bios.into(), cards)
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    match kind {
        "limits" => {
            if lock(&ORDERS).is_none() {
                order(Order::Set(Chosen::of(&a.config.cpu, &a.config.ryzen), false)); // the thread has not seen the settings yet
            }
            order(Order::Show);
        }
        "limitsApply" => {
            let (old, settings) = ((a.config.cpu, a.config.ryzen), m["settings"].clone());
            if ryzen::amd() {
                a.config.ryzen = serde_json::from_value(settings).map_err(|e| e.to_string())?;
            } else {
                a.config.cpu = serde_json::from_value(settings).map_err(|e| e.to_string())?;
            }
            if let Err(e) = a.save() {
                (a.config.cpu, a.config.ryzen) = old;
                return Err(e);
            }
            order(Order::Set(Chosen::of(&a.config.cpu, &a.config.ryzen), true));
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_gets_the_rows_of_a_ryzen() {
        // A desktop Ryzen 5000 whose BIOS gave each core its own curve: one power limit, no curve.
        let (bios, cards) = cards([None, Some([142, 35, 1000]), None, Some([95, 20, 95]), Some([140, 20, 140]), Some([90, 60, 90]), None]);
        assert_eq!(bios, json!({ "stapm": null, "fast": 142, "slow": null, "tdc": 95, "edc": 140, "heat": 90, "curve": null }));
        let keys = |card: usize| cards[card]["rows"].as_array().unwrap().iter().map(|row| row["key"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!((keys(0), keys(1), keys(2)), (vec!["fast", "tdc", "edc"], vec!["heat"], vec![]));
        assert_eq!(cards[0]["rows"][0], json!({ "key": "fast", "title": "Мощность (PPT)", "unit": "Вт", "least": 35, "most": 1000, "usual": [0, 400] }));
        // The names are those ryzen::Settings reads.
        let settings: ryzen::Settings = serde_json::from_value(json!({ "stapm": 1, "fast": 2, "slow": 3, "tdc": 4, "edc": 5, "heat": 6, "curve": -7 })).unwrap();
        assert_eq!(json!(settings).as_object().unwrap().keys().collect::<Vec<_>>(), bios.as_object().unwrap().keys().collect::<Vec<_>>());
        assert_eq!(settings, ryzen::Settings { stapm: 1, fast: 2, slow: 3, tdc: 4, edc: 5, heat: 6, curve: Some(-7) });
    }
}
