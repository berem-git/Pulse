//! «Драйверы и BIOS» for the page, and the driver Pulse itself needs. Everything here waits for the network, a disk or the user: never
//! on the thread of the window.
use super::page::{App, int, restart};
use super::tools::{CANCELLED, Stop, background};
use super::window::{self, Pick, ask, attempt, confirm, post, with};
use super::{folder, known, web};
use crate::release::{self, Release};
use crate::shared::{Res, loading_text};
use crate::updates::{self, NVIDIA, Part};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, FOLDERID_Windows};
use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONQUESTION, MB_ICONWARNING, MB_YESNO};
use windows::core::w;

#[derive(Default)]
pub struct Updates {
    parts: Option<Vec<Part>>, // the board first, then the cards
    checking: bool,
    loading: Option<(Stop, String)>, // the file that is being downloaded
    busy: bool,                      // something is being installed
    release: Option<Release>,        // of Pulse, newer than this one
    asked: Option<Instant>,          // when GitHub was asked for it
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    let state = &mut a.tools.updates;
    match kind {
        "updates" => {
            let again = state.parts.is_none() || m["again"] == true;
            if again && !state.checking {
                state.checking = true;
                thread::spawn(check);
            }
            background(show);
        }
        "updateFolder" => background(|| {
            choose()?;
            show()
        }),
        "updateOpen" => background(|| {
            let folder = chosen().ok_or("Сначала выберите папку.")?;
            let explorer = PathBuf::from(known(&FOLDERID_Windows)).join("explorer.exe");
            std::process::Command::new(explorer).arg(folder).spawn().map(drop).map_err(|e| e.to_string())
        }),
        "updateLoad" => {
            let (part, index) = (int(m, "part")? as usize, int(m, "index")? as usize);
            background(move || load(part, index));
        }
        "updateStop" => {
            super::wallpaper::stop_loading(); // the button is the same for every download
            if let Some((stop, _)) = &state.loading {
                stop.store(true, SeqCst);
            }
        }
        "updateInstall" => {
            let (part, index, clean) = (int(m, "part")? as usize, int(m, "index")? as usize, m["clean"] == true);
            background(move || alone(|| install(part, index, clean)));
        }
        "updateRemove" => {
            let part = int(m, "part")? as usize;
            background(move || alone(|| remove(part)));
        }
        "updateSelfCheck" => look_for_release(true),
        "updateSelf" => background(|| alone(update_self)),
        "updatePawnio" => background(|| alone(pawnio)),
        _ => {}
    }
    Ok(())
}

/// One installation at a time.
fn alone(work: impl FnOnce() -> Res<()>) -> Res<()> {
    if with(|a| std::mem::replace(&mut a.tools.updates.busy, true)) != Some(false) {
        return Err("Установка уже идёт.".into());
    }
    let _working = web::Working; // the line of what `work` tells goes with it
    let done = attempt(work);
    with(|a| a.tools.updates.busy = false);
    done
}

fn check() {
    let parts = attempt(|| Ok(updates::parts()));
    with(|a| {
        a.tools.updates.checking = false;
        match parts {
            Ok(parts) => a.tools.updates.parts = Some(parts),
            Err(e) => web::toast(&e, true),
        }
    });
    let _ = show();
}

fn chosen() -> Option<PathBuf> {
    with(|a| a.config.updates_folder.clone()).flatten().map(PathBuf::from).filter(|folder| folder.is_dir())
}

fn choose() -> Res<Option<PathBuf>> {
    let Some(path) = ask(|| window::pick(Pick::Folder(w!("Папка для BIOS и драйверов")))).unwrap_or(Ok(None))? else { return Ok(None) };
    let folder = path.clone();
    with(|a| {
        web::download_folder(&path);
        a.config.updates_folder = Some(path);
        a.save()
    }).unwrap_or(Ok(()))?;
    Ok(Some(folder.into()))
}

/// Sends the state to the page. The folder may be on a disk that has to spin up first.
fn show() -> Res<()> {
    let folder = chosen();
    let Some((parts, checking, loading)) = with(|a| {
        let state = &a.tools.updates;
        (state.parts.clone(), state.checking, state.loading.as_ref().map(|(_, file)| file.clone()))
    }) else { return Ok(()) };
    let rows: Vec<Value> = parts.iter().flatten().map(|part| {
        let mut row = json!(part);
        for (shown, release) in row["releases"].as_array_mut().into_iter().flatten().zip(&part.releases) {
            shown["have"] = folder.as_ref().is_some_and(|folder| folder.join(&release.file).is_file()).into();
        }
        row
    }).collect();
    let message = json!({ "type": "updates", "checking": checking, "loading": loading, "folder": folder, "parts": rows });
    post(move || web::send(message));
    Ok(())
}

fn load(part: usize, index: usize) -> Res<()> {
    let Some(folder) = chosen().map_or_else(choose, |folder| Ok(Some(folder)))? else { return Ok(()) };
    let stop = Stop::default();
    let own = stop.clone();
    let release = with(move |a| {
        let state = &mut a.tools.updates;
        if state.loading.is_some() {
            return Err("Дождитесь конца загрузки или остановите её.");
        }
        let release = state.parts.iter().flatten().nth(part).and_then(|part| part.releases.get(index)).ok_or("Список изменился. Обновите его.")?.clone();
        state.loading = Some((own, release.file.clone()));
        Ok(release)
    }).unwrap_or(Err("Pulse закрывается."))?;
    let done = attempt(|| {
        let _working = web::Working;
        let tell = |done: u64, total: u64| web::working(&loading_text(&release.file, done, total), done, total, true);
        tell(0, 0);
        show()?;
        updates::save(&release, &folder, &tell, &|| stop.load(SeqCst))
    });
    with(|a| a.tools.updates.loading = None);
    show()?;
    let text = match done {
        Err(e) if e == CANCELLED => "Загрузка остановлена".into(),
        done => done.map(|_| format!("Скачано: {}", release.file))?,
    };
    post(move || web::toast(&text, false));
    Ok(())
}

// ---- The driver of the card

fn install(part: usize, index: usize, clean: bool) -> Res<()> {
    let folder = chosen().ok_or("Сначала выберите папку.")?;
    let part = card(part)?;
    let release = part.releases.get(index).ok_or("Список изменился. Обновите его.")?;
    let file = folder.join(&release.file);
    if !clean {
        web::working("Проверяю подпись файла…", 0, 0, false);
        return updates::trusted(&file, part.maker, || updates::run(&file));
    }
    updates::trusted(&file, part.maker, || Ok(()))?; // before anything is removed
    let last = format!("После перезагрузки Pulse предложит установить драйвер {}.", release.version);
    if !confirm(ddu_question(part.maker, &last), "Чистая установка драйвера", MB_ICONWARNING) {
        return Ok(());
    }
    web::working("Открываю DDU…", 0, 0, false);
    let plan = json!({ "file": file, "version": release.version, "before": part.version, "maker": part.maker, "time": now() });
    fs::write(plan_file(), plan.to_string()).map_err(|e| e.to_string())?;
    updates::open_ddu(Path::new(&known(&FOLDERID_ProgramFiles)), folder.as_path()).inspect_err(|_| { let _ = fs::remove_file(plan_file()); })
}

/// Only removes the driver of a card.
fn remove(part: usize) -> Res<()> {
    let part = card(part)?;
    let last = format!("После перезагрузки драйвера {} не будет: экран заработает в простом режиме, игры не запустятся. Новый драйвер лучше скачать заранее.", part.version);
    if !confirm(ddu_question(part.maker, &last), "Удаление драйвера видеокарты", MB_ICONWARNING) {
        return Ok(());
    }
    web::working("Открываю DDU…", 0, 0, false);
    updates::open_ddu(Path::new(&known(&FOLDERID_ProgramFiles)), folder())
}

fn card(part: usize) -> Res<Part> {
    with(move |a| a.tools.updates.parts.as_ref()?.get(part).filter(|part| !part.bios).cloned()).flatten().ok_or("Список изменился. Обновите его.".into())
}

/// `last`: what comes after the restart.
fn ddu_question(maker: &str, last: &str) -> String {
    let card = if maker == NVIDIA { "NVIDIA" } else { "AMD" };
    format!("Откроется Display Driver Uninstaller (DDU). Если его нет, Pulse скачает его с сайта автора и установит.\n\n\
        1. Если DDU спросит режим запуска, выберите безопасный режим: компьютер перезагрузится.\n\
        2. В DDU выберите GPU и {card}, затем «Очистить и перезагрузить».\n\
        3. {last}\n\n\
        До начала:\n\
        • сохраните открытые файлы;\n\
        • отключите интернет перед шагом 2, иначе Windows может поставить свой драйвер;\n\
        • в безопасном режиме PIN-код может не работать: нужен пароль от учётной записи;\n\
        • если диск зашифрован BitLocker, приготовьте ключ восстановления.\n\nОткрыть DDU?")
}

fn plan_file() -> PathBuf {
    folder().join("driver-install.json")
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

#[derive(Debug, PartialEq)]
enum Step {
    Wait,    // nothing has been removed yet
    Install,
    Forget,
}

/// `cards`: maker and version of the drivers there are now.
fn next_step(plan: &Value, cards: &[(&str, &str)], now: u64) -> Step {
    const DAY: u64 = 24 * 3600;
    let field = |name: &str| plan[name].as_str().filter(|text| !text.is_empty());
    let (Some(maker), Some(before), Some(version), Some(time)) = (field("maker"), field("before"), field("version"), plan["time"].as_u64()) else { return Step::Forget };
    if now.abs_diff(time) > DAY || cards.contains(&(maker, version)) {
        Step::Forget
    } else if cards.contains(&(maker, before)) {
        Step::Wait
    } else {
        Step::Install
    }
}

/// At the start of Pulse: the second half of a clean installation, after DDU has restarted the PC.
pub fn resume() {
    if !plan_file().exists() {
        return;
    }
    background(|| {
        let plan: Value = fs::read(plan_file()).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        let cards = updates::cards()?;
        let cards: Vec<_> = cards.iter().map(|card| (card.maker, card.version.as_str())).collect();
        let step = next_step(&plan, &cards, now());
        if step == Step::Wait {
            return Ok(());
        }
        let _ = fs::remove_file(plan_file()); // asked once
        let (file, maker) = (PathBuf::from(plan["file"].as_str().unwrap_or_default()), plan["maker"].as_str().unwrap_or_default());
        let question = format!("Старый драйвер видеокарты удалён. Установить скачанный {}?\n\n{}", plan["version"].as_str().unwrap_or_default(), file.display());
        if step == Step::Install && confirm(question, "Чистая установка драйвера", MB_ICONQUESTION)
            && let Err(e) = updates::trusted(&file, maker, || updates::run(&file)) {
            ask(move || window::message(&e, "Чистая установка драйвера", MB_ICONWARNING)); // the page may not be open
        }
        Ok(())
    });
}

// ---- Pulse itself

/// `now`: the user has pressed the button. Otherwise GitHub is asked at most every six hours, and only when the window is open.
pub fn look_for_release(now: bool) {
    const PAUSE: Duration = Duration::from_secs(6 * 3600);
    background(move || {
        let recent = with(|a| a.tools.updates.asked.is_some_and(|asked| asked.elapsed() < PAUSE)).unwrap_or(true);
        let mut answer = Ok(());
        if now || !recent {
            let _working = now.then(|| web::Working::start("Ищу новую версию Pulse…"));
            match attempt(release::latest) {
                Ok(found) => {
                    if now && found.is_none() {
                        post(|| web::toast("У вас последняя версия", false));
                    }
                    with(move |a| (a.tools.updates.release, a.tools.updates.asked) = (found, Some(Instant::now())));
                }
                Err(e) => answer = Err(e),
            }
        }
        let release = with(|a| a.tools.updates.release.clone()).flatten();
        let checked = with(|a| a.tools.updates.asked.is_some()).unwrap_or_default();
        let mut message = json!({ "type": "release", "version": release::VERSION, "checked": checked });
        if let Some(r) = &release {
            (message["newer"], message["page"], message["news"]) = (r.version.as_str().into(), r.page.as_str().into(), r.news.as_str().into());
            (message["date"], message["size"]) = (r.date.as_str().into(), r.size.into());
        }
        post(move || web::send(message));
        if now { answer } else { Ok(()) } // nobody has asked: the next time will do
    });
}

fn update_self() -> Res<()> {
    let release = with(|a| a.tools.updates.release.clone()).flatten().ok_or("Сначала проверьте обновление.")?;
    let alone = || if web::others_work() { Err("Дождитесь конца других загрузок и установок, затем повторите.".to_string()) } else { Ok(()) };
    alone()?;
    release::prepare(&release, folder())?;
    alone()?; // the end of Pulse would end them
    web::working("Ставлю новую версию, Pulse перезапустится…", 0, 0, false);
    ask(web::unload);
    // The browser lets go of the files of the page some moments after its end.
    let start = Instant::now();
    let mut done = release::replace(folder());
    while done.is_err() && start.elapsed() < Duration::from_secs(15) {
        thread::sleep(Duration::from_millis(500));
        done = release::replace(folder());
    }
    post(move || {
        match done {
            Ok(()) => restart(),
            Err(e) => { window::message(&format!("Файлы Pulse заняты, осталась прежняя версия. Повторите позже.\n\n{e}"), "Обновление Pulse", MB_ICONWARNING); }
        }
        if window::visible() { // still here
            web::load();
        }
    });
    Ok(())
}

// ---- PawnIO

/// The page asks for it with its own button.
fn pawnio() -> Res<()> {
    if updates::install_pawnio(folder())? {
        post(|| web::toast("PawnIO установлен. Перезагрузите компьютер.", false));
    } else {
        post(restart); // the hardware is looked for at the start only
    }
    Ok(())
}

/// Before the window opens. The answer «Нет» is kept: after it only the button of the page offers the driver.
pub fn offer_pawnio() {
    let refused = folder().join("pawnio-refused.txt");
    if !crate::pawnio::missing() || refused.exists() {
        return;
    }
    const TITLE: &str = "Pulse";
    let question = "Не найден драйвер PawnIO. Без него Pulse не видит кулеры платы и датчики процессора.\n\n\
        Скачать PawnIO 2.2.0 со страницы автора на GitHub и установить? Это займёт до минуты, потом Pulse откроется.\n\n\
        Если отказаться, Pulse покажет то, что доступно без драйвера. Установить его можно позже кнопкой внизу слева.";
    if window::message(question, TITLE, MB_YESNO | MB_ICONQUESTION) != IDYES {
        let _ = fs::write(refused, "");
        return;
    }
    match attempt(|| updates::install_pawnio(folder())) {
        Ok(false) => {}
        Ok(true) => { window::message("PawnIO установлен. Он заработает после перезагрузки компьютера.", TITLE, MB_ICONQUESTION); }
        Err(e) => { window::message(&format!("PawnIO не установлен. {e}\n\nPulse откроется без него."), TITLE, MB_ICONWARNING); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::AMD;

    #[test]
    fn the_second_half_waits_for_ddu() {
        let plan = json!({ "file": "x.exe", "version": "621.47", "before": "621.40", "maker": NVIDIA, "time": 1000 });
        assert_eq!(next_step(&plan, &[(NVIDIA, "621.40")], 2000), Step::Wait);
        assert_eq!(next_step(&plan, &[(NVIDIA, "")], 2000), Step::Install);
        assert_eq!(next_step(&plan, &[], 2000), Step::Install);
        assert_eq!(next_step(&plan, &[(AMD, "621.40"), (NVIDIA, "610.10")], 2000), Step::Install); // Windows was faster
        assert_eq!(next_step(&plan, &[(NVIDIA, "621.47")], 2000), Step::Forget);
        assert_eq!(next_step(&plan, &[], 200_000), Step::Forget);
        assert_eq!(next_step(&Value::Null, &[], 0), Step::Forget);
    }
}
