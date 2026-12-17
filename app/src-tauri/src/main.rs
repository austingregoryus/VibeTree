#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // The same exe doubles as the short-lived elevated helper (fast scan, uninstall batch).
    if let Some(code) = vibetree_lib::helper::dispatch(&args) {
        std::process::exit(code);
    }
    vibetree_lib::run();
}
