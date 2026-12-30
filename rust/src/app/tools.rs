//! What the other sections do for the page: monitoring, disks, cleaning, programs, startup, tweaks. Anything slow or with a question runs on
//! a thread of its own, step by step, and goes to the thread of the window for the state, the dialogs and the page.
use super::page::{App, flag, int, text};
use super::window::{self, Pick, app, ask, attempt, confirm, guard, lock, post, visible, with};
use super::{core, dev, exe, folder, folders, gpu, known, limits, persona, rails, startup_folders, updates, user, wallpaper, web};
use crate::cards::Cards;
use crate::cleanup;
use crate::disk::DiskIndex;
use crate::monitor::{self, BOARD, CPU, GPU, MEMORY};
use crate::number::grouped;
use crate::overlay;
use crate::programs::base64;
use crate::shared::{Hardware, Moment, Res, ticks};
use crate::tweaks;
use rayon::prelude::*;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONQUESTION, MB_ICONWARNING};
use windows::core::{HSTRING, w};

/// Set to stop the work.
pub type Stop = Arc<AtomicBool>;
type Index = Arc<Mutex<DiskIndex>>;

#[derive(Default)]
pub struct Tools {
    monitor: Monitor,
    cleaning: Option<Stop>, // an analysis or a cleanup is running
    cleaned: bool,          // there is a finished analysis, `clean_list` is what the page shows of it
    clean_list: Value,
    disk: Option<Index>,
    disk_scan: Option<Stop>,
    copy_search: Option<Stop>,
    disk_query: u32, // number of the latest query: answers to older ones are dropped
    disk_roots: Vec<String>,
    picked_folder: Option<String>,
    programs: Programs,
    launching: bool,
    discovering: bool,
    catalog: Value,
    icons: HashSet<String>, // asked for by this page already
    removal: Removal,
    pub updates: updates::Updates,
}

#[derive(Default)]
struct Monitor {
    thread: Option<mpsc::Sender<Reading>>,
    busy: Stop,
    asked: Option<i64>, // when the page last asked for readings
    parts: u64,         // and for which ones
    dimms: Option<i64>, // when the memory modules were last read
}

struct Reading {
    hardware: Vec<Hardware>,
    parts: u64,
    dimms: bool,
}

/// «Программы»: as launcher.rs keeps them.
#[derive(Default)]
struct Programs {
    cpus: Value,
    items: Vec<Value>,
    selected: Option<usize>,
}

#[derive(Default)]
struct Removal {
    busy: bool,
    watching: bool,
    apps: Vec<Value>,
    target: Option<Value>, // is being uninstalled
    original: Vec<Value>,
    remaining: Vec<Value>,
}

/// Cards as the page gets them: the fields are an object in the order of the list.
pub fn ordered(cards: Value) -> Vec<impl Serialize> {
    #[derive(Serialize)]
    struct Card {
        title: Value,
        #[serde(serialize_with = "object")]
        fields: Vec<(String, String)>,
    }
    fn object<S: Serializer>(fields: &[(String, String)], to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(fields.iter().map(|(name, value)| (name, value)))
    }
    let Value::Array(cards) = cards else { return vec![] };
    cards.into_iter().map(|mut card| Card {
        title: card["title"].take(),
        fields: serde_json::from_value(card["fields"].take()).unwrap_or_default(),
    }).collect()
}

/// The names of launcher.rs are those of programs.json, the page knows them with a small first letter.
fn camel(value: &Value) -> Value {
    match value {
        Value::Array(list) => list.iter().map(camel).collect(),
        Value::Object(fields) => fields.iter().map(|(name, value)| (name[..1].to_lowercase() + &name[1..], camel(value))).collect::<serde_json::Map<_, _>>().into(),
        other => other.clone(),
    }
}

fn is_current(shown: &Option<Arc<impl ?Sized>>, own: &Arc<impl ?Sized>) -> bool {
    shown.as_ref().is_some_and(|shown| std::ptr::addr_eq(Arc::as_ptr(shown), Arc::as_ptr(own)))
}

fn stop(work: &mut Option<Stop>) {
    if let Some(stop) = work.take() {
        stop.store(true, SeqCst);
    }
}

pub const CANCELLED: &str = "cancelled"; // the error of disk.rs, cleanup.rs and removal.rs after a stop

impl Tools {
    pub fn load() -> Res<Self> {
        let cpus = core("programTopology", json!({}))?;
        let items = core("programLoad", json!({ "file": profiles_file() }))?.as_array().cloned().unwrap_or_default();
        Ok(Self { programs: Programs { cpus, selected: (!items.is_empty()).then_some(0), items }, ..Default::default() })
    }

    pub fn forget_page(&mut self) {
        match &self.cleaning {
            Some(work) => work.store(true, SeqCst),
            None if self.cleaned => { thread::spawn(cleanup::clear); }
            None => {}
        }
        (self.cleaned, self.clean_list) = (false, Value::Null);
        self.catalog = Value::Null;
        self.icons.clear();
        self.release_disk();
    }

    /// At the end of the program.
    pub fn stop(&mut self) {
        stop(&mut self.cleaning);
        self.release_disk();
    }

    pub fn close(self) {
        let until = Instant::now() + Duration::from_secs(1); // do not close the hardware under a read in flight
        while self.monitor.busy.load(SeqCst) && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        let _ = core("monitorDispose", json!({}));
    }

    fn release_disk(&mut self) {
        stop(&mut self.copy_search);
        stop(&mut self.disk_scan);
        self.disk_query += 1;
        if let Some(index) = self.disk.take() {
            thread::spawn(move || drop(index)); // millions of names
        }
    }
}

impl App {
    /// The page shows readings. While the window is open, the processor with its Vcore and the card are read on every page: their graphs have no holes then.
    fn page_wants(&self) -> u64 {
        let m = &self.tools.monitor;
        let asked = if m.asked.is_some_and(|asked| ticks() - asked < 5000) { m.parts } else { 0 };
        if visible() { asked | CPU | GPU | BOARD } else { asked }
    }

    /// Or the overlay is drawing over a game at this moment.
    fn wanted(&self) -> u64 {
        self.page_wants() | overlay::needs()
    }

    pub fn read_monitor_if_wanted(&mut self) {
        if self.wanted() != 0 {
            self.read_monitor();
        }
    }

    /// Reads only what is wanted, the rest of the hardware is left alone. On a thread of its own, one read at a time: the card takes ~70 ms and
    /// the SMBus may be held by another tool (HWiNFO); neither may delay the fan loop.
    pub fn read_monitor(&mut self) {
        let parts = self.wanted();
        let seen = self.page_wants() & MEMORY != 0;
        let m = &mut self.tools.monitor;
        if m.busy.swap(true, SeqCst) {
            return;
        }
        let dimms = seen || m.dimms.is_none_or(|last| ticks() - last >= 9500); // the SMBus is slow and a module warms up slowly
        if dimms {
            m.dimms = Some(ticks());
        }
        let thread = m.thread.get_or_insert_with(|| {
            let (sender, receiver) = mpsc::channel::<Reading>();
            let busy = m.busy.clone();
            thread::spawn(move || {
                let mut cards = Cards::new();
                for wanted in receiver {
                    let _ = attempt(|| { // a readout only
                        let more = cards.read(wanted.parts & GPU != 0, wanted.parts & MEMORY != 0, wanted.dimms);
                        monitor::collect(&wanted.hardware.iter().chain(&more).collect::<Vec<_>>(), wanted.parts);
                        Ok(())
                    });
                    busy.store(false, SeqCst);
                }
            });
            sender
        });
        let hardware = self.fans.machine().hardware().to_vec();
        if thread.send(Reading { hardware, parts, dimms }).is_err() {
            m.busy.store(false, SeqCst);
        }
    }

    /// `m`: the message of the page; «Мониторинг» names its page and the rows it draws graphs of.
    fn read_tools(&mut self, kind: &str, m: &Value) {
        let charts = m["charts"].clone();
        if kind == "monitor" {
            let before = self.wanted();
            self.tools.monitor.asked = Some(ticks());
            self.tools.monitor.parts = monitor::parts_of(m["view"].as_str().unwrap_or_default());
            if self.wanted() & !before != 0 { // something new: do not wait for the next tick
                self.read_monitor();
            }
        }
        let (page, kind) = (web::number(), kind.to_string());
        let game = (m["view"] == "В играх").then(|| self.config.overlay.clone());
        thread::spawn(move || {
            let data = attempt(|| match kind.as_str() {
                // `now`: the moment the past is counted from, by the clock the page has too.
                "monitor" => core("monitorSnapshot", json!({ "charts": charts })).map(|groups| json!({ "now": Moment::now().utc, "overlay": game.as_ref().map(overlay::page), "groups": groups })),
                "health" => core("driveCards", json!({})),
                "processes" => core("processList", json!({})),
                _ => core("startupList", json!({ "folders": startup_folders() })),
            });
            #[derive(Serialize)]
            struct Answer<'a, T> { r#type: &'a str, data: T }
            with(move |a| {
                if page != web::number() {
                    return;
                }
                if kind == "processes" && let Ok(list) = &data {
                    a.send_icons(list.as_array().into_iter().flatten().filter_map(|p| p["path"].as_str().filter(|path| !path.is_empty()).map(String::from)).collect());
                }
                match data {
                    Err(e) => web::send(json!({ "type": kind, "error": e })),
                    Ok(cards) if kind == "health" => web::send(Answer { r#type: &kind, data: ordered(cards) }),
                    Ok(data) => web::send(json!({ "type": kind, "data": data })),
                }
            });
        });
    }

    // Programs.

    fn send_programs(&self) {
        let p = &self.tools.programs;
        web::send(json!({
            "type": "programInfo",
            "hybrid": core("programHybrid", json!({ "cpus": p.cpus })) == Ok(true.into()),
            "cpus": if p.cpus.is_null() { json!([]) } else { camel(&p.cpus) },
            "paths": p.items.iter().map(|item| &item["Path"]).collect::<Vec<_>>(),
            "profile": p.selected.map(|i| camel(&p.items[i])),
            "launching": self.tools.launching,
        }));
    }

    fn edit_programs(&mut self, op: &str, mut change: Value) -> Res<()> {
        let p = &mut self.tools.programs;
        change["file"] = profiles_file().into();
        change["items"] = json!(p.items);
        change["selected"] = json!(p.selected);
        let state = core(op, change)?;
        p.items = state["items"].as_array().cloned().unwrap_or_default();
        p.selected = state["selected"].as_u64().map(|i| i as usize).filter(|&i| i < p.items.len());
        Ok(())
    }

    fn send_icons(&mut self, paths: Vec<String>) {
        let page = web::number();
        let pending: Vec<String> = paths.into_iter().filter(|path| self.tools.icons.insert(path.to_lowercase())).collect();
        thread::spawn(move || for batch in pending.chunks(12) {
            let icons: Vec<Value> = batch.par_iter()
                .map(|path| json!({ "path": path, "src": attempt(|| core("programIcon", json!({ "path": path }))).unwrap_or_default() })).collect();
            let shown = ask(move || {
                let current = page == web::number();
                if current {
                    web::send(json!({ "type": "programIcons", "icons": icons }));
                }
                current
            });
            if shown != Some(true) {
                return;
            }
        });
    }

    fn discover_programs(&mut self) {
        if std::mem::replace(&mut self.tools.discovering, true) {
            return;
        }
        let page = web::number();
        thread::spawn(move || {
            let found = attempt(|| core("programFind", json!({ "menus": [known(&FOLDERID_Programs), known(&FOLDERID_CommonPrograms)],
                "desktops": [known(&FOLDERID_Desktop), known(&FOLDERID_PublicDesktop)] })));
            with(move |a| {
                a.tools.discovering = false;
                match found {
                    Err(e) => web::toast(&format!("Список приложений. {e}"), true),
                    Ok(catalog) if page != 0 && page == web::number() => {
                        web::send(json!({ "type": "programCatalog", "catalog": catalog }));
                        let paths = catalog.as_array().into_iter().flatten().filter_map(|entry| Some(entry["path"].as_str()?.to_string())).collect();
                        a.tools.catalog = catalog;
                        a.send_icons(paths);
                    }
                    Ok(_) => {}
                }
            });
        });
    }

    fn launch_program(&mut self) {
        if std::mem::replace(&mut self.tools.launching, true) {
            return;
        }
        let profile = self.tools.programs.selected.map(|i| self.tools.programs.items[i].clone());
        thread::spawn(move || {
            let done = attempt(|| {
                let profile = profile.ok_or("Выберите программу.")?;
                schedule(&format!("--user-launch {}", base64(profile.to_string().as_bytes())))?;
                let name = Path::new(profile["Path"].as_str().unwrap_or_default()).file_name().unwrap_or_default().to_string_lossy();
                Ok(format!("{name} запущен"))
            });
            with(move |a| {
                match done {
                    Ok(text) => web::toast(&text, false),
                    Err(e) => web::toast(&e, true),
                }
                a.tools.launching = false;
                web::send(json!({ "type": "launchDone" }));
            });
        });
    }

    // Disks.

    fn scan_disk(&mut self, path: String) {
        self.tools.release_disk();
        let stop = Stop::default();
        self.tools.disk_scan = Some(stop.clone());
        web::send(json!({ "type": "diskStart", "path": path }));
        thread::spawn(move || {
            let started = Instant::now();
            let found = attempt(|| DiskIndex::scan(&path, &mut |progress| {
                let (own, progress) = (stop.clone(), progress.clone());
                post(move || { app(|a| if is_current(&a.tools.disk_scan, &own) { web::send(json!({ "type": "diskProgress", "progress": progress })) }); });
                !stop.load(SeqCst)
            }));
            let seconds = started.elapsed().as_secs_f64();
            with(move |a| {
                if !is_current(&a.tools.disk_scan, &stop) {
                    return;
                }
                a.tools.disk_scan = None;
                match found {
                    Ok(index) if !stop.load(SeqCst) => {
                        let mut message = index.info();
                        message["type"] = "diskReady".into();
                        message["seconds"] = seconds.into();
                        a.tools.disk = Some(Arc::new(Mutex::new(index)));
                        web::send(message);
                    }
                    Err(e) if e != CANCELLED => web::send(json!({ "type": "diskEnd", "message": e })),
                    _ => web::send(json!({ "type": "diskEnd", "message": "Сканирование остановлено" })),
                }
            });
        });
    }

    fn query_disk(&mut self, m: &Value) {
        let Some(index) = self.tools.disk.clone() else { return };
        self.tools.disk_query += 1;
        let number = self.tools.disk_query;
        let mut query = m.clone();
        (query["op"], query["id"]) = ("query".into(), m["folder"].clone());
        thread::spawn(move || {
            let result = attempt(|| lock(&index).call(&query, &mut |_| true));
            with(move |a| if a.tools.disk_query == number {
                match result {
                    Ok(result) => web::send(json!({ "type": "diskResult", "result": result })),
                    Err(e) => web::toast(&e, true),
                }
            });
        });
    }

    fn search_copies(&mut self, minimum: u64) {
        let Some(index) = self.tools.disk.clone().filter(|_| self.tools.copy_search.is_none()) else { return };
        let stop = Stop::default();
        self.tools.copy_search = Some(stop.clone());
        thread::spawn(move || {
            let found = attempt(|| {
                let mut index = lock(&index);
                let skipped = index.find_copies(minimum, &mut |progress| {
                    let (own, files) = (stop.clone(), progress["files"].clone());
                    post(move || { app(|a| if is_current(&a.tools.copy_search, &own) { web::send(json!({ "type": "copyProgress", "n": files })) }); });
                    !stop.load(SeqCst)
                })?;
                Ok(json!({ "type": "copies", "result": index.copies(0)?, "skipped": skipped }))
            });
            with(move |a| {
                if is_current(&a.tools.copy_search, &stop) {
                    a.tools.copy_search = None;
                }
                if is_current(&a.tools.disk, &index) {
                    web::send(found.unwrap_or_else(|e| json!({ "type": "copyError", "message": if e == CANCELLED { "Поиск остановлен".into() } else { e } })));
                }
            });
        });
    }

    // Cleaning.

    fn analyze(&mut self, days: i32, old_cache_only: bool) {
        if self.tools.cleaning.is_some() {
            web::send(json!({ "type": "cleanup", "error": "Дождитесь окончания очистки." }));
            return;
        }
        let stop = Stop::default();
        self.tools.cleaning = Some(stop.clone());
        self.tools.cleaned = true;
        thread::spawn(move || {
            let filter = json!({ "days": days, "oldCacheOnly": old_cache_only, "folders": folders(), "system": true });
            let list = attempt(|| cleanup::scan(&filter, &mut |_| !stop.load(SeqCst)));
            with(move |a| {
                match list {
                    Ok(list) if !stop.load(SeqCst) => {
                        web::send(json!({ "type": "cleanup", "data": list }));
                        a.tools.clean_list = list;
                    }
                    Err(e) if e != CANCELLED => web::send(json!({ "type": "cleanup", "error": e })),
                    _ => web::send(json!({ "type": "cleanup", "error": "Анализ остановлен" })),
                }
                a.end_cleaning(&stop);
            });
        });
    }

    /// The window may have been closed meanwhile: nobody needs the list then.
    fn end_cleaning(&mut self, stop: &Stop) {
        self.tools.cleaning = None;
        if stop.load(SeqCst) && web::number() == 0 {
            thread::spawn(cleanup::clear);
        }
    }

    fn clean(&mut self, ids: Value) {
        if self.tools.cleaning.is_some() || !self.tools.cleaned || !self.tools.clean_list.is_array() {
            return;
        }
        let stop = Stop::default();
        self.tools.cleaning = Some(stop.clone());
        let list = self.tools.clean_list.clone();
        thread::spawn(move || {
            let result = attempt(|| {
                let chosen: Vec<&Value> = list.as_array().into_iter().flatten().filter(|c| ids.as_array().is_some_and(|ids| ids.contains(&c["id"]))).collect();
                if chosen.is_empty() || !confirm(clean_question(&chosen), "Pulse · Очистка", MB_ICONWARNING) {
                    return Ok(Value::Null);
                }
                // Only what the question named.
                let ids: Vec<&Value> = chosen.iter().map(|c| &c["id"]).collect();
                cleanup::remove(&json!({ "ids": ids, "folders": folders() }), &mut |progress| {
                    let (own, progress) = (stop.clone(), progress.clone());
                    post(move || { app(|a| if is_current(&a.tools.cleaning, &own) {
                        web::send(json!({ "type": "cleanProgress", "files": progress["files"], "bytes": progress["bytes"] }));
                    }); });
                    !stop.load(SeqCst)
                })
            });
            let list = attempt(|| Ok(cleanup::list(&json!({ "folders": folders(), "system": true }))));
            with(move |a| {
                match list {
                    Ok(list) => {
                        web::send(json!({ "type": "cleanup", "data": list, "result": result.as_ref().ok(), "keep": true }));
                        a.tools.clean_list = list;
                        thread::spawn(send_volumes);
                        if let Some(e) = result.err().filter(|e| e != CANCELLED) {
                            web::toast(&e, true);
                        }
                    }
                    Err(e) => web::send(json!({ "type": "cleanup", "error": e })),
                }
                a.end_cleaning(&stop);
            });
        });
    }
}

fn clean_question(chosen: &[&Value]) -> String {
    let lines: Vec<String> = chosen.iter().map(|c| {
        let size = c["bytes"].as_f64().map_or(String::new(), |bytes| format!(" — {} МБ", grouped(bytes / 1_048_576.0, 1)));
        format!("• {}{size}", c["category"].as_str().unwrap_or_default())
    }).collect();
    format!("Удалить выбранное?\n\n{}\n\nФайлы удаляются сразу, минуя корзину. Вернуть их нельзя.", lines.join("\n"))
}

fn profiles_file() -> String {
    format!(r"{}\Pulse\programs.json", known(&FOLDERID_LocalAppData))
}

/// Runs a worker of Pulse with the rights of the normal user.
fn schedule(arguments: &str) -> Res<()> {
    core("programSchedule", json!({ "program": exe(), "folder": folder(), "arguments": arguments, "user": user() })).map(drop)
}

/// What the page asked for, unless it is done at once in page.rs.
pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    let busy = a.tools.launching; // the profile is in use
    match kind {
        "monitorReset" => { thread::spawn(|| core("monitorReset", json!({}))); }
        "monitor" | "health" | "startups" | "processes" => a.read_tools(kind, m),
        "processEnd" => {
            let program = m["program"].clone();
            background(move || {
                let name = program["name"].as_str().unwrap_or_default().to_string();
                let again = if program["service"] == true { "\n\nЭто служба: Windows может запустить её снова." } else { "" };
                let question = format!("Завершить «{name}»?\n\nЗакроются все процессы этой программы: {}. Несохранённое пропадёт.{again}\n\n{}", program["count"], program["path"].as_str().unwrap_or_default());
                if !confirm(question, "Pulse · Процессы", MB_ICONWARNING) {
                    return Ok(());
                }
                let done = core("processEnd", json!({ "id": program["id"] }));
                with(|a| a.read_tools("processes", &Value::Null));
                done.map(|_| { post(move || web::toast(&format!("Завершено: «{name}»"), false)); })
            });
        }
        "processFolder" => {
            let path = text(m, "path")?.to_string();
            background(move || reveal(&path));
        }
        "startupToggle" => {
            let entry = m["entry"].clone();
            thread::spawn(move || {
                let done = attempt(|| core("startupToggle", json!({ "folders": startup_folders(), "entry": entry })).map(drop));
                with(|a| {
                    if let Err(e) = done {
                        web::toast(&e, true);
                    }
                    a.read_tools("startups", &Value::Null);
                });
            });
        }
        "startupRemove" => {
            let entry = m["entry"].clone();
            background(move || {
                let name = entry["name"].as_str().unwrap_or_default().to_string();
                let gone = if entry["missing"] == true { "Файл программы не найден, эта запись ничего не запускает." } else { "Сама программа останется. Некоторые программы создают запись заново: такую лучше не удалять, а выключить." };
                let copy = if entry["group"] == "StartupFolder" { "Ярлык попадёт в корзину." } else { "Копия записи останется в папке %LOCALAPPDATA%\\Pulse\\RegistryBackups." };
                if !confirm(format!("Удалить «{name}» из автозагрузки?\n\n{gone}\n\n{copy}"), "Pulse · Автозагрузка", MB_ICONWARNING) {
                    return Ok(());
                }
                let done = core("startupRemove", json!({ "folders": startup_folders(), "entry": entry, "local": known(&FOLDERID_LocalAppData), "owner": window::handle().0 as i64 }));
                with(|a| a.read_tools("startups", &Value::Null));
                match done {
                    Ok(_) => { post(move || web::toast(&format!("Удалено из автозагрузки: «{name}»"), false)); Ok(()) }
                    Err(e) if e == CANCELLED => Ok(()),
                    Err(e) => Err(e),
                }
            });
        }
        "tweaks" | "changeTweak" => {
            let (id, undo) = (m["id"].as_str().map(String::from), m["undo"] == true);
            thread::spawn(move || change_tweak(id, undo));
        }
        // Where Windows itself shows the setting.
        "windowsPage" => {
            let id = m["id"].clone();
            background(move || core("tweakPage", json!({ "id": id })).map(drop));
        }
        "appWindows" | "appProbe" | "appResume" | "appList" | "appUninstall" | "appInspect" | "appRemoveItem" => {
            let (action, index) = (kind.to_string(), m["index"].as_i64().unwrap_or(-1));
            thread::spawn(move || removal(action, index));
        }
        "cleanup" => a.analyze(int(m, "days")?, flag(m, "oldCacheOnly")?),
        "cleanStop" => if let Some(work) = &a.tools.cleaning {
            work.store(true, SeqCst);
        },
        "cleanPage" => {
            let (id, offset) = (text(m, "id")?, int(m, "offset")?.max(0));
            if a.tools.cleaning.is_none() {
                web::send(json!({ "type": "cleanPage", "id": id, "offset": offset, "rows": cleanup::page(id, offset as usize) }));
            }
        }
        "cleanRemove" => a.clean(m["ids"].clone()),
        "copySearch" => a.search_copies(m["minimum"].as_u64().unwrap_or(0)),
        "copyPage" => if let Some(index) = a.tools.disk.clone().filter(|_| a.tools.copy_search.is_none()) {
            let page = int(m, "page")?.max(0) as usize;
            background(move || { // two copies being compared before a removal hold the index for as long as they are read
                let copies = lock(&index).copies(page)?;
                with(move |a| if is_current(&a.tools.disk, &index) { web::send(json!({ "type": "copies", "result": copies })) });
                Ok(())
            });
        },
        "diskVolumes" => { thread::spawn(send_volumes); }
        "diskPick" => if a.tools.disk_scan.is_none() {
            background(|| {
                let Some(path) = ask(|| window::pick(Pick::Folder(w!("Выберите папку для анализа")))).unwrap_or(Ok(None))? else { return Ok(()) };
                with(|a| {
                    web::send(json!({ "type": "diskSelected", "path": path }));
                    a.tools.picked_folder = Some(path);
                });
                Ok(())
            });
        },
        "diskScan" => {
            let drive = m["drive"].as_str().unwrap_or_default().to_string();
            if a.tools.disk_roots.contains(&drive) || a.tools.picked_folder.as_ref() == Some(&drive) {
                a.scan_disk(drive);
            } else {
                web::send(json!({ "type": "diskEnd", "message": "Выберите диск или папку заново." }));
            }
        }
        "diskEdit" => if let Some(index) = a.tools.disk.clone() {
            a.tools.disk_query += 1;
            let m = m.clone();
            thread::spawn(move || edit_disk_item(index, m));
        },
        "diskStop" => [&a.tools.copy_search, &a.tools.disk_scan].into_iter().flatten().for_each(|work| work.store(true, SeqCst)),
        "diskQuery" => a.query_disk(m),
        "diskCopy" | "diskShow" => if let Some(index) = a.tools.disk.clone() {
            let (id, copy) = (m["id"].clone(), kind == "diskCopy");
            background(move || {
                let path = lock(&index).call(&json!({ "op": "path", "id": id }), &mut |_| true)?.as_str().unwrap_or_default().to_string();
                if !copy {
                    return reveal(&path);
                }
                post(move || guard(|| {
                    window::copy_text(&path)?;
                    web::toast("Путь скопирован", false);
                    Ok(())
                }));
                Ok(())
            });
        },
        "programInfo" => {
            a.tools.icons.clear();
            a.send_programs();
            let paths = a.tools.programs.items.iter().filter_map(|item| Some(item["Path"].as_str()?.to_string())).collect();
            a.send_icons(paths);
        }
        "discoverPrograms" => a.discover_programs(),
        "addFromCatalog" if !busy => {
            let path = text(m, "path")?;
            if !a.tools.catalog.as_array().into_iter().flatten().any(|entry| entry["path"] == path) {
                return Err("Обновите список приложений.".into());
            }
            a.edit_programs("programAdd", json!({ "path": path }))?;
            a.send_programs();
        }
        "selectProgram" if !busy => {
            let index = int(m, "index")? as usize;
            if index >= a.tools.programs.items.len() {
                return Err("Обновите список приложений.".into());
            }
            a.tools.programs.selected = Some(index);
            a.send_programs();
        }
        "saveProgram" => {
            let saved = text(m, "priority").and_then(|priority| a.edit_programs("programChange", json!({ "priority": priority, "threads": m["threads"] })));
            if saved.is_err() {
                a.send_programs();
            }
            saved?;
        }
        "removeProgram" if !busy => {
            a.edit_programs("programRemove", json!({}))?;
            a.send_programs();
        }
        "pickProgram" if !busy => background(|| {
            let Some(path) = ask(|| window::pick(Pick::Open(w!("Выберите программу"), w!("Программы (*.exe)"), w!("*.exe")))).unwrap_or(Ok(None))? else { return Ok(()) };
            with(|a| {
                a.edit_programs("programAdd", json!({ "path": path }))?;
                a.send_programs();
                a.send_icons(vec![path]);
                Ok(())
            }).unwrap_or(Ok(()))
        }),
        "launchProgram" => a.launch_program(),
        "restartToBios" => background(restart_to_bios),
        "ramVolts" | "ramApply" => rails::on_message(kind, m)?,
        _ if kind.starts_with("update") => updates::on_message(a, kind, m)?,
        _ if kind.starts_with("gpu") => gpu::on_message(a, kind, m)?,
        _ if kind.starts_with("limits") => limits::on_message(a, kind, m)?,
        _ if kind.starts_with("dev") => dev::on_message(kind, m),
        _ if kind.starts_with("look") => persona::on_message(kind, m),
        _ if kind.starts_with("wall") => wallpaper::on_message(a, kind, m)?,
        _ => {}
    }
    Ok(())
}

/// Runs on a thread of its own, an error is shown.
pub fn background(work: impl FnOnce() -> Res<()> + Send + 'static) {
    thread::spawn(move || if let Err(e) = attempt(work) {
        post(move || web::toast(&e, true));
    });
}

/// At once; a program with a file that is not saved may still stop it, as with every restart.
fn restart_to_bios() -> Res<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let done = std::process::Command::new(format!(r"{}\System32\shutdown.exe", known(&FOLDERID_Windows))).args(["/r", "/fw", "/t", "0"]).creation_flags(CREATE_NO_WINDOW).output();
    if done.is_ok_and(|output| output.status.success()) { Ok(()) } else { Err("Windows не смогла перезагрузить компьютер в BIOS. Перезагрузите его сами и нажимайте Delete или F2.".into()) }
}

fn send_volumes() {
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    let present = unsafe { GetLogicalDrives() };
    let drives: Vec<Value> = ('A'..='Z').enumerate().filter(|(i, _)| present >> i & 1 != 0).filter_map(|(_, letter)| {
        let path = format!(r"{letter}:\");
        let (mut size, mut free, mut label) = (0, 0, [0u16; 261]);
        unsafe {
            if ![REMOVABLE, FIXED].contains(&GetDriveTypeW(&HSTRING::from(&path))) {
                return None;
            }
            GetDiskFreeSpaceExW(&HSTRING::from(&path), None, Some(&mut size), Some(&mut free)).ok()?;
            let _ = GetVolumeInformationW(&HSTRING::from(&path), Some(&mut label), None, None, None, None); // stays empty then
        }
        let label = String::from_utf16_lossy(label.split(|&c| c == 0).next().unwrap_or_default());
        Some(json!({ "path": path, "label": label, "size": size, "free": free }))
    }).collect();
    with(move |a| {
        a.tools.disk_roots = drives.iter().filter_map(|drive| Some(drive["path"].as_str()?.to_string())).collect();
        web::send(json!({ "type": "volumes", "drives": drives }));
    });
}

fn reveal(path: &str) -> Res<()> {
    use std::os::windows::process::CommandExt;
    if !Path::new(path).exists() {
        return Err("Объект перемещён или удалён.".into());
    }
    std::process::Command::new(format!(r"{}\explorer.exe", known(&FOLDERID_Windows))).raw_arg(format!("/select,\"{path}\"")).spawn().map(drop)
        .map_err(|e| e.to_string())
}

fn recycle(path: &str) -> Res<()> {
    core("recycle", json!({ "path": path, "owner": window::handle().0 as i64 })).map(drop)
}

fn edit_disk_item(index: Index, m: Value) {
    let own = index.clone();
    let is_shown = move || {
        let own = own.clone();
        with(move |a| is_current(&a.tools.disk, &own)) == Some(true)
    };
    let on_item = |op: &str| {
        let mut command = m.clone();
        command["op"] = op.into();
        lock(&index).call(&command, &mut |_| true)
    };
    let done = attempt(|| {
        let (action, path) = (text(&m, "action")?, text(&m, "path")?);
        match action {
            "recycle" | "copyRecycle" => {
                on_item("check")?;
                let question = if Path::new(path).is_dir() { "Переместить папку со всем содержимым в корзину?" } else { "Переместить файл в корзину?" };
                if !confirm(format!("{question}\n\n{path}"), "Pulse · Удаление", MB_ICONWARNING) || !is_shown() {
                    return Err(CANCELLED.into());
                }
                if action == "copyRecycle" {
                    on_item("verifyCopy")?;
                }
                if !is_shown() {
                    return Err(CANCELLED.into());
                }
                recycle(on_item("check")?.as_str().unwrap_or_default())?;
                on_item("remove")?;
                Ok("Объект удалён")
            }
            "rename" => on_item("rename").map(|_| "Имя изменено"),
            _ => Err("Неизвестная команда.".into()),
        }
    });
    let info = lock(&index).info();
    let message = json!({ "type": "diskEdited", "bytes": info["bytes"], "files": info["files"], "folders": info["folders"] });
    with(move |a| if is_current(&a.tools.disk, &index) {
        match done {
            Ok(text) => web::toast(text, false),
            Err(e) if e == CANCELLED => {}
            Err(e) => web::toast(&e, true),
        }
        web::send(message);
    });
}

fn change_tweak(id: Option<String>, undo: bool) {
    let rows = || core("tweakRows", json!({}));
    let change = |id: String| -> Res<&str> {
        let rows = rows()?;
        let row = rows.as_array().into_iter().flatten().find(|row| row["id"] == id.as_str()).ok_or("Неизвестный раздел")?;
        let question = if undo { "Восстановить исходное значение?" } else { "Применить для текущего пользователя?" };
        let word = |name: &str| row[name].as_str().unwrap_or_default();
        if !confirm(format!("{}\n\n{}\n\n{question}", word("title"), word("hint")), "Pulse · Настройки Windows", MB_ICONQUESTION) {
            return Ok("");
        }
        core("tweakChange", json!({ "id": id, "undo": undo }))?;
        Ok(if undo { "Исходное значение восстановлено." } else { "Настройка сохранена. Для некоторых изменений нужен повторный вход в Windows." })
    };
    let status = id.map_or(Ok(""), |id| attempt(|| change(id))).map_or_else(|e| e, String::from);
    let rows = attempt(rows).unwrap_or(json!([]));
    ask(move || web::send(json!({ "type": "tweaks", "rows": rows, "status": status })));
}

/// «Удаление программ». The page gets the new state after every step.
fn removal(mut action: String, index: i64) {
    if with(|a| std::mem::replace(&mut a.tools.removal.busy, true)) != Some(false) {
        return;
    }
    let mut status = attempt(|| removal_step(&mut action, index)).unwrap_or_else(|e| {
        if e == CANCELLED {
            return "Отменено.".into();
        }
        if action == "appProbe" {
            action = "appError".into();
            with(|a| a.tools.removal.watching = false);
        }
        e
    });
    with(move |a| {
        let r = &mut a.tools.removal;
        r.busy = false;
        if action == "appProbe" { // nothing new
            return;
        }
        let apps: &[Value] = if r.target.is_none() { &r.apps } else { &[] };
        let apps: Vec<Value> = apps.iter()
            .map(|app| json!({ "name": app["name"], "version": app["version"], "vendor": app["vendor"], "direct": app["direct"], "user": app["user"] })).collect();
        web::send(json!({ "type": "appRemoval", "status": std::mem::take(&mut status), "active": r.target.as_ref().map(|app| &app["name"]),
            "watching": r.watching, "apps": apps, "items": r.remaining }));
    });
}

/// Returns the text for the page. `action` changes when a watched program is gone from the list.
fn removal_step(action: &mut String, index: i64) -> Res<String> {
    let list = || core("appList", json!({})).map(|apps| apps.as_array().cloned().unwrap_or_default());
    let find = |app: &Value, after: bool| -> Res<Vec<Value>> {
        Ok(core("appFind", json!({ "app": app, "after": after, "folders": folders() }))?.as_array().cloned().unwrap_or_default())
    };
    let forget = |apps: Vec<Value>| {
        with(move |a| a.tools.removal = Removal { busy: true, apps, ..Default::default() });
    };
    let word = |value: &Value, name: &str| value[name].as_str().unwrap_or_default().to_string();
    let (target, watching, shown) = with(|a| (a.tools.removal.target.clone(), a.tools.removal.watching, visible())).ok_or(CANCELLED)?;
    if action == "appProbe" {
        match &target {
            Some(app) if watching && shown && core("appRegistered", json!({ "app": app }))? == false => {}
            _ => return Ok(String::new()),
        }
        with(|a| a.tools.removal.watching = false);
        *action = "appOffer".into();
    }
    let Some(target) = target else {
        if ["appList", "appResume"].contains(&action.as_str()) {
            forget(list()?);
            return Ok(String::new());
        }
        if !["appUninstall", "appWindows"].contains(&action.as_str()) {
            return Ok(String::new());
        }
        let app = with(move |a| a.tools.removal.apps.get(index as usize).cloned()).flatten().ok_or("Обновите список программ.")?;
        let by_windows = action == "appWindows";
        let step = if by_windows {
            "Найдите и удалите выбранную программу в параметрах Windows.".to_string()
        } else {
            let wizard = core("appWizard", json!({ "app": app }))?;
            if wizard.is_null() {
                return Err("Используйте удаление через Windows.".into());
            }
            format!("Запустить удаление программы?\n{}\n{}", word(&wizard, "file"), word(&wizard, "arguments"))
        };
        let question = format!("{}  {}\n{}\n\n{step}\n\nСохраните важные данные. После удаления Pulse предложит проверить остатки.",
            word(&app, "name"), word(&app, "version"), word(&app, "vendor"));
        if !confirm(question, "Pulse · Удаление программы", MB_ICONWARNING) {
            return Ok(String::new());
        }
        let original = find(&app, false)?;
        with(move |a| a.tools.removal.original = original);
        // An opaque identity for the normal-user worker, never a command or arguments. Fails when the list has changed.
        let identity = core("appIdentity", json!({ "app": app }))?;
        if by_windows {
            tweaks::open(("ms-settings:appsfeatures".into(), String::new()))?;
        } else {
            schedule(&format!("--user-uninstall {}", identity.as_str().unwrap_or_default()))?;
        }
        with(move |a| {
            a.tools.removal.target = Some(app);
            a.tools.removal.watching = true;
        });
        return Ok("Завершите удаление. Pulse предложит проверить остатки. Если передумали, нажмите «К списку».".into());
    };
    match action.as_str() {
        "appResume" => return Ok("Завершите удаление в Windows и проверьте остатки.".into()),
        "appList" => {
            forget(list()?);
            return Ok(String::new());
        }
        "appOffer" => {
            let question = format!("Запись «{}» исчезла из списка программ.\n\nПроверить оставшиеся папки и ключи реестра?\nPulse покажет найденные объекты до удаления.",
                word(&target, "name"));
            if !confirm(question, "Pulse · Поиск остатков", MB_ICONQUESTION) {
                forget(list()?);
                return Ok("Проверка пропущена. Остатки не удалены.".into());
            }
        }
        _ => {}
    }
    let wanted = action == "appRemoveItem";
    let (chosen, original) = with(move |a| {
        let r = &mut a.tools.removal;
        let remaining = std::mem::take(&mut r.remaining);
        (remaining.get(index as usize).filter(|_| wanted).cloned(), r.original.clone())
    }).ok_or(CANCELLED)?;
    if wanted && chosen.is_none() {
        return Err("Объект изменился. Повторите проверку.".into());
    }
    let mut status = String::new();
    if let Some(item) = chosen {
        let in_registry = item["registryEntry"] == true;
        let warning = if in_registry { "Сохранить копию .reg и удалить ключ?" } else {
            "Переместить папку целиком в корзину? Она может содержать документы, сохранения и настройки. Отмените операцию, если Windows предлагает окончательное удаление."
        };
        let question = format!("{}\n\n{}\n\n{warning}", word(&target, "name"), word(&item, "path"));
        if confirm(question, "Pulse · Проверка остатков", MB_ICONWARNING) {
            if !original.contains(&item) || !find(&target, true)?.contains(&item) {
                return Err("Объект изменился. Повторите проверку.".into());
            }
            if in_registry {
                let copy = core("appRemoveKey", json!({ "item": item, "folders": folders() }))?;
                status = format!("Копия ключа сохранена в {}", copy.as_str().unwrap_or_default());
            } else {
                core("appCheckFolder", json!({ "item": item }))?;
                recycle(&word(&item, "path"))?;
                status = "Папка обработана Windows.".into();
            }
        }
    }
    let current = find(&target, true)?;
    let remaining: Vec<Value> = original.into_iter().filter(|item| current.contains(item)).collect();
    if status.is_empty() {
        status = if remaining.is_empty() { "Точных совпадений в проверенных местах нет." } else {
            "Проверьте каждый путь. Совпадение названия не гарантирует принадлежность программе."
        }.into();
    }
    with(move |a| {
        a.tools.removal.watching = false;
        a.tools.removal.remaining = remaining;
    });
    Ok(status)
}
