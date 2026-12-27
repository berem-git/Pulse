//! «Процессор»: power limits, ratios and undervolt of Intel's 12th to 14th generation. Limits only ever go below what the BIOS set, the voltage
//! below what the factory did.
use crate::monitor::gen12_to_14;
use crate::pawnio::{DEEPEST, Driver, Get, Limit, MailboxLock, Module, Registers};
use crate::shared::Res;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const PLATFORM: u32 = 0xCE;
const UNITS: u32 = 0x606;
const KINDS: [Limit; 3] = [Limit::Power, Limit::Performance, Limit::Efficient];
/// Core and ring share one supply, it follows the higher request of the two: both get the same offset.
const DOMAINS: [u8; 2] = [0, 2];
const VOLTS: usize = KINDS.len();

/// «Мониторинг» keeps the voltage offset: it has to read it again.
pub static CHANGED: AtomicBool = AtomicBool::new(false);

/// The lowest that can be chosen: with less the PC is hardly usable. The registers refuse less as well.
pub const LEAST: [i32; 2] = [35, 16]; // watts, ratio

/// Watts and ratios, 0: as the BIOS set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub long: i32,
    pub short: i32,
    pub performance: i32,
    pub efficient: i32,
    pub offset: Option<i32>, // mV
}

/// The registers in the order of KINDS, then DOMAINS. None: this processor has no such cores, or the mailbox is busy.
type Values = [Option<u64>; 5];

/// Kept in a file: started again without a restart of Windows, Pulse finds its own numbers in the registers and not those of the BIOS.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub boot: u32,
    pub bios: Values,
    pub sent: Values,
}

pub struct Engine<D = Module> {
    registers: Registers<D>,
    lock: fn() -> Option<MailboxLock>,
    pub memory: Memory,
    ratios: bool,
    volts: bool,
}

pub fn open(memory: Memory, boot: u32) -> Res<Engine> {
    if !gen12_to_14() {
        return Err("Настройка есть только для Intel Core 12, 13 и 14 поколения.".into());
    }
    Engine::new(Registers::load_msr(), MailboxLock::take, memory, boot)
}

impl<D: Driver> Engine<D> {
    fn new(registers: Registers<D>, lock: fn() -> Option<MailboxLock>, old: Memory, boot: u32) -> Res<Self> {
        let now = read(&registers, lock);
        if now[0].is_none() {
            return Err("Процессор не отвечает: нужен драйвер PawnIO и права администратора.".into());
        }
        // Eighths of a watt on all of these processors, the check of the registers counts in them.
        if registers.msr(UNITS).is_none_or(|units| units & 15 != 3) {
            return Err("Процессор считает мощность в незнакомых единицах, менять её Pulse не будет.".into());
        }
        let bios = std::array::from_fn(|i| if old.boot == boot && old.sent[i] == now[i] { old.bios[i] } else { now[i] });
        let ratios = registers.msr(PLATFORM).is_some_and(|platform| platform >> 28 & 1 != 0);
        // A fixed voltage has no offset, bit 10: the processor takes one.
        let volts = bios[VOLTS..].iter().all(|v| v.is_some_and(|v| v >> 20 & 1 == 0))
            && lock().is_some_and(|_lock| DOMAINS.iter().all(|&domain| registers.oc_mailbox(Get::Capabilities, domain).is_some_and(|can| can >> 10 & 1 != 0)));
        Ok(Self { registers, lock, memory: Memory { boot, bios, sent: now }, ratios, volts })
    }

    /// The BIOS lets power limits, ratios and the voltage be changed.
    pub fn open_to(&self) -> [bool; 3] {
        [self.memory.bios[0].is_some_and(|power| power >> 63 == 0), self.ratios, self.volts]
    }

    /// The offset the BIOS set, 1/1024 V.
    fn own_offset(&self) -> Option<i32> {
        self.memory.bios[VOLTS].map(|v| v as u32 as i32 >> 21)
    }

    /// mV: of the BIOS and the range that can be chosen.
    pub fn offset(&self) -> Option<[i32; 3]> {
        self.own_offset().filter(|_| self.volts).map(|own| [own, own.min(DEEPEST), own.max(0)].map(|v| (v as f64 / 1.024).round() as i32))
    }

    /// Less voltage than the BIOS gave: the PC may freeze at any time, not only in the first minute.
    pub fn deeper(&self, settings: &Settings) -> bool {
        settings.offset.zip(self.offset()).is_some_and(|(asked, [own, ..])| asked < own)
    }

    /// Of the BIOS. Watts, None: no limit; ratios with one core busy, None: no such cores.
    pub fn bios(&self) -> [Option<i32>; 4] {
        let power = self.memory.bios[0].unwrap_or(0);
        let watts = |at: u32| (power >> (at + 15) & 1 != 0).then_some((power >> at & 0x7FFF) as i32 / 8);
        let ratio = |i: usize| self.memory.bios[i].map(|v| v.to_le_bytes().into_iter().max().unwrap_or(0) as i32);
        [watts(0), watts(32), ratio(1), ratio(2)]
    }

    fn wanted(&self, settings: &Settings) -> Values {
        let [power, ratios, volts] = self.open_to();
        let mut want = self.memory.bios;
        if let Some(bios) = want[0].filter(|_| power) {
            let watts = |asked: i32, at: u32| {
                let own = if bios >> (at + 15) & 1 != 0 { bios >> at & 0x7FFF } else { 0x7FFF };
                if asked == 0 { own } else { (asked.clamp(LEAST[0], 4095) as u64 * 8).min(own) }
            };
            let short = watts(settings.short, 32);
            for (value, at) in [(watts(settings.long, 0).min(short), 0), (short, 32)] {
                // 0x7FFF stands for a limit the BIOS switched off: it stays as it was.
                if value != bios >> at & 0x7FFF && value != 0x7FFF {
                    want[0] = want[0].map(|v| v & !(0x7FFF << at) | value << at | 1 << (at + 15));
                }
            }
        }
        for (i, cap) in [(1, settings.performance), (2, settings.efficient)] {
            if cap != 0 && ratios {
                let cap = cap.clamp(LEAST[1], 255) as u8;
                want[i] = want[i].map(|v| u64::from_le_bytes(v.to_le_bytes().map(|own| own.min(cap))));
            }
        }
        if let Some((asked, [own, ..])) = settings.offset.zip(self.offset()).filter(|_| volts) && asked != own {
            let offset = ((asked.clamp(-1000, 0) as f64 * 1.024).round() as i32).clamp(DEEPEST, 0);
            for value in &mut want[VOLTS..] {
                *value = value.map(|v| (offset << 21) as u32 as u64 | v & 0x1F_FFFF);
            }
        }
        want
    }

    fn put(&self, i: usize, value: u64) {
        let Some(bios) = self.memory.bios[i] else { return };
        if i < VOLTS {
            self.registers.lower(KINDS[i], value, bios);
        } else if let Some(_lock) = (self.lock)() {
            self.registers.undervolt(DOMAINS[i - VOLTS], value as u32, bios as u32);
            CHANGED.store(true, SeqCst);
        }
    }

    fn read(&self) -> Values {
        read(&self.registers, self.lock)
    }

    /// `keep` stores the memory before anything is written.
    pub fn apply(&mut self, settings: &Settings, keep: impl Fn(&Memory) -> Res<()>) -> Res<()> {
        let want = self.wanted(settings);
        let now = self.read();
        if want == now {
            self.memory.sent = want;
            return keep(&self.memory);
        }
        let memory = Memory { sent: want, ..self.memory.clone() };
        keep(&memory)?;
        self.memory = memory;
        for i in 0..want.len() {
            if let Some(value) = want[i].filter(|_| want[i] != now[i]) {
                self.put(i, value);
            }
        }
        let got = self.read();
        if got == want {
            return Ok(());
        }
        self.restore();
        let _ = keep(&self.memory);
        Err(if got[..VOLTS] == want[..VOLTS] {
            "Процессор не принял напряжение: скорее всего, его закрывает BIOS (Undervolt Protection). Действуют настройки BIOS.".into()
        } else {
            "Процессор не принял настройку, возможно, её закрывает BIOS. Действуют настройки BIOS.".into()
        })
    }

    /// What the BIOS set.
    pub fn restore(&mut self) {
        let now = self.read();
        for i in 0..now.len() {
            if let Some(bios) = self.memory.bios[i].filter(|&bios| now[i] != Some(bios)) {
                self.put(i, bios);
            }
        }
        self.memory.sent = self.memory.bios;
    }

    /// The registers still hold what was sent.
    pub fn holds(&self) -> bool {
        same(&self.read(), &self.memory.sent)
    }

    /// After waking the BIOS has set its own numbers again. Anything else was written by another program.
    pub fn is_reset(&self) -> bool {
        same(&self.read(), &self.memory.bios)
    }
}

/// A busy mailbox says nothing.
fn same(now: &Values, then: &Values) -> bool {
    now[..VOLTS] == then[..VOLTS] && now[VOLTS..].iter().zip(&then[VOLTS..]).all(|(now, then)| now.is_none() || now == then)
}

fn read(registers: &Registers<impl Driver>, lock: fn() -> Option<MailboxLock>) -> Values {
    // A processor without E-cores answers with nothing or zero.
    let [power, performance, efficient] = KINDS.map(|kind| registers.msr(kind as u32).filter(|&value| value != 0));
    let lock = lock();
    let [core, ring] = DOMAINS.map(|domain| lock.as_ref().and_then(|_| registers.oc_mailbox(Get::VoltageOffset, domain)).map(u64::from));
    [power, performance, efficient, core, ring]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio::tests::{Fake, processor};
    use windows::core::{PCWSTR, w};

    // As read from a Core i7-13700KF.
    const POWER: u64 = 0x0042_87D0_00DF_87D0;
    const P: u64 = 0x3636_3636_3636_3636;
    const E: u64 = 0x2B2B_2B2B_2B2B_2B2B;

    /// Never the real one.
    fn lock() -> Option<MailboxLock> {
        MailboxLock::named(w!(r"Local\PulseTest-limits"), PCWSTR::null())
    }

    /// Without the questions to the mailbox.
    fn changes(fake: &Fake) -> Vec<(u32, u64)> {
        fake.written.borrow().iter().copied().filter(|w| w.0 != 0x150 || w.1 >> 32 & 0xFF == 0x11).collect()
    }

    fn fake(power: u64, efficient: u64) -> Fake {
        Fake { fixed: vec![(PLATFORM, 0x0008_0838_F181_2200), (UNITS, 0xA0E03)], first: vec![(0x610, power), (0x1AD, P), (0x650, efficient)], ..Default::default() }
    }

    fn engine(fake: &Fake) -> Engine<&Fake> {
        Engine::new(processor(fake), lock, Memory::default(), 7).unwrap()
    }

    #[test]
    fn limits_go_down_and_back() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        assert_eq!((cpu.bios(), cpu.open_to()), ([Some(250), Some(250), Some(54), Some(43)], [true, true, true]));
        let kept = std::cell::RefCell::new(vec![]);
        let keep = |memory: &Memory| { kept.borrow_mut().push((memory.clone(), changes(&fake).len())); Ok(()) };
        cpu.apply(&Settings { long: 125, short: 180, performance: 50, efficient: 0, offset: None }, keep).unwrap();
        assert_eq!(changes(&fake), [(0x610, 0x0042_85A0_00DF_83E8), (0x1AD, 0x3232_3232_3232_3232)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // It was stored before the first write.
        assert_eq!((kept.borrow().len(), kept.borrow()[0].1), (1, 0));
        // The same again writes nothing.
        cpu.apply(&Settings { long: 125, short: 180, performance: 50, efficient: 0, offset: None }, keep).unwrap();
        assert_eq!(changes(&fake).len(), 2);
        cpu.apply(&Settings::default(), keep).unwrap();
        assert!(cpu.is_reset() && changes(&fake)[2..] == [(0x610, POWER), (0x1AD, P)]);
    }

    #[test]
    fn nothing_goes_above_the_bios() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        cpu.apply(&Settings { long: 400, short: 4095, performance: 60, efficient: 60, offset: None }, |_| Ok(())).unwrap();
        assert!(changes(&fake).is_empty());
        // The long limit is never above the short one, nothing gets lower than what still works.
        cpu.apply(&Settings { long: 200, short: 100, performance: 1, efficient: -5, offset: None }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake), [(0x610, 0x0042_8320_00DF_8320), (0x1AD, 0x1010_1010_1010_1010), (0x650, 0x1010_1010_1010_1010)]);
    }

    #[test]
    fn the_voltage_goes_down_for_cores_and_ring() {
        let fake = fake(POWER, E); // the BIOS: 102/1024 V less, -99.6 mV
        let mut cpu = engine(&fake);
        assert_eq!(cpu.offset(), Some([-100, -150, 0]));
        let less = |mv| Settings { offset: Some(mv), ..Default::default() };
        assert!(cpu.deeper(&less(-120)) && !cpu.deeper(&less(-100)) && !cpu.deeper(&less(-50)) && !cpu.deeper(&Settings::default()));
        cpu.apply(&less(-120), |_| Ok(())).unwrap();
        let set = |domain: u64, offset: i32| (0x150, (0x8000_0011 | domain << 8) << 32 | (offset << 21) as u32 as u64);
        assert_eq!(changes(&fake), [set(0, -123), set(2, -123)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // Too deep and above the factory.
        cpu.apply(&less(-900), |_| Ok(())).unwrap();
        cpu.apply(&less(300), |_| Ok(())).unwrap();
        cpu.restore();
        assert_eq!(changes(&fake)[2..], [set(0, -154), set(2, -154), set(0, 0), set(2, 0), set(0, -102), set(2, -102)]);
        assert!(cpu.is_reset());
        // The mailbox is held by another program: nothing is known, nothing is given up.
        cpu.lock = || None;
        assert!(cpu.holds());
        let mut shut = Engine::new(processor(&fake), || None, Memory::default(), 7).unwrap();
        assert!(shut.offset().is_none());
        shut.apply(&less(-120), |_| Ok(())).unwrap();
        assert_eq!(changes(&fake).len(), 8);
    }

    #[test]
    fn started_again_it_knows_the_bios() {
        let fake = fake(POWER, E);
        let mut first = engine(&fake);
        first.apply(&Settings { long: 125, ..Default::default() }, |_| Ok(())).unwrap();
        let memory: Memory = serde_json::from_str(&serde_json::to_string(&first.memory).unwrap()).unwrap();
        // Killed and started again.
        let again = Engine::new(processor(&fake), lock, memory.clone(), 7).unwrap();
        assert_eq!(again.bios()[0], Some(250));
        // After a restart of Windows the registers are those of the BIOS, whatever the file says.
        assert_eq!(Engine::new(processor(&fake), lock, memory.clone(), 8).unwrap().bios()[0], Some(125));
        // Another program has written since.
        fake.written.borrow_mut().push((0x610, POWER - 8));
        assert!(!first.holds() && !first.is_reset());
        assert_eq!(Engine::new(processor(&fake), lock, memory, 7).unwrap().bios()[0], Some(249));
    }

    #[test]
    fn locked_and_unlimited() {
        // Locked by the BIOS: the power stays, the ratios can go down.
        let locked = fake(POWER | 1 << 63, E);
        let mut cpu = engine(&locked);
        cpu.apply(&Settings { long: 100, short: 100, performance: 40, efficient: 0, offset: None }, |_| Ok(())).unwrap();
        assert!(cpu.open_to() == [false, true, true] && changes(&locked) == [(0x1AD, 0x2828_2828_2828_2828)]);
        // Both limits switched off, no E-cores.
        let free = fake(0x0042_7FFF_00DF_7FFF, 0);
        let mut cpu = engine(&free);
        assert_eq!(cpu.bios(), [None, None, Some(54), None]);
        cpu.apply(&Settings { long: 125, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&free), [(0x610, 0x0042_7FFF_00DF_83E8)]);
        // A processor that ignores the write gets nothing more, and the user is told.
        let deaf = Fake { fixed: vec![(PLATFORM, 1 << 28), (UNITS, 3), (0x610, POWER), (0x1AD, P)], ..Default::default() };
        let mut cpu = engine(&deaf);
        assert!(cpu.apply(&Settings { long: 125, ..Default::default() }, |_| Ok(())).is_err() && cpu.holds());
        // Not stored, not written.
        let careful = fake(POWER, E);
        assert!(engine(&careful).apply(&Settings { long: 125, ..Default::default() }, |_| Err("полный диск".into())).is_err() && changes(&careful).is_empty());
        // Other units, or no answer at all.
        assert!(Engine::new(processor(&Fake { fixed: vec![(UNITS, 0)], first: vec![(0x610, POWER)], ..Default::default() }), lock, Memory::default(), 7).is_err());
        assert!(Engine::new(processor(&Fake::default()), lock, Memory::default(), 7).is_err());
    }
}
