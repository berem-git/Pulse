//! Pulse: the fans, the lighting and the AIO screen of this PC. The window is in app, the page it shows in wwwroot.
mod app;
mod board;
mod cards;
mod cleanup;
mod cpu;
mod disk;
mod drives;
mod fans;
mod feeds;
mod gdi;
mod launcher;
mod lighting;
mod monitor;
mod number;
mod panel;
mod pawnio;
mod pcinfo;
mod programs;
mod removal;
mod screen;
mod shared;
mod snapshot;
mod startup;
mod tweaks;

pub use app::run;
