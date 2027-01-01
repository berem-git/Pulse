//! Settings of the graphics card: the profiles, the curve they make, and when they are written. The card itself is behind `Card`.
//! What the driver does with a curve was learnt from simple-nvidia-undervolt (MIT).
use crate::fans::{interp, normal_curve, parse};
use crate::shared::Res;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::thread::sleep;
use std::time::Duration;

const SLEPT: i64 = 15_000; // no pass for longer: the PC was asleep
const TRIAL: i64 = 120_000; // the PC going down this soon after a write counts as caused by it: nobody switches a black screen off at once
const CHECK: u32 = 5; // passes between two looks at what the card holds
const REWRITES: u32 = 3; // when Pulse goes first and another program writes over it
const BAND: usize = 25; // points under the cap that move with it: under load the card settles a little below the cap
const DROP: i32 = 100; // MHz the points above the cap are asked to stay under it, more than the curve moves with the temperature
const BIN: i32 = 16_000; // kHz, the coarsest step of the clock
const BOOST: i32 = 1200; // MHz: while the card changes its state the whole curve reads lower than this
// How the factory curve goes on where it is hidden: within 20 MHz of a real RTX 5070 Ti, not compared with other cards.
const STEEPEST: f32 = 4.5; // MHz per mV
const FLAT_AFTER: f32 = 460.0; // mV: its slope falls evenly to nothing
pub const CAPS: [i32; 2] = [700, 1200]; // mV

/// `cap` in mV (0: none), `core` and `memory` in MHz on top of the factory clocks, `power` in % of the factory limit,
/// `fan` a curve ("": the driver). A Radeon has `volts` instead of `cap`: mV on top of the factory voltage, never above it. `points`: offsets in kHz, one for every point of the curve, left by another program, used instead of `cap` and `core`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub cap: i32,
    pub volts: i32,
    pub core: i32,
    pub memory: i32,
    pub power: i32,
    pub fan: String,
    pub points: Vec<i32>,
}
impl Default for Profile {
    fn default() -> Self {
        Self { id: String::new(), name: String::new(), cap: 0, volts: 0, core: 0, memory: 0, power: 100, fan: String::new(), points: vec![] }
    }
}

/// The part of config.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub on: bool,
    pub first: bool, // Pulse drives the card even while Afterburner or Adrenalin runs
    pub active: String,
    pub card: String, // the one `active` was chosen on
    pub profiles: Vec<Profile>,
}

impl Settings {
    /// `profile` is on the card now. A built-in one is not copied to the user's own.
    pub fn use_profile(&mut self, profile: Profile, card: &str) {
        (self.on, self.active, self.card) = (true, profile.id.clone(), card.into());
        if let Some(own) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *own = profile;
        } else if profile.id.starts_with('g') {
            self.profiles.push(profile);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Limits {
    pub core: [i32; 2],       // MHz
    pub core_clock: i32,      // MHz, the boost clock of the factory. 0: the driver gives only the offset
    pub memory: [i32; 2],     // MHz
    pub memory_clock: i32,    // MHz of the factory
    pub power: [u32; 3],      // mW: least, factory, most. A Radeon counts in % of its factory limit: 100_000 is 100 %
    pub fan: Option<[u32; 2]>, // %, None: the driver keeps the fans to itself
    pub volts: Option<[i32; 2]>, // mV: a Radeon, one offset for the whole card. None: a GeForce with its curve
    pub undervolt: [[i32; 2]; 3], // light, middle, strong: cap or offset in mV, MHz on top
}

impl Limits {
    pub fn percent(&self) -> [i32; 2] {
        let [least, factory, most] = self.power.map(|p| p as i64);
        if factory == 0 { [100, 100] } else { [((least * 100 + factory - 1) / factory) as i32, (most * 100 / factory) as i32] }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub curve: Vec<[i32; 2]>, // mV, MHz: as it is now
    pub deltas: Vec<i32>,     // kHz, for the same points. A Radeon: only two numbers, kHz and uV
    pub memory: i32,          // MHz on top of the factory clock
    pub power: u32,           // mW
    pub fan: Option<u32>,     // % when somebody drives the fans, None: the driver does
}

/// One graphics card. Everything written to it goes through here.
pub trait Card {
    fn name(&self) -> &str;
    /// As in its hardware ID: "VEN_10DE&DEV_2C05&SUBSYS_…". Empty: unknown.
    fn pci(&self) -> String;
    fn limits(&self) -> &Limits;
    /// For the page: MHz, V and W at this moment.
    fn live(&self) -> Value;
    fn state(&mut self) -> Res<State>;
    fn temperature(&mut self) -> Res<f32>;
    /// The driver forgets the offsets of the curve with it.
    fn set_memory(&mut self, mhz: i32) -> Res<()>;
    fn set_deltas(&mut self, khz: &[i32]) -> Res<()>;
    /// A driver that does not let the limit be changed is no error: the limits then have none, the rest of a profile still works.
    fn set_power(&mut self, mw: u32) -> Res<()>;
    fn set_fans(&mut self, percent: u32) -> Res<()>;
    fn release_fans(&mut self) -> Res<()>;
}

/// The built-in profiles. Only the three undervolts and "max" ask for more than the factory does at the same voltage: every chip is different, this one may not hold them.
pub fn presets(limits: &Limits) -> Vec<Profile> {
    let radeon = limits.volts.is_some();
    let own = |id: &str, name: &str| Profile { id: id.into(), name: name.into(), ..Default::default() };
    let fan = |curve: &str| if limits.fan.is_some() { curve.to_string() } else { String::new() };
    let volts = |[mv, core]: [i32; 2], profile: Profile| {
        let least = limits.volts.unwrap_or_default()[0];
        if radeon { Profile { volts: mv.max(least), ..profile } } else { Profile { cap: mv, core, ..profile } }
    };
    let [light, middle, strong] = limits.undervolt;
    let (quiet, power) = (Profile { fan: fan("40:30 60:35 75:60 85:100"), ..own("quiet", "Тихий") }, limits.percent());
    let mut list = vec![own("factory", "Заводской")];
    if radeon {
        list.push(volts(light, Profile { power: 90.max(power[0]).min(power[1]), ..quiet }));
    } else {
        list.extend([volts([middle[0], 0], quiet), volts([light[0], 0], own("balance", "Баланс"))]);
    }
    list.push(Profile { memory: (limits.memory_clock * 3 / 100).clamp(0, limits.memory[1].max(0)), power: power[1], fan: fan("40:45 60:70 75:95 80:100"), ..own("max", "Максимум") });
    if !radeon || limits.volts != Some([0; 2]) {
        list.extend([(light, "uv1", "Лёгкий андервольт"), (middle, "uv2", "Средний андервольт"), (strong, "uv3", "Сильный андервольт")].map(|(step, id, name)| volts(step, own(id, name))));
    }
    list
}

/// The same profile inside the limits of the card.
pub fn fitted(profile: &Profile, limits: &Limits) -> Res<Profile> {
    let mut p = profile.clone();
    if limits.volts.is_some() {
        p.cap = 0;
    }
    if p.cap != 0 && !(CAPS[0]..=CAPS[1]).contains(&p.cap) {
        return Err(format!("напряжение: от {} до {} мВ", CAPS[0], CAPS[1]));
    }
    let within = |value: i32, [least, most]: [i32; 2]| value.max(least).min(most);
    (p.core, p.memory, p.power) = (within(p.core, limits.core), within(p.memory, limits.memory), within(p.power, limits.percent()));
    p.volts = within(p.volts, limits.volts.unwrap_or_default());
    p.points.iter_mut().for_each(|khz| *khz = (*khz).min(limits.core[1] * 1000)); // far below is fine: this is how a curve is made flat
    if limits.fan.is_none() {
        p.fan.clear();
    } else if !p.fan.is_empty() {
        p.fan = normal_curve(&p.fan)?;
    }
    Ok(p)
}

/// Offsets in kHz that turn the factory curve into the one of the profile. The first point has none in the driver.
pub fn plan(stock: &[[i32; 2]], cap: i32, core: i32) -> Res<Vec<i32>> {
    if stock.len() < 3 {
        return Err("карта не показывает кривую напряжения".into());
    }
    let last = stock.len() - 1;
    let mut clocks: Vec<i32> = stock.iter().map(|p| p[1]).collect();
    if cap == 0 {
        clocks.iter_mut().skip(1).for_each(|clock| *clock += core);
    } else {
        // Two points have to stay above the cap, or there is nothing to flatten.
        let at = (0..=last - 2).min_by_key(|&i| (stock[i][0] - cap).abs()).unwrap_or(0);
        clocks.iter_mut().take(at + 1).skip(1.max((at + 1).saturating_sub(BAND))).for_each(|clock| *clock += core);
        clocks = rising(&clocks);
        // The driver lifts these to the clock of the cap itself, as with Afterburner. Asked for that very clock, some
        // of them end up a step above it, and the card climbs to their voltage.
        let under = clocks[at] - DROP;
        clocks[at + 1..].fill(under);
    }
    Ok(clocks.iter().zip(stock).map(|(clock, p)| (clock - p[1]) * 1000).collect())
}

/// A curve drawn point by point, as it goes to the driver. It lifts a point that is slower than the one before it to that clock,
/// but one asked for almost that clock may end up a step above it, and the card climbs to its voltage: such a point is asked to stay well below.
/// Under the lowest clock of the factory nothing is asked for.
pub fn settled(stock: &[[i32; 2]], points: &[i32]) -> Vec<i32> {
    let floor = stock.first().map_or(0, |p| p[1]);
    let mut top = (i32::MIN, 0); // the clock so far and the offset that made it
    stock.iter().zip(points).map(|(p, &khz)| {
        let clock = p[1] + khz / 1000;
        if clock > top.0 {
            top = (clock, khz);
        }
        let khz = if khz < top.1 { khz.min((top.0 - DROP - p[1]) * 1000) } else { khz };
        khz.max((floor - p[1]) * 1000)
    }).collect()
}

/// The driver never lets a point be slower than the one before it.
fn rising(clocks: &[i32]) -> Vec<i32> {
    clocks.iter().scan(0, |top, &clock| { *top = clock.max(*top); Some(*top) }).collect()
}

/// The factory curve under the offsets on the card, and how many of its points are known. Where another program has flattened the curve
/// the driver hides the factory clocks: the points from there on are a guess, for the graph only. Empty: too little to go by.
pub fn seen_stock(state: &State) -> (Vec<[i32; 2]>, usize) {
    // A point that stands above the one before it got the clock it was asked for.
    let mut seen = true;
    let known: Vec<[f32; 2]> = state.curve.iter().zip(&state.deltas).enumerate().filter(|&(i, (p, d))| {
        seen = i == 0 || p[1] > state.curve[i - 1][1] || seen && *d >= state.deltas[i - 1];
        seen
    }).map(|(_, (p, d))| [p[0] as f32, (p[1] - d / 1000) as f32]).collect();
    let last = known.last().filter(|p| p[1] >= BOOST as f32);
    let below = last.and_then(|last| known.iter().rev().find(|p| p[0] <= last[0] - 25.0));
    let (Some(&[mv, mhz]), Some(below)) = (last, below) else { return (vec![], 0) };
    let slope = ((mhz - below[1]) / (mv - below[0])).clamp(0.0, STEEPEST);
    let clock = |at: f32| {
        let on = (at - mv).clamp(0.0, FLAT_AFTER);
        interp(&known, at) + slope * (on - on * on / (2.0 * FLAT_AFTER))
    };
    let stock: Vec<[i32; 2]> = state.curve.iter().map(|p| [p[0], clock(p[0] as f32).round() as i32]).collect();
    let count = stock.iter().filter(|p| p[0] as f32 <= mv).count();
    (stock, count)
}

fn top(curve: &[[i32; 2]]) -> i32 {
    curve.iter().map(|p| p[1]).max().unwrap_or(0)
}

fn close(a: &[i32], b: &[i32], bin: i32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() <= bin)
}

/// What the next start finds if this one does not end well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Trial, // written a moment ago: the profile is left out then
    Held,  // runs well: only the fans have to be given back
    Gone,  // the card is with the driver
}

/// What the profiles ask for against what the card may take, once per pass.
pub struct Engine {
    pub card: Box<dyn Card>,
    pub on: bool,
    pub first: bool,
    pub active: Option<Profile>,
    pub blocked: Option<String>, // why nothing is written until the user says so
    pub stock: Vec<[i32; 2]>,    // the factory curve as it was read last
    applied: Option<Profile>,
    sent: Option<State>, // what the card held right after
    fan: Option<u32>,
    pass: u32,
    rewrites: u32,
    last: Option<i64>,
    trial: Option<i64>, // when it ends
    mark: Box<dyn FnMut(Mark)>,
}

impl Engine {
    pub fn new(card: Box<dyn Card>, mark: Box<dyn FnMut(Mark)>) -> Self {
        Self { card, mark, on: false, first: false, active: None, blocked: None, stock: vec![], applied: None, sent: None, fan: None, pass: 0, rewrites: 0, last: None, trial: None }
    }

    pub fn applied(&self) -> Option<&Profile> {
        self.applied.as_ref()
    }

    /// How far an offset may be from the one Pulse has sent: a GeForce rounds them, a Radeon gives back the same number.
    fn bin(&self) -> i32 {
        if self.card.limits().volts.is_some() { 0 } else { BIN }
    }

    /// `rival`: Afterburner or the like runs.
    pub fn tick(&mut self, now: i64, rival: bool) {
        let slept = now - self.last.replace(now).unwrap_or(now) > SLEPT;
        self.pass += 1;
        if !self.on || rival && !self.first {
            return self.give_back(rival);
        }
        if self.blocked.is_some() {
            return;
        }
        let Some(want) = self.active.clone() else { return self.give_back(rival) };
        if let Err(e) = self.drive(&want, slept, rival) {
            self.give_back(rival);
            self.blocked = Some(e);
            (self.mark)(Mark::Gone); // the PC runs on: the next start may try again
        } else if self.trial.is_some_and(|end| now >= end) {
            self.trial = None;
            (self.mark)(Mark::Held);
        }
    }

    fn drive(&mut self, want: &Profile, slept: bool, rival: bool) -> Res<()> {
        if self.applied.as_ref() != Some(want) {
            self.rewrites = 0;
            self.apply(want)?;
        } else if slept || self.pass.is_multiple_of(CHECK) {
            let (state, bin) = (self.card.state()?, self.bin());
            if !self.sent.as_ref().is_some_and(|sent| close(&sent.deltas, &state.deltas, bin) && sent.memory == state.memory && sent.power == state.power) {
                if !slept {
                    if !rival {
                        return Err("Настройки карты пропали: перезапустился драйвер или их сменила другая программа. Если были сбои в игре, выберите профиль помягче.".into());
                    }
                    if self.rewrites == REWRITES {
                        return Err("Другая программа снова и снова меняет настройки карты. Закройте её или отдайте ей приоритет.".into());
                    }
                    self.rewrites += 1;
                }
                self.apply(want)?;
            }
        }
        self.drive_fans(want, slept || rival && self.pass.is_multiple_of(CHECK))
    }

    fn drive_fans(&mut self, want: &Profile, again: bool) -> Res<()> {
        let Some([least, most]) = self.card.limits().fan.filter(|_| !want.fan.is_empty()) else {
            return if self.fan.take().is_some() { self.card.release_fans() } else { Ok(()) };
        };
        let curve = parse(&want.fan)?;
        // Without a temperature the fans run at full speed.
        let asked = self.card.temperature().ok().filter(|t| t.is_finite()).map_or(most, |t| interp(&curve, t).round() as u32).clamp(least, most);
        let next = match self.fan {
            Some(now) if asked < now => if now - asked < 3 { now } else { asked.max(now - 3) }, // slower only step by step: the load of a game jumps
            _ => asked,
        };
        if self.fan != Some(next) || again {
            self.fan = Some(next); // also when it fails: some of the fans may have taken it
            self.card.set_fans(next)?;
        }
        Ok(())
    }

    fn apply(&mut self, want: &Profile) -> Res<()> {
        (self.mark)(Mark::Trial);
        self.trial = self.last.map(|now| now + TRIAL);
        self.applied = None;
        let done = self.write(want);
        if done.is_err() {
            // Half of a profile is worse than none.
            self.sent = None;
            let _ = self.factory();
        }
        done
    }

    fn write(&mut self, asked_for: &Profile) -> Res<()> {
        let want = &fitted(asked_for, self.card.limits())?;
        let (factory, radeon) = (self.card.limits().power[1], self.card.limits().volts.is_some());
        self.card.set_memory(want.memory)?;
        let count = self.card.state()?.deltas.len();
        self.card.set_deltas(&vec![0; count])?;
        self.stock = if radeon { self.card.state()? } else { self.readable()? }.curve; // only an untouched card shows its factory curve
        let deltas = match want.points.len() {
            0 if radeon => vec![want.core * 1000, want.volts * 1000],
            0 => plan(&self.stock, want.cap, want.core)?,
            n if n == self.stock.len() && !radeon => settled(&self.stock, &want.points),
            _ => return Err("профиль сохранён на другой карте".into()),
        };
        if deltas.iter().any(|&d| d != 0) {
            self.card.set_deltas(&deltas)?;
        }
        if radeon {
            // MHz and mV: a table may have steps of a few of them.
            if !close(&deltas, &self.card.state()?.deltas, 12_000) {
                return Err("драйвер не принял частоту или напряжение".into());
            }
        } else if deltas.iter().any(|&d| d != 0) {
            let expected = rising(&self.stock.iter().zip(&deltas).map(|(p, d)| p[1] + d / 1000).collect::<Vec<_>>());
            let (seen, asked) = (top(&self.readable()?.curve), expected.last().copied().unwrap_or(0));
            if (seen - asked).abs() > 75 {
                return Err(format!("драйвер не принял кривую: просили {asked} МГц, карта показывает {seen}"));
            }
        }
        let power = (factory as u64 * want.power as u64 / 100) as u32;
        if factory != 0 && self.card.state()?.power != power {
            self.card.set_power(power)?;
        }
        let (state, factory) = (self.card.state()?, self.card.limits().power[1]); // 0 now when the driver keeps the limit to itself
        if (state.memory - want.memory).abs() > 10 || state.power.abs_diff(power) > 2000 && factory != 0 {
            return Err("драйвер не принял частоту памяти или лимит мощности".into());
        }
        (self.sent, self.applied) = (Some(state), Some(asked_for.clone()));
        Ok(())
    }

    /// While the card changes its state the clocks read too low for a moment.
    fn readable(&mut self) -> Res<State> {
        for _ in 0..60 {
            let state = self.card.state()?;
            if top(&state.curve) >= BOOST {
                return Ok(state);
            }
            sleep(Duration::from_millis(50));
        }
        Err("карта не показывает свою кривую, попробуйте ещё раз через минуту".into())
    }

    fn factory(&mut self) -> Res<()> {
        let power = self.card.limits().power[1];
        let memory = self.card.set_memory(0);
        let count = self.card.state()?.deltas.len();
        let curve = self.card.set_deltas(&vec![0; count]);
        let power = if power != 0 { self.card.set_power(power) } else { Ok(()) };
        memory.and(curve).and(power)
    }

    /// Takes back what Pulse wrote. What another program has changed since then is its own and stays.
    fn give_back(&mut self, rival: bool) {
        (self.applied, self.trial) = (None, None);
        let (sent, fan) = (self.sent.take(), self.fan.take());
        if sent.is_none() && fan.is_none() {
            return;
        }
        let (now, factory) = (self.card.state().ok(), self.card.limits().power[1]);
        if let (Some(sent), Some(now)) = (sent, &now) {
            if close(&sent.deltas, &now.deltas, self.bin()) {
                if sent.memory == now.memory && now.memory != 0 {
                    let _ = self.card.set_memory(0);
                }
                if now.deltas.iter().any(|&d| d != 0) {
                    let _ = self.card.set_deltas(&vec![0; now.deltas.len()]);
                }
            }
            if sent.power == now.power && now.power != factory && factory != 0 {
                let _ = self.card.set_power(factory);
            }
        }
        if fan.is_some() && (!rival || now.is_none_or(|now| now.fan.zip(fan).is_some_and(|(a, b)| a.abs_diff(b) <= 5)) // some cards answer with the speed of this moment
        ) {
            let _ = self.card.release_fans();
        }
        (self.mark)(Mark::Gone);
    }

    /// The end of Pulse: the clocks stay until the PC restarts, as with Afterburner. The fans need a program that drives them.
    pub fn quit(&mut self) {
        if self.fan.take().is_some() {
            let _ = self.card.release_fans();
        }
        if self.blocked.is_none() {
            (self.mark)(Mark::Gone);
        }
    }
}

/// Also after a panic: nobody else would speed up these fans. The mark stays then.
impl Drop for Engine {
    fn drop(&mut self) {
        if self.fan.take().is_some() {
            let _ = self.card.release_fans();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// 450..1240 mV as on RTX 50: the lowest points stand still, then 15 MHz a step.
    fn stock() -> Vec<[i32; 2]> {
        (0..127).map(|i| [450 + i * 25 / 4, if i < 45 { 210 } else { 800 + (i - 45) * 30 }]).collect()
    }

    struct Pc {
        limits: Limits,
        state: State,
        temperature: Res<f32>,
        writes: Vec<String>,
        refuses: bool, // takes the curve and does nothing
        locked: bool,  // tells the power limit and does not let it be changed
    }

    #[derive(Clone)]
    struct Fake(Rc<RefCell<Pc>>);

    impl Fake {
        fn new() -> Self {
            let limits = Limits { core: [-1000, 1000], core_clock: 2482, memory: [-1000, 3000], memory_clock: 14001, power: [250_000, 300_000, 300_000], fan: Some([30, 100]), volts: None, undervolt: [[975, 75], [925, 200], [900, 300]] };
            let state = State { curve: stock(), deltas: vec![0; 127], memory: 0, power: 300_000, fan: None };
            Self(Rc::new(RefCell::new(Pc { limits, state, temperature: Ok(50.0), writes: vec![], refuses: false, locked: false })))
        }
        fn with<T>(&self, work: impl FnOnce(&mut Pc) -> T) -> T { work(&mut self.0.borrow_mut()) }
        fn writes(&self) -> Vec<String> { self.with(|pc| std::mem::take(&mut pc.writes)) }
        fn state(&self) -> State { self.with(|pc| pc.state.clone()) }
        fn hold(&self, deltas: &[i32]) {
            self.with(|pc| {
                let clocks: Vec<i32> = stock().iter().zip(deltas).map(|(p, d)| p[1] + d / 1000).collect();
                pc.state.curve = stock().iter().zip(rising(&clocks)).map(|(p, clock)| [p[0], clock]).collect();
                pc.state.deltas = deltas.to_vec();
            });
        }
    }

    // The limits live as long as the fake: tests hold one card.
    struct Held(Fake, Limits);
    impl Card for Held {
        fn name(&self) -> &str { "card" }
        fn pci(&self) -> String { String::new() }
        fn limits(&self) -> &Limits { &self.1 }
        fn live(&self) -> Value { Value::Null }
        fn state(&mut self) -> Res<State> { Ok(State { power: if self.1.power[1] == 0 { 0 } else { self.0.state().power }, ..self.0.state() }) }
        fn temperature(&mut self) -> Res<f32> { self.0.with(|pc| pc.temperature.clone()) }
        fn set_memory(&mut self, mhz: i32) -> Res<()> {
            assert!((self.1.memory[0]..=self.1.memory[1]).contains(&mhz));
            self.0.hold(&[0; 127]);
            self.0.with(|pc| { pc.state.memory = mhz; pc.writes.push(format!("memory {mhz}")); });
            Ok(())
        }
        fn set_deltas(&mut self, khz: &[i32]) -> Res<()> {
            assert_eq!(khz.len(), 127);
            self.0.with(|pc| pc.writes.push(if khz.iter().all(|&d| d == 0) { "curve 0" } else { "curve" }.into()));
            if !self.0.with(|pc| pc.refuses) {
                self.0.hold(khz);
            }
            Ok(())
        }
        fn set_power(&mut self, mw: u32) -> Res<()> {
            assert!((self.1.power[0]..=self.1.power[2]).contains(&mw));
            if self.0.with(|pc| pc.locked) {
                self.1.power = [0; 3];
                return Ok(());
            }
            self.0.with(|pc| { pc.state.power = mw; pc.writes.push(format!("power {mw}")); });
            Ok(())
        }
        fn set_fans(&mut self, percent: u32) -> Res<()> {
            assert!((30..=100).contains(&percent));
            self.0.with(|pc| { pc.state.fan = Some(percent); pc.writes.push(format!("fan {percent}")); });
            Ok(())
        }
        fn release_fans(&mut self) -> Res<()> {
            self.0.with(|pc| { pc.state.fan = None; pc.writes.push("fan auto".into()); });
            Ok(())
        }
    }

    fn engine(fake: &Fake) -> Engine {
        let limits = fake.with(|pc| pc.limits.clone());
        let mut engine = Engine::new(Box::new(Held(fake.clone(), limits)), Box::new(|_| {}));
        engine.on = true;
        engine
    }

    fn quiet() -> Profile {
        Profile { id: "q".into(), cap: 900, core: 100, memory: 500, power: 90, fan: "40:30 80:70".into(), ..Default::default() }
    }

    #[test]
    fn a_cap_flattens_the_curve_above_it() {
        let stock = stock();
        let deltas = plan(&stock, 900, 100).unwrap();
        let at = stock.iter().position(|p| p[0] == 900).unwrap();
        // The curve of a warm card: every point moves by a little of its own.
        let seen = |deltas: &[i32], warm: i32| rising(&stock.iter().zip(deltas).enumerate().map(|(i, (p, d))| p[1] + d / 1000 + i as i32 % 4 * warm).collect::<Vec<_>>());
        for warm in [0, 8, -8] {
            let clocks = seen(&deltas, warm);
            assert!(clocks[at..].iter().all(|&c| c == clocks[at]) && clocks[at] > clocks[at - 1], "{warm}");
        }
        let clocks = seen(&deltas, 0);
        assert_eq!(clocks[at], stock[at][1] + 100);
        assert!(deltas[0] == 0 && deltas[at - BAND] == 0 && deltas[at - BAND + 1] == 100_000 && clocks.is_sorted());
        // Slower than the factory: still rising, nothing above the cap is faster than asked.
        let slow = plan(&stock, 900, -300).unwrap();
        assert_eq!(seen(&slow, 0)[126], stock[at][1] - 300);
        assert!(plan(&stock, 0, 0).unwrap().iter().all(|&d| d == 0) && plan(&stock, 0, 50).unwrap()[1..].iter().all(|&d| d == 50_000));
        assert!(plan(&stock, 1240, 0).unwrap()[..124].iter().all(|&d| d == 0) && plan(&stock[..2], 900, 0).is_err());
    }

    #[test]
    fn the_factory_curve_shows_up_to_the_cap() {
        let fake = Fake::new();
        assert_eq!(seen_stock(&fake.state()), (stock(), 127));
        fake.hold(&[50_000; 127]);
        assert_eq!(seen_stock(&fake.state()), (stock(), 127));
        // As Afterburner leaves it: everything above 850 mV far below the factory.
        fake.hold(&stock().iter().map(|p| if p[0] <= 850 { 300_000 } else { -2_000_000 }).collect::<Vec<_>>());
        let (seen, known) = seen_stock(&fake.state());
        assert!(seen.len() == 127 && seen[known - 1][0] == 850 && seen[..known] == stock()[..known]);
    }

    /// Clocks and offsets of an RTX 5070 Ti under an undervolt of Afterburner.
    #[test]
    fn the_hidden_part_of_the_factory_curve_is_guessed() {
        let real = [[800, 1902], [825, 2077], [835, 2120], [850, 2189], [900, 2396], [925, 2505], [975, 2677], [1000, 2767], [1100, 2992], [1240, 3202]];
        let deltas = [490, 405, 360, 338, -1786, -1786, -1786, -1786, -1786, -1786].map(|mhz| mhz * 1000).to_vec();
        let clocks = rising(&real.iter().zip(&deltas).map(|(p, d)| p[1] + d / 1000).collect::<Vec<_>>());
        let state = State { curve: real.iter().zip(clocks).map(|(p, clock)| [p[0], clock]).collect(), deltas, ..Default::default() };
        assert_eq!((state.curve[2][1], state.curve[9][1]), (2482, 2527)); // 835 mV is hidden, 850 mV is not
        let (seen, known) = seen_stock(&state);
        assert!(known == 4 && seen[3] == real[3] && seen.is_sorted());
        for (seen, real) in seen.iter().zip(real) {
            assert!(seen[0] == real[0] && (seen[1] - real[1]).abs() <= 20, "{seen:?} {real:?}");
        }
        // While the card changes its state every clock reads low: nothing to go by.
        let low = State { curve: state.curve.iter().map(|p| [p[0], 600]).collect(), ..state };
        assert!(seen_stock(&low).0.is_empty() && seen_stock(&State::default()).0.is_empty());
    }

    #[test]
    fn everything_stays_inside_the_limits() {
        let limits = Fake::new().with(|pc| pc.limits.clone());
        let p = fitted(&Profile { core: 5000, memory: -9000, power: 500, cap: 850, ..Default::default() }, &limits).unwrap();
        assert_eq!((p.core, p.memory, p.power), (1000, -1000, 100));
        assert_eq!(limits.percent(), [84, 100]);
        assert!(fitted(&Profile { cap: 300, ..Default::default() }, &limits).is_err() && fitted(&Profile { fan: "x".into(), ..Default::default() }, &limits).is_err());
        for p in presets(&limits) {
            assert!(fitted(&p, &limits).unwrap() == p && p.volts == 0 && (p.core == 0 || p.id.starts_with("uv")), "{p:?}");
        }
    }

    #[test]
    fn a_profile_stays_until_it_is_switched_off() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(quiet());
        for i in 0..30 {
            e.tick(i * 2000, false);
        }
        assert_eq!(fake.writes(), ["memory 500", "curve 0", "curve", "power 270000", "fan 40"]);
        assert!(e.applied() == Some(&quiet()) && e.blocked.is_none());
        e.on = false;
        e.tick(60_000, false);
        let state = fake.state();
        assert!(state.memory == 0 && state.power == 300_000 && state.fan.is_none() && state.deltas.iter().all(|&d| d == 0));
    }

    /// A GTX 1660 Ti of a laptop: the undervolt works without the power limit.
    #[test]
    fn a_locked_power_limit_does_not_stop_the_rest() {
        let fake = Fake::new();
        fake.with(|pc| (pc.locked, pc.state.power) = (true, 80_000));
        let mut e = engine(&fake);
        e.active = Some(quiet());
        for i in 0..30 {
            fake.with(|pc| pc.state.power = 80_000 + i as u32 * 1000); // the laptop moves it all the time
            e.tick(i * 2000, false);
        }
        assert_eq!((e.blocked.as_deref(), e.applied()), (None, Some(&quiet())));
        assert_eq!(fake.writes(), ["memory 500", "curve 0", "curve", "fan 40"]);
        e.on = false;
        e.tick(60_000, false);
        assert_eq!(fake.writes(), ["memory 0", "curve 0", "fan auto"]);
    }

    #[test]
    fn a_used_profile_is_remembered() {
        let mut s = Settings::default();
        s.use_profile(Profile { id: "uv1".into(), ..Default::default() }, "card");
        assert!(s.on && s.active == "uv1" && s.card == "card" && s.profiles.is_empty());
        s.use_profile(Profile { id: "g1".into(), ..Default::default() }, "card");
        s.use_profile(Profile { id: "g1".into(), core: 50, ..Default::default() }, "card");
        assert!(s.active == "g1" && s.profiles.len() == 1 && s.profiles[0].core == 50);
    }

    #[test]
    fn another_program_gets_the_card() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(quiet());
        e.tick(0, true);
        assert!(fake.writes().is_empty());
        e.tick(2000, false); // it was closed
        assert_eq!(e.applied(), Some(&quiet()));
        fake.writes();
        e.tick(4000, true); // and opened again: ours goes
        assert_eq!(fake.writes(), ["memory 0", "curve 0", "power 300000", "fan auto"]);
        // It was faster and has written its own already: that stays.
        e.tick(6000, false);
        fake.hold(&[50_000; 127]);
        fake.with(|pc| { pc.state.fan = Some(77); pc.writes.clear(); });
        e.tick(8000, true);
        assert!(fake.writes() == ["power 300000"] && fake.state().fan == Some(77) && fake.state().deltas[5] == 50_000);
    }

    #[test]
    fn pulse_goes_first_but_does_not_fight() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        (e.first, e.active) = (true, Some(quiet()));
        for i in 0..100 {
            e.tick(i * 2000, true);
            fake.with(|pc| pc.state.memory = 0);
        }
        assert_eq!(fake.writes().iter().filter(|w| *w == "memory 500").count(), 1 + REWRITES as usize);
        assert!(e.blocked.as_ref().unwrap().contains("приоритет") && fake.state().fan.is_none());
    }

    #[test]
    fn lost_settings_come_back_only_after_sleep() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(quiet());
        e.tick(0, false);
        fake.hold(&[0; 127]);
        fake.with(|pc| (pc.state.memory, pc.state.fan) = (0, None));
        e.tick(100_000, false);
        assert!(e.blocked.is_none() && fake.state().memory == 500 && fake.state().fan == Some(40));
        fake.hold(&[0; 127]); // the driver crashed
        for i in 1..=5 {
            e.tick(100_000 + i * 2000, false);
        }
        assert!(e.blocked.is_some() && e.applied().is_none() && fake.state().fan.is_none());
        fake.writes();
        e.tick(114_000, false);
        assert!(fake.writes().is_empty());
    }

    /// The next start leaves a profile out only when the PC went down right after it was written.
    #[test]
    fn a_written_profile_is_on_trial_at_first() {
        let (fake, marks) = (Fake::new(), Rc::new(RefCell::new(vec![])));
        let mut e = engine(&fake);
        let log = marks.clone();
        e.mark = Box::new(move |mark| log.borrow_mut().push(mark));
        e.active = Some(quiet());
        for i in 0..TRIAL / 2000 {
            e.tick(i * 2000, false);
        }
        assert_eq!(marks.take(), [Mark::Trial]);
        for i in 0..30 {
            e.tick(TRIAL + i * 2000, false);
        }
        assert_eq!(marks.take(), [Mark::Held]);
        fake.hold(&[0; 127]);
        e.tick(1_000_000, false); // after sleep it is written again
        assert_eq!(marks.take(), [Mark::Trial]);
        fake.hold(&[0; 127]); // the driver crashed, the PC runs on
        for i in 1..=5 {
            e.tick(1_000_000 + i * 2000, false);
        }
        assert!(e.blocked.is_some() && marks.take().last() == Some(&Mark::Gone));
        (e.blocked, e.active) = (None, Some(Profile { memory: 100, ..quiet() }));
        fake.with(|pc| pc.refuses = true);
        e.tick(1_012_000, false);
        assert!(e.blocked.is_some() && marks.take() == [Mark::Trial, Mark::Gone]);
        // Left out from the start on: stays so until the user decides.
        e.quit();
        assert!(marks.take().is_empty());
    }

    #[test]
    fn fans_follow_the_temperature() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(quiet());
        let mut at = |temperature: Res<f32>, passes: i64| {
            fake.with(|pc| pc.temperature = temperature);
            for _ in 0..passes {
                let now = e.last.unwrap_or(0) + 2000;
                e.tick(now, false);
            }
            fake.state().fan
        };
        assert_eq!([at(Ok(60.0), 1), at(Ok(80.0), 1), at(Ok(40.0), 1), at(Ok(40.0), 30)], [Some(50), Some(70), Some(67), Some(31)]);
        assert_eq!([at(Err("нет ответа".into()), 1), at(Ok(f32::NAN), 1)], [Some(100); 2]);
        e.active = Some(Profile { fan: String::new(), ..quiet() });
        e.tick(1_000_000, false);
        assert_eq!(fake.state().fan, None);
        e.active = Some(quiet());
        e.tick(1_002_000, false);
        e.quit();
        assert!(fake.state().fan.is_none() && fake.state().memory == 500);
    }

    #[test]
    fn a_refused_curve_ends_with_the_factory_settings() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        fake.with(|pc| pc.refuses = true);
        e.active = Some(quiet());
        e.tick(0, false);
        assert!(e.blocked.as_ref().unwrap().contains("не принял") && fake.state().memory == 0 && e.applied().is_none());
        // Points of another card.
        let mut e = engine(&fake);
        e.active = Some(Profile { points: vec![0; 80], ..Default::default() });
        e.tick(0, false);
        assert!(e.blocked.is_some());
    }

    #[test]
    fn a_wish_outside_the_limits_is_written_once() {
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(Profile { memory: 9000, ..Default::default() });
        for i in 0..20 {
            e.tick(i * 2000, false);
        }
        assert_eq!(fake.writes(), ["memory 3000", "curve 0"]);
    }

    /// The way of Afterburner: the whole curve far down, one point up.
    #[test]
    fn a_curve_drawn_by_hand_ends_at_its_highest_point() {
        let stock = stock();
        let at = stock.iter().position(|p| p[0] >= 850).unwrap();
        let mut points = vec![-1_094_000; 127];
        points[0] = 0;
        points[at] = 1_000_000;
        // Two points after it are drawn at almost the same clock.
        for i in [at + 1, at + 2] {
            points[i] = (stock[at][1] + 1000 - 5 - stock[i][1]) * 1000;
        }
        let fake = Fake::new();
        let mut e = engine(&fake);
        e.active = Some(Profile { points: points.clone(), ..Default::default() });
        e.tick(0, false);
        assert!(e.blocked.is_none(), "{:?}", e.blocked);
        let (state, clock) = (fake.state(), stock[at][1] + 1000);
        assert!(state.curve[..at].iter().all(|p| p[1] < clock) && state.curve[at..].iter().all(|p| p[1] == clock));
        let asked: Vec<i32> = stock.iter().zip(&state.deltas).map(|(p, d)| p[1] + d / 1000).collect();
        assert!(asked.iter().all(|&mhz| mhz >= 210) && asked[at + 1..].iter().all(|&mhz| mhz <= clock - DROP));
        // Nothing is drawn at the same or a rising offset: as it is.
        let even: Vec<i32> = (0..127).map(|i| if i == 0 { 0 } else { 75_000 }).collect();
        assert_eq!((settled(&stock, &[0; 127]), settled(&stock, &even)), (vec![0; 127], even));
    }

    #[test]
    fn settings_of_another_program_are_repeated() {
        let fake = Fake::new();
        let mut points = plan(&stock(), 850, 300).unwrap();
        points[126] = -1_786_000;
        let mut e = engine(&fake);
        e.active = Some(Profile { points: points.clone(), memory: 3000, ..Default::default() });
        e.tick(0, false);
        assert!(e.blocked.is_none() && fake.state().deltas == points && fake.state().memory == 3000);
        // No point goes higher than the driver allows, far below is how a curve is made flat.
        points[100] = 2_000_000;
        let fit = fitted(&Profile { points: points.clone(), ..Default::default() }, &fake.with(|pc| pc.limits.clone())).unwrap();
        points[100] = 1_000_000;
        assert_eq!(fit.points, points);
    }
}
