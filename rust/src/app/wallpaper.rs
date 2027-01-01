//! «Живые обои» for the page: the list, the films from the catalogue, and the process that draws them (wallpaper.rs).
use super::page::{App, media, new_id, text};
use super::tools::background;
use super::window::{self, Pick, ask, attempt, lock, post, with};
use super::{exe, folder, known, web};
use crate::motionbgs::{self, STOPPED};
use crate::panel::Bitmap;
use crate::programs::on_com_thread;
use crate::removal::{recycle, same};
use crate::shared::{Moment, Res, loading_text};
use crate::themes;
use crate::wallpaper::{self, AGAIN, CHANGED, CLASS, Change, FAILED, FILES, Item, Look, PAUSED, STATUS, Settings, kind};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HANDLE, HWND, SIZE};
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetShellWindow, GetWindowThreadProcessId, PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_CLOSE};
use windows::core::{Error, HRESULT, HSTRING, Owned, PCWSTR, PWSTR, w};

/// Downloaded films and the small pictures of the list.
pub fn library() -> PathBuf {
    folder().join("wallpapers")
}

// ---------- the process ----------

struct Keeper {
    on: bool,
    running: bool,  // the thread that keeps the process alive
    process: u32,   // 0: none
    error: String,
}

static KEEPER: Mutex<Keeper> = Mutex::new(Keeper { on: false, running: false, process: 0, error: String::new() });

/// `--wallpaper`: draws until Pulse ends it.
pub fn run() -> i32 {
    let read = || fs::read_to_string(folder().join("config.json")).map_err(|e| e.to_string()).and_then(|text| super::settings::Config::parse(&text)).map(|config| config.wallpaper.sane());
    // The folder of Pulse may be closed to a normal user.
    let data = Path::new(&known(&FOLDERID_LocalAppData)).join(r"Pulse\Wallpaper");
    wallpaper::run(read, &folder().join(r"wwwroot\wallpaper.html"), &data)
}

/// The settings are in config.json already: the process reads them there.
pub fn set(settings: &Settings) {
    let mut keeper = lock(&KEEPER);
    keeper.on = settings.on;
    if keeper.on && !keeper.running {
        (keeper.running, keeper.error) = (true, String::new());
        thread::spawn(keep);
    } else if let Some(window) = window_of(keeper.process) {
        let _ = unsafe { PostMessageW(window, if keeper.on { CHANGED } else { WM_CLOSE }, None, None) };
    }
}

/// At the end of the program.
pub fn stop() {
    set(&Settings::default());
    let until = Instant::now() + Duration::from_secs(2);
    while lock(&KEEPER).running && Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
    }
}

fn window_of(process: u32) -> Option<HWND> {
    let mut window = HWND::default();
    while process != 0 {
        window = unsafe { FindWindowExW(None, window, CLASS, None) }.ok().filter(|window| !window.is_invalid())?;
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
        if owner == process {
            return Some(window);
        }
    }
    None
}

/// Starts the process again when Explorer or the browser has gone; gives up when that does not help.
fn keep() {
    let mut failures = 0;
    loop {
        {
            let mut keeper = lock(&KEEPER);
            if !keeper.on || failures == 5 {
                (keeper.running, keeper.process) = (false, 0);
                return;
            }
        }
        if unsafe { GetShellWindow() }.is_invalid() { // the user is still logging on, or Explorer restarts
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        let started = Instant::now();
        let code = attempt(|| start().map_err(|e| e.message()));
        let mut keeper = lock(&KEEPER);
        keeper.process = 0;
        if !keeper.on {
            continue;
        }
        failures = if started.elapsed() > Duration::from_secs(60) { 0 } else { failures + 1 };
        keeper.error = match code {
            Ok(0 | AGAIN) => String::new(),
            Ok(code) => format!("Живые обои не запустились: {}", Some(HRESULT(code).message()).filter(|text| !text.is_empty()).unwrap_or_else(|| format!("код {code}"))),
            Err(e) => format!("Живые обои не запустились: {e}"),
        };
        if failures == 5 && keeper.error.is_empty() {
            keeper.error = "Живые обои остановлены: рабочий стол несколько раз подряд перезапустился.".into();
        }
        drop(keeper);
        thread::sleep(Duration::from_secs(1));
    }
}

/// Runs the process with the rights of Explorer, not with those of an administrator, until it ends. It never outlives Pulse. Returns its exit code.
/// A child of Explorer gets its rights. CreateProcessWithTokenW would need the service «Secondary Logon», which is switched off on some computers.
fn start() -> windows::core::Result<i32> {
    let (program, home) = (HSTRING::from(exe().as_path()), HSTRING::from(folder()));
    let mut command: Vec<u16> = format!("\"{}\" --wallpaper\0", exe().display()).encode_utf16().collect();
    let (command, mut child) = (PWSTR(command.as_mut_ptr()), PROCESS_INFORMATION::default());
    unsafe {
        let job = Owned::new(CreateJobObjectW(None, PCWSTR::null())?);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE; // and its browser with it
        SetInformationJobObject(*job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32)?;
        let (mut explorer, mut size) = (0, 0);
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut explorer));
        let explorer = Owned::new(OpenProcess(PROCESS_CREATE_PROCESS, false, explorer)?);
        let _ = InitializeProcThreadAttributeList(LPPROC_THREAD_ATTRIBUTE_LIST::default(), 1, 0, &mut size); // only tells the size
        let mut room = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(list, 1, 0, &mut size)?;
        let startup = STARTUPINFOEXW { StartupInfo: STARTUPINFOW { cb: size_of::<STARTUPINFOEXW>() as u32, ..Default::default() }, lpAttributeList: list };
        let started = UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, Some((&raw const *explorer).cast()), size_of::<HANDLE>(), None, None)
            .and_then(|()| CreateProcessW(&program, command, None, None, false, CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT, None, &home, (&raw const startup).cast(), &mut child));
        DeleteProcThreadAttributeList(list);
        started?;
        let (process, thread) = (Owned::new(child.hProcess), Owned::new(child.hThread));
        AssignProcessToJobObject(*job, *process).inspect_err(|_| { let _ = TerminateProcess(*process, 1); })?;
        {
            let mut keeper = lock(&KEEPER);
            if !keeper.on { // switched off in the meantime: there was no window to tell
                return Ok(0);
            }
            keeper.process = child.dwProcessId;
        }
        ResumeThread(*thread);
        // Until its window is there nothing reaches it, so what has changed is told again.
        while WaitForSingleObject(*process, 1000).0 == 258 { // WAIT_TIMEOUT
            if !lock(&KEEPER).on {
                if let Some(window) = window_of(child.dwProcessId) {
                    let _ = PostMessageW(window, WM_CLOSE, None, None);
                }
                if WaitForSingleObject(*process, 1500).0 != 0 {
                    return Ok(0); // the job ends it
                }
            }
        }
        let mut code = 0;
        GetExitCodeProcess(*process, &mut code)?;
        Ok(code as i32)
    }
}

/// What the process says about itself.
fn status() -> Value {
    let (process, error) = {
        let keeper = lock(&KEEPER);
        (keeper.process, keeper.error.clone())
    };
    let mut bits = 0;
    if let Some(window) = window_of(process) {
        unsafe { SendMessageTimeoutW(window, STATUS, None, None, SMTO_ABORTIFHUNG, 500, Some(&mut bits)) };
    }
    let error = if bits as isize & FAILED != 0 { "Эти обои не показываются: файл удалён, повреждён или сайт не отвечает.".into() } else { error };
    json!({ "error": error, "paused": bits as isize & PAUSED != 0 })
}

// ---------- the page ----------

static STOP: AtomicBool = AtomicBool::new(false);
static LIST: AtomicU32 = AtomicU32::new(0); // grows with every new list of themes
static THEMES: Mutex<()> = Mutex::new(()); // one list at a time: two would write the same files
static LOADING: Mutex<String> = Mutex::new(String::new()); // the page of the film that is being downloaded

pub fn stop_loading() {
    STOP.store(true, SeqCst);
}

pub fn on_message(a: &mut App, kind: &str, m: &Value) -> Res<()> {
    match kind {
        "wall" => {}
        "wallSet" => change(a, |settings| merge(settings, &m["values"]))?,
        "wallLook" => {
            let id = text(m, "id")?.to_string();
            change(a, |settings| {
                merge(&mut settings.items.iter_mut().find(|item| item.id == id).ok_or("Этих обоев уже нет в списке.")?.look, &m["values"])?;
                if settings.change == Change::Round { // what is changed is seen at once, not when its turn comes
                    settings.current = id;
                }
                Ok(())
            })?;
        }
        "wallOrder" => change(a, |settings| { arrange(settings, &m["ids"]); Ok(()) })?,
        "wallAdd" => background(|| {
            let picked = ask(|| window::pick(Pick::Open(w!("Обои для рабочего стола"), w!("Видео, картинки и страницы"), FILES))).unwrap_or(Ok(None))?;
            let Some(path) = picked else { return Ok(()) };
            let name = Path::new(&path).file_stem().unwrap_or_default().to_string_lossy().into_owned();
            add(name, path)
        }),
        "wallRemove" => {
            let id = text(m, "id")?.to_string();
            let source = a.config.wallpaper.items.iter().find(|item| item.id == id).map(|item| item.source.clone());
            change(a, |settings| { settings.items.retain(|item| item.id != id); Ok(()) })?;
            background(move || {
                let _ = fs::remove_file(library().join(format!("{id}.png")));
                source.map_or(Ok(()), |source| discard(&source))
            });
        }
        "wallFind" => {
            let field = |name: &str| m[name].as_str().unwrap_or_default().to_string();
            let (kind, words, path) = (field("kind"), field("words"), field("path"));
            let size = (m["width"].as_u64().unwrap_or(0), m["height"].as_u64().unwrap_or(0));
            let request = m["request"].clone();
            let ours = m["source"] == "themes";
            // Another list of themes: the films of the one before are not waited for any more.
            let new = (ours && path.is_empty()) as u32;
            let turn = LIST.fetch_add(new, SeqCst) + new;
            thread::spawn(move || {
                let found = attempt(|| match path.as_str() {
                    _ if ours && size.0 == 0 => Err("Экран AIO не найден. Темы подбираются под его размер.".into()),
                    from if ours => Ok(themes::list(&kind, from.parse().unwrap_or(0), size)),
                    "" => motionbgs::list(&motionbgs::first(&words)),
                    paths => { // several sections at once: a space between their paths
                        let (paths, pages) = (paths.split(' ').enumerate().collect::<Vec<_>>(), Mutex::new(BTreeMap::new()));
                        each(&paths, |(i, path)| {
                            let page = attempt(|| motionbgs::list(path));
                            lock(&pages).insert(*i, page);
                        });
                        let pages = std::mem::take(&mut *lock(&pages));
                        pages.into_values().collect::<Res<Vec<_>>>().map(motionbgs::mix)
                    }
                });
                let films = if ours { found.as_ref().map(|(films, _)| films.clone()).unwrap_or_default() } else { vec![] };
                let answer = match found {
                    Ok((films, next)) => json!({ "type": "wallFound", "request": request, "films": films, "next": next }),
                    Err(e) => json!({ "type": "wallFound", "request": request, "films": [], "error": e }),
                };
                post(move || web::send(answer));
                // The server has no pictures of its themes: the tiles show the films themselves.
                let _one = lock(&THEMES);
                let old = || LIST.load(SeqCst) != turn;
                each(&films, |film| {
                    let done = if old() { return } else { attempt(|| themes::save(film, size, &looked(), &old)) };
                    if done.is_err() && old() {
                        return;
                    }
                    let answer = json!({ "type": "wallTheme", "page": film.page, "ok": done.is_ok() });
                    post(move || web::send(answer));
                });
            });
            return Ok(());
        }
        "wallTags" => {
            let pages: Vec<String> = m["pages"].as_array().into_iter().flatten().take(200).filter_map(|page| page.as_str().map(String::from)).collect();
            thread::spawn(move || {
                let found = Mutex::new(serde_json::Map::new());
                each(&pages, |page| if let Ok(tags) = attempt(|| motionbgs::tags(page)) {
                    lock(&found).insert(page.clone(), json!(tags));
                });
                let answer = json!({ "type": "wallTags", "pages": pages, "tags": *lock(&found) });
                post(move || web::send(answer));
            });
            return Ok(());
        }
        "wallLoad" => {
            let (page, title, screen) = (text(m, "page")?.to_string(), text(m, "title")?.to_string(), m["screen"] == true);
            {
                let mut loading = lock(&LOADING);
                if !loading.is_empty() {
                    return Err("Дождитесь конца загрузки или остановите её.".into());
                }
                *loading = page.clone();
            }
            background(move || {
                let done = attempt(|| if screen { load_for_screen(page, title) } else { load(&page, title) });
                lock(&LOADING).clear();
                post(show); // the button of the film is free again
                done
            });
            return Ok(());
        }
        _ => return Ok(()),
    }
    show();
    Ok(())
}

/// Six at a time: a site is asked no harder than by a browser.
fn each<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    let queue = Mutex::new(items.iter());
    thread::scope(|scope| for _ in 0..6 {
        scope.spawn(|| while let Some(item) = { let next = lock(&queue).next(); next } { work(item) });
    });
}

/// The themes that were looked at, until Pulse starts again.
pub fn looked() -> PathBuf {
    media().join("themes")
}

/// Sends the list and how the process does.
fn show() {
    let Some(settings) = window::app(|a| a.config.wallpaper.clone()) else {
        post(show); // inside a message of the page: right after it
        return;
    };
    thread::spawn(move || {
        let screens: Vec<_> = wallpaper::monitors().into_iter().map(|monitor| monitor.name).collect();
        let now = Moment::now();
        let shown: Vec<_> = screens.iter().filter_map(|screen| settings.choice(screen, now)).map(|item| item.id.clone()).collect();
        let mut answer = json!({ "type": "wall", "settings": settings, "screens": screens, "shown": shown, "left": settings.left(now), "loading": *lock(&LOADING), "status": status() });
        // The page tells films, pictures and sites apart by this.
        for item in answer["settings"]["items"].as_array_mut().into_iter().flatten() {
            item["kind"] = json!(kind(item["source"].as_str().unwrap_or_default()));
            item["own"] = (Path::new(item["source"].as_str().unwrap_or_default()).parent() == Some(library().as_path())).into(); // its file goes with it
            item["picture"] = library().join(format!("{}.png", item["id"].as_str().unwrap_or_default())).is_file().into();
        }
        post(move || web::send(answer));
    });
}

/// From another thread.
pub fn off() -> Res<()> {
    let done = with(|a| change(a, |settings| { settings.on = false; Ok(()) })).unwrap_or(Ok(()));
    post(show);
    done
}

/// Changes, saves and shows the settings.
fn change(a: &mut App, edit: impl FnOnce(&mut Settings) -> Res<()>) -> Res<()> {
    a.config.wallpaper = a.config.wallpaper.edit(Moment::now(), edit)?;
    a.save()?;
    set(&a.config.wallpaper);
    Ok(())
}

/// The fields the page names take their new values. The list is changed only by the commands for it: `sources` are files of this PC.
fn merge<T: Serialize + DeserializeOwned>(settings: &mut T, values: &Value) -> Res<()> {
    let mut all = json!(settings);
    for (name, value) in values.as_object().into_iter().flatten().filter(|(name, _)| *name != "items" && *name != "since") {
        all[name.as_str()] = value.clone();
    }
    *settings = serde_json::from_value(all).map_err(|e| e.to_string())?;
    Ok(())
}

/// The list in the order of the page. What the page does not know yet stays at the end.
fn arrange(settings: &mut Settings, ids: &Value) {
    let ids = ids.as_array().map(Vec::as_slice).unwrap_or_default();
    settings.items.sort_by_key(|item| ids.iter().position(|id| *id == item.id).unwrap_or(ids.len()));
}

/// Puts a file into the list and on the desktop. A known one is only shown.
fn add(name: String, source: String) -> Res<()> {
    if kind(&source).is_none() {
        return Err("Такие файлы Pulse показывать не умеет.".into());
    }
    let known = { let source = source.clone(); with(move |a| a.config.wallpaper.items.iter().find(|item| same(&item.source, &source)).map(|item| item.id.clone())).flatten() };
    let id = known.unwrap_or_else(|| new_id('w'));
    let picture = library().join(format!("{id}.png"));
    if !picture.is_file() && let Ok(png) = thumbnail(&source) {
        let _ = fs::write(picture, png); // without it the tile has no picture, that is all
    }
    with(move |a| {
        let added = change(a, |settings| {
            if !settings.items.iter().any(|item| item.id == id) {
                settings.items.push(Item { id: id.clone(), name, source, look: Look::default() });
            }
            (settings.current, settings.on) = (id, true);
            Ok(())
        });
        post(show);
        added
    }).unwrap_or(Ok(()))
}

/// As Explorer shows it.
fn thumbnail(file: &str) -> Res<Vec<u8>> {
    let file = HSTRING::from(file);
    on_com_thread(move || unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&file, None).map_err(|e: Error| e.message())?;
        let picture = item.GetImage(SIZE { cx: 480, cy: 270 }, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK).map_err(|e| e.message())?;
        let png = Bitmap::of_windows(picture).and_then(|bitmap| bitmap.png());
        let _ = DeleteObject(picture);
        png
    })?
}

fn load(page: &str, title: String) -> Res<()> {
    let file = library().join(file_name(page).ok_or("Неизвестный адрес каталога.")?);
    if file.is_file() || download(page, &title, true, &file)? {
        add(title, file.to_string_lossy().into_owned())?;
    }
    Ok(())
}

/// The film for the screen of the AIO: the page makes frames of it and then lets it go ("lcdTaken").
fn load_for_screen(page: String, title: String) -> Res<()> {
    if download(&page, &title, false, &screen_film())? {
        post(move || web::send(json!({ "type": "lcdFilm", "page": page, "title": title })));
    }
    Ok(())
}

pub fn screen_film() -> PathBuf {
    media().join("film.mp4")
}

/// False: the user has stopped it.
fn download(page: &str, title: &str, sharp: bool, file: &Path) -> Res<bool> {
    let _working = web::Working::start("Скачиваю видео…");
    STOP.store(false, SeqCst);
    let tell = |done, total| web::working(&loading_text(title, done, total), done, total, true);
    match motionbgs::save(page, sharp, file, &tell, &|| STOP.load(SeqCst)) {
        Err(e) if e == STOPPED => {
            post(|| web::toast(STOPPED, false));
            Ok(false)
        }
        done => done.map(|()| true),
    }
}

/// "/tokyo-midnight-rain" → "tokyo-midnight-rain.mp4"
fn file_name(page: &str) -> Option<String> {
    let name = page.trim_matches('/');
    (!name.is_empty() && name.len() <= 120 && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')).then(|| format!("{name}.mp4"))
}

/// A film Pulse has downloaded goes to the recycle bin; files of the user are left alone.
fn discard(source: &str) -> Res<()> {
    let file = Path::new(source);
    if file.parent() != Some(library().as_path()) || !file.is_file() {
        return Ok(());
    }
    // The process lets go of the file a moment after it has been told.
    let free = || fs::OpenOptions::new().write(true).open(file).is_ok();
    let until = Instant::now() + Duration::from_secs(5);
    while !free() && Instant::now() < until {
        thread::sleep(Duration::from_millis(200));
    }
    recycle(source, window::handle().0 as isize)?;
    post(|| web::toast("Видео перемещено в корзину", false));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_changes_only_what_it_may() {
        let mut settings = Settings { items: vec![Item { id: "a".into(), name: "a".into(), source: "a.mp4".into(), look: Look::default() }], since: 5, ..Default::default() };
        merge(&mut settings, &json!({ "volume": 30, "items": [], "since": 9, "screens": { "1": "a" } })).unwrap();
        assert_eq!((settings.volume, settings.items.len(), settings.since, settings.screens.len()), (Some(30), 1, 5, 1));
        let look = &mut settings.items[0].look;
        merge(look, &json!({ "speed": 140, "fit": "contain", "source": "b.mp4" })).unwrap();
        assert_eq!(json!(look), json!({ "volume": 0, "speed": 140, "brightness": 100, "fit": "contain", "seconds": 60 }));
        assert!(merge(look, &json!({ "fit": "url(x)" })).is_err() && look.speed == 140);
    }

    #[test]
    fn the_list_takes_the_order_of_the_page() {
        let item = |id: &str| Item { id: id.into(), name: id.into(), source: format!("{id}.mp4"), look: Look::default() };
        let mut settings = Settings { items: ["a", "b", "c", "d"].map(item).into(), ..Default::default() };
        let mut order = |ids: Value| {
            arrange(&mut settings, &ids);
            settings.items.iter().map(|item| item.id.as_str()).collect::<String>()
        };
        assert_eq!(order(json!(["c", "a", "gone", "b"])), "cabd");
        assert_eq!(order(json!(null)), "cabd");
    }

    #[test]
    fn names_of_downloaded_films() {
        assert_eq!(file_name("/tokyo-midnight-rain").as_deref(), Some("tokyo-midnight-rain.mp4"));
        for bad in ["/", "/../x", r"/..\x", "/a/b", "/a.exe", "/a:b"] {
            assert_eq!(file_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_own_films_are_thrown_away() {
        let mine = std::env::temp_dir().join(format!("pulse-own-{}.mp4", std::process::id()));
        fs::write(&mine, "film").unwrap();
        discard(mine.to_str().unwrap()).unwrap();
        assert!(mine.is_file());
        fs::remove_file(mine).unwrap();
        discard("https://example.com").unwrap();
    }
}
