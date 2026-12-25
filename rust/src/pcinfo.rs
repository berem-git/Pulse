//! The cards of «Система» and «Состояние SSD».
use crate::disk::Res;
use crate::number::{decimal, grouped};
use crate::snapshot::{Fields, MAP, Module, Snapshot, set};
use crate::{cpu, drives};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::thread::JoinHandle;
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, HSTRING, VARIANT};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

pub(crate) const CIMV2: &str = r"root\cimv2";
const STORAGE: &str = r"root\Microsoft\Windows\Storage";
/// BusType of MSFT_PhysicalDisk.
const NVME: &str = "17";

/// The fields travel as a list of pairs: their order is what the page shows.
#[derive(Serialize, Deserialize)]
struct Card {
    title: String,
    fields: Fields,
    modules: Option<Vec<Module>>,
    timings: Option<Vec<[String; 2]>>,
}

fn card(title: &str, fields: Fields) -> Card {
    Card { title: title.into(), fields, modules: None, timings: None }
}

fn pairs<const N: usize>(fields: [(&str, String); N]) -> Fields {
    fields.map(|(name, value)| (name.to_string(), value)).into()
}

pub(crate) type Rows<const N: usize> = Res<Vec<[String; N]>>;

/// Windows may leave a query without an answer for good.
const PATIENCE: i32 = 30_000; // ms

/// The rows of a WMI table, "" for what is not set. Every query has its own thread: they run side by side, and the caller may be the window's thread.
pub(crate) fn query<const N: usize>(scope: &'static str, table: &'static str, columns: [&'static str; N]) -> JoinHandle<Rows<N>> {
    std::thread::spawn(move || {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok().map_err(|e| e.to_string())?;
        // The error holds a COM object too: only its text may outlive CoUninitialize.
        let rows = unsafe { read(scope, table, columns, PATIENCE) }.map_err(|e| format!("Windows не ответила на запрос {table}: {e}"));
        unsafe { CoUninitialize() };
        rows
    })
}

unsafe fn read<const N: usize>(scope: &str, table: &str, columns: [&str; N], patience: i32) -> windows::core::Result<Vec<[String; N]>> {
    unsafe {
        let blanket = |proxy: &windows::core::IUnknown| {
            CoSetProxyBlanket(proxy, RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE, None, RPC_C_AUTHN_LEVEL_PKT_PRIVACY,
                RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)
        };
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
        let none = BSTR::new();
        let services = locator.ConnectServer(&BSTR::from(scope), &none, &none, &none, WBEM_FLAG_CONNECT_USE_MAX_WAIT.0, &none, None)?; // 2 minutes at most
        blanket((&services).into())?;
        let text = BSTR::from(format!("SELECT {} FROM {table}", columns.join(",")));
        let found = services.ExecQuery(&BSTR::from("WQL"), &text, WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)?;
        blanket((&found).into())?;
        let mut rows = vec![];
        loop {
            let (mut row, mut count) = ([None], 0);
            let state = found.Next(patience, &mut row, &mut count);
            if state.0 == WBEM_S_TIMEDOUT.0 {
                return Err(ERROR_TIMEOUT.to_hresult().into());
            }
            state.ok()?;
            let [Some(row)] = row else { return Ok(rows) };
            let mut values = [const { String::new() }; N];
            for (value, column) in values.iter_mut().zip(columns) {
                let (mut data, mut kind) = (VARIANT::new(), 0);
                row.Get(&HSTRING::from(column), 0, &mut data, Some(&mut kind), None)?;
                *value = BSTR::try_from(&data).unwrap_or_default().to_string().trim().into();
                // WMI hands a uint32 over as a signed number.
                if kind == CIM_UINT32.0 && let Ok(number) = value.parse::<i32>() {
                    *value = (number as u32).to_string();
                }
            }
            rows.push(values);
        }
    }
}

pub(crate) fn finish<const N: usize>(query: JoinHandle<Rows<N>>) -> Rows<N> {
    query.join().unwrap_or_else(|_| Err("внутренняя ошибка".into()))
}

/// A table that is missing or not allowed leaves only its own fields out.
fn optional<const N: usize>(query: JoinHandle<Rows<N>>) -> Vec<[String; N]> {
    finish(query).unwrap_or_default()
}

fn field(value: &str) -> String {
    if value.is_empty() { "—" } else { value }.into()
}

fn number(value: &str) -> f64 {
    value.parse().unwrap_or(0.0)
}

fn size(bytes: f64) -> String {
    grouped(bytes / 1_073_741_824.0, 0) + " ГБ"
}

/// From 20240131……
pub(crate) fn date(value: &str) -> String {
    let part = |from: usize, to: usize| value.get(from..to).filter(|s| s.bytes().all(|c| c.is_ascii_digit())).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let (year, month, day) = (part(0, 4), part(4, 6), part(6, 8));
    let days = match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    if year > 0 && (1..=days).contains(&day) { format!("{day:02}.{month:02}.{year:04}") } else { "—".into() }
}

fn video_memory(model: &str) -> String {
    let find = || {
        let adapters = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}").ok()?;
        adapters.enum_keys().take(1 << 16).flatten().filter(|name| name.parse::<u32>().is_ok()).find_map(|name| {
            let key = adapters.open_subkey(name).ok()?;
            let same = key.get_value::<String, _>("DriverDesc").is_ok_and(|desc| desc.to_lowercase() == model.to_lowercase());
            key.get_value::<u64, _>("HardwareInformation.qwMemorySize").ok().filter(|&bytes| same && bytes > 0)
        })
    };
    find().map_or("—".into(), |bytes| size(bytes as f64))
}

/// "8 P-ядер · 16 E-ядер" when the processor has both kinds.
fn core_kinds() -> Option<String> {
    let cpus = cpu::topology().ok()?;
    let mut classes: BTreeMap<u8, BTreeSet<u8>> = BTreeMap::new();
    for c in &cpus {
        classes.entry(c.efficiency).or_default().insert(c.core);
    }
    let [e, p] = classes.values().map(BTreeSet::len).collect::<Vec<_>>().try_into().ok()?;
    cpu::hybrid(&cpus).then(|| format!("{p} P-ядер · {e} E-ядер"))
}

fn system_cards(snapshot: &Snapshot) -> Vec<Card> {
    let processors = query(CIMV2, "Win32_Processor", ["Name", "NumberOfCores", "NumberOfLogicalProcessors", "L2CacheSize", "L3CacheSize", "SocketDesignation"]);
    let adapters = query(CIMV2, "Win32_VideoController",
        ["Name", "CurrentHorizontalResolution", "CurrentVerticalResolution", "CurrentRefreshRate", "DriverVersion", "DriverDate"]);
    let boards = query(CIMV2, "Win32_BaseBoard", ["Product", "Manufacturer", "Version"]);
    let bios = query(CIMV2, "Win32_BIOS", ["SMBIOSBIOSVersion", "ReleaseDate", "Manufacturer"]);
    let systems = query(CIMV2, "Win32_OperatingSystem",
        ["Caption", "Version", "BuildNumber", "OSArchitecture", "InstallDate", "TotalVisibleMemorySize", "FreePhysicalMemory"]);
    let modules = query(CIMV2, "Win32_PhysicalMemory",
        ["DeviceLocator", "SMBIOSMemoryType", "Manufacturer", "PartNumber", "Capacity", "ConfiguredClockSpeed", "ConfiguredVoltage"]);
    let slots = query(CIMV2, "Win32_PhysicalMemoryArray WHERE Use=3", ["MemoryDevices"]);

    let mut cards = vec![];
    let processors = optional(processors);
    for [name, cores, threads, l2, l3, socket] in &processors {
        let mut fields = pairs([("Модель", field(name).replace("(R)", "").replace("(TM)", "")), ("Ядра / потоки", format!("{} / {}", field(cores), field(threads)))]);
        for (name, kb) in [("Кеш L2", number(l2)), ("Кеш L3", number(l3))] {
            if kb > 0.0 {
                set(&mut fields, name, decimal(kb / 1024.0, 0, 2) + " МБ");
            }
        }
        if ["LGA", "AM", "Socket"].iter().any(|kind| socket.starts_with(kind)) {
            set(&mut fields, "Сокет", socket.clone());
        }
        if processors.len() == 1 {
            let kinds = core_kinds();
            let hybrid = kinds.is_some();
            if let Some(kinds) = kinds {
                set(&mut fields, "Типы ядер", kinds);
            }
            snapshot.cpu(&mut fields, hybrid);
        }
        cards.push(card("Процессор", fields));
    }
    for [name, width, height, rate, driver, released] in optional(adapters) {
        let name = field(&name);
        let mut fields = pairs([("Модель", name.clone()), ("Видеопамять", video_memory(&name))]);
        if !width.is_empty() && !height.is_empty() {
            set(&mut fields, "Разрешение", format!("{width} × {height}"));
        }
        if number(&rate) > 1.0 {
            set(&mut fields, "Частота обновления", format!("{rate} Гц"));
        }
        snapshot.gpu(&mut fields, &name);
        set(&mut fields, "Драйвер", field(&driver));
        set(&mut fields, "Дата драйвера", date(&released));
        cards.push(card("Видеокарта", fields));
    }
    let mut board = vec![];
    if let Some([name, maker, version]) = optional(boards).first() {
        board.extend(pairs([("Модель", field(name)), ("Производитель", field(maker)), ("Ревизия", field(version))]));
    }
    if let Some([version, released, maker]) = optional(bios).first() {
        board.extend(pairs([("Версия BIOS", field(version)), ("Дата BIOS", date(released)), ("Разработчик BIOS", field(maker))]));
    }
    if !board.is_empty() {
        cards.push(card("Материнская плата и BIOS", board));
    }
    let systems = optional(systems);
    for [caption, version, build, architecture, installed, ..] in &systems {
        let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let revision = key.as_ref().ok().and_then(|key| key.get_value::<u32, _>("UBR").ok()).map_or(String::new(), |revision| format!(".{revision}"));
        let minutes = unsafe { GetTickCount64() } / 60_000;
        cards.push(card("Windows", pairs([
            ("Редакция", field(caption)),
            ("Версия", key.ok().and_then(|key| key.get_value("DisplayVersion").ok()).unwrap_or_else(|| field(version))),
            ("Сборка", field(build) + &revision),
            ("Архитектура", field(architecture)),
            ("Дата установки", date(installed)),
            ("Время работы", format!("{} дн. {} ч {} мин", minutes / 1440, minutes / 60 % 24, minutes % 60)),
        ])));
    }
    let slots = optional(slots).iter().map(|[devices]| number(devices)).sum::<f64>() as usize;
    cards.push(memory(snapshot, optional(modules), slots, systems.iter().map(|os| (number(&os[5]), number(&os[6])))));
    cards
}

/// `systems` has the visible and the free memory in KB.
fn memory(snapshot: &Snapshot, rows: Vec<[String; 7]>, slots: usize, systems: impl Iterator<Item = (f64, f64)>) -> Card {
    let mut sizes: Vec<(f64, usize)> = vec![]; // and how many modules have it
    let mut modules = vec![];
    for [locator, kind, manufacturer, model, capacity, rate, voltage] in &rows {
        let bytes = number(capacity);
        match sizes.iter_mut().find(|s| s.0 == bytes) {
            Some(same) => same.1 += 1,
            None => sizes.push((bytes, 1)),
        }
        let slot = locator.to_ascii_lowercase().find("dimm").map_or(locator.as_str(), |at| &locator[at..]);
        let mut module = Module {
            slot: field(slot),
            r#type: match kind.as_str() { "24" => "DDR3", "26" => "DDR4", "30" => "LPDDR4", "34" => "DDR5", "35" => "LPDDR5", _ => "—" }.into(),
            manufacturer: field(manufacturer),
            model: field(model),
            capacity: size(bytes),
            speed: if number(rate) > 0.0 { format!("{rate} MT/s") } else { "—".into() },
            voltage: if number(voltage) > 0.0 { decimal(number(voltage) / 1000.0, 0, 3) + " В" } else { "—".into() },
            ..Default::default()
        };
        snapshot.memory(&mut module);
        modules.push(module);
    }
    modules.sort_by(|a, b| a.slot.cmp(&b.slot));
    let mut fields = vec![];
    if !rows.is_empty() {
        fields = pairs([
            ("Установлено", size(sizes.iter().map(|s| s.0 * s.1 as f64).sum())),
            ("Конфигурация", sizes.iter().map(|s| format!("{} × {}", s.1, size(s.0))).collect::<Vec<_>>().join(" + ")),
            ("Занято слотов", if slots >= rows.len() { format!("{} из {slots}", rows.len()) } else { rows.len().to_string() }),
        ]);
    }
    for (total, free) in systems.filter(|s| s.0 > 0.0) {
        set(&mut fields, "Используется", grouped((total - free) / 1_048_576.0, 1) + " ГБ");
        set(&mut fields, "Доступно", grouped(free / 1_048_576.0, 1) + " ГБ");
    }
    if fields.is_empty() {
        fields = pairs([("Состояние", "Нет данных".into())]);
    }
    Card { modules: Some(modules), timings: Some(snapshot.timings()), ..card("Оперативная память", fields) }
}

/// The same cards with fresh sensor values: no WMI, so it is cheap enough to repeat while the section is open.
fn live(mut cards: Vec<Card>, snapshot: &Snapshot) -> Vec<Card> {
    for card in &mut cards {
        let value = |name: &str| card.fields.iter().find(|f| f.0 == name).map(|f| f.1.clone());
        if card.title == "Процессор" && value("Потребление").is_some() {
            let hybrid = value("Типы ядер").is_some();
            snapshot.cpu(&mut card.fields, hybrid);
        } else if card.title == "Видеокарта" {
            let model = value("Модель").unwrap_or("—".into());
            snapshot.gpu(&mut card.fields, &model);
        }
        card.modules.iter_mut().flatten().for_each(|m| snapshot.memory(m));
        if card.timings.is_some() {
            card.timings = Some(snapshot.timings());
        }
    }
    cards
}

/// Number and model of every drive, by number.
pub(crate) fn disks() -> Vec<(u32, String)> {
    let mut disks: Vec<_> = optional(query(CIMV2, "Win32_DiskDrive", ["Index", "Model"])).iter().map(|[index, model]| (number(index) as u32, field(model))).collect();
    disks.sort_by_key(|d| d.0);
    disks
}

fn drive_cards() -> Res<Vec<Card>> {
    // The counters need administrator rights.
    let counters = query(STORAGE, "MSFT_StorageReliabilityCounter", ["DeviceId", "Temperature", "Wear"]);
    let found = finish(query(STORAGE, "MSFT_PhysicalDisk", ["DeviceId", "BusType", "HealthStatus", "FriendlyName", "Size"]))?;
    let counters: HashMap<_, _> = optional(counters).into_iter().map(|[id, temperature, wear]| (id, [temperature, wear])).collect();
    Ok(found.iter().map(|row| {
        let log = if row[1] == NVME { row[0].parse().ok().and_then(drives::smart) } else { None };
        drive_card(row, counters.get(&row[0]), log)
    }).collect())
}

/// The SMART log is more exact than the counters of Windows: `counted` has the temperature and the wear.
fn drive_card([id, bus, health, name, bytes]: &[String; 5], counted: Option<&[String; 2]>, log: Option<[u8; 512]>) -> Card {
    let bus = match bus.as_str() { NVME => "NVMe", "11" => "SATA", "7" => "USB", _ => "Диск" };
    let counted = |i: usize| counted.and_then(|c| c[i].parse::<i32>().ok());
    let temperature = log.map_or_else(|| counted(0), |log| Some(u16::from_le_bytes([log[1], log[2]]) as i32 - 273));
    let wear = log.map_or_else(|| counted(1), |log| Some(log[5] as i32));
    let health = match health.as_str() {
        _ if log.is_some_and(|log| log[0] != 0) => "Предупреждение SMART",
        "0" => "Исправен",
        "1" => "Внимание",
        "2" => "Ошибка",
        _ => "—",
    };
    let total = |at: usize| log.map(|log| u64::from_le_bytes(log[at..at + 8].try_into().unwrap()) as f64);
    card(&field(name), pairs([
        (&format!("Диск {}", field(id)), format!("{bus} · {}", if bytes.is_empty() { "—".into() } else { size(number(bytes)) })),
        ("Состояние", health.into()),
        ("Температура", temperature.filter(|t| (1..150).contains(t)).map_or("—".into(), |t| format!("{t} °C"))),
        ("Остаток ресурса", wear.map_or("—".into(), |wear| format!("{} %", (100 - wear).max(0)))),
        ("Записано", total(48).map_or("—".into(), |units| grouped(units * 512_000.0 / 1e12, 2) + " ТБ")),
        ("Время работы", total(128).map_or("—".into(), |hours| grouped(hours, 0) + " ч")),
    ]))
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let snapshot = || Snapshot::read(m["map"].as_str().unwrap_or(MAP)); // the name is given by tests
    Some(match op {
        "systemCards" => Ok(json!(system_cards(&snapshot()))),
        "systemLive" => serde_json::from_value(m["cards"].clone()).map(|cards| json!(live(cards, &snapshot()))).map_err(|e| e.to_string()),
        "driveCards" => drive_cards().map(|cards| json!(cards)),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::programs::on_com_thread;

    #[test]
    fn only_real_dates_are_shown() {
        for (value, text) in [("20240229000000.000000+000", "29.02.2024"), ("20230229", "—"), ("2024", "—"), ("", "—"), ("********", "—"), ("20241301", "—"), ("+0240101", "—")] {
            assert_eq!(date(value), text);
        }
    }

    #[test]
    fn memory_is_summed_up() {
        let row = |slot: &str, bytes: u64| [slot, "34", "", "X", &bytes.to_string(), "6000", "1350"].map(String::from);
        let rows = vec![row("Controller1-DIMMB2", 16 << 30), row("Controller0-DIMMA2", 32 << 30), row("DIMMC1", 16 << 30)];
        let card = memory(&Snapshot::default(), rows, 4, [(0.0, 5.0)].into_iter());
        assert_eq!(card.fields, pairs([("Установлено", "64 ГБ".into()), ("Конфигурация", "2 × 16 ГБ + 1 × 32 ГБ".into()), ("Занято слотов", "3 из 4".into())]));
        let modules = card.modules.unwrap();
        assert_eq!(modules.iter().map(|m| m.slot.as_str()).collect::<Vec<_>>(), ["DIMMA2", "DIMMB2", "DIMMC1"]);
        assert_eq!((&*modules[0].r#type, &*modules[0].manufacturer, &*modules[0].speed, modules[0].voltage.clone()), ("DDR5", "—", "6000 MT/s", decimal(1.35, 0, 3) + " В"));
        assert_eq!(memory(&Snapshot::default(), vec![], 0, [].into_iter()).fields, pairs([("Состояние", "Нет данных".into())]));
    }

    #[test]
    fn a_drive_shows_its_log_or_the_counters() {
        let values = |bus: &str, health: &str, counted: Option<[&str; 2]>, log: Option<[u8; 512]>| {
            let row = ["1", bus, health, "", ""].map(String::from);
            drive_card(&row, counted.map(|c| c.map(String::from)).as_ref(), log).fields.into_iter().map(|f| f.1).collect::<Vec<_>>()
        };
        assert_eq!(values("11", "1", Some(["35", "7"]), None), ["SATA · —", "Внимание", "35 °C", "93 %", "—", "—"]);
        assert_eq!(values("8", "5", Some(["0", ""]), None), ["Диск · —", "—", "—", "—", "—", "—"]);
        assert_eq!(values("17", "0", None, None), ["NVMe · —", "Исправен", "—", "—", "—", "—"]);
        let mut log = [0; 512];
        (log[0], log[1], log[2], log[5], log[48], log[128]) = (4, 0x3B, 1, 120, 0, 9);
        assert_eq!(values("17", "0", Some(["35", "7"]), Some(log)), ["NVMe · —", "Предупреждение SMART", "42 °C", "0 %", &(grouped(0.0, 2) + " ТБ"), "9 ч"]);
    }

    #[test]
    fn a_table_that_does_not_answer_is_an_error() {
        let error = on_com_thread(|| unsafe { read(CIMV2, "Win32_Service", ["Name"], 0) }.map_err(|e| e.code())).unwrap().unwrap_err();
        assert_eq!(error, ERROR_TIMEOUT.to_hresult());
    }

    #[test]
    fn a_missing_table_is_an_error() {
        let error = finish(query(CIMV2, "Win32_NoSuchTable", ["Name"])).unwrap_err();
        assert!(error.contains("0x80041010"), "{error}");
        assert_eq!(optional(query(CIMV2, "Win32_OperatingSystem", ["Caption"])).len(), 1);
    }
}
