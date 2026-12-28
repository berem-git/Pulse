//! «Процессор» of a Ryzen: power, current and temperature limits and the Curve Optimizer of all cores. The limits are read from the table of
//! the SMU; where they are in it is written down in RyzenAdj, ryzen_monitor and LibreHardwareMonitor. The commands and the bounds are in
//! pawnio.rs. Nothing here was tried on a real processor.
use crate::pawnio::{Driver, Family, MailboxLock, Module, Ryzen, Smu};
use crate::shared::Res;
use serde::{Deserialize, Serialize};
use std::arch::x86_64::__cpuid;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::core::w;

const KINDS: [Ryzen; 7] = [Ryzen::Stapm, Ryzen::Fast, Ryzen::Slow, Ryzen::Tdc, Ryzen::Edc, Ryzen::Heat, Ryzen::Curve];
const CURVE: usize = 6;
/// The table counts in watts and amperes, the SMU takes thousandths of them.
const SCALE: [i32; 7] = [1000, 1000, 1000, 1000, 1000, 1, 1];
const NAMES: [&str; 7] = ["лимит STAPM", "мощность PPT", "медленный лимит мощности", "ток TDC", "ток EDC", "лимит температуры", "Curve Optimizer"];

/// Watts, amperes and °C, 0: as the BIOS set it. The curve in its own counts, None: as the BIOS set it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub stapm: i32,
    pub fast: i32,
    pub slow: i32,
    pub tdc: i32,
    pub edc: i32,
    pub heat: i32,
    pub curve: Option<i32>,
}

impl Settings {
    fn asked(&self) -> [Option<i32>; 7] {
        let [stapm, fast, slow, tdc, edc, heat] = [self.stapm, self.fast, self.slow, self.tdc, self.edc, self.heat].map(|limit| (limit != 0).then_some(limit));
        [stapm, fast, slow, tdc, edc, heat, self.curve]
    }
}

/// In the order of KINDS and in what the SMU takes. None: this processor has no such limit, or it could not be read.
type Values = [Option<i32>; 7];

/// Kept in a file: started again without a restart of Windows, Pulse finds its own numbers in the processor and not those of the BIOS.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub boot: u32,
    pub bios: Values,
    pub sent: Values,
}

/// Where the table keeps the limits, counted in its numbers and in the order of KINDS. None: nobody has described this version, or this
/// limit in it. A place that is wrong would give a wrong value of the BIOS: add a version only with its source.
fn layout(version: u32) -> Option<[Option<usize>; 6]> {
    let at = |places: [i32; 6]| Some(places.map(|place| usize::try_from(place).ok()));
    match version {
        // Ryzen 3000 and 5000 of the desktop (ryzen_monitor).
        0x24_0803 | 0x24_0903 | 0x38_0804 | 0x38_0805 | 0x38_0904 | 0x38_0905 => at([-1, 0, -1, 2, 8, 4]),
        // Mobile Ryzen 2000 and 3000 (RyzenAdj, as all the laptops below).
        0x1E_0001..=0x1E_0005 | 0x1E_000A | 0x1E_0101 => at([0, 2, 4, 6, 10, 22]),
        // Ryzen 4000 to 8000 of laptops and the desktop ones with graphics.
        0x37_0000..=0x37_0005 | 0x40_0001..=0x40_0005 | 0x45_0004 | 0x45_0005 | 0x4C_0006..=0x4C_0009 => at([0, 2, 4, 8, 12, 16]),
        // Ryzen AI 300: where the peak current is, nobody knows.
        0x5D_0008 | 0x5D_0009 | 0x5D_000B | 0x65_0005 => at([0, 2, 4, 12, -1, 16]),
        0x64_020C => at([0, 2, 4, -1, -1, 22]),
        // Ryzen 7000 (RyzenAdj; LibreHardwareMonitor reads the values beside these limits) and 9000 (LibreHardwareMonitor).
        0x54_0004 | 0x54_0104 | 0x54_0208 => at([0, 2, 4, 8, -1, 10]),
        0x62_0205 | 0x62_1202 => at([0, 2, 4, 8, 63, 10]),
        _ => None,
    }
}

/// Whole watts, amperes, °C or counts.
fn whole(i: usize, value: i32) -> i32 {
    (value as f64 / SCALE[i] as f64).round() as i32
}

/// The table counts in floating point: a twentieth of a watt or an ampere is the same number.
fn near(i: usize, a: i32, b: i32) -> bool {
    (a - b).abs() <= SCALE[i] / 20
}

pub struct Engine<D = Module> {
    smu: Smu<D>,
    pub family: Family,
    cores: u32,
    lock: fn() -> Option<MailboxLock>,
    places: [Option<usize>; 6],
    pub memory: Memory,
}

pub fn amd() -> bool {
    let vendor = __cpuid(0);
    [vendor.ebx, vendor.edx, vendor.ecx].map(u32::to_le_bytes).concat() == b"AuthenticAMD"
}

/// The tools share the PCI bus, over which the SMU is spoken to, by this lock.
fn bus() -> Option<MailboxLock> {
    MailboxLock::named(w!(r"Global\Access_PCI"), w!("D:(A;;GA;;;WD)"))
}

pub fn open(memory: Memory, boot: u32) -> Res<Engine> {
    let mut power = SYSTEM_POWER_STATUS::default();
    // 128: no battery, 255: not known.
    let battery = unsafe { GetSystemPowerStatus(&mut power) }.is_ok() && power.BatteryFlag & 128 == 0 && power.BatteryFlag != 255;
    let family = Family::of(__cpuid(1).eax, __cpuid(0x8000_0001).ebx >> 28, battery)
        .ok_or("Настройка есть для настольных Ryzen 3000, 5000, 7000 и 9000 и для ноутбуков от Ryzen 2000 до Ryzen AI 300. Этот процессор Pulse настраивать не умеет.")?;
    // The threads of the processor by those of one core.
    let cores = ((__cpuid(0x8000_0008).ecx & 0xFF) + 1) / ((__cpuid(0x8000_001E).ebx >> 8 & 0xFF) + 1);
    Engine::new(Smu::load(), family, cores, bus, memory, boot)
}

impl<D: Driver> Engine<D> {
    fn new(smu: Smu<D>, family: Family, cores: u32, lock: fn() -> Option<MailboxLock>, old: Memory, boot: u32) -> Res<Self> {
        let version = lock().and_then(|_held| smu.table_version()).ok_or("Процессор не отвечает: нужен драйвер PawnIO и права администратора.")?;
        let places = layout(version).ok_or_else(|| format!("Pulse не знает, где этот процессор хранит свои лимиты (таблица версии {version:X}, она зависит от BIOS), и менять их не будет."))?;
        let mut engine = Self { smu, family, cores, lock, places, memory: Memory::default() };
        let now = engine.read();
        if now.iter().all(Option::is_none) {
            return Err("Процессор не отдал свои лимиты: возможно, с ним сейчас говорит другая программа.".into());
        }
        let bios = std::array::from_fn(|i| if old.boot == boot && old.sent[i].zip(now[i]).is_some_and(|(sent, now)| near(i, sent, now)) { old.bios[i] } else { now[i] });
        engine.memory = Memory { boot, bios, sent: now };
        Ok(engine)
    }

    /// The same for all cores. None: the BIOS gave each core its own, a core did not answer, or this processor is not asked.
    fn curve(&self) -> Option<i32> {
        // shortcut: the cores are taken to fill each die from its first place, as on every Ryzen of these families; read the map of the cores when one does not.
        let dies = if self.cores > 8 { 2 } else { 1 };
        let mut margins = (0..dies).flat_map(|die| (0..self.cores / dies).map(move |core| die * 8 + core)).map(|core| self.smu.margin(&self.family, core));
        // More than the SMU takes is no answer to this question.
        let first = margins.next()?.filter(|margin| (-60..=60).contains(margin))?;
        margins.all(|margin| margin == Some(first)).then_some(first)
    }

    fn read(&self) -> Values {
        let Some(_held) = (self.lock)() else { return [None; 7] };
        let table = self.smu.table();
        let mut now: Values = std::array::from_fn(|i| {
            let number = *table.as_ref()?.get((*self.places.get(i)?)?)?;
            // Nothing like a limit: an empty place, or a table that is not the one described.
            let sane = match KINDS[i] {
                Ryzen::Heat => 40.0..=125.0,
                Ryzen::Tdc | Ryzen::Edc => 5.0..=2000.0,
                _ => 2.0..=5000.0,
            };
            (self.family.has(KINDS[i]) && sane.contains(&number)).then(|| (number * SCALE[i] as f32).round() as i32)
        });
        now[CURVE] = self.curve();
        now
    }

    /// Of the BIOS, the lowest and the highest that can be chosen, in whole watts, amperes, °C and counts. None: this cannot be set here.
    pub fn rows(&self) -> [Option<[i32; 3]>; 7] {
        std::array::from_fn(|i| {
            let (own, range) = (whole(i, self.memory.bios[i]?), self.family.range(KINDS[i], self.memory.bios[i]?));
            Some([own, (range.start() + SCALE[i] - 1).div_euclid(SCALE[i]).min(own), range.end().div_euclid(SCALE[i]).max(own)])
        })
    }

    fn wanted(&self, settings: &Settings) -> Values {
        let mut want = self.memory.bios;
        for (i, asked) in settings.asked().into_iter().enumerate() {
            if let Some((asked, bios)) = asked.zip(want[i]) && asked != whole(i, bios) {
                let range = self.family.range(KINDS[i], bios);
                // Nothing in the range: only what the BIOS set.
                if range.start() <= range.end() {
                    want[i] = Some(asked.saturating_mul(SCALE[i]).clamp(*range.start(), *range.end()));
                }
            }
        }
        want
    }

    /// Less voltage or more power than the BIOS gave: the PC may freeze at any time, not only in the first minute.
    pub fn risky(&self, settings: &Settings) -> bool {
        let want = self.wanted(settings);
        (0..want.len()).any(|i| want[i].zip(self.memory.bios[i]).is_some_and(|(want, bios)| if i == CURVE { want < bios } else { want > bios }))
    }

    /// What is asked for and is not there. What cannot be read counts as not there.
    fn differ(&self, want: &Values, now: &Values) -> Vec<usize> {
        (0..want.len()).filter(|&i| want[i].is_some_and(|want| now[i].is_none_or(|now| !near(i, want, now)))).collect()
    }

    /// Writes what differs from `now`. Returns what the processor did not take.
    fn settle(&self, want: &Values, now: Values) -> Vec<usize> {
        let left = self.differ(want, &now);
        if left.is_empty() {
            return left;
        }
        if let Some(_held) = (self.lock)() {
            for &i in &left {
                if let Some((value, bios)) = want[i].zip(self.memory.bios[i]) {
                    self.smu.set(&self.family, KINDS[i], value, bios);
                }
            }
        }
        self.differ(want, &self.read())
    }

    /// `keep` stores the memory before anything is written.
    pub fn apply(&mut self, settings: &Settings, keep: impl Fn(&Memory) -> Res<()>) -> Res<()> {
        let (want, now) = (self.wanted(settings), self.read());
        if self.differ(&want, &now).is_empty() {
            self.memory.sent = want;
            return keep(&self.memory);
        }
        let memory = Memory { sent: want, ..self.memory.clone() };
        keep(&memory)?;
        self.memory = memory;
        let left = self.settle(&want, now);
        if left.is_empty() {
            return Ok(());
        }
        self.restore();
        let _ = keep(&self.memory);
        let names: Vec<_> = left.iter().map(|&i| NAMES[i]).collect();
        Err(format!("Процессор не принял {}: возможно, BIOS это закрывает, значение ему не подходит или с ним говорит другая программа. Действуют настройки BIOS.", names.join(", ")))
    }

    /// What the BIOS set.
    pub fn restore(&mut self) {
        self.settle(&self.memory.bios, self.read());
        self.memory.sent = self.memory.bios;
    }

    /// On leaving: what the BIOS set, for every setting the processor still holds as Pulse sent it. What somebody else has changed since
    /// stays: the firmware of a laptop moves its limits by itself, and its newest number is the right one.
    pub fn release(&mut self) {
        let now = self.read();
        let ours: Values = std::array::from_fn(|i| self.memory.sent[i].zip(now[i]).filter(|&(sent, now)| near(i, sent, now)).and(self.memory.bios[i]));
        self.settle(&ours, now);
        self.memory.sent = self.memory.bios;
    }

    /// What cannot be read now says nothing.
    fn same(&self, then: &Values) -> bool {
        let now = self.read();
        (0..now.len()).all(|i| now[i].zip(then[i]).is_none_or(|(now, then)| near(i, now, then)))
    }

    /// The processor still holds what was sent.
    pub fn holds(&self) -> bool {
        self.same(&self.memory.sent)
    }

    /// After waking the BIOS has set its own numbers again. Anything else was written by another program.
    pub fn is_reset(&self) -> bool {
        self.same(&self.memory.bios)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio::tests::{Does, Soc, smu};
    use windows::core::PCWSTR;

    /// Never the real one.
    fn lock() -> Option<MailboxLock> {
        MailboxLock::named(w!(r"Local\PulseTest-ryzen"), PCWSTR::null())
    }

    /// Without the questions for the curve.
    fn changes(soc: &Soc) -> Vec<(u8, u32)> {
        soc.sent.borrow().iter().copied().filter(|sent| ![0x48, 0xD5].contains(&sent.0)).collect()
    }

    fn table(numbers: &[(usize, f32)]) -> std::cell::RefCell<Vec<f32>> {
        let mut table = vec![0.0; 128];
        numbers.iter().for_each(|&(place, number)| table[place] = number);
        table.into()
    }

    /// A Ryzen 7 5800X3D: the numbers of the commands as in the notes of ryzen_smu and the script Ryzen-5800x3d-linux-undervolting.
    fn desktop() -> Soc {
        Soc { version: 0x38_0805, mailbox: [0x3B1_0530, 0x3B1_057C, 0x3B1_09C4], table: table(&[(0, 142.0), (1, 60.2), (2, 95.0), (3, 33.1), (4, 90.0), (5, 55.5), (8, 140.0), (9, 80.0)]), margins: vec![0; 8].into(),
            commands: vec![(false, 0x53, Does::Limit(0, 1000.0)), (false, 0x54, Does::Limit(2, 1000.0)), (false, 0x55, Does::Limit(8, 1000.0)), (false, 0x56, Does::Limit(4, 1.0)), (true, 0x36, Does::SetCurve), (true, 0x48, Does::AskCurve)],
            ..Default::default() }
    }

    /// A Ryzen 7 7840HS: the numbers as in RyzenAdj.
    fn laptop() -> Soc {
        Soc { version: 0x4C_0007, mailbox: [0x3B1_0528, 0x3B1_0578, 0x3B1_0998], table: table(&[(0, 35.0), (1, 20.5), (2, 54.0), (4, 45.0), (8, 70.0), (12, 110.0), (16, 100.0), (17, 61.0)]),
            commands: vec![(true, 0x14, Does::Limit(0, 1000.0)), (true, 0x15, Does::Limit(2, 1000.0)), (true, 0x16, Does::Limit(4, 1000.0)), (true, 0x1A, Does::Limit(8, 1000.0)), (true, 0x1C, Does::Limit(12, 1000.0)), (true, 0x19, Does::Limit(16, 1.0))],
            ..Default::default() }
    }

    fn engine(soc: &Soc, id: u32, cores: u32) -> Engine<&Soc> {
        Engine::new(smu(soc), Family::of(id, 0, false).unwrap(), cores, lock, Memory::default(), 7).unwrap()
    }

    const X3D: u32 = 0xA2_0F12;
    const HS: u32 = 0xA7_0F41;

    #[test]
    fn limits_of_a_desktop_go_down_and_back() {
        let soc = desktop();
        let mut cpu = engine(&soc, X3D, 8);
        // Of the BIOS, the lowest, the highest: no STAPM and no slow limit here, the power may rise, the current and the heat may not.
        assert_eq!(cpu.rows(), [None, Some([142, 35, 1000]), None, Some([95, 20, 95]), Some([140, 20, 140]), Some([90, 60, 90]), Some([0, -30, 0])]);
        let kept = std::cell::RefCell::new(vec![]);
        let keep = |memory: &Memory| { kept.borrow_mut().push((memory.clone(), changes(&soc).len())); Ok(()) };
        let less = Settings { fast: 100, tdc: 70, heat: 80, ..Default::default() };
        cpu.apply(&less, keep).unwrap();
        assert_eq!(changes(&soc), [(0x53, 100_000), (0x54, 70_000), (0x56, 80)]);
        assert!(cpu.holds() && !cpu.is_reset() && !cpu.risky(&less));
        // It was stored before the first write.
        assert_eq!((kept.borrow().len(), kept.borrow()[0].1, kept.borrow()[0].0.bios[1]), (1, 0, Some(142_000)));
        // The same again writes nothing.
        cpu.apply(&less, keep).unwrap();
        assert_eq!(changes(&soc).len(), 3);
        cpu.apply(&Settings::default(), keep).unwrap();
        assert!(cpu.is_reset() && changes(&soc)[3..] == [(0x53, 142_000), (0x54, 95_000), (0x56, 90)]);
        // Too much, too little, and what may not rise stays as the BIOS set it.
        let wild = Settings { stapm: 50, fast: 2000, slow: 50, tdc: 200, edc: 10, heat: 30, curve: None };
        assert!(cpu.risky(&wild));
        cpu.apply(&wild, keep).unwrap();
        assert_eq!(changes(&soc)[6..], [(0x53, 1_000_000), (0x55, 20_000), (0x56, 60)]);
        cpu.apply(&Settings { fast: 10, tdc: 5, heat: 200, ..Default::default() }, keep).unwrap();
        assert_eq!(changes(&soc)[9..], [(0x53, 35_000), (0x54, 20_000), (0x55, 140_000), (0x56, 90)]);
        cpu.restore();
        assert!(cpu.is_reset() && changes(&soc)[13..] == [(0x53, 142_000), (0x54, 95_000)]);
    }

    #[test]
    fn the_curve_goes_down_for_all_cores_at_once() {
        let soc = desktop();
        let mut cpu = engine(&soc, X3D, 8);
        let curve = |counts| Settings { curve: Some(counts), ..Default::default() };
        assert!(cpu.risky(&curve(-20)) && !cpu.risky(&curve(0)) && !cpu.risky(&curve(15)));
        cpu.apply(&curve(-20), |_| Ok(())).unwrap();
        assert!(changes(&soc) == [(0x36, 0xFFEC)] && *soc.margins.borrow() == [-20; 8] && cpu.holds() && !cpu.is_reset());
        // Deeper than the processor takes, then more voltage than the BIOS gave: that is not allowed.
        cpu.apply(&curve(-45), |_| Ok(())).unwrap();
        cpu.apply(&curve(10), |_| Ok(())).unwrap();
        assert!(changes(&soc)[1..] == [(0x36, 0xFFE2), (0x36, 0)] && cpu.is_reset());
        // Another program raises the power while the curve is down: on leaving the curve goes back, the power is not touched.
        cpu.apply(&Settings { fast: 100, curve: Some(-20), ..Default::default() }, |_| Ok(())).unwrap();
        soc.table.borrow_mut()[0] = 120.0;
        soc.sent.borrow_mut().clear();
        cpu.release();
        assert!(changes(&soc) == [(0x36, 0)] && soc.table.borrow()[0] == 120.0 && *soc.margins.borrow() == [0; 8]);
        // Twelve cores on two dies are asked one by one.
        let two = Soc { margins: vec![-5, -5, -5, -5, -5, -5, 0, 0, -5, -5, -5, -5, -5, -5].into(), ..desktop() };
        assert_eq!(engine(&two, X3D, 12).rows()[CURVE], Some([-5, -30, 0]));
        assert_eq!(two.sent.borrow().iter().map(|sent| sent.1 >> 20).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 0x100, 0x101, 0x102, 0x103, 0x104, 0x105]);
        // The BIOS gave each core its own curve, or a core does not answer: Pulse leaves all of them alone.
        for margins in [vec![-5, -5, -12, -5, -5, -5, -5, -5], vec![-5; 7], vec![99; 8]] {
            let own = Soc { margins: margins.into(), ..desktop() };
            let mut cpu = engine(&own, X3D, 8);
            cpu.apply(&Settings { fast: 120, curve: Some(-20), ..Default::default() }, |_| Ok(())).unwrap();
            assert!(cpu.rows()[CURVE].is_none() && changes(&own) == [(0x53, 120_000)]);
        }
        // A Ryzen 7 7800X3D takes fifty counts, through the mailbox of the module. Where it keeps the peak current is not known: it is not set.
        let new = Soc { version: 0x54_0104, table: table(&[(2, 162.0), (8, 120.0), (10, 89.0), (63, 180.0)]), margins: vec![-10; 8].into(),
            commands: vec![(true, 0x3E, Does::Limit(2, 1000.0)), (true, 0x3C, Does::Limit(8, 1000.0)), (true, 0x3F, Does::Limit(10, 1.0)), (false, 0x07, Does::SetCurve), (false, 0xD5, Does::AskCurve)], ..desktop() };
        let mut cpu = engine(&new, 0xA6_0F12, 8);
        assert_eq!(cpu.rows(), [None, Some([162, 35, 1000]), None, Some([120, 20, 120]), None, Some([89, 60, 89]), Some([-10, -50, 0])]);
        cpu.apply(&Settings { fast: 120, edc: 100, curve: Some(-60), ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&new), [(0x3E, 120_000), (0x07, 0xFFCE)]);
        cpu.restore();
        assert!(changes(&new)[2..] == [(0x3E, 162_000), (0x07, 0xFFF6)] && cpu.is_reset());
    }

    #[test]
    fn a_laptop_gets_at_most_twice_its_power() {
        let soc = laptop();
        let mut cpu = engine(&soc, HS, 8);
        assert_eq!(cpu.rows(), [Some([35, 5, 70]), Some([54, 5, 108]), Some([45, 5, 90]), Some([70, 20, 70]), Some([110, 20, 110]), Some([100, 60, 100]), None]);
        let more = Settings { stapm: 60, fast: 200, slow: 3, tdc: 100, edc: 90, heat: 85, curve: Some(-10) };
        assert!(cpu.risky(&more) && !cpu.risky(&Settings { stapm: 20, slow: 30, ..Default::default() }));
        cpu.apply(&more, |_| Ok(())).unwrap();
        assert_eq!(changes(&soc), [(0x14, 60_000), (0x15, 108_000), (0x16, 5_000), (0x1C, 90_000), (0x19, 85)]);
        assert!(cpu.holds());
        // The laptop itself changes a limit, as on battery: Pulse sees that it no longer holds, and that it is not what the BIOS set.
        soc.table.borrow_mut()[0] = 25.0;
        assert!(!cpu.holds() && !cpu.is_reset());
        cpu.restore();
        assert!(cpu.is_reset() && changes(&soc)[5..] == [(0x14, 35_000), (0x15, 54_000), (0x16, 45_000), (0x1C, 110_000), (0x19, 100)]);
        // On leaving the same: the limit the firmware moved stays, all that is still as Pulse sent it goes back.
        cpu.apply(&more, |_| Ok(())).unwrap();
        soc.table.borrow_mut()[0] = 25.0;
        soc.sent.borrow_mut().clear();
        cpu.release();
        assert!(changes(&soc) == [(0x15, 54_000), (0x16, 45_000), (0x1C, 110_000), (0x19, 100)] && soc.table.borrow()[0] == 25.0);
        // A limit the processor says yes to and does not take is named, and what was taken is given back.
        let deaf = Soc { deaf: vec![0x15], refused: vec![0x19], ..laptop() };
        let refused = engine(&deaf, HS, 8).apply(&Settings { stapm: 30, fast: 40, heat: 80, ..Default::default() }, |_| Ok(())).unwrap_err();
        assert!(refused.contains("не принял мощность PPT, лимит температуры:"), "{refused}");
        assert_eq!(changes(&deaf), [(0x14, 30_000), (0x15, 40_000), (0x19, 80), (0x14, 35_000)]);
        // Not stored, not written.
        let careful = laptop();
        assert!(engine(&careful, HS, 8).apply(&Settings { stapm: 30, ..Default::default() }, |_| Err("полный диск".into())).is_err() && changes(&careful).is_empty());
    }

    #[test]
    fn started_again_it_knows_the_bios() {
        let soc = desktop();
        let mut first = engine(&soc, X3D, 8);
        first.apply(&Settings { fast: 100, curve: Some(-15), ..Default::default() }, |_| Ok(())).unwrap();
        let memory: Memory = serde_json::from_str(&serde_json::to_string(&first.memory).unwrap()).unwrap();
        let again = |memory: &Memory, boot| Engine::new(smu(&soc), Family::of(X3D, 0, false).unwrap(), 8, lock, memory.clone(), boot).unwrap().rows();
        // Killed and started again.
        assert_eq!((again(&memory, 7)[1], again(&memory, 7)[CURVE]), (Some([142, 35, 1000]), Some([0, -30, 0])));
        // After a restart of Windows the processor holds what the BIOS set, whatever the file says.
        assert_eq!((again(&memory, 8)[1], again(&memory, 8)[CURVE]), (Some([100, 35, 1000]), Some([-15, -30, 0])));
        // Another program has written since.
        soc.table.borrow_mut()[0] = 120.0;
        assert!(!first.holds() && !first.is_reset() && again(&memory, 7)[1] == Some([120, 35, 1000]));
    }

    #[test]
    fn what_is_not_known_is_not_touched() {
        // A table nobody described, no driver, a table without a single limit.
        let unknown = |soc: &Soc| Engine::new(smu(soc), Family::of(X3D, 0, false).unwrap(), 8, lock, Memory::default(), 7).err().unwrap();
        assert!(unknown(&Soc { version: 0x38_0806, ..desktop() }).contains("версии 380806"));
        assert!(unknown(&Soc::default()).contains("PawnIO") && unknown(&Soc { table: table(&[(1, 60.0)]), margins: vec![].into(), ..desktop() }).contains("не отдал"));
        assert!(layout(0x54_0204).is_none() && layout(0x4C_0005).is_none() && layout(0x3F_0000).is_none());
        // Numbers that are no limits: an empty place, a heat of 9 °C, a current of 30000 A. Only the power can be set then.
        let odd = Soc { table: table(&[(0, 88.0), (4, 9.0), (8, 30000.0)]), ..desktop() };
        let mut cpu = engine(&odd, X3D, 8);
        assert_eq!(cpu.rows()[..6], [None, Some([88, 35, 1000]), None, None, None, None]);
        cpu.apply(&Settings { fast: 65, tdc: 50, edc: 60, heat: 70, ..Default::default() }, |_| Ok(())).unwrap();
        assert_eq!(changes(&odd), [(0x53, 65_000)]);
        // Another tool holds the bus: nothing is known, nothing is given up, nothing is written.
        cpu.lock = || None;
        assert!(cpu.holds() && cpu.apply(&Settings::default(), |_| Ok(())).is_err() && changes(&odd).len() == 1);
        assert!(Engine::new(smu(&odd), Family::of(X3D, 0, false).unwrap(), 8, || None, Memory::default(), 7).is_err());
    }
}
