//! «Для разработчиков» for the page. An installer takes minutes: never on the thread of the window.
use super::tools::background;
use super::window::{attempt, lock, post};
use super::{core, known, web};
use serde_json::{Value, json};
use std::sync::Mutex;
use windows::Win32::UI::Shell::FOLDERID_LocalAppData;

pub fn on_message(kind: &str, m: &Value) {
    if kind == "devEdit" {
        return background(|| core("devEdit", json!({})).map(drop));
    }
    let (kind, mut m) = (kind.to_string(), m.clone());
    background(move || {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _work = lock(&ONE_AT_A_TIME);
        // Also an error: the page waits for this. `report`: of a change, None after a mere look.
        let send = |look: Value, report: Option<&str>| {
            let mut state = attempt(|| core("devState", look)).unwrap_or_else(|e| json!({ "error": e }));
            (state["type"], state["report"]) = ("dev".into(), report.into());
            post(move || web::send(state));
        };
        if kind == "dev" {
            send(json!({ "quick": true }), None); // what is here is known at once, winget needs a moment
            send(json!({}), None);
            return Ok(());
        }
        m["local"] = known(&FOLDERID_LocalAppData).into();
        let working = web::Working::start(&format!("{}: {}…", m["name"].as_str().unwrap_or_default(), if kind == "devUpgrade" { "обновляю" } else { "меняю версию" }));
        let done = attempt(|| core(&kind, m));
        drop(working);
        let report = match &done {
            Ok(Value::Bool(true)) => "Готово. Перезагрузите компьютер, чтобы закончить.",
            Ok(_) => "Готово. Новая версия работает в терминалах и программах, открытых после этого.",
            Err(e) => e,
        };
        send(json!({}), Some(report));
        Ok(())
    });
}
