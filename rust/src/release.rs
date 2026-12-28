//! New versions of Pulse itself: the latest release on GitHub, compared by the checksum GitHub names, takes the place of the files next to Pulse.exe.
//! Settings, pictures and pointers are not a part of a release and stay where they are.
use crate::feeds::download;
use crate::shared::{Res, tell};
use crate::updates::{fetched, unpack};
use serde_json::Value;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::{fs, io};

const LATEST: &str = "https://api.github.com/repos/berem-git/Pulse/releases/latest";
const PAGES: &str = "https://github.com/berem-git/Pulse/releases/";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Next to Pulse.exe: the unpacked release until it is in place, and the version before it with its settings, for the way back by hand.
const NEW: &str = "update-new";
const OLD: &str = "update-old";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub news: String, // «Что нового» of its notes, in Markdown
    pub date: String, // when it came out, as GitHub writes it
    pub size: u64,    // of the archive, bytes
    url: String,
    sha256: String,
}

fn numbers(version: &str) -> Option<Vec<u32>> {
    version.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<_>>>().filter(|numbers| numbers.len() == 3)
}

/// What the notes of a release say between «Что нового» and the next heading.
fn news(notes: &str) -> String {
    let lines: Vec<_> = notes.lines().skip_while(|line| !line.starts_with("### Что нового")).skip(1).take_while(|line| !line.starts_with("### ")).collect();
    lines.join("\n").trim().into()
}

/// The release GitHub describes, when it is newer than `own`.
fn newer(answer: &Value, own: &str) -> Res<Option<Release>> {
    let version = answer["tag_name"].as_str().unwrap_or_default().trim_start_matches('v');
    if numbers(version).ok_or("GitHub ответил непонятно. Попробуйте позже.")? <= numbers(own).unwrap_or_default() {
        return Ok(None);
    }
    let file = format!("Pulse-v{version}-win-x64.zip");
    let asset = answer["assets"].as_array().into_iter().flatten().find(|asset| asset["name"] == file.as_str())
        .ok_or_else(|| format!("Версия {version} вышла, но её архива на GitHub ещё нет. Попробуйте позже."))?;
    let url = asset["browser_download_url"].as_str().filter(|url| url.starts_with(PAGES)).ok_or("Неизвестный адрес архива.")?;
    let sha256 = asset["digest"].as_str().and_then(|text| text.strip_prefix("sha256:")).filter(|hash| hash.len() == 64)
        .ok_or("GitHub не назвал контрольную сумму архива. Скачайте его со страницы релиза.")?;
    let text = |field: &str| answer[field].as_str().unwrap_or_default();
    Ok(Some(Release { version: version.into(), page: format!("{PAGES}tag/v{version}"), news: news(text("body")), date: text("published_at").into(),
        size: asset["size"].as_u64().unwrap_or_default(), url: url.into(), sha256: sha256.to_uppercase() }))
}

pub fn latest() -> Res<Option<Release>> {
    let body = download(LATEST, || false).map_err(|status| match status {
        403 | 429 => "GitHub просит подождать. Попробуйте через час.",
        _ => "GitHub не отвечает. Проверьте интернет.",
    })?;
    newer(&serde_json::from_slice(&body).unwrap_or_default(), VERSION)
}

/// Downloads and unpacks the release next to Pulse and lets it check itself. Nothing is replaced yet.
pub fn prepare(release: &Release, home: &Path) -> Res<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let new = home.join(NEW);
    let work = || {
        fetched(&format!("Pulse {}", release.version), &release.url, &release.sha256, home, |_, archive| unpack(archive, &new, &[]))?;
        tell("Проверяю новую версию…", 0, 0);
        let program = new.join("Pulse.exe");
        let checked = Command::new(program).arg("--selftest").creation_flags(CREATE_NO_WINDOW).output().is_ok_and(|output| output.status.success());
        if checked && new.join("WebView2Loader.dll").is_file() { Ok(()) } else { Err("Новая версия не прошла проверку. Осталась прежняя.".into()) }
    };
    let done = work();
    if done.is_err() {
        let _ = fs::remove_dir_all(&new);
    }
    done
}

/// Puts the unpacked release in place: all of it or nothing. Windows lets the file of a running program be renamed, not a folder in use:
/// the page has to be closed.
pub fn replace(home: &Path) -> io::Result<()> {
    let (new, old) = (home.join(NEW), home.join(OLD));
    let names: Vec<_> = fs::read_dir(&new)?.map(|entry| entry.map(|entry| entry.file_name())).collect::<io::Result<_>>()?;
    if old.exists() {
        fs::remove_dir_all(&old)?;
    }
    fs::create_dir(&old)?;
    let mut moved = vec![];
    let mut work = || names.iter().try_for_each(|name| {
        for (from, to) in [(home.join(name), old.join(name)), (new.join(name), home.join(name))] {
            if from.exists() {
                fs::rename(&from, &to)?;
                moved.push((from, to));
            }
        }
        Ok(())
    });
    let done = work();
    if done.is_err() {
        for (from, to) in moved.iter().rev() {
            let _ = fs::rename(to, from);
        }
        return done;
    }
    let _ = fs::remove_dir(&new);
    let _ = fs::copy(home.join("config.json"), old.join("config.json"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn answer(version: &str) -> Value {
        json!({ "tag_name": format!("v{version}"), "assets": [{ "name": format!("Pulse-v{version}-win-x64.zip"), "digest": format!("sha256:{}", "ab".repeat(32)),
            "browser_download_url": format!("{PAGES}download/v{version}/Pulse-v{version}-win-x64.zip") }] })
    }

    #[test]
    fn only_a_newer_release_is_offered() {
        let found = newer(&answer("2.10.0"), "2.9.9").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.sha256), ("2.10.0", "AB".repeat(32)));
        assert_eq!(found.page, format!("{PAGES}tag/v2.10.0"));
        for own in ["2.10.0", "2.10.1", "3.0.0"] {
            assert_eq!(newer(&answer("2.10.0"), own), Ok(None), "{own}");
        }
        assert!(newer(&json!({}), "2.0.0").is_err() && newer(&answer("new"), "2.0.0").is_err());
        for (field, value) in [("name", json!("other.zip")), ("digest", Value::Null), ("digest", json!("sha256:12")), ("browser_download_url", json!("https://example.com/Pulse.zip"))] {
            let mut broken = answer("2.10.0");
            broken["assets"][0][field] = value;
            assert!(newer(&broken, "2.0.0").is_err(), "{field}");
        }
    }

    #[test]
    fn a_release_comes_with_its_news() {
        let mut full = answer("2.10.0");
        full["body"] = "Вступление\r\n### Что нового\r\n\r\n**Графики**\r\n\r\n- Первый\r\n- Второй\r\n\r\n### Важно: что не проверено\r\n\r\n- Не новость".into();
        (full["published_at"], full["assets"][0]["size"]) = ("2026-12-28T16:29:57Z".into(), 11_003_222.into());
        let found = newer(&full, "2.9.0").unwrap().unwrap();
        assert_eq!((found.news.as_str(), found.date.as_str(), found.size), ("**Графики**\n\n- Первый\n- Второй", "2026-12-28T16:29:57Z", 11_003_222));
        assert_eq!(newer(&answer("2.10.0"), "2.9.0").unwrap().unwrap().news, ""); // notes written in another way: the offer stays
    }

    #[test]
    fn all_files_or_none_are_replaced() {
        let home = std::env::temp_dir().join(format!("pulse-release-{}", std::process::id()));
        let read = |name: &str| fs::read_to_string(home.join(name)).unwrap_or_default();
        let fill = |folder: &str, text: &str| {
            fs::create_dir_all(home.join(folder).join("wwwroot")).unwrap();
            for name in ["Pulse.exe", r"wwwroot\index.html"] {
                fs::write(home.join(folder).join(name), text).unwrap();
            }
        };
        fill("", "1");
        fs::write(home.join(r"wwwroot\gone.js"), "1").unwrap();
        fs::write(home.join("config.json"), "mine").unwrap();
        fill(NEW, "2");
        fs::write(home.join(NEW).join("added.dll"), "2").unwrap();
        let held = fs::File::open(home.join(r"wwwroot\index.html")).unwrap();
        assert!(replace(&home).is_err(), "the page is open");
        assert_eq!([read("Pulse.exe"), read(r"wwwroot\index.html"), read("added.dll"), read(r"update-new\Pulse.exe")], ["1", "1", "", "2"]);
        drop(held);
        replace(&home).unwrap();
        assert_eq!([read("Pulse.exe"), read(r"wwwroot\index.html"), read(r"wwwroot\gone.js"), read("added.dll"), read("config.json")], ["2", "2", "", "2", "mine"]);
        assert_eq!([read(r"update-old\Pulse.exe"), read(r"update-old\wwwroot\gone.js"), read(r"update-old\config.json")], ["1", "1", "mine"]);
        assert!(!home.join(NEW).exists());
        fill(NEW, "3");
        replace(&home).unwrap();
        assert_eq!([read("Pulse.exe"), read(r"update-old\Pulse.exe")], ["3", "2"]);
        fs::remove_dir_all(&home).unwrap();
    }

    /// cargo test --lib release -- --ignored
    #[test]
    #[ignore = "downloads the latest release from GitHub"]
    fn the_real_release_is_whole() {
        let home = std::env::temp_dir().join(format!("pulse-latest-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let body = download(LATEST, || false).unwrap();
        let release = newer(&serde_json::from_slice(&body).unwrap(), "0.0.1").unwrap().unwrap();
        let done = prepare(&release, &home).and_then(|()| replace(&home).map_err(|e| e.to_string()));
        let there = home.join("Pulse.exe").is_file() && home.join(r"wwwroot\index.html").is_file();
        fs::remove_dir_all(&home).unwrap();
        assert!(done.is_ok() && there, "{done:?}");
    }
}
