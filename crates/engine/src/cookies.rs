//! Where cookies live: one file per collection in the user's config folder, with a separate jar
//! for each environment, so a session on production is never sent while another environment (and
//! its agent policy) is active. Nothing is ever written into the collection.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use apicraft_http::{
    CookieJar, CookieOrigin, PreparedRequest, SendHooks, percent_decode, set_cookie_pair, unix_now,
};
use serde::{Deserialize, Serialize};

use crate::{EngineError, MASK, SendGuard, store};

/// The contents of a cookie file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct CookieFile {
    /// Off: cookies are neither sent nor stored.
    enabled: bool,
    /// One jar per environment; the empty name is "no environment".
    environments: BTreeMap<String, CookieJar>,
}

impl Default for CookieFile {
    fn default() -> Self {
        Self {
            enabled: true,
            environments: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// None keeps the cookies in memory (no config folder, or no collection open).
    path: Option<PathBuf>,
    file: CookieFile,
}

impl Inner {
    /// Reads the file again: the desktop app, the CLI and an agent's MCP server may all have the
    /// collection open.
    fn refresh(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        match std::fs::read_to_string(path) {
            // A damaged file is an empty jar; the user can only lose sessions by it.
            Ok(text) => self.file = serde_json::from_str(&text).unwrap_or_default(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.file = CookieFile::default();
            }
            Err(_) => {}
        }
    }

    fn save(&self) -> Result<(), EngineError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let text =
            serde_json::to_string(&self.file).map_err(|e| EngineError::Other(e.to_string()))?;
        store::write_private(path, &text)
    }
}

/// The cookies of one collection. Clones share the same jars, so a run on a worker thread and
/// the session see each other's cookies.
#[derive(Clone, Default)]
pub struct CookieStore {
    inner: Arc<Mutex<Inner>>,
}

impl fmt::Debug for CookieStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieStore").finish_non_exhaustive()
    }
}

/// A cookie as `cookies.list` shows it.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct CookieView {
    pub name: String,
    /// Masked unless revealed.
    pub value: String,
    pub domain: String,
    /// Sent to `domain` alone, not to its subdomains.
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Seconds since the Unix epoch; none for a session cookie.
    pub expires: Option<u64>,
}

/// Leaves the value out, which may be revealed.
impl fmt::Debug for CookieView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieView")
            .field("name", &self.name)
            .field("domain", &self.domain)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl CookieStore {
    /// The cookies of the collection at `root`.
    #[must_use]
    pub fn for_root(root: &Path) -> Self {
        match store::collection_file("cookies", root) {
            Some(path) => Self::at(path),
            None => Self::default(),
        }
    }

    /// Cookies kept in the file `path` (tests, portable setups).
    #[must_use]
    pub fn at(path: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                path: Some(path),
                file: CookieFile::default(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.refresh();
        inner
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.lock().file.enabled
    }

    /// Turns cookies on or off. Stored cookies stay until they are cleared.
    ///
    /// # Errors
    /// Fails when the file cannot be written.
    pub fn set_enabled(&self, enabled: bool) -> Result<(), EngineError> {
        let mut inner = self.lock();
        inner.file.enabled = enabled;
        inner.save()
    }

    /// The cookies of environment `env`, sorted by domain, path and name.
    #[must_use]
    pub fn list(&self, env: &str, reveal: bool) -> Vec<CookieView> {
        let inner = self.lock();
        let mut out: Vec<CookieView> = inner
            .file
            .environments
            .get(env)
            .into_iter()
            .flat_map(|jar| jar.iter(unix_now()))
            .map(|c| CookieView {
                name: c.name.clone(),
                value: if reveal {
                    c.value.clone()
                } else {
                    String::from(MASK)
                },
                domain: c.domain.clone(),
                host_only: c.host_only,
                path: c.path.clone(),
                secure: c.secure,
                http_only: c.http_only,
                expires: c.expires,
            })
            .collect();
        out.sort_by(|a, b| (&a.domain, &a.path, &a.name).cmp(&(&b.domain, &b.path, &b.name)));
        out
    }

    /// Removes cookies of environment `env`: all, or those of one domain or name.
    ///
    /// # Errors
    /// Fails when the file cannot be written.
    pub fn clear(
        &self,
        env: &str,
        domain: Option<&str>,
        name: Option<&str>,
    ) -> Result<usize, EngineError> {
        let mut inner = self.lock();
        let Some(jar) = inner.file.environments.get_mut(env) else {
            return Ok(0);
        };
        let removed = jar.clear(domain, name);
        if jar.is_empty() {
            inner.file.environments.remove(env);
        }
        inner.save()?;
        Ok(removed)
    }

    /// Every cookie of every environment, by name, for redaction.
    pub(crate) fn values(&self) -> Vec<(String, String)> {
        self.lock()
            .file
            .environments
            .values()
            // Expired ones too: their values may still be in a variable or the history.
            .flat_map(|jar| jar.iter(0))
            .map(|c| (c.name.clone(), c.value.clone()))
            .collect()
    }

    /// The cookies a request to `origin` sends, by name; none when cookies are off.
    pub(crate) fn header(&self, env: &str, origin: &CookieOrigin) -> Vec<(String, String)> {
        let inner = self.lock();
        if !inner.file.enabled {
            return Vec::new();
        }
        inner
            .file
            .environments
            .get(env)
            .into_iter()
            .flat_map(|jar| jar.matching(origin, unix_now()))
            .map(|c| (c.name.clone(), c.value.clone()))
            .collect()
    }

    fn store(&self, env: &str, origin: &CookieOrigin, set_cookie: &[String]) {
        let mut inner = self.lock();
        if !inner.file.enabled {
            return;
        }
        let now = unix_now();
        let jar = inner.file.environments.entry(env.to_string()).or_default();
        let mut changed = false;
        for header in set_cookie {
            changed |= jar.store(origin, header, now);
        }
        if changed && let Err(e) = inner.save() {
            // The cookies still work in this session; only the next one misses them.
            eprintln!("apicraft: could not save cookies: {e}");
        }
    }
}

/// The names of `pairs` as a `Cookie` header with every value masked.
pub(crate) fn masked_header(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(name, _)| format!("{name}={MASK}"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// `values` as [`crate::redact`] takes them, with the other spellings a server may echo:
/// without quotes, and percent-decoded.
pub(crate) fn redactions(values: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = BTreeSet::new();
    for (name, value) in values {
        let bare = value.trim_matches('"');
        for spelling in [value.clone(), bare.to_string(), percent_decode(bare)] {
            out.insert((format!("cookie:{name}"), spelling));
        }
    }
    out.into_iter().collect()
}

/// A `Set-Cookie` header with its value replaced, whatever its length.
pub(crate) fn redact_set_cookie(header: &str) -> String {
    match set_cookie_pair(header) {
        Some((name, _)) => {
            let attributes = header.find(';').map_or("", |i| &header[i..]);
            format!("{name}=[secret:cookie:{name}]{attributes}")
        }
        None => String::from("[secret:cookie]"),
    }
}

/// What one run does about cookies and redirects while its request is on the wire.
pub(crate) struct RunHooks<'a> {
    pub cookies: &'a CookieStore,
    pub env: &'a str,
    pub guard: Option<&'a SendGuard>,
    pub origin: &'a str,
    /// Cookies sent to and set by every server the run talked to.
    pub seen: RefCell<Vec<(String, String)>>,
    /// Whether a person approved the last request.
    pub approved: Cell<bool>,
}

impl SendHooks for RunHooks<'_> {
    fn allow_redirect(&self, next: &PreparedRequest, same_origin: bool) -> Result<(), String> {
        let Some(guard) = self.guard else {
            return Ok(());
        };
        let approved = self.approved.get() && same_origin;
        let seen = self.seen.borrow().clone();
        self.approved
            .set(guard.check_redirect(next, self.origin, approved, &seen)?);
        Ok(())
    }

    fn cookie_header(&self, origin: &CookieOrigin) -> Option<String> {
        let pairs = self.cookies.header(self.env, origin);
        if pairs.is_empty() {
            return None;
        }
        let header = pairs
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        self.seen.borrow_mut().extend(pairs);
        Some(header)
    }

    fn store_cookies(&self, origin: &CookieOrigin, set_cookie: &[String]) {
        // Refused cookies are remembered as well: their values are secrets all the same.
        self.seen.borrow_mut().extend(
            set_cookie
                .iter()
                .filter_map(|h| set_cookie_pair(h))
                .map(|(name, value)| (name.to_string(), value.to_string())),
        );
        self.cookies.store(self.env, origin, set_cookie);
    }
}
