//! What several sections share: COM on a thread of its own, the programs with a window, the icon of a program, opening without administrator rights.
use crate::disk::Res;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::os::windows::fs::MetadataExt;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_ContainerFormatPng, IWICImagingFactory, WICBitmapEncoderNoCache};
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::{IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SHCreateMemStream, SHDefExtractIconW, SID_STopLevelBrowser, SVGIO_BACKGROUND,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, HICON, IsWindowVisible};
use windows::core::{BSTR, HSTRING, Interface, Owned, VARIANT};

const DIRECTORY: u32 = 0x10;

/// Runs `work` in an apartment of its own: the calling thread belongs to a pool or to the window.
pub(crate) fn on_com_thread<T: Send>(work: impl FnOnce() -> T + Send) -> Res<T> {
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let ready = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let result = work();
            if ready {
                unsafe { CoUninitialize() };
            }
            result
        }).join().map_err(|_| "внутренняя ошибка pulse_core".into())
    })
}

/// Opens a file, a folder, a program or a link as a double click does, in the `folder` it belongs to. Explorer is asked for it, through its desktop:
/// what is started from here would run as administrator.
pub(crate) fn open_as_user(target: &str, folder: &str) -> Res<()> {
    through_explorer(target, folder, VARIANT::default)
}

/// Windows asks the user first, as always: what Pulse may do itself is not handed on without a word.
pub(crate) fn open_as_admin(target: &str, folder: &str) -> Res<()> {
    through_explorer(target, folder, || VARIANT::from(BSTR::from("runas")))
}

fn through_explorer(target: &str, folder: &str, verb: fn() -> VARIANT) -> Res<()> {
    let open = || unsafe {
        let (desktop, none, mut window) = (VARIANT::from(0), VARIANT::default(), 0);
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let desktop = windows.FindWindowSW(&desktop, &none, SWC_DESKTOP, &mut window, SWFO_NEEDDISPATCH)?;
        let browser: IShellBrowser = desktop.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
        let view: IDispatch = browser.QueryActiveShellView()?.GetItemObject(SVGIO_BACKGROUND)?;
        let shell: IShellDispatch2 = view.cast::<IShellFolderViewDual>()?.Application()?.cast()?;
        let _ = CoAllowSetForegroundWindow(&shell, None); // what is opened comes to the front
        let folder = if folder.is_empty() { none.clone() } else { VARIANT::from(BSTR::from(folder)) };
        shell.ShellExecute(&BSTR::from(target), &none, &folder, &verb(), &none)
    };
    on_com_thread(|| open().map_err(|e: windows::core::Error| e.message()))?
}

fn is_file(path: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & DIRECTORY == 0)
}

/// Windows takes //server/share for \\server\share too. A server that does not answer holds the search up for 20 seconds.
fn remote(path: &str) -> bool {
    path.replace('/', r"\").starts_with(r"\\")
}

/// The processes with a window of their own.
pub(crate) fn windowed() -> BTreeSet<u32> {
    unsafe extern "system" fn note(window: HWND, pids: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(window).as_bool() && GetWindow(window, GW_OWNER).is_err() {
                let mut pid = 0;
                GetWindowThreadProcessId(window, Some(&mut pid));
                (*(pids.0 as *mut BTreeSet<u32>)).insert(pid);
            }
        }
        TRUE
    }
    let mut pids = BTreeSet::new();
    let _ = unsafe { EnumWindows(Some(note), LPARAM(&raw mut pids as isize)) };
    pids.remove(&std::process::id());
    pids
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ExtractAssociatedIconW(instance: isize, path: *mut u16, index: *mut u16) -> isize;
}

fn icon(path: &str) -> Option<HICON> {
    const SIZE: u32 = 32;
    let mut icon = HICON::default();
    unsafe { SHDefExtractIconW(&HSTRING::from(path), 0, 0, Some(&mut icon), None, SIZE << 16 | SIZE) }.ok().ok()?;
    if icon.is_invalid() {
        // The function may write another path into the buffer.
        let mut buffer = [0; 260];
        for (to, from) in buffer[..259].iter_mut().zip(path.encode_utf16()) {
            *to = from;
        }
        icon = HICON(unsafe { ExtractAssociatedIconW(0, buffer.as_mut_ptr(), &mut 0) } as _);
    }
    (!icon.is_invalid()).then_some(icon)
}

fn png(icon: HICON) -> windows::core::Result<Vec<u8>> {
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = SHCreateMemStream(None).ok_or_else(windows::core::Error::from_win32)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::from_win32)?;
        frame.Initialize(None)?;
        frame.WriteSource(&factory.CreateBitmapFromHICON(icon)?, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        let mut length = 0;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut length))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut data = vec![0; length as usize];
        stream.Read(data.as_mut_ptr() as _, data.len() as u32, None).ok()?;
        Ok(data)
    }
}

pub(crate) fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3).flat_map(|part| {
        let bits = part.iter().fold(0, |bits, &b| bits << 8 | b as usize) << (8 * (3 - part.len()));
        (0..4).map(move |i| if i <= part.len() { DIGITS[bits >> (18 - 6 * i) & 63] as char } else { '=' })
    }).collect()
}

/// The icon as a data: address of a PNG picture.
fn picture(path: &str) -> Option<String> {
    if remote(path) || !is_file(path) {
        return None;
    }
    let data = on_com_thread(|| {
        let icon = unsafe { Owned::new(icon(path)?) };
        png(*icon).ok()
    }).ok()??;
    Some(format!("data:image/png;base64,{}", base64(&data)))
}

/// The command of the page for this part; None when `op` is not it.
pub fn call(op: &str, m: &Value) -> Option<Res<Value>> {
    (op == "programIcon").then(|| Ok(json!(picture(m["path"].as_str().unwrap_or_default()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_become_base64() {
        for (data, expected) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(data.as_bytes()), expected);
        }
        assert_eq!(base64(&[0xFB, 0xFF]), "+/8=");
    }

    #[test]
    fn only_a_local_program_has_an_icon() {
        assert!([r"\\server\share\a.exe", "//server/share/a.exe", r"\/server\share\a.exe"].iter().all(|path| remote(path)) && !remote("C:/a.exe"));
        assert!(picture(r"C:\Windows\explorer.exe").unwrap().starts_with("data:image/png;base64,iVBORw0KGgo"));
        assert!(picture(r"C:\Windows\none.exe").is_none() && picture(r"C:\Windows").is_none());
    }
}
