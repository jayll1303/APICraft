//! The APICraft desktop app. `apicraft [collection-folder]` opens the window, optionally with a
//! collection open.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    match first.as_deref() {
        Some("--version" | "-V") => {
            println!("apicraft {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Some("--help" | "-h") => {
            println!("Usage: apicraft [COLLECTION_FOLDER]");
            println!("Headless runs, the JSON control channel and MCP live in `apicraft-cli`.");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    match apicraft_ui_egui::run(first.map(PathBuf::from)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("apicraft: {e}");
            ExitCode::FAILURE
        }
    }
}
