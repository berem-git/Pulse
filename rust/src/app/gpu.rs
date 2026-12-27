//! «Видеокарта»: the thread that holds the card, the programs it steps back for, the messages of the page.
use super::page::{App, flag, text};
use super::window::{attempt, lock, post, tray, visible, with};
use super::{exe, folder, web};
use crate::geforce::GeForce;
use crate::radeon_tuning;
use crate::shared::{Moment, Res, running, ticks};
use crate::tuning::{CAPS, Card, Engine, Profile, Settings, fitted, presets};
use serde_json::{Value, json};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Shell::{NIIF_WARNING, NIM_MODIFY};

const PASS: i64 = 2000;
const START: i64 = 15_000; // at logon Afterburner may start a little later than Pulse

enum Order {
    Show,
    Set(Settings, bool), // true: the user did it, whatever stopped Pulse before is forgotten
    Use(String),
    Try(Profile),
    Keep,
    Cancel,
    Copy(String),
    Quit(Sender<()>),
}

static ORDERS: Mutex<Option<Sender<Order>>> = Mutex::new(None);

/// The thread starts with the first order.
fn order(order: Order) {
    let mut orders = lock(&ORDERS);
    let thread = orders.get_or_insert_with(|| {
        let (sender, receiver) = channel();
        thread::spawn(move || {
            let mut tuner = Tuner::new();
            while let Err(e) = attempt(|| { tuner.run(&receiver); Ok(()) }) {
                tuner = Tuner::new(); // the old one has given the fans back
                tuner.halted = Some(format!("Ошибка, видеокарта возвращена драйверу: {e}"));
            }
        });
        sender
    });
    let _ = thread.send(order);
}

/// After config.json was read.
pub fn set(settings: &Settings) {
    if settings.on || lock(&ORDERS).is_some() {
        order(Order::Set(settings.clone(), false));
    }
}

/// The fans go back to the driver. Windows does not wait long at its end.
pub fn stop() {
    let Some(orders) = lock(&ORDERS).take() else { return };
    let (sender, done) = channel();
    if orders.send(Order::Quit(sender)).is_ok() {
        let _ = done.recv_timeout(Duration::from_secs(4));
    }
}

/// Is there while the card holds settings of Pulse. Still there at the next start: Pulse or the PC crashed with them.
fn mark() -> PathBuf {
    folder().join("gpu-running.txt")
}

fn card() -> Res<Box<dyn Card>> {
    match GeForce::open() {
        Ok(card) => Ok(Box::new(card)),
        Err(e) => radeon_tuning::open().unwrap_or(Err(e)),
    }
}

/// A program that drives the card itself. Adrenalin leaves a GeForce alone.
fn rival(card: Option<&dyn Card>) -> Option<&'static str> {
    let radeon = card.is_some_and(|card| card.limits().volts.is_some());
    let mut found = None;
    running(|name| {
        let name = name.to_ascii_lowercase();
        found = if name == "msiafterburner.exe" { Some("MSI Afterburner") } else if name.starts_with("nv-uv") { Some("NV-UV") } else if radeon && name == "radeonsoftware.exe" { Some("AMD Adrenalin") } else { None };
        found.is_some()
    });
    found
}

/// Another Pulse.exe waits for the end of this one: killed in the Task Manager it cannot give the fans back itself.
pub fn guard(wait: impl FnOnce()) -> i32 {
    wait();
    if mark().is_file() && let Ok(mut card) = card() && rival(Some(&*card)).is_none() {
        let _ = card.release_fans();
    }
    0
}

struct Tuner {
    settings: Settings,
    engine: Option<Engine>,
    error: Option<String>, // there is no card to drive
    halted: Option<String>, // from the start on: the last run ended badly
    rival: Option<&'static str>,
    pass: u32,
    next: i64,
    guarded: bool,
}

impl Tuner {
    fn new() -> Self {
        let halted = mark().is_file().then(|| "В прошлый раз Pulse или компьютер завершились аварийно, поэтому настройки видеокарты не включены. Если были сбои, выберите профиль помягче.".into());
        Self { settings: Settings::default(), engine: None, error: None, halted, rival: None, pass: 0, next: ticks() + START, guarded: false }
    }

    fn run(&mut self, orders: &Receiver<Order>) {
        loop {
            let order = if self.busy() {
                orders.recv_timeout(Duration::from_millis((self.next - ticks()).max(0) as u64))
            } else {
                orders.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let done = match order {
                Err(RecvTimeoutError::Timeout) => { self.tick(); Ok(()) }
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(Order::Quit(done)) => {
                    if let Some(engine) = &mut self.engine {
                        engine.quit();
                    }
                    let _ = done.send(());
                    return;
                }
                Ok(order) => self.obey(order),
            };
            if let Err(e) = done {
                post(move || web::toast(&e, true));
            }
        }
    }

    /// Nothing to do: the thread sleeps until the next order.
    fn busy(&self) -> bool {
        let engine = self.engine.as_ref();
        // Switched off by restored settings: what is still on the card has to go.
        (self.settings.on || engine.is_some_and(|e| e.applied().is_some())) && self.halted.is_none() && engine.is_none_or(|e| e.blocked.is_none() && (e.active.is_some() || e.applied().is_some() || e.trial(0).is_some()))
    }

    fn obey(&mut self, order: Order) -> Res<()> {
        let user = !matches!(order, Order::Show | Order::Set(_, false));
        if user {
            self.forgive();
        }
        match order {
            Order::Set(settings, user) => {
                self.settings = settings;
                self.take_settings();
                if let Some(engine) = self.engine.as_mut().filter(|_| user) {
                    engine.cancel(); // the user has chosen something else
                }
                if user { self.tick() } else { return Ok(()) } // at the start: after a while
            }
            Order::Show => {
                let _ = self.open();
                self.look();
                self.show();
                return Ok(());
            }
            Order::Use(id) => {
                let profile = self.find(&id)?;
                self.try_out(profile)?;
                if id == "factory" && self.engine.as_ref().is_some_and(|e| e.blocked.is_none()) {
                    return self.obey(Order::Keep); // nothing to try
                }
            }
            Order::Try(profile) => self.try_out(profile)?,
            Order::Keep => {
                let name = self.open()?.card.name().to_string();
                let profile = self.open()?.keep().ok_or("время вышло, настройки уже отменены")?;
                with(move |a| a.keep_gpu(profile, name));
            }
            Order::Cancel => {
                self.open()?.cancel();
                self.tick();
            }
            Order::Copy(name) => {
                let profile = self.copy(name)?;
                with(move |a| a.add_gpu(profile));
            }
            Order::Quit(_) => {}
        }
        self.show();
        Ok(())
    }

    /// The user has decided anew. After a failure the card may have other handles: it is opened again.
    fn forgive(&mut self) {
        let failed = self.engine.as_ref().is_some_and(|e| e.blocked.is_some());
        if self.halted.take().is_some() || failed {
            self.engine = None;
            let _ = fs::remove_file(mark());
        }
    }

    fn open(&mut self) -> Res<&mut Engine> {
        if self.engine.is_none() {
            match card() {
                Ok(mut card) => {
                    // Left by a Pulse that was killed.
                    if self.halted.is_some() && rival(Some(&*card)).is_none() {
                        let _ = card.release_fans();
                    }
                    self.engine = Some(Engine::new(card, Box::new(|on| { let _ = if on { fs::write(mark(), "") } else { fs::remove_file(mark()) }; })));
                    self.error = None;
                    self.take_settings();
                }
                Err(e) => self.error = Some(e),
            }
        }
        self.engine.as_mut().ok_or_else(|| self.error.clone().unwrap_or_default())
    }

    fn look(&mut self) {
        self.rival = rival(self.engine.as_ref().map(|e| &*e.card));
    }

    fn find(&mut self, id: &str) -> Res<Profile> {
        let own = self.settings.profiles.iter().find(|p| p.id == id).cloned();
        let engine = self.open()?;
        own.or_else(|| presets(engine.card.limits()).into_iter().find(|p| p.id == id)).ok_or("нет такого профиля".into())
    }

    fn take_settings(&mut self) {
        let (active, card) = (self.settings.active.clone(), self.settings.card.clone());
        if self.engine.is_none() {
            return;
        }
        let profile = self.find(&active).ok();
        let (on, first, halted) = (self.settings.on, self.settings.first, self.halted.clone());
        if let Some(engine) = &mut self.engine {
            // What another card stood says nothing about this one.
            engine.active = profile.filter(|_| card == engine.card.name());
            (engine.on, engine.first) = (on, first);
            engine.blocked = halted.or(engine.blocked.take());
        }
    }

    fn try_out(&mut self, profile: Profile) -> Res<()> {
        self.open()?;
        self.look();
        if let Some(name) = self.rival.filter(|_| !self.settings.first) {
            return Err(format!("Сейчас картой управляет {name}. Закройте его или отдайте приоритет Pulse."));
        }
        self.save_foreign();
        let engine = self.open()?;
        fitted(&profile, engine.card.limits())?;
        engine.on = true;
        engine.try_out(profile);
        self.tick();
        Ok(())
    }

    /// What another program has left on the card becomes a profile before Pulse writes over it.
    fn save_foreign(&mut self) {
        if self.open().is_ok_and(|e| e.applied().is_none()) && let Ok(profile) = self.copy("Как было".into())
            && (profile.memory != 0 || profile.core != 0 || profile.volts != 0 || !profile.points.is_empty())
            && !self.settings.profiles.iter().any(|p| (&p.points, p.memory, p.core, p.volts) == (&profile.points, profile.memory, profile.core, profile.volts)) {
            self.settings.profiles.push(profile.clone());
            with(move |a| a.add_gpu(profile));
        }
    }

    fn copy(&mut self, name: String) -> Res<Profile> {
        let engine = self.open()?;
        let state = engine.card.state()?;
        let factory = engine.card.limits().power[1].max(1);
        let (mut points, [mut core, mut volts]) = (vec![], [0; 2]);
        if engine.card.limits().volts.is_some() {
            [core, volts] = [0, 1].map(|i| state.deltas.get(i).map_or(0, |d| d / 1000));
        } else if state.deltas.iter().any(|&d| d != 0) {
            points = state.deltas;
        }
        Ok(Profile { id: new_id(), name, core, volts, memory: state.memory, power: (state.power as f64 * 100.0 / factory as f64).round() as i32, points, ..Default::default() })
    }

    fn tick(&mut self) {
        self.next = ticks() + PASS;
        if self.open().is_err() {
            self.next = ticks() + 60_000;
        }
        if self.pass.is_multiple_of(2) {
            self.look();
        }
        self.pass += 1;
        let rival = self.rival.is_some();
        let Some(engine) = &mut self.engine else { return };
        let calm = engine.blocked.is_none();
        engine.tick(ticks(), rival);
        let news = engine.blocked.clone().filter(|_| calm);
        let fans = engine.applied().is_some_and(|p| !p.fan.is_empty());
        if fans && !self.guarded {
            const NO_WINDOW: u32 = 0x0800_0000;
            self.guarded = std::process::Command::new(exe()).args(["--gpu-guard", &std::process::id().to_string()]).creation_flags(NO_WINDOW).spawn().is_ok();
        }
        if let Some(text) = news {
            post(move || if visible() { web::toast(&text, true) } else { tray(NIM_MODIFY, Some(("Видеокарта", &text, NIIF_WARNING))) });
        }
    }

    fn show(&mut self) {
        let mut message = json!({ "type": "gpu", "on": self.settings.on, "first": self.settings.first, "active": self.settings.active, "kept": self.settings.kept,
            "profiles": self.settings.profiles, "rival": self.rival, "error": self.error, "caps": CAPS });
        if let Some(engine) = &mut self.engine {
            let (state, limits) = (engine.card.state(), engine.card.limits().clone());
            message["card"] = engine.card.name().into();
            message["mine"] = (engine.card.name() == self.settings.card).into();
            message["limits"] = json!({ "core": limits.core, "memory": limits.memory, "memoryClock": limits.memory_clock, "power": limits.percent(), "watts": limits.volts.is_none().then_some(limits.power[1] / 1000), "volts": limits.volts, "fan": limits.fan });
            message["presets"] = json!(presets(&limits));
            message["blocked"] = json!(engine.blocked);
            message["applied"] = json!(engine.applied());
            message["trial"] = json!(engine.trial(ticks()).map(|(p, left)| json!({ "name": p.name, "left": left })));
            message["temperature"] = json!(engine.card.temperature().ok());
            message["live"] = engine.card.live();
            match state {
                Ok(state) => {
                    // Without offsets the curve is the factory one.
                    if state.deltas.iter().all(|&d| d == 0) && (limits.volts.is_some() || state.curve.iter().any(|p| p[1] > 1200)) {
                        engine.stock = state.curve.clone();
                    }
                    message["curve"] = json!(state.curve);
                    message["memory"] = state.memory.into();
                    message["power"] = (state.power as u64 * 100 / limits.power[1].max(1) as u64).into();
                    message["fan"] = json!(state.fan);
                }
                Err(e) => message["error"] = e.into(),
            }
            message["stock"] = json!(engine.stock);
        }
        post(move || web::send(message));
    }
}

fn new_id() -> String {
    format!("g{}", Moment::now().utc)
}

fn checked_name(name: &str) -> Res<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 40 { Err("имя профиля: от 1 до 40 символов".into()) } else { Ok(name.into()) }
}

impl App {
    /// The settings in config.json and on the thread of the card stay the same.
    fn save_gpu(&mut self) {
        if let Err(e) = self.save() {
            web::toast(&e, true);
        }
        order(Order::Set(self.config.gpu.clone(), true));
    }

    fn add_gpu(&mut self, profile: Profile) {
        self.config.gpu.profiles.push(profile);
        self.save_gpu();
    }

    fn keep_gpu(&mut self, profile: Profile, card: String) {
        let gpu = &mut self.config.gpu;
        if gpu.card != card {
            gpu.kept.clear();
        }
        (gpu.card, gpu.active, gpu.on) = (card, profile.id.clone(), true);
        gpu.kept.retain(|id| *id != profile.id);
        gpu.kept.push(profile.id.clone());
        if let Some(own) = gpu.profiles.iter_mut().find(|p| p.id == profile.id) {
            *own = profile;
        } else if profile.id.starts_with('g') {
            gpu.profiles.push(profile);
        }
        self.save_gpu();
    }
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    let gpu = &mut a.config.gpu;
    match kind {
        "gpu" => order(Order::Show),
        "gpuOn" => {
            gpu.on = flag(m, "on")?;
            a.save_gpu();
        }
        "gpuFirst" => {
            gpu.first = flag(m, "first")?;
            a.save_gpu();
        }
        "gpuUse" => {
            let id = text(m, "id")?.to_string();
            let known = gpu.kept.contains(&id);
            gpu.on = true;
            if known {
                gpu.active = id;
                a.save_gpu();
            } else {
                order(Order::Set(gpu.clone(), true));
                order(Order::Use(id));
            }
        }
        // Edited on the page. A built-in profile stays as it is: its copy gets a name of its own.
        "gpuTry" => {
            let mut profile: Profile = serde_json::from_value(m["profile"].clone()).map_err(|e| e.to_string())?;
            profile.name = checked_name(&profile.name)?;
            if !gpu.profiles.iter().any(|p| p.id == profile.id) {
                profile.id = new_id();
            }
            gpu.on = true;
            order(Order::Set(gpu.clone(), true));
            order(Order::Try(profile));
        }
        "gpuKeep" => order(Order::Keep),
        "gpuCancel" => order(Order::Cancel),
        "gpuCopy" => order(Order::Copy(checked_name(text(m, "name")?)?)),
        "gpuDelete" => {
            let id = text(m, "id")?;
            gpu.profiles.retain(|p| p.id != id);
            gpu.kept.retain(|kept| kept != id);
            if gpu.active == id {
                gpu.active.clear();
            }
            a.save_gpu();
        }
        _ => {}
    }
    Ok(())
}
