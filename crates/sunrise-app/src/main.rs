#![windows_subsystem = "windows"]

mod actions;
mod assets;
mod components;
mod payload;
mod summary;
mod theme;
mod window;

use actions::install_this_app;
use clap::Parser;
use sunrise_launcher::cli::Cli;
use sunrise_launcher::commands::run;
use sunrise_launcher::links::Places;
use sunrise_launcher::setup::delete_app_after_exit;

fn main() {
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("install") {
        let result = install_this_app(&Places::find());
        std::process::exit(result.is_err().into());
    }
    let asks_uninstall = first.as_deref() == Some("uninstall");
    if first.is_some() && !asks_uninstall && Cli::try_parse().is_ok_and(|cli| run(cli).is_ok()) {
        return;
    }
    window::show_window(asks_uninstall);
    delete_app_after_exit(&Places::find());
}
