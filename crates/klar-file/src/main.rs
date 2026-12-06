#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use klar_file_core::{Browser, diag};

#[cfg(target_os = "windows")]
fn attach_parent_console_if_needed() {
    let needs_console = std::env::args_os()
        .skip(1)
        .any(|arg| matches!(arg.to_str(), Some("--help" | "-h" | "--version" | "-V")));
    if needs_console {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        unsafe extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        // SAFETY: Standard Win32 kernel32 call; returns 0 if no parent console exists.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "klar-file",
    version,
    about = "Klar File — clean, fast, cross-platform file manager"
)]
struct Cli {
    /// Disable diagnostic file logging
    #[arg(long)]
    no_log: bool,

    /// Write diagnostic logs to a custom path
    #[arg(long, value_name = "PATH")]
    log: Option<PathBuf>,

    /// Optional starting directory
    dir: Option<PathBuf>,
}

fn main() -> ExitCode {
    #[cfg(target_os = "windows")]
    attach_parent_console_if_needed();

    let cli = Cli::parse();

    if !cli.no_log
        && let Some(log_path) = cli.log.or_else(diag::default_log_path)
    {
        let _ = diag::init(&log_path);
        diag::info(&format!(
            "startup version={} os={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS
        ));
    }

    let browser = match cli.dir {
        Some(path) => match Browser::open(&path) {
            Ok(b) => b,
            Err(e) => {
                diag::error(&format!("startup open failed '{}': {e}", path.display()));
                eprintln!("klar-file: failed to open '{}': {e}", path.display());
                return ExitCode::FAILURE;
            }
        },
        None => match Browser::open_default() {
            Ok(b) => b,
            Err(e) => {
                diag::error(&format!("startup default open failed: {e}"));
                eprintln!("klar-file: {e}");
                return ExitCode::FAILURE;
            }
        },
    };

    if let Err(e) = klar_file_gui::run(browser) {
        diag::error(&format!("gui exited with error: {e}"));
        eprintln!("klar-file: {e}");
        return ExitCode::FAILURE;
    }

    diag::info("clean exit");
    ExitCode::SUCCESS
}
