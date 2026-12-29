use clap::Parser;
use sunrise_launcher::cli::Cli;
use sunrise_launcher::commands::run;
use sunrise_launcher::error::LauncherError;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .init();

    if let Err(err) = run(Cli::parse()) {
        eprintln!("error: {err}");
        std::process::exit(if matches!(err, LauncherError::NotEverythingFound(_)) { 2 } else { 1 });
    }
}
