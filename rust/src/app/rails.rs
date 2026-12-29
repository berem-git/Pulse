//! «Память»: the voltages of the modules and of the system agent. Nothing is written before «Применить», nothing comes back by itself at
//! the next start, and on leaving the PC gets what the BIOS set.
use super::limits::{boot, kept};
use super::settings::replace;
use super::tools::background;
use super::window::{lock, post};
use super::{folder, web};
use crate::cards::{Bus, bus_lock};
use crate::monitor::gen12_to_14;
use crate::pawnio::{self, MailboxLock, Registers};
use crate::rails::{Agent, Chip, Kept, NAMES, Rail, Rails, SYSTEM_AGENT};
use crate::shared::Res;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::sync::Mutex;

/// What the BIOS set and what Pulse may have left in the modules and in the processor.
const MODULES: &str = "ram-bios.json";
const AGENT: &str = "cpu-sa-bios.json";

/// True after leaving: an order still on its way must not write any more.
static LEFT: Mutex<bool> = Mutex::new(false);

fn keep(file: &str, data: &(impl Serialize + ?Sized)) -> Res<()> {
    let text = serde_json::to_vec(data).map_err(|e| e.to_string())?;
    replace(&folder().join(file), |to| to.write_all(&text)).map_err(|e| format!("{file} не записался: {e}"))
}

/// Hold LEFT, here and for `agent`. The hardware is looked at anew every time, so waking up or another program cannot fool the next step.
fn modules(steps: Option<[i32; 2]>) -> Res<Vec<Rail>> {
    let bus = Bus::new(pawnio::smbus());
    let _lock = bus_lock().ok_or("Шина памяти занята другой программой. Попробуйте ещё раз.")?;
    let mut rails = Rails::open(bus, &kept::<Vec<Chip>>(MODULES))?;
    if let Some(steps) = steps {
        rails.set(steps, |chips| keep(MODULES, chips))?;
    }
    rails.show()
}

fn agent(step: Option<i32>) -> Res<Rail> {
    if !gen12_to_14() {
        return Err(format!("{SYSTEM_AGENT} Pulse меняет только у Intel Core 12–14 поколений."));
    }
    let registers = Registers::load_msr();
    let _lock = MailboxLock::take().ok_or("Процессор занят другой программой. Попробуйте ещё раз.")?;
    let agent = Agent::open(registers, kept::<Option<Kept>>(AGENT).as_ref(), boot())?;
    if let Some(step) = step {
        agent.set(step, |kept| keep(AGENT, kept))?;
    }
    agent.show()
}

pub fn on_message(kind: &str, m: &Value) -> Res<()> {
    let steps: BTreeMap<String, i32> = if kind == "ramApply" { serde_json::from_value(m["steps"].clone()).map_err(|e| e.to_string())? } else { BTreeMap::new() };
    background(move || {
        let left = lock(&LEFT);
        if *left {
            return Ok(());
        }
        let asked = |title: &str| steps.get(title).copied();
        let first = asked(NAMES[0]).zip(asked(NAMES[1])).map_or(Ok(()), |(vdd, vddq)| modules(Some([vdd, vddq])).map(drop));
        let second = asked(SYSTEM_AGENT).map_or(Ok(()), |step| agent(Some(step)).map(drop));
        let (mut rails, mut notes) = (vec![], vec![]);
        for part in [modules(None), agent(None).map(|rail| vec![rail])] {
            match part {
                Ok(list) => rails.extend(list),
                Err(e) => notes.push(e),
            }
        }
        post(move || web::send(json!({ "type": "ramVolts", "rails": rails, "notes": notes })));
        first.and(second)
    });
    Ok(())
}

/// Also after a copy of Pulse that was killed: the files know it. Three times: another tool may hold the bus or the processor.
pub fn stop() {
    let mut left = lock(&LEFT);
    *left = true;
    if !kept::<Vec<Chip>>(MODULES).iter().all(Chip::is_reset) {
        let _ = (0..3).any(|_| modules(Some([0, 0])).is_ok());
    }
    if kept::<Option<Kept>>(AGENT).is_some_and(|kept| !kept.is_reset()) {
        let _ = (0..3).any(|_| agent(Some(0)).is_ok());
    }
}
