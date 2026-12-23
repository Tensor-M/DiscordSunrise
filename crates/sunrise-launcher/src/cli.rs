use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(name = "sunrise-launcher", version, about = "Out-of-tree launcher and verification CLI for DiscordSunrise")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    Launch {
        #[arg(long)]
        exe: Option<PathBuf>,
        #[arg(long)]
        dll: Option<PathBuf>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long)]
        safe_mode: bool,
        #[arg(long)]
        background: bool,
        #[arg(long)]
        early_window_ms: Option<u64>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    Restart,
    PublicKey {
        key: PathBuf,
    },
    SignUpdate {
        app: PathBuf,
        #[arg(long)]
        url: String,
        #[arg(long)]
        key: PathBuf,
    },
    VerifyBinary {
        exe_path: PathBuf,
        #[arg(long)]
        cache: Option<PathBuf>,
        #[arg(long)]
        fallback: Option<PathBuf>,
        #[arg(long)]
        pubkey_hex: Option<String>,
        #[arg(long)]
        pretty: bool,
    },
    SandboxPrepare {
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long, default_value = ".sandbox")]
        sandbox_root: PathBuf,
        #[arg(long)]
        version_dir: Option<String>,
        #[arg(long)]
        overwrite: bool,
    },
    SandboxSmoke {
        #[arg(long, default_value = ".sandbox")]
        sandbox_root: PathBuf,
        #[arg(long, default_value = "phoenix-2.0.101989")]
        version_dir: String,
        #[arg(long)]
        dll: Option<PathBuf>,
        #[arg(long, default_value_t = 1280)]
        width: u32,
        #[arg(long, default_value_t = 720)]
        height: u32,
        #[arg(long, default_value_t = 10_000)]
        timeout_ms: u64,
        #[arg(long)]
        background: bool,
        /// Let Discord keep its local cache of servers and messages, inside the sandbox.
        #[arg(long)]
        with_store: bool,
        #[arg(long)]
        pretty: bool,
    },
    Status {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    ResetQuarantine {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}
