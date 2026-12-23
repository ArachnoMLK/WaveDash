//! WaveDash core: everything except the display, which stays a web interface (React) shown by WebView2.
#![recursion_limit = "256"]
pub mod app;
pub mod bank;
pub mod db;
pub mod dialogs;
pub mod events;
pub mod export;
pub mod http;
pub mod ipc;
pub mod labels;
pub mod legacy;
pub mod migrations;
pub mod milestones;
pub mod pdf;
pub mod player;
pub mod replay;
pub mod plugins;
pub mod providers;
pub mod scheduler;
pub mod secrets;
pub mod settings;
pub mod studio;
pub mod system;
pub mod updater;
pub mod util;
#[cfg(test)]
mod testing;
