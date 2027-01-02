//! config.json next to the exe, and the copy of the settings with the screen library in one zip.
use crate::fans::FanRule;
use crate::limits;
use crate::overlay;
use crate::removal::system_directory;
use crate::ryzen;
use crate::screen::Layout;
use crate::shared::{Moment, Res, date, day_ms};
use crate::tuning;
use crate::wallpaper;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};

/// The names and types are those the C# version wrote: either version reads the file of the other.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default = "two_seconds")]
    pub interval_ms: i32,
    #[serde(default, deserialize_with = "or_default")]
    pub fans: Vec<FanRule>,
    pub preset: Option<String>,
    pub rgb: Option<RgbState>,
    #[serde(default, deserialize_with = "or_default")]
    pub profiles: Vec<FanProfile>,
    pub rgb_prev: Option<RgbState>,
    #[serde(default, deserialize_with = "or_default")]
    pub lcd_items: Vec<LcdItem>,
    pub lcd_media: Option<String>, // what the screen showed last time
    #[serde(default)]
    pub lcd_rotation: i32,
    #[serde(default = "yes")]
    pub autostart: bool, // on unless the user turned it off
    pub night: Option<Value>, // the retired schedule: kept for older versions only
    #[serde(default, deserialize_with = "or_default")]
    pub temp_color: TempRgb,
    #[serde(default = "yes")]
    pub dark_when_locked: bool,
    pub design: Option<Design>,
    #[serde(default, deserialize_with = "or_default")]
    pub layouts: BTreeMap<String, Design>,
    #[serde(default)]
    pub weather_rgb: bool,
    #[serde(default = "yes")]
    pub weather_animals: bool, // they live in the landscapes of the AIO screen
    pub rgb_base: Option<String>, // base64: the board report of the user's own look (zones may differ), put back after a temporary one
    #[serde(default = "yes")]
    pub alerts: bool, // warn near the clock about a fan that stood still, heat and hardware errors
    pub updates_folder: Option<String>, // where BIOS files and drivers are downloaded to
    #[serde(default, deserialize_with = "or_default")]
    pub gpu: tuning::Settings,
    #[serde(default, deserialize_with = "or_default")]
    pub cpu: limits::Settings,
    #[serde(default, deserialize_with = "or_default")]
    pub ryzen: ryzen::Settings,
    #[serde(default, deserialize_with = "or_default")]
    pub overlay: overlay::Settings, // the readings over a game
    #[serde(default = "yes")]
    pub search: bool, // the search line
    #[serde(default)]
    pub search_key: u32, // it opens with: as the key of the readings; 0 = Ctrl+Space
    #[serde(default, deserialize_with = "or_default")]
    pub wallpaper: wallpaper::Settings,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RgbState {
    pub effect: u8,
    pub speed: i32,
    pub brightness: i32,
    pub color: String,
    pub rainbow: bool,
    #[serde(default = "all")]
    pub zone: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FanProfile {
    pub id: String,
    pub name: String,
    pub fans: Vec<FanRule>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LcdItem {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub bounce: bool,
    #[serde(default = "one")]
    pub speed: f64,
}

/// Lighting colour follows CPU temperature: blue at `min` °C → red at `max` °C.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TempRgb {
    pub enabled: bool,
    pub min: i32,
    pub max: i32,
}
impl Default for TempRgb {
    fn default() -> Self { Self { enabled: false, min: 40, max: 85 } }
}

/// A layout of the AIO screen; `city` is for its weather.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Design {
    #[serde(default)]
    pub enabled: bool,
    pub home: Layout,
    #[serde(default)]
    pub city: String,
}

fn two_seconds() -> i32 { 2000 }
fn yes() -> bool { true }
fn one() -> f64 { 1.0 }
fn all() -> String { "all".into() }

/// null is the same as nothing.
fn or_default<'a, T: Default + Deserialize<'a>, D: Deserializer<'a>>(from: D) -> Result<T, D::Error> {
    Option::deserialize(from).map(Option::unwrap_or_default)
}

impl Config {
    pub fn parse(text: &str) -> Res<Self> {
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
    }

    pub fn write(&self, file: &Path) -> Res<()> {
        let night = self.night.clone()
            .unwrap_or_else(|| json!({ "enabled": false, "from": "23:00", "to": "08:00", "preset": "silent", "rgbOff": true, "lcdOff": true }));
        let text = serde_json::to_vec_pretty(&Config { night: Some(night), ..self.clone() }).map_err(|e| e.to_string())?;
        replace(file, |to| to.write_all(&text))
    }
}

/// The file is there whole or as it was before.
pub fn replace(file: &Path, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> Res<()> {
    let mut new = file.as_os_str().to_owned();
    new.push(".tmp");
    let new = PathBuf::from(new);
    let done = File::create(&new).and_then(|mut to| { write(&mut to)?; to.sync_all() }).and_then(|()| fs::rename(&new, file));
    done.map_err(|e| {
        let _ = fs::remove_file(&new);
        e.to_string()
    })
}

pub fn unbase64(text: &str) -> Res<Vec<u8>> {
    let text = text.trim_end_matches('=').as_bytes();
    let bad = || "неверные данные base64".to_string();
    let mut data = Vec::with_capacity(text.len() * 3 / 4);
    for part in text.chunks(4) {
        let mut bits = 0u32;
        for i in 0..4 {
            let digit = match part.get(i).copied().unwrap_or(b'A') {
                c @ b'A'..=b'Z' => c - b'A',
                c @ b'a'..=b'z' => c - b'a' + 26,
                c @ b'0'..=b'9' => c - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err(bad()),
            };
            bits = bits << 6 | digit as u32;
        }
        if part.len() == 1 {
            return Err(bad());
        }
        data.extend_from_slice(&bits.to_be_bytes()[1..part.len()]);
    }
    Ok(data)
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &byte| (0..8).fold(crc ^ byte as u32, |c, _| if c & 1 != 0 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 }))
}

/// A zip with the files as they are: JPEG frames do not shrink.
pub fn pack(archive: &Path, files: &[(String, PathBuf)]) -> Res<()> {
    let now = Moment::now().local;
    let (day, minutes) = (date(now), day_ms(now) / 60_000);
    let time = ((day.year - 1980) as u32) << 25 | day.month << 21 | day.day << 16 | (minutes as u32 / 60) << 11 | (minutes as u32 % 60) << 5;
    replace(archive, |zip| {
        let (mut index, mut at) = (vec![], 0u64);
        for (name, file) in files {
            let data = fs::read(file)?;
            // Version 2.0, names in UTF-8, stored; then the time, the checksum, both sizes and the lengths of the names.
            let mut header = vec![20, 0, 0, 8, 0, 0];
            header.extend(time.to_le_bytes());
            header.extend(crc32(&data).to_le_bytes());
            header.extend([(data.len() as u32).to_le_bytes(); 2].concat());
            header.extend((name.len() as u32).to_le_bytes());
            index.extend(b"PK\x01\x02\x14\0");
            index.extend(&header);
            index.extend([0; 10]);
            index.extend((at as u32).to_le_bytes());
            index.extend(name.as_bytes());
            zip.write_all(b"PK\x03\x04")?;
            zip.write_all(&header)?;
            zip.write_all(name.as_bytes())?;
            zip.write_all(&data)?;
            at += (30 + name.len() + data.len()) as u64;
        }
        if at + index.len() as u64 > u32::MAX as u64 {
            return Err(std::io::Error::other("копия больше 4 ГБ"));
        }
        let count = (files.len() as u16).to_le_bytes();
        zip.write_all(&index)?;
        zip.write_all(&[b"PK\x05\x06\0\0\0\0", &count[..], &count, &(index.len() as u32).to_le_bytes(), &(at as u32).to_le_bytes(), &[0, 0]].concat())
    })
}

/// tar.exe of Windows reads zip archives too. The archive goes in as its input: the path may hold any letters.
fn tar(archive: &Path, arguments: &[&str]) -> Res<Vec<u8>> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let archive = File::open(archive).map_err(|e| e.to_string())?;
    let done = std::process::Command::new(format!(r"{}\tar.exe", system_directory())).args(arguments).stdin(archive).creation_flags(NO_WINDOW).output()
        .map_err(|e| e.to_string())?;
    if done.status.success() { Ok(done.stdout) } else { Err("архив не читается".into()) }
}

/// config.json of a copy and its screen files: only flat lcd/<name>.zt|.png, nothing in the archive may write outside the screen folder.
pub fn unpack(archive: &Path) -> Res<(String, Vec<(String, Vec<u8>)>)> {
    let names = tar(archive, &["-tf", "-"])?;
    let names = String::from_utf8_lossy(&names);
    if !names.lines().any(|name| name == "config.json") {
        return Err("это не копия Pulse: в архиве нет config.json".into());
    }
    let config = String::from_utf8(tar(archive, &["-xOf", "-", "config.json"])?).map_err(|e| e.to_string())?;
    let files = names.lines().filter_map(screen_file).map(|name| Ok((name.to_string(), tar(archive, &["-xOf", "-", &format!("lcd/{name}")])?)));
    Ok((config, files.collect::<Res<_>>()?))
}

fn screen_file(entry: &str) -> Option<&str> {
    let name = entry.strip_prefix("lcd/")?;
    let id = name.strip_suffix(".zt").or(name.strip_suffix(".png"))?;
    (!id.is_empty() && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::base64;

    /// As the C# version wrote it, with "builtIn" and everything else.
    const OLD: &str = "\u{feff}{\r\n  \"intervalMs\": 1500,\r\n  \"fans\": [{\"control\": \"/lpc/nct6687d/0/control/0\", \"sensor\": \"/intelcpu/0/temperature/0\", \"curve\": \"0:75\"}],
        \"preset\": null, \"rgb\": {\"effect\": 1, \"speed\": 2, \"brightness\": 10, \"color\": \"#FF1000\", \"rainbow\": false}, \"profiles\": null, \"rgbPrev\": null,
        \"lcdItems\": [{\"id\": \"m1\", \"name\": \"\\u041a\\u043e\\u0442\", \"bounce\": true, \"speed\": 0.5}, {\"id\": \"m2\", \"name\": \"b\"}], \"lcdMedia\": \"m1\", \"lcdRotation\": 180,
        \"night\": {\"enabled\": true, \"from\": \"22:00\"}, \"design\": {\"enabled\": true, \"home\": {\"background\": \"1\", \"widgets\": [{\"kind\": \"clock\", \"x\": 17.7, \"y\": 1,
        \"scale\": 1, \"color\": \"#ffffff\"}], \"atmosphere\": true, \"builtIn\": true}, \"city\": \"\\u041e\\u0448\"}, \"rgbBase\": \"UgE=\"}";

    #[test]
    fn settings_of_the_old_version() {
        let config = Config::parse(OLD).unwrap();
        assert!(config.interval_ms == 1500 && config.fans[0].curve == "0:75" && config.autostart && config.dark_when_locked && !config.weather_rgb && config.weather_animals);
        assert!(config.profiles.is_empty() && config.rgb.as_ref().unwrap().zone == "all" && config.temp_color.max == 85);
        assert!(config.lcd_items[0].name == "Кот" && config.lcd_items[0].speed == 0.5 && !config.lcd_items[1].bounce && config.lcd_items[1].speed == 1.0);
        let folder = std::env::temp_dir().join(format!("PulseSettingsTest-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("config.json");
        config.write(&file).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        for part in ["{\n  \"intervalMs\": 1500,\n", "\"preset\": null", "\"x\": 17.7", "\"from\": \"22:00\"", "\"rgbBase\": \"UgE=\"", "\"darkWhenLocked\": true", "\"min\": 40", "\"city\": \"Ош\""] {
            assert!(text.contains(part), "{part} in {text}");
        }
        let empty = Config::parse("{}").unwrap();
        empty.write(&file).unwrap();
        assert!(fs::read_to_string(&file).unwrap().contains("\"lcdOff\": true") && empty.interval_ms == 2000);
        assert!(Config::parse("{\"fans\": [").is_err() && fs::read_dir(&folder).unwrap().count() == 1);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_copy_reads_back() {
        let folder = std::env::temp_dir().join(format!("PulseКопия-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, data: &[u8]| { fs::write(folder.join(name), data).unwrap(); folder.join(name) };
        let picture: Vec<u8> = (0..100_000u32).map(|i| (i * i >> 3) as u8).collect();
        let files = [("config.json".to_string(), file("config.json", b"{}")), ("lcd/m1.zt".into(), file("a", &picture)), ("lcd/m1.png".into(), file("b", &[])),
            ("lcd/../evil.png".into(), file("c", b"x")), ("lcd/sub/x.png".into(), file("d", b"x")), ("lcd/x.exe".into(), file("e", b"x"))];
        let zip = folder.join("копия.zip");
        pack(&zip, &files).unwrap();
        assert_eq!(unpack(&zip).unwrap(), ("{}".to_string(), vec![("m1.zt".to_string(), picture), ("m1.png".into(), vec![])]));
        pack(&zip, &files[1..]).unwrap();
        assert!(unpack(&zip).unwrap_err().contains("config.json"));
        fs::write(&zip, "text").unwrap();
        assert!(unpack(&zip).is_err());
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn base64_goes_both_ways() {
        for data in [&b""[..], b"f", b"fo", b"foo", &[0xFB, 0xFF, 0, 1]] {
            assert_eq!(unbase64(&base64(data)).unwrap(), data);
        }
        assert!(unbase64("a").is_err() && unbase64("ab*d").is_err());
    }
}
