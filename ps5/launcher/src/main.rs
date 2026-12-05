//! RecompLauncher PS5 — standalone single-process Win64 TV launcher for prospero-win (PPSA83603).

mod art;
mod catalog;
mod config;
mod disc;
mod game_settings;
mod handoff;
mod i18n;
mod install;
mod library;
mod ui;
mod web;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("recomp-launcher-ps5 {}", config::APP_VERSION);
        return;
    }

    config::ensure_base_dirs();
    println!(
        "RecompLauncher-PS5 v{} starting (root={})",
        config::APP_VERSION,
        config::storage_root_dir().display()
    );

    let code = ui::run();
    if code != 0 {
        std::process::exit(code);
    }
}
