//! The operating system's keychain: Windows Credential Manager, macOS Keychain, or the Secret
//! Service (GNOME Keyring, KWallet, KeePassXC) on Linux and other Unix systems.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keyring_core::{CredentialStore, Error, Result as KeyringResult};

/// The environment variable that keeps secrets in the config folder when set to `file`.
pub const SECRET_STORE_VAR: &str = "APICRAFT_SECRET_STORE";
/// The service name of every entry.
const SERVICE: &str = "APICraft";
/// How long the keychain may take: a person may have to unlock it first.
const WAIT: Duration = Duration::from_secs(60);

/// Named texts kept by the system for this user. Errors say what went wrong and never contain a
/// stored text.
pub trait Keychain: fmt::Debug + Send + Sync {
    /// The longest text one entry holds, in UTF-16 units.
    fn max_len(&self) -> usize;

    /// The text of the entry `name`, or none when there is no such entry.
    ///
    /// # Errors
    /// Why the keychain could not answer.
    fn read(&self, name: &str) -> Result<Option<String>, String>;

    /// # Errors
    /// Why the text was not stored.
    fn write(&self, name: &str, text: &str) -> Result<(), String>;

    /// Removes the entry `name`; that it does not exist is no error.
    ///
    /// # Errors
    /// Why the entry may still be there.
    fn remove(&self, name: &str) -> Result<(), String>;
}

/// A keychain to use, or why there is none and secrets stay in the config folder.
pub type KeychainChoice = Result<Arc<dyn Keychain>, String>;

/// The system's keychain, unless [`SECRET_STORE_VAR`] turns it off. Nothing is opened yet.
///
/// # Errors
/// Why the keychain is not used.
pub fn system_keychain() -> KeychainChoice {
    if std::env::var(SECRET_STORE_VAR).is_ok_and(|v| v.trim().eq_ignore_ascii_case("file")) {
        return Err(format!("{SECRET_STORE_VAR} is set to file"));
    }
    Ok(Arc::new(SystemKeychain::default()))
}

enum Job {
    Read(String),
    Write(String, String),
    Remove(String),
}

type Answer = Result<Option<String>, String>;
/// A job, and where its answer goes.
type Order = (Job, Sender<Answer>);

/// Every call runs on one thread of its own: Windows does not order calls from several threads,
/// and a keychain that waits for a person must not block APICraft for ever.
#[derive(Default)]
pub struct SystemKeychain {
    worker: Mutex<Option<Sender<Order>>>,
    /// Set while the thread works, also after the caller gave up waiting.
    busy: Arc<AtomicBool>,
}

impl fmt::Debug for SystemKeychain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemKeychain").finish_non_exhaustive()
    }
}

#[cfg(windows)]
fn open_store() -> KeyringResult<Arc<CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

#[cfg(target_os = "macos")]
fn open_store() -> KeyringResult<Arc<CredentialStore>> {
    Ok(apple_native_keyring_store::keychain::Store::new()?)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_store() -> KeyringResult<Arc<CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

/// What to tell the user. Some errors hold the stored bytes, so only known-safe text is used.
fn describe(error: &Error) -> String {
    match error {
        Error::PlatformFailure(e) | Error::NoStorageAccess(e) => e.to_string(),
        Error::NoEntry => String::from("the entry does not exist"),
        Error::TooLong(_, limit) => format!("the text is longer than the limit of {limit}"),
        Error::Ambiguous(_) => String::from("the entry exists more than once"),
        Error::BadEncoding(_) | Error::BadDataFormat(..) | Error::BadStoreFormat(_) => {
            String::from("the entry is damaged")
        }
        _ => String::from("the keychain refused the request"),
    }
}

fn perform(store: &CredentialStore, job: Job) -> Answer {
    let entry = |name: &str| store.build(SERVICE, name, None);
    let done = match job {
        Job::Read(name) => entry(&name).and_then(|e| e.get_password()).map(Some),
        Job::Write(name, text) => entry(&name)
            .and_then(|e| e.set_password(&text))
            .map(|()| None),
        Job::Remove(name) => entry(&name)
            .and_then(|e| e.delete_credential())
            .map(|()| None),
    };
    match done {
        Err(Error::NoEntry) => Ok(None),
        other => other.map_err(|e| describe(&e)),
    }
}

fn work(jobs: &Receiver<Order>, busy: &AtomicBool) {
    let mut store: Option<Arc<CredentialStore>> = None;
    while let Ok((job, reply)) = jobs.recv() {
        // Opened again after a failure: the service may have started meanwhile.
        let opened = match store.take() {
            Some(open) => Ok(open),
            None => open_store().map_err(|e| describe(&e)),
        };
        let answer = opened.and_then(|open| {
            let answer = perform(open.as_ref(), job);
            if answer.is_ok() {
                store = Some(open);
            }
            answer
        });
        busy.store(false, Ordering::SeqCst);
        let _ = reply.send(answer);
    }
}

impl SystemKeychain {
    fn ask(&self, job: Job) -> Answer {
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if self.busy.load(Ordering::SeqCst) {
            return Err(String::from("it has not answered an earlier request yet"));
        }
        let jobs = match worker.take() {
            Some(jobs) => jobs,
            None => {
                let (jobs, queue) = channel();
                let busy = Arc::clone(&self.busy);
                std::thread::Builder::new()
                    .name(String::from("apicraft-keychain"))
                    .spawn(move || work(&queue, &busy))
                    .map_err(|e| e.to_string())?;
                jobs
            }
        };
        let (reply, answer) = channel();
        self.busy.store(true, Ordering::SeqCst);
        // Without the thread (it died), the next call starts another.
        let answer = match jobs.send((job, reply)) {
            Ok(()) => answer.recv_timeout(WAIT),
            Err(_) => Err(RecvTimeoutError::Disconnected),
        };
        match answer {
            Ok(answer) => {
                *worker = Some(jobs);
                answer
            }
            Err(RecvTimeoutError::Timeout) => {
                *worker = Some(jobs);
                Err(format!("it did not answer within {} s", WAIT.as_secs()))
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.busy.store(false, Ordering::SeqCst);
                Err(String::from("the call to it failed"))
            }
        }
    }
}

impl Keychain for SystemKeychain {
    fn max_len(&self) -> usize {
        // A Windows credential holds 2560 bytes, and its text is stored as UTF-16.
        if cfg!(windows) { 1200 } else { usize::MAX }
    }

    fn read(&self, name: &str) -> Result<Option<String>, String> {
        self.ask(Job::Read(name.to_string()))
    }

    fn write(&self, name: &str, text: &str) -> Result<(), String> {
        self.ask(Job::Write(name.to_string(), text.to_string()))
            .map(|_| ())
    }

    fn remove(&self, name: &str) -> Result<(), String> {
        self.ask(Job::Remove(name.to_string())).map(|_| ())
    }
}
