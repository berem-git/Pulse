//! Profiles of other programs for «Видеокарта», in both directions: the slots of MSI Afterburner and the file AMD Adrenalin exports.
//! What the numbers of Adrenalin mean was learnt from RadTune (MIT). Not yet checked on a real Radeon.
use crate::fans::{interp, normal_curve, parse};
use crate::shared::{Res, running};
use crate::tuning::{Limits, Profile, plan};
use std::fs;
use std::path::{Path, PathBuf};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

/// The file of this card and the text of the file with the settings of the program itself.
/// `pci`: "VEN_10DE&DEV_2C05&SUBSYS_…", Afterburner keeps a file for every card it has seen.
fn files(pci: &str) -> Res<(PathBuf, String)> {
    let folder: String = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\WOW6432Node\MSI\Afterburner")
        .and_then(|key| key.get_value("InstallDir")).map_err(|_| "MSI Afterburner не установлен")?;
    let folder = PathBuf::from(folder).join("Profiles");
    let files = fs::read_dir(&folder).map_err(|_| "у MSI Afterburner нет папки с профилями")?;
    let own = files.flatten().map(|file| file.path()).find(|path| {
        path.file_name().is_some_and(|name| !pci.is_empty() && name.to_string_lossy().to_ascii_uppercase().starts_with(&format!("{pci}&")))
    }).ok_or("в MSI Afterburner нет профилей для этой видеокарты")?;
    Ok((own, fs::read(folder.join("MSIAfterburner.cfg")).map(|text| String::from_utf8_lossy(&text).into_owned()).unwrap_or_default()))
}

fn read(file: &Path) -> Res<String> {
    fs::read_to_string(file).map_err(|e| format!("профили MSI Afterburner не читаются: {e}"))
}

/// `curve`: mV and MHz of the points of the card.
pub fn afterburner(pci: &str, curve: &[[i32; 2]]) -> Res<Vec<Profile>> {
    let (own, shared) = files(pci)?;
    let list = from_afterburner(&read(&own)?, &shared, curve);
    if list.is_empty() { Err("в MSI Afterburner нет сохранённых профилей".into()) } else { Ok(list) }
}

fn section<'a>(text: &'a str, name: &str) -> Vec<(&'a str, &'a str)> {
    text.lines().map(str::trim).skip_while(|line| line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) != Some(name)).skip(1)
        .take_while(|line| !line.starts_with('[')).filter_map(|line| line.split_once('=')).collect()
}

/// Hexadecimal bytes as the 32-bit words they are.
fn words(hex: &str) -> Option<Vec<u32>> {
    let bytes = hex.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    Some(bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

fn from_afterburner(profiles: &str, shared: &str, curve: &[[i32; 2]]) -> Vec<Profile> {
    let fan = shared_fan(shared);
    let slots = (1..=5).map(|i| (format!("Profile{i}"), format!("Afterburner {i}"))).chain([("Startup".into(), "Afterburner, при запуске".into())]);
    let mut list: Vec<Profile> = vec![];
    for (slot, name) in slots {
        if let Some(profile) = slot_profile(&section(profiles, &slot), &fan, curve) && !list.iter().any(|p| same(p, &profile)) {
            list.push(Profile { name, ..profile });
        }
    }
    list
}

/// The curve of the fans in Afterburner: there is one for all its slots. "": it leaves them to the driver.
fn shared_fan(shared: &str) -> String {
    let settings = section(shared, "Settings");
    let automatic = settings.contains(&("SwAutoFanControl", "1"));
    settings.iter().find(|s| automatic && s.0 == "SwAutoFanControlCurve").and_then(|s| fan_curve(&words(s.1)?)).unwrap_or_default()
}

/// What the five slots hold: None is an empty one, Some(None) something Pulse cannot read.
pub fn slots(pci: &str, curve: &[[i32; 2]]) -> Res<Vec<Option<Option<Profile>>>> {
    let (own, shared) = files(pci)?;
    let (text, fan) = (read(&own)?, shared_fan(&shared));
    Ok((1..=5).map(|i| {
        let slot = section(&text, &format!("Profile{i}"));
        let taken = slot.iter().any(|(key, value)| ["CoreClkBoost", "MemClkBoost", "VFCurve", "PowerLimit"].contains(key) && !value.is_empty());
        taken.then(|| slot_profile(&slot, &fan, curve))
    }).collect())
}

/// Afterburner has its settings in memory: open, it would not see the new ones or write over them.
fn closed() -> Res<()> {
    if running(|name| name.eq_ignore_ascii_case("MSIAfterburner.exe")) { Err("Сначала закройте MSI Afterburner через значок в трее: пока он открыт, он может стереть новый профиль.".into()) } else { Ok(()) }
}

/// Writes the profile into a slot, 1 to 5. The file as it was is kept at `backup`. True: the fans are to be set in Afterburner by hand.
pub fn to_afterburner(pci: &str, profile: &Profile, slot: usize, curve: &[[i32; 2]], stock: &[[i32; 2]], backup: &Path) -> Res<bool> {
    if !(1..=5).contains(&slot) {
        return Err("в MSI Afterburner пять ячеек".into());
    }
    closed()?;
    let (own, shared) = files(pci)?;
    let old = read(&own)?;
    let text = with_slot(&old, &format!("Profile{slot}"), profile, curve, stock)?;
    fs::write(backup, &old).map_err(|e| format!("копия профилей Afterburner не сохранилась: {e}"))?;
    let new = own.with_extension("pulse");
    fs::write(&new, text).and_then(|()| fs::rename(&new, &own)).map_err(|e| format!("профиль не записался: {e}"))?;
    Ok(steady(&profile.fan).is_none() && profile.fan != shared_fan(&shared))
}

/// The speed of a curve with one point.
fn steady(fan: &str) -> Option<i32> {
    parse(fan).ok().filter(|curve| curve.len() == 1).map(|curve| curve[0][1].round() as i32)
}

fn with_slot(text: &str, slot: &str, profile: &Profile, curve: &[[i32; 2]], stock: &[[i32; 2]]) -> Res<String> {
    // Afterburner's own numbers of the points where it has them, among them what follows the points on some cards.
    let sample = ["Startup", "Profile1", "Profile2", "Profile3", "Profile4", "Profile5", "Defaults"].iter().find_map(|name| {
        let words = words(section(text, name).iter().find(|s| s.0 == "VFCurve")?.1)?;
        offsets(&words, curve).map(|_| words)
    });
    let factory: Vec<[i32; 2]> = match &sample {
        _ if stock.len() == curve.len() => stock.to_vec(),
        Some(words) => words[3..].chunks_exact(3).take(curve.len()).map(|p| [p[0], p[1]].map(|v| f32::from_bits(v).round() as i32)).collect(),
        None => return Err("заводская кривая ещё неизвестна: один раз нажмите «Применить» и попробуйте снова".into()),
    };
    let deltas = if profile.points.is_empty() { plan(&factory, profile.cap, profile.core)? } else { profile.points.clone() };
    if deltas.len() != curve.len() {
        return Err("профиль сохранён на другой карте".into());
    }
    let mut words = sample.unwrap_or_else(|| {
        // Up to RTX 40 the points are 6.25 mV apart, the driver's answer was cut to whole ones.
        let exact = |mv: i32| (mv as f32 / 6.25).ceil() * 6.25;
        let fine = curve.iter().all(|p| exact(p[0]) as i32 == p[0]);
        let mut words = vec![0; VF_WORDS.max(3 + curve.len() * 3)];
        (words[0], words[1]) = (0x20000, curve.len() as u32);
        for (point, own) in words[3..].chunks_exact_mut(3).zip(&factory) {
            (point[0], point[1]) = ((if fine { exact(own[0]) } else { own[0] as f32 }).to_bits(), (own[1] as f32).to_bits());
        }
        words
    });
    for (point, &delta) in words[3..].chunks_exact_mut(3).zip(&deltas) {
        point[2] = (delta as f32 / 1000.0).to_bits();
    }
    let hex: String = words.iter().flat_map(|w| w.to_le_bytes()).map(|b| format!("{b:02X}")).collect();
    let even = profile.points.is_empty() && profile.cap == 0;
    let steady = steady(&profile.fan);
    let mut lines = vec![("Format", "2".to_string()), ("PowerLimit", profile.power.to_string()), ("CoreClkBoost", if even { profile.core * 1000 } else { BENT }.to_string()), ("VFCurve", hex),
        ("MemClkBoost", (profile.memory * 1000).to_string()), ("FanMode", (steady.is_none() as i32).to_string()), ("CoreVoltageBoost", "0".into())];
    lines.extend(steady.map(|speed| ("FanSpeed", speed.to_string())));
    Ok(changed(text, slot, &lines))
}

/// Words of a curve in the file of Afterburner, zeros behind the points.
const VF_WORDS: usize = 806;
/// What Afterburner writes as the clock when there is a curve.
const BENT: i32 = -502_296;

/// The section with these lines, the other ones and the other sections stay.
fn changed(text: &str, name: &str, lines: &[(&str, String)]) -> String {
    let (mut inside, mut found, mut out) = (false, false, Vec::<String>::new());
    let add = |out: &mut Vec<String>| out.extend(lines.iter().map(|(key, value)| format!("{key}={value}")));
    for line in text.lines() {
        if let Some(section) = line.trim().strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = section == name;
            out.push(line.into());
            if inside && !found {
                found = true;
                add(&mut out);
            }
        } else if !inside || !line.split_once('=').is_some_and(|(key, _)| lines.iter().any(|l| l.0 == key.trim())) {
            out.push(line.into());
        }
    }
    if !found {
        out.push(format!("[{name}]"));
        add(&mut out);
    }
    out.join("\r\n") + "\r\n"
}

/// The same settings, whatever the profiles are called.
pub fn same(a: &Profile, b: &Profile) -> bool {
    let bare = |p: &Profile| Profile { id: String::new(), name: String::new(), ..p.clone() };
    bare(a) == bare(b)
}

/// None: an empty slot, or a curve that does not belong to this card.
fn slot_profile(slot: &[(&str, &str)], fan: &str, curve: &[[i32; 2]]) -> Option<Profile> {
    let value = |key: &str| slot.iter().find(|s| s.0 == key).map(|s| s.1).filter(|v| !v.is_empty());
    let number = |key: &str| value(key).and_then(|v| v.parse::<i32>().ok());
    let mut p = Profile { memory: number("MemClkBoost").unwrap_or(0) / 1000, power: number("PowerLimit").unwrap_or(100), ..Default::default() };
    match value("VFCurve") {
        // With a curve CoreClkBoost is only a sign that there is one.
        Some(hex) => {
            let points = offsets(&words(hex)?, curve)?;
            if points[1..].iter().all(|&d| d == points[1]) { p.core = points[1] / 1000 } else { p.points = points }
        }
        None => p.core = number("CoreClkBoost")? / 1000,
    }
    p.fan = if number("FanMode") == Some(0) { number("FanSpeed").map_or(String::new(), |speed| format!("40:{}", speed.clamp(0, 100))) } else { fan.into() };
    Some(p)
}

/// Three words of a header, the second is the count, then mV, the factory MHz and the offset in MHz of every point. The answer is in kHz.
fn offsets(words: &[u32], curve: &[[i32; 2]]) -> Option<Vec<i32>> {
    let points: Vec<[f32; 3]> = words.get(3..)?.chunks_exact(3).take(words[1] as usize).map(|p| [p[0], p[1], p[2]].map(f32::from_bits)).collect();
    let fits = points.len() == curve.len() && points.len() > 1 && points.iter().zip(curve).all(|(p, own)| (p[0] - own[0] as f32).abs() < 2.0 && p[2].abs() < 5000.0);
    // The first point has no offset in the driver.
    fits.then(|| points.iter().enumerate().map(|(i, p)| if i == 0 { 0 } else { (p[2] * 1000.0).round() as i32 }).collect())
}

/// Two words of a header, the second is the count, one word more, then °C and % of every point.
fn fan_curve(words: &[u32]) -> Option<String> {
    let points = words.get(3..)?.chunks_exact(2).take(words[1] as usize).map(|p| {
        let [degrees, percent] = [p[0], p[1]].map(|v| f32::from_bits(v).round() as i32);
        format!("{degrees}:{percent}")
    });
    normal_curve(&points.collect::<Vec<_>>().join(" ")).ok()
}

fn own_card<'a>(xml: &'a str, pci: &str) -> Res<&'a str> {
    let gpu = xml.split_once("<GPU").map(|parts| parts.1).ok_or("это не профиль настройки из AMD Adrenalin")?;
    let device = attribute(gpu.split('>').next().unwrap_or_default(), "DevID").unwrap_or_default().to_ascii_uppercase();
    if !device.is_empty() && !pci.is_empty() && !pci.contains(&format!("DEV_{device}")) {
        return Err("этот профиль сохранён на другой видеокарте".into());
    }
    Ok(gpu)
}

/// The export of Adrenalin with the numbers of the profile, and what could not be put there. The export has to be one of the factory settings:
/// it shows how this card writes them, and its voltage is the factory one.
pub fn to_adrenalin(xml: &str, pci: &str, p: &Profile, limits: &Limits, top: i32) -> Res<(String, Vec<&'static str>)> {
    let gpu = own_card(xml, pci)?;
    let mut parts: Vec<String> = gpu.split("<FEATURE").map(String::from).collect();
    let mut lost = vec![];
    let state = |part: &str| part.split("<STATE ").skip(1).find(|s| attribute(s, "ID") == Some("0")).and_then(|s| attribute(s, "Value")?.parse::<i32>().ok());
    // None: the card has another way to write it.
    let mut put = |wanted: &str, title: &'static str, asked: bool, numbers: &dyn Fn(i32) -> Option<Vec<(usize, i32)>>| {
        let part = parts.iter_mut().skip(1).find(|f| attribute(f.split('>').next().unwrap_or_default(), "ID") == Some(wanted));
        let done = part.and_then(|part| {
            let numbers = if asked { numbers(state(part)?)? } else { vec![] };
            *part = feature_with(part, asked, &numbers)?;
            Some(())
        });
        if asked && done.is_none() {
            lost.push(title);
        }
    };
    put("3", "лимит мощности", p.power != 100, &|_| Some(vec![(0, p.power - 100)]));
    put("12", "напряжение", p.volts != 0, &|now| Some(vec![(0, if top > 0 && now > 0 { top + p.volts } else if now > 500 { now + p.volts } else if now <= 0 { p.volts } else { return None })]));
    put("26", "частоту ядра", p.core != 0, &|_| Some(vec![(4, limits.core_clock + p.core)]));
    put("5", "частоту памяти", p.memory != 0, &|now| {
        // On some cards Adrenalin shows twice the clock of the driver.
        let twice = if now > limits.memory_clock * 3 / 2 { 2 } else { 1 };
        Some(vec![(0, (limits.memory_clock + p.memory) * twice)])
    });
    put("22", "кривую кулеров", !p.fan.is_empty(), &|_| {
        let curve = parse(&p.fan).ok()?;
        // Adrenalin has exactly five points.
        let (first, last) = (curve[0][0], curve[curve.len() - 1][0]);
        let last = last.max(first + 20.0);
        let five: Vec<[f32; 2]> = if curve.len() == 5 { curve } else { (0..5).map(|i| { let t = (first + (last - first) * i as f32 / 4.0).round(); [t, interp(&curve, t)] }).collect() };
        Some(five.iter().flatten().enumerate().map(|(i, v)| (i, v.round() as i32)).collect())
    });
    let head = &xml[..xml.len() - gpu.len()];
    Ok((format!("{head}{}", parts.join("<FEATURE")), lost))
}

/// The text of one feature switched on or off, with other values of its states.
fn feature_with(part: &str, on: bool, numbers: &[(usize, i32)]) -> Option<String> {
    let (tag, rest) = part.split_once('>')?;
    let old = attribute(tag, "Enabled")?;
    let word = match (old.starts_with(['0', '1']), on) { (true, true) => "1", (true, false) => "0", (false, true) => "True", (false, false) => "False" };
    let tag = tag.replacen(&format!("Enabled=\"{old}\""), &format!("Enabled=\"{word}\""), 1);
    let mut states: Vec<String> = rest.split("<STATE ").map(String::from).collect();
    for (id, value) in numbers {
        let state = states.iter_mut().skip(1).find(|s| attribute(s, "ID") == Some(&id.to_string()))?;
        *state = state.replacen(&format!("Value=\"{}\"", attribute(state, "Value")?), &format!("Value=\"{value}\""), 1);
    }
    Some(format!("{tag}>{}", states.join("<STATE ")))
}

/// The profile and what could not be taken over. `top`: mV of the fastest factory point, 0 when the driver does not tell it.
pub fn adrenalin(xml: &str, pci: &str, limits: &Limits, top: i32) -> Res<(Profile, Vec<&'static str>)> {
    let gpu = own_card(xml, pci)?;
    // Every export has all the settings, those the user has not switched on hold old numbers.
    let feature = |wanted: &str| gpu.split("<FEATURE").skip(1).find(|f| {
        let tag = f.split('>').next().unwrap_or_default();
        attribute(tag, "ID") == Some(wanted) && matches!(attribute(tag, "Enabled"), Some("True" | "1"))
    });
    let state = |feature: &str, wanted: usize| feature.split("<STATE ").skip(1).find(|s| attribute(s, "ID") == Some(&wanted.to_string())).and_then(|s| attribute(s, "Value")?.parse::<i32>().ok());
    let inside = |value: i32, [least, most]: [i32; 2]| Some(value).filter(|v| (least..=most).contains(v));
    let (mut p, mut lost, mut found) = (Profile { name: "Из Adrenalin".into(), ..Default::default() }, vec![], false);
    let mut take = |wanted: &str, title: &'static str, set: &mut dyn FnMut(&str) -> Option<()>| if let Some(feature) = feature(wanted) {
        found = true;
        if set(feature).is_none() {
            lost.push(title);
        }
    };
    take("3", "лимит мощности", &mut |f| { p.power = inside(100 + state(f, 0)?, limits.percent())?; Some(()) });
    take("12", "напряжение", &mut |f| {
        // Millivolts themselves up to RX 7000, an offset from RX 9000 on.
        let volts = state(f, 0)?;
        p.volts = inside(if volts <= 0 { volts } else if top > 0 { volts - top } else { return None }, limits.volts.unwrap_or_default())?;
        Some(())
    });
    take("26", "частоту ядра", &mut |f| {
        let clock = state(f, 4)?; // 0: left as it is
        p.core = if clock == 0 { 0 } else { inside(clock - limits.core_clock, limits.core)? };
        Some(())
    });
    take("5", "частоту памяти", &mut |f| {
        // On some cards Adrenalin shows twice the clock of the driver.
        let clock = state(f, 0)?;
        p.memory = [clock, clock / 2].into_iter().find_map(|clock| inside(clock - limits.memory_clock, limits.memory))?;
        Some(())
    });
    take("22", "кривую кулеров", &mut |f| {
        limits.fan?;
        let points = (0..5).map(|i| Some(format!("{}:{}", state(f, i * 2)?, state(f, i * 2 + 1)?))).collect::<Option<Vec<_>>>()?;
        p.fan = normal_curve(&points.join(" ")).ok()?;
        Some(())
    });
    if found { Ok((p, lost)) } else { Err("в этом файле нет включённых настроек, которые понимает Pulse".into()) }
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_once(&format!("{name}=\""))?.1.split('"').next()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::Card;

    const CURVE: [[i32; 2]; 4] = [[450, 210], [800, 2000], [850, 2200], [900, 2350]];

    fn hex(words: &[u32]) -> String {
        words.iter().flat_map(|w| w.to_le_bytes()).map(|b| format!("{b:02X}")).collect()
    }

    fn curve(offsets: [f32; 4]) -> String {
        let points = CURVE.iter().zip(offsets).flat_map(|(p, offset)| [p[0] as f32, p[1] as f32, offset].map(f32::to_bits));
        hex(&[0x20000, 4, 0].into_iter().chain(points).collect::<Vec<_>>())
    }

    #[test]
    fn afterburner_slots_become_profiles() {
        let slot = |name: &str, curve: &str, more: &str| format!("[{name}]\r\nFormat=2\r\nPowerLimit=90\r\nCoreClkBoost=-502296\r\nVFCurve={curve}\r\nMemClkBoost=1500000\r\nFanMode=1\r\nFanSpeed=36\r\n{more}");
        let bent = curve([0.0, 300.0, 200.5, -150.0]);
        let text = [slot("Startup", &bent, ""), slot("Profile1", &bent, ""), slot("Profile2", &curve([120.0; 4]), ""),
            "[Profile3]\r\nFormat=2\r\nPowerLimit=\r\nCoreClkBoost=\r\nVFCurve=\r\nMemClkBoost=\r\nFanMode=\r\n".into(),
            "[Profile4]\r\nPowerLimit=100\r\nCoreClkBoost=60000\r\nMemClkBoost=0\r\nFanMode=0\r\nFanSpeed=55\r\n".into()].concat();
        let fans = hex(&[0x10000, 2, 0].into_iter().chain([40f32, 30.0, 70.0, 60.0, 0.0, 0.0].map(f32::to_bits)).collect::<Vec<_>>());
        let list = from_afterburner(&text, &format!("[Settings]\r\nSwAutoFanControl=1\r\nSwAutoFanControlCurve={fans}\r\n"), &CURVE);
        assert_eq!(list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Afterburner 1", "Afterburner 2", "Afterburner 4"]);
        assert_eq!((&list[0].points[..], list[0].core, list[0].memory, list[0].power, list[0].fan.as_str()), (&[0, 300_000, 200_500, -150_000][..], 0, 1500, 90, "40:30 70:60"));
        assert_eq!((list[1].points.len(), list[1].core), (0, 120));
        assert_eq!((list[2].core, list[2].fan.as_str()), (60, "40:55"));
        // A curve of another card, or a broken one.
        assert!(from_afterburner(&slot("Profile1", &bent, ""), "", &CURVE[..3]).is_empty());
        assert!(from_afterburner(&slot("Profile1", "0000", ""), "", &CURVE).is_empty());
        assert!(from_afterburner(&slot("Profile1", "привет", ""), "", &CURVE).is_empty());
    }

    /// The file of Afterburner on this PC, changed only in memory.
    #[test]
    #[ignore]
    fn the_real_file_takes_a_profile() {
        let mut card = crate::geforce::GeForce::open().unwrap();
        let (pci, curve) = (card.pci(), card.state().unwrap().curve);
        let (own, shared) = files(&pci).unwrap();
        let text = read(&own).unwrap();
        for (i, profile) in from_afterburner(&text, &shared, &curve).iter().enumerate() {
            let new = with_slot(&text, "Profile5", profile, &curve, &[]).unwrap();
            assert!(same(&slot_profile(&section(&new, "Profile5"), &shared_fan(&shared), &curve).unwrap(), profile));
            let hex = |slot: &str| words(section(&new, slot).iter().find(|s| s.0 == "VFCurve").unwrap().1).unwrap();
            let (made, theirs) = (hex("Profile5"), hex(&format!("Profile{}", i + 1)));
            let furthest = (0..curve.len()).map(|p| (f32::from_bits(made[5 + p * 3]) - f32::from_bits(theirs[5 + p * 3])).abs()).fold(0.0, f32::max);
            println!("{}: {} words as {}, offsets differ by up to {furthest} MHz, the head {:?}", profile.name, made.len(), theirs.len(), made[..3] == theirs[..3]);
            assert!(made.len() == theirs.len() && furthest < 0.01);
            let others = |text: &str| text.lines().filter(|l| l.starts_with('[')).filter(|l| *l != "[Profile5]").map(|l| format!("{l}{:?}", section(text, &l[1..l.len() - 1]))).collect::<Vec<_>>();
            assert_eq!(others(&new), others(&text));
        }
    }

    #[test]
    fn a_profile_goes_into_a_slot_and_comes_back() {
        // Five points: two have to stay above the cap.
        let own = [[450, 210], [800, 2000], [850, 2200], [900, 2350], [950, 2500]];
        let text = "[Startup]\r\nFormat=2\r\n[Profile1]\r\nPowerLimit=90\r\nCoreClkBoost=60000\r\n[Profile3]\r\nFormat=2\r\nPowerLimit=\r\nVFCurve=\r\nCoreVoltageBoost=100\r\nThermalLimit=\r\n[Settings]\r\nCaptureDefaults=0\r\n";
        let back = |text: &str, slot: &str| slot_profile(&section(text, slot), "", &own).unwrap();
        let bent = Profile { points: vec![0, 300_000, 200_500, -150_000, -150_000], memory: 3000, power: 95, ..Default::default() };
        let new = with_slot(text, "Profile3", &bent, &own, &own).unwrap();
        assert!(same(&back(&new, "Profile3"), &bent));
        assert_eq!((section(&new, "Profile1"), section(&new, "Settings")), (section(text, "Profile1"), section(text, "Settings")));
        let slot = section(&new, "Profile3");
        assert!(slot.contains(&("CoreVoltageBoost", "0")) && slot.contains(&("ThermalLimit", "")) && slot.iter().filter(|s| s.0 == "PowerLimit").count() == 1);
        assert_eq!(slot.iter().find(|s| s.0 == "VFCurve").unwrap().1.len(), 3224 * 2);
        // A cap becomes the curve Pulse would write. Its points are now a sample: the factory curve need not be known.
        let capped = Profile { cap: 850, core: 100, ..Default::default() };
        let next = with_slot(&new, "Profile5", &capped, &own, &[]).unwrap();
        assert_eq!(back(&next, "Profile5").points, plan(&own, 850, 100).unwrap());
        assert!(same(&back(&next, "Profile3"), &bent) && with_slot(text, "Profile3", &capped, &own, &[]).is_err());
        let even = Profile { core: 60, fan: "40:55".into(), ..Default::default() };
        let last = with_slot(text, "Profile2", &even, &own, &own).unwrap();
        assert!(same(&back(&last, "Profile2"), &even) && section(&last, "Profile2").contains(&("CoreClkBoost", "60000")));
        assert!(with_slot(text, "Profile2", &Profile { points: vec![0; 4], ..Default::default() }, &own, &own).is_err());
    }

    #[test]
    fn a_profile_goes_into_an_export_and_comes_back() {
        let limits = Limits { core: [-1000, 500], core_clock: 2509, memory: [-100, 75], memory_clock: 1000, power: [90_000, 100_000, 115_000], fan: Some([0, 100]), volts: Some([-200, 0]), ..Default::default() };
        let (pci, fans) = ("PCI_VEN_1002&DEV_73AF", [30, 15, 50, 32, 61, 49, 72, 66, 80, 100, 0]);
        let factory = export(&[(3, false, &[0]), (26, false, &[0, 0, 0, 500, 2509, 0]), (12, false, &[1175]), (5, false, &[2000, 0]), (22, false, &fans)]);
        let p = Profile { volts: -50, core: 100, memory: 50, power: 110, fan: "30:15 50:32 61:49 72:66 80:90".into(), ..Default::default() };
        let (text, lost) = to_adrenalin(&factory, pci, &p, &limits, 0).unwrap();
        assert!(lost.is_empty() && text.starts_with("<?xml") && text.ends_with("</GPU></SYSTEM>") && text.contains("Value=\"1125\""));
        assert!(same(&adrenalin(&text, pci, &limits, 1175).unwrap().0, &p));
        // What the profile leaves alone is switched off, a curve of another length becomes five points.
        let quiet = Profile { fan: "40:30 80:70".into(), ..Default::default() };
        let (text, _) = to_adrenalin(&text, pci, &quiet, &limits, 0).unwrap();
        assert_eq!(adrenalin(&text, pci, &limits, 1175).unwrap().0, Profile { name: "Из Adrenalin".into(), fan: "40:30 50:40 60:50 70:60 80:70".into(), ..Default::default() });
        // RX 9000 has offsets.
        let offsets = export(&[(12, false, &[0]), (26, false, &[0, 0, 0, 0, 0])]);
        let new = Limits { core_clock: 0, ..limits.clone() };
        let (text, lost) = to_adrenalin(&offsets, pci, &p, &new, 0).unwrap();
        assert_eq!(lost, ["лимит мощности", "частоту памяти", "кривую кулеров"]);
        let back = adrenalin(&text, pci, &new, 0).unwrap().0;
        assert_eq!((back.volts, back.core), (-50, 100));
        assert!(to_adrenalin(&factory, "PCI_VEN_1002&DEV_7550", &p, &limits, 0).is_err() && to_adrenalin("<html>", pci, &p, &limits, 0).is_err());
    }

    fn export(features: &[(u32, bool, &[i32])]) -> String {
        let list = features.iter().map(|(id, on, states)| {
            let states: String = states.iter().enumerate().map(|(i, v)| format!("<STATE ID=\"{i}\" Enabled=\"False\" Value=\"{v}\"/>\n")).collect();
            format!("<FEATURE ID=\"{id}\" Enabled=\"{}\">\n<STATES>\n{states}</STATES></FEATURE>\n", if *on { "True" } else { "False" })
        }).collect::<String>();
        format!("<?xml version=\"1.0\"?>\n<SYSTEM>\n<GPU DevID=\"73AF\" RevID=\"C0\">\n<PPW Value=\"3\"/>\n{list}</GPU></SYSTEM>")
    }

    #[test]
    fn adrenalin_exports_become_a_profile() {
        let limits = Limits { core: [-1000, 500], core_clock: 2509, memory: [-100, 75], memory_clock: 1000, power: [90_000, 100_000, 115_000], fan: Some([0, 100]), volts: Some([-200, 0]), ..Default::default() };
        let pci = "PCI_VEN_1002&DEV_73AF&SUBSYS_0";
        let fans = [30, 15, 50, 32, 61, 49, 72, 66, 80, 100, 0];
        let text = export(&[(3, true, &[15]), (26, true, &[0, 0, 0, 500, 2609, 0]), (12, true, &[1093]), (5, true, &[2100, 0]), (22, true, &fans)]);
        let (p, lost) = adrenalin(&text, pci, &limits, 1175).unwrap();
        assert_eq!((p.power, p.core, p.volts, p.memory, p.fan.as_str(), lost.len()), (115, 100, -82, 50, "30:15 50:32 61:49 72:66 80:100", 0));
        // Nobody knows the factory voltage: it is not guessed.
        let (p, lost) = adrenalin(&text, pci, &limits, 0).unwrap();
        assert_eq!((p.volts, lost), (0, vec!["напряжение"]));
        // RX 9000 has offsets. What is switched off is left out.
        let text = export(&[(3, false, &[15]), (26, true, &[0, 0, 0, 0, -100]), (12, true, &[-60])]);
        let (p, lost) = adrenalin(&text, pci, &Limits { core_clock: 0, ..limits.clone() }, 0).unwrap();
        assert_eq!((p.power, p.core, p.volts, lost.len()), (100, -100, -60, 0));
        for wrong in [adrenalin(&text, "PCI_VEN_1002&DEV_7550", &limits, 0), adrenalin(&export(&[(3, false, &[15])]), pci, &limits, 0), adrenalin("<html>", pci, &limits, 0)] {
            assert!(wrong.is_err());
        }
    }
}
