#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().any(|arg| arg == "--self-test") {
        if let Err(err) = aiquad_tauri_lib::self_test() {
            eprintln!("self-test failed: {err}");
            std::process::exit(1);
        }
        return;
    }
    aiquad_tauri_lib::run();
}
