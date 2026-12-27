//! «Персонализация»: mods of Windhawk, set through its own command line, and mouse pointers (cursors.rs).
//! The page supplies ids and values; only what is in look.json gets through, and that file is part of the program.
use crate::cursors;
use crate::disk::Res;
use crate::feeds::get;
use crate::icons;
use crate::shared::{tell, tell_loading};
use crate::updates::install;
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE};

static CATALOG: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("look.json")).expect("checked by a test"));

fn list(name: &str) -> &'static [Value] {
    CATALOG[name].as_array().map_or(&[], Vec::as_slice)
}

fn find(name: &str, id: &str) -> Res<&'static Value> {
    list(name).iter().find(|entry| entry["id"] == id).ok_or_else(|| "Неизвестная настройка.".into())
}

/// A command of windhawk-cli: its arguments, and the data it answers with.
type Run<'a> = &'a dyn Fn(&[&str]) -> Res<Value>;

/// The values of the page as arguments "key=value".
fn pairs(entry: &Value, values: &Value) -> Res<Vec<String>> {
    let values = values.as_object().ok_or("Нет настроек.")?;
    values.iter().map(|(key, value)| {
        let setting = entry["settings"].as_array().into_iter().flatten().find(|setting| setting["key"] == key.as_str()).ok_or("Неизвестная настройка.")?;
        let text = value.as_str().map_or_else(|| value.to_string(), String::from);
        let known = match setting["options"].as_array() {
            Some(options) => options.iter().any(|option| option[0] == text.as_str()),
            None => value.as_i64().zip(setting["min"].as_i64()).zip(setting["max"].as_i64()).is_some_and(|((n, min), max)| (min..=max).contains(&n)),
        };
        if known { Ok(format!("{key}={text}")) } else { Err("Недопустимое значение.".into()) }
    }).collect()
}

fn installed(run: Run) -> Res<Vec<Value>> {
    Ok(run(&["mod", "list"])?["mods"].as_array().cloned().unwrap_or_default())
}

/// What a mod starts with: the first option, or the size Windows itself has.
fn defaults(entry: &Value) -> Value {
    entry["settings"].as_array().into_iter().flatten().map(|setting| {
        let value = if setting["options"].is_array() { &setting["options"][0][0] } else { &setting["normal"] };
        (setting["key"].as_str().unwrap_or_default().to_string(), value.clone())
    }).collect::<serde_json::Map<_, _>>().into()
}

/// Installs the mod when it is not there. It starts working only with its settings in place.
fn apply(run: Run, id: &str, values: &Value) -> Res<()> {
    let entry = find("mods", id)?;
    let mut arguments = pairs(entry, values)?;
    let own = installed(run)?.into_iter().find(|own| own["id"] == id);
    if entry["icons"] == true && own.as_ref().is_some_and(|own| own["enabled"] == true) {
        run(&["mod", "disable", id])?; // or the mod asks in English whether to do what icons.rs does
    }
    if own.is_none() {
        tell(&format!("Скачиваю мод «{}»…", entry["title"].as_str().unwrap_or_default()), 0, 0);
        run(&["mod", "install", id, "--disabled"])?;
        let mut first = defaults(entry);
        for (key, value) in values.as_object().into_iter().flatten() {
            first[key] = value.clone();
        }
        arguments = pairs(entry, &first)?;
        arguments.extend(entry["fixed"].as_object().into_iter().flatten().map(|(key, value)| format!("{key}={}", value.as_str().unwrap_or_default())));
    }
    tell("Включаю…", 0, 0);
    if !arguments.is_empty() {
        let mut command = vec!["mod", "settings", "set", id];
        command.extend(arguments.iter().map(String::as_str));
        run(&command)?;
    }
    run(&["mod", "enable", id]).map(drop)
}

fn apply_set(run: Run, id: &str) -> Res<()> {
    let themes = find("sets", id)?["themes"].as_object().ok_or("Нет настроек.")?;
    themes.iter().try_for_each(|(id, theme)| apply(run, id, &json!({ "theme": theme })))
}

fn off(run: Run, id: &str) -> Res<()> {
    find("mods", id)?;
    run(&["mod", "disable", id]).map(drop)
}

/// Turns off everything of the catalogue that is on. Mods the user has chosen in Windhawk itself stay.
fn reset(run: Run) -> Res<()> {
    let own = installed(run)?;
    let on = own.iter().filter(|own| own["enabled"] == true).filter_map(|own| own["id"].as_str()).filter(|id| find("mods", id).is_ok());
    // Every one gets its try, the first error is told.
    on.map(|id| off(run, id)).fold(Ok(()), |all, one| all.and(one))
}

/// The state of the mods of the catalogue that are there: on or off, and their values.
fn state(run: Run) -> Res<Value> {
    let mut mods = serde_json::Map::new();
    for own in installed(run)? {
        let Some(id) = own["id"].as_str().filter(|id| find("mods", id).is_ok()) else { continue };
        let values = run(&["mod", "settings", "get", id]).map(|data| data["settings"].clone()).unwrap_or_default();
        mods.insert(id.into(), json!({ "on": own["enabled"], "values": values }));
    }
    Ok(mods.into())
}

// ---- Icons of folders

const JOURNAL: &str = r"SOFTWARE\Windhawk\Engine\ModsWritable\icon-resource-redirect\LocalStorage";
const FAILED: &str = "lastErrorThemeName";

/// The mod downloads the theme itself, after it is switched on: Explorer has to open again when the theme is there.
/// `value` reads what the mod has written down, `size` asks for the length of a file, `patience`: how long nothing may happen.
/// shortcut: on a line that needs over 30 s for a theme the copies of the mod get in each other's way; download it here if that is ever seen.
fn wait_theme(theme: &str, store: &Path, value: &dyn Fn(&str) -> Option<String>, size: &dyn Fn(&str) -> u64, patience: Duration) -> Res<()> {
    let Some((name, path)) = theme.split_once('|') else { return Ok(()) };
    let there = || value(&format!("themeFolder_{name}")).is_some_and(|folder| !folder.is_empty() && store.join(folder).is_dir());
    if there() {
        return Ok(());
    }
    tell("Скачиваю тему значков…", 0, 0);
    let total = size(&format!("https://ramensoftware.github.io/resource-redirect-themes/{path}"));
    let (mut done, mut moved) = (0, Instant::now());
    while !there() {
        let now = std::fs::metadata(store.join("_temp.zip")).map_or(0, |file| file.len());
        if now != done {
            (done, moved) = (now, Instant::now());
            tell_loading("тему значков", done, total);
        }
        // One copy of the mod may give up while another still downloads.
        let failed = value(FAILED).as_deref() == Some(name);
        if moved.elapsed() > if failed { patience / 10 } else { patience } {
            return Err("Тема значков не скачалась. Проверьте интернет и нажмите на неё ещё раз.".into());
        }
        std::thread::sleep(Duration::from_millis(250).min(patience / 10));
    }
    Ok(())
}

/// Length of a file on a site, 0 when it is not told.
fn size(url: &str) -> u64 {
    let mut length = 0;
    let _ = get(url, "", Duration::from_secs(10), |_, total| { length = total; false });
    length
}

fn is_icons(id: &str) -> bool {
    find("mods", id).is_ok_and(|entry| entry["icons"] == true)
}

fn refresh_icons(m: &Value) -> Res<()> {
    tell("Обновляю значки, Проводник перезапустится…", 0, 0);
    let folder = |name: &str| PathBuf::from(m["folders"][name].as_str().unwrap_or_default());
    icons::refresh(&folder("local"), &folder("windows"))
}

fn apply_icons(run: Run, id: &str, m: &Value) -> Res<()> {
    let machine = RegKey::predef(HKEY_LOCAL_MACHINE);
    // After one failure the mod does not try this theme again for four hours.
    let _ = machine.open_subkey_with_flags(JOURNAL, KEY_WRITE).and_then(|key| key.delete_value(FAILED));
    apply(run, id, &m["values"])?;
    let settings = run(&["mod", "settings", "get", id])?;
    let store = PathBuf::from(m["folders"]["programData"].as_str().unwrap_or_default()).join(r"Windhawk\Engine\ModsWritable\mod-storage").join(id);
    let value = |name: &str| machine.open_subkey_with_flags(JOURNAL, KEY_READ).and_then(|key| key.get_value(name)).ok();
    wait_theme(settings["settings"]["iconTheme"].as_str().unwrap_or_default(), &store, &value, &size, Duration::from_secs(60))?;
    refresh_icons(m)
}

// ---- Windhawk

/// The first version with a command line. shortcut: a beta; take the final 2.0 with its checksum when it is out.
const WINDHAWK_URL: &str = "https://github.com/ramensoftware/windhawk/releases/download/2.0.0-beta.1/windhawk_setup.exe";
const WINDHAWK_SHA256: &str = "C1B437E0A4684966AAFA19A61F74994D069F72D602DF273D7EBF7B6BC0FCE4F4";

/// Only in Program Files, where nobody but an administrator can change it: it runs with the rights of Pulse.
fn windhawk(programs: &Path) -> PathBuf {
    programs.join("Windhawk")
}

fn cli(programs: &Path, arguments: &[&str]) -> Res<Value> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = Command::new(windhawk(programs).join("windhawk-cli.exe")).arg("--json").args(arguments).creation_flags(CREATE_NO_WINDOW).output()
        .map_err(|e| format!("Windhawk не запустился: {e}"))?;
    answer(&output.stdout)
}

fn answer(output: &[u8]) -> Res<Value> {
    let mut answer: Value = serde_json::from_slice(output).map_err(|_| "Windhawk не ответил.")?;
    if answer["success"] == true {
        return Ok(answer["data"].take());
    }
    let error = &answer["error"];
    Err(match error["code"].as_str().unwrap_or_default() {
        "REPO_UNREACHABLE" => "Сайт Windhawk не отвечает. Проверьте интернет.".into(),
        "MOD_NOT_IN_REPO" => "Этого мода больше нет в каталоге Windhawk.".into(),
        "MOD_NUKED" => "Windhawk отключил этот мод как неисправный. Дождитесь его обновления.".into(),
        "UPDATE_IN_PROGRESS" => "Windhawk сейчас обновляется. Повторите позже.".into(),
        _ => format!("Windhawk: {}", error["message"].as_str().unwrap_or("неизвестная ошибка")),
    })
}

fn install_windhawk(programs: &Path, folder: &Path) -> Res<()> {
    let code = install("Windhawk", WINDHAWK_URL, WINDHAWK_SHA256, "/S /STANDARD", folder)?;
    if code != 0 || !windhawk(programs).join("windhawk-cli.exe").is_file() {
        return Err(format!("Windhawk не установился в Program Files (код {code})."));
    }
    Ok(())
}

/// The commands of the page for this part; None when `op` is not one of them.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    let path = |name: &str| PathBuf::from(m[name].as_str().unwrap_or_default());
    let (programs, id) = (path("programs"), m["id"].as_str().unwrap_or_default());
    let run = |arguments: &[&str]| cli(&programs, arguments);
    let user = RegKey::predef(HKEY_CURRENT_USER);
    Some(match op {
        "lookState" => {
            let home = windhawk(&programs);
            let ready = home.join("windhawk-cli.exe").is_file();
            let windhawk = if ready { "ready" } else if home.join("windhawk.exe").is_file() { "old" } else { "" };
            let (mods, error) = if ready { state(&run).map_or_else(|e| (json!({}), e), |mods| (mods, String::new())) } else { (json!({}), String::new()) };
            Ok(json!({ "catalog": *CATALOG, "mods": mods, "error": error, "windhawk": windhawk, "cursor": cursors::state(&user) }))
        }
        "lookApply" if is_icons(id) => apply_icons(&run, id, m).map(Value::from),
        "lookApply" => apply(&run, id, &m["values"]).map(Value::from),
        "lookSet" => apply_set(&run, id).map(Value::from),
        "lookOff" => off(&run, id).and_then(|()| if is_icons(id) { refresh_icons(m) } else { Ok(()) }).map(Value::from),
        "lookReset" => installed(&run).and_then(|own| {
            let icons = own.iter().any(|own| own["enabled"] == true && is_icons(own["id"].as_str().unwrap_or_default()));
            let done = reset(&run);
            if icons { done.and(refresh_icons(m)) } else { done }
        }).map(Value::from),
        "lookWindhawk" => install_windhawk(&programs, &path("folder")).map(Value::from),
        "lookCursor" => find("cursors", id).and_then(|entry| cursors::set(&user, entry, &path("folder"))).map(Value::from),
        "lookCursorSize" => cursors::resize(&user, &m["size"]).map(Value::from),
        "lookCursorBack" => cursors::restore(&user).map(Value::from),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Answers like windhawk-cli and keeps what it was asked. `own`: the mods there are, with their state.
    fn fake<'a>(own: &'a [(&str, bool)], log: &'a RefCell<Vec<String>>) -> impl Fn(&[&str]) -> Res<Value> + 'a {
        move |arguments| {
            if arguments == ["mod", "list"] {
                return Ok(json!({ "mods": own.iter().map(|(id, on)| json!({ "id": id, "enabled": on })).collect::<Vec<_>>() }));
            }
            log.borrow_mut().push(arguments[1..].join(" "));
            Ok(json!({ "settings": { "theme": "DockLike" } }))
        }
    }

    #[test]
    fn the_catalogue_is_whole() {
        assert!(!list("mods").is_empty() && !list("sets").is_empty());
        for (i, entry) in list("mods").iter().enumerate() {
            for field in ["id", "group", "title", "hint", "author"] {
                assert!(entry[field].as_str().is_some_and(|text| !text.is_empty()), "{field}: {entry}");
            }
            assert!(list("mods")[..i].iter().all(|other| other["id"] != entry["id"]), "{}", entry["id"]);
            pairs(entry, &defaults(entry)).unwrap();
        }
        for entry in list("cursors") {
            for field in ["id", "title", "author", "url", "folder"] {
                assert!(entry[field].as_str().is_some_and(|text| !text.is_empty()), "{field}: {entry}");
            }
            assert_eq!(entry["sha256"].as_str().unwrap().len(), 64);
            assert!(Path::new(&format!("../wwwroot/cursors/{}.png", entry["id"].as_str().unwrap())).is_file(), "{entry}");
        }
        for set in list("sets") {
            for (id, theme) in set["themes"].as_object().unwrap() {
                pairs(find("mods", id).unwrap(), &json!({ "theme": theme })).unwrap();
            }
        }
    }

    #[test]
    fn a_new_mod_starts_with_its_settings() {
        let log = RefCell::default();
        apply(&fake(&[], &log), "taskbar-icon-size", &json!({ "IconSize": 30 })).unwrap();
        assert_eq!(log.take(), ["install taskbar-icon-size --disabled",
            "settings set taskbar-icon-size IconSize=30 TaskbarButtonWidth=44 TaskbarHeight=48", "enable taskbar-icon-size"]);
        // One that is there keeps its other values.
        apply(&fake(&[("taskbar-icon-size", false)], &log), "taskbar-icon-size", &json!({ "IconSize": 30 })).unwrap();
        assert_eq!(log.take(), ["settings set taskbar-icon-size IconSize=30", "enable taskbar-icon-size"]);
        apply(&fake(&[], &log), "explorer-context-menu-classic", &json!({})).unwrap();
        assert_eq!(log.take(), ["install explorer-context-menu-classic --disabled", "enable explorer-context-menu-classic"]);
        apply_set(&fake(&[], &log), "macos").unwrap();
        assert_eq!(log.take().len(), 12);
    }

    #[test]
    fn an_icon_theme_is_waited_for() {
        const THEME: &str = "Night Sky|themes/Night%20Sky.zip";
        let store = std::env::temp_dir().join(format!("pulse-theme-{}", std::process::id()));
        std::fs::create_dir_all(&store).unwrap();
        let wait = |value: &dyn Fn(&str) -> Option<String>| wait_theme(THEME, &store, value, &|_| 0, Duration::from_millis(500));
        let stored = |name: &str| (name == "themeFolder_Night Sky").then(|| "Night Sky_2".to_string());
        assert!(wait(&|_| None).is_err(), "nobody downloads");
        assert!(wait(&stored).is_err(), "written down, but the folder is gone");
        let start = Instant::now();
        assert!(wait(&|name| (name == FAILED).then(|| "Night Sky".into())).is_err() && start.elapsed() < Duration::from_millis(400));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                std::fs::create_dir(store.join("Night Sky_2")).unwrap();
            });
            assert_eq!(wait(&stored), Ok(()));
        });
        assert_eq!(wait_theme("", &store, &|_| None, &|_| 0, Duration::ZERO), Ok(()), "no theme is chosen");
        std::fs::remove_dir_all(&store).unwrap();
        // The mod is off while its theme changes: it asks nothing.
        let log = RefCell::default();
        apply(&fake(&[("icon-resource-redirect", true)], &log), "icon-resource-redirect", &json!({ "disableThumbnails": 0 })).unwrap();
        assert_eq!(log.take(), ["disable icon-resource-redirect", "settings set icon-resource-redirect disableThumbnails=0", "enable icon-resource-redirect"]);
        assert_eq!(list("mods").iter().filter(|entry| entry["icons"] == true).count(), 1);
    }

    #[test]
    fn nothing_foreign_gets_through() {
        let log = RefCell::default();
        let run = fake(&[], &log);
        for (id, values) in [("no-such-mod", json!({})), ("--file", json!({})), ("taskbar-icon-size", json!({ "IconSize": 500 })), ("taskbar-icon-size", json!({ "IconSize": "30" })),
            ("taskbar-icon-size", json!({ "Other": 1 })), ("windows-11-taskbar-styler", json!({ "theme": "Other" })), ("taskbar-icon-size", Value::Null)] {
            assert!(apply(&run, id, &values).is_err(), "{id} {values}");
        }
        assert!(off(&run, "no-such-mod").is_err() && apply_set(&run, "none").is_err());
        assert!(log.take().is_empty());
    }

    #[test]
    fn a_reset_leaves_other_mods_alone() {
        let log = RefCell::default();
        let own = [("taskbar-icon-size", true), ("windows-animations", false), ("local@my-own", true)];
        reset(&fake(&own, &log)).unwrap();
        assert_eq!(log.take(), ["disable taskbar-icon-size"]);
        let state = state(&fake(&own, &log)).unwrap();
        assert_eq!(state.as_object().unwrap().len(), 2);
        assert_eq!(state["taskbar-icon-size"], json!({ "on": true, "values": { "theme": "DockLike" } }));
    }

    /// Only reads. --nocapture shows what this PC has.
    #[test]
    fn this_computer_is_read() {
        let state = call("lookState", &json!({ "programs": std::env::var("ProgramFiles").unwrap() })).unwrap().unwrap();
        println!("windhawk {}, cursor {}, mods {}, {}", state["windhawk"], state["cursor"], state["mods"], state["error"]);
        assert!(state["catalog"]["mods"].is_array() && state["mods"].is_object() && state["cursor"]["on"].is_string());
        assert!(call("tweakRows", &json!({})).is_none());
    }

    #[test]
    fn answers_of_windhawk() {
        assert_eq!(answer(br#"{"schemaVersion":1,"success":true,"data":{"mods":[]}}"#), Ok(json!({ "mods": [] })));
        assert!(answer(br#"{"success":false,"error":{"code":"REPO_UNREACHABLE","message":"x"}}"#).unwrap_err().contains("интернет"));
        assert_eq!(answer(br#"{"success":false,"error":{"code":"GENERIC","message":"x"}}"#), Err("Windhawk: x".into()));
        assert!(answer(b"").is_err());
    }

    /// cargo test --lib look -- --ignored
    #[test]
    #[ignore = "asks GitHub and the site of Windhawk"]
    fn mods_themes_and_pictures_are_still_there() {
        use rayon::prelude::*;
        let load = |url: String| {
            let mut body = vec![];
            get(&url.replace(' ', "%20"), "", std::time::Duration::from_secs(30), |part, _| { body.extend_from_slice(part); true }).map_err(|status| format!("{status}: {url}"))?;
            Ok::<_, String>(body)
        };
        let picture = |path: &str| {
            let url = if path.starts_with("https://") { path.to_string() } else { format!("https://raw.githubusercontent.com/ramensoftware/{path}") };
            load(url).map(|body| assert!(body.starts_with(b"\x89PNG") || body.starts_with(b"GIF8"), "{path}"))
        };
        let errors: Vec<String> = list("mods").par_iter().flat_map_iter(|entry| {
            let id = entry["id"].as_str().unwrap();
            let source = match load(format!("https://mods.windhawk.net/mods/{id}.wh.cpp")) {
                Ok(source) => String::from_utf8_lossy(&source).into_owned(),
                Err(e) => return vec![e],
            };
            let block = source.split("==WindhawkModSettings==").nth(1).and_then(|rest| rest.split("==/WindhawkModSettings==").next()).unwrap_or_default();
            let mut errors: Vec<String> = entry["picture"].as_str().and_then(|url| picture(url).err()).into_iter().collect();
            let mut wanted: Vec<String> = entry["fixed"].as_object().into_iter().flatten().map(|(key, _)| format!("- {key}:")).collect();
            for setting in entry["settings"].as_array().into_iter().flatten() {
                wanted.extend(setting["key"].as_str().unwrap().split('.').map(|part| format!("- {part}:")));
                for option in setting["options"].as_array().into_iter().flatten().filter(|option| option[0].as_str().is_some_and(|id| !id.contains('%') || id.contains('|'))) {
                    wanted.push(format!("- {}:", option[0].as_str().unwrap()));
                    errors.extend(option[2].as_str().filter(|file| !file.starts_with('#')).and_then(|file| picture(&format!("{}{file}", entry["pictures"].as_str().unwrap())).err()));
                }
            }
            errors.extend(wanted.into_iter().filter(|key| !block.contains(key.as_str())).map(|key| format!("{id}: {key}")));
            errors
        }).chain(list("sets").par_iter().filter_map(|set| picture(set["picture"].as_str().unwrap()).err())).collect();
        assert!(errors.is_empty(), "{errors:#?}");
    }
}
