//! Fan rules, presets, the loop that drives the fans, the fan check.
use crate::number::decimal;
use crate::shared::{Hardware, Machine, Moment, Res, Sensor, clock, date, ticks};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

const PUMP_MIN: f32 = 50.0; // a water pump must never run slow, whatever the preset or curve says
const BUSY_SKIP: i64 = 10_000; // busy for longer is not a passing access: drive the fans as before rather than leave them alone
const SLEPT: i64 = 15_000; // no pass for longer: the PC was asleep (the longest stall measured was 10.6 s)
const STEPS: [i32; 9] = [100, 70, 50, 35, 25, 15, 10, 5, 0];
const TRIAL: [f32; 2] = [100.0, 50.0]; // never lower: any header of an unknown board may have the pump
pub const SPINNING: f32 = 150.0; // RPM below this = standing (sensors read a little noise)

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FanRule {
    pub control: String,
    pub sensor: String,
    pub curve: String,
}

/// (id, name, hint) of the built-in presets, in the order of the page. The user's own profiles come on top of these.
pub const PRESETS: [(&str, &str, &str); 4] = [("silent", "Тихий", "Почти не слышно"), ("balance", "Баланс", "Тихо в простое, бодро в нагрузке"),
    ("max", "Максимум", "Все кулеры на 100 %"), ("bios", "BIOS", "Управляет сама плата")];

pub struct Fan {
    pub id: String,
    pub name: String,
    pub rpm: Option<f32>,
    pub duty: Option<f32>, // what the chip reports, %
    pub curve_mode: bool,  // false = the BIOS drives it
    pub sensor: String,    // always the CPU package temperature; saved rules' sensor is ignored
    pub curve: String,
    pub error: Option<String>,
    pub pump: bool,
}

/// What `check_step` asks the window to do.
pub enum Check {
    /// Tell the page, call `check_step` again after `wait` ms.
    Wait { step: usize, of: usize, duty: i32, wait: u32 },
    /// Finished: `abort` says why it was cut short.
    Done { abort: Option<String> },
}

/// A panic counts as an error: it must not leave the fans at a stale speed.
fn guarded<T>(work: impl FnOnce() -> Res<T>) -> Res<T> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| {
        Err(panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or("внутренняя ошибка".into()))
    })
}

// ---------------------------------------------------------------- curves

/// "temp:percent" points, temps strictly rising, percent 0..100. One point = fixed speed.
pub type Curve = Vec<[f32; 2]>;

/// The numbers .NET took: spaces around, thousands as 1,000, Infinity and NaN.
fn number(text: &str) -> Option<f32> {
    let white = |c: char| matches!(c, '\t'..='\r' | ' ');
    let number = text.trim_end_matches('\0').trim_start_matches(white).trim_end_matches(white);
    let unsigned = number.strip_prefix(['+', '-']).unwrap_or(number);
    let whole = unsigned.find(|c: char| !c.is_ascii_digit() && c != ',').unwrap_or(unsigned.len());
    if unsigned.starts_with(|c: char| c.is_ascii_digit() || c == '.') && !unsigned[whole..].contains(',') {
        return number.replace(',', "").parse().ok();
    }
    let unsigned = text.trim().strip_prefix(['+', '-']).unwrap_or(text.trim());
    let special = [("infinity", f32::INFINITY), ("nan", f32::NAN)].into_iter().find(|(name, _)| unsigned.eq_ignore_ascii_case(name))?.1;
    Some(if text.trim().starts_with('-') { -special } else { special })
}

pub fn parse(text: &str) -> Res<Curve> {
    let curve = text.split(' ').filter(|point| !point.is_empty()).map(|point| {
        let pair = point.split_once(':').and_then(|(t, percent)| Some([number(t)?, number(percent)?]));
        let pair = pair.ok_or_else(|| format!("«{point}» — нужно температура:процент, например 50:40"))?;
        if pair[1] < 0.0 || pair[1] > 100.0 {
            return Err(format!("«{point}» — процент от 0 до 100"));
        }
        Ok(pair)
    }).collect::<Res<Curve>>()?;
    if curve.is_empty() {
        return Err("кривая пустая".into());
    }
    if curve.windows(2).any(|pair| pair[1][0] <= pair[0][0]) {
        return Err("температуры в кривой должны расти".into());
    }
    Ok(curve)
}

/// The shortest text that reads back the same, as .NET writes it: with an exponent from 1E+09 and from 1E-05.
fn short(value: f32) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let text = format!("{value:e}");
    let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    if !(-4..9).contains(&power) {
        return format!("{digits}E{}{:02}", if power < 0 { '-' } else { '+' }, power.abs());
    }
    value.to_string()
}

fn format(curve: &Curve) -> String {
    curve.iter().map(|[t, percent]| format!("{}:{}", short(*t), short(*percent))).collect::<Vec<_>>().join(" ")
}

pub fn interp(curve: &Curve, t: f32) -> f32 {
    if t <= curve[0][0] {
        return curve[0][1];
    }
    for pair in curve.windows(2) {
        let [[t0, p0], [t1, p1]] = [pair[0], pair[1]];
        if t <= t1 {
            return p0 + (p1 - p0) * (t - t0) / (t1 - t0);
        }
    }
    curve[curve.len() - 1][1]
}

/// Checks and normalises the text of a curve: "40:25 60:35".
pub fn normal_curve(text: &str) -> Res<String> {
    parse(text).map(|curve| format(&curve))
}

/// The same curve, no point below `min` % (a fan that stops under it never stops).
pub fn floor_curve(text: &str, min: f32) -> Res<String> {
    let min = min.min(100.0);
    parse(text).map(|curve| format(&curve.iter().map(|[t, percent]| [*t, if *percent < min { min } else { *percent }]).collect()))
}

/// The pump card only knows one fixed speed. A curve left from an old preset (35 % at idle → held at 50 %) while the card shows the last
/// point is exactly the "100 % on screen, 50 % for real" bug: such a curve becomes a fixed 100 %.
fn pump_curve(curve: &str) -> String {
    match parse(curve) {
        Ok(points) if points.len() > 1 => "0:100".into(),
        _ => curve.into(), // `drive` reports a bad one and leaves the pump to the BIOS
    }
}

// ---------------------------------------------------------------- the rules of the loop

/// Average of the readings over the last 10 s: a short spike (opening a program) doesn't rev the fans.
#[derive(Default)]
struct Smoother(VecDeque<(i64, f32)>);

impl Smoother {
    fn add(&mut self, now: i64, value: f32) -> f32 {
        self.0.push_back((now, value));
        while self.0.front().is_some_and(|(time, _)| *time < now - 10_000) {
            self.0.pop_front();
        }
        (self.0.iter().map(|(_, value)| *value as f64).sum::<f64>() / self.0.len() as f64) as f32
    }
}

/// On NCT668x every write holds the shared ISA bus lock for 100 ms (the chip needs the pauses); the average moves a little every tick, so
/// three fans kept the lock a third of the time and HWiNFO complained. Under 2 % is inaudible.
fn duty_changed(sent: f32, duty: f32) -> bool {
    (sent - duty).abs() >= 2.0 || duty >= 100.0 && sent < 100.0
}

/// When the board's chip is in use by someone outside the shared ISA bus lock (BIOS, a tool that ignores the lock), an access waits up to
/// 500 ms per byte with the lock held: 3 and 10.6 s in a row were measured, and HWiNFO blames Pulse for it. So look first and leave the chip
/// alone for that tick.
fn skip_busy(busy: bool, now: i64, since: &mut Option<i64>) -> bool {
    if !busy {
        *since = None;
        return false;
    }
    now - *since.get_or_insert(now) < BUSY_SKIP
}

/// Of the fan that belongs to a control. By the id: two chips of a board have the same numbers.
fn rpm(h: &Hardware, control: &str) -> Option<f32> {
    let id = control.replace("/control/", "/fan/");
    h.sensors.iter().find(|r| r.kind == "Fan" && r.id == id).and_then(|r| r.value)
}

/// The fan check in progress, `seen`: the RPM of every fan at the steps already taken.
struct Progress {
    step: usize,
    seen: Vec<(String, Vec<f32>)>,
}

/// The headers of an unknown board, tried one after another: which of them really turns the fan whose RPM is shown under the same number.
#[derive(Default)]
struct Trial {
    at: usize,
    high: Option<f32>, // RPM at the first of the two speeds
    seen: Vec<Tried>,
}

struct Tried {
    id: String,
    high: f32,
    low: Option<f32>, // None: nothing turned
}

impl Tried {
    /// The RPM followed the speed.
    fn obeys(&self) -> bool {
        self.low.is_some_and(|low| self.high - low >= self.high * 0.15)
    }
}

pub struct Fans {
    pub list: Vec<Fan>,
    /// Per-core temps are noise for a fan curve; package / max / board sensors are what matter.
    pub temps: Vec<(Sensor, String)>,
    /// Set once fan control has been stopped for good.
    pub fatal: Option<String>,
    machine: Box<dyn Machine>,
    folder: PathBuf,
    cpu: Option<String>, // the sensor of all rules
    average: Smoother,
    busy_since: Option<i64>,
    last_pass: i64,
    resend: u8, // so many passes send to all fans, whatever was sent before
    stopped: bool,
    check: Option<Progress>,
    trial: Option<Trial>,
    tried: (Option<String>, Vec<Tried>), // the last trial, and what cut it short
    report: Value,
    minimums: Vec<(String, Option<i32>)>,
    now: Box<dyn Fn() -> i64>, // replaced in tests
}

impl Fans {
    /// `folder`: where hardware-slow.log is written.
    pub fn new(mut machine: Box<dyn Machine>, folder: PathBuf) -> Self {
        let _ = guarded(|| { machine.update(true); Ok(()) });
        // Board inputs with no thermistor attached read about -40 °C (e.g. "PCIe x1", "M2 #1"): not real sensors.
        // A chip without controls belongs to another board: which of its inputs is the processor is not known, so none stands in for it.
        let wanted = |h: &Hardware, s: &Sensor| (h.kind != "SuperIO" || h.sensors.iter().any(|s| s.kind == "Control")) && s.kind == "Temperature" && !s.name.contains("Distance to TjMax") && !s.name.contains("Core #")
            && s.value.map_or(h.kind != "SuperIO", |value| value > -20.0);
        let temps: Vec<(Sensor, String)> = machine.hardware().iter()
            .flat_map(|h| h.sensors.iter().filter(|s| wanted(h, s)).map(|s| (s.clone(), h.name.clone()))).collect();
        let of_cpu = |t: &&(Sensor, String)| machine.hardware().iter().any(|h| h.kind == "Cpu" && h.name == t.1);
        let cpu = temps.iter().find(|t| t.0.name == "CPU Package").or(temps.iter().find(of_cpu)).or(temps.first()).map(|t| t.0.id.clone());
        let list = machine.hardware().iter().flat_map(|h| &h.sensors).filter(|s| s.kind == "Control").map(|s| Fan {
            id: s.id.clone(),
            name: s.name.clone(),
            rpm: None,
            duty: None,
            curve_mode: false,
            sensor: cpu.clone().unwrap_or_default(),
            curve: "40:30 60:45 75:70 85:100".into(),
            error: None,
            pump: s.name.to_lowercase().contains("pump"),
        }).collect();
        let mut fans = Self { list, temps, fatal: None, machine, folder, cpu, average: Smoother::default(), busy_since: None, last_pass: ticks(), resend: 0,
            stopped: false, check: None, trial: None, tried: (None, vec![]), report: Value::Null, minimums: vec![], now: Box::new(ticks) };
        fans.refresh();
        fans
    }

    pub fn machine(&self) -> &dyn Machine {
        &*self.machine
    }

    /// Copies the fresh values out of the machine.
    fn refresh(&mut self) {
        for h in self.machine.hardware() {
            for s in &h.sensors {
                if let Some(known) = self.temps.iter_mut().find(|t| t.0.id == s.id) {
                    known.0.value = s.value;
                }
                if let Some(fan) = self.list.iter_mut().find(|f| f.id == s.id) {
                    fan.duty = s.value;
                    fan.rpm = rpm(h, &s.id);
                }
            }
        }
    }

    pub fn cpu_temp(&self) -> Option<f32> {
        self.temps.iter().find(|t| Some(&t.0.id) == self.cpu.as_ref())?.0.value
    }

    fn chip_busy(&mut self) -> bool {
        // A courtesy to other tools, never a reason to stop the fans.
        let busy = guarded(|| Ok(self.machine.chip_busy())).unwrap_or(false);
        skip_busy(busy, (self.now)(), &mut self.busy_since)
    }

    /// Who keeps the chip busy is not known yet: name the call that stalls (a normal read is ~10 ms, a write ~110 ms).
    /// In the same moments the CPU's own read takes 0.5–1.6 s, about eight lines in ten minutes, hence the size limit.
    fn timed(&mut self, what: &str, call: impl FnOnce(&mut dyn Machine) -> Res<()>) -> Res<()> {
        let start = (self.now)();
        call(&mut *self.machine)?;
        let ms = (self.now)() - start;
        let path = self.folder.join("hardware-slow.log");
        if ms >= 400 && std::fs::metadata(&path).map_or(0, |file| file.len()) < 256_000 {
            let local = Moment::now().local;
            let day = date(local);
            let line = format!("{}-{:02}-{:02} {}:{:02} {what}: {ms} мс\n", day.year, day.month, day.day, clock(local), local / 1000 % 60);
            // A diagnostic only.
            let _ = std::fs::OpenOptions::new().append(true).create(true).open(path).and_then(|mut file| file.write_all(line.as_bytes()));
        }
        Ok(())
    }

    /// One pass: reads the sensors and drives the fans by their curves.
    pub fn tick(&mut self) {
        // Anything unexpected: hand all fans back to the BIOS and stop, rather than leave them at a stale speed.
        if let Err(error) = guarded(|| self.drive()) && self.fatal.is_none() {
            self.stop(Some(format!("Ошибка, кулеры возвращены BIOS, управление остановлено: {error}")));
        }
    }

    /// Between two passes, for the readings over a game: the fans wait for the next pass. `chip`: that of the board too, unless it is busy.
    pub fn look(&mut self, chip: bool) {
        let _ = guarded(|| {
            let chip = chip && !self.machine.chip_busy();
            self.machine.update(chip);
            Ok(())
        });
    }

    fn drive(&mut self) -> Res<()> {
        if self.stopped {
            self.release_all(); // a fan could not be released if the bus was taken at that moment
        }
        if self.trial.is_none() {
            for header in self.machine.headers() { // left from a trial for the same reason
                if self.machine.sent(&header.id).is_some() && !self.list.iter().any(|f| f.id == header.id) {
                    self.machine.release(&header.id)?;
                }
            }
        }
        // Waking up, the BIOS sets the chip up anew: what was sent before is no longer what the fans do.
        let now = (self.now)();
        // Three times: a write does nothing, without telling, while another tool holds the bus.
        if now - std::mem::replace(&mut self.last_pass, now) > SLEPT {
            self.resend = 3;
        }
        let mut busy = self.chip_busy();
        // The CPU temperature does not come from the board's chip.
        let read: Vec<&str> = self.machine.hardware().iter()
            .filter(|h| !h.sensors.is_empty() && (!busy || h.kind != "SuperIO")).map(|h| h.name.as_str()).collect();
        let what = read.join(" + ") + ": чтение";
        self.timed(&what, |machine| { machine.update(!busy); Ok(()) })?;
        self.refresh();
        // All fan rules use the same CPU sensor. Keep one rolling average for it.
        let average = self.cpu_temp().filter(|t| t.is_finite()).map(|t| self.average.add((self.now)(), t));
        for i in 0..self.list.len() {
            // Stopped: only report, never drive the fans again. Or the fan check has them.
            if self.stopped || self.checking() {
                return Ok(());
            }
            // Asked again before every write: the stalls were measured inside a run of writes, after a clean read.
            // Speeds then wait for the next tick; a lost CPU sensor (100 % below) does not wait.
            busy = busy || average.is_some() && self.chip_busy();
            if average.is_some() && busy {
                return Ok(());
            }
            let Fan { id, name, pump, .. } = &self.list[i];
            let (id, name, pump) = (id.clone(), name.clone(), *pump);
            let sent = self.machine.sent(&id);
            if self.list[i].curve_mode {
                match parse(&self.list[i].curve) {
                    Ok(curve) => {
                        // The curve follows the 10 s average and is the only rule: a jump to 100 % at 90 °C fought the user's own curve in
                        // every stress test (the CPU throttles itself at TjMax). Only a lost sensor forces 100 %.
                        let percent = average.map(|t| interp(&curve, t)).filter(|percent| percent.is_finite()).unwrap_or(100.0);
                        let duty = if pump { percent.max(PUMP_MIN) } else { percent };
                        if self.resend > 0 || sent.is_none_or(|sent| duty_changed(sent, duty)) {
                            self.timed(&format!("{name}: {} %", decimal(duty as f64, 0, 0)), |machine| machine.set(&id, duty))?;
                        }
                        self.list[i].error = None;
                        continue;
                    }
                    Err(error) => self.list[i].error = Some(error + " — пока управляет BIOS"),
                }
            }
            if sent.is_some() {
                self.timed(&format!("{name}: BIOS"), |machine| machine.release(&id))?;
            }
        }
        self.resend = self.resend.saturating_sub(1);
        Ok(())
    }

    /// Fans with a rule run on its curve, all others go back to the BIOS. Profiles pass `pump` false: only its own card sets the pump.
    pub fn apply_rules(&mut self, rules: &[FanRule], pump: bool) {
        for fan in self.list.iter_mut().filter(|f| pump || !f.pump) {
            fan.error = None;
            let rule = rules.iter().find(|r| r.control == fan.id);
            fan.curve_mode = rule.is_some();
            if let Some(rule) = rule {
                fan.curve = if fan.pump { pump_curve(&rule.curve) } else { rule.curve.clone() };
            }
        }
    }

    /// A built-in preset; Err when there is none with this id.
    pub fn apply_preset(&mut self, id: &str) -> Res<()> {
        let curve = match id {
            "silent" => Some("40:25 60:35 75:60 85:100"),
            "balance" => Some("35:35 55:50 70:75 80:100"),
            "max" => Some("0:100"),
            "bios" => None,
            _ => return Err("нет такого профиля".into()),
        };
        for fan in self.list.iter_mut().filter(|f| !f.pump) {
            fan.curve_mode = curve.is_some();
            if let Some(curve) = curve {
                fan.curve = curve.into();
            }
            fan.error = None;
        }
        Ok(())
    }

    pub fn rules(&self) -> Vec<FanRule> {
        self.list.iter().filter(|f| f.curve_mode).map(|f| FanRule { control: f.id.clone(), sensor: f.sensor.clone(), curve: f.curve.clone() }).collect()
    }

    /// One fan from its card: checks the curve first.
    pub fn change(&mut self, id: &str, curve_mode: bool, curve: &str) -> Res<()> {
        let fan = self.list.iter_mut().find(|f| f.id == id).ok_or("нет такого кулера")?;
        (fan.curve, fan.curve_mode) = (normal_curve(curve)?, curve_mode);
        Ok(())
    }

    pub fn checking(&self) -> bool {
        self.check.is_some() || self.trial.is_some()
    }

    pub fn trying(&self) -> bool {
        self.trial.is_some()
    }

    /// Tells the write that did nothing because another tool had the bus.
    fn surely(&mut self, id: &str, percent: Option<f32>) -> Res<()> {
        for _ in 0..10 {
            guarded(|| match percent {
                Some(percent) => self.machine.set(id, percent),
                None => self.machine.release(id),
            })?;
            if self.machine.sent(id) == percent {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err("чип платы занят другой программой".into())
    }

    /// Too hot, or no way to tell.
    fn too_hot(&self) -> Option<String> {
        match self.cpu_temp().filter(|t| t.is_finite()) {
            Some(t) if t < 80.0 => None,
            Some(_) => Some("процессор нагрелся до 80 °C — проверку прервал".into()),
            None => Some("температура процессора не читается — проверку прервал".into()), // the next steps would stop the fans
        }
    }

    /// Starts the trial of an unknown board or takes its next step. One header at a time leaves the BIOS, the others cool as before.
    pub fn trial_step(&mut self) -> Check {
        if self.stopped {
            return Check::Done { abort: self.fatal.clone() };
        }
        let headers = self.machine.headers();
        let started = self.trial.is_some();
        let mut trial = self.trial.take().unwrap_or_default();
        let mut abort = guarded(|| { self.machine.update(true); Ok(()) }).err();
        self.refresh();
        abort = abort.or_else(|| self.too_hot());
        if started && abort.is_none() {
            let id = headers[trial.at].id.clone();
            let speed = self.machine.hardware().iter().find_map(|h| rpm(h, &id)).unwrap_or(0.0);
            match trial.high {
                None if speed >= SPINNING => trial.high = Some(speed),
                high => {
                    trial.seen.push(Tried { id: id.clone(), high: high.unwrap_or(speed), low: high.map(|_| speed) });
                    (trial.at, trial.high) = (trial.at + 1, None);
                    abort = self.surely(&id, None).err();
                }
            }
        }
        if abort.is_none() && let Some(header) = headers.get(trial.at) {
            let low = trial.high.is_some() as usize;
            match self.surely(&header.id, Some(TRIAL[low])) {
                Ok(()) => {
                    let step = 2 * trial.at + low + 1;
                    self.trial = Some(trial);
                    return Check::Wait { step, of: 2 * headers.len(), duty: TRIAL[low] as i32, wait: 6000 };
                }
                Err(error) => abort = Some(error),
            }
        }
        for header in &headers {
            let _ = self.surely(&header.id, None); // `tick` goes on trying
        }
        self.tried = (abort.clone(), trial.seen);
        Check::Done { abort }
    }

    /// For the page: null on a board that needs no trial.
    pub fn headers(&self) -> Value {
        let headers = self.machine.headers();
        if headers.is_empty() {
            return Value::Null;
        }
        let fans = headers.iter().filter_map(|header| {
            let tried = self.tried.1.iter().find(|t| t.id == header.id)?;
            // Fans of a case seldom turn this fast, pumps mostly do. Only what the page proposes.
            Some(json!({ "id": header.id, "name": header.name, "high": tried.high.round(), "low": tried.low.map(f32::round), "obeys": tried.obeys(), "pump": tried.high >= 2400.0 }))
        });
        json!({ "on": headers.iter().any(|h| h.on), "abort": self.tried.0, "fans": fans.collect::<Vec<_>>() })
    }

    /// Switches on the fans that have obeyed (id, is it a pump), from the next start on. An empty list: gives the board back to the BIOS.
    pub fn trust(&mut self, fans: &[(String, bool)]) -> Res<()> {
        if self.checking() {
            return Err("дождись конца проверки".into());
        }
        if !fans.iter().all(|(id, _)| self.tried.1.iter().any(|t| t.id == *id && t.obeys())) {
            return Err("этот разъём не прошёл проверку".into());
        }
        self.machine.trust(fans)
    }

    /// Starts the check or takes its next step. While it runs `tick` leaves the fans alone.
    ///
    /// Every fan except the pump goes 100 → 0 % in steps; at each step its RPM is read after it settles.
    /// Shows which headers are empty, the lowest % a fan still turns at, and whether it stops at 0 %.
    pub fn check_step(&mut self) -> Check {
        if self.stopped {
            return Check::Done { abort: self.fatal.clone() };
        }
        let mut abort = None;
        let progress = match self.check.take() {
            None => Progress { step: 0, seen: self.list.iter().filter(|f| !f.pump).map(|f| (f.id.clone(), vec![])).collect() },
            Some(mut progress) => {
                abort = guarded(|| { self.machine.update(true); Ok(()) }).err();
                self.refresh();
                if abort.is_none() {
                    for (id, rpm) in &mut progress.seen {
                        rpm.push(self.list.iter().find(|f| f.id == *id).and_then(|f| f.rpm).unwrap_or(0.0));
                    }
                    abort = self.too_hot();
                }
                progress.step += 1;
                progress
            }
        };
        if abort.is_none() && let Some(&duty) = STEPS.get(progress.step) {
            match guarded(|| progress.seen.iter().try_for_each(|(id, _)| self.machine.set(id, duty as f32))) {
                Ok(()) => {
                    let step = progress.step + 1;
                    self.check = Some(progress);
                    return Check::Wait { step, of: STEPS.len(), duty, wait: if step == 1 { 8000 } else { 6000 } }; // the fans spin up / down
                }
                Err(error) => abort = Some(error),
            }
        }
        self.tick(); // curves / BIOS take over again right away
        self.finish(progress.seen, &abort);
        Check::Done { abort }
    }

    fn finish(&mut self, seen: Vec<(String, Vec<f32>)>, abort: &Option<String>) {
        self.minimums.clear();
        let fans: Vec<Value> = seen.into_iter().map(|(id, rpm)| {
            let highest = rpm.first().copied().unwrap_or(0.0);
            // From 100 % down until it first stops.
            let lowest = rpm.iter().take_while(|rpm| **rpm >= SPINNING).zip(STEPS).last().map(|(_, duty)| duty);
            let fan = json!({
                "id": id,
                "name": self.list.iter().find(|f| f.id == id).map(|f| &f.name),
                "connected": highest >= SPINNING,
                "maxRpm": (highest as f64).round_ties_even() as i64,
                "minDuty": lowest,
                "stops": rpm.len() == STEPS.len() && rpm[STEPS.len() - 1] < SPINNING,
            });
            if abort.is_none() {
                self.minimums.push((id, lowest));
            }
            fan
        }).collect();
        self.report = json!({ "abort": abort, "at": clock(Moment::now().local), "fans": fans });
    }

    /// `fanCheck` of the page, after a check. null before.
    pub fn check_report(&self) -> Value {
        self.report.clone()
    }

    /// The lowest % each fan still turned at in the last full check, None for an empty header.
    pub fn check_min(&self) -> &[(String, Option<i32>)] {
        &self.minimums
    }

    /// Hands every fan back to the BIOS and stops driving for good, with the reason for the page.
    pub fn stop(&mut self, reason: Option<String>) {
        self.stopped = true;
        (self.check, self.trial) = (None, None);
        self.fatal = reason.or(self.fatal.take());
        self.release_all();
    }

    fn release_all(&mut self) {
        // Another tool may hold the bus for a moment, then the speed of a fan stays known as sent: ask again.
        let headers = self.machine.headers();
        for round in 0..3 {
            for id in self.list.iter().map(|f| &f.id).chain(headers.iter().map(|h| &h.id)) {
                // Keep restoring the rest whatever happens.
                let _ = guarded(|| if round == 0 || self.machine.sent(id).is_some() { self.machine.release(id) } else { Ok(()) });
            }
        }
    }
}

impl Drop for Fans {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::Header;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    const NAMES: [&str; 4] = ["CPU Fan", "Pump Fan", "System Fan #1", "System Fan #2"];

    /// A PC with four fans: the third header is empty, the fourth fan never stops.
    struct Pc {
        hardware: Vec<Hardware>,
        temp: Cell<Option<f32>>,
        busy: Cell<bool>,
        sent: [Option<f32>; 4],
        time: Rc<Cell<i64>>,
        calls: usize,
        fail: Option<(usize, usize, bool)>, // from this call, so many calls, by a panic
        headers: Vec<Header>,
        trusted: Vec<(String, bool)>,
        log: Vec<String>,
    }

    /// The test keeps one end, `Fans` the other.
    struct Shared(Rc<RefCell<Pc>>, Vec<Hardware>);

    fn id(fan: usize) -> String {
        format!("/chip/control/{fan}")
    }

    fn pc() -> Rc<RefCell<Pc>> {
        let sensor = |kind: &'static str, name: &str, index: usize, id: &str| Sensor { kind, name: name.into(), index: index as i32, id: format!("/{id}/{index}"), value: None };
        let mut chip: Vec<Sensor> = NAMES.iter().enumerate().map(|(i, name)| sensor("Control", name, i, "chip/control")).collect();
        chip.extend(["System", "PCIe x1", "M2 #1"].iter().enumerate().map(|(i, name)| sensor("Temperature", name, i, "chip/temperature")));
        chip.extend(NAMES.iter().enumerate().map(|(i, name)| sensor("Fan", name, i, "chip/fan")));
        let cpu = ["Core Max", "P-Core #1", "CPU Package", "P-Core #1 Distance to TjMax"].iter().enumerate().map(|(i, name)| sensor("Temperature", name, i, "cpu/temperature"));
        let hardware = vec![Hardware { kind: "Motherboard", name: "Board".into(), ..Default::default() }, Hardware { kind: "SuperIO", name: "Chip".into(), sensors: chip, ..Default::default() },
            Hardware { kind: "Cpu", name: "Cpu".into(), sensors: cpu.collect(), ..Default::default() }];
        Rc::new(RefCell::new(Pc { hardware, temp: Cell::new(Some(40.0)), busy: Cell::new(false), sent: [None; 4], time: Rc::default(), calls: 0, fail: None, headers: vec![], trusted: vec![], log: vec![] }))
    }

    impl Pc {
        fn call(&mut self, what: String) -> Res<()> {
            self.time.set(self.time.get() + 1);
            self.calls += 1;
            self.log.push(what);
            match self.fail {
                Some((from, count, panics)) if (from..from + count).contains(&(self.calls - 1)) => if panics { panic!("паника") } else { Err("сбой".into()) },
                _ => Ok(()),
            }
        }
    }

    impl Shared {
        fn fan(control: &str) -> usize {
            control.rsplit('/').next().unwrap().parse().unwrap()
        }
    }

    impl Machine for Shared {
        fn update(&mut self, chip: bool) {
            let mut pc = self.0.borrow_mut();
            if pc.call(format!("update {chip}")).is_err() {
                drop(pc);
                panic!("сбой");
            }
            let (temp, sent) = (pc.temp.get(), pc.sent);
            for s in pc.hardware.iter_mut().filter(|h| chip || h.kind == "Cpu").flat_map(|h| &mut h.sensors) {
                let duty = sent.get(s.index as usize).copied().flatten().unwrap_or(30.0);
                s.value = match (s.kind, s.id.as_str()) {
                    ("Control", _) => Some(duty),
                    ("Fan", _) => Some(match s.index { 2 => 0.0, 3 => 500.0 + duty * 10.0, _ if duty < 15.0 => 0.0, _ => duty * 20.0 }),
                    (_, "/chip/temperature/0") => Some(30.0),
                    (_, "/chip/temperature/1") => Some(-40.0),
                    (_, "/chip/temperature/2") => None,
                    _ => temp,
                };
            }
            self.1 = pc.hardware.clone();
        }
        fn hardware(&self) -> &[Hardware] {
            &self.1
        }
        fn chip_busy(&mut self) -> bool {
            let mut pc = self.0.borrow_mut();
            if pc.call("busy?".into()).is_err() {
                drop(pc);
                panic!("сбой");
            }
            pc.busy.get()
        }
        fn set(&mut self, control: &str, percent: f32) -> Res<()> {
            let fan = Self::fan(control);
            let mut pc = self.0.borrow_mut();
            pc.sent[fan] = Some(percent); // the worst case: driven although the call fails
            pc.call(format!("set {fan} {percent}"))
        }
        fn release(&mut self, control: &str) -> Res<()> {
            let fan = Self::fan(control);
            let mut pc = self.0.borrow_mut();
            pc.call(format!("release {fan}"))?;
            pc.sent[fan] = None;
            Ok(())
        }
        fn sent(&self, control: &str) -> Option<f32> {
            self.0.borrow().sent[Self::fan(control)]
        }
        fn headers(&self) -> Vec<Header> {
            self.0.borrow().headers.clone()
        }
        fn trust(&mut self, fans: &[(String, bool)]) -> Res<()> {
            self.0.borrow_mut().trusted = fans.to_vec();
            Ok(())
        }
    }

    fn fans(pc: &Rc<RefCell<Pc>>) -> Fans {
        let hardware = pc.borrow().hardware.clone();
        let mut fans = Fans::new(Box::new(Shared(pc.clone(), hardware)), std::env::temp_dir().join(format!("pulse-fans-{}", std::process::id())));
        let time = pc.borrow().time.clone();
        fans.now = Box::new(move || time.get());
        pc.borrow_mut().log.clear();
        fans
    }

    fn pass(pc: &Rc<RefCell<Pc>>, fans: &mut Fans, temp: Option<f32>, ms: i64) -> Vec<String> {
        {
            let pc = pc.borrow();
            pc.temp.set(temp);
            pc.time.set(pc.time.get() + ms);
        }
        fans.tick();
        std::mem::take(&mut pc.borrow_mut().log)
    }

    #[test]
    fn curves() {
        let curve = parse("30:25 50:35 70:60 85:100").unwrap();
        assert_eq!([10.0, 40.0, 70.0, 99.0].map(|t| interp(&curve, t)), [25.0, 30.0, 60.0, 100.0]);
        assert_eq!(format(&curve), "30:25 50:35 70:60 85:100");
        assert_eq!(interp(&parse("0:50").unwrap(), 70.0), 50.0);
        assert_eq!(normal_curve("50:30 40:60"), Err("температуры в кривой должны расти".into()));
        assert_eq!(normal_curve("50:130"), Err("«50:130» — процент от 0 до 100".into()));
        assert_eq!(normal_curve(""), Err("кривая пустая".into()));
        assert_eq!(normal_curve("50-30"), Err("«50-30» — нужно температура:процент, например 50:40".into()));
        assert_eq!(normal_curve("  1,000.50:5e1 ").unwrap(), "1000.5:50");
        assert_eq!(floor_curve("40:25 60:35 75:60 85:100", 40.0).unwrap(), "40:40 60:40 75:60 85:100");
        assert_eq!((pump_curve("35:35 55:50 70:75 80:100"), pump_curve("0:75"), pump_curve("x")), ("0:100".into(), "0:75".into(), "x".into()));
        assert_eq!([1e9, 1e8, 16777216.0, 1e-4, 1e-5, -0.0].map(short), ["1E+09", "100000000", "16777216", "0.0001", "1E-05", "-0"]);
    }

    #[test]
    fn small_changes_wait_and_a_busy_chip_is_skipped_for_ten_seconds() {
        assert!(!duty_changed(35.0, 36.5) && duty_changed(35.0, 37.0) && duty_changed(60.0, 57.9));
        assert!(duty_changed(99.0, 100.0) && !duty_changed(100.0, 100.0));
        let mut since = None;
        assert!(skip_busy(true, 1000, &mut since) && skip_busy(true, 10_999, &mut since) && !skip_busy(true, 11_000, &mut since));
        assert!(!skip_busy(false, 12_000, &mut since) && skip_busy(true, 13_000, &mut since));
        let mut average = Smoother::default();
        assert_eq!([(0, 40.0), (2000, 40.0), (4000, 40.0), (6000, 40.0), (8000, 80.0), (30_000, 80.0)].map(|(now, t)| average.add(now, t)), [40.0, 40.0, 40.0, 40.0, 48.0, 80.0]);
    }

    #[test]
    fn drives_nothing_on_another_board() {
        let pc = pc();
        for h in &mut pc.borrow_mut().hardware {
            h.sensors.retain(|s| s.kind != "Control" && h.kind != "Cpu");
        }
        let mut fans = fans(&pc);
        assert!(fans.list.is_empty() && fans.temps.is_empty() && fans.cpu_temp().is_none());
        fans.apply_rules(&[FanRule { control: id(0), sensor: String::new(), curve: "0:100".into() }], true);
        assert!(!pass(&pc, &mut fans, Some(95.0), 2000).iter().any(|call| call.contains('%') || call.contains("set")));
        assert!(fans.fatal.is_none());
    }

    /// The board of `pc` when Pulse does not know it: four headers, no controls. The fan of the fourth does not follow its header.
    fn unknown() -> Rc<RefCell<Pc>> {
        let pc = pc();
        {
            let mut pc = pc.borrow_mut();
            pc.headers = (0..4).map(|i| Header { id: id(i), name: format!("Fan #{}", i + 1), on: false }).collect();
            pc.hardware[1].sensors.retain(|s| s.kind != "Control");
            for s in &mut pc.hardware[2].sensors {
                s.name = s.name.replace("CPU Package", "Core (Tctl/Tdie)"); // Ryzen
            }
        }
        pc
    }

    #[test]
    fn tries_the_headers_of_an_unknown_board() {
        let pc = unknown();
        let mut fans = fans(&pc);
        assert!(fans.list.is_empty() && fans.headers()["on"] == false && fans.headers()["fans"] == json!([]));
        assert!(fans.trust(&[(id(0), false)]).is_err(), "not tried yet");
        let mut steps = vec![];
        while let Check::Wait { step, of, duty, .. } = fans.trial_step() {
            steps.push((step, of, duty));
            assert!(fans.trying() && fans.checking());
            fans.tick(); // leaves the header alone
            let sent = pc.borrow().sent;
            assert_eq!(sent.iter().flatten().collect::<Vec<_>>(), [&(duty as f32)], "one header at a time");
        }
        assert_eq!(steps, [(1, 8, 100), (2, 8, 50), (3, 8, 100), (4, 8, 50), (5, 8, 100), (7, 8, 100), (8, 8, 50)], "an empty header needs no second speed");
        assert!(!pc.borrow().log.iter().any(|call| call.starts_with("set") && !call.ends_with(" 100") && !call.ends_with(" 50")));
        assert_eq!((pc.borrow().sent, fans.checking()), ([None; 4], false));
        let row = |i: usize, name: &str, high: i32, low: Value, obeys: bool| json!({ "id": id(i), "name": name, "high": high as f32, "low": low, "obeys": obeys, "pump": high >= 2400 });
        assert_eq!(fans.headers()["fans"], json!([row(0, "Fan #1", 2000, json!(1000.0), true), row(1, "Fan #2", 2000, json!(1000.0), true), row(2, "Fan #3", 0, Value::Null, false),
            row(3, "Fan #4", 1500, json!(1000.0), true)]));
        assert!(fans.trust(&[(id(0), false), (id(2), false)]).is_err(), "nothing turned there");
        fans.trust(&[(id(0), false), (id(1), true)]).unwrap();
        assert_eq!(pc.borrow().trusted, [(id(0), false), (id(1), true)]);
        let tried = |high: f32, low: Option<f32>| Tried { id: String::new(), high, low }.obeys();
        assert!(tried(1000.0, Some(850.0)) && !tried(1000.0, Some(900.0)) && !tried(1000.0, None) && !tried(1000.0, Some(1200.0)));
    }

    #[test]
    fn a_trial_ends_with_the_bios() {
        for temp in [None, Some(85.0)] { // cannot even start
            let pc = unknown();
            let mut fans = fans(&pc);
            pc.borrow().temp.set(temp);
            assert!(matches!(fans.trial_step(), Check::Done { abort: Some(_) }));
            assert!(!pc.borrow().log.iter().any(|call| call.starts_with("set")));
        }
        for panics in [false, true] {
            for count in [1, 1000] {
                for from in 0..30 {
                    let pc = unknown();
                    let mut fans = fans(&pc);
                    let calls = pc.borrow().calls;
                    pc.borrow_mut().fail = Some((calls + from, count, panics));
                    while let Check::Wait { .. } = fans.trial_step() {}
                    pc.borrow_mut().fail = None;
                    assert!(!fans.checking());
                    fans.tick();
                    assert_eq!(pc.borrow().sent, [None; 4], "call {from}");
                }
            }
        }
        let pc = unknown();
        let mut fans = fans(&pc);
        fans.trial_step();
        fans.stop(None); // Pulse is closed in the middle
        assert_eq!((pc.borrow().sent, fans.checking()), ([None; 4], false));
        assert!(matches!(fans.trial_step(), Check::Done { .. }) && pc.borrow().sent == [None; 4]);
    }

    #[test]
    fn follows_the_processor_and_the_right_chip() {
        let pc = unknown();
        pc.borrow_mut().hardware[1].sensors.push(Sensor { kind: "Control", name: "Fan #1".into(), index: 0, id: id(0), value: None });
        // The fan of another chip has the same number and comes first.
        pc.borrow_mut().hardware[1].sensors.insert(0, Sensor { kind: "Fan", name: "Fan #9".into(), index: 0, id: "/other/fan/0".into(), value: None });
        let mut fans = fans(&pc);
        assert_eq!((fans.list[0].sensor.as_str(), fans.list.len()), ("/cpu/temperature/0", 1), "not an input of the board");
        pc.borrow_mut().hardware[1].sensors[0].id = "/other/fan/2".into();
        fans.tick();
        assert_eq!(fans.list[0].rpm, Some(600.0));
    }

    #[test]
    fn picks_the_sensors() {
        let pc = pc();
        let fans = fans(&pc);
        assert_eq!(fans.temps.iter().map(|t| (t.0.name.as_str(), t.1.as_str())).collect::<Vec<_>>(), [("System", "Chip"), ("Core Max", "Cpu"), ("CPU Package", "Cpu")]);
        assert_eq!(fans.cpu_temp(), Some(40.0));
        assert_eq!(fans.list.iter().map(|f| (f.name.as_str(), f.pump, f.duty, f.rpm)).collect::<Vec<_>>(), [("CPU Fan", false, Some(30.0), Some(600.0)),
            ("Pump Fan", true, Some(30.0), Some(600.0)), ("System Fan #1", false, Some(30.0), Some(0.0)), ("System Fan #2", false, Some(30.0), Some(800.0))]);
        assert!(fans.list.iter().all(|f| f.sensor == "/cpu/temperature/2" && !f.curve_mode));
        assert!(fans.rules().is_empty());
    }

    #[test]
    fn drives_by_the_rules() {
        let pc = pc();
        let mut fans = fans(&pc);
        assert_eq!(pass(&pc, &mut fans, Some(40.0), 0), ["busy?", "update true", "busy?", "busy?", "busy?", "busy?"]);
        fans.apply_preset("balance").unwrap();
        fans.change(&id(1), true, "0:20").unwrap();
        fans.change(&id(2), false, "0:20").unwrap();
        assert_eq!(pass(&pc, &mut fans, Some(35.0), 12_000), ["busy?", "update true", "busy?", "set 0 35", "busy?", "set 1 50", "busy?", "busy?", "set 3 35"]);
        assert_eq!(pass(&pc, &mut fans, Some(37.0), 12_000), ["busy?", "update true", "busy?", "busy?", "busy?", "busy?"]); // 1.5 % is not worth a write
        // After sleep everything is sent again, also when the chip was busy at first.
        pc.borrow().busy.set(true);
        assert_eq!(pass(&pc, &mut fans, Some(37.0), 3_600_000), ["busy?", "update false"]);
        pc.borrow().busy.set(false);
        for _ in 0..3 {
            assert_eq!(pass(&pc, &mut fans, Some(37.0), 1000), ["busy?", "update true", "busy?", "set 0 36.5", "busy?", "set 1 50", "busy?", "busy?", "set 3 36.5"]);
        }
        assert_eq!(pass(&pc, &mut fans, Some(37.0), 1000), ["busy?", "update true", "busy?", "busy?", "busy?", "busy?"]);
        // Somebody uses the chip: only the processor is read. After 10 s the fans are driven anyway.
        pc.borrow().busy.set(true);
        assert_eq!(pass(&pc, &mut fans, Some(90.0), 12_000), ["busy?", "update false"]);
        assert!(pass(&pc, &mut fans, Some(90.0), 11_000).contains(&"set 0 100".to_string()));
        pc.borrow().busy.set(false);
        pass(&pc, &mut fans, Some(40.0), 12_000);
        pc.borrow().busy.set(true);
        // A lost sensor does not wait for the chip.
        for lost in [None, Some(f32::NAN)] {
            pc.borrow_mut().sent = [None; 4];
            assert_eq!(pass(&pc, &mut fans, lost, 10), ["busy?", "update false", "set 0 100", "set 1 100", "set 3 100"]);
        }
        pc.borrow().busy.set(false);
        // A bad curve: the BIOS drives, the others go on.
        let rule = |fan: usize, curve: &str| FanRule { control: id(fan), sensor: "x".into(), curve: curve.into() };
        fans.apply_rules(&[rule(0, "50:x"), rule(1, "35:35 55:50"), rule(3, "0:60")], true);
        assert_eq!(pass(&pc, &mut fans, Some(40.0), 12_000), ["busy?", "update true", "busy?", "release 0", "busy?", "busy?", "busy?", "set 3 60"]);
        assert_eq!(fans.list[0].error.as_deref(), Some("«50:x» — нужно температура:процент, например 50:40 — пока управляет BIOS"));
        assert_eq!(fans.rules().iter().map(|r| r.curve.as_str()).collect::<Vec<_>>(), ["50:x", "0:100", "0:60"]);
        fans.apply_rules(&[], false); // a profile leaves the pump as it is
        assert_eq!(fans.rules().len(), 1);
        assert_eq!(fans.apply_preset("x"), Err("нет такого профиля".into()));
        assert!(fans.change(&id(0), true, "x").is_err() && fans.change("x", true, "0:50").is_err());
        drop(fans);
        assert_eq!(pc.borrow().sent, [None; 4]);
    }

    #[test]
    fn checks_the_fans() {
        let pc = pc();
        let mut fans = fans(&pc);
        assert!(fans.check_report().is_null());
        fans.apply_rules(&[FanRule { control: id(1), sensor: String::new(), curve: "0:80".into() }], true);
        fans.tick();
        for (i, duty) in STEPS.into_iter().enumerate() {
            let Check::Wait { step, of, duty: told, wait } = fans.check_step() else { panic!() };
            assert_eq!((step, of, told, wait), (i + 1, 9, duty, if i == 0 { 8000 } else { 6000 }));
            assert_eq!(pc.borrow().sent, [Some(duty as f32), Some(80.0), Some(duty as f32), Some(duty as f32)]);
            assert!(fans.checking());
            pc.borrow_mut().log.clear();
            fans.tick();
            assert_eq!(pc.borrow().log, ["busy?", "update true"]);
        }
        assert!(matches!(fans.check_step(), Check::Done { abort: None }));
        assert!(!fans.checking());
        assert_eq!(pc.borrow().sent, [None, Some(80.0), None, None]);
        assert_eq!(fans.check_min(), [(id(0), Some(15)), (id(2), None), (id(3), Some(0))]);
        let report = fans.check_report();
        assert_eq!(report["at"].as_str().unwrap().len(), 5);
        assert_eq!(report["abort"], Value::Null);
        assert_eq!(report["fans"], json!([
            { "id": id(0), "name": "CPU Fan", "connected": true, "maxRpm": 2000, "minDuty": 15, "stops": true },
            { "id": id(2), "name": "System Fan #1", "connected": false, "maxRpm": 0, "minDuty": null, "stops": true },
            { "id": id(3), "name": "System Fan #2", "connected": true, "maxRpm": 1500, "minDuty": 0, "stops": false }]));

        fans.check_step();
        pc.borrow().temp.set(Some(80.0));
        assert!(matches!(fans.check_step(), Check::Done { abort: Some(why) } if why == "процессор нагрелся до 80 °C — проверку прервал"));
        assert_eq!(pc.borrow().sent, [None, Some(80.0), None, None]);
        assert!(fans.check_min().is_empty());
        assert_eq!(fans.check_report()["fans"][0], json!({ "id": id(0), "name": "CPU Fan", "connected": true, "maxRpm": 2000, "minDuty": 100, "stops": false }));
        pc.borrow().temp.set(Some(40.0));
        fans.check_step();
        pc.borrow().temp.set(None);
        assert!(matches!(fans.check_step(), Check::Done { abort: Some(why) } if why.starts_with("температура процессора не читается")));
        fans.stop(None);
        assert_eq!(pc.borrow().sent, [None; 4]);
        assert!(matches!(fans.check_step(), Check::Done { .. }));
        assert_eq!(pc.borrow().sent, [None; 4]);
    }

    /// Two days of ticks: the fans follow the temperature all the time and the average does not grow.
    #[test]
    fn runs_for_days() {
        let pc = pc();
        let mut fans = fans(&pc);
        fans.apply_preset("balance").unwrap();
        fans.change(&id(1), true, "0:70").unwrap();
        let curve = parse("35:35 55:50 70:75 80:100").unwrap();
        let mut writes = 0;
        for i in 0..86_400 {
            let temp = 60.0 + 35.0 * (i as f32 / 300.0).sin();
            pc.borrow().busy.set(i % 97 > 93);
            let log = pass(&pc, &mut fans, Some(temp), 2000);
            writes += log.iter().filter(|l| l.starts_with("set")).count();
            assert!(fans.average.0.len() <= 6 && fans.fatal.is_none());
            let sent = pc.borrow().sent;
            assert_eq!(sent[1], Some(70.0));
            assert!((sent[0].unwrap() - interp(&curve, temp)).abs() < 8.0, "{temp} {sent:?}");
        }
        assert!((1000..60_000).contains(&writes), "{writes}");
    }

    #[test]
    fn a_look_between_two_passes_only_reads() {
        let pc = pc();
        let mut fans = fans(&pc);
        fans.apply_preset("balance").unwrap();
        pass(&pc, &mut fans, Some(50.0), 2000);
        let average = fans.average.0.len();
        pc.borrow().temp.set(Some(95.0));
        fans.look(true);
        fans.look(false);
        pc.borrow().busy.set(true);
        fans.look(true);
        assert_eq!(std::mem::take(&mut pc.borrow_mut().log), ["busy?", "update true", "update false", "busy?", "update false"]);
        assert_eq!((fans.average.0.len(), fans.cpu_temp()), (average, Some(50.0)));
    }

    /// Every call of the machine fails in turn, once, a few times or for good, by an error or a panic. The fans end released, as soon as the
    /// machine answers again.
    #[test]
    fn releases_everything_after_any_failure() {
        let mut stopped = 0;
        for (count, panics) in [(1, false), (1, true), (3, true), (12, false), (30, true)] {
            for from in 0..140 {
                let pc = pc();
                let mut fans = fans(&pc);
                fans.apply_preset("balance").unwrap();
                fans.change(&id(1), true, "0:70").unwrap();
                let start = pc.borrow().calls;
                pc.borrow_mut().fail = Some((start + from, count, panics));
                for i in 0..12 {
                    pass(&pc, &mut fans, Some(40.0 + 5.0 * i as f32), 2000);
                }
                for _ in 0..4 {
                    fans.check_step();
                }
                for i in 0..6 {
                    pass(&pc, &mut fans, Some(40.0 + 5.0 * i as f32), 2000);
                }
                let failed = pc.borrow().calls > start + from;
                if let Some(fatal) = fans.fatal.clone() {
                    stopped += 1;
                    assert!(failed && fatal.starts_with("Ошибка, кулеры возвращены BIOS, управление остановлено: "), "{fatal}");
                    pc.borrow_mut().fail = None;
                    fans.tick();
                    assert_eq!(pc.borrow().sent, [None; 4]);
                    assert!(!pass(&pc, &mut fans, None, 2000).iter().any(|l| l.starts_with("set")));
                }
                pc.borrow_mut().fail = None;
                drop(fans);
                assert_eq!(pc.borrow().sent, [None; 4], "{from} {count}");
            }
        }
        assert!(stopped > 300, "{stopped}");
    }

    #[test]
    fn writes_down_slow_calls() {
        let pc = pc();
        let mut fans = fans(&pc);
        let folder = fans.folder.clone();
        let log = folder.join("hardware-slow.log");
        std::fs::create_dir(&folder).unwrap();
        let time = pc.borrow().time.clone();
        fans.timed("быстро", |_| { time.set(time.get() + 399); Ok(()) }).unwrap();
        assert!(!log.exists());
        fans.timed("CPU Fan: 35 %", |_| { time.set(time.get() + 400); Ok(()) }).unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.ends_with(" CPU Fan: 35 %: 400 мс\n") && text.as_bytes()[..19].iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-', 10 => *c == b' ', 13 | 16 => *c == b':', _ => c.is_ascii_digit() }), "{text}");
        std::fs::write(&log, vec![b'x'; 256_000]).unwrap();
        fans.timed("x", |_| { time.set(time.get() + 400); Ok(()) }).unwrap();
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 256_000);
        std::fs::remove_file(log).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}
