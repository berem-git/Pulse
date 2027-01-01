//! The frames of one program, counted from the events of Windows (ETW) as PresentMon does it. Nothing is put into the program itself.
use crate::disk::Res;
use crate::shared::hurry;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::*;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{GUID, HSTRING, PCWSTR, PWSTR};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const KERNEL: GUID = GUID::from_u128(0x802ec45a_1e99_4b83_9920_87c98277ba9d); // Microsoft-Windows-DxgKrnl
/// Provider, keyword, the events that start a frame: Present and PresentMultiplaneOverlay of DXGI, Present of the others.
const EVENTS: [(GUID, u64, &[u16]); 3] = [(DXGI, 0x2, &[42, 55]), (D3D9, 0x2, &[1]), (KERNEL, 0x800_0000, &[184])];
const KEPT: usize = 4096; // the graph of three seconds at 1300 FPS
const COUNTED: usize = 1024; // for the average and the lows
const SECOND: i64 = 10_000_000; // of `now` and `Seen`, 100 ns each
/// `ProcessTrace` of a session that could not be opened.
const INVALID: u64 = u64::MAX;

/// What draws the frames: a swap chain of DXGI or D3D9. Vulkan and OpenGL are seen by the kernel only, as one chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Chain {
    Swap(u64),
    Kernel,
}

#[derive(Default)]
struct Seen {
    process: AtomicU32,
    chains: Mutex<HashMap<Chain, VecDeque<i64>>>,
}

impl Seen {
    fn chains(&self) -> MutexGuard<'_, HashMap<Chain, VecDeque<i64>>> {
        self.chains.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&self, chain: Chain, time: i64) {
        let mut chains = self.chains();
        if chains.len() > 16 { // a game that makes a new chain for every change of its window
            chains.retain(|_, times| times.back().is_some_and(|last| time - last < 3 * SECOND));
        }
        let times = chains.entry(chain).or_default();
        if times.back().is_some_and(|last| time - last > 3 * SECOND) { // the game was out of sight: that was no slow frame
            times.clear();
        }
        times.push_back(time);
        if times.len() > KEPT + 1 {
            times.pop_front();
        }
    }
}

/// The session ends with this, not with the process: Windows keeps one that nobody stopped.
pub struct Frames {
    session: CONTROLTRACE_HANDLE,
    name: HSTRING,
    seen: Arc<Seen>,
    reader: Option<JoinHandle<()>>,
}

#[repr(C)]
struct Properties {
    base: EVENT_TRACE_PROPERTIES,
    name: [u16; 64], // Windows writes the name of the session here
}

impl Properties {
    fn new() -> Self {
        let mut new = Self { base: Default::default(), name: [0; 64] };
        new.base.Wnode.BufferSize = size_of::<Self>() as u32;
        new.base.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        new.base.Wnode.ClientContext = 1; // the precise clock
        new.base.BufferSize = 16; // KB
        new.base.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        new.base.FlushTimer = 1; // seconds, `flush` is faster
        new.base.LoggerNameOffset = std::mem::offset_of!(Self, name) as u32;
        new
    }
}

fn checked(code: WIN32_ERROR) -> Res<()> {
    match code {
        ERROR_SUCCESS => Ok(()),
        ERROR_ACCESS_DENIED => Err("Считать кадры можно только с правами администратора.".into()),
        _ => Err(windows::core::Error::from(code.to_hresult()).message()),
    }
}

impl Frames {
    /// Needs administrator rights. `name`: one that a crashed Pulse left behind is stopped first.
    pub fn start(name: &str) -> Res<Self> {
        let name = HSTRING::from(name);
        let mut session = CONTROLTRACE_HANDLE::default();
        let mut start = || unsafe { StartTraceW(&mut session, &name, &mut Properties::new().base) };
        let mut code = start();
        if code == ERROR_ALREADY_EXISTS {
            let _ = unsafe { ControlTraceW(CONTROLTRACE_HANDLE::default(), &name, &mut Properties::new().base, EVENT_TRACE_CONTROL_STOP) };
            code = start();
        }
        checked(code)?;
        let mut new = Self { session, name, seen: Arc::default(), reader: None }; // stops the session if the rest fails
        for (provider, keyword, events) in EVENTS {
            // EVENT_FILTER_EVENT_ID: «only these», their count, the numbers.
            let ids: Vec<u16> = [1, events.len() as u16].iter().chain(events).copied().collect();
            let mut filter = EVENT_FILTER_DESCRIPTOR { Ptr: ids.as_ptr() as u64, Size: (ids.len() * 2) as u32, Type: EVENT_FILTER_TYPE_EVENT_ID };
            let parameters = ENABLE_TRACE_PARAMETERS { Version: ENABLE_TRACE_PARAMETERS_VERSION_2, EnableFilterDesc: &mut filter, FilterDescCount: 1, ..Default::default() };
            checked(unsafe { EnableTraceEx2(session, &provider, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, keyword, 0, 0, Some(&parameters)) })?;
        }
        new.read()?;
        Ok(new)
    }

    fn read(&mut self) -> Res<()> {
        let mut log = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(self.name.as_ptr().cast_mut()), Context: Arc::as_ptr(&self.seen).cast_mut().cast(), ..Default::default() };
        log.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
        log.Anonymous2.EventRecordCallback = Some(on_event);
        let trace = unsafe { OpenTraceW(&mut log) };
        if trace.Value == INVALID {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let seen = self.seen.clone(); // what `Context` points to lives as long as the thread
        self.reader = Some(thread::spawn(move || {
            hurry();
            unsafe {
                let _ = ProcessTrace(&[trace], None, None); // until the session is stopped
                let _ = CloseTrace(trace);
            }
            drop(seen);
        }));
        Ok(())
    }

    /// Counts the frames of this program from now on.
    pub fn watch(&self, process: u32) {
        if self.seen.process.swap(process, Relaxed) != process {
            self.seen.chains().clear();
        }
    }

    /// Hands over what Windows has gathered: the next `times` have it.
    pub fn flush(&self) {
        let _ = unsafe { ControlTraceW(self.session, PCWSTR::null(), &mut Properties::new().base, EVENT_TRACE_CONTROL_FLUSH) };
    }

    /// Frames in the last second and the µs between the last 1024 of them, oldest first. Nothing when the program has stopped drawing.
    pub fn times(&self) -> (usize, Vec<i32>) {
        main_chain(&self.seen.chains(), now()).map(|(count, times)| (count, durations(times))).unwrap_or_default()
    }

    /// For a graph that moves with the clock and not with the frames: this moment and the frames of the last `seconds`, the newest first,
    /// each with the moment it began, in seconds, and the ms since the one before. One more than asked for: the line goes on over the edge.
    pub fn recent(&self, seconds: f64) -> (f64, Vec<(f64, f32)>) {
        let now = now();
        (now as f64 / SECOND as f64, main_chain(&self.seen.chains(), now).map(|(_, times)| since(times, now - (seconds * SECOND as f64) as i64)).unwrap_or_default())
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        let _ = unsafe { ControlTraceW(self.session, PCWSTR::null(), &mut Properties::new().base, EVENT_TRACE_CONTROL_STOP) };
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// The precise clock that stamps the events, in 100 ns. Not the time of day: that one is corrected now and then, and the graph would drift.
fn clock(ticks: i64) -> i64 {
    static FREQUENCY: LazyLock<i64> = LazyLock::new(|| {
        let mut frequency = 0;
        let _ = unsafe { QueryPerformanceFrequency(&mut frequency) };
        frequency.max(1)
    });
    (ticks as i128 * SECOND as i128 / *FREQUENCY as i128) as i64
}

fn now() -> i64 {
    let mut ticks = 0;
    let _ = unsafe { QueryPerformanceCounter(&mut ticks) };
    clock(ticks)
}

/// The game itself, not a launcher or a video in a corner: the chain with the most frames. What DXGI counts is seen by the kernel too,
/// then DXGI is right: it knows a test from a frame. With the frames of its last second; None when nothing is drawn any more.
fn main_chain(chains: &HashMap<Chain, VecDeque<i64>>, now: i64) -> Option<(usize, &VecDeque<i64>)> {
    let recent = |times: &VecDeque<i64>| {
        let last = times.back().copied().unwrap_or_default();
        // Events come up to a second late.
        if now - last > 3 * SECOND { 0 } else { times.iter().rev().take_while(|&&time| last - time < SECOND).count() }
    };
    chains.iter().map(|(chain, times)| (recent(times), chain, times)).filter(|best| best.0 > 0)
        .max_by_key(|(count, chain, _)| if matches!(chain, Chain::Swap(_)) { count * 2 } else { *count }).map(|(count, _, times)| (count, times))
}

/// The µs between the last frames, oldest first.
fn durations(times: &VecDeque<i64>) -> Vec<i32> {
    let first = times.len().saturating_sub(COUNTED + 1);
    times.range(first..).zip(times.range(first..).skip(1)).map(|(from, to)| ((to - from) / 10).clamp(0, i32::MAX as i64) as i32).collect()
}

fn since(times: &VecDeque<i64>, start: i64) -> Vec<(f64, f32)> {
    let frames = times.iter().rev().zip(times.iter().rev().skip(1));
    let count = frames.clone().take_while(|frame| *frame.0 >= start).count();
    frames.take(count + 1).map(|(to, from)| (*to as f64 / SECOND as f64, (to - from).max(0) as f32 / 10_000.0)).collect()
}

/// None when the event is no frame.
fn chain(provider: GUID, wide: bool, data: &[u8]) -> Option<Chain> {
    if provider == KERNEL {
        return Some(Chain::Kernel);
    }
    let pointer = if wide { u64::from_le_bytes(data.get(..8)?.try_into().ok()?) } else { u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as u64 };
    let at = if wide { 8 } else { 4 };
    let flags = u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?);
    // DXGI_PRESENT_TEST only asks whether the window can be seen.
    (provider != DXGI || flags & 1 == 0).then_some(Chain::Swap(pointer))
}

unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    // Windows passes a valid record; `Context` is the `Seen` the reading thread holds.
    let record = unsafe { &*record };
    let seen = unsafe { &*record.UserContext.cast_const().cast::<Seen>() };
    let header = &record.EventHeader;
    if header.ProcessId != seen.process.load(Relaxed) || record.UserData.is_null() {
        return;
    }
    let data = unsafe { std::slice::from_raw_parts(record.UserData.cast_const().cast::<u8>(), record.UserDataLength as usize) };
    if let Some(chain) = chain(header.ProviderId, header.Flags as u32 & EVENT_HEADER_FLAG_32_BIT_HEADER == 0, data) {
        seen.add(chain, clock(header.TimeStamp));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_present_is_no_frame() {
        let data = |flags: u32| [0x1234u64.to_le_bytes().as_slice(), &flags.to_le_bytes(), &[0; 12]].concat();
        assert_eq!(chain(DXGI, true, &data(0)), Some(Chain::Swap(0x1234)));
        assert_eq!(chain(DXGI, true, &data(0x200)), Some(Chain::Swap(0x1234))); // tearing allowed
        assert_eq!(chain(DXGI, true, &data(1)), None);
        assert_eq!(chain(D3D9, false, &[0x34, 0x12, 0, 0, 1, 0, 0, 0]), Some(Chain::Swap(0x1234)));
        assert_eq!(chain(DXGI, true, &[0; 7]), None);
        assert_eq!(chain(KERNEL, true, &[]), Some(Chain::Kernel));
    }

    #[test]
    fn the_chain_with_the_most_frames_is_the_game() {
        let seen = Seen::default();
        let run = |chain, from: i64, step: i64, count: i64| (0..count).for_each(|i| seen.add(chain, from + i * step));
        run(Chain::Swap(1), 0, SECOND / 100, 300); // the game: 100 FPS for three seconds
        run(Chain::Swap(2), 0, SECOND / 10, 30);
        run(Chain::Kernel, 0, SECOND / 110, 330);
        {
            let chains = seen.chains();
            let (count, times) = main_chain(&chains, 3 * SECOND).unwrap();
            assert_eq!((count, durations(times).len(), durations(times)[0]), (100, 299, 10_000));
            // The last half a second, and the frame before it.
            let graph = since(times, 299 * SECOND / 100 - SECOND / 2);
            assert_eq!((graph.len(), graph[0], graph[51]), (52, (2.99, 10.0), (2.48, 10.0)));
            assert_eq!(since(times, 0).len(), 299);
            assert!(main_chain(&chains, 10 * SECOND).is_none()); // stopped drawing
        }
        // Vulkan: a small chain of DXGI beside it is not the game.
        let seen = Seen::default();
        (0..100).for_each(|i| seen.add(Chain::Kernel, i * SECOND / 100));
        (0..10).for_each(|i| seen.add(Chain::Swap(1), i * SECOND / 10));
        assert_eq!(main_chain(&seen.chains(), SECOND).unwrap().0, 100);
    }

    #[test]
    fn only_the_last_frames_are_kept() {
        let seen = Seen::default();
        (0..5000).for_each(|i| seen.add(Chain::Kernel, i * 1000));
        {
            let chains = seen.chains();
            let times = main_chain(&chains, 5_000_000).unwrap().1;
            assert_eq!((times.len(), durations(times).len()), (KEPT + 1, COUNTED));
        }
        // Back in the game after a minute: counted anew.
        (0..10).for_each(|i| seen.add(Chain::Kernel, 60 * SECOND + i * 1000));
        assert_eq!(seen.chains()[&Chain::Kernel].len(), 10);
    }

    /// As administrator, with a game or anything that draws in front: `cargo test --lib frames -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn frames_of_the_program_in_front() {
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        let frames = Frames::start("Pulse test frames").unwrap();
        for _ in 0..20 {
            let mut process = 0;
            unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
            frames.watch(process);
            frames.flush();
            thread::sleep(std::time::Duration::from_millis(500));
            let (count, times) = frames.times();
            println!("{process}: {count} FPS, {:?}", times.iter().rev().take(5).collect::<Vec<_>>());
        }
    }
}
