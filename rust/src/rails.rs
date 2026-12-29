//! VDD and VDDQ of DDR5 modules and the system agent of the processor, a little away from what the BIOS set. The owner allowed the modules
//! on 29.12.2026 up to ±50 mV and the system agent from 1.00 to 1.35 V, only when «Применить» is pressed. The limits themselves are next to
//! the places that write: cards.rs and pawnio.rs.
use crate::cards::{Bus, MOST_STEPS, RAILS, rail_step};
use crate::pawnio::{Driver, OVERRIDE, Registers, agent_range, fits_agent, target};
use crate::shared::Res;
use serde::{Deserialize, Serialize};

/// As the BIOS of MSI calls them.
pub const NAMES: [&str; 2] = ["DRAM Voltage", "DRAM VDDQ Voltage"];
pub const SYSTEM_AGENT: &str = "CPU SA Voltage";

/// The power chip of a module. `low` to `high`: every value Pulse may have left in it, the one of the BIOS included. A copy of Pulse that
/// was killed leaves its value in the chip: without this the next one would take it for the BIOS and could go another 50 mV further.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chip {
    pub slot: u8,
    range: u8,
    bios: [u8; 2],
    low: [u8; 2],
    high: [u8; 2],
}

impl Chip {
    pub fn is_reset(&self) -> bool {
        self.low == self.high
    }

    fn may_be_ours(&self, now: [u8; 2]) -> bool {
        (0..2).all(|rail| (self.low[rail]..=self.high[rail]).contains(&now[rail]) && now[rail] & 1 == self.bios[rail] & 1)
    }

    fn millivolts(&self, rail: usize, value: u8) -> i32 {
        800 + (value >> 1) as i32 * rail_step(rail, self.range as i32)
    }
}

/// One rail for the page. `least`, `most`: steps it can go away from the BIOS, `steps`: how far it is now, `bios`: millivolts of every module.
#[derive(Debug, PartialEq, Serialize)]
pub struct Rail {
    title: &'static str,
    step: i32,
    least: i32,
    most: i32,
    steps: i32,
    bios: Vec<i32>,
}

/// Hold the lock of the bus for everything here.
pub struct Rails<D: Driver> {
    bus: Bus<D>,
    pub chips: Vec<Chip>,
}

impl<D: Driver> Rails<D> {
    /// `kept`: the chips as they were written to the file the last time.
    pub fn open(bus: Bus<D>, kept: &[Chip]) -> Res<Self> {
        let slots: Vec<u8> = (0..8).filter(|&slot| bus.has_module(slot)).collect();
        if slots.is_empty() {
            return Err("Планки DDR5 не ответили. Pulse видит их только на платах Intel с драйвером PawnIO.".into());
        }
        let mut chips = vec![];
        for slot in slots {
            let [vdd, vddq, _, range] = read(&bus, slot)?;
            if !bus.rails_open(slot) {
                return Err("BIOS закрыл напряжение планок от изменений.".into());
            }
            let now = [vdd, vddq];
            let old = kept.iter().find(|chip| chip.slot == slot && chip.range == range && chip.may_be_ours(now));
            chips.push(old.cloned().unwrap_or(Chip { slot, range, bios: now, low: now, high: now }));
        }
        if (0..2).any(|rail| chips.iter().any(|chip| rail_step(rail, chip.range as i32) != rail_step(rail, chips[0].range as i32))) {
            return Err("Планки настроены по-разному, вместе их напряжение не сдвинуть.".into());
        }
        Ok(Self { bus, chips })
    }

    /// What the chips hold now, an error when it is not from here.
    fn now(&self) -> Res<Vec<[u8; 2]>> {
        self.chips.iter().map(|chip| {
            let [vdd, vddq, _, range] = read(&self.bus, chip.slot)?;
            if range != chip.range || !chip.may_be_ours([vdd, vddq]) {
                return Err("Напряжение планок изменила другая программа или BIOS после сна. Откройте раздел ещё раз.".into());
            }
            Ok([vdd, vddq])
        }).collect()
    }

    pub fn show(&self) -> Res<Vec<Rail>> {
        let now = self.now()?;
        Ok((0..2).map(|rail| Rail {
            title: NAMES[rail],
            step: rail_step(rail, self.chips[0].range as i32),
            least: -MOST_STEPS,
            most: MOST_STEPS,
            steps: (now[0][rail] >> 1) as i32 - (self.chips[0].bios[rail] >> 1) as i32,
            bios: self.chips.iter().map(|chip| chip.millivolts(rail, chip.bios[rail])).collect(),
        }).collect())
    }

    /// Steps away from the BIOS, the same for every module. `keep` writes the file: before the first change, so that a crash cannot lose
    /// what the BIOS had set. After an error every module is back at the BIOS as far as it answers.
    pub fn set(&mut self, steps: [i32; 2], keep: impl Fn(&[Chip]) -> Res<()>) -> Res<()> {
        let now = self.now()?;
        let mut goals = vec![];
        for chip in &self.chips {
            let goal: Vec<u8> = (0..2).filter_map(|rail| u8::try_from(chip.bios[rail] as i32 + 2 * steps[rail]).ok()).collect();
            goals.push(<[u8; 2]>::try_from(goal).ok().filter(|_| steps.iter().all(|step| step.abs() <= MOST_STEPS)).ok_or("Такое напряжение задать нельзя.")?);
        }
        for ((chip, now), goal) in self.chips.iter_mut().zip(&now).zip(&goals) {
            for rail in 0..2 {
                chip.low[rail] = chip.low[rail].min(goal[rail]).min(now[rail]);
                chip.high[rail] = chip.high[rail].max(goal[rail]).max(now[rail]);
            }
        }
        keep(&self.chips)?;
        let mut done = Ok(());
        for (i, now) in now.iter().enumerate() {
            done = done.and_then(|()| self.walk(i, *now, goals[i]));
        }
        if let Err(e) = done {
            let back = (0..self.chips.len()).map(|i| {
                let chip = &self.chips[i];
                let [vdd, vddq, ..] = read(&self.bus, chip.slot)?;
                self.walk(i, [vdd, vddq], chip.bios)
            }).fold(Ok(()), Res::and);
            if back.is_ok() {
                self.settled(&self.chips.iter().map(|chip| chip.bios).collect::<Vec<_>>());
                keep(&self.chips)?;
                return Err(format!("{e} Вернул напряжение BIOS."));
            }
            return Err(format!("{e} Вернуть напряжение BIOS не вышло: выключите компьютер, при включении BIOS задаст его сам."));
        }
        self.settled(&goals);
        keep(&self.chips)
    }

    fn settled(&mut self, held: &[[u8; 2]]) {
        for (chip, held) in self.chips.iter_mut().zip(held) {
            for rail in 0..2 {
                (chip.low[rail], chip.high[rail]) = (chip.bios[rail].min(held[rail]), chip.bios[rail].max(held[rail]));
            }
        }
    }

    /// One step after another: the chip compares its output with the setting, a jump could look to it like a failing supply.
    fn walk(&self, chip: usize, from: [u8; 2], to: [u8; 2]) -> Res<()> {
        let Chip { slot, bios, .. } = self.chips[chip];
        for rail in 0..2 {
            let mut value = from[rail];
            while value != to[rail] {
                value = if to[rail] > value { value + 2 } else { value - 2 };
                if !self.bus.set_rail(slot, rail, value, bios[rail]) || self.bus.power_chip(slot, [RAILS[rail]]) != Some([value as i32]) {
                    return Err(format!("Планка не приняла {}.", NAMES[rail]));
                }
            }
        }
        Ok(())
    }
}

/// The system agent as it was kept in the file. The processor forgets the voltage with every start of the PC, so it counts for one `boot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    boot: u32,
    bios: u32,
    now: u32,
}

impl Kept {
    pub fn is_reset(&self) -> bool {
        self.bios == self.now
    }
}

/// Hold MailboxLock for everything here.
pub struct Agent<D: Driver> {
    registers: Registers<D>,
    boot: u32,
    bios: u32,
}

impl<D: Driver> Agent<D> {
    pub fn open(registers: Registers<D>, kept: Option<&Kept>, boot: u32) -> Res<Self> {
        let [can, now] = registers.agent().ok_or_else(|| format!("{SYSTEM_AGENT}: процессор не отвечает."))?;
        // Bit 9: takes a fixed voltage. With another mode in the BIOS there is no voltage here to count from.
        if can >> 9 & 1 == 0 || now & OVERRIDE == 0 {
            return Err(format!("{SYSTEM_AGENT}: BIOS не даёт менять его из Windows или задал не постоянное напряжение."));
        }
        // Still from a copy of Pulse that was killed.
        let ours = kept.filter(|kept| kept.boot == boot && !kept.is_reset() && fits_agent(now, kept.bios));
        Ok(Self { registers, boot, bios: ours.map_or(now, |kept| kept.bios) })
    }

    pub fn show(&self) -> Res<Rail> {
        let [_, now] = self.registers.agent().ok_or_else(|| format!("{SYSTEM_AGENT}: процессор не отвечает."))?;
        let millivolts = |v: i32| (v as f64 / 1.024).round() as i32;
        let steps = (millivolts(target(now) - target(self.bios)) as f64 / Self::STEP as f64).round() as i32;
        let [least, most] = self.range();
        Ok(Rail { title: SYSTEM_AGENT, step: Self::STEP, least, most, steps, bios: vec![millivolts(target(self.bios))] })
    }

    const STEP: i32 = 10;
    /// The same in the units of the processor, 1/1024 V.
    const UNITS: f64 = Self::STEP as f64 * 1.024;

    /// The most steps down and up that `set`, which rounds, keeps in the bounds.
    fn range(&self) -> [i32; 2] {
        agent_range(self.bios).map(|end| {
            let way = (end - target(self.bios)) as f64;
            ((way + 0.5 * way.signum()) / Self::UNITS) as i32
        })
    }

    /// Steps away from the BIOS. The file knows of a change before the processor does and of the way back after it.
    pub fn set(&self, step: i32, keep: impl Fn(&Kept) -> Res<()>) -> Res<()> {
        let [least, most] = self.range();
        if !(least..=most).contains(&step) {
            return Err("Такое напряжение задать нельзя.".into());
        }
        let goal = self.bios & !(0xFFF << 8) | ((target(self.bios) + (step as f64 * Self::UNITS).round() as i32) as u32) << 8;
        let note = |now| keep(&Kept { boot: self.boot, bios: self.bios, now });
        if goal != self.bios {
            note(goal)?;
        }
        if !self.put(goal) {
            if !self.put(self.bios) {
                return Err(format!("Процессор не принял {SYSTEM_AGENT}, и вернуть значение BIOS не вышло: перезагрузите компьютер."));
            }
            note(self.bios)?;
            return Err(format!("Процессор не принял {SYSTEM_AGENT}. Действует значение BIOS."));
        }
        note(goal)
    }

    fn put(&self, data: u32) -> bool {
        let holds = || self.registers.agent().is_some_and(|[_, now]| now == data);
        holds() || self.registers.set_agent(data, self.bios) && holds()
    }
}

/// Registers of the voltages and their ranges. Read twice: a wrong byte here would become the voltage of the BIOS.
fn read<D: Driver>(bus: &Bus<D>, slot: u8) -> Res<[u8; 4]> {
    let first = bus.power_chip(slot, RAILS);
    let known = first.filter(|&first| crate::monitor::decode_rails(first).is_some() && bus.power_chip(slot, RAILS) == Some(first));
    known.map(|registers| registers.map(|register| register as u8)).ok_or("Планка ответила неразборчиво, попробуйте ещё раз.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cards::tests::Fake;
    use crate::pawnio::tests::{Fake as Cpu, processor};
    use std::cell::RefCell;

    // 1.45 V in steps of 10 mV and 1.43 V in steps of 5.
    const BIOS: [u16; 2] = [0x82, 0xFC];

    fn open<'a>(fake: &'a Fake, kept: &[Chip]) -> Res<Rails<&'a Fake>> {
        Rails::open(Bus::new(fake), kept)
    }

    fn held(fake: &Fake, slot: u8) -> [u16; 2] {
        [0x21, 0x25].map(|command| fake.get(0x48 + slot, command))
    }

    #[test]
    fn every_module_goes_step_by_step_and_back() {
        let fake = Fake::with(&[1, 3]);
        let mut rails = open(&fake, &[]).unwrap();
        assert_eq!(rails.show().unwrap(), [Rail { title: "DRAM Voltage", step: 10, least: -5, most: 5, steps: 0, bios: vec![1450, 1450] }, Rail { title: "DRAM VDDQ Voltage", step: 5, least: -5, most: 5, steps: 0, bios: vec![1430, 1430] }]);
        assert!(rails.chips.iter().all(Chip::is_reset) && fake.written().is_empty());

        rails.set([-2, 1], |_| Ok(())).unwrap();
        assert_eq!((held(&fake, 1), held(&fake, 3)), ([0x7E, 0xFE], [0x7E, 0xFE]));
        assert_eq!(fake.written(), [(0x49, 0x21, 0x80), (0x49, 0x21, 0x7E), (0x49, 0x25, 0xFE), (0x4B, 0x21, 0x80), (0x4B, 0x21, 0x7E), (0x4B, 0x25, 0xFE)]);
        assert_eq!(rails.show().unwrap().iter().map(|rail| rail.steps).collect::<Vec<_>>(), [-2, 1]);
        assert!(!rails.chips.iter().all(Chip::is_reset));

        rails.set([0, 0], |_| Ok(())).unwrap();
        assert_eq!((held(&fake, 1), held(&fake, 3)), (BIOS, BIOS));
        assert!(rails.chips.iter().all(Chip::is_reset));
    }

    #[test]
    fn nothing_is_written_beyond_the_limit_or_before_the_file() {
        let fake = Fake::with(&[0]);
        let mut rails = open(&fake, &[]).unwrap();
        for steps in [[6, 0], [0, -6], [i32::MAX / 4, 0], [0, 2]] { // the last one does not fit into the register
            assert!(rails.set(steps, |_| Ok(())).is_err(), "{steps:?}");
        }
        assert!(rails.set([1, 0], |_| Err("диск полон".into())).is_err());
        assert!(fake.written().is_empty());
    }

    #[test]
    fn what_a_killed_pulse_left_is_not_taken_for_the_bios() {
        let (fake, file) = (Fake::with(&[0]), RefCell::new(vec![]));
        let keep = |chips: &[Chip]| { *file.borrow_mut() = chips.to_vec(); Ok(()) };
        open(&fake, &[]).unwrap().set([5, 0], keep).unwrap();
        // The next copy still counts from the BIOS and goes back to it.
        let mut next = open(&fake, &file.borrow()).unwrap();
        assert_eq!((next.show().unwrap()[0].steps, next.show().unwrap()[0].bios[0]), (5, 1450));
        assert!(!next.chips[0].is_reset() && next.set([6, 0], keep).is_err());
        next.set([0, 0], keep).unwrap();
        assert_eq!(held(&fake, 0), BIOS);
        // Killed halfway: the value in between is known as well.
        next.set([-4, 0], |chips| { if file.borrow()[0].is_reset() { keep(chips)? } Ok(()) }).unwrap();
        fake.put(0x48, 0x21, 0x7E);
        assert_eq!(open(&fake, &file.borrow()).unwrap().show().unwrap()[0].bios, [1450]);
        // The owner has set another voltage in the BIOS: that one counts from now on.
        fake.put(0x48, 0x21, 0x8C);
        assert_eq!(open(&fake, &file.borrow()).unwrap().show().unwrap()[0].bios, [1500]);
    }

    #[test]
    fn a_module_that_refuses_brings_every_module_back() {
        let fake = Fake::with(&[0, 1]);
        fake.refuse(0x49);
        let mut rails = open(&fake, &[]).unwrap();
        let error = rails.set([-3, 0], |_| Ok(())).unwrap_err();
        assert!(error.starts_with("Планка не приняла DRAM Voltage.") && error.ends_with("Вернул напряжение BIOS."), "{error}");
        assert_eq!((held(&fake, 0), held(&fake, 1)), (BIOS, BIOS));
        assert!(rails.chips.iter().all(Chip::is_reset));
    }

    /// 1.18 V, fixed by the BIOS.
    const SA: u32 = 1 << 20 | 1208 << 8;
    const SET: u64 = 0x8000_0411 << 32;

    fn with_agent(data: u32) -> Cpu {
        let cpu = Cpu::default();
        cpu.written.borrow_mut().push((0x150, SET | data as u64));
        cpu
    }

    /// What was sent to change the voltage, without the first value.
    fn sent(cpu: &Cpu) -> Vec<u32> {
        cpu.written.borrow().iter().skip(1).filter(|w| w.1 >> 32 & 0xFF != 0x01 && w.1 >> 32 & 0xFF != 0x10).map(|w| { assert_eq!((w.0, w.1 & !0xFFFF_FFFF), (0x150, SET)); w.1 as u32 }).collect()
    }

    #[test]
    fn the_system_agent_goes_away_from_the_bios_and_back() {
        let (cpu, file) = (with_agent(SA), RefCell::new(None));
        let keep = |kept: &Kept| { *file.borrow_mut() = Some(kept.clone()); Ok(()) };
        let agent = Agent::open(processor(&cpu), None, 7).unwrap();
        assert_eq!(agent.show().unwrap(), Rail { title: "CPU SA Voltage", step: 10, least: -18, most: 17, steps: 0, bios: vec![1180] });
        agent.set(17, keep).unwrap();
        assert_eq!((sent(&cpu), agent.show().unwrap().steps), (vec![1 << 20 | 1382 << 8], 17)); // 1.35 V
        // Killed: the next copy knows the BIOS, but not after a restart of the PC, which brings it back anyway.
        let kept = file.borrow().clone();
        let next = Agent::open(processor(&cpu), kept.as_ref(), 7).unwrap();
        assert_eq!((next.show().unwrap().steps, next.bios, next.set(18, keep).is_err()), (17, SA, true));
        assert_eq!(Agent::open(processor(&cpu), kept.as_ref(), 8).unwrap().show().unwrap().steps, 0);
        next.set(-18, keep).unwrap(); // 1.00 V
        next.set(0, keep).unwrap();
        assert!(next.set(-19, keep).is_err());
        assert_eq!(sent(&cpu)[1..], [1 << 20 | 1024 << 8, SA]);
        assert!(file.borrow().as_ref().unwrap().is_reset());
    }

    #[test]
    fn the_system_agent_is_left_alone_when_it_cannot_be_set() {
        // No fixed voltage, not allowed by the BIOS.
        assert!(Agent::open(processor(&with_agent(0)), None, 1).is_err());
        assert!(Agent::open(processor(&Cpu { capabilities: Some(0x500), ..with_agent(SA) }), None, 1).is_err());
        // The file was not written: nothing is sent.
        let cpu = with_agent(SA);
        assert!(Agent::open(processor(&cpu), None, 1).unwrap().set(1, |_| Err("диск полон".into())).is_err());
        assert!(sent(&cpu).is_empty());
        // The processor answers the same whatever is sent, bit 9 of the answer stands for what it can.
        let deaf = Cpu { fixed: vec![(0x150, (1 << 20 | 1210 << 8) as u64)], ..Default::default() };
        let error = Agent::open(processor(&deaf), None, 1).unwrap().set(1, |_| Ok(())).unwrap_err();
        assert!(error.ends_with("Действует значение BIOS."), "{error}");
        // Every step of every BIOS stays in the bounds, one that is outside of them can only come closer.
        for volt in 800..1600 {
            let agent = Agent::open(processor(&cpu), Some(&Kept { boot: 1, bios: 1 << 20 | volt << 8, now: SA }), 1).unwrap();
            let agent = Agent { bios: 1 << 20 | volt << 8, ..agent };
            let [least, most] = agent.range();
            for step in [least, most] {
                let raw = volt as i32 + (step as f64 * 10.24).round() as i32;
                assert!((1024.min(volt as i32)..=1382.max(volt as i32)).contains(&raw) && least <= 0 && most >= 0, "{volt} {step}");
            }
        }
        // The registers refuse more by themselves, and everything but the voltage.
        for data in [1 << 20 | 1383 << 8, 1 << 20 | 1023 << 8, 1208 << 8, SA | 1, SA | 1 << 21] {
            assert!(!processor(&cpu).set_agent(data, SA), "{data:X}");
        }
        assert!(!processor(&cpu).set_agent(100 << 8, 0) && sent(&cpu).is_empty());
    }

    #[test]
    fn closed_unknown_and_changed_chips_are_left_alone() {
        let fake = Fake::with(&[0]);
        fake.put(0x48, 0x2F, 0x5A); // bit 2 is off
        assert!(open(&fake, &[]).is_err_and(|e| e.contains("закрыл")));
        assert!(open(&Fake::with(&[]), &[]).is_err());
        fake.put(0x48, 0x2F, 0x5E);
        let mut rails = open(&fake, &[]).unwrap();
        fake.put(0x48, 0x21, 0x90); // another program
        assert!(rails.show().is_err() && rails.set([1, 0], |_| Ok(())).is_err());
        fake.put(0x48, 0x21, 0x02); // 0.81 V: no such memory
        assert!(open(&fake, &[]).is_err());
        assert!(fake.written().is_empty());
    }
}
