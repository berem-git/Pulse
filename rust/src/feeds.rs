//! Weather and music for the AIO screen.
use crate::gdi::gdi_start;
use crate::number::decimal;
use crate::removal::same;
use crate::shared::{Moment, PanelData, Sky, clock, date};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};
use windows::Foundation::{AsyncOperationCompletedHandler, IAsyncOperation, TypedEventHandler};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Playback,
};
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler};
use windows::Storage::Streams::IRandomAccessStreamReference;
use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromScan0, GdipDeleteGraphics, GdipDisposeImage, GdipDrawImageRectI, GdipGetImageGraphicsContext, GdipGraphicsClear,
    GdipImageForceValidation, GdipLoadImageFromStream, GdipSaveImageToStream, GpGraphics, GpImage, Status,
};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::System::Com::{CoIncrementMTAUsage, IStream, STREAM_SEEK_END, STREAM_SEEK_SET};
use windows::Win32::System::Time::SystemTimeToFileTime;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{Error, GUID, HSTRING, PCWSTR, RuntimeType, w};

/// Changes the data of the screen. Called on the feed's own thread. Must neither drop the feed nor wait for the thread that does.
pub type Update = Box<dyn Fn(&mut dyn FnMut(&mut PanelData)) + Send + Sync>;
/// Gets the text of a failure that ended the feed. The same rule.
pub type Failed = Box<dyn Fn(String) + Send + Sync>;

/// A running feed. Dropping it stops the thread without waiting for it; `update` is never called after that.
pub struct Feed(Arc<Line>);

impl Drop for Feed {
    fn drop(&mut self) {
        self.0.lock().stopped = true;
        self.0.signal.notify_all();
    }
}

#[derive(Default)]
struct State { stopped: bool, changed: bool }

/// Between the owner of the feed, its thread and the events of Windows.
struct Line { state: Mutex<State>, signal: Condvar, update: Update, failed: Failed }

impl Line {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wake(&self) {
        self.lock().changed = true;
        self.signal.notify_all();
    }

    fn stopped(&self) -> bool {
        self.lock().stopped
    }

    /// Until the next event, but not longer than `time`.
    fn wait(&self, time: Duration) {
        let (mut state, _) = self.signal.wait_timeout_while(self.lock(), time, |s| !s.stopped && !s.changed).unwrap_or_else(|e| e.into_inner());
        state.changed = false;
    }

    // Under the lock, so nothing comes after the feed is dropped.
    fn send(&self, change: &mut dyn FnMut(&mut PanelData)) {
        let state = self.lock();
        if !state.stopped {
            (self.update)(change);
        }
    }

    /// The result of `work`, an error once the feed is dropped.
    fn finish<T: RuntimeType + 'static>(self: &Arc<Self>, work: IAsyncOperation<T>) -> windows::core::Result<T> {
        let done = Arc::new(AtomicBool::new(false));
        let (line, ready) = (self.clone(), done.clone());
        work.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            let _state = line.lock();
            ready.store(true, Ordering::Relaxed);
            line.signal.notify_all();
            Ok(())
        }))?;
        drop(self.signal.wait_while(self.lock(), |s| !s.stopped && !done.load(Ordering::Relaxed)).unwrap_or_else(|e| e.into_inner()));
        if !done.load(Ordering::Relaxed) {
            work.Cancel()?;
        }
        work.GetResults()
    }
}

/// Removes an event handler when it goes.
struct Later<F: Fn()>(F);

impl<F: Fn()> Drop for Later<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

fn start(update: Update, failed: Failed, work: impl FnOnce(&Arc<Line>) -> windows::core::Result<()> + Send + 'static) -> Feed {
    static APARTMENT: Once = Once::new();
    // Keeps the multithreaded apartment for all feeds: they come and go.
    APARTMENT.call_once(|| _ = unsafe { CoIncrementMTAUsage() });
    let line = Arc::new(Line { state: Default::default(), signal: Condvar::new(), update, failed });
    let feed = Feed(line.clone());
    std::thread::spawn(move || {
        let text = match catch_unwind(AssertUnwindSafe(|| work(&line))) {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.message(),
            Err(_) => "внутренняя ошибка".into(),
        };
        let state = line.lock();
        if !state.stopped {
            (line.failed)(text);
        }
    });
    feed
}

const MINUTE: i64 = 60_000;
const REFRESH: i64 = 30 * MINUTE;
const RETRY_SECONDS: [i64; 5] = [5, 15, 60, 180, 300];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Reading {
    city: String,
    latitude: f64,
    longitude: f64,
    #[serde(serialize_with = "write_time", deserialize_with = "read_time")]
    time: i64,
    sky: Sky,
}

impl Reading {
    fn label(&self) -> String {
        let temperature = self.sky.temperature;
        let sign = if temperature.is_sign_negative() { "-" } else { "" }; // .NET shows -0.4 as -0
        format!("{sign}{}° · {}|{}", decimal(temperature.abs(), 0, 0), self.sky.condition, self.city)
    }
}

/// "2026-12-23T09:02:03+00:00"
fn write_time<S: Serializer>(ms: &i64, to: S) -> Result<S::Ok, S::Error> {
    let day = date(*ms);
    to.collect_str(&format_args!("{:04}-{:02}-{:02}T{}:{:02}+00:00", day.year, day.month, day.day, clock(*ms), ms / 1000 % 60))
}

/// .NET adds up to seven decimals.
fn read_time<'de, D: Deserializer<'de>>(from: D) -> Result<i64, D::Error> {
    let text = String::deserialize(from)?;
    parse_time(&text).ok_or_else(|| serde::de::Error::custom("time"))
}

fn parse_time(text: &str) -> Option<i64> {
    let parts: Vec<u16> = text.get(..19)?.split(['-', 'T', ':']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [year, month, day, hour, minute, second] = parts[..] else { return None };
    if !text.ends_with("+00:00") && !text.ends_with('Z') {
        return None;
    }
    let time = SYSTEMTIME { wYear: year, wMonth: month, wDay: day, wHour: hour, wMinute: minute, wSecond: second, ..Default::default() };
    let mut file = FILETIME::default();
    unsafe { SystemTimeToFileTime(&time, &mut file) }.ok()?;
    Some(((file.dwHighDateTime as i64) << 32 | file.dwLowDateTime as i64) / 10_000 - 11_644_473_600_000)
}

fn load(path: &Path, city: &str, now: i64) -> Option<Reading> {
    if std::fs::metadata(path).ok()?.len() > 4096 {
        return None;
    }
    let saved: Reading = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (same(city, &saved.city) && saved.time <= now && saved.latitude.abs() <= 90. && saved.longitude.abs() <= 180.
        && (saved.sky.offset as i64).abs() <= 50_400).then_some(saved)
}

fn save(path: &Path, reading: &Reading) -> Option<()> {
    std::fs::create_dir_all(path.parent()?).ok()?;
    let draft = path.with_added_extension("tmp");
    std::fs::write(&draft, serde_json::to_vec(reading).ok()?).ok()?;
    std::fs::rename(draft, path).ok()
}

/// The JSON, or the HTTP status (0: no answer at all).
type Answer = Result<Value, u32>;

/// What the weather needs from outside. The tests have their own.
trait World {
    fn now(&self) -> i64;
    fn online(&self) -> bool;
    fn get(&self, url: &str) -> Answer;
    /// Until the network changes, but not longer than `time`.
    fn wait(&self, time: Duration);
    fn stopped(&self) -> bool;
    fn publish(&self, text: String, sky: Option<Sky>);
}

impl World for Line {
    fn now(&self) -> i64 {
        Moment::now().utc
    }

    fn online(&self) -> bool {
        NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.GetNetworkConnectivityLevel()) == Ok(NetworkConnectivityLevel::InternetAccess)
    }

    fn get(&self, url: &str) -> Answer {
        serde_json::from_slice(&download(url, || Line::stopped(self))?).map_err(|_| 0)
    }

    fn wait(&self, time: Duration) {
        Line::wait(self, time);
    }

    fn stopped(&self) -> bool {
        Line::stopped(self)
    }

    fn publish(&self, text: String, sky: Option<Sky>) {
        self.send(&mut |data| (data.weather, data.sky) = (Some(text.clone()), sky.clone()));
    }
}

/// `cache`: the path of weather.json.
pub fn weather(city: &str, cache: std::path::PathBuf, update: Update, failed: Failed) -> Feed {
    let city = city.trim().to_string();
    start(update, failed, move |line| {
        let wake = line.clone();
        let token = NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
            wake.wake();
            Ok(())
        }))?;
        let _handler = Later(|| _ = NetworkInformation::RemoveNetworkStatusChanged(token));
        watch(&city, &cache, &**line);
        Ok(())
    })
}

fn watch(city: &str, cache: &Path, world: &impl World) {
    let mut last = load(cache, city, world.now());
    let mut place = last.as_ref().map(|r| (r.latitude, r.longitude));
    let show_cached = |last: &Option<Reading>, fallback: &str| match last {
        Some(r) if world.now() - r.time < 120 * MINUTE => {
            world.publish(format!("{} · {}", r.label(), clock(Moment::at(r.time).local)), Some(r.sky.clone()));
        }
        _ => world.publish(format!("—|{fallback}"), None),
    };
    let mut due = 0;
    match &last {
        Some(r) if r.time + REFRESH > world.now() => {
            world.publish(r.label(), Some(r.sky.clone()));
            due = r.time + REFRESH;
        }
        Some(_) => show_cached(&last, "Загрузка…"),
        None => {}
    }
    let mut failures = 0;
    while !world.stopped() {
        if !world.online() {
            failures = 0;
            due = 0;
            show_cached(&last, "Нет сети");
            // Windows can report the same offline state more than once.
            // Keep the cached frame until an event actually restores internet access.
            loop {
                world.wait(Duration::MAX);
                if world.stopped() || world.online() {
                    break;
                }
            }
            continue;
        }
        let remaining = due - world.now();
        if (1..=REFRESH).contains(&remaining) { // further off: the clock of the PC was wrong and has been set back
            world.wait(Duration::from_millis(remaining as u64));
            continue;
        }
        let result = match place {
            None => {
                let url = format!("https://geocoding-api.open-meteo.com/v1/search?count=1&language=ru&name={}", escape(city));
                world.get(&url).and_then(|answer| find_place(&answer).ok_or(0)).map(|found| {
                    place = found; // the next turn asks for its weather
                    if found.is_none() {
                        world.publish("—|Город не найден".into(), None);
                        due = world.now() + REFRESH;
                    }
                })
            }
            Some((latitude, longitude)) => {
                let url = format!("https://api.open-meteo.com/v1/forecast?timezone=auto&current=temperature_2m,weather_code\
                    &daily=sunrise,sunset&forecast_days=1&latitude={latitude}&longitude={longitude}");
                world.get(&url).and_then(|answer| sky(&answer).ok_or(0)).map(|sky| {
                    let reading = Reading { city: city.into(), latitude, longitude, time: world.now(), sky };
                    if !world.stopped() {
                        save(cache, &reading);
                    }
                    world.publish(reading.label(), Some(reading.sky.clone()));
                    due = reading.time + REFRESH;
                    last = Some(reading);
                    failures = 0;
                })
            }
        };
        if let Err(status) = result {
            show_cached(&last, "Повтор запроса…");
            due = world.now() + if status == 429 {
                5 * MINUTE
            } else {
                failures += 1;
                RETRY_SECONDS[(failures - 1).min(RETRY_SECONDS.len() - 1)] * 1000
            };
        }
    }
}

/// None: a broken answer. Some(None): there is no such city.
fn find_place(answer: &Value) -> Option<Option<(f64, f64)>> {
    let Some(places) = answer.as_object()?.get("results") else { return Some(None) };
    let Some(first) = places.as_array()?.first() else { return Some(None) };
    Some(Some((first["latitude"].as_f64()?, first["longitude"].as_f64()?)))
}

fn sky(answer: &Value) -> Option<Sky> {
    let whole = |value: &Value| i32::try_from(value.as_i64()?).ok();
    let current = &answer["current"];
    let condition = match whole(&current["weather_code"])? {
        0 => "Ясно",
        ..=3 => "Облачно",
        ..=48 => "Туман",
        95.. => "Гроза",
        71..=77 | 85 | 86 => "Снег",
        _ => "Дождь",
    };
    Some(Sky {
        condition: condition.into(),
        temperature: current["temperature_2m"].as_f64()?,
        offset: whole(&answer["utc_offset_seconds"])?,
        sunrise: sun_minute(answer, "sunrise").unwrap_or(0),
        sunset: sun_minute(answer, "sunset").unwrap_or(0),
    })
}

/// "2026-12-23T08:18" in the city's time; none when the service has none (polar day or night).
fn sun_minute(answer: &Value, name: &str) -> Option<i32> {
    let (hour, minute) = answer["daily"][name][0].as_str()?.split_once('T')?.1.get(..5)?.split_once(':')?;
    Some(hour.parse::<i32>().ok()? * 60 + minute.parse::<i32>().ok()?).filter(|m| (0..1440).contains(m))
}

pub(crate) fn escape(text: &str) -> String {
    text.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        _ => format!("%{b:02X}"),
    }).collect()
}

struct Internet(*mut c_void);

impl Internet {
    fn new(handle: *mut c_void) -> windows::core::Result<Self> {
        if handle.is_null() { Err(Error::from_win32()) } else { Ok(Self(handle)) }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub(crate) fn download(url: &str, stopped: impl Fn() -> bool) -> Result<Vec<u8>, u32> {
    const TIMEOUT: Duration = Duration::from_secs(10);
    const LIMIT: usize = 1 << 20;
    let (start, mut body) = (Instant::now(), vec![]);
    get(url, "", TIMEOUT, |part, _| {
        body.extend_from_slice(part);
        body.len() <= LIMIT && start.elapsed() <= TIMEOUT && !stopped()
    })?;
    Ok(body)
}

/// The server of Thermalright has no https: the only one that is asked without it.
pub(crate) const PLAIN: &str = "http://www.czhorde.cc/";

/// GET over https. `take` gets every part of the answer with the length the server has named (0: none) and ends it with false.
/// The error is the status of the server, 0 for any other.
pub(crate) fn get(url: &str, referrer: &str, timeout: Duration, mut take: impl FnMut(&[u8], u64) -> bool) -> Result<(), u32> {
    let secure = !url.starts_with(PLAIN);
    let (host, path) = url.strip_prefix(if secure { "https://" } else { "http://" }).and_then(|rest| rest.split_at_checked(rest.find('/')?)).ok_or(0u32)?;
    let mut request = || unsafe {
        let session = Internet::new(WinHttpOpen(w!("Pulse"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        let ms = timeout.as_millis() as i32;
        WinHttpSetTimeouts(session.0, ms, ms, ms, ms)?;
        let connection = Internet::new(WinHttpConnect(session.0, &HSTRING::from(host), if secure { INTERNET_DEFAULT_HTTPS_PORT } else { INTERNET_DEFAULT_HTTP_PORT }, 0))?;
        let request = Internet::new(WinHttpOpenRequest(connection.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), &HSTRING::from(referrer),
            std::ptr::null(), if secure { WINHTTP_FLAG_SECURE } else { Default::default() }))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, 4);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(),
            Some(&mut status as *mut _ as _), &mut size, std::ptr::null_mut())?;
        let mut digits = [0u16; 32];
        let mut size = size_of_val(&digits) as u32;
        let named = WinHttpQueryHeaders(request.0, WINHTTP_QUERY_CONTENT_LENGTH, PCWSTR::null(), Some(digits.as_mut_ptr() as _), &mut size, std::ptr::null_mut());
        let length = named.ok().and_then(|_| String::from_utf16_lossy(&digits[..size as usize / 2]).parse::<u64>().ok()).unwrap_or(0);
        let (mut part, mut total) = (vec![0u8; 65536], 0);
        while (200..300).contains(&status) {
            let mut read = 0;
            WinHttpReadData(request.0, part.as_mut_ptr() as _, part.len() as u32, &mut read)?;
            if read == 0 {
                return Ok(if length == 0 || total == length { Ok(()) } else { Err(0) }); // the line broke in the middle
            }
            total += read as u64;
            if !take(&part[..read as usize], length) {
                return Ok(Err(0));
            }
        }
        Ok(Err(status))
    };
    request().unwrap_or_else(|_: Error| Err(0))
}

pub fn music(update: Update, failed: Failed) -> Feed {
    start(update, failed, listen)
}

fn listen(line: &Arc<Line>) -> windows::core::Result<()> {
    let manager = line.finish(Manager::RequestAsync()?)?;
    let wake = line.clone();
    let token = manager.CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
        wake.wake();
        Ok(())
    }))?;
    let _handler = Later(|| _ = manager.RemoveCurrentSessionChanged(token));
    let mut current = None;
    let mut cover = Cover::default();
    line.wake();
    loop {
        line.wait(Duration::MAX);
        std::thread::sleep(Duration::from_millis(180)); // the events come in groups
        if line.stopped() {
            return Ok(());
        }
        let next = match manager.GetCurrentSession() {
            Ok(session) => Some(session),
            Err(e) if e.code().is_ok() => None, // null
            Err(e) => return Err(e),
        };
        if next.as_ref() != current.as_ref().map(|(session, _)| session) {
            drop(current.take());
            if let Some(session) = next {
                let handlers = attach(line, &session)?;
                current = Some((session, handlers));
            }
        }
        // Nothing plays, or the player went away in the middle: no music on the screen.
        let music = current.as_ref().and_then(|(session, _)| playing(line, session, &mut cover).ok()).unwrap_or_default();
        line.send(&mut |data| *data = PanelData { weather: data.weather.take(), sky: data.sky.take(), ..music.clone() });
    }
}

fn attach(line: &Arc<Line>, session: &Session) -> windows::core::Result<Later<impl Fn() + use<>>> {
    let [media, playback, timeline] = [(); 3].map(|_| line.clone());
    let media = session.MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| { media.wake(); Ok(()) }))?;
    let playback = session.PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| { playback.wake(); Ok(()) }))?;
    let timeline = session.TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| { timeline.wake(); Ok(()) }))?;
    let session = session.clone();
    Ok(Later(move || {
        _ = session.RemoveMediaPropertiesChanged(media);
        _ = session.RemovePlaybackInfoChanged(playback);
        _ = session.RemoveTimelinePropertiesChanged(timeline);
    }))
}

/// The picture of the track `id`.
#[derive(Default)]
struct Cover { id: String, art: Option<Arc<Vec<u8>>> }

/// Only the music part of the data; empty when nothing plays.
fn playing(line: &Arc<Line>, session: &Session, cover: &mut Cover) -> windows::core::Result<PanelData> {
    if session.GetPlaybackInfo()?.PlaybackStatus()? != Playback::Playing {
        return Ok(PanelData::default());
    }
    let about = line.finish(session.TryGetMediaPropertiesAsync()?)?;
    let (title, artist) = (about.Title()?.to_string(), about.Artist()?.to_string());
    if title.trim().is_empty() {
        return Ok(PanelData::default());
    }
    let id = format!("{title}|{artist}");
    if cover.id != id || cover.art.is_none() {
        // The picture can come later than the title.
        *cover = Cover { id, art: about.Thumbnail().ok().and_then(|picture| small(line, &picture)).map(Arc::new) };
    }
    let times = session.GetTimelineProperties()?;
    let first = times.StartTime()?.Duration;
    let mut position = (times.Position()?.Duration - first) / 10_000;
    let updated = times.LastUpdatedTime()?.UniversalTime / 10_000 - 11_644_473_600_000;
    if date(updated).year > 2000 {
        position += Moment::now().utc - updated;
    }
    Ok(PanelData {
        track: Some(title),
        artist: Some(artist),
        art: cover.art.clone(),
        position,
        duration: (times.EndTime()?.Duration - first) / 10_000,
        playing_since: crate::shared::ticks(),
        ..Default::default()
    })
}

/// The cover as a JPEG of 96×96.
fn small(line: &Arc<Line>, picture: &IRandomAccessStreamReference) -> Option<Vec<u8>> {
    let data = line.finish(picture.OpenReadAsync().ok()?).ok()?;
    if !(1..=8_000_000).contains(&data.Size().ok()?) {
        return None;
    }
    shrink(&unsafe { CreateStreamOverRandomAccessStream(&data) }.ok()?)
}

struct Picture(*mut GpImage);

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.0) };
    }
}

struct Canvas(*mut GpGraphics);

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.0) };
    }
}

fn shrink(from: &IStream) -> Option<Vec<u8>> {
    const SIDE: i32 = 96;
    const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x26200A;
    const JPEG: GUID = GUID::from_u128(0x557CF401_1A04_11D3_9A73_0000F81EF32E);
    gdi_start();
    let ok = |status: Status| (status == Status(0)).then_some(());
    unsafe {
        let mut source = std::ptr::null_mut();
        ok(GdipLoadImageFromStream(from, &mut source))?;
        let source = Picture(source);
        ok(GdipImageForceValidation(source.0))?;
        let mut cover = std::ptr::null_mut();
        ok(GdipCreateBitmapFromScan0(SIDE, SIDE, 0, PIXEL_FORMAT_32BPP_ARGB, None, &mut cover))?;
        let cover = Picture(cover as _);
        let mut canvas = std::ptr::null_mut();
        ok(GdipGetImageGraphicsContext(cover.0, &mut canvas))?;
        let canvas = Canvas(canvas);
        ok(GdipGraphicsClear(canvas.0, 0))?;
        ok(GdipDrawImageRectI(canvas.0, source.0, 0, 0, SIDE, SIDE))?;
        drop(canvas);
        let to = SHCreateMemStream(None)?;
        ok(GdipSaveImageToStream(cover.0, &to, &JPEG, std::ptr::null()))?;
        let mut length = 0;
        to.Seek(0, STREAM_SEEK_END, Some(&mut length)).ok()?;
        to.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut data = vec![0; length as usize];
        to.Read(data.as_mut_ptr() as _, data.len() as u32, None).ok().ok()?;
        Some(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use windows::Storage::Streams::{InMemoryRandomAccessStream, RandomAccessStreamReference};
    use windows::core::Interface;

    const NOON: i64 = 1_798_027_200_000; // 2026-12-23 12:00:00 UTC
    const PLACE: &str = r#"{"results":[{"latitude":42.87,"longitude":74.59}]}"#;
    const FORECAST: &str = r#"{"current":{"temperature_2m":-4,"weather_code":3},"daily":{"sunrise":["2026-12-23T08:18"],"sunset":["2026-12-23T17:01"]},"utc_offset_seconds":21600}"#;

    /// A clock that jumps to the next event. `network`: when it goes on and off; `answers`: the first ones, then PLACE and FORECAST.
    struct Fake {
        now: Cell<i64>,
        end: i64,
        online: Cell<bool>,
        network: RefCell<Vec<(i64, bool)>>,
        answers: RefCell<Vec<Answer>>,
        log: RefCell<Vec<String>>, // seconds from the start, then the request or the text
    }

    impl Fake {
        fn run(cache: &Path, minutes: i64, online: bool, network: &[(i64, bool)], answers: Vec<Answer>) -> Vec<String> {
            Self::run_at(NOON, cache, minutes, online, network, answers)
        }

        fn run_at(start: i64, cache: &Path, minutes: i64, online: bool, network: &[(i64, bool)], answers: Vec<Answer>) -> Vec<String> {
            let network = network.iter().map(|(s, on)| (start + s * 1000, *on)).collect();
            let world = Fake { now: start.into(), end: start + minutes * MINUTE, online: online.into(), network: RefCell::new(network), answers: answers.into(), log: vec![].into() };
            watch("Бишкек", cache, &world);
            world.log.into_inner().into_iter().map(|line| {
                let (ms, text) = line.split_once(' ').unwrap();
                format!("{} {text}", (ms.parse::<i64>().unwrap() - start) / 1000)
            }).collect()
        }
    }

    impl World for Fake {
        fn now(&self) -> i64 { self.now.get() }
        fn online(&self) -> bool { self.online.get() }
        fn stopped(&self) -> bool { self.now.get() >= self.end }
        fn get(&self, url: &str) -> Answer {
            let place = url.starts_with("https://geocoding-api.open-meteo.com/v1/search?count=1&language=ru&name=%D0%91%D0%B8%D1%88%D0%BA%D0%B5%D0%BA");
            assert!(place || url == "https://api.open-meteo.com/v1/forecast?timezone=auto&current=temperature_2m,weather_code&daily=sunrise,sunset&forecast_days=1&latitude=42.87&longitude=74.59", "{url}");
            self.log.borrow_mut().push(format!("{} {}", self.now(), if place { "?place" } else { "?weather" }));
            let mut answers = self.answers.borrow_mut();
            if answers.is_empty() { Ok(serde_json::from_str(if place { PLACE } else { FORECAST }).unwrap()) } else { answers.remove(0) }
        }
        fn wait(&self, time: Duration) {
            let mut until = self.now().saturating_add(i64::try_from(time.as_millis()).unwrap_or(i64::MAX)).min(self.end);
            let mut network = self.network.borrow_mut();
            if network.first().is_some_and(|(at, _)| *at <= until) {
                let (at, online) = network.remove(0);
                until = at.max(self.now());
                self.online.set(online);
            }
            self.now.set(until);
        }
        fn publish(&self, text: String, sky: Option<Sky>) {
            assert_eq!(sky.is_none(), text.starts_with('—'));
            self.log.borrow_mut().push(format!("{} {text}", self.now()));
        }
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("pulse-feeds-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn at(ms: i64) -> String {
        clock(Moment::at(ms).local)
    }

    #[test]
    fn weather_follows_the_network() {
        let folder = folder("network");
        let cache = folder.join("deep").join("weather.json");
        // The self-test of the C# version: no network, then the answer, the cached frame while offline, a fresh request after that.
        let noon = at(NOON + 100_000);
        assert_eq!(Fake::run(&cache, 36, false, &[(50, false), (100, true), (200, false), (210, false), (300, true)], vec![]), [
            "0 —|Нет сети", "100 ?place", "100 ?weather", "100 -4° · Облачно|Бишкек",
            &format!("200 -4° · Облачно|Бишкек · {noon}"), "300 ?weather", "300 -4° · Облачно|Бишкек",
            "2100 ?weather", "2100 -4° · Облачно|Бишкек",
        ]);
        let text = std::fs::read_to_string(&cache).unwrap();
        assert!(text.contains(r#""Sunrise":498,"Sunset":1021"#) && text.contains(r#""Time":"2026-12-23T12:35:00+00:00""#), "{text}");
        assert!(!folder.join("deep").join("weather.json.tmp").exists());

        // The next start: a fresh cache needs no request until its time, an old one is shown with its time or not at all.
        let saved = NOON + 35 * MINUTE;
        assert_eq!(Fake::run_at(saved + 10 * MINUTE, &cache, 15, true, &[], vec![]), ["0 -4° · Облачно|Бишкек"]);
        let failed = || vec![Err(0)];
        let old = at(saved);
        assert_eq!(Fake::run_at(saved + 40 * MINUTE, &cache, 0, true, &[], failed()), [format!("0 -4° · Облачно|Бишкек · {old}")]);
        assert_eq!(Fake::run_at(saved + 121 * MINUTE, &cache, 0, true, &[], failed()), ["0 —|Загрузка…"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn weather_asks_again() {
        let folder = folder("retry");
        let cache = folder.join("weather.json");
        let none = || Ok(serde_json::json!({ "generationtime_ms": 0.5 }));
        assert_eq!(Fake::run(&cache, 31, true, &[], vec![none()]), ["0 ?place", "0 —|Город не найден", "1800 ?place", "1800 ?weather", "1800 -4° · Облачно|Бишкек"]);
        std::fs::remove_file(&cache).unwrap();

        // 5, 15, 60, 180, 300, 300 seconds; 5 minutes after "too many requests"; a broken answer is a failure too.
        let answers = vec![Err(0), Err(500), Ok(Value::Null), Err(0), Err(429), Err(0), Err(0), Err(0)];
        let times: Vec<_> = Fake::run(&cache, 24, true, &[], answers).into_iter().filter(|line| line.ends_with("?place")).collect();
        assert_eq!(times, ["0 ?place", "5 ?place", "20 ?place", "80 ?place", "260 ?place", "560 ?place", "860 ?place", "1160 ?place"]);
        assert_eq!(Fake::run(&cache, 0, true, &[], vec![]), [""; 0]);
        assert_eq!(Fake::run(&cache, 1, true, &[(1, false)], vec![Err(0)])[..3], ["0 ?place", "0 —|Повтор запроса…", "1 —|Нет сети"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn only_a_sound_cache_is_used() {
        let folder = folder("cache");
        let cache = folder.join("weather.json");
        let load = |text: &str, city: &str| {
            std::fs::write(&cache, text).unwrap();
            load(&cache, city, NOON)
        };
        // As the C# version writes it.
        let good = r#"{"City":"\u0411\u0438\u0448\u043A\u0435\u043A","Latitude":42.87,"Longitude":74.59,"Time":"2026-12-23T11:30:15.1234567+00:00","Sky":{"Condition":"\u042F\u0441\u043D\u043E","Temperature":-4.5,"Offset":21600,"Sunrise":498,"Sunset":1021},"Label":"-5\u00B0"}"#;
        let reading = load(good, "БИШКЕК").unwrap();
        assert_eq!((reading.time, reading.label().as_str()), (NOON - 29 * MINUTE - 45_000, "-5° · Ясно|Бишкек"));
        assert_eq!(load(&serde_json::to_string(&reading).unwrap(), "Бишкек"), Some(reading));
        assert!(load(good, "Ош").is_none());
        assert!(load(&good.replace("-4.5", "-0.4"), "Бишкек").unwrap().label().starts_with("-0°"));
        for (from, to) in [("42.87", "95"), ("74.59", "-181"), ("21600", "50401"), ("2026", "2027"), ("+00:00", "+06:00"), ("T11", "T31"), ("\"Sky\"", "\"Ski\"")] {
            assert!(load(&good.replace(from, to), "Бишкек").is_none(), "{from} → {to}");
        }
        assert!(load(&format!("{good}{:5000}", ""), "Бишкек").is_none(), "too long");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_dropped_feed_is_silent() {
        let (sent, received) = mpsc::channel();
        let (go, wait) = mpsc::channel::<()>();
        let (ended, end) = mpsc::channel();
        let texts = sent.clone();
        let feed = start(Box::new(move |change| {
            let mut data = PanelData { track: Some("Track".into()), ..Default::default() };
            change(&mut data);
            sent.send(format!("{:?} {:?}", data.track, data.weather)).unwrap();
        }), Box::new(move |text| texts.send(text).unwrap()), move |line| {
            line.publish("1°".into(), None);
            wait.recv().unwrap();
            line.wait(Duration::MAX);
            line.publish("2°".into(), None);
            ended.send(line.stopped()).unwrap();
            panic!("not reported any more");
        });
        assert_eq!(received.recv().unwrap(), r#"Some("Track") Some("1°")"#);
        let time = Instant::now();
        drop(feed);
        assert!(time.elapsed() < Duration::from_millis(100));
        go.send(()).unwrap();
        assert!(end.recv().unwrap());
        assert!(received.recv().is_err(), "the callbacks are gone with the thread, unused");

        let (sent, received) = mpsc::channel();
        let _feed = start(Box::new(|_| {}), Box::new(move |text| sent.send(text).unwrap()), |_| Err(Error::new(windows::Win32::Foundation::E_FAIL, "нет службы")));
        assert_eq!(received.recv().unwrap(), "нет службы");
    }

    #[test]
    fn a_cover_becomes_small() {
        // A white BMP of 2×2.
        let mut bmp = b"BM\x46\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x02\0\0\0\x02\0\0\0\x01\0\x18\0\0\0\0\0\x10\0\0\0".to_vec();
        bmp.resize(54, 0);
        bmp.resize(70, 255);
        let (sent, received) = mpsc::channel();
        let _feed = start(Box::new(|_| {}), Box::new(|_| {}), move |line| {
            for data in [&bmp[..], b"not a picture", b""] {
                let memory = InMemoryRandomAccessStream::new()?;
                let stream: IStream = unsafe { CreateStreamOverRandomAccessStream(&memory) }?;
                unsafe { stream.Write(data.as_ptr() as _, data.len() as u32, None) }.ok()?;
                sent.send(small(line, &RandomAccessStreamReference::CreateFromStream(&memory)?.cast()?)).unwrap();
            }
            Ok(())
        });
        let jpeg = received.recv().unwrap().unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.ends_with(&[0xFF, 0xD9]));
        let size = jpeg.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap() + 5;
        assert_eq!(jpeg[size..size + 4], [0, 96, 0, 96]);
        assert_eq!(received.iter().take(2).collect::<Vec<_>>(), [None, None]);
    }
}
