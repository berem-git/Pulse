//! «Обновить программы»: winget of Windows knows the latest versions, downloads them and compares the checksums.
//! The page supplies ids; only a program winget itself offers is updated.
use crate::disk::Res;
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
use windows::core::{HSTRING, PWSTR};

/// A command of winget: its arguments; the exit code and what it printed.
pub(crate) type Run<'a> = &'a dyn Fn(&[&str]) -> Res<(u32, String)>;

/// The full name of an app of the Store this user has.
pub(crate) fn package(family: &str) -> Option<HSTRING> {
    let family = HSTRING::from(family);
    let (mut count, mut size) = (0, 0);
    unsafe {
        let _ = GetPackagesByPackageFamily(&family, &mut count, None, &mut size, PWSTR::null()); // only the sizes
        if count == 0 {
            return None;
        }
        let mut names = vec![PWSTR::null(); count as usize];
        let mut text = vec![0u16; size as usize];
        if GetPackagesByPackageFamily(&family, &mut count, Some(names.as_mut_ptr()), &mut size, PWSTR(text.as_mut_ptr())) != ERROR_SUCCESS {
            return None;
        }
        names[0].to_hstring().ok()
    }
}

/// The program inside the package, in the folder only Windows can change. The short name `winget` lies in a folder of the user, where any
/// program could put its own, and this process would run it as administrator.
fn program() -> Option<PathBuf> {
    let package = package("Microsoft.DesktopAppInstaller_8wekyb3d8bbwe")?;
    unsafe {
        let mut path = vec![0u16; 1024];
        let mut length = path.len() as u32;
        if GetPackagePathByFullName(&package, &mut length, PWSTR(path.as_mut_ptr())) != ERROR_SUCCESS {
            return None;
        }
        let path = String::from_utf16_lossy(&path[..(length as usize).saturating_sub(1)]); // without the final zero
        Some(PathBuf::from(path).join("winget.exe")).filter(|file| file.is_file())
    }
}

pub(crate) fn winget(arguments: &[&str]) -> Res<(u32, String)> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let program = program().ok_or("В Windows нет winget. Установите или обновите «Установщик приложений» в Microsoft Store.")?;
    let output = Command::new(program).args(arguments).args(["--source", "winget", "--disable-interactivity"]).stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW).output().map_err(|e| format!("winget не запустился: {e}"))?;
    Ok((output.status.code().unwrap_or(-1) as u32, String::from_utf8_lossy(&output.stdout).into_owned()))
}

/// The rows of the table winget prints: name, id, version, available version. Its words are in the language of Windows, so the columns are
/// found by where the words of the header start. A column with nothing in it is left out by winget.
pub(crate) fn table(text: &str) -> Vec<[String; 4]> {
    // The progress it draws first ends with \r.
    let lines: Vec<&str> = text.lines().map(|line| line.trim_end_matches('\r').rsplit('\r').next().unwrap_or_default()).collect();
    let Some(ruler) = lines.iter().position(|line| line.len() > 20 && line.bytes().all(|b| b == b'-')).filter(|&i| i > 0) else { return vec![] };
    let header: Vec<char> = lines[ruler - 1].chars().collect();
    let starts: Vec<usize> = (0..header.len()).filter(|&i| header[i] != ' ' && (i == 0 || header[i - 1] == ' ')).collect();
    lines[ruler + 1..].iter().take_while(|line| !line.trim().is_empty()).map(|line| {
        let line: Vec<char> = line.chars().collect();
        std::array::from_fn(|i| {
            let from = starts.get(i).copied().unwrap_or(line.len()).min(line.len());
            let to = starts.get(i + 1).copied().unwrap_or(line.len()).clamp(from, line.len());
            line[from..to].iter().collect::<String>().trim().to_string()
        })
    }).filter(|[_, id, version, _]: &[String; 4]| !id.is_empty() && !version.is_empty() && !id.contains([' ', '…']) && !id.starts_with('-')).collect()
}

const NOTHING_FOUND: u32 = 0x8A15_0014;

/// What of winget's catalogue is on this PC.
pub(crate) fn installed(run: Run) -> Res<Vec<[String; 4]>> {
    let (code, text) = run(&["list"])?;
    let rows = table(&text);
    if rows.is_empty() && code != NOTHING_FOUND {
        return Err(if code == 0 { "Не удалось прочитать список winget.".into() } else { told(code).unwrap_err() });
    }
    Ok(rows)
}

/// What can be updated. An unknown version would be offered again and again.
fn state(run: Run) -> Res<Value> {
    let rows = installed(run)?;
    let mut updates: Vec<Value> = vec![];
    for [name, id, version, available] in &rows {
        if !available.is_empty() && version.contains(|c: char| c.is_ascii_digit()) && updates.iter().all(|other| other["id"] != id.as_str()) {
            updates.push(json!({ "id": id, "name": name, "version": version, "available": available }));
        }
    }
    Ok(json!({ "updates": updates }))
}

/// The meaning of an exit code. True: done, and Windows has to restart to finish.
pub(crate) fn told(code: u32) -> Res<bool> {
    Err(match code {
        0 => return Ok(false),
        0x8A15_0109 => return Ok(true),
        0x8A15_0008 | 0x8A15_0107 => "не удалось скачать, проверьте интернет".into(),
        0x8A15_0011 => "контрольная сумма не совпала, установка отменена".into(),
        0x8A15_002B => "новая версия не подходит этому компьютеру".into(),
        0x8A15_0101 | 0x8A15_0103 | 0x8A15_0111 => "программа открыта, закройте её и повторите".into(),
        0x8A15_0102 => "Windows уже устанавливает другую программу, повторите позже".into(),
        0x8A15_0105 => "не хватает места на диске".into(),
        0x8A15_010A => "сначала перезагрузите компьютер".into(),
        0x8A15_010C => "установка отменена".into(),
        _ => format!("winget вернул ошибку 0x{code:08X}"),
    })
}

/// Without questions: the user has agreed to the licences in Pulse.
pub(crate) fn upgrade(run: Run, id: &str) -> Res<bool> {
    if !installed(run)?.iter().any(|row| row[1] == id && !row[3].is_empty()) {
        return Err("обновления больше нет".into());
    }
    told(run(&["upgrade", "--id", id, "--exact", "--silent", "--accept-package-agreements", "--accept-source-agreements"])?.0)
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let id = m["id"].as_str().unwrap_or_default();
    Some(match op {
        "wingetState" => state(&winget),
        "wingetUpgrade" => upgrade(&winget, id).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const LIST: &str = "\r   - \r   \\ \rИмя                 ИД                  Версия  Доступно\r\n\
        ------------------------------------------------------\r\n\
        Видеоплеер VLC      VideoLAN.VLC        3.0.20  3.0.24\r\n\
        Git                 Git.Git             2.55.0  2.56.1.2\r\n\
        Git                 Git.Git             2.54.0  2.56.1.2\r\n\
        Без версии          Some.Program        Unknown 1.0\r\n\
        Обрезанное имя      Very.Long.Identif…  1.0     2.0\r\n\
        NanaZip             M2Team.NanaZip      7.0     \r\n\
        \r\n\
        Доступно обновлений: 3.\r\n";

    fn fake<'a>(code: u32, log: &'a RefCell<Vec<String>>) -> impl Fn(&[&str]) -> Res<(u32, String)> + 'a {
        move |arguments| {
            if arguments == ["list"] {
                return Ok((0, LIST.into()));
            }
            log.borrow_mut().push(arguments[..3].join(" "));
            Ok((code, String::new()))
        }
    }

    #[test]
    fn the_table_is_read_in_any_language() {
        let rows = table(LIST);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0], ["Видеоплеер VLC", "VideoLAN.VLC", "3.0.20", "3.0.24"]);
        assert_eq!(rows[4], ["NanaZip", "M2Team.NanaZip", "7.0", ""]);
        // Nothing to update: winget leaves the column out.
        assert_eq!(table("Name Id      Version\r\n---------------------\r\nGit  Git.Git 2.55.0\r\n"), [["Git", "Git.Git", "2.55.0", ""].map(String::from)]);
        for nothing in ["", "Нет программ", "---------------------------"] {
            assert!(table(nothing).is_empty(), "{nothing}");
        }
    }

    #[test]
    fn updates_are_offered_once() {
        let log = RefCell::default();
        let state = state(&fake(0, &log)).unwrap();
        assert_eq!(state["updates"].as_array().unwrap().iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["VideoLAN.VLC", "Git.Git"]);
        assert_eq!(installed(&|_: &[&str]| Ok((NOTHING_FOUND, String::new()))), Ok(vec![]));
        assert!(installed(&|_: &[&str]| Ok((0, "?".into()))).is_err() && installed(&|_: &[&str]| Ok((0x8A15_0107, String::new()))).is_err());
    }

    #[test]
    fn only_what_winget_offers_is_updated() {
        let log = RefCell::default();
        let run = fake(0, &log);
        assert!(upgrade(&run, "M2Team.NanaZip").is_err() && upgrade(&run, "--all").is_err() && upgrade(&run, "").is_err());
        assert!(log.borrow().is_empty());
        assert_eq!(upgrade(&run, "Git.Git"), Ok(false));
        assert_eq!(log.take(), ["upgrade --id Git.Git"]);
        assert_eq!(upgrade(&fake(0x8A15_0109, &log), "Git.Git"), Ok(true));
        assert!(upgrade(&fake(0x8A15_0011, &log), "Git.Git").unwrap_err().contains("контрольная сумма"));
        assert!(upgrade(&fake(1, &log), "Git.Git").unwrap_err().contains("0x00000001"));
    }

    /// Only reads. --nocapture shows what this PC has.
    #[test]
    #[ignore = "needs winget and the network"]
    fn this_computer_is_read() {
        println!("{:?}", program());
        println!("{:#}", state(&winget).unwrap());
    }
}
