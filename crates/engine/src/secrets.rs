//! Secret values (`vars:secret`): never in the collection, so they never reach Git.
//!
//! They live in the system keychain, as one text per collection: a single entry is a single
//! question from a keychain that asks before each access. Next to where older versions kept the
//! values, `<collection>.store.json` says which entry is current and which hosts a secret is
//! limited to; it holds no value.
//!
//! An entry is never changed. A change writes a new entry, reads it back, and then replaces the
//! store file in one step, so a process that dies, or a keychain that fails half-way, leaves the
//! old entry in use. Entries that are no longer used are listed in the store file before they can
//! exist, and removed by the next change that can.
//!
//! `<collection>.json` holds the values in plain text, as versions without keychain support read
//! and write it. It is used when there is no keychain. Values found there move to the keychain
//! when the collection is opened, and leave the file only once the keychain has given them back.
//! After that, a keychain that cannot be opened is an error, never a reason to use the file.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::EngineError;
use crate::cookies::{lock_file, retried};
use crate::keychain::{Keychain, KeychainChoice};
use crate::oauth;
use crate::store::{collection_file, write_durable};

/// Environment, then name, then value.
type Values = BTreeMap<String, BTreeMap<String, String>>;
/// Environment, then name, then the hosts the secret may go to.
type Limits = BTreeMap<String, BTreeMap<String, Vec<String>>>;

/// The version of the store file this code writes.
const VERSION: u32 = 1;
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// What the keychain holds for one collection.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Bundle {
    values: Values,
    /// The last value taken over from the plain file, as a fingerprint. An older version that was
    /// open meanwhile may write its copy again; that must not replace a newer value.
    moved: Values,
}

/// An entry of the keychain, split into parts where the system limits the length.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    id: String,
    parts: usize,
}

impl Entry {
    fn names(&self) -> impl Iterator<Item = String> + '_ {
        (1..=self.parts).map(|n| format!("{}/{n}", self.id))
    }
}

/// The store file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Meta {
    version: u32,
    /// The current entry; none while the values are in the plain file.
    keychain: Option<Entry>,
    /// Entries to remove.
    unused: Vec<Entry>,
    /// Entries that were given up because the keychain did not show them. Should one appear again,
    /// its values are taken back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    lost: Vec<Entry>,
    limits: Limits,
}

/// Where the values are now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Home {
    #[default]
    Empty,
    /// In the plain file, and why.
    File(String),
    Keychain,
    /// The keychain works, but does not have the entry: it was reset, or the config folder comes
    /// from another computer.
    Lost,
    /// They exist but cannot be read, and why.
    Unavailable(String),
}

struct Inner {
    /// The plain file; none keeps nothing (no config folder, or no collection open).
    path: Option<PathBuf>,
    keychain: KeychainChoice,
    meta: Meta,
    /// The contents of the entry `meta.keychain`, once read.
    bundle: Option<(Entry, Bundle)>,
    /// The plain file as last read.
    plain: Values,
    /// What requests use: the bundle with what the plain file adds, or the plain file.
    values: Values,
    home: Home,
    /// Why the keychain could not take the values over.
    refused: Option<String>,
    /// Every value this session has known, for redaction.
    seen: BTreeSet<(String, String)>,
}

/// A secret that may only be sent to some hosts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretLimit {
    pub environment: String,
    pub key: String,
    pub hosts: Vec<String>,
}

/// Where a collection's secrets are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretStatus {
    /// `keychain`, `file`, `unavailable` (they are in the keychain, which cannot be read), `lost`
    /// (the keychain does not have them any more; [`SecretStore::reset`] starts again) or `empty`.
    pub store: &'static str,
    pub message: String,
    /// Whether a person should know: the secrets are in a plain file, or cannot be read.
    pub warning: bool,
    /// How many secrets have a value.
    pub count: usize,
    pub limits: Vec<SecretLimit>,
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// FNV-1a. It is kept next to the values themselves, so it need not hide them.
fn fingerprint(value: &str) -> String {
    let hash = value.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// `text` in pieces of at most `max` UTF-16 units; at least one piece.
fn split(text: &str, max: usize) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut len = 0;
    for c in text.chars() {
        if len + c.len_utf16() > max {
            out.push(String::new());
            len = 0;
        }
        len += c.len_utf16();
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// The JSON file at `path`; none when it does not exist or is empty. The error never quotes the
/// file, which may hold secrets.
fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match retried(|| std::fs::read_to_string(path)) {
        Ok(text) if text.trim().is_empty() => Ok(None),
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| {
            format!(
                "{} is damaged (line {}); repair it or move it away",
                path.display(),
                e.line()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} cannot be read: {e}", path.display())),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|_| String::from("not JSON"))?;
    write_durable(path, &text).map_err(|e| format!("{} cannot be written: {e}", path.display()))
}

fn meta_path(path: &Path) -> PathBuf {
    path.with_extension("store.json")
}

fn read_meta(path: &Path) -> Result<Meta, String> {
    let file = meta_path(path);
    let meta: Meta = read_json(&file)?.unwrap_or_default();
    if meta.version > VERSION {
        return Err(format!(
            "{} was written by a newer APICraft; update this one",
            file.display()
        ));
    }
    Ok(meta)
}

fn write_meta(path: &Path, meta: &Meta) -> Result<(), String> {
    let meta = Meta {
        version: VERSION,
        ..meta.clone()
    };
    write_json(&meta_path(path), &meta)
}

/// Adds the values of the plain file to `bundle`, except copies of what was taken over before.
fn take_over(bundle: &mut Bundle, plain: &Values) {
    for (env, vars) in plain {
        for (key, value) in vars {
            let print = fingerprint(value);
            let moved = bundle.moved.entry(env.clone()).or_default();
            if moved.get(key) != Some(&print) {
                moved.insert(key.clone(), print);
                let values = bundle.values.entry(env.clone()).or_default();
                values.insert(key.clone(), value.clone());
            }
        }
    }
}

/// The text of `entry`; none when the keychain does not have all of it.
fn read_entry(keychain: &dyn Keychain, entry: &Entry) -> Result<Option<String>, String> {
    let mut text = String::new();
    for name in entry.names() {
        let Some(part) = keychain.read(&name)? else {
            return Ok(None);
        };
        text.push_str(&part);
    }
    Ok(Some(text))
}

/// Whether `keychain` gives back what it is given. Some, such as KeePassXC, show no entry at all
/// while they are locked, instead of an error; then a missing entry means nothing.
///
/// # Errors
/// Why it cannot be relied on.
fn check_works(keychain: &dyn Keychain, entry: &Entry) -> Result<(), String> {
    const TEXT: &str = "test";
    // Another process may be checking as well.
    let name = format!("{}/test-{}", entry.id, std::process::id());
    let hint = "it does not show the entry; it may be locked. Unlock it and try again";
    keychain
        .write(&name, TEXT)
        .map_err(|why| format!("{hint} ({why})"))?;
    let back = keychain.read(&name);
    // One that stays behind holds nothing.
    let _ = keychain.remove(&name);
    if back?.as_deref() == Some(TEXT) {
        Ok(())
    } else {
        Err(String::from(hint))
    }
}

/// Removes the unused entries. Those that cannot be removed now stay on the list.
fn sweep(keychain: &dyn Keychain, meta: &mut Meta) {
    meta.unused
        .retain(|entry| entry.names().any(|name| keychain.remove(&name).is_err()));
}

/// Makes `bundle` the current entry, with `limits`. On an error the entry of `meta` still is.
fn commit(
    path: &Path,
    keychain: &dyn Keychain,
    meta: &mut Meta,
    bundle: &Bundle,
    limits: &Limits,
) -> Result<(), String> {
    let text = serde_json::to_string(bundle).map_err(|_| String::from("not JSON"))?;
    let parts = split(&text, keychain.max_len());
    let entry = Entry {
        id: new_id()?,
        parts: parts.len(),
    };
    meta.unused.push(entry.clone());
    write_meta(path, meta)?;
    let stored = entry
        .names()
        .zip(&parts)
        .try_for_each(|(name, part)| keychain.write(&name, part))
        .and_then(|()| read_entry(keychain, &entry))
        .and_then(|back| {
            if back.as_ref() == Some(&text) {
                Ok(())
            } else {
                Err(String::from("it did not give back what was stored"))
            }
        });
    if let Err(e) = stored {
        sweep(keychain, meta);
        let _ = write_meta(path, meta);
        return Err(e);
    }
    let mut next = meta.clone();
    next.unused.retain(|e| *e != entry);
    next.unused.extend(next.keychain.replace(entry));
    next.limits.clone_from(limits);
    write_meta(path, &next)?;
    *meta = next;
    if !meta.unused.is_empty() {
        sweep(keychain, meta);
        // Not saved, the entries are removed again next time.
        let _ = write_meta(path, meta);
    }
    Ok(())
}

/// Takes `moved` out of the plain file at `path`. What another program wrote there meanwhile
/// stays.
fn clear_plain(path: &Path, moved: &Values) -> Result<(), String> {
    let mut now: Values = read_json(path)?.unwrap_or_default();
    for (env, vars) in &mut now {
        vars.retain(|key, value| moved.get(env).and_then(|m| m.get(key)) != Some(value));
    }
    now.retain(|_, vars| !vars.is_empty());
    if !now.is_empty() {
        return write_json(path, &now);
    }
    match retried(|| std::fs::remove_file(path)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{} cannot be removed: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

impl Inner {
    fn new(path: Option<PathBuf>, keychain: KeychainChoice) -> Self {
        Self {
            path,
            keychain,
            meta: Meta::default(),
            bundle: None,
            plain: Values::new(),
            values: Values::new(),
            home: Home::Empty,
            refused: None,
            seen: BTreeSet::new(),
        }
    }

    /// Reads what other processes changed. The keychain is asked only for an entry not read yet.
    fn refresh(&mut self) {
        let result = self.read();
        if let Err(why) = result {
            self.values.clear();
            self.home = Home::Unavailable(why);
        }
        let seen = self.values.values().flatten();
        self.seen
            .extend(seen.map(|(key, value)| (key.clone(), value.clone())));
    }

    fn read(&mut self) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let mut tries = 0;
        loop {
            self.meta = read_meta(&path)?;
            self.plain = read_json(&path)?.unwrap_or_default();
            self.plain.retain(|_, vars| !vars.is_empty());
            let Some(entry) = self.meta.keychain.clone() else {
                self.bundle = None;
                self.values.clone_from(&self.plain);
                self.home = if self.plain.is_empty() {
                    Home::Empty
                } else {
                    let why = match (&self.keychain, &self.refused) {
                        (Err(why), _) => why.clone(),
                        (Ok(_), Some(why)) => format!("the system keychain failed: {why}"),
                        (Ok(_), None) => String::from("not moved to the system keychain yet"),
                    };
                    Home::File(why)
                };
                return Ok(());
            };
            if self.bundle.as_ref().is_none_or(|(e, _)| *e != entry) {
                self.bundle = None;
                let keychain = self.keychain.clone()?;
                let text = match read_entry(keychain.as_ref(), &entry) {
                    // The check may make a person unlock the keychain, so it is asked again.
                    Ok(None) => check_works(keychain.as_ref(), &entry)
                        .and_then(|()| read_entry(keychain.as_ref(), &entry)),
                    other => other,
                };
                let read = text.and_then(|text| {
                    text.map(|t| serde_json::from_str(&t))
                        .transpose()
                        .map_err(|_| String::from("the entry is damaged"))
                });
                match read {
                    Ok(Some(bundle)) => self.bundle = Some((entry, bundle)),
                    // Another process may have replaced the entry since the file was read.
                    _ if tries < 3 && read_meta(&path)?.keychain != Some(entry) => {
                        tries += 1;
                        continue;
                    }
                    Ok(None) => {
                        self.values.clear();
                        self.home = Home::Lost;
                        return Ok(());
                    }
                    Err(why) => return Err(why),
                }
            }
            let mut merged = self.bundle.clone().map(|(_, b)| b).unwrap_or_default();
            take_over(&mut merged, &self.plain);
            self.values = merged.values;
            self.home = Home::Keychain;
            return Ok(());
        }
    }

    /// Changes values and limits, and moves what the plain file holds to the keychain. The caller
    /// holds the file lock.
    fn change(&mut self, edit: impl Fn(&mut Values, &mut Limits)) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Err(String::from(
                "no config folder to keep secrets in (set APICRAFT_CONFIG_DIR)",
            ));
        };
        self.refresh();
        if let Some(why) = self.problem() {
            return Err(why);
        }
        let mut limits = self.meta.limits.clone();
        if let Ok(keychain) = self.keychain.clone() {
            let old = self.bundle.clone().map(|(_, b)| b);
            let mut bundle = old.clone().unwrap_or_default();
            take_over(&mut bundle, &self.plain);
            edit(&mut bundle.values, &mut limits);
            bundle.values.retain(|_, vars| !vars.is_empty());
            let done = if old.unwrap_or_default() == bundle {
                self.save_limits(&path, limits.clone())
            } else {
                commit(&path, keychain.as_ref(), &mut self.meta, &bundle, &limits)
            };
            match done {
                Ok(()) => {
                    self.refused = None;
                    // Just read back, so a keychain that fails from here on changes nothing.
                    self.bundle = self.meta.keychain.clone().map(|entry| (entry, bundle));
                    if self.meta.keychain.is_some() && !self.plain.is_empty() {
                        // Kept, the copies do no harm: they count as taken over.
                        self.refused = clear_plain(&path, &self.plain).err();
                    }
                    self.refresh();
                    return Ok(());
                }
                // Nothing was ever in the keychain, so the plain file is still complete.
                Err(why) if self.meta.keychain.is_none() => self.refused = Some(why),
                Err(why) => return Err(format!("nothing was changed: {why}")),
            }
        }
        let mut plain = self.plain.clone();
        limits.clone_from(&self.meta.limits);
        edit(&mut plain, &mut limits);
        if plain != self.plain {
            write_json(&path, &plain)?;
        }
        self.save_limits(&path, limits)?;
        self.refresh();
        Ok(())
    }

    /// Why the secrets cannot be read, when they cannot.
    fn problem(&self) -> Option<String> {
        match &self.home {
            Home::Unavailable(why) => Some(unavailable(why)),
            Home::Lost => Some(String::from(LOST)),
            Home::Empty | Home::File(_) | Home::Keychain => None,
        }
    }

    /// Gives up an entry the keychain does not have, so that new secrets can be stored. The store
    /// file keeps its name, for [`Self::take_back`]. Limits stay, as do values an older version left
    /// in the plain file. The caller holds the file lock.
    fn reset(&mut self) -> Result<(), String> {
        self.refresh();
        let (Home::Lost, Some(path)) = (&self.home, self.path.clone()) else {
            return Err(match self.problem() {
                Some(why) => format!("nothing was reset: {why}"),
                None => String::from("nothing was reset: no secrets of this collection are lost"),
            });
        };
        let keychain = self.keychain.clone()?;
        let mut next = self.meta.clone();
        if let Some(entry) = next.keychain.take() {
            // With only some parts left, it is damaged for good.
            let part = |name: String| matches!(keychain.read(&name), Ok(Some(_)));
            if entry.names().any(part) {
                next.unused.push(entry);
            } else {
                next.lost.push(entry);
            }
        }
        write_meta(&path, &next)?;
        self.meta = next;
        sweep(keychain.as_ref(), &mut self.meta);
        // Not saved, the entries are removed again next time.
        let _ = write_meta(&path, &self.meta);
        self.change(|_, _| {})
    }

    /// Takes back the values of entries that were given up and are there again, such as those of a
    /// password database that was not open. A secret stored meanwhile keeps its value. The caller
    /// holds the file lock.
    fn take_back(&mut self) -> Result<(), String> {
        self.refresh();
        let (None, Some(path), Ok(keychain)) =
            (self.problem(), self.path.clone(), self.keychain.clone())
        else {
            return Ok(());
        };
        let mut bundle = self.bundle.clone().map(|(_, b)| b).unwrap_or_default();
        let mut found = Vec::new();
        for entry in &self.meta.lost {
            let text = read_entry(keychain.as_ref(), entry).ok().flatten();
            let Some(old) = text.and_then(|t| serde_json::from_str::<Bundle>(&t).ok()) else {
                continue;
            };
            for (env, vars) in old.values {
                let now = bundle.values.entry(env).or_default();
                for (key, value) in vars {
                    now.entry(key).or_insert(value);
                }
            }
            found.push(entry.clone());
        }
        if found.is_empty() {
            return Ok(());
        }
        let limits = self.meta.limits.clone();
        commit(&path, keychain.as_ref(), &mut self.meta, &bundle, &limits)?;
        // Only now are the old entries not needed any more.
        self.meta.lost.retain(|entry| !found.contains(entry));
        self.meta.unused.extend(found);
        write_meta(&path, &self.meta)?;
        sweep(keychain.as_ref(), &mut self.meta);
        // Not saved, the entries are removed again next time.
        let _ = write_meta(&path, &self.meta);
        self.refresh();
        Ok(())
    }

    fn save_limits(&mut self, path: &Path, limits: Limits) -> Result<(), String> {
        if limits == self.meta.limits {
            return Ok(());
        }
        let next = Meta {
            limits,
            ..self.meta.clone()
        };
        write_meta(path, &next)?;
        self.meta = next;
        Ok(())
    }
}

/// What a person can do when the keychain has lost the secrets.
const LOST: &str = "the secrets of this collection are not in the system keychain: it was reset, \
    APICraft's config folder was copied from another computer, or the secrets are in another \
    password database that is not open. If there is one, open it and then this collection again. \
    To start again without them, choose Start again in the Environments window or run \
    `apicraft-cli secrets <collection> reset`, then enter the secrets again";

fn unavailable(why: &str) -> String {
    format!(
        "the secrets of this collection are in the system keychain, which cannot be used: {why}"
    )
}

/// The secrets of one collection. Clones share them.
#[derive(Clone)]
pub struct SecretStore {
    inner: Arc<Mutex<Inner>>,
}

impl Default for SecretStore {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::new(None, Err(String::new())))),
        }
    }
}

/// Leaves the values out.
impl fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretStore").finish_non_exhaustive()
    }
}

impl SecretStore {
    /// The secrets of the collection at `root` (none can be kept without a config folder).
    #[must_use]
    pub fn for_root(root: &Path, keychain: KeychainChoice) -> Self {
        Self::open(collection_file("secrets", root), keychain)
    }

    /// Secrets whose plain file is `path` (tests, portable setups).
    #[must_use]
    pub fn at(path: PathBuf, keychain: KeychainChoice) -> Self {
        Self::open(Some(path), keychain)
    }

    fn open(path: Option<PathBuf>, keychain: KeychainChoice) -> Self {
        let store = Self {
            inner: Arc::new(Mutex::new(Inner::new(path, keychain))),
        };
        let movable = {
            let mut inner = store.lock();
            inner.refresh();
            inner.keychain.is_ok() && !inner.plain.is_empty() && inner.problem().is_none()
        };
        if movable && let Err(why) = store.change(|_, _| {}) {
            store.lock().refused = Some(why);
        }
        let given_up = !store.lock().meta.lost.is_empty();
        if given_up {
            // Not taken back now, they are the next time.
            let _ = store.locked(Inner::take_back);
        }
        store
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(&self, edit: impl Fn(&mut Values, &mut Limits)) -> Result<(), String> {
        self.locked(|inner| inner.change(edit))
    }

    /// Runs `work` while no other process changes the secrets.
    fn locked(&self, work: impl FnOnce(&mut Inner) -> Result<(), String>) -> Result<(), String> {
        let path = self.lock().path.clone();
        // Before the mutex, so that whoever only reads does not wait for another process.
        let _lock = path
            .as_deref()
            .map(|p| lock_file(p, LOCK_WAIT, "secrets"))
            .transpose()
            .map_err(|e| e.to_string())?;
        work(&mut self.lock())
    }

    /// Starts again after the keychain has lost the secrets, with none stored. Their limits to
    /// some hosts stay. Should the keychain show them again later, they are taken back when the
    /// collection is opened.
    ///
    /// # Errors
    /// Fails, and changes nothing, unless the status is `lost`.
    pub fn reset(&self) -> Result<(), EngineError> {
        self.locked(Inner::reset).map_err(EngineError::Other)
    }

    /// Reads what other processes changed.
    pub(crate) fn refresh(&self) {
        self.lock().refresh();
    }

    /// Every value known since the store was opened, by name, across environments.
    #[must_use]
    pub fn all(&self) -> Vec<(String, String)> {
        let seen = self.lock().seen.clone();
        seen.into_iter()
            .flat_map(|(key, value)| oauth::hidden_values(key, value))
            .collect()
    }

    /// The secrets of environment `env`, by name.
    #[must_use]
    pub fn get(&self, env: &str) -> BTreeMap<String, String> {
        let mut vars = self.lock().values.get(env).cloned().unwrap_or_default();
        vars.retain(|key, _| !key.starts_with(oauth::PREFIX));
        vars
    }

    /// What is kept for `env` under names that start with `prefix`, by the rest of the name.
    /// These are no variables.
    pub(crate) fn reserved(&self, env: &str, prefix: &str) -> BTreeMap<String, String> {
        let inner = self.lock();
        let vars = inner.values.get(env).into_iter().flatten();
        vars.filter_map(|(key, value)| {
            let name = key.strip_prefix(prefix)?;
            Some((name.to_string(), value.clone()))
        })
        .collect()
    }

    /// Waits until nobody else, in any process, is getting a token for this collection.
    pub(crate) fn lock_tokens(&self, wait: Duration) -> Result<Option<std::fs::File>, EngineError> {
        let path = self.lock().path.clone();
        path.map(|p| lock_file(&p.with_extension("oauth.json"), wait, "tokens"))
            .transpose()
    }

    /// Waits until nobody else, in any process, changes the environments of this collection. The
    /// lock is taken before that of the secrets, and is no file in the collection.
    pub(crate) fn lock_environments(&self) -> Result<Option<std::fs::File>, EngineError> {
        let path = self.lock().path.clone();
        let lock =
            path.map(|p| lock_file(&p.with_extension("env.json"), LOCK_WAIT, "environments"));
        match lock.transpose() {
            // Where nothing can be written to the config folder, environments still can be changed.
            Err(EngineError::Io(_)) => Ok(None),
            other => other,
        }
    }

    /// Stores and forgets secrets of `env` in one step.
    ///
    /// # Errors
    /// Fails when the store cannot be changed; nothing is changed then.
    pub(crate) fn update(
        &self,
        env: &str,
        set: &[(String, String)],
        remove: &[String],
    ) -> Result<(), EngineError> {
        self.change(|values, limits| {
            let vars = values.entry(env.to_string()).or_default();
            for key in remove {
                vars.remove(key);
                set_limit(limits, env, key, &[]);
            }
            vars.extend(set.iter().cloned());
            values.retain(|_, vars| !vars.is_empty());
        })
        .map_err(EngineError::Other)
    }

    /// Stores a secret. Its limit to some hosts, if it has one, stays.
    ///
    /// # Errors
    /// Fails when it cannot be stored; nothing is changed then.
    pub fn set(&self, env: &str, key: &str, value: &str) -> Result<(), EngineError> {
        self.update(env, &[(key.to_string(), value.to_string())], &[])
    }

    /// Forgets a secret and its limit.
    ///
    /// # Errors
    /// Fails when the store cannot be changed.
    pub fn remove(&self, env: &str, key: &str) -> Result<(), EngineError> {
        self.update(env, &[], &[key.to_string()])
    }

    /// The hosts a secret may go to; empty for any.
    #[must_use]
    pub fn hosts(&self, env: &str, key: &str) -> Vec<String> {
        let inner = self.lock();
        let hosts = inner.meta.limits.get(env).and_then(|keys| keys.get(key));
        hosts.cloned().unwrap_or_default()
    }

    /// Limits a secret to `hosts`; an empty list removes the limit.
    ///
    /// # Errors
    /// Fails when the store cannot be changed.
    pub fn limit(&self, env: &str, key: &str, hosts: &[String]) -> Result<(), EngineError> {
        self.change(|_, limits| set_limit(limits, env, key, hosts))
            .map_err(EngineError::Other)
    }

    /// Every secret with a limit, whether or not it has a value.
    #[must_use]
    pub fn limits(&self) -> Vec<SecretLimit> {
        let inner = self.lock();
        let mut out = Vec::new();
        for (env, keys) in &inner.meta.limits {
            out.extend(keys.iter().map(|(key, hosts)| SecretLimit {
                environment: env.clone(),
                key: key.clone(),
                hosts: hosts.clone(),
            }));
        }
        out
    }

    /// Why the secrets cannot be read, when they cannot.
    #[must_use]
    pub fn problem(&self) -> Option<String> {
        self.lock().problem()
    }

    #[must_use]
    pub fn status(&self) -> SecretStatus {
        let limits = self.limits();
        let inner = self.lock();
        let count = inner.values.values().map(BTreeMap::len).sum();
        let file = inner
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let (store, message, warning) = match &inner.home {
            Home::Empty => ("empty", String::from("No secrets are stored."), false),
            Home::Keychain => match &inner.refused {
                None => (
                    "keychain",
                    String::from("Secrets are in the system keychain."),
                    false,
                ),
                Some(why) => (
                    "keychain",
                    format!(
                        "Secrets are in the system keychain, but copies are still in a plain \
                         text file: {why}"
                    ),
                    true,
                ),
            },
            Home::File(why) => (
                "file",
                format!("Secrets are in a plain text file, {file}: {why}."),
                true,
            ),
            Home::Lost => ("lost", String::from(LOST), true),
            Home::Unavailable(why) => ("unavailable", unavailable(why), true),
        };
        SecretStatus {
            store,
            message,
            warning,
            count,
            limits,
        }
    }
}

fn set_limit(limits: &mut Limits, env: &str, key: &str, hosts: &[String]) {
    let keys = limits.entry(env.to_string()).or_default();
    if hosts.is_empty() {
        keys.remove(key);
    } else {
        keys.insert(key.to_string(), hosts.to_vec());
    }
    limits.retain(|_, keys| !keys.is_empty());
}

#[cfg(test)]
pub(crate) mod tests;
