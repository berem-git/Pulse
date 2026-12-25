//! The hardware errors Windows has logged since it started (WHEA): corrected ones of the processor, the memory and PCI Express too.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::{ERROR_INVALID_OPERATION, ERROR_NO_MORE_ITEMS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::EventLog::{EVT_HANDLE, EvtNext, EvtSubscribe, EvtSubscribeStartAtOldestRecord};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HSTRING, Owned, w};

/// Windows hands over the logged events once, then only the new ones: the log is not searched on every read.
pub struct Errors {
    events: Owned<EVT_HANDLE>,
    signal: OwnedHandle, // set by Windows when there is something to fetch
    count: u32,
}

impl Errors {
    pub fn since_boot() -> Option<Errors> {
        Errors::open(unsafe { GetTickCount64() })
    }

    /// `age` in ms.
    fn open(age: u64) -> Option<Errors> {
        // Level 4 only informs, for example that a source of errors was found.
        let query = HSTRING::from(format!("*[System[Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (Level=1 or Level=2 or Level=3) \
            and TimeCreated[timediff(@SystemTime) <= {age}]]]"));
        unsafe {
            let signal = OwnedHandle::from_raw_handle(CreateEventW(None, false, true, None).ok()?.0);
            let events = EvtSubscribe(None, HANDLE(signal.as_raw_handle()), w!("System"), &query, None, None, None, EvtSubscribeStartAtOldestRecord.0).ok()?;
            Some(Errors { events: Owned::new(events), signal, count: 0 })
        }
    }

    /// None when the log does not answer.
    pub fn count(&mut self) -> Option<u32> {
        if unsafe { WaitForSingleObject(HANDLE(self.signal.as_raw_handle()), 0) } != WAIT_OBJECT_0 {
            return Some(self.count);
        }
        loop {
            let (mut events, mut found) = ([0; 32], 0);
            if let Err(e) = unsafe { EvtNext(*self.events, &mut events, 0, 0, &mut found) } {
                // The second one: everything was fetched before this signal came.
                return [ERROR_NO_MORE_ITEMS, ERROR_INVALID_OPERATION].iter().any(|end| e.code() == end.to_hresult()).then_some(self.count);
            }
            for &event in &events[..found as usize] {
                drop(unsafe { Owned::new(EVT_HANDLE(event)) });
            }
            self.count += found;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_answers_and_an_event_counts_once() {
        let mut all = Errors::open(u32::MAX as u64).unwrap();
        let count = all.count().unwrap();
        println!("WHEA in the log: {count}, since boot: {:?}", Errors::since_boot().unwrap().count());
        assert_eq!(all.count(), Some(count));
        assert_eq!(Errors::open(0).unwrap().count(), Some(0));
    }
}
