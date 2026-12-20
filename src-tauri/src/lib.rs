//! WaveDash core: everything except the display, which stays a web interface (React) shown by WebView2.
#![recursion_limit = "256"]
pub mod bank;
pub mod db;
pub mod dialogs;
pub mod events;
pub mod http;
pub mod labels;
pub mod migrations;
pub mod milestones;
pub mod plugins;
pub mod providers;
pub mod scheduler;
pub mod secrets;
pub mod settings;
pub mod studio;
#[cfg(test)]
mod testing;
pub mod util;
