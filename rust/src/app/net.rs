//! «Сеть» for the page. A check takes 20 seconds: never on the thread of the window.
use super::limits::kept;
use super::settings::replace;
use super::tools::background;
use super::window::{attempt, lock, post};
use super::{folder, web};
use crate::net::{self, Kept};
use crate::shared::Res;
use serde_json::{Value, json};
use std::io::Write;
use std::sync::Mutex;

/// The DNS servers of before Pulse.
const BEFORE: &str = "dns-before.json";

fn save(kept: &Kept) -> Res<()> {
    let text = serde_json::to_vec(kept).map_err(|e| e.to_string())?;
    replace(&folder().join(BEFORE), |to| to.write_all(&text)).map_err(|e| format!("{BEFORE} не записался: {e}"))
}

pub fn on_message(kind: &str, m: &Value) {
    let (kind, m) = (kind.to_string(), m.clone());
    background(move || {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _work = lock(&ONE_AT_A_TIME);
        // Also an error: the page waits for this.
        let send = |kind: &str, answer: Res<Value>, report: Option<&str>| {
            let mut answer = answer.unwrap_or_else(|e| json!({ "error": e }));
            (answer["type"], answer["report"]) = (kind.into(), report.into());
            post(move || web::send(answer));
        };
        if kind == "netCheck" {
            let step = |text: &'static str| post(move || web::send(json!({ "type": "netStep", "text": text })));
            send(&kind, attempt(|| net::check(m["load"] == true, &step)), None);
            return Ok(());
        }
        let done = match kind.as_str() {
            "netDns" => Some(attempt(|| net::choose(Some(m["id"].as_str().unwrap_or_default()), &mut kept(BEFORE), &save))),
            "netUndo" => Some(attempt(|| net::choose(None, &mut kept(BEFORE), &save))),
            "netSaving" => Some(attempt(|| net::set_saving(m["id"].as_str().unwrap_or_default(), m["on"] == true))),
            _ => None,
        };
        let report = done.as_ref().map(|done| match done {
            Ok(()) if kind == "netSaving" => "Готово. Карта перезапущена с новой настройкой.",
            Ok(()) => "Готово. Новый DNS уже работает, перезагрузка не нужна.",
            Err(e) => e,
        });
        // What is here is known at once, the DNS servers need a moment.
        send("net", attempt(|| net::state(false, &kept(BEFORE))), report);
        send("net", attempt(|| net::state(true, &kept(BEFORE))), None);
        Ok(())
    });
}
