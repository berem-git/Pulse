//! «Процессор»: power and current limits, ratios and undervolt of Intel's 6th to 14th generation and of Core Ultra, desktop and
//! laptop. Not every generation has all of them, see OLDER and ULTRA. The owner may go beyond the BIOS, the bounds are in pawnio.rs.
use crate::monitor::{core_ultra, gen6_to_11, gen12_to_14};
use crate::pawnio::{DEEPEST, Driver, Get, HIGHEST, HIGHEST_RATIO, LEAST_CURRENT, Limit, MailboxLock, Module, OVERRIDE, Registers, UNLIMITED};
use crate::shared::Res;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const PLATFORM: u32 = 0xCE;
const UNITS: u32 = 0x606;
const KINDS: [Limit; 4] = [Limit::Power, Limit::Performance, Limit::Efficient, Limit::Ring];
/// Cores, ring with the L3 cache, L2 cache of the E-cores. The first two share one supply, it follows the higher request.
const DOMAINS: [u8; 3] = [0, 2, 5];
const RING: usize = 3;
const VOLTS: usize = KINDS.len();
const CURRENT: usize = VOLTS + DOMAINS.len();
/// What a generation is not even asked about and never gets: what these numbers mean to it is not known. Up to the 11th generation
/// these are the ratios of the E-cores, the voltage of their L2 cache and the current limit.
const OLDER: &[usize] = &[2, VOLTS + 2, CURRENT];
/// Core Ultra feeds its cores in another way: no voltage and no current limit.
const ULTRA: &[usize] = &[VOLTS, VOLTS + 1, VOLTS + 2, CURRENT];

/// «Мониторинг» keeps the voltage offset and the current limit: it has to read them again.
pub static CHANGED: AtomicBool = AtomicBool::new(false);

/// The lowest that can be chosen: with less the PC is hardly usable. The registers refuse less as well. A processor built for less
/// than 70 W has fewer watts here, see Engine::least.
pub const LEAST: [i32; 3] = [35, 16, LEAST_CURRENT as i32 / 4]; // watts, ratio, amperes

/// The highest the registers take.
pub const MOST: [i32; 3] = [4095, HIGHEST_RATIO as i32, 511];

/// Watts, ratios and amperes, 0: as the BIOS set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub long: i32,
    pub short: i32,
    pub performance: i32,
    pub efficient: i32,
    pub ring: i32,
    pub current: i32,
    // mV, in the order of DOMAINS
    pub offset: Option<i32>,
    pub cache: Option<i32>,
    pub l2: Option<i32>,
}

impl Settings {
    fn offsets(&self) -> [Option<i32>; DOMAINS.len()] {
        [self.offset, self.cache, self.l2]
    }
}

/// The registers in the order of KINDS, then DOMAINS, then the current. None: this processor has no such cores, or the mailbox is busy.
type Values = [Option<u64>; 8];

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
    pub faster: bool, // ratios above the BIOS
    volts: [bool; DOMAINS.len()],
    skip: &'static [usize], // OLDER, ULTRA or nothing
    least_watts: i32,
}

/// Chipsets of these processors on which a ratio above the BIOS does nothing, even when the register takes it.
fn locked(board: &str) -> bool {
    let board = board.to_uppercase();
    ["B660", "B760", "H610", "H670", "H770", "Q670", "B560", "H570", "H510", "Q570", "B460", "H470", "H410", "Q470", "B365", "B360", "H370", "H310", "Q370", "B250", "H270", "Q270", "B150", "H170", "H110", "Q170", "B860", "H810", "Q870"]
        .iter().any(|chipset| board.contains(chipset))
}

pub fn open(memory: Memory, boot: u32) -> Res<Engine> {
    let skip: &[usize] = if gen12_to_14() {
        &[]
    } else if gen6_to_11() {
        OLDER
    } else if core_ultra() {
        ULTRA
    } else {
        return Err("Настройка есть только для Intel Core с 6 по 14 поколение и Core Ultra.".into());
    };
    let mut engine = Engine::new(Registers::load_msr(), MailboxLock::take, memory, boot, skip)?;
    engine.faster &= !locked(&crate::board::name());
    Ok(engine)
}

impl<D: Driver> Engine<D> {
    fn new(registers: Registers<D>, lock: fn() -> Option<MailboxLock>, old: Memory, boot: u32, skip: &'static [usize]) -> Res<Self> {
        let now = read(&registers, lock, skip);
        if now[0].is_none() {
            return Err("Процессор не отвечает: нужен драйвер PawnIO и права администратора.".into());
        }
        // Eighths of a watt on all of these processors, the check of the registers counts in them.
        if registers.msr(UNITS).is_none_or(|units| units & 15 != 3) {
            return Err("Процессор считает мощность в незнакомых единицах, менять её Pulse не будет.".into());
        }
        let bios = std::array::from_fn(|i| {
            let bios = if old.boot == boot && equal(i, old.sent[i], now[i], top(&old.bios)) { old.bios[i] } else { now[i] };
            bios.filter(|_| !skip.contains(&i)) // whatever the file says
        });
        let ratios = registers.msr(PLATFORM).is_some_and(|platform| platform >> 28 & 1 != 0);
        // A fixed voltage has no offset, bit 10: the processor takes one.
        let held = lock();
        let volts = std::array::from_fn(|i| held.is_some() && bios[VOLTS + i].is_some_and(|v: u64| v >> 20 & 1 == 0)
            && registers.oc_mailbox(Get::Capabilities, DOMAINS[i]).is_some_and(|can| can >> 10 & 1 != 0));
        // Bit 8: the processor and the board take higher ratios.
        let faster = held.is_none() || registers.oc_mailbox(Get::Capabilities, DOMAINS[0]).is_none_or(|can| can >> 8 & 1 != 0);
        drop(held);
        let least_watts = registers.least_power().div_ceil(8) as i32;
        Ok(Self { registers, lock, memory: Memory { boot, bios, sent: now }, ratios, faster, volts, skip, least_watts })
    }

    /// The lowest that can be chosen: watts, ratio, amperes.
    pub fn least(&self) -> [i32; 3] {
        [self.least_watts, LEAST[1], LEAST[2]]
    }

    /// How this generation takes a voltage is not known to Pulse.
    pub fn unknown_voltage(&self) -> bool {
        self.skip.contains(&VOLTS)
    }

    /// Without the ratios this board cannot reach.
    pub fn possible(&self, settings: &Settings) -> Settings {
        let mut settings = *settings;
        let [_, _, performance, efficient, ring, _] = self.bios();
        for (asked, top) in [(&mut settings.performance, performance), (&mut settings.efficient, efficient), (&mut settings.ring, ring)] {
            if !self.faster && top.is_some_and(|top| *asked > top) {
                *asked = 0;
            }
        }
        settings
    }

    /// The BIOS lets power limits, ratios and the current limit be changed. For the voltages see offsets().
    pub fn open_to(&self) -> [bool; 3] {
        [self.memory.bios[0].is_some_and(|power| power >> 63 == 0), self.ratios, self.memory.bios[CURRENT].is_some()]
    }

    /// mV: of the BIOS and the range that can be chosen. None: it cannot.
    pub fn offsets(&self) -> [Option<[i32; 3]>; DOMAINS.len()] {
        std::array::from_fn(|i| {
            let own = self.memory.bios[VOLTS + i].filter(|_| self.volts[i])? as u32 as i32 >> 21;
            Some([own, own.min(DEEPEST), own.max(HIGHEST)].map(|v| (v as f64 / 1.024).round() as i32))
        })
    }

    /// Less voltage or more of anything else than the BIOS gave: the PC may freeze at any time, not only in the first minute.
    pub fn risky(&self, settings: &Settings) -> bool {
        settings.offsets().into_iter().zip(self.offsets()).any(|(asked, range)| asked.zip(range).is_some_and(|(asked, [own, ..])| asked < own))
            || [settings.long, settings.short, settings.performance, settings.efficient, settings.ring, settings.current].into_iter().zip(self.bios()).any(|(asked, own)| own.is_some_and(|own| asked > own))
    }

    /// Of the BIOS. Watts, None: no limit; ratios with one core busy and of the ring, None: no such cores; amperes, None: no limit.
    pub fn bios(&self) -> [Option<i32>; 6] {
        let power = self.memory.bios[0].unwrap_or(0);
        let watts = |at: u32| (power >> (at + 15) & 1 != 0).then_some((power >> at & 0x7FFF) as i32 / 8);
        let ratio = |i: usize| self.memory.bios[i].map(|v| v.to_le_bytes().into_iter().max().unwrap_or(0) as i32);
        let ring = self.memory.bios[RING].map(|v| (v & 0x7F) as i32);
        let current = self.memory.bios[CURRENT].filter(|&v| v as u32 & UNLIMITED == 0).map(|v| (v & 0x7FF) as i32 / 4);
        [watts(0), watts(32), ratio(1), ratio(2), ring, current]
    }

    fn wanted(&self, settings: &Settings) -> Values {
        let settings = &self.possible(settings);
        let [power, ratios, _] = self.open_to();
        let mut want = self.memory.bios;
        if let Some(bios) = want[0].filter(|_| power) {
            let least = self.least_watts;
            let watts = |asked: i32, at: u32| {
                let own = if bios >> (at + 15) & 1 != 0 { bios >> at & 0x7FFF } else { 0x7FFF };
                // A laptop may have less than the lowest that can be chosen: asking for still less must not raise it.
                if asked == 0 || asked < least && own < least as u64 * 8 { own } else { asked.clamp(least, MOST[0]) as u64 * 8 }
            };
            let short = watts(settings.short, 32);
            for (value, at) in [(watts(settings.long, 0).min(short), 0), (short, 32)] {
                // 0x7FFF stands for a limit the BIOS switched off: it stays as it was.
                if value != bios >> at & 0x7FFF && value != 0x7FFF {
                    want[0] = want[0].map(|v| v & !(0x7FFF << at) | value << at | 1 << (at + 15));
                }
            }
        }
        let [.., performance, efficient, ring, current] = self.bios();
        for (i, asked, top) in [(1, settings.performance, performance), (2, settings.efficient, efficient)] {
            if asked != 0 && ratios && let Some(top) = top {
                // Below the BIOS a cap for every number of busy cores, above it all of them rise by the same step.
                let asked = asked.clamp(LEAST[1], MOST[1]);
                let ratio = |own: u8| if own == 0 { 0 } else { (own as i32 + (asked - top).max(0)).min(asked) as u8 };
                want[i] = want[i].map(|v| u64::from_le_bytes(v.to_le_bytes().map(ratio)));
                // The P-cores stop at the ratio of the factory, whatever the register says, until the mailbox lifts that ceiling.
                if i == 1 && asked > top {
                    want[VOLTS] = want[VOLTS].map(|v| if v as u32 & OVERRIDE == 0 && (v & 0xFF) < asked as u64 { v & !0xFF | asked as u64 } else { v });
                }
            }
        }
        for (i, (asked, range)) in settings.offsets().into_iter().zip(self.offsets()).enumerate() {
            if let Some((asked, [own, ..])) = asked.zip(range) && asked != own {
                let offset = ((asked.clamp(-1000, 1000) as f64 * 1.024).round() as i32).clamp(DEEPEST, HIGHEST);
                want[VOLTS + i] = want[VOLTS + i].map(|v| (offset << 21) as u32 as u64 | v & 0x1F_FFFF);
            }
        }
        if settings.ring != 0 && ring != Some(settings.ring) {
            want[RING] = want[RING].map(|v| v & !0x7F | (settings.ring.clamp(LEAST[1], MOST[1]) as u64).max(v >> 8 & 0x7F));
        }
        if settings.current != 0 && current != Some(settings.current) {
            want[CURRENT] = want[CURRENT].map(|v| v & !(UNLIMITED as u64 | 0x7FF) | settings.current.clamp(LEAST[2], MOST[2]) as u64 * 4);
        }
        want
    }

    fn put(&self, i: usize, value: u64) {
        let Some(bios) = self.memory.bios[i] else { return };
        if i < VOLTS {
            self.registers.set_limit(KINDS[i], value, bios);
        } else if let Some(_lock) = (self.lock)() {
            if i < CURRENT {
                self.registers.set_offset(DOMAINS[i - VOLTS], value as u32, bios as u32);
            } else if let Some(regulator) = self.registers.core_regulator() {
                self.registers.set_current(regulator, value as u32, bios as u32);
            }
            CHANGED.store(true, SeqCst);
        }
    }

    fn read(&self) -> Values {
        read(&self.registers, self.lock, self.skip)
    }

    fn differ(&self, want: &Values, now: &Values) -> Vec<usize> {
        (0..want.len()).filter(|&i| !equal(i, want[i], now[i], top(&self.memory.bios))).collect()
    }

    /// Writes what differs. Returns what the processor did not take.
    fn settle(&self, want: &Values) -> Vec<usize> {
        let mut now = self.read();
        // The voltage of the ring is sent together with its ratio, which may undo the limit written before: that takes a second round.
        for _ in 0..2 {
            let mut left = self.differ(want, &now);
            // A high clock never meets a low voltage: down with the clocks, then the voltage, then up with the clocks.
            left.sort_by_key(|&i| if (VOLTS..CURRENT).contains(&i) { 1 } else if want[i] < now[i] { 0 } else { 2 });
            left.iter().for_each(|&i| self.put(i, want[i].unwrap_or(0)));
            now = self.read();
        }
        self.differ(want, &now)
    }

    /// Returns what the processor did not take.
    fn send(&mut self, settings: &Settings, keep: &impl Fn(&Memory) -> Res<()>) -> Res<Vec<usize>> {
        let want = self.wanted(settings);
        if self.differ(&want, &self.read()).is_empty() {
            self.memory.sent = want;
            return keep(&self.memory).map(|()| vec![]);
        }
        let memory = Memory { sent: want, ..self.memory.clone() };
        keep(&memory)?;
        self.memory = memory;
        Ok(self.settle(&want))
    }

    /// `keep` stores the memory before anything is written. Something was refused: the settings that are in force without it, and a text for the user.
    pub fn apply(&mut self, settings: &Settings, keep: impl Fn(&Memory) -> Res<()>) -> Res<Option<(Settings, String)>> {
        let left = self.send(settings, &keep)?;
        if left.is_empty() {
            return Ok(None);
        }
        self.restore();
        let _ = keep(&self.memory);
        const NAMES: [&str; 8] = ["мощность", "частоту P-ядер", "частоту E-ядер", "частоту Ring", "напряжение ядер", "напряжение кэша L3", "напряжение кэша L2", "лимит тока"];
        let hybrid = self.memory.bios[2].is_some();
        let own_volts = self.wanted(settings)[VOLTS].map(|v| v >> 21) == self.memory.bios[VOLTS].map(|v| v >> 21);
        let names: Vec<_> = left.iter().map(|&i| match i {
            1 if !hybrid => "частоту ядер",
            VOLTS if own_volts => if hybrid { "частоту P-ядер выше заводской" } else { "частоту ядер выше заводской" },
            _ => NAMES[i],
        }).collect();
        let refused = format!("Процессор не принял {}: возможно, BIOS это закрывает или значение слишком большое.", names.join(", "));
        // A low voltage may only hold with the low ratio or the low power it was chosen with: ratios and voltages stay with everything or not at all.
        let mut rest = Settings { long: settings.long, short: settings.short, current: settings.current, ..Settings::default() };
        if left.contains(&0) {
            (rest.long, rest.short) = (0, 0);
        }
        if left.contains(&CURRENT) {
            rest.current = 0;
        }
        let kept: Vec<_> = self.differ(&self.wanted(&rest), &self.memory.bios).into_iter().map(|i| NAMES[i]).collect();
        if kept.is_empty() || !self.send(&rest, &keep).is_ok_and(|left| left.is_empty()) {
            self.restore();
            let _ = keep(&self.memory);
            return Err(format!("{refused} Действуют настройки BIOS."));
        }
        Ok(Some((rest, format!("{refused} Из ваших настроек включено только это: {}. Остальное как в BIOS.", kept.join(", ")))))
    }

    /// What the BIOS set.
    pub fn restore(&mut self) {
        self.settle(&self.memory.bios);
        self.memory.sent = self.memory.bios;
    }

    /// The registers still hold what was sent.
    pub fn holds(&self) -> bool {
        same(&self.read(), &self.memory.sent, top(&self.memory.bios))
    }

    /// After waking the BIOS has set its own numbers again. Anything else was written by another program.
    pub fn is_reset(&self) -> bool {
        same(&self.read(), &self.memory.bios, top(&self.memory.bios))
    }
}

/// The highest ratio of the P-cores.
fn top(bios: &Values) -> u8 {
    bios[1].map_or(0, |v| v.to_le_bytes().into_iter().max().unwrap_or(0))
}

/// Beside the voltage offset the mailbox tells the ratio, which has a register of its own. That of the P-cores counts above `top`: there it is
/// the ceiling Pulse lifts, below it may follow the register.
fn equal(i: usize, a: Option<u64>, b: Option<u64>, top: u8) -> bool {
    let told = |v: u64| (v >> 21, if i == VOLTS && v as u8 > top { v as u8 } else { 0 });
    if (VOLTS..CURRENT).contains(&i) { a.map(told) == b.map(told) } else { a == b }
}

/// A busy mailbox says nothing.
fn same(now: &Values, then: &Values, top: u8) -> bool {
    (0..now.len()).all(|i| i >= VOLTS && now[i].is_none() || equal(i, now[i], then[i], top))
}

fn read(registers: &Registers<impl Driver>, lock: fn() -> Option<MailboxLock>, skip: &[usize]) -> Values {
    let lock = lock();
    std::array::from_fn(|i| {
        if skip.contains(&i) {
            return None;
        }
        if i < VOLTS {
            // A processor without E-cores answers with nothing or zero.
            return registers.msr(KINDS[i] as u32).filter(|&value| value != 0);
        }
        lock.as_ref()?;
        let answer = if i < CURRENT { registers.oc_mailbox(Get::VoltageOffset, DOMAINS[i - VOLTS]) } else { registers.oc_mailbox(Get::IccMax, registers.core_regulator()?) };
        answer.map(u64::from)
    })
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
        fake.written.borrow().iter().copied().filter(|w| w.0 != 0x150 || [0x11, 0x17].contains(&(w.1 >> 32 & 0xFF))).collect()
    }

    fn fake(power: u64, efficient: u64) -> Fake {
        Fake { fixed: vec![(PLATFORM, 0x0008_0838_F181_2200), (UNITS, 0xA0E03)], first: vec![(0x610, power), (0x1AD, P), (0x650, efficient), (0x620, 0x0830)], ..Default::default() }
    }

    fn engine(fake: &Fake) -> Engine<&Fake> {
        Engine::new(processor(fake), lock, Memory::default(), 7, &[]).unwrap()
    }

    #[test]
    fn limits_go_down_and_back() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        assert_eq!((cpu.bios(), cpu.open_to()), ([Some(250), Some(250), Some(54), Some(43), Some(48), Some(308)], [true, true, true]));
        let kept = std::cell::RefCell::new(vec![]);
        let keep = |memory: &Memory| { kept.borrow_mut().push((memory.clone(), changes(&fake).len())); Ok(()) };
        cpu.apply(&Settings { long: 125, short: 180, performance: 50, efficient: 0, ..Default::default() }, keep).unwrap();
        assert_eq!(changes(&fake), [(0x610, 0x0042_85A0_00DF_83E8), (0x1AD, 0x3232_3232_3232_3232)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // It was stored before the first write.
        assert_eq!((kept.borrow().len(), kept.borrow()[0].1), (1, 0));
        // The same again writes nothing.
        cpu.apply(&Settings { long: 125, short: 180, performance: 50, efficient: 0, ..Default::default() }, keep).unwrap();
        assert_eq!(changes(&fake).len(), 2);
        cpu.apply(&Settings::default(), keep).unwrap();
        assert!(cpu.is_reset() && changes(&fake)[2..] == [(0x610, POWER), (0x1AD, P)]);
    }

    #[test]
    fn above_the_bios_and_too_low() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        let more = Settings { long: 300, short: 400, performance: 56, efficient: 200, ring: 50, current: 400, ..Default::default() };
        assert!(cpu.risky(&more) && !cpu.risky(&Settings { long: 250, ring: 45, ..Default::default() }));
        cpu.apply(&more, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake), [(0x150, 0x8000_0011_F340_0038), (0x610, 0x0042_8C80_00DF_8960), (0x1AD, 0x3838_3838_3838_3838), (0x650, 0x4141_4141_4141_4141), (0x620, 0x0832), (0x150, 0x8000_0317 << 32 | 1600)]);
        // The clocks fall before the voltage does and rise after it.
        let order = |fake: &Fake, from: usize| changes(fake)[from..].iter().map(|w| w.0).collect::<Vec<_>>();
        cpu.apply(&Settings { performance: 45, offset: Some(-200), ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(order(&fake, 6), [0x610, 0x1AD, 0x650, 0x620, 0x150, 0x150]);
        cpu.restore();
        assert!(cpu.is_reset() && order(&fake, 12) == [0x150, 0x1AD]);
        fake.written.borrow_mut().clear();
        // Every number of busy cores keeps its distance.
        cpu.memory.bios[1] = Some(0x0034_3435_3536_3636);
        assert_eq!(cpu.wanted(&Settings { performance: 55, ..Default::default() })[1], Some(0x0035_3536_3637_3737));
        assert_eq!(cpu.wanted(&Settings { performance: 53, ..Default::default() })[1], Some(0x0034_3435_3535_3535));
        cpu.memory.bios[1] = Some(P);
        // The long limit is never above the short one, nothing gets lower than what still works.
        cpu.apply(&Settings { long: 200, short: 100, performance: 1, efficient: -5, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake), [(0x610, 0x0042_8320_00DF_8320), (0x1AD, 0x1010_1010_1010_1010), (0x650, 0x1010_1010_1010_1010)]);
    }

    #[test]
    fn above_the_factory_the_ceiling_goes_up_too() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        let cores = |data: u32| (0x150, 0x8000_0011 << 32 | data as u64);
        let faster = Settings { performance: 55, ..Default::default() };
        cpu.apply(&faster, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake), [cores(0xF340_0037), (0x1AD, 0x3737_3737_3737_3737)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // Killed and started again it knows the ceiling of the BIOS.
        assert_eq!(Engine::new(processor(&fake), lock, cpu.memory.clone(), 7, &[]).unwrap().memory.bios, cpu.memory.bios);
        // The clock falls first.
        cpu.restore();
        assert_eq!(changes(&fake)[2..], [(0x1AD, P), cores(0xF340_0000)]);
        assert!(cpu.is_reset());
        // The voltage goes with it in one write.
        cpu.apply(&Settings { offset: Some(-50), ..faster }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake)[4..], [cores((-51 << 21) as u32 | 55), (0x1AD, 0x3737_3737_3737_3737)]);
        cpu.restore();
        // Not above the BIOS: the ceiling is left alone. So is a higher one of the BIOS, and one beside a fixed voltage.
        cpu.apply(&Settings { performance: 50, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake)[8..], [(0x1AD, 0x3232_3232_3232_3232)]);
        for own in [0xF340_0000 | 60, 0xF340_0000 | 1 << 20] {
            cpu.memory.bios[VOLTS] = Some(own);
            assert_eq!(cpu.wanted(&faster)[VOLTS], Some(own));
        }
        // An answer that follows the ratio downwards is no change, and that of the ring never is.
        let told = |ratio: u64| Some(0xF340_0000 | ratio);
        assert!(equal(VOLTS, told(40), told(54), 54) && !equal(VOLTS, told(55), told(0), 54) && !equal(VOLTS, told(55), told(56), 54));
        assert!(equal(VOLTS + 1, told(55), told(48), 54));
    }

    #[test]
    fn a_refused_ceiling_takes_the_ratio_back() {
        let fake = Fake { locked_volts: true, ..fake(POWER, E) };
        let mut cpu = engine(&fake);
        let refused = cpu.apply(&Settings { performance: 55, ..Default::default() }, |_| Ok(())).unwrap_err();
        assert!(refused.contains("не принял частоту P-ядер выше заводской:"), "{refused}");
        assert!(cpu.is_reset() && processor(&fake).msr(0x1AD) == Some(P));
    }

    #[test]
    fn no_higher_ratio_on_a_locked_board() {
        assert!(locked("ASUS TUF GAMING B760M-PLUS WIFI D4") && locked("MSI PRO H610M-E") && !locked("MSI MEG Z790 ACE (MS-7D86)") && !locked(""));
        assert!(locked("Gigabyte B460M DS3H") && locked("ASRock H310CM-DVS") && !locked("ASUS ROG STRIX Z490-E GAMING") && !locked("LENOVO LNVNB161216") && locked("MSI PRO B860M-A WIFI"));
        let board = fake(POWER, E);
        let mut cpu = engine(&board);
        assert!(cpu.faster);
        cpu.faster = false;
        let asked = Settings { long: 300, short: 300, performance: 56, efficient: 40, ring: 50, ..Default::default() };
        assert_eq!(cpu.possible(&asked), Settings { performance: 0, ring: 0, ..asked });
        cpu.apply(&asked, |_| Ok(())).unwrap();
        // The power still goes up and the other ratio down.
        assert_eq!(changes(&board), [(0x650, 0x2828_2828_2828_2828), (0x610, 0x0042_8960_00DF_8960)]);
        // The processor itself says no.
        let mut fixed = fake(POWER, E);
        fixed.capabilities = Some(0x655);
        assert!(!engine(&fixed).faster && engine(&fixed).offsets()[0].is_some());
    }

    #[test]
    fn an_older_processor_is_asked_less() {
        // Four cores of a laptop, 45 and 70 W. The fake would also answer what such a processor does not have.
        const POWER: u64 = 0x0042_8230_00DD_8168;
        let fake = Fake { fixed: vec![(PLATFORM, 0x0008_0838_F101_1900), (UNITS, 0xA0E03)], first: vec![(0x610, POWER), (0x1AD, 0x2A2A_2C2D), (0x650, E), (0x620, 0x082A)], ..Default::default() };
        let mut cpu = Engine::new(processor(&fake), lock, Memory::default(), 7, OLDER).unwrap();
        assert_eq!((cpu.bios(), cpu.open_to()), ([Some(45), Some(70), Some(45), None, Some(42), None], [true, true, false]));
        assert_eq!(cpu.offsets(), [Some([-100, -500, 100]), Some([-100, -500, 100]), None]);
        let all = Settings { long: 35, short: 0, performance: 40, efficient: 30, ring: 38, current: 200, offset: Some(-120), cache: Some(-120), l2: Some(-120) };
        cpu.apply(&all, |_| Ok(())).unwrap();
        let set = |domain: u64| (0x150, (0x8000_0011 | domain << 8) << 32 | (-123 << 21) as u32 as u64);
        assert_eq!(changes(&fake), [(0x610, 0x0042_8230_00DD_8118), (0x1AD, 0x2828_2828), (0x620, 0x0826), set(0), set(2)]);
        assert!(cpu.holds() && !cpu.is_reset());
        cpu.restore();
        assert!(cpu.is_reset());
        // Neither the L2 cache nor the current limit was even asked about.
        assert!(fake.written.borrow().iter().all(|w| w.0 != 0x150 || w.1 >> 40 & 0xFF != 5 && [0x01, 0x10, 0x11].contains(&(w.1 >> 32 & 0xFF))));
        // A file that knows more than the processor changes nothing.
        let file = Memory { boot: 7, bios: [Some(E); 8], sent: [None; 8] };
        let known = Engine::new(processor(&fake), lock, file, 7, OLDER).unwrap().memory.bios.map(|value| value.is_some());
        assert_eq!(known, [true, true, false, true, true, true, false, false]);
    }

    #[test]
    fn a_thin_laptop_goes_below_35_watts() {
        // The BIOS gives 15 and 44 W.
        let thin = |info: u64| Fake { fixed: vec![(PLATFORM, 1 << 28), (UNITS, 3), (0x614, info)], first: vec![(0x610, 0x0042_8160_00DD_8078), (0x1AD, 0x2222_2222)], ..Default::default() };
        // The processor does not tell what it is built for, so 35 W stay the lowest: less is not possible, and it does not become more.
        let silent = thin(0);
        let mut cpu = Engine::new(processor(&silent), lock, Memory::default(), 7, OLDER).unwrap();
        assert_eq!(cpu.least(), [35, 16, 100]);
        cpu.apply(&Settings { long: 10, ..Default::default() }, |_| Ok(())).unwrap();
        assert!(changes(&silent).is_empty());
        cpu.apply(&Settings { long: 40, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&silent), [(0x610, 0x0042_8160_00DD_8140)]);
        // Built for 15 W it goes down to half of that, 7.5 W, in whole watts 8.
        let told = thin(15 * 8);
        let mut cpu = Engine::new(processor(&told), lock, Memory::default(), 7, OLDER).unwrap();
        assert_eq!(cpu.least()[0], 8);
        cpu.apply(&Settings { long: 10, ..Default::default() }, |_| Ok(())).unwrap();
        cpu.apply(&Settings { long: 3, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&told), [(0x610, 0x0042_8160_00DD_8050), (0x610, 0x0042_8160_00DD_8040)]);
        // A desktop built for 125 W keeps its 35.
        // A desktop built for 125 W keeps its 35, and so does a number that cannot be true.
        assert_eq!([125 * 8, 30].map(|info| processor(&thin(info)).least_power()), [35 * 8; 2]);
    }

    #[test]
    fn core_ultra_gets_no_voltage_and_no_current() {
        let ultra = fake(POWER, E);
        let mut cpu = Engine::new(processor(&ultra), lock, Memory::default(), 7, ULTRA).unwrap();
        assert!(cpu.unknown_voltage() && !engine(&fake(POWER, E)).unknown_voltage());
        assert_eq!((cpu.offsets(), cpu.open_to(), cpu.bios()), ([None; 3], [true, true, false], [Some(250), Some(250), Some(54), Some(43), Some(48), None]));
        let all = Settings { long: 125, short: 0, performance: 0, efficient: 40, ring: 0, current: 200, offset: Some(-50), cache: Some(-50), l2: Some(-50) };
        cpu.apply(&all, |_| Ok(())).unwrap();
        assert_eq!(changes(&ultra), [(0x610, 0x0042_87D0_00DF_83E8), (0x650, 0x2828_2828_2828_2828)]);
        assert!(cpu.holds() && !cpu.risky(&all));
        // The mailbox was only asked whether higher ratios are possible.
        assert!(ultra.written.borrow().iter().all(|w| w.0 != 0x150 || w.1 >> 32 == 0x8000_0001));
    }

    #[test]
    fn the_voltage_goes_down_for_cores_and_caches() {
        let fake = fake(POWER, E); // the BIOS: 102/1024 V less, -99.6 mV
        let mut cpu = engine(&fake);
        assert_eq!(cpu.offsets(), [Some([-100, -500, 100]); 3]);
        let less = |mv| Settings { offset: Some(mv), cache: Some(mv), ..Default::default() };
        assert!(cpu.risky(&Settings { l2: Some(-120), ..less(0) }));
        assert!(cpu.risky(&less(-120)) && !cpu.risky(&less(-100)) && !cpu.risky(&less(-50)) && !cpu.risky(&Settings::default()));
        cpu.apply(&less(-120), |_| Ok(())).unwrap();
        let set = |domain: u64, offset: i32| (0x150, (0x8000_0011 | domain << 8) << 32 | (offset << 21) as u32 as u64);
        assert_eq!(changes(&fake), [set(0, -123), set(2, -123)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // Too deep and too high.
        cpu.apply(&less(-900), |_| Ok(())).unwrap();
        cpu.apply(&less(300), |_| Ok(())).unwrap();
        cpu.restore();
        assert_eq!(changes(&fake)[2..], [set(0, -512), set(2, -512), set(0, 102), set(2, 102), set(0, -102), set(2, -102)]);
        assert!(cpu.is_reset());
        // Each of them alone.
        cpu.apply(&Settings { l2: Some(-50), ..Default::default() }, |_| Ok(())).unwrap();
        cpu.apply(&Settings { cache: Some(-50), ..Default::default() }, |_| Ok(())).unwrap();
        cpu.restore();
        assert_eq!(changes(&fake)[8..], [set(5, -51), set(2, -51), set(5, -102), set(2, -102)]);
        // The mailbox is held by another program: nothing is known, nothing is given up.
        cpu.lock = || None;
        assert!(cpu.holds());
        let mut shut = Engine::new(processor(&fake), || None, Memory::default(), 7, &[]).unwrap();
        assert_eq!(shut.offsets(), [None; 3]);
        shut.apply(&less(-120), |_| Ok(())).unwrap();
        assert_eq!(changes(&fake).len(), 12);
    }

    #[test]
    fn ring_and_current_go_down_and_back() {
        let fake = fake(POWER, E);
        let mut cpu = engine(&fake);
        let current = |amperes: u64| (0x150, 0x8000_0317 << 32 | amperes * 4);
        cpu.apply(&Settings { ring: 45, current: 250, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake), [(0x620, 0x082D), current(250)]);
        assert!(cpu.holds() && !cpu.is_reset());
        // Too low, then far too high.
        cpu.apply(&Settings { ring: 3, current: 5, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake)[2..], [(0x620, 0x0810), current(100)]);
        cpu.apply(&Settings { ring: 60, current: 900, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&fake)[4..], [(0x620, 0x083C), current(511)]);
        cpu.restore();
        assert!(cpu.is_reset());
        // The one that is refused is named.
        let deaf = Fake { fixed: vec![(PLATFORM, 1 << 28), (UNITS, 3), (0x620, 0x0830)], first: vec![(0x610, POWER), (0x1AD, P)], ..Default::default() };
        let (rest, refused) = engine(&deaf).apply(&Settings { ring: 45, current: 250, ..Default::default() }, |_| Ok(())).unwrap().unwrap();
        assert!(refused.contains("не принял частоту Ring:") && refused.contains("только это: лимит тока.") && rest == Settings { current: 250, ..Default::default() });
        assert_eq!(changes(&deaf).last(), Some(&current(250)));
    }

    #[test]
    fn a_locked_laptop_keeps_its_power() {
        const POWER: u64 = 0x0042_8640_00DD_8640; // 200 W
        let laptop = |fixed: Vec<(u32, u64)>| Fake { fixed: [vec![(PLATFORM, 1 << 28), (UNITS, 3)], fixed].concat(), first: vec![(0x610, POWER), (0x1AD, 0x2A2A_2B2D), (0x620, 0x0828)], locked_volts: true, ..Default::default() };
        fn new(fake: &Fake) -> Engine<&Fake> {
            Engine::new(processor(fake), lock, Memory::default(), 7, OLDER).unwrap()
        }
        let asked = Settings { long: 190, short: 190, performance: 40, offset: Some(-150), cache: Some(-150), ..Default::default() };
        let power = Settings { long: 190, short: 190, ..Default::default() };
        let kept = std::cell::RefCell::new(Memory::default());
        // Neither the ratios nor the voltages. Or the ratios are taken: they go back as well, one may only hold with the other.
        let laptops = [(laptop(vec![(0x1AD, 0x2A2A_2B2D)]), "не принял частоту ядер, напряжение ядер, напряжение кэша L3:"), (laptop(vec![]), "не принял напряжение ядер, напряжение кэша L3:")];
        for (fake, name) in &laptops {
            let mut cpu = new(fake);
            let (rest, refused) = cpu.apply(&asked, |memory| { *kept.borrow_mut() = memory.clone(); Ok(()) }).unwrap().unwrap();
            assert!(rest == power && refused.contains(name) && refused.contains("только это: мощность."), "{refused}");
            assert!(cpu.holds() && !cpu.is_reset() && *kept.borrow() == cpu.memory);
            assert_eq!((processor(fake).msr(0x610), processor(fake).msr(0x1AD)), (Some(0x0042_85F0_00DD_85F0), Some(0x2A2A_2B2D)));
            assert_eq!(cpu.apply(&rest, |_| Ok(())), Ok(None));
            cpu.restore();
            assert!(cpu.is_reset());
        }
        // The power is refused: an undervolt that was meant for less power does not stay either.
        let fake = Fake { locked_volts: false, ..laptop(vec![(0x610, POWER)]) };
        let mut cpu = new(&fake);
        assert!(cpu.apply(&asked, |_| Ok(())).unwrap_err().contains("не принял мощность:") && cpu.is_reset());
    }

    #[test]
    fn started_again_it_knows_the_bios() {
        let fake = fake(POWER, E);
        let mut first = engine(&fake);
        first.apply(&Settings { long: 125, ..Default::default() }, |_| Ok(())).unwrap();
        let memory: Memory = serde_json::from_str(&serde_json::to_string(&first.memory).unwrap()).unwrap();
        // Killed and started again.
        let again = Engine::new(processor(&fake), lock, memory.clone(), 7, &[]).unwrap();
        assert_eq!(again.bios()[0], Some(250));
        // After a restart of Windows the registers are those of the BIOS, whatever the file says.
        assert_eq!(Engine::new(processor(&fake), lock, memory.clone(), 8, &[]).unwrap().bios()[0], Some(125));
        // Another program has written since.
        fake.written.borrow_mut().push((0x610, POWER - 8));
        assert!(!first.holds() && !first.is_reset());
        assert_eq!(Engine::new(processor(&fake), lock, memory, 7, &[]).unwrap().bios()[0], Some(249));
    }

    #[test]
    fn locked_and_unlimited() {
        // Locked by the BIOS: the power stays, the ratios can go down.
        let locked = fake(POWER | 1 << 63, E);
        let mut cpu = engine(&locked);
        cpu.apply(&Settings { long: 100, short: 100, performance: 40, efficient: 0, ..Default::default() }, |_| Ok(())).unwrap();
        assert!(cpu.open_to() == [false, true, true] && changes(&locked) == [(0x1AD, 0x2828_2828_2828_2828)]);
        // Both limits switched off, no E-cores.
        let free = fake(0x0042_7FFF_00DF_7FFF, 0);
        let mut cpu = engine(&free);
        assert_eq!(cpu.bios(), [None, None, Some(54), None, Some(48), Some(308)]);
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
        assert!(Engine::new(processor(&Fake { fixed: vec![(UNITS, 0)], first: vec![(0x610, POWER)], ..Default::default() }), lock, Memory::default(), 7, &[]).is_err());
        assert!(Engine::new(processor(&Fake::default()), lock, Memory::default(), 7, &[]).is_err());
    }
}
