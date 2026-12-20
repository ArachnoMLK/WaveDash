// No console window in the installed application.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // The same program runs the plugins, in a process of its own.
    if std::env::args().nth(1).as_deref() == Some(wavedash_core::plugins::isolated::HOST_ARG) { return wavedash_core::plugins::isolated::host_main() }
    wavedash_core::app::run()
}
