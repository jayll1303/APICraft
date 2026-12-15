use std::path::PathBuf;
use std::process::ExitCode;

use apicraft_ui_egui::WorkbenchApp;

fn main() -> ExitCode {
    let mut app = WorkbenchApp::new();
    let mut args = std::env::args().skip(1);

    if let Some(dir) = args.next() {
        match app.open_collection(PathBuf::from(&dir)) {
            Ok(info) => println!("APICraft desktop shell initialized: {info:?}"),
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!(
            "APICraft v{} desktop shell ready (M3 will attach eframe + craft-ui GPU viewport).",
            env!("CARGO_PKG_VERSION")
        );
        println!("Tip: use `apicraft-cli` for headless execution and MCP server.");
    }

    ExitCode::SUCCESS
}
