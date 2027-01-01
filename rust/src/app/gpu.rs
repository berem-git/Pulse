//! «Видеокарта»: the thread that holds the card, the programs it steps back for, the messages of the page.
use super::page::{App, flag, text};
use super::tools::background;
use super::window::{self, Pick, ask, attempt, lock, post, tray, visible, with};
use super::{exe, folder, web};
use crate::geforce::GeForce;
use crate::import;
use crate::radeon_tuning;
use crate::shared::{Moment, Res, running, ticks};
use crate::tuning::{CAPS, Card, Engine, Mark, Profile, Settings, State, fitted, presets, seen_stock};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Shell::{NIIF_WARNING, NIM_MODIFY};
use windows::core::w;

const PASS: i64 = 2000;
const START: i64 = 15_000; // at logon Afterburner may start a little later than Pulse

enum Order {
    Show,
    Set(Settings, bool), // true: the user did it, whatever stopped Pulse before is forgotten
    Use(String),
    Apply(Profile),
    Copy(String),
    Import(Option<String>), // the text of a file of Adrenalin, None: from Afterburner
    Slots,
    Export(Profile, usize), // into a slot of Afterburner
    ExportFile(Profile, PathBuf), // a file of Adrenalin with the factory settings: the new one goes beside it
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

const HELD: &str = "held";

fn leave(file: &Path, mark: Mark) {
    let _ = match mark {
        Mark::Gone => fs::remove_file(file),
        // On the disk before the card is written: the PC may go down the next moment.
        Mark::Trial | Mark::Held => fs::File::create(file).and_then(|mut file| {
            file.write_all(if mark == Mark::Held { HELD.as_bytes() } else { b"" })?;
            file.sync_all()
        }),
    };
}

/// The crash came right after the write. A file the crash has damaged counts as such too.
fn on_trial(file: &Path) -> bool {
    file.is_file() && fs::read(file).ok().as_deref() != Some(HELD.as_bytes())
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

/// The user has decided something, whatever stopped Pulse before is forgotten. After a crash only a profile chosen anew does it:
/// the one that may have caused the crash does not come back with a switch.
fn forgives(order: &Order, crashed: bool) -> bool {
    match order {
        Order::Show | Order::Import(_) | Order::Copy(_) | Order::Slots | Order::Export(..) | Order::ExportFile(..) | Order::Quit(_) => false,
        Order::Set(_, user) => *user && !crashed,
        Order::Use(_) | Order::Apply(_) => true,
    }
}

struct Tuner {
    settings: Settings,
    engine: Option<Engine>,
    error: Option<String>, // there is no card to drive
    halted: Option<String>, // from the start on: the last run ended badly
    told: bool,             // the user knows of it
    rival: Option<&'static str>,
    pass: u32,
    next: i64,
    guarded: bool,
}

impl Tuner {
    fn new() -> Self {
        let halted = on_trial(&mark()).then(|| "В прошлый раз компьютер или Pulse аварийно завершились сразу после включения профиля видеокарты, поэтому сейчас он не включён. Нажмите «Применить», чтобы включить его снова, а если были сбои, выберите профиль помягче.".into());
        Self { settings: Settings::default(), engine: None, error: None, halted, told: false, rival: None, pass: 0, next: ticks() + START, guarded: false }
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
        if self.halted.is_some() {
            return self.settings.on && !self.told;
        }
        // Switched off by restored settings: what is still on the card has to go.
        (self.settings.on || engine.is_some_and(|e| e.applied().is_some())) && engine.is_none_or(|e| e.blocked.is_none() && (e.active.is_some() || e.applied().is_some()))
    }

    fn obey(&mut self, order: Order) -> Res<()> {
        if forgives(&order, self.halted.is_some()) {
            self.forgive();
        }
        match order {
            Order::Set(settings, user) => {
                self.settings = settings;
                self.take_settings();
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
                self.apply(profile)?;
            }
            Order::Apply(profile) => self.apply(profile)?,
            Order::Copy(name) => {
                let profile = self.copy(name)?;
                with(move |a| a.add_gpu(profile));
            }
            Order::Import(file) => self.import(file)?,
            Order::Slots => self.slots()?,
            Order::Export(profile, slot) => self.export(profile, slot)?,
            Order::ExportFile(profile, file) => self.export_file(profile, file)?,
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
                    if mark().is_file() && rival(Some(&*card)).is_none() {
                        let _ = card.release_fans();
                    }
                    self.engine = Some(Engine::new(card, Box::new(|now| leave(&mark(), now))));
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
            // What was chosen for another card says nothing about this one.
            engine.active = profile.filter(|_| card == engine.card.name());
            (engine.on, engine.first) = (on, first);
            engine.blocked = halted.or(engine.blocked.take());
        }
    }

    fn apply(&mut self, profile: Profile) -> Res<()> {
        self.open()?;
        self.look();
        if let Some(name) = self.rival.filter(|_| !self.settings.first) {
            return Err(format!("Сейчас картой управляет {name}. Закройте его или выберите «Pulse главный»."));
        }
        fitted(&profile, self.open()?.card.limits())?;
        let found = self.foreign();
        self.settings.on = true;
        let engine = self.open()?;
        (engine.on, engine.active) = (true, Some(profile.clone()));
        self.tick();
        self.settings.profiles.extend(found.clone());
        let engine = self.open()?;
        if engine.applied() == Some(&profile) {
            let card = engine.card.name().to_string();
            self.settings.use_profile(profile.clone(), &card);
            with(move |a| {
                a.config.gpu.profiles.extend(found);
                a.config.gpu.use_profile(profile, &card);
                a.save_gpu(true);
            });
        } else if let Some(found) = found {
            with(move |a| a.add_gpu(found));
        }
        Ok(())
    }

    /// What another program has left on the card becomes a profile before Pulse writes over it.
    fn foreign(&mut self) -> Option<Profile> {
        if self.open().ok()?.applied().is_some() {
            return None;
        }
        let found = self.copy("Как было".into()).ok().filter(|p| p.memory != 0 || p.core != 0 || p.volts != 0 || !p.points.is_empty())?;
        let known = self.settings.profiles.iter().any(|p| (&p.points, p.memory, p.core, p.volts) == (&found.points, found.memory, found.core, found.volts));
        (!known).then_some(found)
    }

    fn copy(&mut self, name: String) -> Res<Profile> {
        let engine = self.open()?;
        let state = engine.card.state()?;
        let power = match engine.card.limits().power[1] {
            0 => 100, // the card has no limit to change
            factory => (state.power as f64 * 100.0 / factory as f64).round() as i32,
        };
        let (mut points, [mut core, mut volts]) = (vec![], [0; 2]);
        if engine.card.limits().volts.is_some() {
            [core, volts] = [0, 1].map(|i| state.deltas.get(i).map_or(0, |d| d / 1000));
        } else if state.deltas.iter().any(|&d| d != 0) {
            points = state.deltas;
        }
        Ok(Profile { id: new_id(), name, core, volts, memory: state.memory, power, points, ..Default::default() })
    }

    /// Only adds to the user's own profiles, the card is not touched.
    fn import(&mut self, file: Option<String>) -> Res<()> {
        let engine = self.open()?;
        let (pci, state) = (engine.card.pci(), engine.card.state()?);
        let (mut list, lost) = match file {
            None => (import::afterburner(&pci, &state.curve)?, vec![]),
            Some(xml) => {
                let top = factory_volts(&state);
                let (profile, lost) = import::adrenalin(&xml, &pci, engine.card.limits(), top)?;
                (vec![profile], lost)
            }
        };
        list.retain(|p| !self.settings.profiles.iter().any(|own| import::same(own, p)));
        if list.is_empty() {
            return Err("Новых профилей нет: все они уже есть в «Моих профилях».".into());
        }
        let id = new_id();
        for (i, profile) in list.iter_mut().enumerate() {
            profile.id = format!("{id}{i}");
        }
        let mut text = format!("Добавлено профилей: {}. Выберите нужный и нажмите «Применить».", list.len());
        if !lost.is_empty() {
            text += &format!(" Не удалось перенести: {}. Задайте вручную.", lost.join(", "));
        }
        self.settings.profiles.extend(list.clone());
        with(move |a| {
            a.config.gpu.profiles.extend(list);
            a.save_gpu(false);
            web::toast(&text, !lost.is_empty());
        });
        Ok(())
    }

    /// The page shows the slots of Afterburner, null without it.
    fn slots(&mut self) -> Res<()> {
        let engine = self.open()?;
        let slots = import::slots(&engine.card.pci(), &engine.card.state()?.curve).ok()
            .map(|slots| slots.iter().map(|slot| json!({ "taken": slot.is_some(), "profile": slot.as_ref().and_then(|s| s.as_ref()) })).collect::<Vec<_>>());
        post(move || web::send(json!({ "type": "gpuSlots", "slots": slots })));
        Ok(())
    }

    fn export(&mut self, profile: Profile, slot: usize) -> Res<()> {
        let engine = self.open()?;
        let profile = fitted(&profile, engine.card.limits())?;
        let curve = engine.card.state()?.curve;
        let by_hand = import::to_afterburner(&engine.card.pci(), &profile, slot, &curve, &engine.stock, &folder().join("afterburner-before.cfg"))?;
        let mut text = format!("«{}» сохранён в MSI Afterburner, профиль {slot}. Откройте Afterburner и нажмите цифру {slot}.", profile.name);
        if by_hand {
            text += " Кривая кулеров в Afterburner одна на все профили, её Pulse не менял.";
        }
        post(move || web::toast(&text, false));
        self.slots()
    }

    fn export_file(&mut self, profile: Profile, file: PathBuf) -> Res<()> {
        let engine = self.open()?;
        let (state, limits) = (engine.card.state()?, engine.card.limits());
        let xml = fs::read_to_string(&file).map_err(|e| format!("Файл не читается: {e}"))?;
        let (text, lost) = import::to_adrenalin(&xml, &engine.card.pci(), &fitted(&profile, limits)?, limits, factory_volts(&state))?;
        let stem = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let new = (1..).map(|i| file.with_file_name(format!("{stem} Pulse {i}.xml"))).find(|new| !new.exists()).ok_or("нет свободного имени")?;
        fs::write(&new, text).map_err(|e| format!("Файл не записался: {e}"))?;
        let mut text = format!("Готово: «{}». В Adrenalin нажмите «Импорт профиля» и выберите его.", new.file_name().unwrap_or_default().to_string_lossy());
        if !lost.is_empty() {
            text += &format!(" Не удалось перенести: {}. Задайте вручную.", lost.join(", "));
        }
        post(move || web::toast(&text, !lost.is_empty()));
        Ok(())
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
        // A profile that was not switched on at the start is news too: on the page it looks chosen.
        let late = !std::mem::replace(&mut self.told, true) && engine.on && engine.active.is_some();
        let news = engine.blocked.clone().filter(|_| calm || late);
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
        let mut message = json!({ "type": "gpu", "on": self.settings.on, "first": self.settings.first, "active": self.settings.active,
            "profiles": self.settings.profiles, "rival": self.rival, "error": self.error, "caps": CAPS });
        if let Some(engine) = &mut self.engine {
            let (state, limits) = (engine.card.state(), engine.card.limits().clone());
            message["card"] = engine.card.name().into();
            message["mine"] = (engine.card.name() == self.settings.card).into();
            message["limits"] = json!({ "core": limits.core, "coreClock": limits.core_clock, "memory": limits.memory, "memoryClock": limits.memory_clock, "power": limits.percent(), "watts": limits.volts.is_none().then_some(limits.power[1] / 1000), "volts": limits.volts, "fan": limits.fan });
            message["presets"] = json!(presets(&limits));
            message["blocked"] = json!(engine.blocked);
            message["applied"] = json!(engine.applied());
            message["temperature"] = json!(engine.card.temperature().ok());
            message["live"] = engine.card.live();
            match state {
                Ok(state) => {
                    // Without offsets the curve is the factory one.
                    if state.deltas.iter().all(|&d| d == 0) && (limits.volts.is_some() || state.curve.iter().any(|p| p[1] > 1200)) {
                        engine.stock = state.curve.clone();
                    }
                    let (stock, known) = if engine.stock.is_empty() && limits.volts.is_none() { seen_stock(&state) } else { (engine.stock.clone(), engine.stock.len()) };
                    message["guess"] = json!(stock.get(known).map(|p| p[0])); // mV from which on the factory curve is a guess
                    message["stock"] = json!(stock);
                    message["curve"] = json!(state.curve);
                    message["memory"] = state.memory.into();
                    message["power"] = (state.power as u64 * 100 / limits.power[1].max(1) as u64).into();
                    message["fan"] = json!(state.fan);
                }
                Err(e) => message["error"] = e.into(),
            }
        }
        post(move || web::send(message));
    }
}

/// mV of the fastest point of a Radeon, 0 when the driver does not show it.
fn factory_volts(state: &State) -> i32 {
    state.curve.last().map_or(0, |p| p[0] - state.deltas.get(1).map_or(0, |uv| uv / 1000))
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
    /// `chosen`: the user has decided something, whatever stopped Pulse before is forgotten.
    fn save_gpu(&mut self, chosen: bool) {
        if let Err(e) = self.save() {
            web::toast(&e, true);
        }
        order(Order::Set(self.config.gpu.clone(), chosen));
    }

    fn add_gpu(&mut self, profile: Profile) {
        self.config.gpu.profiles.push(profile);
        self.save_gpu(false);
    }
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    let gpu = &mut a.config.gpu;
    match kind {
        "gpu" => {
            if lock(&ORDERS).is_none() {
                order(Order::Set(gpu.clone(), false)); // switched off: the thread has not seen the settings yet
            }
            order(Order::Show);
        }
        "gpuOn" => {
            gpu.on = flag(m, "on")?;
            a.save_gpu(true);
        }
        "gpuFirst" => {
            gpu.first = flag(m, "first")?;
            a.save_gpu(true);
        }
        "gpuUse" => {
            let id = text(m, "id")?.to_string();
            gpu.on = true;
            order(Order::Set(gpu.clone(), false));
            order(Order::Use(id));
        }
        // Edited on the page. A built-in profile stays as it is: its copy gets a name of its own.
        "gpuApply" => {
            let mut profile: Profile = serde_json::from_value(m["profile"].clone()).map_err(|e| e.to_string())?;
            profile.name = checked_name(&profile.name)?;
            if !gpu.profiles.iter().any(|p| p.id == profile.id) {
                profile.id = new_id();
            }
            gpu.on = true;
            order(Order::Set(gpu.clone(), false));
            order(Order::Apply(profile));
        }
        "gpuCopy" => order(Order::Copy(checked_name(text(m, "name")?)?)),
        "gpuImport" if flag(m, "radeon")? => background(|| {
            let pick = || window::pick(Pick::Open(w!("Профиль, сохранённый в AMD Adrenalin"), w!("Профиль Adrenalin (*.xml)"), w!("*.xml")));
            let Some(path) = ask(pick).unwrap_or(Ok(None))? else { return Ok(()) };
            order(Order::Import(Some(fs::read_to_string(path).map_err(|e| format!("Файл не читается: {e}"))?)));
            Ok(())
        }),
        "gpuImport" => order(Order::Import(None)),
        "gpuSlots" => order(Order::Slots),
        "gpuExport" => {
            let mut profile: Profile = serde_json::from_value(m["profile"].clone()).map_err(|e| e.to_string())?;
            profile.name = checked_name(&profile.name)?;
            if let Some(slot) = m["slot"].as_u64() {
                order(Order::Export(profile, slot as usize));
                return Ok(());
            }
            background(|| {
                let pick = || window::pick(Pick::Open(w!("Файл, сохранённый в Adrenalin при заводских настройках"), w!("Профиль Adrenalin (*.xml)"), w!("*.xml")));
                let Some(path) = ask(pick).unwrap_or(Ok(None))? else { return Ok(()) };
                order(Order::ExportFile(profile, path.into()));
                Ok(())
            });
        }
        "gpuDelete" => {
            let id = text(m, "id")?;
            gpu.profiles.retain(|p| p.id != id);
            if gpu.active == id {
                gpu.active.clear();
            }
            a.save_gpu(false);
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_a_crash_only_a_chosen_profile_is_written() {
        let set = |user| Order::Set(Settings::default(), user);
        for order in [set(true), set(false), Order::Show, Order::Import(None), Order::Copy(String::new()), Order::Slots, Order::Export(Profile::default(), 1)] {
            assert!(!forgives(&order, true));
        }
        assert!(forgives(&Order::Use("uv1".into()), true) && forgives(&Order::Apply(Profile::default()), true));
        assert!(forgives(&set(true), false) && !forgives(&set(false), false));
    }

    #[test]
    fn only_a_crash_right_after_the_write_leaves_a_profile_out() {
        let file = std::env::temp_dir().join(format!("pulse-gpu-mark-{}", std::process::id()));
        assert!(!on_trial(&file));
        leave(&file, Mark::Trial);
        assert!(on_trial(&file));
        leave(&file, Mark::Held);
        assert!(file.is_file() && !on_trial(&file), "the fans still have to be given back");
        fs::write(&file, [0; 4]).unwrap(); // what a crash may leave of a file
        assert!(on_trial(&file));
        leave(&file, Mark::Gone);
        assert!(!file.exists());
    }

    #[test]
    fn a_profile_left_out_after_a_crash_is_told_once() {
        let tuner = |on, halted: Option<&str>, told| Tuner { settings: Settings { on, ..Default::default() }, halted: halted.map(Into::into), told, ..Tuner::new() };
        assert!(tuner(true, Some("crash"), false).busy(), "the thread has to wake up to say it");
        assert!(!tuner(true, Some("crash"), true).busy() && !tuner(false, Some("crash"), false).busy());
        assert!(tuner(true, None, true).busy());
    }
}
