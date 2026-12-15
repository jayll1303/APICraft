use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use apicraft_engine::{COMMAND_CATALOG, CommandOutput, EngineCommand, EngineSession};

fn print_usage() {
    eprintln!("APICraft CLI v{}", env!("CARGO_PKG_VERSION"));
    eprintln!("Usage:");
    eprintln!("  apicraft-cli commands");
    eprintln!("  apicraft-cli list <collection_dir>");
    eprintln!("  apicraft-cli run <collection_dir> <relative_request.bru> [--env <name>]");
    eprintln!("  apicraft-cli mcp");
}

fn run_cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Ok(());
    };

    match cmd {
        "commands" => {
            for spec in COMMAND_CATALOG {
                println!("{:<20} {}", spec.id, spec.description);
            }
            Ok(())
        }
        "list" => {
            let dir = args
                .get(1)
                .ok_or_else(|| String::from("usage: apicraft-cli list <collection_dir>"))?;
            let mut session = EngineSession::default();
            let opened = session
                .dispatch(EngineCommand::OpenCollection {
                    path: PathBuf::from(dir),
                })
                .map_err(|e| e.to_string())?;
            if let CommandOutput::CollectionOpened {
                name,
                request_count,
                environment_count,
            } = opened
            {
                println!(
                    "Collection: {name} ({request_count} requests, {environment_count} environments)"
                );
            }
            if let CommandOutput::RequestList(items) = session
                .dispatch(EngineCommand::ListRequests)
                .map_err(|e| e.to_string())?
            {
                for (path, method, name) in items {
                    println!("  {method:<7} {}  —  {name}", path.display());
                }
            }
            Ok(())
        }
        "run" => {
            let dir = args.get(1).ok_or_else(|| {
                String::from(
                    "usage: apicraft-cli run <collection_dir> <relative_request.bru> [--env <name>]",
                )
            })?;
            let rel = args.get(2).ok_or_else(|| {
                String::from(
                    "usage: apicraft-cli run <collection_dir> <relative_request.bru> [--env <name>]",
                )
            })?;

            let mut session = EngineSession::default();
            session
                .dispatch(EngineCommand::OpenCollection {
                    path: PathBuf::from(dir),
                })
                .map_err(|e| e.to_string())?;

            if let Some(pos) = args.iter().position(|a| a == "--env")
                && let Some(env_name) = args.get(pos + 1)
            {
                session
                    .dispatch(EngineCommand::SelectEnvironment {
                        name: Some(env_name.clone()),
                    })
                    .map_err(|e| e.to_string())?;
            }

            let out = session
                .dispatch(EngineCommand::RunRequest {
                    relative_path: PathBuf::from(rel),
                })
                .map_err(|e| e.to_string())?;

            if let CommandOutput::Response(resp) = out {
                println!(
                    "HTTP {} {} ({} ms)",
                    resp.status, resp.reason, resp.duration_ms
                );
                if !resp.assertions.is_empty() {
                    println!("Assertions:");
                    for a in &resp.assertions {
                        let mark = if a.passed { "PASS" } else { "FAIL" };
                        println!("  [{mark}] {}: {} ({})", a.expression, a.expected, a.detail);
                    }
                }
                println!("\n{}", resp.body);
            }
            Ok(())
        }
        "mcp" => {
            let mut session = EngineSession::default();
            let stdin = io::stdin();
            let stdout = io::stdout();
            apicraft_mcp::serve_stdio(&mut session, stdin.lock(), stdout.lock())
                .map_err(|e| e.to_string())
        }
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => Err(format!("unknown subcommand '{other}'")),
    }
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
