//! The Super I/O chips of other boards. Ported from LibreHardwareMonitorLib 0.9.6 (MPL-2.0): LpcIO, Nct677X, IT87XX. The fan registers were
//! compared with Linux (nct6775, nct6683, it87); a chip on which the two disagree is only read. None of this was tried on a real board, so
//! nothing is driven until the owner has tried the headers (`Fans::trial_step`) and switched them on; `Ports::write` is the only place that writes.
//! Of the voltages only Vcore is read, and only where the divider of the board is known or likely, see `vcore`: a wrong voltage is worse than none.
use crate::board::{Bus, DUTY, Held, Pages, TEMPERATURES, Taken, get, possible, put, sensor};
use crate::shared::{Header, Res, Sensor};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Family {
    /// NCT6779D…NCT6799D: most boards of ASUS and ASRock.
    Nuvoton,
    /// NCT668x: MSI and some of ASRock.
    Embedded,
    /// Most boards of Gigabyte.
    Ite,
}
use Family::*;

#[derive(Debug, PartialEq)]
struct Model {
    ids: RangeInclusive<u16>, // registers 0x20 and 0x21
    name: &'static str,
    family: Family,
    temperatures: usize,
    fans: usize,
}

const fn model(first: u16, last: u16, name: &'static str, family: Family, temperatures: usize, fans: usize) -> Model {
    Model { ids: first..=last, name, family, temperatures, fans }
}

const fn ite(id: u16, name: &'static str, temperatures: usize, fans: usize) -> Model {
    model(id, id, name, Ite, temperatures, fans)
}

const COUNT: usize = SOURCES.len();
static MODELS: [Model; 34] = [
    model(0xC560, 0xC56F, "NCT6779D", Nuvoton, COUNT, 5),
    model(0xC803, 0xC803, "NCT6791D", Nuvoton, COUNT, 6),
    model(0xC911, 0xC911, "NCT6792D", Nuvoton, COUNT, 6),
    model(0xC913, 0xC913, "NCT6792D-A", Nuvoton, COUNT, 6),
    model(0xD121, 0xD121, "NCT6793D", Nuvoton, COUNT, 6),
    model(0xD352, 0xD352, "NCT6795D", Nuvoton, COUNT, 6),
    model(0xD423, 0xD423, "NCT6796D", Nuvoton, COUNT, 6),
    model(0xD42A, 0xD42A, "NCT6796D-R", Nuvoton, COUNT, 7),
    model(0xD42B, 0xD42B, "NCT6798D", Nuvoton, COUNT, 7),
    model(0xD451, 0xD451, "NCT6797D", Nuvoton, COUNT, 7),
    model(0xD802, 0xD802, "NCT6799D", Nuvoton, COUNT, 7),
    model(0xD806, 0xD806, "NCT6701D", Nuvoton, COUNT, 7),
    model(0xC732, 0xC732, "NCT6683D", Embedded, 7, 16),
    model(0xD440, 0xD441, "NCT6686D", Embedded, 7, 16),
    model(NCT6687D, NCT6687D, "NCT6687D", Embedded, 7, 16),
    ite(0x8613, "IT8613E", 4, 5),
    ite(0x8620, "IT8620E", 3, 5),
    ite(0x8625, "IT8625E", 3, 6),
    ite(0x8628, "IT8628E", 6, 6),
    ite(0x8631, "IT8631E", 2, 2),
    ite(0x8638, "IT8638E", 2, 2),
    ite(0x8655, "IT8655E", 6, 3),
    ite(0x8665, "IT8665E", 6, 6),
    ite(0x8686, "IT8686E", 6, 6),
    ite(0x8688, "IT8688E", 6, 6),
    ite(0x8689, "IT8689E", 6, 6),
    ite(0x8695, "IT87952E", 3, 3),
    ite(0x8696, "IT8696E", 6, 6),
    ite(0x8721, "IT8721F", 3, 5),
    ite(0x8728, "IT8728F", 3, 5),
    ite(0x8733, "IT8792E", 3, 3),
    ite(0x8771, "IT8771E", 3, 5),
    ite(0x8772, "IT8772E", 3, 5),
    ite(0x8790, "IT8790E", 3, 5),
];
const NCT6687D: u16 = 0xD592;

// Nuvoton: a channel shows the source chosen by the BIOS in the last register. (whole degrees, half, bit of the half, source)
const CHANNELS: [(u16, u16, u8, u16); 11] = [(0x073, 0x074, 7, 0x100), (0x075, 0x076, 7, 0x200), (0x077, 0x078, 7, 0x300), (0x079, 0x07A, 7, 0x800),
    (0x07B, 0x07C, 7, 0x900), (0x07D, 0x07E, 7, 0xA00), (0x4A0, 0x49E, 6, 0xB00), (0x027, 0, 0, 0x621), (0x4A2, 0x4A1, 7, 0xC00),
    (0x150, 0x151, 7, 0x622), (0x670, 0, 0, 0xC26)];
/// The number of a source, its name on the chip and the register that has it in whole degrees when no channel shows it, 0 = none.
const SOURCES: [(u8, &str, u16); 11] = [(16, "CPU (PECI)", 0), (2, "CPUTIN", 0x491), (1, "SYSTIN", 0x490), (3, "AUXTIN0", 0x492), (4, "AUXTIN1", 0x493),
    (5, "AUXTIN2", 0x494), (6, "AUXTIN3", 0x495), (7, "AUXTIN4", 0), (8, "SMBUSMASTER0", 0), (9, "SMBUSMASTER1", 0), (19, "PCH", 0x401)];
const COUNTERS: [u16; 7] = [0x4B0, 0x4B2, 0x4B4, 0x4B6, 0x4B8, 0x4BA, 0x4CC];
/// A fan of an NCT67xx: `_02` is its mode (the high half 0 = by hand), `_09` its speed.
const NUVOTON_FANS: [u16; 7] = [0x100, 0x200, 0x300, 0x800, 0x900, 0xA00, 0xB00];
/// The speed it runs at.
const NUVOTON_DUTY: [u16; 7] = [0x001, 0x003, 0x011, 0x013, 0x015, 0xA09, 0xB09];

/// A fan of an ITE chip: the top bit of its mode = driven by the chip; the speed set by hand has a register of its own.
const ITE_MODE: [u8; 6] = [0x15, 0x16, 0x17, 0x7F, 0xA7, 0xAF];
const ITE_MODE_ALT: [u8; 6] = [0x15, 0x16, 0x17, 0x1E, 0x1F, 0x92];
const ITE_SPEED: [u8; 6] = [0x63, 0x6B, 0x73, 0x7B, 0xA3, 0xAB];
const ITE_MAIN: u8 = 0x13; // a bit for each of the first three fans, 0 = always at full speed
const ITE_BANK: u8 = 0x06;
const AUTOMATIC: u8 = 0x80;

/// What the owner of a board has switched on, a line of board-fans.json.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Trusted {
    pub(crate) id: String,
    pub(crate) pump: bool,
    /// The register of the mode as the BIOS had it. A Pulse that was killed leaves the fan at a fixed speed, which must not be taken for the
    /// choice of the BIOS.
    pub(crate) mode: u8,
}

// Boards of ASUS and ASRock with an NCT67xx and what Vcore has to be multiplied by, from SuperIOHardware.cs.
const PLAIN: [&str; 48] = ["ASUS P8Z77-V", "ASUS TUF GAMING X570-PLUS (WI-FI)", "ASUS TUF GAMING B550M-PLUS (WI-FI)", "ASUS ROG CROSSHAIR VIII HERO",
    "ASUS ROG CROSSHAIR VIII HERO (WI-FI)", "ASUS ROG CROSSHAIR VIII DARK HERO", "ASUS ROG CROSSHAIR VIII FORMULA", "ASUS ROG MAXIMUS XI FORMULA",
    "ASUS ROG MAXIMUS XI HERO", "ASUS ROG MAXIMUS XI HERO (WI-FI)", "ASUS ROG MAXIMUS XII FORMULA", "ASUS ROG MAXIMUS Z690 FORMULA", "ASUS ROG MAXIMUS Z690 HERO",
    "ASUS ROG MAXIMUS Z690 EXTREME GLACIAL", "ASUS ROG MAXIMUS Z790 DARK HERO", "ASUS ROG STRIX B760-I GAMING WIFI", "ASUS ROG ZENITH II EXTREME",
    "ASUS TUF GAMING A620M-PLUS", "ASUS PRIME B650-PLUS", "ASUS ROG STRIX X870E-E GAMING WIFI", "ASUS ROG STRIX X870E-E GAMING WIFI7 R2",
    "ASUS PROART X670E-CREATOR WIFI", "ASUS PRIME X870-P", "ASUS ROG STRIX X870-I GAMING WIFI", "ASUS ROG CROSSHAIR X870E HERO", "ASUS PROART X870E-CREATOR WIFI",
    "ASUS PROART B760-CREATOR D4", "ASUS ROG STRIX B850-A GAMING WIFI", "ASUS TUF GAMING B850-BTF WIFI W", "ASUS TUF GAMING X870-PRO WIFI7 W NEO",
    "ASUS ROG STRIX B850-E GAMING WIFI", "ASUS ROG STRIX B850-I GAMING WIFI", "ASUS TUF GAMING B850M-PLUS II", "ASRock Z690 Extreme WiFi 6E", "ASRock Z690 Extreme",
    "ASRock Z690 Steel Legend WiFi 6E", "ASRock Z690 Steel Legend", "ASRock Z790 Pro RS", "ASRock Z790 Pro RS WiFi", "ASRock Z790 Nova WiFi", "ASRock B650M-C",
    "ASRock B650M-CW", "ASRock B650M-CX", "ASRock B650M-CWX", "ASRock X870E Taichi", "ASRock X870E Taichi Lite", "ASRock X870E Nova WiFi", "ASRock B650M-HDV/M.2"];
const DOUBLE: [&str; 27] = ["ASUS ROG MAXIMUS X APEX", "ASUS Z170-A", "ASUS B150M-C", "ASUS B150M-C D3", "ASUS ROG MAXIMUS X HERO (WI-FI AC)",
    "ASUS ROG STRIX B550-F GAMING (WI-FI)", "ASUS ROG STRIX X670E-A GAMING WIFI", "ASUS ROG STRIX X670E-E GAMING WIFI", "ASUS ROG STRIX X670E-F GAMING WIFI",
    "ASUS ROG STRIX B550-I GAMING", "ASUS ROG STRIX X570-I GAMING", "ASRock A320M-HDV", "ASRock AB350 Pro4", "ASRock AB350M Pro4", "ASRock AB350M",
    "ASRock Fatal1ty AB350 Gaming K4", "ASRock AB350M-HDV", "ASRock B450 Steel Legend", "ASRock B450M Steel Legend", "ASRock B450 Pro4", "ASRock B450M Pro4",
    "ASRock B450M Pro4 R2.0", "ASRock B550M Pro4", "ASRock X399 Phantom Gaming 6", "ASRock X570 Taichi", "ASRock B850M Steel Legend WiFi", "ASRock X570 Phantom Gaming 4"];
const RAISED: [&str; 5] = ["ASUS TUF GAMING B760M-PLUS WIFI D4", "ASUS ROG CROSSHAIR X670E GENE", "ASUS ROG CROSSHAIR X670E HERO", "ASUS ROG CROSSHAIR X870E APEX",
    "ASUS ROG CROSSHAIR X870E GLACIAL"];
const VCORE: &str = "Vcore";
/// The divider is that of similar boards.
const VCORE_ABOUT: &str = "Vcore (about)";

/// The name of the sensor and the volts of one step. MSI with an NCT668x is left out: on the MEG Z790 ACE the usual divider is wrong by a fifth.
fn vcore(model: &Model, board: &str) -> Option<(&'static str, f32)> {
    const RAISE: f32 = 1.0 + 15.0 / 136.0;
    let on = |list: &[&str]| list.iter().any(|name| name.eq_ignore_ascii_case(board));
    let has = |parts: &[&str]| parts.iter().any(|part| board.to_uppercase().contains(part));
    let (name, scale) = match model.family {
        Ite if board.starts_with("Gigabyte ") && matches!(model.name, "IT8620E" | "IT8628E" | "IT8686E" | "IT8688E" | "IT8689E" | "IT8696E") => return Some((VCORE, 0.012)),
        Nuvoton if on(&PLAIN) => (VCORE, 1.0),
        Nuvoton if on(&DOUBLE) => (VCORE, 2.0),
        Nuvoton if on(&RAISED) => (VCORE, RAISE),
        Nuvoton if has(&["TUF GAMING B760"]) => (VCORE_ABOUT, RAISE),
        Nuvoton if board.starts_with("ASUS ") || board.starts_with("MSI ") => (VCORE_ABOUT, 1.0),
        Nuvoton if board.starts_with("ASRock ") && has(&["Z690", "Z790", "B660", "B760", "H610", "H670", "H770"]) => (VCORE_ABOUT, 1.0),
        _ => return None,
    };
    Some((name, 0.008 * scale))
}

const INDEX: u16 = 5; // offsets from the address of the chip
const DATA: u16 = 6;
const PAGE: u16 = 4; // NCT668x only
const FREE: u8 = 0xFF;

/// What answers at one of the two places a Super I/O can be.
pub(crate) struct Found<B: Bus> {
    bus: B,
    slot: usize,
    id: u16,
    model: Option<&'static Model>, // None: a chip Pulse does not know
    port: Option<u16>, // None: its sensors cannot be reached
    locked: bool, // by the BIOS
    fans: Vec<Driven>, // that can be set, in the order of the chip
    vcore: Option<(&'static str, f32)>,
}

#[derive(Default)]
struct Driven {
    taken: Option<Taken>,
    bios: Option<u8>, // the mode it had when Pulse first took it
    trusted: bool, // switched on by the owner
    pump: bool,
}

/// How many fans of this chip Pulse can set.
fn controls(model: &Model, board: &str) -> usize {
    match (model.family, model.name) {
        // On the boards of the 800 series only the first four are set this way, the others have curves of their own.
        (Embedded, "NCT6687D") if ["B840", "B850", "X870", "Z890"].iter().any(|series| board.contains(series)) => 4,
        (Embedded, _) => 8,
        (Nuvoton, _) => model.fans,
        (_, "IT8620E" | "IT8686E" | "IT8688E") => 5,
        (_, "IT8625E" | "IT8628E" | "IT8665E" | "IT8689E" | "IT8696E") => 6,
        (_, "IT8655E" | "IT8721F" | "IT8728F" | "IT8792E" | "IT87952E") => 3,
        _ => 0,
    }
}

/// Every chip of the board. The search is done once: `memory` keeps the places where a known chip answered, until the board or Pulse changes.
pub(crate) fn find<B: Bus>(open: impl Fn() -> Option<B>, board: &str, memory: Option<&Path>) -> Vec<Found<B>> {
    let key = format!("{} {board}", env!("CARGO_PKG_VERSION"));
    let places = memory.and_then(|file| remembered(&std::fs::read_to_string(file).ok()?, &key));
    // The driver lets us at the ports of one place per handle.
    let asked: Vec<Res<Option<Found<B>>>> = (0..2).filter(|slot| places.as_ref().is_none_or(|places| places.contains(slot)))
        .map(|slot| probe(open().ok_or("нет драйвера PawnIO")?, slot, board)).collect();
    // Without the driver or with the bus taken the answer is not known yet: the next start asks again.
    if let (None, Some(file), true) = (&places, memory, asked.iter().all(Result::is_ok)) {
        let places: Vec<String> = asked.iter().flatten().flatten().filter(|found| found.model.is_some()).map(|found| found.slot.to_string()).collect();
        let _ = std::fs::write(file, format!("{key}\n{}\n", places.join(" ")));
    }
    asked.into_iter().filter_map(|found| found.ok().flatten()).collect()
}

fn remembered(text: &str, key: &str) -> Option<Vec<usize>> {
    let mut lines = text.lines();
    (lines.next()? == key).then_some(())?;
    lines.next()?.split_whitespace().map(|slot| slot.parse().ok()).collect()
}

/// Of all chips together, numbered through.
pub(crate) fn sensors<B: Bus>(chips: &[Found<B>], msi: bool) -> Vec<Sensor> {
    let mut before = (0, 0);
    chips.iter().flat_map(|chip| {
        let sensors = chip.sensors(before, msi);
        let count = |kind: &str| sensors.iter().filter(|s| s.kind == kind).count();
        before = (before.0 + count("Temperature"), before.1 + count("Fan"));
        sensors
    }).collect()
}

/// Every fan that can be set, with the numbers of `sensors`.
pub(crate) fn headers<B: Bus>(chips: &[Found<B>]) -> Vec<Header> {
    let mut before = 0;
    chips.iter().flat_map(|chip| {
        let first = before + 1;
        before += chip.model.filter(|_| chip.port.is_some()).map_or(0, |m| m.fans);
        chip.fans.iter().enumerate().map(move |(i, fan)| Header { id: chip.control(i), name: chip.fan_name(first + i, fan), on: fan.trusted })
    }).collect()
}

/// The chip and the fan of a control.
pub(crate) fn chosen<'a, B: Bus>(chips: &'a mut [Found<B>], control: &str) -> Option<(&'a mut Found<B>, usize)> {
    chips.iter_mut().find_map(|chip| (0..chip.fans.len()).find(|&i| chip.control(i) == control).map(|i| (chip, i)))
}

/// In the order of `sensors`. None: the bus is taken by another tool.
pub(crate) fn values<B: Bus>(chips: &[Found<B>], timeout: u32) -> Option<Vec<Option<f32>>> {
    let read: Option<Vec<_>> = chips.iter().map(|chip| chip.values(timeout).map(|values| values.unwrap_or_else(|_| vec![None; chip.count()]))).collect();
    read.map(|values| values.concat())
}

fn probe<B: Bus>(bus: B, slot: usize, board: &str) -> Res<Option<Found<B>>> {
    let held = Held::take(&bus, 2000).ok_or("шина занята")?;
    put(&bus, "ioctl_select_slot", &[slot as i64])?;
    let found = match nuvoton(&bus, slot)? {
        None => other(&bus, slot)?,
        found => found,
    };
    let count = found.map_or(0, |(_, model, port, _)| {
        let (Some(model), Some(port)) = (model, port) else { return 0 };
        // Linux leaves an ITE chip alone when the BIOS has not set up its outputs: 100 % could mean standing still.
        let sane = model.family != Ite || (Ports { bus: &bus, port }).ite_read(model, 0x14).is_ok_and(|outputs| outputs & 0x87 != 0);
        if sane { controls(model, board) } else { 0 }
    });
    drop(held);
    Ok(found.map(|(id, model, port, locked)| {
        let vcore = model.filter(|_| port.is_some()).and_then(|model| vcore(model, board));
        Found { bus, slot, id, model, port, locked, fans: (0..count).map(|_| Driven::default()).collect(), vcore }
    }))
}

type Answer = (u16, Option<&'static Model>, Option<u16>, bool);

fn known(id: u16, ite: bool) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.ids.contains(&id) && (m.family == Ite) == ite)
}

/// The address of the sensors, in the configuration mode.
fn address(bus: &impl Bus, device: i64) -> Res<Option<u16>> {
    put(bus, "ioctl_find_bars", &[])?;
    put(bus, "ioctl_superio_outb", &[0x07, device])?;
    let address = get(bus, "ioctl_superio_inw", 0x60)?;
    bus.sleep(1);
    let same = address == get(bus, "ioctl_superio_inw", 0x60)?;
    Ok((same && address >= 0x100 && address & 0xF007 == 0).then_some(address))
}

fn nuvoton(bus: &impl Bus, slot: usize) -> Res<Option<Answer>> {
    let config = [0x2E, 0x4E][slot];
    let command = |value: i64| put(bus, "ioctl_pio_outb", &[config, value]);
    let ask = || -> Res<Option<Answer>> {
        command(0x87)?;
        command(0x87)?;
        let id = get(bus, "ioctl_superio_inb", 0x20)? << 8 | get(bus, "ioctl_superio_inb", 0x21)?;
        let Some(model) = known(id, false) else { return Ok(None) };
        let port = address(bus, 0x0B)?;
        // LibreHardwareMonitor takes this lock off. Here a board Pulse does not know stays as its BIOS left it.
        let locked = model.family == Nuvoton && model.name != "NCT6779D" && get(bus, "ioctl_superio_inb", 0x28)? & 0x10 != 0;
        Ok(Some((id, Some(model), port.filter(|_| !locked), locked)))
    };
    let answer = ask();
    command(0xAA)?; // leaves the configuration mode, also after a failure
    answer
}

/// ITE, or a chip of any maker that is not in the list.
fn other(bus: &impl Bus, slot: usize) -> Res<Option<Answer>> {
    let config = [0x2E, 0x4E][slot];
    let command = |value: i64| put(bus, "ioctl_pio_outb", &[config, value]);
    let ask = || -> Res<Option<Answer>> {
        // The second chip of a Gigabyte board may be open already, and opened twice it gives a wrong number.
        if slot == 0 || get(bus, "ioctl_superio_inw", 0x20)? == 0xFFFF {
            for key in [0x87, 0x01, 0x55, if slot == 0 { 0x55 } else { 0xAA }] {
                command(key)?;
            }
        }
        let id = get(bus, "ioctl_superio_inw", 0x20)?;
        let model = known(id, true);
        let port = if model.is_some() { address(bus, 0x04)? } else { None };
        Ok((id != 0 && id != 0xFFFF).then_some((id, model, port, false)))
    };
    let answer = ask();
    if slot == 0 { // the second chip must stay open
        command(0x02)?;
        put(bus, "ioctl_pio_outb", &[config + 1, 0x02])?;
    }
    answer
}

impl<B: Bus> Found<B> {
    /// "Nuvoton NCT6798D". None: not a chip Pulse knows.
    pub(crate) fn name(&self) -> Option<String> {
        self.model.map(|m| format!("{} {}", if m.family == Ite { "ITE" } else { "Nuvoton" }, m.name))
    }

    /// One line for --check-sensors: what to ask for when someone's board is not supported.
    pub(crate) fn about(&self) -> String {
        let state = if self.locked { "locked by the BIOS" } else if self.port.is_some() { "ok" } else { "no sensors" };
        format!("{} id {:04X} at {}: {state}", self.name().unwrap_or("unknown".into()), self.id, ["2E", "4E"][self.slot])
    }

    /// In the order of `values`. `before`: temperatures and fans of the other chip, the numbers go on from them.
    fn sensors(&self, before: (usize, usize), msi: bool) -> Vec<Sensor> {
        let (Some(model), Some(_)) = (self.model, self.port) else { return vec![] };
        let hardware = self.id(model);
        let temperature = |i: usize| match model.family {
            Nuvoton => SOURCES[i].1.to_string(),
            Embedded if msi && self.id == NCT6687D => TEMPERATURES[i].to_string(),
            _ => format!("Temperature #{}", before.0 + i + 1),
        };
        (0..model.temperatures).map(|i| sensor(&hardware, "Temperature", i, &temperature(i), None))
            .chain((0..model.fans).map(|i| sensor(&hardware, "Fan", i, &format!("Fan #{}", before.1 + i + 1), None)))
            .chain(self.vcore.map(|(name, _)| sensor(&hardware, "Voltage", 0, name, None)))
            .chain(self.trusted().map(|(i, fan)| sensor(&hardware, "Control", i, &self.fan_name(before.1 + i + 1, fan), None))).collect()
    }

    fn id(&self, model: &Model) -> String {
        format!("/lpc/{}/{}", model.name.to_lowercase(), self.slot)
    }

    /// As `sensor` makes it.
    fn control(&self, fan: usize) -> String {
        self.model.map_or_else(String::new, |model| format!("{}/control/{fan}", self.id(model)))
    }

    /// The word makes it a pump for the rules of the fans.
    fn fan_name(&self, number: usize, fan: &Driven) -> String {
        format!("Fan #{number}{}", if fan.pump { " (Pump)" } else { "" })
    }

    fn trusted(&self) -> impl Iterator<Item = (usize, &Driven)> {
        self.fans.iter().enumerate().filter(|(_, fan)| fan.trusted)
    }

    /// What the owner switched on becomes a control.
    pub(crate) fn trust(&mut self, list: &[Trusted]) {
        for i in 0..self.fans.len() {
            let id = self.control(i);
            if let Some(trusted) = list.iter().find(|t| t.id == id) {
                self.fans[i] = Driven { taken: None, bios: Some(trusted.mode), trusted: true, pump: trusted.pump };
            }
        }
    }

    /// For board-fans.json. None: Pulse has never set this fan.
    pub(crate) fn proven(&self, fan: usize, pump: bool) -> Option<Trusted> {
        Some(Trusted { id: self.control(fan), pump, mode: self.fans[fan].bios? })
    }

    /// Of its sensors.
    fn count(&self) -> usize {
        self.model.filter(|_| self.port.is_some()).map_or(0, |m| m.temperatures + m.fans + self.vcore.iter().count() + self.trusted().count())
    }

    /// None: the bus is taken by another tool.
    fn values(&self, timeout: u32) -> Option<Res<Vec<Option<f32>>>> {
        let (Some(model), Some(port)) = (self.model, self.port) else { return Some(Ok(vec![])) };
        let _held = Held::take(&self.bus, timeout)?;
        let chip = Ports { bus: &self.bus, port };
        let read = match model.family {
            Nuvoton => chip.nuvoton(model),
            Embedded => chip.embedded(model),
            Ite => chip.ite(model),
        };
        Some(read.and_then(|mut values| {
            if let Some((_, step)) = self.vcore {
                let volts = if model.family == Ite { chip.ite_read(model, 0x20)? } else { chip.banked(0x480)? } as f32 * step;
                values.push((0.1..2.2).contains(&volts).then_some(volts));
            }
            for (i, _) in self.trusted() {
                values.push(chip.duty(model, i)?);
            }
            Ok(values)
        }))
    }

    /// Someone who ignores the lock uses the chip at this moment.
    pub(crate) fn busy(&self) -> bool {
        self.model.is_some_and(|m| m.family == Embedded) && self.port.is_some_and(|port| Pages { bus: &self.bus, port }.busy())
    }

    /// The speed set by us.
    pub(crate) fn sent(&self, control: &str) -> Option<f32> {
        let fan = (0..self.fans.len()).find(|&i| self.control(i) == control)?;
        self.fans[fan].taken.as_ref().map(|taken| taken.percent)
    }

    /// Does nothing when the bus is taken: `sent` stays as it was and the caller tries again.
    pub(crate) fn set(&mut self, fan: usize, percent: f32) -> Res<()> {
        possible(percent)?;
        let (Some(model), Some(port)) = (self.model, self.port) else { return Err("чип платы не найден".into()) };
        let Some(_held) = Held::take(&self.bus, 10) else { return Ok(()) };
        let chip = Ports { bus: &self.bus, port };
        let Driven { taken, bios, .. } = &mut self.fans[fan];
        if model.family == Embedded {
            bios.get_or_insert(0); // given back to the BIOS whatever the mode was
            return Pages { bus: &self.bus, port }.set(taken, fan, percent);
        }
        if !chip.ready(model)? {
            return Ok(());
        }
        // Without the settings of the BIOS there would be nothing to go back to: an error here ends before the first write.
        let old = match taken.take() {
            Some(old) => old,
            None => {
                let mut old = chip.settings(model, fan)?;
                if by_hand(model, old.mode) && let Some(mode) = bios.filter(|&mode| !by_hand(model, mode)) {
                    old.mode = mode;
                }
                bios.get_or_insert(old.mode);
                old
            }
        };
        let mode = old.mode;
        *taken = Some(Taken { percent, ..old }); // before the writes: one that fails half way still has to be undone
        chip.drive(model, fan, mode, (percent * 2.55) as u8)
    }

    /// Does nothing when the bus is taken: the fan is still known as ours.
    pub(crate) fn release(&mut self, fan: usize, timeout: u32) -> Res<()> {
        let (Some(model), Some(port)) = (self.model, self.port) else { return Ok(()) };
        let taken = &mut self.fans[fan].taken;
        let Some(old) = &*taken else { return Ok(()) };
        let Some(_held) = Held::take(&self.bus, timeout) else { return Ok(()) };
        if model.family == Embedded {
            return Pages { bus: &self.bus, port }.release(taken, fan);
        }
        let chip = Ports { bus: &self.bus, port };
        if chip.ready(model)? {
            chip.restore(model, fan, old)?;
            *taken = None;
        }
        Ok(())
    }
}

impl<B: Bus> Drop for Found<B> {
    fn drop(&mut self) {
        // The last chance: other tools hold the bus for a moment, so ask more than once.
        for _ in 0..3 {
            for fan in 0..self.fans.len() {
                let _ = self.release(fan, 100);
            }
        }
    }
}

/// The speed of the fan is fixed.
fn by_hand(model: &Model, mode: u8) -> bool {
    if model.family == Ite { mode & AUTOMATIC == 0 } else { mode & 0xF0 == 0 }
}

/// Everything that can be written to the registers of an NCT67xx or ITE chip.
#[derive(Clone, Copy)]
enum Write {
    NuvotonMode(usize, u8),
    NuvotonSpeed(usize, u8),
    IteMode(usize, u8),
    IteSpeed(usize, u8),
    IteMain(u8),
}

/// Hold the bus.
struct Ports<'a, B: Bus> {
    bus: &'a B,
    port: u16,
}

fn rpm(count: u32) -> f32 {
    1.35e6 / count as f32
}

/// An input with nothing on it reads 0 or something far off.
fn plausible(degrees: f32) -> Option<f32> {
    (degrees > 0.0 && degrees < 125.0).then_some(degrees)
}

impl<B: Bus> Ports<'_, B> {
    fn input(&self, offset: u16) -> Res<u8> {
        Ok(get(self.bus, "ioctl_pio_inb", self.port + offset)? as u8)
    }

    fn output(&self, offset: u16, value: u8) -> Res<()> {
        put(self.bus, "ioctl_pio_outb", &[(self.port + offset) as i64, value as i64])
    }

    fn banked(&self, register: u16) -> Res<u8> {
        self.output(INDEX, 0x4E)?;
        self.output(DATA, (register >> 8) as u8)?;
        self.output(INDEX, register as u8)?;
        self.input(DATA)
    }

    fn nuvoton(&self, model: &Model) -> Res<Vec<Option<f32>>> {
        // Locked again after sleep: everything would read as 0xFF.
        if (self.banked(0x804F)?, self.banked(0x004F)?) != (0x5C, 0xA3) {
            return Err("чип платы не отвечает".into());
        }
        let mut seen: Vec<(u8, f32)> = vec![];
        for (whole, half, bit, source) in CHANNELS {
            let source = self.banked(source)? & 0x1F;
            if !seen.iter().any(|s| s.0 == source) {
                let half = if half == 0 { 0 } else { self.banked(half)? >> bit & 1 };
                seen.push((source, self.banked(whole)? as i8 as f32 + 0.5 * half as f32));
            }
        }
        let mut values = vec![];
        for (source, _, instead) in SOURCES {
            values.push(match seen.iter().find(|s| s.0 == source) {
                Some(&(_, degrees)) => plausible(degrees),
                None if instead != 0 => plausible(self.banked(instead)? as i8 as f32),
                None => None,
            });
        }
        for register in &COUNTERS[..model.fans] {
            let count = (self.banked(*register)? as u32) << 5 | (self.banked(register + 1)? & 0x1F) as u32;
            values.push(Some(if (0x15..0x1FFF).contains(&count) { rpm(count) } else { 0.0 }));
        }
        Ok(values)
    }

    fn paged(&self, register: u16) -> Res<u8> {
        // Someone who ignores the lock is using the chip: a reading is not worth breaking into that.
        let mut tries = 0;
        while self.input(PAGE)? != FREE {
            tries += 1;
            if tries > 20 {
                return Err("чип платы занят".into());
            }
            self.bus.sleep(1);
        }
        let value = self.output(PAGE, (register >> 8) as u8).and_then(|()| self.output(INDEX, register as u8)).and_then(|()| self.input(DATA));
        self.output(PAGE, FREE)?;
        value
    }

    fn embedded(&self, model: &Model) -> Res<Vec<Option<f32>>> {
        let mut values = vec![];
        for i in 0..model.temperatures as u16 {
            let (whole, half) = (self.paged(0x100 + 2 * i)?, self.paged(0x101 + 2 * i)?);
            values.push(plausible(whole as i8 as f32 + 0.5 * (half >> 7) as f32));
        }
        for i in 0..model.fans as u16 {
            let speed = u16::from_be_bytes([self.paged(0x140 + 2 * i)?, self.paged(0x141 + 2 * i)?]);
            values.push(Some(if speed < 0xFF00 { speed as f32 } else { 0.0 })); // 0xFFF8: nothing is connected
        }
        Ok(values)
    }

    fn ite_read(&self, model: &Model, register: u8) -> Res<u8> {
        self.output(INDEX, register)?;
        let value = self.input(DATA)?;
        // Someone who ignores the lock came in between. The IT8688E does not give the number back.
        let mine = model.name == "IT8688E" || self.input(INDEX)? == register;
        mine.then_some(value).ok_or_else(|| "чип платы занят".into())
    }

    /// The chip answers and shows the registers of the fans. False: another tool is looking at another bank.
    fn ready(&self, model: &Model) -> Res<bool> {
        if model.family == Nuvoton {
            // Locked again after sleep: nothing would be written.
            return if (self.banked(0x804F)?, self.banked(0x004F)?) == (0x5C, 0xA3) { Ok(true) } else { Err("чип платы не отвечает".into()) };
        }
        if !matches!(self.ite_read(model, 0x58)?, 0x90 | 0x7F) {
            return Err("чип платы не отвечает".into());
        }
        let banks = matches!(model.name, "IT8625E" | "IT8655E" | "IT8665E" | "IT8686E" | "IT8688E" | "IT8689E" | "IT8696E");
        Ok(!banks || self.ite_read(model, ITE_BANK)? & 0x60 == 0)
    }

    /// The only place that writes to the registers.
    fn write(&self, model: &Model, what: Write) -> Res<()> {
        let modes = if matches!(model.name, "IT8625E" | "IT8665E") { ITE_MODE_ALT } else { ITE_MODE };
        let (register, value) = match what {
            Write::NuvotonMode(fan, mode) => (NUVOTON_FANS[fan] + 2, mode),
            Write::NuvotonSpeed(fan, speed) => (NUVOTON_FANS[fan] + 9, speed),
            Write::IteMode(fan, mode) => (modes[fan] as u16, mode),
            Write::IteSpeed(fan, speed) => (ITE_SPEED[fan] as u16, speed),
            Write::IteMain(bits) => (ITE_MAIN as u16, bits),
        };
        // Reading it first leaves it chosen, and an error shows that someone else is choosing registers too.
        if model.family == Nuvoton { self.banked(register)? } else { self.ite_read(model, register as u8)? };
        self.output(DATA, value)
    }

    fn mode(&self, model: &Model, fan: usize) -> Res<u8> {
        if model.family == Nuvoton {
            return self.banked(NUVOTON_FANS[fan] + 2);
        }
        self.ite_read(model, if matches!(model.name, "IT8625E" | "IT8665E") { ITE_MODE_ALT } else { ITE_MODE }[fan])
    }

    fn settings(&self, model: &Model, fan: usize) -> Res<Taken> {
        let mode = self.mode(model, fan)?;
        Ok(if model.family == Nuvoton {
            Taken { mode, speed: self.banked(NUVOTON_FANS[fan] + 9)?, ..Default::default() }
        } else {
            let on = fan < 3 && self.ite_read(model, ITE_MAIN)? >> fan & 1 != 0;
            Taken { mode, on, speed: self.ite_read(model, ITE_SPEED[fan])?, ..Default::default() }
        })
    }

    /// `mode`: as the BIOS had it, the other bits of the register stay.
    fn drive(&self, model: &Model, fan: usize, mode: u8, speed: u8) -> Res<()> {
        if model.family == Nuvoton {
            self.write(model, Write::NuvotonMode(fan, mode & 0x0F))?;
            return self.write(model, Write::NuvotonSpeed(fan, speed));
        }
        self.main(model, fan, true)?;
        self.write(model, Write::IteMode(fan, if model.name == "IT8689E" { 0x7F } else { mode & !AUTOMATIC }))?;
        self.write(model, Write::IteSpeed(fan, speed))
    }

    /// The speed goes first: a fan that the BIOS keeps at a fixed speed must not run at ours.
    fn restore(&self, model: &Model, fan: usize, old: &Taken) -> Res<()> {
        if model.family == Nuvoton {
            self.write(model, Write::NuvotonSpeed(fan, old.speed))?;
            return self.write(model, Write::NuvotonMode(fan, old.mode));
        }
        self.write(model, Write::IteSpeed(fan, old.speed))?;
        self.write(model, Write::IteMode(fan, old.mode))?;
        self.main(model, fan, old.on)
    }

    fn main(&self, model: &Model, fan: usize, on: bool) -> Res<()> {
        if fan >= 3 {
            return Ok(());
        }
        let old = self.ite_read(model, ITE_MAIN)?;
        let new = old & !(1 << fan) | (on as u8) << fan;
        if new == old { Ok(()) } else { self.write(model, Write::IteMain(new)) }
    }

    /// The speed a fan runs at, %. None: the chip does not tell.
    fn duty(&self, model: &Model, fan: usize) -> Res<Option<f32>> {
        let speed = match model.family {
            Nuvoton => self.banked(NUVOTON_DUTY[fan])?,
            Embedded => self.paged(DUTY + fan as u16)?,
            Ite if by_hand(model, self.mode(model, fan)?) => self.ite_read(model, ITE_SPEED[fan])?,
            Ite => return Ok(None),
        };
        Ok(Some((speed as f32 / 2.55).round()))
    }

    fn ite(&self, model: &Model) -> Res<Vec<Option<f32>>> {
        let read = |register: u8| self.ite_read(model, register);
        if !matches!(read(0x58)?, 0x90 | 0x7F) {
            return Err("чип платы не отвечает".into());
        }
        // These two wake up with another bank chosen.
        if matches!(model.name, "IT8655E" | "IT8665E") && let bank = read(ITE_BANK)? && bank & 0x60 != 0 {
            self.output(INDEX, ITE_BANK)?;
            self.output(DATA, bank & !0x60)?;
        }
        let mut values = vec![];
        for i in 0..model.temperatures as u8 {
            values.push(Some(read(0x29 + i)? as i8).filter(|&v| v > 0 && v < i8::MAX).map(f32::from));
        }
        let modes = read(0x0C)?;
        let sixth = if matches!(model.name, "IT8625E" | "IT8665E") { (0x93, 0x94) } else { (0x4C, 0x4D) };
        let fans = [(0x0D, 0x18), (0x0E, 0x19), (0x0F, 0x1A), (0x80, 0x81), (0x82, 0x83), sixth];
        for (i, (low, high)) in fans.into_iter().enumerate().take(model.fans) {
            let on = match i {
                3 | 4 if model.fans >= 5 => modes >> (i + 1) & 1 != 0,
                5 if model.name == "IT8665E" => read(0x0B)? >> 3 & 1 != 0,
                5 => modes >> 2 & 1 != 0,
                _ => true,
            };
            let count = u16::from_le_bytes([read(low)?, read(high)?]);
            values.push(on.then_some(if count > 0x3F && count < 0xFFFF { rpm(count as u32 * 2) } else { 0.0 }));
        }
        Ok(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pawnio::Driver;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const PORT: u16 = 0x290;

    /// A chip behind its ports. Anything but choosing a register and setting a fan is a panic.
    #[derive(Default)]
    struct State {
        id: u16,
        family: Option<Family>, // None: nothing there
        slot: i64, // where it answers
        lock_register: u8,
        registers: BTreeMap<u16, u8>,
        chosen: i64,
        keys: Vec<i64>,
        open: bool,
        bars: bool,
        locked: bool,
        page: u8,
        index: u8,
        bank: u8,
        busy: bool,
        banks_written: Vec<u8>,
        written: Vec<(u16, u8)>, // registers of the fans
        broken: Option<usize>, // so many more of them are taken
    }

    struct Fake(RefCell<State>);

    fn fake(id: u16, family: Family, slot: i64, registers: &[(u16, u8)]) -> Fake {
        let state = State { id, family: Some(family), slot, page: FREE, registers: registers.iter().copied().collect(), ..Default::default() };
        Fake(RefCell::new(state))
    }

    impl State {
        fn call(&mut self, function: &str, input: &[i64]) -> i64 {
            assert!(self.locked, "without the lock: {function}");
            let config = [0x2E, 0x4E][self.chosen as usize];
            let here = self.open && self.chosen == self.slot;
            let ite = self.family == Some(Ite);
            match (function, input) {
                ("ioctl_select_slot", &[slot]) => { self.chosen = slot; 0 }
                ("ioctl_pio_outb", &[port, value]) if port == config => {
                    match value {
                        0xAA if self.keys.len() != 3 => { self.keys.clear(); self.open &= ite }
                        0x02 => self.keys = vec![2],
                        _ => self.keys.push(value),
                    }
                    let keys = if self.chosen == 0 { [0x87, 0x01, 0x55, 0x55] } else { [0x87, 0x01, 0x55, 0xAA] };
                    if self.family.is_some() && (if ite { self.keys.ends_with(&keys) } else { self.keys.ends_with(&[0x87, 0x87]) }) {
                        self.open = true;
                    }
                    0
                }
                ("ioctl_pio_outb", &[0x2F, 2]) => { assert_eq!(self.keys, [2]); self.keys.clear(); self.open = false; 0 }
                ("ioctl_superio_inb" | "ioctl_superio_inw", _) if !here => 0xFFFF,
                ("ioctl_superio_inb", &[0x20]) => (self.id >> 8) as i64,
                ("ioctl_superio_inb", &[0x21]) => (self.id & 0xFF) as i64,
                ("ioctl_superio_inb", &[0x28]) => self.lock_register as i64,
                ("ioctl_superio_inw", &[0x20]) => self.id as i64,
                ("ioctl_superio_inw", &[0x60]) => PORT as i64,
                ("ioctl_superio_outb", &[7, device]) => { assert_eq!(device, if ite { 4 } else { 0x0B }); 0 }
                ("ioctl_find_bars", &[]) => { self.bars = true; 0 }
                ("ioctl_pio_inb", &[port]) => {
                    assert!(self.bars);
                    let register = match self.family.unwrap() {
                        Nuvoton => (self.bank as u16) << 8 | self.index as u16,
                        Embedded => (self.page as u16) << 8 | self.index as u16,
                        Ite => self.index as u16,
                    };
                    match port as u16 - PORT {
                        PAGE if self.busy => 3,
                        PAGE => self.page as i64,
                        INDEX => self.index as i64,
                        DATA => self.registers.get(&register).copied().unwrap_or(0) as i64,
                        port => panic!("reads port {port}"),
                    }
                }
                ("ioctl_pio_outb", &[port, value]) => {
                    assert!(self.bars);
                    match (port as u16 - PORT, self.family.unwrap()) {
                        (PAGE, Embedded) => self.page = value as u8,
                        (INDEX, _) => self.index = value as u8,
                        (DATA, Nuvoton) if self.index == 0x4E => self.bank = value as u8,
                        (DATA, Ite) if self.index == 0x06 && matches!(self.id, 0x8655 | 0x8665) => self.banks_written.push(value as u8),
                        (DATA, family) => {
                            let register = match family {
                                Nuvoton => (self.bank as u16) << 8 | self.index as u16,
                                Embedded => (self.page as u16) << 8 | self.index as u16,
                                Ite => self.index as u16,
                            };
                            let fan = match family {
                                Nuvoton => NUVOTON_FANS.iter().any(|fan| register == fan + 2 || register == fan + 9),
                                Embedded => matches!(register, 0xA00 | 0xA01 | 0xA28..=0xA2F),
                                Ite => register == 0x13 || [ITE_MODE, ITE_MODE_ALT, ITE_SPEED].concat().contains(&(register as u8)),
                            };
                            assert!(fan, "writes {value:X} to {register:X}");
                            if self.broken == Some(0) { return -1; }
                            self.broken = self.broken.map(|left| left - 1);
                            self.registers.insert(register, value as u8);
                            self.written.push((register, value as u8));
                        }
                        (port, _) => panic!("writes {value:X} to port {port}, register {:X}", self.index),
                    }
                    0
                }
                other => panic!("{other:?}"),
            }
        }
    }

    impl Driver for &Fake {
        fn execute(&self, function: &str, input: &[i64], output: &mut [i64]) -> bool {
            let value = self.0.borrow_mut().call(function, input);
            if value < 0 {
                return false;
            }
            if let Some(output) = output.first_mut() {
                *output = value;
            }
            true
        }
    }

    impl Bus for &Fake {
        fn lock(&self, _timeout: u32) -> bool {
            !std::mem::replace(&mut self.0.borrow_mut().locked, true)
        }
        fn unlock(&self) {
            self.0.borrow_mut().locked = false;
        }
        fn sleep(&self, _ms: u64) {}
        fn now(&self) -> i64 {
            0
        }
    }

    /// What is worth showing: name and value.
    fn readings(found: &Found<&Fake>, msi: bool) -> Vec<(String, f32)> {
        let (sensors, values) = (found.sensors((0, 0), msi), found.values(10).unwrap().unwrap());
        assert_eq!(sensors.len(), values.len());
        sensors.into_iter().zip(values).filter_map(|(s, v)| Some((s.name, v.filter(|&v| v != 0.0)?.round()))).collect()
    }

    fn list(expected: &[(&str, f32)]) -> Vec<(String, f32)> {
        expected.iter().map(|&(name, value)| (name.to_string(), value)).collect()
    }

    const VENDOR: [(u16, u8); 2] = [(0x804F, 0x5C), (0x004F, 0xA3)];

    #[test]
    fn reads_a_nuvoton_chip() {
        let registers = [&VENDOR[..], &[(0x073, 51), (0x074, 0x80), (0x100, 16), (0x075, 200), (0x200, 2), (0x077, 34), (0x300, 1), (0x079, 99), (0x800, 1),
            (0x492, 40), (0x401, 55), (0x4B0, 42), (0x4B1, 6), (0x4B2, 0xFF), (0x4B3, 0x1F), (0x4CC, 84), (0x4CD, 12)]].concat();
        let fake = fake(0xD42B, Nuvoton, 0, &registers);
        let found = probe(&fake, 0, "").unwrap().unwrap();
        assert_eq!((found.name().unwrap().as_str(), found.port), ("Nuvoton NCT6798D", Some(PORT)));
        // -56 °C of an empty input and the second channel of SYSTIN are left out; AUXTIN0 and PCH come from their own registers.
        assert_eq!(readings(&found, false), list(&[("CPU (PECI)", 52.0), ("SYSTIN", 34.0), ("AUXTIN0", 40.0), ("PCH", 55.0), ("Fan #1", 1000.0), ("Fan #7", 500.0)]));
        assert!(!fake.0.borrow().open && !fake.0.borrow().locked);
        fake.0.borrow_mut().registers.clear(); // locked again
        assert!(found.values(10).unwrap().is_err());
    }

    #[test]
    fn reads_vcore_where_the_divider_is_known() {
        let nuvoton = fake(0xD42B, Nuvoton, 0, &[&VENDOR[..], &[(0x480, 138), (0x001, 102)]].concat());
        let read = |fake: &Fake, board: &str| {
            let mut found = probe(fake, 0, board).unwrap().unwrap();
            found.trust(&[trusted(&found.control(0), 0, false)]); // comes after it
            let (sensors, values) = (found.sensors((0, 0), false), found.values(10).unwrap().unwrap());
            assert_eq!((sensors.len(), found.count()), (values.len(), values.len()));
            sensors.iter().zip(values).find(|s| s.0.kind == "Voltage").map(|(s, v)| (s.name.clone(), v.map(|v| (v * 1000.0).round())))
        };
        let is = |name: &str, millivolts: f32| Some((name.to_string(), Some(millivolts)));
        assert_eq!(read(&nuvoton, "ASUS TUF GAMING B760M-PLUS WIFI D4"), is(VCORE, 1226.0));
        assert_eq!(read(&nuvoton, "ASUS TUF GAMING B760M-PLUS II"), is(VCORE_ABOUT, 1226.0));
        assert_eq!(read(&nuvoton, "ASUS ROG Maximus Z690 Hero"), is(VCORE, 1104.0));
        assert_eq!(read(&nuvoton, "ASUS PRIME B660M-A"), is(VCORE_ABOUT, 1104.0));
        assert_eq!((read(&nuvoton, "ASRock B650 Something"), read(&nuvoton, "")), (None, None));
        nuvoton.0.borrow_mut().registers.insert(0x480, 70);
        assert_eq!(read(&nuvoton, "ASRock B450M Pro4"), is(VCORE, 1120.0));
        nuvoton.0.borrow_mut().registers.insert(0x480, 0);
        assert_eq!(read(&nuvoton, "ASRock B450M Pro4"), Some((VCORE.into(), None)));
        let ite = fake(0x8689, Ite, 0, &[(0x58, 0x90), (0x14, 0x80), (0x20, 100)]);
        assert_eq!(read(&ite, "Gigabyte B760M DS3H DDR4"), is(VCORE, 1200.0));
        assert_eq!(read(&fake(NCT6687D, Embedded, 0, &[]), "MSI PRO B760M-A"), None);
    }

    #[test]
    fn leaves_the_lock_of_the_bios() {
        let fake = fake(0xD802, Nuvoton, 0, &VENDOR);
        fake.0.borrow_mut().lock_register = 0x10;
        let found = probe(&fake, 0, "").unwrap().unwrap();
        assert!(found.locked && found.port.is_none() && found.sensors((0, 0), false).is_empty());
        assert_eq!(found.about(), "Nuvoton NCT6799D id D802 at 2E: locked by the BIOS");
        assert!(!fake.0.borrow().open);
    }

    #[test]
    fn reads_an_embedded_controller() {
        let registers = [(0x100, 45), (0x101, 0x80), (0x104, 60), (0x140, 0x04), (0x141, 0xB0), (0x15E, 0xFF), (0x15F, 0xF8)];
        let fake = fake(NCT6687D, Embedded, 1, &registers);
        assert!(probe(&fake, 0, "").unwrap().is_none());
        let found = probe(&fake, 1, "").unwrap().unwrap();
        assert_eq!(readings(&found, true), list(&[("CPU", 46.0), ("VRM MOS", 60.0), ("Fan #1", 1200.0)]));
        assert_eq!(readings(&found, false)[1].0, "Temperature #3");
        assert_eq!(fake.0.borrow().page, FREE);
        fake.0.borrow_mut().busy = true;
        assert!(found.values(10).unwrap().is_err());
    }

    #[test]
    fn reads_an_ite_chip() {
        let registers = [(0x58, 0x90), (0x29, 38), (0x2A, 0x80), (0x2B, 52), (0x0C, 0b0010_0000), (0x0D, 0xA3), (0x18, 0x02), (0x80, 0xA3), (0x81, 0x02),
            (0x82, 0x46), (0x83, 0x05), (0x0E, 0xFF), (0x19, 0xFF)];
        let ite = |id: u16, slot: i64| fake(id, Ite, slot, &registers);
        let first = ite(0x8689, 0);
        let found = probe(&first, 0, "").unwrap().unwrap();
        assert_eq!(found.name().unwrap(), "ITE IT8689E");
        // The fourth fan is switched off in the chip.
        assert_eq!(readings(&found, false), list(&[("Temperature #1", 38.0), ("Temperature #3", 52.0), ("Fan #1", 1000.0), ("Fan #5", 500.0)]));
        assert!(!first.0.borrow().open);

        // The second chip stays open, and is not opened again.
        let second = ite(0x8733, 1);
        let found = probe(&second, 1, "").unwrap().unwrap();
        assert!(second.0.borrow().open);
        assert_eq!(found.sensors((6, 6), false).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["Temperature #7", "Temperature #8", "Temperature #9", "Fan #7", "Fan #8", "Fan #9"]);
        assert!(probe(&second, 1, "").unwrap().is_some_and(|f| f.id == 0x8733));

        let bank = ite(0x8665, 0);
        bank.0.borrow_mut().registers.insert(0x06, 0x25);
        probe(&bank, 0, "").unwrap().unwrap().values(10).unwrap().unwrap();
        assert_eq!(bank.0.borrow().banks_written, [0x05]);
    }

    fn trusted(id: &str, mode: u8, pump: bool) -> Trusted {
        Trusted { id: id.into(), pump, mode }
    }

    /// Takes a fan, changes it, gives it back. Returns what was written on the way.
    fn drive(fake: &Fake, slot: usize, board: &str, fan: usize) -> [Vec<(u16, u8)>; 3] {
        let mut found = probe(fake, slot, board).unwrap().unwrap();
        let written = || std::mem::take(&mut fake.0.borrow_mut().written);
        assert!(found.set(fan, 101.0).is_err() && found.set(fan, f32::NAN).is_err() && written().is_empty());
        found.set(fan, 40.0).unwrap();
        let first = written();
        assert_eq!(found.sent(&found.control(fan)), Some(40.0));
        found.set(fan, 100.0).unwrap();
        let second = written();
        found.release(fan, 10).unwrap();
        assert!(found.sent(&found.control(fan)).is_none() && !fake.0.borrow().locked);
        [first, second, written()]
    }

    #[test]
    fn drives_a_nuvoton_chip() {
        let registers = [&VENDOR[..], &[(0x302, 0x43), (0x309, 90), (0x011, 102), (0xA02, 0x40), (0x4B4, 42), (0x4B5, 6)]].concat();
        let fake = fake(0xD42B, Nuvoton, 0, &registers);
        let before = fake.0.borrow().registers.clone();
        assert_eq!(drive(&fake, 0, "ASUS", 2), [vec![(0x302, 0x03), (0x309, 102)], vec![(0x302, 0x03), (0x309, 255)], vec![(0x309, 90), (0x302, 0x43)]]);
        assert_eq!(fake.0.borrow().registers, before);

        let mut found = probe(&fake, 0, "ASUS").unwrap().unwrap();
        assert_eq!((found.fans.len(), found.sensors((0, 0), false).iter().filter(|s| s.kind == "Control").count()), (7, 0), "nothing is a control until it is switched on");
        found.trust(&[trusted("/lpc/nct6798d/0/control/2", 0x43, true), trusted("/lpc/nct6798d/1/control/0", 0, false)]);
        let sensors = found.sensors((0, 0), false);
        let last = sensors.last().unwrap();
        assert_eq!((last.id.as_str(), last.name.as_str(), last.kind, sensors.len()), ("/lpc/nct6798d/0/control/2", "Fan #3 (Pump)", "Control", 19));
        assert_eq!(found.values(10).unwrap().unwrap()[18], Some(40.0));
        // A Pulse that was killed left the fan at a fixed speed: it goes back to the curve of the BIOS all the same.
        fake.0.borrow_mut().registers.insert(0x302, 0x03);
        found.set(2, 60.0).unwrap();
        drop(found);
        assert_eq!(fake.0.borrow().registers[&0x302], 0x43);

        // Asleep in between, the chip is locked: nothing is written, and that is an error.
        let mut found = probe(&fake, 0, "ASUS").unwrap().unwrap();
        fake.0.borrow_mut().registers.insert(0x804F, 0xFF);
        fake.0.borrow_mut().written.clear();
        assert!(found.set(2, 60.0).is_err() && found.sent("/lpc/nct6798d/0/control/2").is_none() && fake.0.borrow().written.is_empty());
    }

    #[test]
    fn drives_an_ite_chip() {
        let registers = [(0x58, 0x90), (0x14, 0x87), (0x13, 0b0101), (0x16, 0x81), (0x6B, 77), (0x7F, 0x82), (0x7B, 33)];
        let first = fake(0x8628, Ite, 0, &registers);
        let before = first.0.borrow().registers.clone();
        assert_eq!(drive(&first, 0, "Gigabyte", 1), [vec![(0x13, 0b0111), (0x16, 0x01), (0x6B, 102)], vec![(0x16, 0x01), (0x6B, 255)], vec![(0x6B, 77), (0x16, 0x81), (0x13, 0b0101)]]);
        assert_eq!(drive(&first, 0, "Gigabyte", 3), [vec![(0x7F, 0x02), (0x7B, 102)], vec![(0x7F, 0x02), (0x7B, 255)], vec![(0x7B, 33), (0x7F, 0x82)]]);
        assert_eq!(first.0.borrow().registers, before);
        assert_eq!(drive(&fake(0x8689, Ite, 0, &registers), 0, "Gigabyte", 1)[1], [(0x16, 0x7F), (0x6B, 255)]);
        assert_eq!(drive(&fake(0x8665, Ite, 0, &[&registers[..], &[(0x1E, 0x80)]].concat()), 0, "ASUS", 3)[0], [(0x1E, 0x00), (0x7B, 102)]);

        // Another bank is chosen: some other tool is at work, the fan loop comes again.
        let banked = fake(0x8689, Ite, 0, &registers);
        let mut found = probe(&banked, 0, "Gigabyte").unwrap().unwrap();
        banked.0.borrow_mut().registers.insert(0x06, 0x20);
        found.set(1, 50.0).unwrap();
        assert!(found.sent("/lpc/it8689e/0/control/1").is_none() && banked.0.borrow().written.is_empty());

        // Outputs the BIOS has not set up, and chips on which the sources disagree.
        let broken = fake(0x8628, Ite, 0, &[(0x58, 0x90), (0x14, 0x70)]);
        assert!(probe(&broken, 0, "").unwrap().unwrap().fans.is_empty());
        for id in [0x8613, 0x8772, 0x8790, 0x8631] {
            assert!(probe(&fake(id, Ite, 0, &registers), 0, "").unwrap().unwrap().fans.is_empty(), "{id:X}");
        }
    }

    #[test]
    fn drives_an_embedded_controller() {
        let registers = [(0xA00, 0b0100), (0xA29, 60), (0x161, 128)];
        let fake = fake(0xD441, Embedded, 1, &registers);
        assert_eq!(drive(&fake, 1, "ASRock", 1), [vec![(0xA01, 0x80), (0xA00, 0b0110), (0xA29, 102), (0xA01, 0x40)], vec![(0xA01, 0x80), (0xA00, 0b0110), (0xA29, 255), (0xA01, 0x40)],
            vec![(0xA00, 0b0100), (0xA01, 0x80), (0xA29, 60), (0xA01, 0x40)]]);
        let count = |id: u16, board: &str| probe(&self::fake(id, Embedded, 1, &[]), 1, board).unwrap().unwrap().fans.len();
        assert_eq!([count(NCT6687D, "MSI PRO Z690-A"), count(NCT6687D, "MSI MAG X870 TOMAHAWK"), count(0xD441, "ASRock B850")], [8, 4, 8]);
    }

    #[test]
    fn gives_back_what_it_could_not_finish() {
        let all = [&VENDOR[..], &[(0x202, 0x40), (0x209, 9), (0x58, 0x90), (0x14, 0x87), (0x13, 0), (0x16, 0x81), (0x6B, 77), (0xA29, 60)]].concat();
        for (id, family) in [(0xD42B, Nuvoton), (0x8628, Ite), (0xD441, Embedded)] {
            for left in 0..6 {
                let fake = fake(id, family, 0, &all);
                let before = fake.0.borrow().registers.clone();
                let mut found = probe(&fake, 0, "").unwrap().unwrap();
                fake.0.borrow_mut().broken = Some(left);
                let failed = found.set(1, 40.0).is_err();
                fake.0.borrow_mut().broken = None;
                assert!(failed || left >= 2);
                drop(found);
                let mut after = fake.0.borrow().registers.clone();
                after.retain(|register, _| !matches!(register, 0xA00 | 0xA01)); // the bit is cleared, the request answered
                assert_eq!(after, before, "{family:?} after {left}");
            }
        }
    }

    #[test]
    fn finds_the_fan_of_a_header() {
        let registers = [(0x58, 0x90), (0x14, 0x87)];
        let (first, second) = (fake(0x8689, Ite, 0, &registers), fake(0x8733, Ite, 1, &registers));
        let mut chips = [probe(&first, 0, "").unwrap().unwrap(), probe(&second, 1, "").unwrap().unwrap()];
        let list = headers(&chips);
        assert_eq!((list.len(), list[7].id.as_str(), list[7].name.as_str(), list[7].on), (9, "/lpc/it8792e/1/control/1", "Fan #8", false));
        let (chip, fan) = chosen(&mut chips, &list[7].id).unwrap();
        assert!(chip.proven(fan, false).is_none(), "never set");
        chip.set(fan, 50.0).unwrap();
        assert_eq!(chip.proven(fan, true), Some(trusted("/lpc/it8792e/1/control/1", 0, true)));
        assert!(chosen(&mut chips, "/lpc/it8792e/1/control/3").is_none());
        chips[1].trust(&[trusted(&list[7].id, 0x80, false)]);
        let sensors = sensors(&chips, false);
        assert_eq!((sensors.last().unwrap().name.as_str(), sensors.len(), super::values(&chips, 10).unwrap().len()), ("Fan #8", 19, 19));
    }

    #[test]
    fn searches_only_once() {
        let file = std::env::temp_dir().join(format!("pulse-chips-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let board = fake(0xD42B, Nuvoton, 0, &VENDOR);
        let opened = RefCell::new(0);
        let search = |name: &str, driver: bool| {
            opened.replace(0);
            let found = find(|| { *opened.borrow_mut() += 1; driver.then_some(&board) }, name, Some(&file)).len();
            (found, *opened.borrow())
        };
        assert_eq!(search("ASUS A", false), (0, 2));
        assert_eq!(search("ASUS A", true), (1, 2), "no driver the last time: asked again");
        assert_eq!(search("ASUS A", true), (1, 1));
        assert_eq!(search("ASRock B", true), (1, 2), "another board");
        board.0.borrow_mut().family = None;
        assert_eq!(search("Laptop", true), (0, 2));
        assert_eq!(search("Laptop", true), (0, 0), "nothing to look for any more");
        std::fs::write(&file, "?").unwrap();
        assert_eq!(search("Laptop", true), (0, 2));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn numbers_two_chips_through() {
        let registers = [(0x58, 0x90), (0x29, 38), (0x0D, 0xA3), (0x18, 0x02)];
        let (first, second) = (fake(0x8689, Ite, 0, &registers), fake(0x8733, Ite, 1, &registers));
        let chips = [probe(&first, 0, "").unwrap().unwrap(), probe(&second, 1, "").unwrap().unwrap()];
        let (sensors, values) = (sensors(&chips, false), super::values(&chips, 10).unwrap());
        assert_eq!((sensors.len(), values.len()), (18, 18));
        assert_eq!((sensors[12].name.as_str(), sensors[15].name.as_str(), values[12]), ("Temperature #7", "Fan #7", Some(38.0)));
        first.0.borrow_mut().registers.clear(); // one stops answering, the other is still read in its place
        assert_eq!(super::values(&chips, 10).unwrap()[..13], [&[None; 12][..], &[Some(38.0)]].concat());
        second.0.borrow_mut().locked = true;
        assert!(super::values(&chips, 10).is_none());
        second.0.borrow_mut().locked = false;
    }

    #[test]
    fn names_what_it_does_not_know() {
        let fake = fake(0x8888, Ite, 0, &[]);
        let found = probe(&fake, 0, "").unwrap().unwrap();
        assert_eq!(found.about(), "unknown id 8888 at 2E: no sensors");
        assert!(found.name().is_none() && found.values(10).unwrap().unwrap().is_empty());
        let nothing = Fake(RefCell::new(State::default()));
        assert!((0..2).all(|slot| probe(&nothing, slot, "").unwrap().is_none()));
    }

    #[test]
    fn every_chip_has_its_own_number() {
        for (i, a) in MODELS.iter().enumerate() {
            assert!(MODELS[i + 1..].iter().all(|b| a.ids.end() < b.ids.start() || b.ids.end() < a.ids.start()), "{}", a.name);
            assert!(a.fans <= match a.family { Nuvoton => 7, Embedded => 16, Ite => 6 });
        }
    }
}
