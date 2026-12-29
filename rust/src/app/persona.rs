//! «Персонализация» for the page. Installers, the network and questions: never on the thread of the window.
use super::window::{app, ask, attempt, confirm, lock, post};
use super::{core, folder, folders, known, wallpaper, web};
use crate::shared::Res;
use serde_json::{Value, json};
use std::sync::Mutex;
use std::thread;
use windows::Win32::UI::Shell::FOLDERID_ProgramFiles;
use windows::Win32::UI::WindowsAndMessaging::MB_ICONQUESTION;

pub fn on_message(kind: &str, m: &Value) {
    if matches!(kind, "lookPrograms" | "lookUpgrade") {
        return on_winget(kind.to_string(), m.clone());
    }
    let (kind, mut m) = (kind.to_string(), m.clone());
    thread::spawn(move || {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _work = lock(&ONE_AT_A_TIME);
        m["programs"] = known(&FOLDERID_ProgramFiles).into();
        m["folder"] = json!(folder());
        m["folders"] = folders();
        let working = web::Working;
        let done = attempt(|| if kind == "look" { Ok("") } else { act(&kind, &m) });
        let state = attempt(|| core("lookState", m));
        drop(working);
        ask(move || {
            match done {
                Ok("") => {}
                Ok(text) => web::toast(text, false),
                Err(e) => web::toast(&e, true),
            }
            match state {
                Ok(mut state) => {
                    state["type"] = "look".into();
                    state["wallpaper"] = app(|a| a.config.wallpaper.on).into();
                    web::send(state);
                }
                Err(e) => web::toast(&e, true),
            }
        });
    });
}

/// «Обновить программы». Updates take minutes, the mods do not wait for them.
fn on_winget(kind: String, m: Value) {
    thread::spawn(move || {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _work = lock(&ONE_AT_A_TIME);
        let working = web::Working::start(if kind == "lookUpgrade" { "Готовлю обновление программ…" } else { "Ищу обновления программ…" });
        let done = attempt(|| match kind.as_str() {
            "lookUpgrade" => upgrade(&m),
            _ => Ok(String::new()),
        });
        let state = attempt(|| core("wingetState", json!({})));
        drop(working);
        ask(move || {
            let mut report = String::new();
            match done {
                Ok(text) if text.is_empty() => {}
                Ok(text) => web::toast(&text, false),
                // Stays on the page: there can be a line for every program.
                Err(e) => report = e,
            }
            let mut state = state.unwrap_or_else(|e| json!({ "updates": [], "error": e }));
            state["report"] = report.into();
            state["type"] = "lookPrograms".into();
            web::send(state);
        });
    });
}

fn progress(text: String) {
    web::working(&text, 0, 0, false);
    post(move || web::send(json!({ "type": "lookProgress", "text": text })));
}

const TERMS: &str = "Pulse сделает это через winget, он входит в Windows. winget скачает установщики по адресам авторов и сверит контрольные суммы. \
    Нажимая «Да», вы принимаете лицензии этих программ.";

/// "" when the user gave up. One program after another; an error of one does not stop the others.
fn upgrade(m: &Value) -> Res<String> {
    let state = core("wingetState", json!({}))?;
    let chosen: Vec<(&str, &str)> = state["updates"].as_array().into_iter().flatten().filter(|row| m["ids"].as_array().is_some_and(|ids| ids.contains(&row["id"])))
        .map(|row| (row["id"].as_str().unwrap_or_default(), row["name"].as_str().unwrap_or_default())).collect();
    if chosen.is_empty() {
        return Err("Эти программы уже обновлены.".into());
    }
    let names: Vec<&str> = chosen.iter().map(|(_, name)| *name).collect();
    if !agreed(format!("Обновить программы ({})?\n\n{}\n\n{TERMS}\n\nСохраните работу и закройте эти программы: установщик может закрыть их сам.", chosen.len(), names.join("\n"))) {
        return Ok(String::new());
    }
    let (mut errors, mut restart) = (vec![], false);
    for (i, (id, name)) in chosen.iter().enumerate() {
        progress(format!("Обновляю {} из {}: {name}…", i + 1, chosen.len()));
        match core("wingetUpgrade", json!({ "id": id })) {
            Ok(more) => restart |= more == true,
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    let done = format!("Обновлено: {} из {}.", chosen.len() - errors.len(), chosen.len());
    if !errors.is_empty() {
        return Err(format!("{done}\n{}", errors.join("\n")));
    }
    Ok(if restart { format!("{done} Перезагрузите компьютер, чтобы закончить.") } else { done })
}

fn agreed(text: String) -> bool {
    confirm(text, "Pulse · Персонализация", MB_ICONQUESTION)
}

/// "" when the user gave up.
fn act(kind: &str, m: &Value) -> Res<&'static str> {
    let id = m["id"].as_str().unwrap_or_default();
    // Pointers need no Windhawk, and the way back is one press away.
    if matches!(kind, "lookCursor" | "lookCursorSize" | "lookCursorBack") {
        core(kind, m.clone())?;
        return Ok(match kind { "lookCursor" => "Курсор изменён", "lookCursorSize" => "Размер изменён", _ => "Прежний курсор возвращён" });
    }
    let state = core("lookState", m.clone())?;
    if matches!(kind, "lookApply" | "lookSet" | "lookWindhawk") && state["windhawk"] != "ready" {
        let old = if state["windhawk"] == "old" { "Ваша версия Windhawk не умеет работать с другими программами. Она обновится, моды и настройки сохранятся.\n\n" } else { "" };
        if !agreed(format!("{old}Скачать Windhawk 2.0 с GitHub автора и установить?\n\n\
            Это бесплатная программа с открытым кодом, которая меняет вид Windows, 19 МБ. Версия 2.0 пока бета. \
            Windhawk встраивается в Проводник и другие программы; системные файлы не меняются.\n\n\
            Если игра с античитом перестанет запускаться, выйдите из Windhawk через его значок в трее.")) {
            return Ok("");
        }
        core("lookWindhawk", m.clone())?;
    }
    let new = |id: &str| state["mods"].get(id).is_none();
    let entries = |name: &str| state["catalog"][name].as_array().cloned().unwrap_or_default();
    const EXPLORER: &str = "Проводник закроется и откроется снова, панель задач на несколько секунд исчезнет. Если копируются файлы, дождитесь конца.";
    let icons = |id: &str| entries("mods").iter().any(|entry| entry["id"] == id && entry["icons"] == true);
    let icons_on = state["mods"].as_object().into_iter().flatten().any(|(id, own)| own["on"] == true && icons(id));
    let question = match kind {
        "lookWindhawk" => return Ok("Windhawk установлен. Выбирайте оформление."),
        "lookApply" if new(id) => entries("mods").iter().find(|entry| entry["id"] == id).map(|entry| {
            let word = |name: &str| entry[name].as_str().unwrap_or_default();
            let place = if entry["own"] == true { "Мод работает внутри самого Windhawk." } else if entry["everywhere"] == true { "Мод работает внутри всех запущенных программ." } else { "Мод работает внутри программ самой Windows, например Проводника." };
            let explorer = if entry["icons"] == true { format!("\n\n{EXPLORER}") } else { String::new() };
            format!("Включить «{}»?\n\n{}\n\nАвтор мода: {}. {place} Windhawk скачает его из своего каталога.{explorer}", word("title"), word("hint"), word("author"))
        }),
        "lookApply" if icons(id) => Some(format!("Сменить значки папок?\n\n{EXPLORER}")),
        "lookOff" if icons(id) => Some(format!("Вернуть обычные значки папок?\n\n{EXPLORER}")),
        "lookSet" => entries("sets").iter().find(|entry| entry["id"] == id).map(|entry| format!("Включить образ «{}»?\n\n\
            Изменятся панель задач, «Пуск», уведомления и Проводник. Темы, которые вы выбрали для них раньше, заменятся.", entry["title"].as_str().unwrap_or_default())),
        "lookReset" => Some(format!("Выключить всё, что включено на этой странице?\n\nWindows станет выглядеть как раньше, прежний курсор вернётся, живые обои выключатся. Настройки сохранятся, моды из самого Windhawk не изменятся.{}",
            if icons_on { format!("\n\n{EXPLORER}") } else { String::new() })),
        _ => None,
    };
    if question.is_some_and(|question| !agreed(question)) {
        return Ok("");
    }
    if kind == "lookReset" && state["cursor"]["before"].is_string() {
        core("lookCursorBack", m.clone())?;
    }
    if kind == "lookReset" {
        wallpaper::off()?;
    }
    if kind != "lookReset" || state["windhawk"] == "ready" {
        core(kind, m.clone())?;
    }
    Ok(match kind {
        "lookReset" => "Вид Windows возвращён",
        "lookOff" => "Выключено",
        _ => "Готово. Панель задач может мигнуть.",
    })
}
