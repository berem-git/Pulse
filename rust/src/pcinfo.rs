//! «Состояние SSD» and the questions to WMI.
use crate::disk::Res;
use crate::drives;
use crate::number::grouped;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::thread::JoinHandle;
use windows::Win32::Foundation::ERROR_TIMEOUT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Wmi::*;
use windows::core::{BSTR, HSTRING, VARIANT};

pub(crate) const CIMV2: &str = r"root\cimv2";
const STORAGE: &str = r"root\Microsoft\Windows\Storage";
/// BusType of MSFT_PhysicalDisk.
const NVME: &str = "17";

/// The fields travel as a list of pairs: their order is what the page shows.
#[derive(Serialize)]
struct Card {
    title: String,
    fields: Vec<(String, String)>,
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
    let label = format!("Диск {}", field(id));
    let fields = [
        (label.as_str(), format!("{bus} · {}", if bytes.is_empty() { "—".into() } else { size(number(bytes)) })),
        ("Состояние", health.into()),
        ("Температура", temperature.filter(|t| (1..150).contains(t)).map_or("—".into(), |t| format!("{t} °C"))),
        ("Остаток ресурса", wear.map_or("—".into(), |wear| format!("{} %", (100 - wear).max(0)))),
        ("Записано", total(48).map_or("—".into(), |units| grouped(units * 512_000.0 / 1e12, 2) + " ТБ")),
        ("Время работы", total(128).map_or("—".into(), |hours| grouped(hours, 0) + " ч")),
    ];
    Card { title: field(name), fields: fields.map(|(name, value)| (name.to_string(), value)).into() }
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, _: &Value) -> Option<Res<Value>> {
    (op == "driveCards").then(|| drive_cards().map(|cards| json!(cards)))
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
