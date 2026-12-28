//! Where cookies live: one file per collection in the user's config folder, with a separate jar
//! for each environment, so a session on production is never sent while another environment (and
//! its agent policy) is active. Nothing is ever written into the collection.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use apicraft_core::interpolate;
use apicraft_http::{
    CookieJar, CookieOrigin, PreparedRequest, SendHooks, SocketPlan, StreamLimits, StreamNews,
    set_cookie_pair, unix_now,
};
use serde::{Deserialize, Serialize};

use crate::agent::BLOCKED;
use crate::{Approval, EngineError, Live, MASK, SecretRules, SendGuard, store};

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

/// How long a change waits for another process that is changing the same file.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(5);
const LOCK_POLL: Duration = Duration::from_millis(10);

/// Runs `action` again for a short while when it fails: on Windows a virus scanner or another
/// process may hold a file for a moment.
pub(crate) fn retried<T>(mut action: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    for _ in 0..20 {
        match action() {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(LOCK_POLL);
            }
            other => return other,
        }
    }
    action()
}

/// Waits until no other process, and no other session of this one, changes the file of `what`
/// (cookies, secrets) at `path`. The lock is the operating system's, on a file next to it, and lasts as long as the
/// returned handle: a process that dies gives it up.
pub(crate) fn lock_file(path: &Path, wait: Duration, what: &str) -> Result<File, EngineError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(EngineError::Io)?;
    }
    let file = retried(|| {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))
    })
    .map_err(EngineError::Io)?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if started.elapsed() >= wait => {
                return Err(EngineError::Other(format!(
                    "{what} were not changed: another APICraft process is changing them; try again"
                )));
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(LOCK_POLL),
            // Some network drives have no locks; the file is still replaced in one step.
            Err(TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => {
                return Ok(file);
            }
            Err(TryLockError::Error(e)) => return Err(EngineError::Io(e)),
        }
    }
}

impl Inner {
    /// Reads the file again: the desktop app, the CLI and an agent's MCP server may all have the
    /// collection open. When it cannot be read, the cookies stay as they were.
    fn refresh(&mut self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        match retried(|| std::fs::read_to_string(path)) {
            // A damaged file is an empty jar; the user can only lose sessions by it.
            Ok(text) => self.file = serde_json::from_str(&text).unwrap_or_default(),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                ) =>
            {
                self.file = CookieFile::default();
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    /// Writes the file; the caller holds its lock.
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
        let _ = inner.refresh();
        inner
    }

    /// Reads the file, lets `change` edit it, and writes it when `change` says it did, all
    /// without another process or session in between.
    fn change<R>(
        &self,
        wait: Duration,
        change: impl FnOnce(&mut CookieFile) -> (R, bool),
    ) -> Result<R, EngineError> {
        let path = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .path
            .clone();
        // Before the mutex, so that whoever only reads does not wait for another process.
        let _lock = path
            .as_deref()
            .map(|p| lock_file(p, wait, "cookies"))
            .transpose()?;
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        // Never save over a file that could not be read.
        inner.refresh().map_err(EngineError::Io)?;
        let (result, changed) = change(&mut inner.file);
        if changed {
            inner.save()?;
        }
        Ok(result)
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.lock().file.enabled
    }

    /// Turns cookies on or off. Stored cookies stay until they are cleared.
    ///
    /// # Errors
    /// Fails when the file cannot be read or written, or another process keeps it locked
    /// for `wait`.
    pub fn set_enabled(&self, enabled: bool, wait: Duration) -> Result<(), EngineError> {
        self.change(wait, |file| {
            file.enabled = enabled;
            ((), true)
        })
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
    /// Fails when the file cannot be read or written, or another process keeps it locked
    /// for `wait`.
    pub fn clear(
        &self,
        env: &str,
        domain: Option<&str>,
        name: Option<&str>,
        wait: Duration,
    ) -> Result<usize, EngineError> {
        self.change(wait, |file| {
            let Some(jar) = file.environments.get_mut(env) else {
                return (0, false);
            };
            let removed = jar.clear(domain, name);
            if jar.is_empty() {
                file.environments.remove(env);
            }
            (removed, true)
        })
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
        let stored = self.change(LOCK_WAIT, |file| {
            // Read again under the lock: cookies turned off meanwhile stay off.
            if !file.enabled {
                return ((), false);
            }
            let now = unix_now();
            let jar = file.environments.entry(env.to_string()).or_default();
            let mut changed = false;
            for header in set_cookie {
                changed |= jar.store(origin, header, now);
            }
            ((), changed)
        });
        if let Err(e) = stored {
            // The response is still good; only the next request may miss the cookies.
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

/// `values` as [`crate::Redactor`] takes them.
pub(crate) fn labelled(values: &[(String, String)]) -> Vec<(String, String)> {
    values
        .iter()
        .map(|(name, value)| (format!("cookie:{name}"), value.clone()))
        .collect()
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

/// A `Cookie` header with every value replaced, whatever its length.
pub(crate) fn redact_cookie(header: &str) -> String {
    header
        .split(';')
        .map(|pair| redact_set_cookie(pair.trim()))
        .collect::<Vec<_>>()
        .join("; ")
}

/// What one run does about cookies and redirects while its request is on the wire.
pub(crate) struct RunHooks<'a> {
    pub cookies: &'a CookieStore,
    pub env: &'a str,
    pub guard: Option<&'a SendGuard>,
    pub origin: &'a str,
    /// Which secrets may go to which hosts.
    pub secrets: &'a SecretRules,
    pub live: &'a Live,
    /// The request, and the variables that filled it in.
    pub request: &'a PreparedRequest,
    pub vars: &'a BTreeMap<String, String>,
    /// Cookies sent to and set by every server the run talked to.
    pub seen: RefCell<Vec<(String, String)>>,
    /// Whether a person approved the last request.
    pub approved: Cell<bool>,
    /// The approvals a person gave for redirects.
    pub approvals: RefCell<Vec<Approval>>,
}

impl SendHooks for RunHooks<'_> {
    fn allow_redirect(&self, next: &PreparedRequest, same_origin: bool) -> Result<(), String> {
        self.secrets
            .check(next)
            .map_err(|why| format!("redirect not followed: {why}"))?;
        let Some(guard) = self.guard else {
            return Ok(());
        };
        let approved = self.approved.get() && same_origin;
        let seen = self.seen.borrow().clone();
        let approval = guard
            .check_redirect(next, self.origin, approved, &seen)
            .map_err(|why| format!("{BLOCKED}redirect refused: {why}"))?;
        self.approved.set(approved || approval.is_some());
        self.approvals.borrow_mut().extend(approval);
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

    fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.live.cancel)
    }

    fn stream_limits(&self) -> StreamLimits {
        self.live.limits
    }

    fn stream_news(&self, news: StreamNews) {
        // One event may have half a secret, which only the whole stream shows. So an agent gets
        // the events when the stream is over.
        if self.guard.is_none()
            && let Some(sink) = &self.live.sink
        {
            sink(news);
        }
    }

    fn next_message(&self) -> Option<String> {
        // What an agent sends was checked, and approved if need be, before the socket opened.
        if self.guard.is_some() {
            return None;
        }
        loop {
            let written = self
                .live
                .outbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front()?;
            let text = interpolate(&written, self.vars);
            let mut request = self.request.clone();
            request.socket = Some(SocketPlan {
                messages: vec![text.clone()],
                ..SocketPlan::default()
            });
            match self.secrets.check(&request) {
                Ok(()) => return Some(text),
                Err(why) => self.stream_news(StreamNews::NotSent(why)),
            }
        }
    }
}
