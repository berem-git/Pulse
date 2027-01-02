//! The state of the app and the messages of the page (wwwroot/index.html): fans, lighting, AIO screen, settings.
use super::settings::{self, Config, Design, FanProfile, LcdItem, RgbState, TempRgb, unbase64};
use super::tools::{self, Tools};
use super::window::{self, TICK, app, ask, attempt, guard, handle, post, tray, visible, with};
use super::{core, exe, folder, folders, updates, user, web};
use crate::alerts::Alerts;
use crate::animals;
use crate::board::Board;
use crate::fans::{Check, FanRule, Fans, PRESETS, floor_curve};
use crate::feeds::{self, Feed};
use crate::lighting::{self, EFFECTS, LightZone, Look, REPORT_ID, REPORT_LEN, TARGETS};
use crate::monitor::BOARD;
use crate::number::decimal;
use crate::overlay;
use crate::pawnio;
use crate::programs::base64;
use crate::removal::same;
use crate::screen::{self, Folders, Layout, Player};
use crate::searchbar;
use crate::shared::{Moment, PanelData, Res, date, ticks};
use crate::whea::Errors;
use serde::Serialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Shell::{NIIF_ERROR, NIIF_NONE, NIIF_NOSOUND, NIIF_WARNING, NIM_MODIFY};
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, MB_ICONWARNING, SetTimer};
use windows::core::{PCWSTR, w};

pub struct App {
    pub config: Config,
    pub fans: Fans,
    pub tools: Tools,
    pub notice: Option<String>, // one-time message for the page
    admin: bool,
    unread: bool, // config.json is there but was not understood: it is copied before the first save
    rgb_boot: Option<Vec<u8>>, // board lighting at app start, for when no look was ever applied here
    rgb_dark: bool,            // what is switched off right now
    lcd_dark: bool,
    before_dark: Option<String>, // screen item to bring back when it lights up again
    locked: bool,
    asleep: bool,
    pace: i64,   // of the timer of `tick`, ms
    passed: i64, // when the fans had their last pass
    accent: Option<u32>,          // landscape colour now on the board
    live: Option<(u8, u8, u8)>,   // last temperature colour written to the board
    light_error: Option<String>,  // last error of the automatic colours, shown once
    player: Arc<Player>,
    feeds: Option<Vec<Feed>>, // of the layout on the screen
    feed: u32,                // its number: late errors of an older one are dropped
    preview: u32,
    upload: Vec<(Vec<u8>, i32)>, // frames of a file being added, sent one by one from the page
    alerts: Alerts,
    whea: Option<Errors>, // the log of Windows, for the warnings
}

/// ms of the timer while the readings are shown over a game and change every `game` ms: a whole part of `own`, the pace of the fans, so that they keep it.
fn shared(own: i64, game: i64) -> i64 {
    own / ((own + game - 1) / game).max(1)
}

/// The timer came every `pace` ms for the readings over a game: with `since` ms gone, the pass of the fans that comes every `own` ms is not due yet.
fn early(since: i64, own: i64, pace: i64) -> bool {
    since + pace / 2 < own
}

pub fn media() -> PathBuf {
    folder().join("lcd")
}

fn screen_folders() -> Folders {
    Folders { media: media(), assets: folder().join("wwwroot") }
}

fn previous_look() -> PathBuf {
    folder().join("rgb-previous.bin")
}

/// f32 in JSON as it looks, not as its nearest f64.
fn exact(value: &impl Serialize) -> Value {
    serde_json::to_string(value).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn design_json(design: &Design) -> Value {
    let mut value = exact(design);
    value["home"]["builtIn"] = design.home.built_in().into();
    value
}

fn number(value: Option<f32>) -> Value {
    exact(&value.filter(|v| v.is_finite()))
}

fn missing(name: &str) -> String {
    format!("нет поля «{name}»")
}

pub fn text<'a>(m: &'a Value, name: &str) -> Res<&'a str> {
    m[name].as_str().ok_or_else(|| missing(name))
}

pub fn int(m: &Value, name: &str) -> Res<i32> {
    m[name].as_i64().and_then(|n| n.try_into().ok()).ok_or_else(|| missing(name))
}

pub fn flag(m: &Value, name: &str) -> Res<bool> {
    m[name].as_bool().ok_or_else(|| missing(name))
}

fn colour(text: &str) -> Res<(u8, u8, u8)> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6).and_then(|hex| u32::from_str_radix(hex, 16).ok()).ok_or("неверный цвет")?;
    Ok(split(hex))
}

fn split(colour: u32) -> (u8, u8, u8) {
    ((colour >> 16) as u8, (colour >> 8) as u8, colour as u8)
}

/// Hue 220 (blue) → 0 (red), in 32 steps so the board isn't rewritten for every tenth of a degree.
fn temperature_colour(t: f32, min: i32, max: i32) -> (u8, u8, u8) {
    let k = (((t - min as f32) / (max - min).max(1) as f32).clamp(0.0, 1.0) as f64 * 32.0).round_ties_even() / 32.0;
    let hue = 220.0 * (1.0 - k) / 60.0;
    let part = |n: f64| {
        let x = (n + hue) % 6.0;
        (255.0 * (1.0 - x.min(4.0 - x).min(1.0).max(0.0))).round_ties_even() as u8
    };
    (part(5.0), part(3.0), part(1.0))
}

/// LEDs are linear, the screen is not: sent as is, the picture's colour comes out pale on the fans.
fn led(value: u8) -> u8 {
    (255.0 * (value as f64 / 255.0).powf(2.2)).round_ties_even() as u8
}

/// A notification near the clock, with a sound of its own: Windows shows none over a game.
fn alarm(title: &str, text: &str) {
    let _ = unsafe { MessageBeep(MB_ICONWARNING) };
    tray(NIM_MODIFY, Some((title, text, NIIF_WARNING | NIIF_NOSOUND)));
}

/// As DateTime.Ticks: new ids look like the old ones.
pub fn new_id(letter: char) -> String {
    format!("{letter}{}", (Moment::now().local + 62_135_596_800_000) * 10_000)
}

impl App {
    pub fn start(admin: bool) {
        let folder = folder();
        let board = Board::open(Some(&folder.join("board-chips.txt")));
        let _ = fs::create_dir_all(media());
        let _ = fs::remove_dir_all(super::wallpaper::looked()); // left from the last time
        let _ = fs::create_dir_all(super::wallpaper::library());
        let player = Arc::new(Player::new(screen_folders(), Box::new(|| {
            post(|| { app(|a| { a.sync_design(); a.send_init(); }); });
        })));
        let mut new = App {
            config: Config::parse("{}").expect("the defaults"),
            fans: Fans::new(Box::new(board), folder.into()),
            tools: Tools::default(), notice: None, admin, player,
            unread: false,
            rgb_boot: lighting::read().ok(), // no lighting controller: temperature colour just won't work
            rgb_dark: false, lcd_dark: false, before_dark: None, locked: false, asleep: false, pace: 0, passed: 0,
            accent: None, live: None, light_error: None,
            feeds: None, feed: 0, preview: 0, upload: vec![],
            alerts: Alerts::default(), whea: None,
        };
        let shown = new.load_config();
        new.show_media(shown.as_deref());
        new.sync_design();
        if admin {
            let on = new.config.autostart;
            thread::spawn(move || {
                if let Err(e) = set_autostart(on) {
                    with(move |a| { a.notice.get_or_insert(e.clone()); web::toast(&e, true); });
                }
            });
        }
        window::APP.with(|app| *app.borrow_mut() = Some(new));
        updates::resume();
    }

    /// OnFormClosed: the fans go first, whatever happens to the rest.
    pub fn close(mut self) {
        let _ = attempt(|| { self.fans.stop(None); Ok(()) });
        super::gpu::stop();
        super::limits::stop();
        overlay::stop();
        super::wallpaper::stop();
        let _ = attempt(|| { super::rails::stop(); Ok(()) });
        let _ = unsafe { KillTimer(handle(), TICK) };
        let _ = attempt(|| { self.tools.stop(); self.stop_design(); Ok(()) });
        if self.accent.is_some() && !self.rgb_dark {
            let _ = attempt(|| self.restore_base_lighting());
        }
        let App { fans, player, tools, .. } = self;
        let _ = attempt(|| { drop(fans); Ok(()) });
        let _ = attempt(|| { drop(player); Ok(()) }); // the screen goes back to its own logo
        let _ = attempt(|| { tools.close(); Ok(()) });
    }

    /// The page is gone and what was made only for it.
    pub fn forget_page(&mut self) {
        self.tools.forget_page();
        self.upload.clear();
    }

    /// config.json → fans, profiles, lighting, screen. At start and after restoring a backup. Returns what the screen should show.
    fn load_config(&mut self) -> Option<String> {
        let file = folder().join("config.json");
        self.unread = false;
        let saved = match fs::read_to_string(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            read => read.map_err(|e| e.to_string()).and_then(|text| Config::parse(&text)).map_err(|e| {
                self.notice = Some(format!("config.json не читается, включил «Баланс»: {e}"));
                self.unread = true;
            }).ok(),
        };
        if let Some(config) = saved {
            self.config = config;
        } else if let Err(e) = self.apply_preset("balance") { // first run
            self.notice.get_or_insert(e);
        }
        let config = &mut self.config;
        if config.interval_ms < 500 {
            config.interval_ms = 2000;
        }
        self.pace = config.interval_ms as i64;
        unsafe { SetTimer(handle(), TICK, self.pace as u32, None) };
        config.rgb_base = config.rgb_base.take().filter(|report| unbase64(report).is_ok_and(|r| r.len() == REPORT_LEN && r[0] == REPORT_ID));
        config.lcd_items.retain(|item| media().join(format!("{}.zt", item.id)).is_file());
        if ![90, 180, 270].contains(&config.lcd_rotation) {
            config.lcd_rotation = 0;
        }
        let library: Vec<&str> = config.lcd_items.iter().map(|item| item.id.as_str()).collect();
        let count = config.layouts.len();
        config.layouts.retain(|_, layout| layout.home.validate(&library).is_ok());
        if config.layouts.len() < count {
            self.notice = Some("Один из макетов недоступен.".into());
        }
        if let Some(design) = &mut config.design {
            // Keep the main layout from earlier versions without the retired widgets.
            design.home.widgets.retain(|widget| widget.kind != "game" && widget.kind != "sensors");
            if design.home.validate(&library).is_err() {
                config.design = None;
                self.notice = Some("Проверьте фон оформления экрана.".into());
            }
        }
        self.player.set_rotation(self.config.lcd_rotation);
        self.player.set_match_weather(self.config.weather_rgb);
        self.player.set_animals(self.config.weather_animals);
        let rules = self.config.fans.clone();
        self.fans.apply_rules(&rules, true);
        super::gpu::set(&self.config.gpu);
        super::limits::set(&self.config.cpu, &self.config.ryzen);
        overlay::set(&self.config.overlay);
        self.config.search_key = searchbar::sane(self.config.search_key);
        let (search, key) = (self.config.search, self.config.search_key);
        thread::spawn(move || searchbar::set(search, key));
        self.config.wallpaper = std::mem::take(&mut self.config.wallpaper).sane();
        super::wallpaper::set(&self.config.wallpaper);
        self.config.lcd_media.clone().filter(|id| self.config.lcd_items.iter().any(|item| item.id == *id))
    }

    pub fn save(&mut self) -> Res<()> {
        if !self.fans.list.is_empty() { // without the driver of the board there are none: the saved curves stay
            self.config.fans = self.fans.rules();
        }
        self.config.lcd_media = if self.lcd_dark { self.before_dark.clone() } else { self.player.current() };
        let file = folder().join("config.json");
        if self.unread { // no copy, no save: it may only be held by another program for a moment
            fs::copy(&file, file.with_extension("json.bad")).map_err(|e| e.to_string())?;
            self.unread = false;
        }
        self.config.write(&file)
    }

    fn save_and_show(&mut self) -> Res<()> {
        self.save()?;
        self.send_init();
        Ok(())
    }

    pub fn tray_profiles(&self) -> Vec<(String, String)> {
        if self.fans.list.is_empty() {
            return vec![];
        }
        let own = self.config.profiles.iter().map(|p| (p.id.clone(), p.name.clone()));
        PRESETS.iter().filter(|p| p.0 != "bios").map(|p| (p.0.to_string(), p.1.to_string())).chain(own).collect()
    }

    /// Profiles leave the pump alone: only its own card sets it.
    fn apply_preset(&mut self, id: &str) -> Res<()> {
        match self.config.profiles.iter().find(|p| p.id == id) {
            Some(own) => self.fans.apply_rules(&own.fans, false),
            None => self.fans.apply_preset(id)?,
        }
        self.config.preset = Some(id.into());
        self.save()
    }

    fn preset_name(&self) -> String {
        let id = self.config.preset.as_deref().unwrap_or_default();
        self.config.profiles.iter().find(|p| p.id == id).map(|p| p.name.clone())
            .or_else(|| PRESETS.iter().find(|p| p.0 == id).map(|p| p.1.into())).unwrap_or("свои настройки".into())
    }

    /// Same name = overwrite, so a profile can be updated after tweaking curves. Applies it right away.
    fn save_profile(&mut self, name: &str, fans: Vec<FanRule>) -> Res<()> {
        let name = name.trim().to_string();
        if name.is_empty() || name.encode_utf16().count() > 40 {
            return Err("имя профиля: от 1 до 40 символов".into());
        }
        let profiles = &mut self.config.profiles;
        let known = profiles.iter().position(|p| same(&p.name, &name));
        let id = known.map_or_else(|| new_id('u'), |i| profiles[i].id.clone());
        let profile = FanProfile { id: id.clone(), name: name.clone(), fans };
        match known {
            Some(i) => profiles[i] = profile,
            None => profiles.push(profile),
        }
        self.apply_preset(&id)?; // saves the config too
        self.send_init();
        self.tick();
        web::toast(&format!("{}{name}", if known.is_none() { "Сохранён профиль: " } else { "Обновлён профиль: " }), false);
        Ok(())
    }

    pub fn tick(&mut self) {
        let (own, shown) = (self.config.interval_ms as i64, overlay::needs());
        let pace = if shown != 0 { shared(own, overlay::every()) } else { own };
        if self.pace != pace {
            self.pace = pace;
            unsafe { SetTimer(handle(), TICK, pace as u32, None) };
        }
        if shown != 0 && early(ticks() - self.passed, own, pace) {
            self.fans.look(shown & BOARD != 0);
            self.read_monitor_if_wanted();
            return;
        }
        self.passed = ticks();
        if let Err(e) = attempt(|| { self.fans.tick(); Ok(()) }) {
            // Anything unexpected: hand all fans back to BIOS and stop, rather than leave them at a stale speed.
            self.fans.stop(Some(format!("Ошибка, кулеры возвращены BIOS, управление остановлено: {e}")));
        }
        // Separate from the fan safety above: a lighting error must not stop fan control.
        let error = attempt(|| self.lighting_tick()).err();
        if let Some(e) = error.as_ref().filter(|_| self.light_error != error) {
            web::toast(&format!("Расписание / подсветка: {e}"), true);
        }
        self.light_error = error;
        if self.config.alerts {
            self.warn(); // before the next read of the sensors starts: the last one is over by now
        }
        self.send_readings();
    }

    /// Trouble with the hardware. Takes only what is read anyway, the card's temperature too: in the tray that is while the overlay is over a game.
    fn warn(&mut self) {
        self.whea = self.whea.take().or_else(Errors::since_boot);
        let errors = self.whea.as_mut().and_then(Errors::count);
        if errors.is_none() {
            self.whea = None; // subscribe anew on the next pass
        }
        let card = core("monitorCardHeat", json!({})).ok().and_then(|heat| heat.as_f64());
        let fans = if self.fans.checking() { &[][..] } else { &self.fans.list[..] };
        let told = self.alerts.pass(ticks(), fans, self.fans.cpu_temp(), card.map(|heat| heat as f32), errors).join("\n");
        if told.is_empty() {
            return;
        }
        alarm("Pulse: проверьте компьютер", &told);
        if visible() {
            web::toast(&told, true);
        }
    }

    /// The next step of the fan check or of the trial of the headers.
    pub fn check_step(&mut self) {
        let trial = self.fans.trying();
        self.step(trial);
    }

    /// Also the first one.
    fn step(&mut self, trial: bool) {
        match if trial { self.fans.trial_step() } else { self.fans.check_step() } {
            Check::Wait { step, of, duty, wait } => {
                web::send(json!({ "type": "fanCheck", "step": step, "of": of, "duty": duty, "trial": trial }));
                unsafe { SetTimer(handle(), window::CHECK, wait, None) };
            }
            Check::Done { abort } => {
                self.send_readings();
                self.send_init();
                if self.fans.fatal.is_none() { // the page shows it otherwise
                    web::toast(&abort.as_ref().map_or("Проверка кулеров готова".into(), |why| format!("Проверка прервана: {why}")), abort.is_some());
                }
            }
        }
    }

    /// The landscape of the weather is on the screen.
    fn weather_scene(&self) -> bool {
        self.config.design.as_ref().is_some_and(|d| d.enabled && d.home.built_in() && d.home.atmosphere)
    }

    fn weather_fields(&self, message: &mut Value) {
        let (sky, now) = (self.player.data().sky, Moment::now());
        message["weatherIndex"] = if self.weather_scene() { screen::weather_index(sky.as_ref(), now) } else { -1 }.into();
        message["weatherIce"] = screen::frozen(sky.as_ref(), now).into();
        message["weatherColor"] = self.accent.map(|colour| format!("#{colour:06X}")).into();
    }

    pub fn send_readings(&mut self) {
        self.read_monitor_if_wanted();
        if !web::ready() { // in the tray
            return;
        }
        let temp = number(self.fans.cpu_temp());
        let mut message = json!({
            "type": "tick",
            "fatal": self.fans.fatal,
            "temps": self.fans.temps.iter().map(|(s, _)| json!({ "id": s.id, "value": number(s.value) })).collect::<Vec<_>>(),
            "fans": self.fans.list.iter()
                .map(|f| json!({ "id": f.id, "rpm": number(f.rpm), "duty": number(f.duty), "temp": temp, "error": f.error })).collect::<Vec<_>>(),
        });
        self.weather_fields(&mut message);
        web::send(message);
    }

    fn init(&self) -> Value {
        let (config, size) = (&self.config, self.player.size());
        let own = config.profiles.iter().map(|p| json!({ "id": p.id, "name": p.name, "hint": format!("Свой · {} по кривой", p.fans.len()), "user": true }));
        let mut message = json!({
            "type": "init",
            "admin": self.admin,
            "autostart": config.autostart,
            "darkLock": config.dark_when_locked,
            "alerts": config.alerts,
            "search": { "on": config.search, "key": config.search_key, "taken": searchbar::taken() },
            "tempRgb": config.temp_color,
            "weatherRgb": config.weather_rgb,
            "weatherAnimals": config.weather_animals,
            "weatherSheet": { "x": screen::WEATHER_X, "y": screen::WEATHER_Y,
                "animals": ([false, true].map(|ice| (0..24).map(|i| animals::animals(i, ice)).collect::<Vec<_>>())) },
            "fanCheck": self.fans.check_report(),
            "canSaveCheck": !self.fans.check_min().is_empty(),
            "checking": self.fans.checking(),
            "headers": self.fans.headers(),
            "preset": config.preset,
            "rgb": config.rgb,
            "pawnio": !pawnio::missing(),
            "rgbAvailable": self.rgb_boot.is_some(),
            "cpuAvailable": !self.fans.temps.is_empty(),
            "zones": TARGETS.iter().map(|z| json!({ "id": z.id, "name": z.name })).collect::<Vec<_>>(),
            "effects": EFFECTS.iter()
                .map(|e| json!({ "name": e.name, "code": e.code, "hasColor": e.has_color, "hasRainbow": e.has_rainbow, "hasSpeed": e.has_speed })).collect::<Vec<_>>(),
            "presets": PRESETS.iter().map(|(id, name, hint)| json!({ "id": id, "name": name, "hint": hint, "user": false })).chain(own).collect::<Vec<_>>(),
            "temps": self.fans.temps.iter().map(|(s, hardware)| json!({ "id": s.id, "name": s.name, "hw": hardware })).collect::<Vec<_>>(),
            "fans": self.fans.list.iter().map(|f| json!({ "id": f.id, "name": f.name, "mode": if f.curve_mode { "curve" } else { "bios" },
                "sensor": f.sensor, "curve": f.curve, "pump": f.pump })).collect::<Vec<_>>(),
            "lcd": {
                "connected": size.is_some(),
                "width": size.map_or(0, |s| s.0),
                "height": size.map_or(0, |s| s.1),
                "error": self.player.error(),
                "current": self.player.current(),
                "design": config.design.as_ref().map(design_json),
                "layouts": self.layouts(),
                "rotation": self.player.rotation(),
                "items": config.lcd_items.iter().map(|i| json!({ "id": i.id, "name": i.name, "bounce": i.bounce, "speed": i.speed,
                    "thumb": format!("https://lcd.local/{}.png", i.id) })).collect::<Vec<_>>(),
            },
        });
        self.weather_fields(&mut message);
        message
    }

    pub fn send_init(&self) {
        web::send(self.init());
    }

    fn layouts(&self) -> Value {
        self.config.layouts.iter().map(|(name, design)| (name.clone(), design_json(design))).collect::<serde_json::Map<_, _>>().into()
    }

    // Lighting.

    fn set_weather_rgb(&mut self, on: bool) {
        self.config.weather_rgb = on;
        self.player.set_match_weather(on);
    }

    fn lighting_tick(&mut self) -> Res<()> {
        if self.rgb_boot.is_none() || self.rgb_dark {
            return Ok(());
        }
        if self.config.weather_rgb && self.weather_scene() && self.feeds.is_some() && self.player.error().is_none() {
            let accent = self.player.weather_color();
            if let Some(colour) = accent.filter(|_| accent != self.accent) {
                let (r, g, b) = split(colour);
                let brightness = self.config.rgb.as_ref().map_or(10, |rgb| rgb.brightness);
                lighting::apply_live(Look { effect: 1, speed: 1, brightness, color: (led(r), led(g), led(b)), rainbow: false })?;
                self.accent = accent;
            }
            return Ok(());
        }
        if self.accent.is_some() { self.restore_look() } else { self.temperature_tick() }
    }

    fn restore_look(&mut self) -> Res<()> {
        self.live = None;
        if self.config.temp_color.enabled && !self.rgb_dark {
            self.temperature_tick()?;
            if self.live.is_some() {
                self.accent = None;
                return Ok(());
            }
        }
        self.restore_base_lighting()
    }

    fn restore_base_lighting(&mut self) -> Res<()> {
        let Some(boot) = &self.rgb_boot else { return Ok(()) };
        if let Some(report) = &self.config.rgb_base {
            lighting::write_live(&unbase64(report)?)?;
        } else if let Some(s) = &self.config.rgb {
            lighting::apply_live(Look { effect: s.effect, speed: s.speed, brightness: s.brightness, color: colour(&s.color)?, rainbow: s.rainbow })?;
        } else {
            lighting::write_live(boot)?;
        }
        self.accent = None;
        Ok(())
    }

    /// A zone is changed on top of what the board shows: that must be the user's look, not a temporary colour.
    fn show_own_look(&mut self) -> Res<()> {
        if (self.accent.is_some() || self.live.is_some()) && !self.rgb_dark { self.restore_base_lighting() } else { Ok(()) }
    }

    fn temperature_tick(&mut self) -> Res<()> {
        let TempRgb { enabled, min, max } = self.config.temp_color;
        let Some(t) = self.fans.cpu_temp().filter(|t| enabled && !self.rgb_dark && !t.is_nan()) else { return Ok(()) };
        let colour = Some(temperature_colour(t, min, max));
        if let Some(color) = colour.filter(|_| colour != self.live) {
            lighting::apply_live(Look { effect: 1, speed: 1, brightness: 10, color, rainbow: false })?;
            self.live = colour;
        }
        Ok(())
    }

    /// The PC was locked or unlocked, falls asleep or woke up.
    pub fn darken(&mut self, locked: Option<bool>, asleep: Option<bool>) {
        self.locked = locked.unwrap_or(self.locked);
        self.asleep = asleep.unwrap_or(self.asleep);
        if let Err(e) = attempt(|| self.darkness()) {
            web::toast(&format!("Подсветка при блокировке: {e}"), true);
        }
    }

    fn darkness(&mut self) -> Res<()> {
        let off = self.config.dark_when_locked && (self.locked || self.asleep);
        if off != self.lcd_dark {
            if off {
                self.before_dark = self.player.current();
                self.player.play(None, false, 1.0, None);
            } else if let Some(id) = self.before_dark.clone() {
                self.show_media(Some(&id));
            }
            self.lcd_dark = off;
        }
        self.sync_design();
        let off = off && self.rgb_boot.is_some();
        if off != self.rgb_dark {
            self.rgb_dark = off;
            if off {
                lighting::apply_live(Look { effect: 0, speed: 1, brightness: 0, color: (0, 0, 0), rainbow: false })?;
            } else {
                self.restore_look()?;
            }
        }
        Ok(())
    }

    // AIO screen.

    /// Plays an item with its own bounce and speed (None or an unknown id = the panel's logo).
    fn show_media(&self, id: Option<&str>) {
        let item = self.config.lcd_items.iter().find(|item| Some(item.id.as_str()) == id);
        self.player.play(item.map(|i| i.id.as_str()), item.is_some_and(|i| i.bounce), item.map_or(1.0, |i| i.speed), None);
    }

    fn choose_media(&mut self, id: Option<&str>) {
        self.stop_design();
        if let Some(design) = &mut self.config.design {
            design.enabled = false;
        }
        if self.lcd_dark { self.before_dark = id.map(String::from) } else { self.show_media(id) }
    }

    fn library(&self) -> Vec<&str> {
        self.config.lcd_items.iter().map(|item| item.id.as_str()).collect()
    }

    fn find(&self, m: &Value) -> Res<usize> {
        self.config.lcd_items.iter().position(|item| Some(item.id.as_str()) == m["id"].as_str()).ok_or("нет такого файла".into())
    }

    fn stop_design(&mut self) {
        self.feeds = None;
        self.feed += 1;
        self.player.change(&mut |data| *data = PanelData::default());
    }

    fn sync_design(&mut self) {
        let design = self.config.design.clone().filter(|d| d.enabled && self.player.size().is_some() && !self.lcd_dark && !self.asleep && self.player.error().is_none());
        let Some(Design { home, city, .. }) = design else {
            if self.feeds.is_some() {
                self.stop_design();
            }
            return;
        };
        if self.feeds.is_some() {
            return;
        }
        self.stop_design();
        self.player.play(None, false, 1.0, Some(home.clone()));
        let number = self.feed;
        // Weak: a feed that ends late must not keep the screen open.
        let player = Arc::downgrade(&self.player);
        let update = || -> feeds::Update {
            let player = player.clone();
            Box::new(move |edit| if let Some(player) = player.upgrade() { player.change(edit) })
        };
        let failed = |name: &'static str| -> feeds::Failed {
            Box::new(move |e| post(move || { app(|a| if a.feed == number { web::toast(&format!("{name}. {e}"), true) }); }))
        };
        let mut feeds = vec![];
        if home.has("music") {
            feeds.push(feeds::music(update(), failed("Музыка")));
        }
        if home.has("weather") || home.built_in() && home.atmosphere {
            let local = folders()["local"].as_str().unwrap_or_default().to_string();
            feeds.push(feeds::weather(&city, Path::new(&local).join("Pulse").join("weather.json"), update(), failed("Погода")));
        }
        self.feeds = Some(feeds);
    }

    fn checked_design(&self, m: &Value, no_city: &str) -> Res<Design> {
        let design: Design = serde_json::from_value(m["design"].clone()).map_err(|e| e.to_string())?;
        design.home.validate(&self.library())?;
        if design.city.trim().is_empty() || design.city.encode_utf16().count() > 80 {
            return Err(no_city.into());
        }
        Ok(design)
    }

    fn store_layout(&mut self, m: &Value) -> Res<()> {
        let name = text(m, "name")?.trim().to_string();
        if name.is_empty() || name.encode_utf16().count() > 48 {
            return Err("Введите название оформления.".into());
        }
        let known = self.config.layouts.keys().find(|key| same(key, &name)).cloned().unwrap_or(name);
        if flag(m, "remove")? {
            self.config.layouts.remove(&known);
        } else {
            let design = self.checked_design(m, "Укажите город.")?;
            self.config.layouts.insert(known, design);
        }
        self.save()?;
        web::send(json!({ "type": "layoutList", "layouts": self.layouts() }));
        web::toast("Оформления обновлены", false);
        Ok(())
    }

    fn apply_design(&mut self, m: &Value) -> Res<()> {
        let next = self.checked_design(m, "Введите название города.")?;
        if !next.home.built_in() && next.home.widgets.is_empty() {
            let background = next.home.background.clone();
            self.config.design = Some(next);
            self.choose_media(Some(&background));
            self.save()?;
            web::send(json!({ "type": "layoutSaved" }));
            self.send_init();
            web::toast("Только фон. Виджеты отключены", false);
            return Ok(());
        }
        self.stop_design();
        self.config.design = Some(Design { enabled: true, ..next });
        self.before_dark = None;
        if self.lcd_dark || self.asleep || self.player.error().is_some() {
            self.player.play(None, false, 1.0, None);
        }
        self.sync_design();
        self.save()?;
        web::send(json!({ "type": "layoutSaved" }));
        self.send_init();
        web::toast(if self.lcd_dark { "Оформление сохранено до включения экрана" } else { "Оформление применено" }, false);
        Ok(())
    }

    fn preview_layout(&mut self, m: &Value) -> Res<()> {
        let layout: Layout = serde_json::from_value(m["layout"].clone()).map_err(|e| e.to_string())?;
        layout.validate(&self.library())?;
        let sample = flag(m, "sample")?;
        self.preview += 1;
        if let Some(shot) = self.player.shot().filter(|_| !sample) {
            web::send(json!({ "type": "layoutPreview", "image": base64(&shot.jpeg), "upsideDown": shot.upside_down }));
            return Ok(());
        }
        let city = m["city"].as_str().unwrap_or_default();
        let mut data = self.player.data();
        if sample {
            let current = data.sky.is_some() && self.config.design.as_ref().is_some_and(|d| same(&d.city, city));
            data = PanelData {
                track: Some("Midnight City".into()),
                artist: Some("M83".into()),
                position: 43,
                duration: 100,
                weather: if current { data.weather } else { Some(format!("−3° · Ясно|{city}")) },
                sky: data.sky.filter(|_| current),
                ..Default::default()
            };
        }
        let (view, version, animals) = (web::number(), self.preview, self.config.weather_animals);
        thread::spawn(move || {
            let image = attempt(|| screen::preview(&screen_folders(), &layout, &data, animals)).map(|jpeg| base64(&jpeg));
            with(move |a| if view == web::number() && version == a.preview {
                match image {
                    Ok(image) => web::send(json!({ "type": "layoutPreview", "image": image })),
                    Err(e) => web::toast(&e, true),
                }
            });
        });
        Ok(())
    }

    fn zone(id: &str) -> Res<&'static LightZone> {
        TARGETS.iter().find(|zone| zone.id == id).ok_or("нет такой зоны".into())
    }

    /// Everything that is done at once. What asks or takes time is in tools.rs.
    fn on_message(&mut self, kind: &str, m: &Value) -> Res<()> {
        match kind {
            "ready" => {
                web::started();
                self.send_init();
                self.send_readings();
                web::send_work();
                super::updates::look_for_release(false);
                if let Some(notice) = self.notice.take() {
                    web::toast(&notice, true);
                }
            }
            "rgb" => {
                let code = int(m, "effect")?;
                let effect = EFFECTS.iter().find(|e| e.code as i32 == code).ok_or("нет такого эффекта")?;
                let color = colour(text(m, "color")?)?;
                let zone = Self::zone(m["zone"].as_str().unwrap_or("all"))?;
                let look = Look { effect: effect.code, speed: int(m, "speed")?, brightness: int(m, "brightness")?, color, rainbow: flag(m, "rainbow")? };
                self.show_own_look()?;
                self.config.rgb_base = Some(base64(&lighting::apply(&previous_look(), zone, look)?));
                let state = RgbState { effect: look.effect, speed: look.speed, brightness: look.brightness, color: format!("#{:02X}{:02X}{:02X}", color.0, color.1, color.2),
                    rainbow: look.rainbow, zone: zone.id.into() };
                self.config.rgb_prev = self.config.rgb.replace(state);
                self.set_weather_rgb(false);
                self.config.temp_color.enabled = false; // a chosen effect wins over the temperature colour
                self.save_and_show()?; // the page compares what is chosen with what the board holds
                web::toast(&format!("{}: {}", if zone.blocks.is_empty() { "Подсветка" } else { zone.name }, effect.name), false);
            }
            "weatherRgb" => {
                let on = flag(m, "enabled")?;
                if on && !self.weather_scene() {
                    return Err("Сначала примените фон по погоде.".into());
                }
                self.set_weather_rgb(on);
                self.save_and_show()?;
                self.lighting_tick()?;
            }
            "weatherAnimals" => {
                self.config.weather_animals = flag(m, "enabled")?;
                self.player.set_animals(self.config.weather_animals);
                self.save_and_show()?;
            }
            "tempRgb" => {
                let (min, max) = (int(m, "min")?, int(m, "max")?);
                if min < 0 || max > 110 || max - min < 5 {
                    return Err("температуры: от 0 до 110 °C, разница не меньше 5".into());
                }
                let enabled = flag(m, "enabled")?;
                self.config.temp_color = TempRgb { enabled, min, max };
                self.set_weather_rgb(false);
                if !self.rgb_dark {
                    self.restore_look()?;
                }
                self.save_and_show()?;
                web::toast(&if enabled { format!("Цвет от температуры: синий {min} °C → красный {max} °C") } else { "Цвет от температуры выключен".into() }, false);
            }
            "rgbUndo" => {
                self.show_own_look()?;
                self.config.rgb_base = Some(base64(&lighting::undo(&previous_look())?));
                self.set_weather_rgb(false);
                self.config.temp_color.enabled = false;
                std::mem::swap(&mut self.config.rgb, &mut self.config.rgb_prev); // pressing it again goes forward again
                self.save_and_show()?;
                web::toast("Вернул предыдущую подсветку", false);
            }
            "fanCheck" => if !self.fans.checking() && self.fans.fatal.is_none() {
                self.step(false);
            },
            // A second trial would take fans away from their curves: the page offers it only while the BIOS has them all.
            "fanTrial" => if !self.fans.checking() && self.fans.fatal.is_none() && self.fans.list.is_empty() {
                self.step(true);
            },
            "fanTrust" => {
                let fans = m["fans"].as_array().ok_or("нет поля fans")?.iter().map(|f| Ok((text(f, "id")?.to_string(), f["pump"] == true))).collect::<Res<Vec<_>>>()?;
                self.fans.trust(&fans)?;
                if !fans.is_empty() { // the owner chooses anew: old curves may be of another try, the first start chose a profile for no fans
                    self.config.preset = None;
                    self.config.fans = Default::default();
                }
                self.save()?;
                post(restart); // the board is opened at the start only
            }
            "preset" => {
                self.apply_preset(text(m, "id")?)?;
                self.send_init();
                self.tick();
                web::toast(&format!("Профиль: {}", self.preset_name()), false);
            }
            "saveProfile" => self.save_profile(m["name"].as_str().unwrap_or_default(), self.fans.rules())?,
            "saveCheckProfile" => {
                if self.fans.check_min().is_empty() {
                    return Err("сначала проведи проверку кулеров до конца".into());
                }
                let rules = self.checked_rules();
                self.save_profile("Тихий по проверке", rules)?;
            }
            "deleteProfile" => {
                let id = text(m, "id")?;
                let at = self.config.profiles.iter().position(|p| p.id == id).ok_or("нет такого профиля")?;
                let gone = self.config.profiles.remove(at);
                if self.config.preset.as_deref() == Some(id) {
                    self.config.preset = None; // the fans keep running as they are
                }
                self.save_and_show()?;
                web::toast(&format!("Удалён профиль: {}", gone.name), false);
            }
            "fan" => {
                self.fans.change(text(m, "id")?, text(m, "mode")? == "curve", m["curve"].as_str().unwrap_or_default())?;
                self.config.preset = None;
                self.save()?;
                self.tick();
            }
            "layoutStore" => self.store_layout(m)?,
            "layoutPreview" => self.preview_layout(m)?,
            "layoutApply" => self.apply_design(m)?,
            "currentFrame" => if self.config.design.as_ref().is_some_and(|d| d.enabled) && let Some(shot) = self.player.shot() {
                web::send(json!({ "type": "currentFrame", "image": base64(&shot.jpeg), "upsideDown": shot.upside_down, "weather": self.player.data().weather }));
            },
            "lcdPlay" => {
                let item = self.config.lcd_items[self.find(m)?].clone();
                self.choose_media(Some(&item.id));
                self.save_and_show()?;
                web::toast(&format!("На экране: {}", item.name), false);
            }
            "lcdBounce" | "lcdSpeed" => {
                let at = self.find(m)?;
                let item = &mut self.config.lcd_items[at];
                if kind == "lcdBounce" {
                    item.bounce = flag(m, "on")?;
                } else {
                    item.speed = m["speed"].as_f64().filter(|speed| (0.25..=4.0).contains(speed)).ok_or("скорость: от 0.25× до 4×")?;
                }
                let item = item.clone();
                if self.player.current().as_ref() == Some(&item.id) {
                    self.show_media(Some(&item.id));
                }
                self.save_and_show()?;
                if kind == "lcdBounce" {
                    web::toast(if item.bounce { "Туда-обратно: 0 → 100 → 0" } else { "По кругу: 0 → 100, 0 → 100" }, false);
                }
            }
            "lcdOff" => {
                self.choose_media(None);
                self.save_and_show()?;
                web::toast("Экран: логотип водянки", false);
            }
            "lcdDelete" => {
                let at = self.find(m)?;
                let id = self.config.lcd_items[at].id.clone();
                if self.config.layouts.values().any(|layout| layout.home.background == id) {
                    return Err("Фон используется в сохранённом оформлении.".into());
                }
                if let Some(design) = self.config.design.as_mut().filter(|d| d.home.background == id) {
                    if design.enabled {
                        return Err("Сначала смените фон в конструкторе.".into());
                    }
                    design.home.background = "0".into();
                }
                if self.player.current().as_ref() == Some(&id) {
                    self.player.play(None, false, 1.0, None);
                }
                let gone = self.config.lcd_items.remove(at);
                for kind in ["zt", "png"] {
                    match fs::remove_file(media().join(format!("{id}.{kind}"))) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                        _ => {}
                    }
                }
                self.save_and_show()?;
                web::toast(&format!("Удалено: {}", gone.name), false);
            }
            "lcdRotate" => {
                let degrees = int(m, "deg")?;
                if ![0, 90, 180, 270].contains(&degrees) {
                    return Err("поворот: 0, 90, 180 или 270".into());
                }
                self.config.lcd_rotation = degrees;
                self.player.set_rotation(degrees);
                self.save_and_show()?;
                web::toast(&format!("Поворот экрана: {degrees}°"), false);
            }
            // A new photo / GIF / video: the page decodes it to JPEG frames at the screen size and sends them here one by one.
            "lcdBegin" => self.upload.clear(),
            "lcdTaken" => { let _ = fs::remove_file(super::wallpaper::screen_film()); } // the page has read the film
            "lcdFrame" => {
                let jpeg = unbase64(text(m, "jpeg")?)?;
                if !(4..=450_000).contains(&jpeg.len()) || !jpeg.starts_with(&[0xFF, 0xD8]) {
                    return Err("кадр не JPEG или больше 450 КБ".into());
                }
                if self.upload.len() >= 3000 {
                    return Err("больше 3000 кадров — возьми ролик покороче".into());
                }
                self.upload.push((jpeg, int(m, "delay")?.clamp(10, 10_000)));
            }
            "lcdEnd" => {
                if self.upload.is_empty() {
                    return Err("нет кадров".into());
                }
                let name = m["name"].as_str().unwrap_or_default().trim();
                let id = new_id('m');
                let thumb = unbase64(text(m, "thumb")?)?;
                screen::write_zt(&media().join(format!("{id}.zt")), &self.upload)?;
                fs::write(media().join(format!("{id}.png")), thumb).map_err(|e| e.to_string())?;
                self.upload.clear();
                let name = if (1..=60).contains(&name.encode_utf16().count()) { name } else { "Без названия" };
                self.config.lcd_items.push(LcdItem { id: id.clone(), name: name.into(), bounce: false, speed: 1.0 });
                self.choose_media(Some(&id));
                self.save_and_show()?;
                web::toast("Добавлено и включено на экране", false);
            }
            "darkLock" => {
                self.config.dark_when_locked = flag(m, "on")?;
                self.darkness()?;
                self.save_and_show()?;
                web::toast(if self.config.dark_when_locked { "Подсветка и экран будут гаснуть при блокировке и сне" } else { "При блокировке подсветка больше не гаснет" }, false);
            }
            "alerts" => {
                self.config.alerts = flag(m, "on")?;
                self.save_and_show()?;
                if self.config.alerts { // the real thing: Windows may have the notifications of Pulse silenced
                    alarm("Предупреждения включены", "Так Pulse сообщит о неполадке железа.");
                } else {
                    web::toast("Предупреждения о железе выключены", false);
                }
            }
            "search" => {
                let (on, before, key) = (flag(m, "on")?, self.config.search_key, searchbar::sane(int(m, "key")? as u32));
                thread::spawn(move || {
                    searchbar::set(on, key);
                    let taken = searchbar::taken();
                    if taken && key != before {
                        searchbar::set(on, before); // the one that worked stays
                    }
                    finish(Ok(()), move |a| {
                        a.config.search = on;
                        if !taken {
                            a.config.search_key = key;
                        }
                        a.save_and_show()?;
                        match taken {
                            true => web::toast("Это сочетание занято другой программой", true),
                            false if key != before => web::toast("Сочетание для поиска изменено", false),
                            false => web::toast(if on { "Поиск включён" } else { "Поиск выключен" }, false),
                        }
                        Ok(())
                    });
                });
            }
            "autostart" => {
                let on = flag(m, "on")?;
                thread::spawn(move || finish(set_autostart(on), move |a| {
                    a.config.autostart = on;
                    a.save_and_show()?;
                    web::toast(if on { "Запуск вместе с Windows включён" } else { "Автозапуск выключен" }, false);
                    Ok(())
                }));
            }
            "backup" => { thread::spawn(backup); }
            "restore" => { thread::spawn(restore); }
            "overlay" => {
                self.config.overlay = serde_json::from_value::<overlay::Settings>(m["settings"].clone()).map_err(|e| e.to_string())?.sane();
                self.save()?;
                overlay::set(&self.config.overlay);
            }
            _ => return tools::on_message(self, kind, m),
        }
        Ok(())
    }

    /// Quiet curve, but each fan never below the lowest % it turned at in the check (+5 % to start reliably).
    /// Empty headers stay on BIOS; the pump keeps its own setting.
    fn checked_rules(&self) -> Vec<FanRule> {
        const QUIET: &str = "40:25 60:35 75:60 85:100";
        let own = self.fans.rules();
        self.fans.list.iter().filter_map(|fan| {
            if fan.pump {
                return own.iter().find(|rule| rule.control == fan.id).cloned();
            }
            let least = self.fans.check_min().iter().find(|(id, _)| *id == fan.id)?.1?;
            Some(FanRule { control: fan.id.clone(), sensor: fan.sensor.clone(), curve: floor_curve(QUIET, (least + 5) as f32).ok()? })
        }).collect()
    }

    /// The settings of a copy, applied now.
    fn restore(&mut self, config: &str, files: &[(String, Vec<u8>)]) -> Res<()> {
        let config = Config::parse(config)?; // nothing is changed by a bad copy
        for (name, data) in files {
            fs::write(media().join(name), data).map_err(|e| e.to_string())?;
        }
        config.write(&folder().join("config.json"))?;
        self.stop_design();
        let shown = self.load_config();
        if self.lcd_dark { self.before_dark = shown } else { self.show_media(shown.as_deref()) }
        self.darkness()?;
        self.sync_design();
        if !self.rgb_dark {
            self.restore_look()?;
        }
        self.save_and_show()?;
        self.tick();
        Ok(())
    }
}

pub fn on_message(json: &str) {
    guard(|| {
        let m: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let kind = text(&m, "type")?;
        app(|a| a.on_message(kind, &m)).unwrap_or(Ok(()))
    });
}

/// On another thread: what is done with the app after a success; an error of either is shown.
pub fn finish<T: Send + 'static>(result: Res<T>, work: impl FnOnce(&mut App) -> Res<()> + Send + 'static) {
    ask(move || guard(|| { result?; app(work).unwrap_or(Ok(())) }));
}

/// One change at a time: the refresh at the start must not overtake what the user has just chosen.
fn set_autostart(on: bool) -> Res<()> {
    static TASK: Mutex<()> = Mutex::new(());
    let _one = window::lock(&TASK);
    core("autostartSet", json!({ "on": on, "exe": exe(), "user": user() })).map(drop)
}

/// Settings + screen library into one zip, e.g. before reinstalling Windows.
fn backup() {
    let work = || -> Res<Option<String>> {
        let day = date(Moment::now().local);
        let name = format!("Pulse {}-{:02}-{:02}.zip", day.year, day.month, day.day);
        let picked = ask(|| window::pick(window::Pick::Save(w!("Копия Pulse (*.zip)"), w!("*.zip"), name))).unwrap_or(Ok(None))?;
        let Some(archive) = picked else { return Ok(None) };
        let items = with(|a| a.save().map(|()| a.config.lcd_items.clone())).unwrap_or(Ok(vec![]))?;
        let mut files = vec![("config.json".to_string(), folder().join("config.json"))];
        files.extend(items.iter().flat_map(|item| ["zt", "png"].map(|kind| format!("{}.{kind}", item.id))).map(|name| (format!("lcd/{name}"), media().join(name)))
            .filter(|(_, file)| file.is_file()));
        let archive = Path::new(&archive);
        settings::pack(archive, &files)?;
        let size = fs::metadata(archive).map_err(|e| e.to_string())?.len() / 1024;
        Ok(Some(format!("Копия сохранена: {} · {} МБ", archive.file_name().unwrap_or_default().to_string_lossy(), decimal(size as f64 / 1024.0, 0, 1))))
    };
    let (text, error) = match attempt(work) {
        Ok(None) => return,
        Ok(Some(text)) => (text, false),
        Err(e) => (format!("Не удалось сохранить копию: {e}"), true),
    };
    post(move || web::toast(&text, error));
}

/// Replaces the settings with a backup and applies them now; screen files from it are added to the library.
fn restore() {
    let work = || -> Res<Option<String>> {
        let pick = || window::pick(window::Pick::Open(PCWSTR::null(), w!("Копия Pulse или RgbFanControl (*.zip)"), w!("*.zip")));
        let Some(archive) = ask(pick).unwrap_or(Ok(None))? else { return Ok(None) };
        let archive = PathBuf::from(archive);
        let (config, files) = settings::unpack(&archive)?;
        let (admin, autostart) = with(move |a| a.restore(&config, &files).map(|()| (a.admin, a.config.autostart))).ok_or("окно закрыто")??;
        if admin {
            set_autostart(autostart)?;
        }
        Ok(Some(format!("Настройки восстановлены из {}", archive.file_name().unwrap_or_default().to_string_lossy())))
    };
    let (text, error) = match attempt(work) {
        Ok(None) => return,
        Ok(Some(text)) => (text, false),
        Err(e) => (format!("Не удалось восстановить: {e}"), true),
    };
    post(move || web::toast(&text, error));
}

/// Starts a new copy that waits for this one to end.
pub fn restart() {
    let work = || -> Res<()> {
        app(App::save).unwrap_or(Ok(()))?;
        let mut child = std::process::Command::new(exe());
        child.current_dir(folder()).args(["--after-exit", &std::process::id().to_string()]);
        if !visible() {
            child.arg("--tray");
        }
        child.spawn().map(drop).map_err(|e| e.to_string())
    };
    match attempt(work) {
        Ok(()) => window::close(),
        Err(e) => tray(NIM_MODIFY, Some(("Не удалось перезапустить Pulse", &e, NIIF_ERROR))),
    }
}

pub fn tray_preset(id: &str) {
    let applied = attempt(|| app(|a| {
        a.apply_preset(id)?;
        a.send_init();
        a.tick();
        Ok(format!("Профиль: {}", a.preset_name()))
    }).unwrap_or(Err("нет такого профиля".into())));
    match applied {
        Ok(text) => tray(NIM_MODIFY, Some(("Pulse", &text, NIIF_NONE))),
        Err(e) => tray(NIM_MODIFY, Some(("Pulse", &e, NIIF_ERROR))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the readings over a game need, the fans get their pass as often as without it.
    #[test]
    fn the_fans_keep_their_pace_over_a_game() {
        for (own, game, late) in [(2000, 500, 0), (2000, 500, 15), (2000, 1500, 15), (2000, 5000, 15), (1500, 1000, 9), (1000, 500, 30), (500, 500, 12)] {
            let pace = shared(own, game);
            assert!(pace <= game && pace >= 500, "{own} {game}: {pace}");
            let (mut passed, mut passes) = (0, 0);
            for now in (1..=1200).map(|i| i * (pace + late)) {
                if !early(now - passed, own, pace) {
                    assert!((now - passed - own).abs() <= pace / 2 + late, "{own} {game} {late}: {}", now - passed);
                    (passed, passes) = (now, passes + 1);
                }
            }
            assert!((passes * own - passed).abs() <= passed / 10, "{own} {game} {late}: {passes}");
        }
    }

    #[test]
    fn colours() {
        let cold = temperature_colour(30.0, 40, 85);
        assert!(cold.2 == 255 && cold.0 < 100 && temperature_colour(95.0, 40, 85) == (255, 0, 0));
        assert_eq!(colour("#ff1000"), Ok((255, 16, 0)));
        assert!(colour("red").is_err() && colour("#ff10").is_err());
        assert_eq!((led(0), led(255), led(128)), (0, 255, 56));
    }

    #[test]
    fn values_for_the_page() {
        assert_eq!(number(Some(36.6)).to_string(), "36.6");
        assert_eq!(number(Some(f32::NAN)), Value::Null);
        let m = json!({ "a": 1, "b": 1.5, "c": 5_000_000_000i64 });
        assert!(int(&m, "a") == Ok(1) && int(&m, "b").is_err() && int(&m, "c").is_err() && flag(&m, "a").is_err() && text(&m, "none").is_err());
    }
}
