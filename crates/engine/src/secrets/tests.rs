use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A keychain in memory that can fail from, or only at, a chosen call.
#[derive(Default)]
pub(crate) struct Memory {
    entries: Mutex<BTreeMap<String, String>>,
    calls: AtomicUsize,
    /// The first call that fails, and whether the later ones fail too.
    fail_at: Mutex<Option<(usize, bool)>>,
    /// Gives back something else than was stored.
    garbles: AtomicBool,
    /// Shows no entry and takes none, as KeePassXC does while it is locked: only writing fails.
    locked: AtomicBool,
}

impl fmt::Debug for Memory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Memory")
    }
}

impl Memory {
    fn fail(&self, at: Option<(usize, bool)>) {
        self.calls.store(0, Ordering::SeqCst);
        *self.fail_at.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }

    fn entries(&self) -> MutexGuard<'_, BTreeMap<String, String>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call(&self) -> Result<MutexGuard<'_, BTreeMap<String, String>>, String> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        match *self.fail_at.lock().unwrap_or_else(PoisonError::into_inner) {
            Some((at, after)) if n == at || (after && n > at) => Err(String::from("it is locked")),
            _ => Ok(self.entries()),
        }
    }
}

impl Keychain for Memory {
    fn max_len(&self) -> usize {
        40
    }

    fn read(&self, name: &str) -> Result<Option<String>, String> {
        if self.locked.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let text = self.call()?.get(name).cloned();
        if self.garbles.load(Ordering::SeqCst) {
            return Ok(text.map(|t| t.to_uppercase()));
        }
        Ok(text)
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        assert!(text.encode_utf16().count() <= self.max_len());
        if self.locked.load(Ordering::SeqCst) {
            return Err(String::from("the prompt was dismissed"));
        }
        self.call()?.insert(name.to_string(), text.to_string());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        if !self.locked.load(Ordering::SeqCst) {
            self.call()?.remove(name);
        }
        Ok(())
    }
}

struct Fixture {
    dir: PathBuf,
    keychain: Arc<Memory>,
}

const OLD: &str =
    r#"{"dev":{"token":"dev-token-ü-1","key":"dev-key-2"},"prod":{"token":"prod-token-3"}}"#;

impl Fixture {
    /// A folder with the file of an older version.
    fn new(tag: &str) -> std::io::Result<Self> {
        let dir =
            std::env::temp_dir().join(format!("apicraft_secrets_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("c.json"), OLD)?;
        Ok(Self {
            dir,
            keychain: Arc::default(),
        })
    }

    fn file(&self) -> PathBuf {
        self.dir.join("c.json")
    }

    fn open(&self) -> SecretStore {
        SecretStore::at(self.file(), Ok(self.keychain.clone()))
    }

    fn open_without(&self) -> SecretStore {
        SecretStore::at(self.file(), Err(String::from("there is none")))
    }

    /// The text of every file in the folder.
    fn disk(&self) -> std::io::Result<String> {
        let mut out = String::new();
        for entry in std::fs::read_dir(&self.dir)? {
            out.push_str(&std::fs::read_to_string(entry?.path()).unwrap_or_default());
        }
        Ok(out)
    }

    /// The entries the store file names, against those the keychain has.
    fn assert_no_leftovers(&self) -> TestResult {
        let meta = read_meta(&self.file())?;
        assert!(meta.unused.is_empty(), "{meta:?}");
        let named: Vec<String> = meta.keychain.iter().flat_map(Entry::names).collect();
        let kept: Vec<String> = self.keychain.entries().keys().cloned().collect();
        assert_eq!(kept.len(), named.len());
        assert!(named.iter().all(|n| kept.contains(n)));
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_old_values(store: &SecretStore) {
    let dev = store.get("dev");
    assert_eq!(dev.get("token").map(String::as_str), Some("dev-token-ü-1"));
    assert_eq!(dev.get("key").map(String::as_str), Some("dev-key-2"));
    let prod = store.get("prod");
    assert_eq!(prod.get("token").map(String::as_str), Some("prod-token-3"));
}

#[test]
fn old_secrets_move_to_the_keychain_and_leave_the_file() -> TestResult {
    let f = Fixture::new("move")?;
    let store = f.open();
    assert_old_values(&store);
    assert_eq!(store.status().store, "keychain");
    assert!(!store.status().warning);
    assert!(!f.file().exists());
    assert!(!f.disk()?.contains("token-"));
    assert!(
        f.keychain.entries().len() > 2,
        "one entry holds 40 characters"
    );
    f.assert_no_leftovers()?;

    // Opening again moves nothing and changes nothing.
    let before = f.keychain.entries().clone();
    assert_old_values(&f.open());
    assert_eq!(*f.keychain.entries(), before);

    store.set("dev", "key", "newer-key")?;
    store.remove("prod", "token")?;
    let again = f.open();
    assert_eq!(
        again.get("dev").get("key").map(String::as_str),
        Some("newer-key")
    );
    assert!(again.get("prod").is_empty());
    f.assert_no_leftovers()
}

#[test]
fn a_move_that_stops_anywhere_loses_nothing() -> TestResult {
    for stays_broken in [true, false] {
        let mut failures = 0;
        for at in 0..60 {
            let f = Fixture::new(&format!("stop_{stays_broken}_{at}"))?;
            f.keychain.fail(Some((at, stays_broken)));
            let store = f.open();
            if store.status().warning {
                failures += 1;
                assert_eq!(store.status().store, "file");
                assert!(store.status().message.contains("it is locked"));
                assert!(!store.status().message.contains("dev-key-2"));
                assert_eq!(std::fs::read_to_string(f.file())?, OLD);
            }
            assert_old_values(&store);
            f.keychain.fail(None);
            let store = f.open();
            assert_old_values(&store);
            assert_eq!(store.status().store, "keychain");
            assert!(!f.file().exists());
            // The next change also removes what a failed call left behind.
            store.set("dev", "key", "later")?;
            f.assert_no_leftovers()?;
        }
        assert!(failures > 5, "{failures}");
    }
    Ok(())
}

#[test]
fn a_change_that_stops_anywhere_keeps_the_old_values() -> TestResult {
    for at in 0..60 {
        let f = Fixture::new(&format!("change_{at}"))?;
        let store = f.open();
        f.keychain.fail(Some((at, true)));
        let changed = store.set("dev", "token", "changed-token");
        if let Err(e) = &changed {
            assert!(!e.to_string().contains("changed-token"), "{e}");
        }
        // Never back to the plain file.
        assert!(!f.file().exists());
        f.keychain.fail(None);
        for store in [store, f.open()] {
            let wanted = if changed.is_ok() {
                "changed-token"
            } else {
                "dev-token-ü-1"
            };
            assert_eq!(
                store.get("dev").get("token").map(String::as_str),
                Some(wanted)
            );
            assert_eq!(store.get("prod").len(), 1);
        }
    }
    Ok(())
}

#[test]
fn a_keychain_that_garbles_text_gets_nothing() -> TestResult {
    let f = Fixture::new("garble")?;
    f.keychain.garbles.store(true, Ordering::SeqCst);
    let store = f.open();
    assert_eq!(store.status().store, "file");
    assert!(store.status().message.contains("did not give back"));
    assert_old_values(&store);
    assert_eq!(std::fs::read_to_string(f.file())?, OLD);
    assert!(f.keychain.entries().is_empty());
    Ok(())
}

#[test]
fn copies_an_older_version_leaves_are_harmless_and_its_new_values_count() -> TestResult {
    let f = Fixture::new("older")?;
    f.open().set("dev", "token", "newer-token")?;
    // An older version was open meanwhile: it writes back all it knew, with one new secret and
    // one new value.
    std::fs::write(
        f.file(),
        r#"{"dev":{"token":"dev-token-ü-1","key":"key-from-old-version","added":"4444"},"prod":{"token":"prod-token-3"}}"#,
    )?;
    let store = f.open();
    let dev = store.get("dev");
    assert_eq!(dev.get("token").map(String::as_str), Some("newer-token"));
    assert_eq!(
        dev.get("key").map(String::as_str),
        Some("key-from-old-version")
    );
    assert_eq!(dev.get("added").map(String::as_str), Some("4444"));
    assert!(!f.file().exists());

    // The file of the move is back, as after a power cut before it was removed.
    std::fs::write(f.file(), OLD)?;
    let store = f.open();
    assert_eq!(
        store.get("dev").get("token").map(String::as_str),
        Some("newer-token")
    );
    assert!(!f.file().exists());
    f.assert_no_leftovers()
}

#[test]
fn without_a_keychain_the_file_stays_as_older_versions_read_it() -> TestResult {
    let f = Fixture::new("fallback")?;
    let store = f.open_without();
    assert_old_values(&store);
    let status = store.status();
    assert_eq!(
        (status.store, status.warning, status.count),
        ("file", true, 3)
    );
    assert!(
        status.message.contains("there is none"),
        "{}",
        status.message
    );
    store.set("dev", "key", "changed-key")?;
    store.limit("dev", "key", &[String::from("a.test")])?;
    let old: Values = serde_json::from_str(&std::fs::read_to_string(f.file())?)?;
    assert_eq!(old["dev"]["key"], "changed-key");
    assert_eq!(old["prod"]["token"], "prod-token-3");
    assert_eq!(f.open_without().hosts("dev", "key"), ["a.test"]);

    // With a keychain later on, values and limits go along.
    let moved = f.open();
    assert_eq!(moved.status().store, "keychain");
    assert_eq!(
        moved.get("dev").get("key").map(String::as_str),
        Some("changed-key")
    );
    assert_eq!(moved.hosts("dev", "key"), ["a.test"]);
    Ok(())
}

#[test]
fn moved_secrets_never_fall_back_to_the_file() -> TestResult {
    let f = Fixture::new("strict")?;
    f.open();
    let off = f.open_without();
    f.keychain.fail(Some((0, true)));
    for store in [off, f.open()] {
        let status = store.status();
        assert_eq!((status.store, status.warning), ("unavailable", true));
        assert!(store.problem().is_some());
        assert!(store.get("dev").is_empty());
        assert!(store.set("dev", "x", "secret-x").is_err());
        assert!(store.remove("dev", "token").is_err());
        assert!(!f.file().exists());
    }
    f.keychain.fail(None);
    assert_old_values(&f.open());
    Ok(())
}

#[test]
fn damaged_and_newer_files_are_left_alone() -> TestResult {
    let f = Fixture::new("damaged")?;
    let broken = r#"{"dev":{"token":["quoted-secret"]}}"#;
    std::fs::write(f.file(), broken)?;
    let store = f.open();
    assert_eq!(store.status().store, "unavailable");
    assert!(!store.status().message.contains("quoted-secret"));
    assert!(store.set("dev", "a", "b").is_err());
    assert_eq!(std::fs::read_to_string(f.file())?, broken);

    std::fs::write(f.file(), OLD)?;
    let newer = r#"{"version":9,"keychain":{"id":"x","parts":1}}"#;
    std::fs::write(meta_path(&f.file()), newer)?;
    let store = f.open();
    assert!(store.status().message.contains("newer APICraft"));
    assert!(store.set("dev", "a", "b").is_err());
    assert_eq!(std::fs::read_to_string(meta_path(&f.file()))?, newer);
    assert_eq!(std::fs::read_to_string(f.file())?, OLD);
    Ok(())
}

#[test]
fn several_processes_can_move_and_change_at_once() -> TestResult {
    let f = Fixture::new("parallel")?;
    std::thread::scope(|scope| {
        for n in 0..4 {
            let f = &f;
            scope.spawn(move || {
                let store = f.open();
                for i in 0..5 {
                    let stored = store.set("dev", &format!("k{n}-{i}"), &format!("value-{n}-{i}"));
                    assert!(stored.is_ok(), "{stored:?}");
                    store.refresh();
                    assert_old_values(&store);
                }
            });
        }
    });
    let store = f.open();
    assert_old_values(&store);
    assert_eq!(store.get("dev").len(), 22);
    f.assert_no_leftovers()
}

#[test]
fn a_running_session_sees_changes_and_keeps_old_values_hidden() -> TestResult {
    let f = Fixture::new("session")?;
    let session = f.open();
    f.open().set("dev", "token", "from-elsewhere")?;
    f.open().limit("dev", "token", &[String::from("a.test")])?;
    session.refresh();
    assert_eq!(
        session.get("dev").get("token").map(String::as_str),
        Some("from-elsewhere")
    );
    assert_eq!(session.hosts("dev", "token"), ["a.test"]);
    let known: Vec<String> = session.all().into_iter().map(|(_, v)| v).collect();
    assert!(known.contains(&String::from("dev-token-ü-1")));
    assert!(known.contains(&String::from("from-elsewhere")));

    // A new value keeps the limit; removing the secret removes it.
    session.set("dev", "token", "third-token")?;
    assert_eq!(session.limits().len(), 1);
    session.remove("dev", "token")?;
    assert!(session.limits().is_empty());
    Ok(())
}

#[test]
fn long_values_are_split_between_characters() {
    let text = "aü😀".repeat(50);
    let parts = split(&text, 7);
    assert_eq!(parts.concat(), text);
    assert!(parts.iter().all(|p| p.encode_utf16().count() <= 7));
    assert_eq!(split("", 7), [""]);
}

#[test]
fn secrets_the_keychain_lost_are_explained_and_can_be_started_again() -> TestResult {
    let f = Fixture::new("lost")?;
    f.open().limit("dev", "token", &[String::from("a.test")])?;
    // One missing part is enough: the rest cannot be read without it.
    let first = f.keychain.entries().keys().next().cloned();
    f.keychain.entries().remove(&first.ok_or("no entry")?);

    let store = f.open();
    let status = store.status();
    assert_eq!(
        (status.store, status.warning, status.count),
        ("lost", true, 0)
    );
    assert!(status.message.contains("copied from another computer"));
    assert!(status.message.contains("secrets <collection> reset"));
    assert_eq!(store.problem(), Some(status.message.clone()));
    let refused = store.set("dev", "token", "new-token");
    assert!(refused.is_err_and(|e| e.to_string() == status.message));

    // A keychain that is only locked has not lost anything.
    f.keychain.fail(Some((0, true)));
    assert_eq!(f.open().status().store, "unavailable");
    assert!(f.open().reset().is_err());
    f.keychain.fail(None);
    assert_eq!(f.open().status().store, "lost");

    // An older version has stored a value meanwhile.
    std::fs::write(f.file(), r#"{"prod":{"token":"from-old-version"}}"#)?;
    let store = f.open();
    store.reset()?;
    assert_eq!(
        (store.status().store, store.status().count),
        ("keychain", 1)
    );
    assert_eq!(store.hosts("dev", "token"), ["a.test"]);
    store.set("dev", "token", "new-token")?;
    let again = f.open();
    assert_eq!(
        again.get("dev").get("token").map(String::as_str),
        Some("new-token")
    );
    assert_eq!(
        again.get("prod").get("token").map(String::as_str),
        Some("from-old-version")
    );
    f.assert_no_leftovers()?;
    // Not a way to throw secrets away.
    assert!(again.reset().is_err());
    assert_eq!(again.status().count, 2);
    Ok(())
}

#[test]
fn a_locked_keychain_that_shows_nothing_has_lost_nothing() -> TestResult {
    let f = Fixture::new("silent")?;
    f.open();
    f.keychain.locked.store(true, Ordering::SeqCst);
    let store = f.open();
    assert_eq!(store.status().store, "unavailable");
    assert!(store.status().message.contains("may be locked"));
    assert!(store.reset().is_err());
    assert!(store.set("dev", "token", "new-token").is_err());

    // Unlocked, everything is there, also in the session that was open.
    f.keychain.locked.store(false, Ordering::SeqCst);
    store.refresh();
    for store in [store, f.open()] {
        assert_eq!(store.status().store, "keychain");
        assert_old_values(&store);
    }
    f.assert_no_leftovers()
}

#[test]
fn secrets_that_appear_again_after_a_reset_are_taken_back() -> TestResult {
    for at in 0..40 {
        let f = Fixture::new(&format!("again_{at}"))?;
        f.open();
        // They are in another password database: the open one works, and does not have them.
        let elsewhere = std::mem::take(&mut *f.keychain.entries());
        let store = f.open();
        assert_eq!(store.status().store, "lost");
        store.reset()?;
        assert_eq!(f.open().status().store, "empty");
        store.set("dev", "token", "new-token")?;

        f.keychain.entries().extend(elsewhere);
        // Taking them back may stop anywhere, too.
        f.keychain.fail(Some((at, true)));
        f.open();
        f.keychain.fail(None);
        let store = f.open();
        let dev = store.get("dev");
        assert_eq!(dev.get("token").map(String::as_str), Some("new-token"));
        assert_eq!(dev.get("key").map(String::as_str), Some("dev-key-2"));
        assert_eq!(store.get("prod").len(), 1);
        assert!(read_meta(&f.file())?.lost.is_empty());
        store.set("dev", "key", "later")?;
        f.assert_no_leftovers()?;
    }
    Ok(())
}
