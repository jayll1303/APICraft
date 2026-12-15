use std::fs;
use std::path::Path;
use std::process::{Command, ExitCode};

/// Enforces ArtCraft's strict crate dependency layering DAG.
const ALLOWED_LAYERS: &[(&str, &[&str])] = &[
    ("crates/core", &[]),
    ("crates/http", &["apicraft-core"]),
    ("crates/script", &[]),
    (
        "crates/engine",
        &["apicraft-core", "apicraft-http", "apicraft-script"],
    ),
    ("crates/mcp", &["apicraft-engine"]),
    ("crates/ui-egui", &["apicraft-core", "apicraft-engine"]),
    ("apps/apicraft", &["apicraft-ui-egui"]),
    ("apps/apicraft-cli", &["apicraft-engine", "apicraft-mcp"]),
];

fn check_layers() -> Result<(), String> {
    for (crate_dir, allowed) in ALLOWED_LAYERS {
        let manifest = Path::new(crate_dir).join("Cargo.toml");
        let content = fs::read_to_string(&manifest)
            .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;

        let mut in_deps = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_deps = trimmed == "[dependencies]";
                continue;
            }
            if !in_deps || trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((dep, _)) = trimmed.split_once('=') {
                let dep_name = dep.trim();
                if dep_name.starts_with("apicraft-") && !allowed.contains(&dep_name) {
                    return Err(format!(
                        "layer violation in {crate_dir}: '{dep_name}' is not in allowed deps {allowed:?}"
                    ));
                }
            }
        }
    }
    println!(
        "xtask layers: OK (all {} crates obey layering DAG)",
        ALLOWED_LAYERS.len()
    );
    Ok(())
}

fn run_step(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("failed to spawn {program}: {e}"))?;
    if !status.success() {
        return Err(format!("command `{program} {}` failed", args.join(" ")));
    }
    Ok(())
}

/// The egui fork craft-libs builds on. Every egui-family crate in Cargo.lock must come from it,
/// or two egui versions end up in the app.
const EGUI_FORK: &str =
    "git+https://github.com/storytold/egui.git?rev=2bb73d8a200c75634e547460124e6ed1b280547f";
const EGUI_FAMILY: &[&str] = &[
    "ecolor",
    "emath",
    "epaint",
    "epaint_default_fonts",
    "egui",
    "egui-winit",
    "egui-wgpu",
    "egui_glow",
    "eframe",
];

/// Checks Cargo.lock: each egui-family crate appears once, from the pinned fork.
fn check_pins() -> Result<(), String> {
    let lock = std::fs::read_to_string("Cargo.lock").map_err(|e| format!("Cargo.lock: {e}"))?;
    let mut problems = Vec::new();
    for block in lock.split("[[package]]") {
        let field = |key: &str| {
            block.lines().find_map(|l| {
                l.trim()
                    .strip_prefix(key)
                    .and_then(|r| r.trim().strip_prefix('='))
                    .map(|v| v.trim().trim_matches('"').to_string())
            })
        };
        let Some(name) = field("name") else {
            continue;
        };
        if !EGUI_FAMILY.contains(&name.as_str()) {
            continue;
        }
        let source = field("source").unwrap_or_default();
        if !source.starts_with(EGUI_FORK) {
            problems.push(format!("{name} comes from `{source}`, not the pinned fork"));
        }
    }
    if problems.is_empty() {
        println!("xtask pins: OK (egui family from the pinned fork)");
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn main() -> ExitCode {
    let cmd = std::env::args()
        .nth(1)
        .unwrap_or_else(|| String::from("help"));
    let result = match cmd.as_str() {
        "layers" => check_layers(),
        "pins" => check_pins(),
        "ci" => check_layers()
            .and_then(|()| check_pins())
            .and_then(|()| run_step("cargo", &["fmt", "--all", "--", "--check"]))
            .and_then(|()| {
                run_step(
                    "cargo",
                    &[
                        "clippy",
                        "--workspace",
                        "--all-targets",
                        "--",
                        "-D",
                        "warnings",
                    ],
                )
            })
            .and_then(|()| run_step("cargo", &["test", "--workspace"])),
        _ => {
            println!("Usage: cargo run -p xtask -- <layers|pins|ci>");
            Ok(())
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask error: {err}");
            ExitCode::FAILURE
        }
    }
}
