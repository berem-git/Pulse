//! BIOS files and graphics drivers on the sites of their makers, and Display Driver Uninstaller for a clean installation.
use crate::disk::{CANCELLED, Res};
use crate::feeds::{escape, get};
use crate::pcinfo::{CIMV2, date, finish, query};
use crate::removal::{system_directory, wide};
use crate::shared::{tell, tell_loading};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
use windows::Win32::Security::WinTrust::*;
use windows::core::PCWSTR;
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

const TIMEOUT: Duration = Duration::from_secs(30);

/// A file on the site of the maker.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Release {
    pub version: String,
    date: String,
    size: String,
    note: String,
    pub file: String,
    #[serde(skip)]
    url: String,
    #[serde(skip)]
    referrer: String,
    #[serde(skip)]
    sha256: String, // "" when the maker does not name it
}

/// The board or a graphics card.
#[derive(Clone, Default, Serialize)]
pub struct Part {
    pub bios: bool,
    name: String,
    pub version: String, // installed, "" without a driver
    date: String,
    pub releases: Vec<Release>,
    page: String, // of the maker, for the user to look at
    note: String, // why there is no list
    #[serde(skip)]
    pub maker: &'static str, // who has to have signed the driver
}

pub const NVIDIA: &str = "NVIDIA";
pub const AMD: &str = "Advanced Micro Devices";

/// The BIOS first, then the cards. Asks the makers and takes some seconds.
pub fn parts() -> Vec<Part> {
    let (board, cards) = rayon::join(bios, || cards().map(|cards| cards.into_par_iter().map(with_releases).collect::<Vec<_>>()));
    let cards = cards.unwrap_or_else(|note| vec![Part { name: "Видеокарта".into(), note, ..Default::default() }]);
    [board].into_iter().chain(cards).collect()
}

fn page(url: &str, referrer: &str) -> Res<String> {
    const LIMIT: usize = 8 << 20;
    let mut body = vec![];
    get(url, referrer, TIMEOUT, |part, _| {
        body.extend_from_slice(part);
        body.len() <= LIMIT
    }).map_err(failure)?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

fn failure(status: u32) -> String {
    if status == 0 { "Нет связи с сайтом производителя. Проверьте интернет.".into() } else { format!("Сайт производителя ответил ошибкой {status}.") }
}

fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = text.split_once(start)?.1;
    Some(rest.split_once(end)?.0)
}

/// "2026/11/17", "2026-12-16" or "Tue Dec 01, 2026" as 17.11.2026; anything else as it is.
fn day(text: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let parts: Vec<&str> = text.split(['/', '-', ' ', ',']).filter(|part| !part.is_empty()).collect();
    match parts[..] {
        [year, month, day] if year.len() == 4 => format!("{day:0>2}.{month:0>2}.{year}"),
        [_, month, day, year] if MONTHS.contains(&month) => format!("{day:0>2}.{:02}.{year}", MONTHS.iter().position(|m| *m == month).unwrap_or(0) + 1),
        _ => text.into(),
    }
}

/// "983 MB" → "983 МБ"
fn size(text: &str) -> String {
    text.trim().replace('.', ",").replace("GB", "ГБ").replace("MB", "МБ").replace("KB", "КБ")
}

/// A release only with a plain file name and an address at the maker itself: both end up in the file system and in the network.
fn release(url: &str, hosts: &[&str]) -> Option<Release> {
    let url = url.replace(' ', "%20");
    let (host, path) = url.strip_prefix("https://")?.split_once('/')?;
    let file = path.split(['?', '#']).next()?.rsplit('/').next()?.to_string();
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.+()".contains(c);
    let known = file.ends_with(".exe") || file.ends_with(".zip") || file.ends_with(".ZIP");
    (hosts.contains(&host) && known && file.len() < 200 && file.chars().all(plain) && !file.starts_with('.')).then(|| Release { file, url, ..Default::default() })
}

// ---- BIOS

fn bios() -> Part {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS");
    let field = |name: &str| key.as_ref().ok().and_then(|key| key.get_value::<String, _>(name).ok()).unwrap_or_default().trim().to_string();
    let (maker, model) = (field("BaseBoardManufacturer"), field("BaseBoardProduct"));
    // Windows keeps it as month/day/year.
    let released = field("BIOSReleaseDate");
    let date = match released.split('/').collect::<Vec<_>>()[..] {
        [month, day, year] => format!("{day}.{month}.{year}"),
        _ => released,
    };
    let (page, asus) = bios_page(&maker, &model);
    let mut part = Part { bios: true, name: model.clone(), version: field("BIOSVersion"), date, page, ..Default::default() };
    if asus {
        let address = format!("https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model={}", escape(&model));
        match self::page(&address, "").map(|text| asus_releases(&text)) {
            Ok(list) if !list.is_empty() => part.releases = list,
            Ok(_) => part.note = "ASUS не нашла файлы для этой модели. Откройте сайт и найдите её по названию.".into(),
            Err(e) => part.note = e,
        }
    } else {
        part.note = if part.page.is_empty() { "Сайт этого производителя Pulse не знает. Ищите BIOS на странице поддержки вашей модели." }
            else { "Производитель не отдаёт список программам. Откройте сайт, сравните версию и нажмите там Download: файл сохранится в папку для загрузок." }.into();
    }
    part
}

/// The page with the files for the board, and whether the maker answers programs too.
/// MSI, Gigabyte and ASRock turn programs away: the user looks at their pages.
fn bios_page(maker: &str, model: &str) -> (String, bool) {
    let maker = maker.to_lowercase();
    let page = if maker.contains("micro-star") || maker.starts_with("msi") {
        match model.split_once("(MS-") {
            Some((name, _)) => format!("https://www.msi.com/Motherboard/{}/support", escape(&name.trim().replace(' ', "-"))),
            None => "https://www.msi.com/support".into(),
        }
    } else if maker.contains("asustek") {
        return ("https://www.asus.com/support/download-center/".into(), true);
    } else if maker.contains("gigabyte") {
        "https://www.gigabyte.com/Support/Consumer/Download".into()
    } else if maker.contains("asrock") {
        "https://www.asrock.com/support/index.asp?cat=BIOS".into()
    } else {
        String::new()
    };
    (page, false)
}

fn asus_releases(text: &str) -> Vec<Release> {
    let answer: Value = serde_json::from_str(text).unwrap_or_default();
    let groups = answer["Result"]["Obj"].as_array().cloned().unwrap_or_default();
    let files = groups.iter().find(|group| group["Name"] == "BIOS").and_then(|group| group["Files"].as_array()).cloned().unwrap_or_default();
    files.iter().filter_map(|file| {
        let text = |name: &str| file[name].as_str().unwrap_or_default();
        Some(Release {
            version: text("Version").into(),
            date: day(text("ReleaseDate")),
            size: size(text("FileSize")),
            note: if text("IsRelease") == "0" { "бета" } else { "" }.into(),
            sha256: text("sha256").to_uppercase(),
            ..release(file["DownloadUrl"]["Global"].as_str()?, &["dlcdnets.asus.com"])?
        })
    }).collect()
}

// ---- Graphics cards

/// The NVIDIA and AMD cards of this PC.
pub fn cards() -> Res<Vec<Part>> {
    let rows = finish(query(CIMV2, "Win32_VideoController", ["Name", "DriverVersion", "DriverDate", "PNPDeviceID"]))?;
    let cards: Vec<Part> = rows.into_iter().filter_map(|[name, version, released, id]| {
        let id = id.to_uppercase();
        let maker = if id.contains("VEN_10DE") { NVIDIA } else if id.contains("VEN_1002") { AMD } else { return None };
        // Without a driver Windows runs the card as its own basic adapter.
        let lower = name.to_lowercase();
        if !["nvidia", "amd", "radeon"].iter().any(|own| lower.contains(own)) {
            let name = if maker == AMD { "Видеокарта AMD" } else { "Видеокарта NVIDIA" };
            return Some(Part { name: name.into(), maker, note: "Драйвер не установлен, поэтому модель карты неизвестна.".into(), ..Default::default() });
        }
        let version = if maker == NVIDIA { nvidia_version(&version) } else { adrenalin(&version).unwrap_or(version) };
        Some(Part { name, version, date: date(&released), maker, ..Default::default() })
    }).collect();
    if cards.is_empty() { Err("Видеокарта NVIDIA или AMD не найдена.".into()) } else { Ok(cards) }
}

/// Windows has 32.0.16.2140 for 621.40.
fn nvidia_version(version: &str) -> String {
    let digits: String = version.chars().filter(char::is_ascii_digit).collect();
    match digits.len().checked_sub(5) {
        Some(start) => format!("{}.{}", &digits[start..start + 3], &digits[start + 3..]),
        None => version.into(),
    }
}

/// The version AMD names on its site, for the version of the driver in Windows.
fn adrenalin(version: &str) -> Option<String> {
    let adapters = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}").ok()?;
    (0..64).filter_map(|i| adapters.open_subkey(format!("{i:04}")).ok())
        .filter(|key| key.get_value::<String, _>("DriverVersion").is_ok_and(|own| own == version))
        .find_map(|key| key.get_value::<String, _>("RadeonSoftwareVersion").ok())
}

fn with_releases(mut card: Part) -> Part {
    card.page = if card.maker == NVIDIA { "https://www.nvidia.com/en-us/drivers/" } else { "https://www.amd.com/en/support/download/drivers.html" }.into();
    if card.version.is_empty() {
        return card;
    }
    let windows = if RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").and_then(|key| key.get_value::<String, _>("CurrentBuildNumber"))
        .is_ok_and(|build| build.parse::<u32>().is_ok_and(|build| build < 22000)) { 10 } else { 11 };
    match if card.maker == NVIDIA { nvidia(&card.name, windows) } else { radeon(&card.name, windows) } {
        Ok(list) if !list.is_empty() => card.releases = list,
        Ok(_) => card.note = "На сайте нет драйверов для этой модели.".into(),
        Err(e) => card.note = e,
    }
    card
}

const UNKNOWN: &str = "Этой модели нет в списке производителя. Найдите драйвер на сайте.";

fn nvidia(card: &str, windows: u32) -> Res<Vec<Release>> {
    let list = page("https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3", "")?;
    let (series, model) = nvidia_ids(&list, card).ok_or(UNKNOWN)?;
    let system = if windows == 10 { 57 } else { 135 };
    let answer = page(&format!("https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup\
        &psfid={series}&pfid={model}&osID={system}&languageCode=1033&isWHQL=1&dch=1&sort1=0&numberOfResults=20"), "")?;
    Ok(nvidia_releases(&answer))
}

/// The numbers NVIDIA has for the series and the model.
/// shortcut: a GeForce 9xx or 10xx of a laptop has the name of the desktop card and gets its drivers; ask for the kind of PC when that matters.
fn nvidia_ids(list: &str, card: &str) -> Option<(u32, u32)> {
    let plain = |name: &str| name.trim().to_lowercase().replace("nvidia ", "");
    list.split("<LookupValue ").skip(1).filter(|value| between(value, "<Name>", "</Name>").is_some_and(|name| plain(name) == plain(card)))
        .find_map(|value| Some((between(value, "ParentID=\"", "\"")?.parse().ok()?, between(value, "<Value>", "</Value>")?.trim().parse().ok()?)))
}

fn nvidia_releases(text: &str) -> Vec<Release> {
    let answer: Value = serde_json::from_str(text).unwrap_or_default();
    answer["IDS"].as_array().into_iter().flatten().filter_map(|row| {
        let text = |name: &str| row["downloadInfo"][name].as_str().unwrap_or_default();
        Some(Release {
            version: text("Version").into(),
            date: day(text("ReleaseDateTime")),
            size: size(text("DownloadURLFileSize")),
            note: if text("IsBeta") == "1" { "бета" } else { "" }.into(),
            ..release(text("DownloadURL"), &["us.download.nvidia.com", "international.download.nvidia.com"])?
        })
    }).collect()
}

fn radeon(card: &str, windows: u32) -> Res<Vec<Release>> {
    const SITE: &str = "https://www.amd.com/en/support/downloads";
    let list = page("https://www.amd.com/en/support/download/drivers.html", "")?;
    let model = amd_page(&list, card).ok_or(UNKNOWN)?;
    // The newest driver has a page of its own, without the older ones.
    let address = format!("{SITE}/drivers.html/{model}.html");
    let (newest, older) = rayon::join(|| page(&address, ""), || page(&format!("{SITE}/previous-drivers.html/{model}.html"), ""));
    let mut found = amd_releases(&newest?, windows, &address);
    found.extend(amd_releases(&older.unwrap_or_default(), windows, &address));
    found.truncate(20);
    Ok(found)
}

/// "graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6700-xt"
fn amd_page<'a>(list: &'a str, card: &str) -> Option<&'a str> {
    let name = card.to_lowercase();
    let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !["", "amd", "tm", "series", "graphics"].contains(word)).collect();
    let wanted = words.join("-");
    list.split("/en/support/downloads/drivers.html/").skip(1).filter_map(|rest| rest.split_once(".html").map(|(path, _)| path)).find(|path| {
        let model = path.rsplit('/').next().unwrap_or_default();
        path.starts_with("graphics/") && path.bytes().all(|c| c.is_ascii_alphanumeric() || b"/-".contains(&c)) && model.strip_prefix("amd-").unwrap_or(model) == wanted
    })
}

fn amd_releases(html: &str, windows: u32, referrer: &str) -> Vec<Release> {
    let heading = format!("Windows {windows} - 64-Bit");
    let section = html.split("<h2 class=\"accordion-header\">").skip(1).find(|part| between(part, "<button", "</button>").is_some_and(|title| title.contains(&heading)));
    section.unwrap_or_default().split("<article").skip(1).filter_map(|row| {
        let field = |name: &str| between(row.split_once(&format!("<strong>{name}</strong>"))?.1, "<p>", "</p>").map(str::trim);
        let revision = field("Revision Number")?;
        let version = revision.split_whitespace().find(|word| word.starts_with(|c: char| c.is_ascii_digit()) && word.split('.').count() == 3)?;
        let url = format!("https://drivers.amd.com/{}", between(row, "href=\"https://drivers.amd.com/", "\"")?);
        Some(Release {
            version: version.into(),
            date: day(field("Release Date").unwrap_or_default()),
            size: size(field("File Size").unwrap_or_default()),
            note: if revision.contains("Recommended") { "рекомендует AMD" } else { "" }.into(),
            referrer: referrer.into(),
            ..release(&url, &["drivers.amd.com"])?
        })
    }).collect()
}

// ---- Files

/// Downloads into the folder. The file gets its name only when it is whole.
pub fn save(release: &Release, folder: &Path, progress: &dyn Fn(u64, u64), stopped: &dyn Fn() -> bool) -> Res<()> {
    let (target, part) = (folder.join(&release.file), folder.join(format!("{}.part", release.file)));
    let result = fetch(release, &part, progress, stopped).and_then(|_| fs::rename(&part, &target).map_err(|e| e.to_string()));
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

fn fetch(release: &Release, part: &Path, progress: &dyn Fn(u64, u64), stopped: &dyn Fn() -> bool) -> Res<()> {
    let mut file = File::create(part).map_err(|e| format!("Не удалось записать в папку: {e}"))?;
    let (mut hash, mut done, mut shown, mut error) = (Sha256::new(), 0, Instant::now(), None);
    let answer = get(&release.url, &release.referrer, TIMEOUT, |bytes, total| {
        if stopped() {
            error = Some(CANCELLED.to_string());
        } else if let Err(e) = file.write_all(bytes) {
            error = Some(format!("Не удалось записать файл: {e}"));
        }
        hash.update(bytes);
        done += bytes.len() as u64;
        if shown.elapsed() > Duration::from_millis(250) {
            shown = Instant::now();
            progress(done, total);
        }
        error.is_none()
    });
    if let Some(error) = error {
        return Err(error);
    }
    answer.map_err(|status| if status == 0 { "Скачивание прервалось. Попробуйте ещё раз.".into() } else { failure(status) })?;
    // AMD answers a refused download with a page.
    if done < 1 << 20 {
        return Err("Сайт вместо файла прислал страницу. Скачайте файл на сайте производителя.".into());
    }
    if !release.sha256.is_empty() && release.sha256 != hex(hash) {
        return Err("Контрольная сумма файла не совпала с указанной производителем. Файл удалён.".into());
    }
    file.sync_all().map_err(|e| e.to_string())
}

fn hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02X}")).collect()
}

/// Open for reading, and nobody can change or replace the file until it is closed.
fn held(path: &Path) -> Res<File> {
    const FILE_SHARE_READ: u32 = 1;
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).map_err(|e| format!("Файл не открывается: {e}"))
}

/// The installer of a driver runs with the rights of an administrator: only a whole file signed by the maker of the card. Runs `then` with it.
pub fn trusted<T>(path: &Path, maker: &str, then: impl FnOnce() -> Res<T>) -> Res<T> {
    let _held = held(path)?;
    let signer = signer(path).ok_or("Подпись файла не прошла проверку Windows. Удалите его и скачайте заново.")?;
    if maker.is_empty() || !signer.to_lowercase().starts_with(&maker.to_lowercase()) {
        return Err(format!("Файл подписан не производителем видеокарты, а «{signer}». Pulse его не запустит."));
    }
    then()
}

/// Who has signed the program, when Windows trusts the signature.
fn signer(path: &Path) -> Option<String> {
    let name = wide(&path.to_string_lossy());
    let mut file = WINTRUST_FILE_INFO { cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32, pcwszFilePath: PCWSTR(name.as_ptr()), ..Default::default() };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data`, `file` and `name` outlive both calls; what the state points to is read before the state is closed.
    unsafe {
        let window = HWND(HANDLE(-1isize as _).0); // INVALID_HANDLE_VALUE: no window
        let trusted = WinVerifyTrust(window, &mut action, &mut data as *mut _ as _) == 0;
        let mut signer = None;
        let state = WTHelperProvDataFromStateData(data.hWVTStateData);
        if trusted && !state.is_null() {
            let chain = WTHelperGetProvSignerFromChain(state, 0, false, 0);
            let own = if chain.is_null() { std::ptr::null_mut() } else { WTHelperGetProvCertFromChain(chain, 0) };
            if !own.is_null() {
                let mut text = [0u16; 256];
                let length = CertGetNameStringW((*own).pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut text)) as usize;
                signer = Some(String::from_utf16_lossy(&text[..length.saturating_sub(1)]));
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, &mut action, &mut data as *mut _ as _);
        signer.filter(|name| !name.is_empty())
    }
}

pub fn run(program: &Path) -> Res<()> {
    Command::new(program).current_dir(program.parent().unwrap_or(program)).spawn().map(drop).map_err(|e| format!("Программа не запустилась: {e}"))
}

// ---- Display Driver Uninstaller

/// The newest one in the catalogue of winget, where its checksum is from.
/// shortcut: one fixed version; take a newer one with its checksum when it does not know a new card.
const DDU_VERSION: &str = "18.1.5.3";
const DDU_SHA256: &str = "1E854C00AA7086A85559551ABBFB8F0F3EBBB88A1C6126C6E7A1D0A61F25C0A1";

/// Opens the program, installed first when it is not there. `programs` is Program Files, `folder` takes the installer for a moment.
pub fn open_ddu(programs: &Path, folder: &Path) -> Res<()> {
    let home = programs.join("Display Driver Uninstaller");
    let program = home.join("Display Driver Uninstaller.exe");
    if !program.is_file() {
        let url = format!("https://www.wagnardsoft.com/DDU/download/DDU%20v{DDU_VERSION}_setup.exe");
        if install("Display Driver Uninstaller", &url, DDU_SHA256, "/S", folder)? != 0 || !program.is_file() {
            return Err("Display Driver Uninstaller не установился.".into());
        }
        // DDU itself recommends the safe mode and asks for it only with this setting.
        let settings = home.join("Settings").join("Settings.xml");
        if !settings.exists() {
            let text = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><DisplayDriverUninstaller Version=\"{DDU_VERSION}\"><Settings>\
                <EnableSafeModeDialog>True</EnableSafeModeDialog></Settings></DisplayDriverUninstaller>");
            let _ = fs::write(settings, text); // DDU opens without the question then
        }
    }
    run(&program)
}

// ---- PawnIO

/// The driver Pulse reads the board and the processor through. True: it works after a restart of the PC.
/// The release 2.2.0 with the checksum GitHub and winget name.
pub fn install_pawnio(folder: &Path) -> Res<bool> {
    const RESTART: i32 = 3010; // ERROR_SUCCESS_REBOOT_REQUIRED
    match install("PawnIO", "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe",
        "1F519A22E47187F70A1379A48CA604981C4FCF694F4E65B734AAA74A9FBA3032", "-install -silent", folder)? {
        0 => Ok(false),
        RESTART => Ok(true),
        code => Err(format!("Установщик PawnIO вернул ошибку {code}.")),
    }
}

/// Downloads an installer, compares its checksum and runs it to the end. Returns its exit code.
pub fn install(name: &str, url: &str, sha256: &str, arguments: &str, folder: &Path) -> Res<i32> {
    fetched(name, url, sha256, folder, |setup, _held| {
        tell(&format!("Устанавливаю {name}…"), 0, 0);
        Command::new(setup).raw_arg(arguments).status().map(|status| status.code().unwrap_or(-1)).map_err(|e| e.to_string())
    })
}

/// Downloads a file, compares its checksum and gives it to `work`, held so that nobody can change it. It is deleted afterwards.
pub fn fetched<T>(name: &str, url: &str, sha256: &str, folder: &Path, work: impl FnOnce(&Path, fs::File) -> Res<T>) -> Res<T> {
    let setup = folder.join("pulse-download.exe");
    let check = || {
        let (mut body, mut shown) = (vec![], Instant::now());
        tell_loading(name, 0, 0);
        get(url, "", TIMEOUT, |part, total| {
            body.extend_from_slice(part);
            if shown.elapsed() > Duration::from_millis(250) {
                shown = Instant::now();
                tell_loading(name, body.len() as u64, total);
            }
            body.len() <= 32 << 20
        }).map_err(|_| format!("Не удалось скачать {name}. Проверьте интернет."))?;
        fs::write(&setup, body).map_err(|e| e.to_string())?;
        let mut file = held(&setup)?; // what is compared is what runs
        let mut body = vec![];
        file.read_to_end(&mut body).map_err(|e| e.to_string())?;
        if hex(Sha256::new_with_prefix(&body)) != sha256 {
            return Err(format!("{name}: контрольная сумма не совпала, установка отменена."));
        }
        work(&setup, file)
    };
    let result = check();
    let _ = fs::remove_file(&setup);
    result
}

/// Unpacks an archive into an empty folder. `more`: what tar.exe has to know besides.
pub fn unpack(mut archive: File, into: &Path, more: &[&str]) -> Res<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = fs::remove_dir_all(into);
    fs::create_dir_all(into).map_err(|e| e.to_string())?;
    archive.rewind().map_err(|e| e.to_string())?;
    // As a file, not through a pipe: from a pipe tar.exe loses some of the files without an error.
    let done = Command::new(format!(r"{}\tar.exe", system_directory())).args(["-xf", "-"]).args(more)
        .stdin(archive).current_dir(into).creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
    if done.status.success() { Ok(()) } else { Err("Архив не распаковался.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_sizes_and_versions() {
        assert_eq!([day("2026/11/17"), day("2026-12-16"), day("Tue Dec 01, 2026"), day("soon")], ["17.11.2026", "16.12.2026", "01.12.2026", "soon"]);
        assert_eq!([size("1.04 GB"), size(" 983 MB")], ["1,04 ГБ", "983 МБ"]);
        assert_eq!([nvidia_version("32.0.16.2140"), nvidia_version("31.0.15.3667"), nvidia_version("1.2")], ["621.40", "536.67", "1.2"]);
    }

    #[test]
    fn only_files_of_the_maker() {
        let hosts = &["drivers.amd.com"];
        assert_eq!(release("https://drivers.amd.com/drivers/a-26.12.1.exe", hosts).unwrap().file, "a-26.12.1.exe");
        for bad in ["http://drivers.amd.com/a.exe", "https://drivers.amd.com.evil.com/a.exe", "https://evil.com/drivers.amd.com/a.exe", "https://drivers.amd.com/a.html",
            r"https://drivers.amd.com/..\..\a.exe", "https://drivers.amd.com/a%2F..%2Fb.exe", "https://drivers.amd.com/"] {
            assert!(release(bad, hosts).is_none(), "{bad}");
        }
    }

    #[test]
    fn boards() {
        assert_eq!(bios_page("Micro-Star International Co., Ltd.", "MEG Z790 ACE (MS-7D86)"), ("https://www.msi.com/Motherboard/MEG-Z790-ACE/support".into(), false));
        assert_eq!(bios_page("Micro-Star International Co., Ltd.", "MS-17K3").0, "https://www.msi.com/support");
        assert!(bios_page("ASUSTeK COMPUTER INC.", "PRIME Z790-P").1);
        assert!(bios_page("ASRock", "X670E Taichi").0.contains("asrock.com") && bios_page("Dell Inc.", "0ABC").0.is_empty());
        let list = asus_releases(r#"{"Result":{"Obj":[{"Name":"Intel ME","Files":[]},{"Name":"BIOS","Files":[
            {"Version":"1840","FileSize":"11.11 MB","ReleaseDate":"2026/09/23","IsRelease":"0","sha256":"c6fe",
             "DownloadUrl":{"Global":"https://dlcdnets.asus.com/pub/ASUS/mb/BIOS/PRIME-Z790-P-ASUS-1840.zip?model=PRIME Z790-P"}}]}]}}"#);
        let [one] = &list[..] else { panic!("{list:?}") };
        assert_eq!([&one.version, &one.date, &one.size, &one.note, &one.file, &one.sha256], ["1840", "23.09.2026", "11,11 МБ", "бета", "PRIME-Z790-P-ASUS-1840.zip", "C6FE"]);
        assert!(one.url.ends_with("?model=PRIME%20Z790-P"));
        assert!(asus_releases("<html>").is_empty());
    }

    #[test]
    fn nvidia_answers() {
        let list = r#"<LookupValue ParentID="127"><Name>GeForce RTX 4060</Name><Value>1023</Value></LookupValue>
            <LookupValue ParentID="129"><Name>GeForce RTX 4060 Laptop GPU</Name><Value>1007</Value></LookupValue>
            <LookupValue ParentID="131"><Name>NVIDIA GeForce RTX 5070 Ti</Name><Value>1068</Value></LookupValue>"#;
        assert_eq!(nvidia_ids(list, "NVIDIA GeForce RTX 5070 Ti"), Some((131, 1068)));
        assert_eq!(nvidia_ids(list, "NVIDIA GeForce RTX 4060 Laptop GPU"), Some((129, 1007)));
        assert_eq!(nvidia_ids(list, "NVIDIA GeForce RTX 5070"), None);
        let found = nvidia_releases(r#"{"Success":"1","IDS":[{"downloadInfo":{"Version":"621.47","ReleaseDateTime":"Tue Dec 01, 2026","DownloadURLFileSize":"1.04 GB","IsBeta":"0",
            "DownloadURL":"https://us.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-dch-whql.exe"}},{"downloadInfo":{"Version":"1"}}]}"#);
        assert!(found.len() == 1 && found[0].version == "621.47" && found[0].date == "01.12.2026");
    }

    #[test]
    fn amd_answers() {
        let list = r#"x/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-6000-series.html&#34;,/en/support/downloads/drivers.html/graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6700-xt.html"
            "/en/support/downloads/drivers.html/graphics/radeon-600-500-400/radeon-rx-500-series/radeon-rx-580.html""#;
        assert_eq!(amd_page(list, "AMD Radeon RX 6700 XT"), Some("graphics/radeon-rx/radeon-rx-6000-series/amd-radeon-rx-6700-xt"));
        assert!(amd_page(list, "Radeon RX 580 Series").is_some_and(|path| path.ends_with("/radeon-rx-580")));
        assert!(amd_page(list, "AMD Radeon RX 6700").is_none() && amd_page(list, "AMD Radeon(TM) Graphics").is_none());
        let row = |version: &str, file: &str| format!(r#"<article class="x"><h4>AMD Software</h4><strong>Revision Number</strong> <p>Adrenalin {version} WHQL (Recommended)</p>
            <strong>File Size</strong> <p>983 MB</p><strong>Release Date</strong> <p> 2026-12-16 </p><a href="https://drivers.amd.com/drivers/{file}">"#);
        let head = |system: &str| format!(r#"<h2 class="accordion-header"><button id="1"> {system} - 64-Bit Edition </button></h2>"#);
        let html = format!("{}{}<article><h4>Auto-Detect</h4>{}{}", head("Windows 11"), row("26.12.1", "eleven.exe"), head("Windows 10"), row("26.5.1", "ten.exe"));
        let found = amd_releases(&html, 11, "page");
        assert!(found.len() == 1 && found[0].version == "26.12.1" && found[0].file == "eleven.exe" && found[0].date == "16.12.2026" && found[0].referrer == "page", "{found:?}");
        assert_eq!(amd_releases(&html, 10, "")[0].file, "ten.exe");
        assert!(amd_releases("", 11, "").is_empty());
    }

    #[test]
    fn only_a_signed_installer_runs() {
        let windows = std::env::var("SystemRoot").unwrap();
        let signed = Path::new(&windows).join("explorer.exe");
        assert!(trusted(&signed, "Microsoft", || Ok(())).is_ok());
        assert!(trusted(&signed, NVIDIA, || Ok(())).unwrap_err().contains("Microsoft"));
        assert!(trusted(&signed, "", || Ok(())).is_err());
        assert!(trusted(&std::env::current_exe().unwrap(), NVIDIA, || Ok(())).is_err()); // not signed at all
    }

    /// cargo test --lib sites -- --ignored --nocapture
    #[test]
    #[ignore = "asks the sites of the makers"]
    fn sites_still_answer() {
        for part in parts() {
            println!("{} | {} | {} | {} | {}", part.name, part.version, part.date, part.note, part.page);
            part.releases.iter().for_each(|r| println!("  {} {} {} {}", r.version, r.date, r.size, r.file));
        }
        for card in ["AMD Radeon RX 9070 XT", "AMD Radeon RX 6700 XT", "Radeon RX 580 Series"] {
            assert!(radeon(card, 11).unwrap().len() > 5, "{card}");
        }
        for (card, system) in [("NVIDIA GeForce RTX 3060", 10), ("NVIDIA GeForce RTX 4070 Laptop GPU", 11)] {
            assert!(nvidia(card, system).unwrap().len() > 5, "{card}");
        }
        // A page large enough to stand for a file.
        let folder = std::env::temp_dir().join(format!("pulse-updates-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let mut file = Release { file: "x.exe".into(), url: "https://www.amd.com/en/support/downloads/previous-drivers.html/graphics/radeon-600-500-400/radeon-rx-500-series/radeon-rx-580.html".into(), ..Default::default() };
        save(&file, &folder, &|_, _| {}, &|| false).unwrap();
        assert!(fs::metadata(folder.join("x.exe")).unwrap().len() > 1 << 20);
        fs::remove_file(folder.join("x.exe")).unwrap();
        assert_eq!(save(&file, &folder, &|_, _| {}, &|| true), Err(CANCELLED.into()));
        file.sha256 = "00".into();
        assert!(save(&file, &folder, &|_, _| {}, &|| false).unwrap_err().contains("сумма"));
        fs::remove_dir(&folder).unwrap(); // only when nothing is left in it
        let asus = page("https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model=PRIME%20Z790-P", "").unwrap();
        assert!(asus_releases(&asus).len() > 5);
    }
}
