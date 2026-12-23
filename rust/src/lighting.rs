//! MSI Mystic Light, 185-byte feature report 0x52, board MEG Z790 ACE (USB 1462:7D86).
//! Layout, effect codes and rules taken from OpenRGB MSIMotherboard185Controller (GPL-2.0-or-later).
use crate::shared::Res;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::core::{Owned, PCWSTR};

/// `has_color`: uses the chosen color. `has_rainbow`: can run in rainbow colors (when it has no color, it always does).
pub struct Effect { pub name: &'static str, pub code: u8, pub has_color: bool, pub has_rainbow: bool, pub has_speed: bool }

/// `blocks`: offsets of the zone's blocks in the report; none = every zone, one look for all.
/// `sync`: its "follow the master" bits in the master's color flags; `jrgb`: that bit lives in the master's speed byte instead.
pub struct LightZone { pub id: &'static str, pub name: &'static str, pub blocks: &'static [usize], pub sync: u8, pub jrgb: bool }

const fn effect(name: &'static str, code: u8, has_color: bool, has_rainbow: bool, has_speed: bool) -> Effect {
    Effect { name, code, has_color, has_rainbow, has_speed }
}

const fn zone(id: &'static str, name: &'static str, blocks: &'static [usize], sync: u8, jrgb: bool) -> LightZone {
    LightZone { id, name, blocks, sync, jrgb }
}

/// The effects OpenRGB enables for 185-byte boards.
pub static EFFECTS: &[Effect] = &[
    effect("Статичный",               1,  true,  false, false),
    effect("Дыхание",                 2,  true,  false, true),
    effect("Мигание",                 3,  true,  true,  true),
    effect("Двойное мигание",         4,  true,  true,  true),
    effect("Молния",                  5,  true,  false, true),
    effect("Метеор",                  7,  true,  true,  true),
    effect("Двойной метеор",          17, false, true,  true),
    effect("Цветное кольцо",          15, false, true,  true),
    effect("Кольцо, двойное мигание", 35, false, true,  true),
    effect("Планеты",                 16, false, true,  true),
    effect("Энергия",                 18, false, true,  true),
    effect("Моргание",                19, true,  true,  true),
    effect("Часы",                    20, false, true,  true),
    effect("Цветной пульс",           21, true,  true,  true),
    effect("Смена цвета",             22, false, true,  true),
    effect("Цветная волна",           23, true,  true,  true),
    effect("Бегущие огни",            24, true,  false, true),
    effect("Радужная волна",          26, false, true,  true),
    effect("Радужное мигание",        29, false, true,  true),
    effect("Визор",                   27, true,  true,  true),
    effect("Стек",                    36, true,  true,  true),
    effect("Огонь",                   38, false, true,  true),
    effect("Выключено",               0,  false, false, false),
];

/// What "Применить" can address. On this board JPIPE1/2 are its own LEDs (18 + 4, OpenRGB board table),
/// JRAINBOW1-3 the ARGB headers the fans plug into.
pub static TARGETS: &[LightZone] = &[
    zone("all",    "Всё вместе",              &[],           0,          false),
    zone("board",  "Материнская плата",       &[11, 21],     SYNC_PIPES, false),
    zone("fans",   "Кулеры: все порты JARGB", &[31, 42, 53], SYNC_ARGB,  false),
    zone("jargb1", "Порт JARGB1",             &[31],         0x02,       false),
    zone("jargb2", "Порт JARGB2",             &[42],         0x04,       false),
    zone("jargb3", "Порт JARGB3",             &[53],         0x08,       false),
    zone("jrgb1",  "Лента JRGB1",             &[1],          0,          true),
];

pub const REPORT_LEN: usize = 185;
pub const REPORT_ID: u8 = 0x52;
const SAVE_BYTE: usize = 184;
// JRGB1, JPIPE1, JPIPE2, JRAINBOW1, JRAINBOW2, JRAINBOW3 (OpenRGB zones_set16); 10 bytes each:
// effect, R, G, B, speed|brightness, R2, G2, B2, colorFlags, padding.
const ZONES: [usize; 6] = [1, 11, 21, 31, 42, 53];
const ON_BOARD: usize = 74; // this board has no own onboard LEDs; the block is the sync master for the zones above
const LIGHTNING: u8 = 5;
const CUSTOM_COLOR: u8 = 0x80;
const SYNC_ONBOARD: u8 = 0x01;
const SYNC_ARGB: u8 = 0x0E;
const SYNC_PIPES: u8 = 0x30;
const SYNC_JRGB: u8 = 0x80;

/// `speed`: 0 slow, 1 medium, 2 fast. `brightness`: 0..10 (×10 %).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look { pub effect: u8, pub speed: i32, pub brightness: i32, pub color: (u8, u8, u8), pub rainbow: bool }

/// The user's own look on one zone: saved in the board. `previous` is the path of rgb-previous.bin. Returns the report now on the board.
pub fn apply(previous: &Path, zone: &LightZone, look: Look) -> Res<Vec<u8>> {
    let fx = find(look.effect)?;
    write(Some(previous), |p| set_effect(p, zone, fx, look))
}

/// A temporary look on every zone (temperature color, night off): not saved to the board's flash and not remembered for "Вернуть",
/// so frequent writes don't wear the flash and the user's own setting comes back after a power cycle.
pub fn apply_live(look: Look) -> Res<()> {
    let fx = find(look.effect)?;
    write(None, |p| set_all(p, fx, look)).map(drop)
}

/// The board's current report (to put it back later with `write_live`).
pub fn read() -> Res<Vec<u8>> {
    let (hid, length) = open()?;
    current(&hid, length).map(shown)
}

pub fn write_live(report: &[u8]) -> Res<()> {
    check(report)?;
    write(None, |p| p[..REPORT_LEN].copy_from_slice(report)).map(drop)
}

/// Back to the state the board had before the last write (and so can toggle back and forth).
pub fn undo(previous: &Path) -> Res<Vec<u8>> {
    let saved = saved(previous)?; // read before write() overwrites it with the current state
    write(Some(previous), |p| p[..REPORT_LEN].copy_from_slice(&saved))
}

fn saved(previous: &Path) -> Res<Vec<u8>> {
    if !previous.exists() {
        return Err("пока нечего возвращать".into());
    }
    let report = std::fs::read(previous).map_err(|e| e.to_string())?;
    check(&report)?;
    Ok(report)
}

fn check(report: &[u8]) -> Res<()> {
    if report.len() != REPORT_LEN || report[0] != REPORT_ID {
        return Err("сохранённое состояние битое, не восстанавливаю".into());
    }
    Ok(())
}

fn find(code: u8) -> Res<&'static Effect> {
    EFFECTS.iter().find(|e| e.code == code).ok_or("Неизвестный эффект подсветки.".into())
}

/// One effect on one zone, the others keep theirs. Edits the report read from the board in place.
fn set_effect(p: &mut [u8], zone: &LightZone, fx: &Effect, look: Look) {
    if zone.blocks.is_empty() {
        return set_all(p, fx, look);
    }
    // JRGB and the board's own LEDs run the effects above Lightning only through the master (OpenRGB SetMode).
    // shortcut: the master is one, so such an effect is shared by the board's LEDs and JRGB1; fine until both are in use.
    let via_master = fx.code > LIGHTNING && zone.sync & SYNC_ARGB == 0;
    if via_master {
        // ARGB headers still following the master keep the old look: each gets its own copy and lets go.
        for a in TARGETS.iter().filter(|t| t.blocks.len() == 1) {
            if p[ON_BOARD + 8] & a.sync & SYNC_ARGB == 0 {
                continue;
            }
            let z = a.blocks[0];
            p.copy_within(ON_BOARD..ON_BOARD + 8, z);
            p[z + 4] &= !SYNC_JRGB;
            p[z + 8] = p[z + 8] & !CUSTOM_COLOR | p[ON_BOARD + 8] & CUSTOM_COLOR;
            p[ON_BOARD + 8] &= !a.sync;
        }
        let jrgb = p[ON_BOARD + 4] & SYNC_JRGB;
        fill(p, ON_BOARD, fx, look);
        p[ON_BOARD + 4] |= jrgb;
        p[ON_BOARD + 8] |= SYNC_ONBOARD;
    }

    for &z in zone.blocks {
        fill(p, z, fx, look);
    }
    set_bits(&mut p[ON_BOARD + 8], zone.sync, via_master);
    if zone.jrgb {
        set_bits(&mut p[ON_BOARD + 4], SYNC_JRGB, via_master);
    }
}

/// One effect on every zone. Edits the report read from the board in place.
fn set_all(p: &mut [u8], fx: &Effect, look: Look) {
    for z in ZONES {
        fill(p, z, fx, look);
    }
    // The JRAINBOW headers follow the master (its flags 0x0E), so the ARGB fans show the master's look,
    // not their own zone's. Mirror the whole look (effect, colors, speed, brightness, rainbow),
    // preserving the master's own zone flags.
    fill(p, ON_BOARD, fx, look);
    let sync = fx.code > LIGHTNING;
    set_bits(&mut p[ON_BOARD + 4], SYNC_JRGB, sync);
    set_bits(&mut p[ON_BOARD + 8], SYNC_PIPES, sync);
    p[ON_BOARD + 8] |= SYNC_ONBOARD;
}

fn set_bits(byte: &mut u8, bits: u8, on: bool) {
    *byte = if on { *byte | bits } else { *byte & !bits };
}

fn fill(p: &mut [u8], z: usize, fx: &Effect, look: Look) {
    let (r, g, b) = look.color;
    let speed_bright = (look.brightness.clamp(0, 10) << 2 | if fx.has_speed { look.speed.clamp(0, 2) } else { 1 }) as u8;
    p[z..z + 8].copy_from_slice(&[fx.code, r, g, b, speed_bright, r, g, b]);
    set_bits(&mut p[z + 8], CUSTOM_COLOR, !(fx.has_rainbow && (look.rainbow || !fx.has_color)));
}

/// The controller, or its double in the tests.
trait Port {
    fn get(&self, report: &mut [u8]) -> Res<()>;
    fn set(&self, report: &[u8]) -> Res<()>;
}

impl Port for File {
    fn get(&self, report: &mut [u8]) -> Res<()> {
        let done = unsafe { HidD_GetFeature(HANDLE(self.as_raw_handle()), report.as_mut_ptr() as _, report.len() as u32) };
        if done.as_bool() { Ok(()) } else { Err("GetFeature failed.".into()) }
    }

    fn set(&self, report: &[u8]) -> Res<()> {
        let done = unsafe { HidD_SetFeature(HANDLE(self.as_raw_handle()), report.as_ptr() as _, report.len() as u32) };
        if done.as_bool() { Ok(()) } else { Err("SetFeature failed.".into()) }
    }
}

fn write(previous: Option<&Path>, edit: impl FnOnce(&mut [u8])) -> Res<Vec<u8>> {
    let (hid, length) = open()?;
    exchange(&hid, length, previous, edit)
}

fn current(hid: &impl Port, length: usize) -> Res<Vec<u8>> {
    let mut report = vec![0; length];
    report[0] = REPORT_ID;
    hid.get(&mut report)?;
    Ok(report)
}

/// With `previous` the new state is saved in the board and the old one in that file.
fn exchange(hid: &impl Port, length: usize, previous: Option<&Path>, edit: impl FnOnce(&mut [u8])) -> Res<Vec<u8>> {
    let mut old = current(hid, length)?;
    if let Some(path) = previous {
        std::fs::write(path, &old[..REPORT_LEN]).map_err(|e| e.to_string())?;
    }
    let mut next = old.clone();
    edit(&mut next);
    next[SAVE_BYTE] = previous.is_some() as u8;
    if previous.is_some() {
        // Like MSI's own app: send the old state, then the new one; save flag = keep it in the board's flash.
        old[SAVE_BYTE] = 1;
        hid.set(&old)?;
    }
    hid.set(&next)?;
    next[SAVE_BYTE] = 0; // the flag is a command, not part of the look
    Ok(shown(next))
}

fn shown(mut report: Vec<u8>) -> Vec<u8> {
    report.truncate(REPORT_LEN);
    report
}

/// The controller and the length of its feature report.
fn open() -> Res<(File, usize)> {
    let (path, length) = paths().into_iter().find_map(|path| {
        // Without any access rights: only to ask who it is.
        let device = OpenOptions::new().access_mode(0).share_mode(3).open(&path).ok()?;
        let handle = HANDLE(device.as_raw_handle());
        let mut who = HIDD_ATTRIBUTES { Size: size_of::<HIDD_ATTRIBUTES>() as u32, ..Default::default() };
        let found = unsafe { HidD_GetAttributes(handle, &mut who) }.as_bool() && (who.VendorID, who.ProductID) == (0x1462, 0x7D86);
        found.then(|| (path, feature_length(handle)))
    }).ok_or("контроллер Mystic Light 1462:7D86 не найден")?;
    let length = length.ok_or("Failed to get info.")?;
    if length < REPORT_LEN {
        return Err(format!("неожиданная длина отчёта {length}, ничего не трогаю"));
    }
    let hid = OpenOptions::new().read(true).write(true).share_mode(3).open(&path).map_err(|_| format!("Unable to open HID class device ({path})."))?;
    Ok((hid, length))
}

fn feature_length(device: HANDLE) -> Option<usize> {
    unsafe {
        let mut data = PHIDP_PREPARSED_DATA::default();
        if !HidD_GetPreparsedData(device, &mut data).as_bool() {
            return None;
        }
        let mut caps = HIDP_CAPS::default();
        let status = HidP_GetCaps(data, &mut caps);
        _ = HidD_FreePreparsedData(data);
        (status == HIDP_STATUS_SUCCESS).then_some(caps.FeatureReportByteLength as usize)
    }
}

/// Every HID interface present, in the order of Windows.
fn paths() -> Vec<String> {
    let mut paths = vec![];
    unsafe {
        let hid = HidD_GetHidGuid();
        let Ok(set) = SetupDiGetClassDevsW(Some(&hid), PCWSTR::null(), HWND::default(), DIGCF_DEVICEINTERFACE | DIGCF_PRESENT) else { return paths };
        let set = Owned::new(set);
        let mut item = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
        while SetupDiEnumDeviceInterfaces(*set, None, &hid, paths.len() as u32, &mut item).is_ok() {
            let mut buffer = [0u32; 512]; // the size of the structure, then the path
            buffer[0] = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let known = SetupDiGetDeviceInterfaceDetailW(*set, &item, Some(buffer.as_mut_ptr() as _), size_of_val(&buffer) as u32, None, None).is_ok();
            // An empty path cannot be opened: the count above goes on.
            paths.push(if known { PCWSTR(buffer[1..].as_ptr() as _).to_string().unwrap_or_default() } else { String::new() });
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn fx(name: &str) -> &'static Effect {
        EFFECTS.iter().find(|e| e.name == name).unwrap()
    }

    fn target(id: &str) -> &'static LightZone {
        TARGETS.iter().find(|z| z.id == id).unwrap()
    }

    fn set(p: &mut [u8], id: &str, name: &str, speed: i32, brightness: i32, color: (u8, u8, u8), rainbow: bool) {
        set_effect(p, target(id), fx(name), Look { effect: fx(name).code, speed, brightness, color, rainbow });
    }

    #[test]
    fn one_effect_everywhere() {
        let mut p = vec![0; REPORT_LEN];
        p[0] = REPORT_ID;
        (p[74 + 4], p[74 + 8]) = (0x28, 0x81); // as the board had it
        set(&mut p, "all", "Статичный", 2, 10, (255, 16, 0), true);
        assert_eq!(p[0], 0x52);
        assert_eq!((&p[1..6], p[9]), (&[1, 255, 16, 0, 0x29][..], 0x80), "what MSI writes");
        assert_eq!((p[53], p[54], p[62]), (1, 255, 0), "JRAINBOW3");
        assert_eq!((p[74..82].to_vec(), p[82]), (p[31..39].to_vec(), 0x81));
        let mut red = p.clone();
        red[82] = 0x3F;
        set(&mut red, "all", "Статичный", 1, 4, (255, 0, 0), false);
        assert_eq!(red[74..83], [1, 0xFF, 0, 0, 0x11, 0xFF, 0, 0, 0x8F], "red at 40 % on MEG Z790 ACE");

        set(&mut p, "all", "Радужная волна", 0, 5, (1, 2, 3), false);
        assert_eq!((p[1], p[5], p[9] & 0x80), (26, 5 << 2, 0));
        // JRAINBOW1-3 follow the onboard block on this board: it needs the whole look, not only the effect code.
        assert_eq!((p[74], p[78], p[82]), (26, 5 << 2 | 0x80, 0x31));

        set(&mut p, "all", "Дыхание", 2, 10, (0, 0, 255), true);
        assert_eq!((p[1], p[4], p[5], p[9] & 0x80), (2, 255, 0x2A, 0x80), "no rainbow, its own color");
        assert_eq!((p[74..82].to_vec(), p[77], p[82]), (p[31..39].to_vec(), 255, 0x81), "the master lets go");

        set(&mut p, "all", "Выключено", 1, 10, (9, 9, 9), false);
        assert!(ZONES.iter().all(|&z| p[z] == 0));
    }

    #[test]
    fn one_zone() {
        let mut p = vec![0; REPORT_LEN];
        p[82] |= 0x0E; // as MSI Center leaves it: the ARGB headers follow the master
        set(&mut p, "all", "Метеор", 1, 10, (0, 255, 0), false);
        set(&mut p, "fans", "Статичный", 1, 10, (255, 0, 0), false);
        assert!([31, 42, 53].iter().all(|&z| p[z] == 1 && p[z + 1] == 255) && p[82] & 0x0E == 0, "the fans have their own block");
        assert!(p[74] == 7 && p[11] == 7 && p[82] & 0x30 == 0x30 && p[78] & 0x80 != 0, "the board and the strip keep the meteor");

        set(&mut p, "board", "Дыхание", 1, 10, (0, 0, 255), false);
        assert!(p[11] == 2 && p[21] == 2 && p[82] & 0x30 == 0 && p[74] == 7 && p[1] == 7 && p[78] & 0x80 != 0, "a simple effect from its own block");

        set(&mut p, "all", "Статичный", 1, 10, (255, 255, 255), false);
        p[82] |= 0x04; // JARGB2 follows the master again
        set(&mut p, "board", "Радужная волна", 2, 10, (0, 0, 0), false);
        assert!(p[74] == 26 && p[82] & 0x35 == 0x31 && p[11] == 26, "a complex effect goes through the master");
        assert!(p[42] == 1 && p[43] == 255 && p[46] & 0x80 == 0 && p[50] & 0x80 != 0, "the header that followed the master keeps its look");

        set(&mut p, "jrgb1", "Статичный", 1, 10, (1, 2, 3), false);
        assert!(p[1] == 1 && p[2] == 1 && p[78] & 0x80 == 0 && p[74] == 26 && p[82] & 0x30 == 0x30, "the board keeps the wave");

        set(&mut p, "all", "Метеор", 1, 10, (0, 255, 0), false);
        p[82] |= 0x0E;
        set(&mut p, "all", "Статичный", 1, 8, (40, 50, 60), false);
        assert!([1, 11, 21, 31, 42, 53, 74].iter().all(|&z| p[z..z + 4] == [1, 40, 50, 60]), "the landscape: one color everywhere");
    }

    struct Board { state: Vec<u8>, sent: RefCell<Vec<Vec<u8>>> }

    impl Port for Board {
        fn get(&self, report: &mut [u8]) -> Res<()> {
            assert_eq!(report[0], REPORT_ID);
            report.copy_from_slice(&self.state);
            Ok(())
        }
        fn set(&self, report: &[u8]) -> Res<()> {
            self.sent.borrow_mut().push(report.to_vec());
            Ok(())
        }
    }

    #[test]
    fn what_the_board_is_sent() {
        let folder = std::env::temp_dir().join(format!("pulse-lighting-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("rgb-previous.bin");
        assert_eq!(saved(&file).unwrap_err(), "пока нечего возвращать");

        // A report longer than the known part goes back whole.
        let mut state: Vec<u8> = (0..190).collect();
        state[0] = REPORT_ID;
        let board = Board { state: state.clone(), sent: Default::default() };
        let now = exchange(&board, 190, Some(&file), |p| p[1] = 77).unwrap();
        assert_eq!(saved(&file).unwrap(), state[..REPORT_LEN]);
        let (mut old, mut next) = (state.clone(), state.clone());
        (old[184], next[184], next[1]) = (1, 1, 77);
        assert_eq!(board.sent.take(), [old, next.clone()]);
        next[184] = 0;
        assert_eq!(now, next[..REPORT_LEN]);

        std::fs::write(&file, b"kept").unwrap();
        exchange(&board, 190, None, |p| p[1] = 77).unwrap();
        assert_eq!(board.sent.take(), [next], "one report, no save flag");
        assert_eq!(std::fs::read(&file).unwrap(), b"kept");

        assert_eq!(saved(&file).unwrap_err(), "сохранённое состояние битое, не восстанавливаю");
        std::fs::write(&file, [0; REPORT_LEN]).unwrap();
        assert!(saved(&file).is_err(), "a wrong report id");
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(exchange(&board, 190, Some(&file), |_| {}).is_err() && board.sent.take().is_empty(), "no copy of the old state: nothing is sent");
    }
}
