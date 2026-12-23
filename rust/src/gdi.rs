//! GDI+ of the process.
use std::sync::OnceLock;
use windows::Win32::Graphics::GdiPlus::{GdiplusStartup, GdiplusStartupInput, GdiplusStartupInputEx};

/// Call before any other GDI+ function. It stays loaded until the process ends; if it does not start, the other functions return errors.
pub(crate) fn gdi_start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        // Version 2, as System.Drawing asked for.
        let input = GdiplusStartupInputEx { Base: GdiplusStartupInput { GdiplusVersion: 2, ..Default::default() }, ..Default::default() };
        unsafe { GdiplusStartup(&mut 0, &input.Base, std::ptr::null_mut()) };
    });
}
