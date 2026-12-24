//! `apicraft-cli import` with the engine's fixture files.

use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/engine/fixtures")
        .join(name)
}

/// Runs an import into a new collection and returns what it printed.
fn import(tag: &str, files: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("apicraft_cli_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let out = Command::new(env!("CARGO_BIN_EXE_apicraft-cli"))
        .arg("import")
        .arg(dir.join("collection"))
        .args(files.iter().map(|f| fixture(f)))
        .envs([("APICRAFT_CONFIG_DIR", dir.join("config"))])
        .env("APICRAFT_SECRET_STORE", "file")
        .output()?;
    let created = dir.join("collection/bruno.json").exists();
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() || !created {
        return Err(String::from_utf8_lossy(&out.stderr).into());
    }
    Ok(text)
}

#[test]
fn a_postman_import_prints_its_report() -> TestResult {
    let text = import(
        "postman",
        &[
            "postman/shop.postman_collection.json",
            "postman/staging.postman_environment.json",
        ],
    )?;
    for wanted in [
        "Shop: 6 requests imported",
        "2 can run as they are",
        "2 miss variables",
        "1 have scripts that do not run",
        "[script] Orders / Admin: test script, 3 lines of JavaScript",
    ] {
        assert!(text.contains(wanted), "no '{wanted}' in {text}");
    }
    assert!(!text.contains("fixture-"), "{text}");
    Ok(())
}

#[test]
fn an_insomnia_import_prints_its_report() -> TestResult {
    let text = import("insomnia", &["insomnia/shop.yaml"])?;
    for wanted in [
        "Shop: 5 requests imported",
        "3 can run as they are",
        "1 miss variables",
        "[method] Live prices: a WebSocket request; not imported",
    ] {
        assert!(text.contains(wanted), "no '{wanted}' in {text}");
    }
    assert!(!text.contains("fixture-"), "{text}");
    Ok(())
}
