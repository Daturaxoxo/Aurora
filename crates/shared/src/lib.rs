#![feature(file_buffered)]

#[cfg(target_os = "linux")]
pub mod appimage;
pub mod archive;
pub mod config;
pub mod desktop_entry;
pub mod display;
#[cfg(target_os = "windows")]
pub mod gpu;
pub mod logger;
pub mod oneclick;
pub mod pathfind;
#[cfg(target_os = "windows")]
pub mod repair;
pub mod steam_shortcut;
pub mod telemetry;
pub mod utils;
pub mod classes {
    pub mod gamebanana;
    pub mod games;
    pub mod proxy;
    #[cfg(target_os = "linux")]
    pub mod steam;
}
pub mod api;
