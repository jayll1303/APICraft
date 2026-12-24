//! The real system keychain. Runs in CI only: it needs `--ignored` and
//! `APICRAFT_TEST_SYSTEM_KEYCHAIN=1`, so nobody's own keychain is touched by accident. Every entry
//! has a random name and is removed at the end, also when the test fails.

use std::path::{Path, PathBuf};

use apicraft_engine::{Keychain, SecretStore, SystemKeychain, system_keychain};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn enabled() -> bool {
    std::env::var("APICRAFT_TEST_SYSTEM_KEYCHAIN").is_ok_and(|v| v == "1")
        && std::env::var("CI").is_ok()
}

struct Cleanup(PathBuf);

impl Cleanup {
    /// The names of the entries the store file lists.
    fn names(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join("secrets.store.json")).unwrap_or_default();
        let meta: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
        let unused = meta["unused"].as_array().cloned().unwrap_or_default();
        std::iter::once(meta["keychain"].clone())
            .chain(unused)
            .filter_map(|entry| Some((entry["id"].as_str()?.to_string(), entry["parts"].as_u64()?)))
            .flat_map(|(id, parts)| (1..=parts).map(move |n| format!("{id}/{n}")))
            .collect()
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let keychain = SystemKeychain::default();
        for name in self.names() {
            let _ = keychain.remove(&name);
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Path) -> SecretStore {
    SecretStore::at(dir.join("secrets.json"), system_keychain())
}

#[test]
#[ignore = "uses the system keychain; CI runs it"]
fn secrets_move_to_the_system_keychain_and_back_out() -> TestResult {
    if !enabled() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("apicraft_keychain_{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let cleanup = Cleanup(dir.clone());
    // Longer than one Windows credential can hold.
    let long = "tökén-0123456789-".repeat(400);
    std::fs::write(
        dir.join("secrets.json"),
        serde_json::json!({"test": {"short": "a-short-one", "long": long}}).to_string(),
    )?;
    let store = open(&dir);
    let status = store.status();
    assert_eq!(status.store, "keychain", "{}", status.message);
    assert!(!dir.join("secrets.json").exists());

    let again = open(&dir);
    assert_eq!(again.get("test").get("long"), Some(&long));
    let before = cleanup.names();
    again.set("test", "short", "another")?;
    let after = cleanup.names();
    assert_eq!(
        open(&dir).get("test").get("short").map(String::as_str),
        Some("another")
    );

    // The entries of the first version are gone, those of the second are there.
    let keychain = SystemKeychain::default();
    for name in &before {
        assert!(!after.contains(name));
        assert_eq!(keychain.read(name)?, None);
    }
    for name in &after {
        assert!(keychain.read(name)?.is_some());
        keychain.remove(name)?;
        assert_eq!(keychain.read(name)?, None);
        keychain.remove(name)?;
    }
    Ok(())
}
