//! «Процессор»: the thread that keeps the limits the user chose, the messages of the page.
use super::page::App;
use super::window::{attempt, lock, post};
use super::{folder, web};
use crate::limits::{Engine, LEAST, MOST, Memory, Settings, open};
use crate::shared::{Res, ticks};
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

enum Order {
    Show,
    Set(Settings, bool), // true: the user pressed «Применить»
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
pub fn set(settings: &Settings) {
    if *settings != Settings::default() || lock(&ORDERS).is_some() {
        order(Order::Set(*settings, false));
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

fn keep(memory: &Memory) -> Res<()> {
    let text = serde_json::to_string(memory).map_err(|e| e.to_string())?;
    fs::write(folder().join("cpu-bios.json"), text).map_err(|e| format!("cpu-bios.json не записался: {e}"))
}

/// Windows counts its starts.
fn boot() -> u32 {
    RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PrefetchParameters")
        .and_then(|key| key.get_value("BootId")).unwrap_or(0)
}

struct Keeper {
    settings: Settings,
    engine: Option<Engine>,
    error: Option<String>,   // nothing can be set on this PC
    stopped: Option<String>, // until the user presses «Применить»
    trial: Option<i64>,      // when the mark goes
    rewrites: (u32, i64),
}

impl Keeper {
    fn new() -> Self {
        let stopped = mark().is_file().then(|| "В прошлый раз Pulse или компьютер завершились аварийно, поэтому ваши настройки не включены, действуют настройки BIOS. Если были сбои, выберите значения осторожнее.".into());
        Self { settings: Settings::default(), engine: None, error: None, stopped, trial: None, rewrites: (0, 0) }
    }

    fn active(&self) -> bool {
        self.stopped.is_none() && self.settings != Settings::default()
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
                        self.stopped = None;
                        self.rewrites = (0, 0);
                    }
                    if user || self.active() {
                        self.write();
                    }
                    self.show();
                }
                Ok(Order::Quit(done)) => {
                    if let Some(engine) = self.engine.as_mut().filter(|engine| !engine.is_reset() && engine.holds()) {
                        engine.restore();
                        let _ = keep(&engine.memory);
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

    fn open(&mut self) -> Option<&mut Engine> {
        if self.engine.is_none() {
            let memory = fs::read_to_string(folder().join("cpu-bios.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
            match open(memory, boot()) {
                Ok(mut engine) => {
                    // Pulse was killed, the PC runs on: the processor still holds the old settings.
                    if self.stopped.is_some() && !engine.is_reset() {
                        engine.restore();
                        let _ = keep(&engine.memory);
                    }
                    (self.engine, self.error) = (Some(engine), None);
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(engine) = &self.engine {
            self.settings = engine.possible(&self.settings);
        }
        self.engine.as_mut()
    }

    fn write(&mut self) {
        self.open();
        let settings = self.settings;
        let Some(engine) = &mut self.engine else { return };
        let done = fs::write(mark(), "").map_err(|e| e.to_string()).and_then(|()| engine.apply(&settings, keep));
        let risky = done.is_ok() && engine.risky(&settings);
        self.trial = Some(if risky { i64::MAX } else { ticks() + TRIAL });
        if let Err(e) = done {
            self.stopped = Some(e);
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
            return;
        }
        self.write();
    }

    fn show(&mut self) {
        self.open();
        let mut message = json!({ "type": "limits", "settings": self.settings, "least": LEAST, "most": MOST });
        if let Some(engine) = &self.engine {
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
        message["active"] = (self.active() && self.error.is_none()).into();
        post(move || web::send(message));
    }
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    match kind {
        "limits" => {
            if lock(&ORDERS).is_none() {
                order(Order::Set(a.config.cpu, false)); // the thread has not seen the settings yet
            }
            order(Order::Show);
        }
        "limitsApply" => {
            let new: Settings = serde_json::from_value(m["settings"].clone()).map_err(|e| e.to_string())?;
            let old = std::mem::replace(&mut a.config.cpu, new);
            if let Err(e) = a.save() {
                a.config.cpu = old;
                return Err(e);
            }
            order(Order::Set(new, true));
        }
        _ => {}
    }
    Ok(())
}
