//! Files on disk: safe paths inside a collection, request file names, and the secret store.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::EngineError;

/// `relative` joined to `root`, refusing absolute paths and `..` so no command can reach outside
/// the collection.
pub fn safe_join(root: &Path, relative: &Path) -> Result<PathBuf, EngineError> {
    let mut out = root.to_path_buf();
    for comp in relative.components() {
        match comp {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => {
                return Err(EngineError::InvalidPath(relative.display().to_string()));
            }
        }
    }
    Ok(out)
}

/// A file name for a request called `name`: characters that some systems refuse are replaced.
#[must_use]
pub fn file_stem_for(name: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim().to_string();
    if cleaned.is_empty() {
        String::from("request")
    } else {
        cleaned
    }
}

/// A path in `dir` for `<stem>.bru` that no file uses yet: `stem.bru`, `stem (2).bru`, …
#[must_use]
pub fn free_file(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.bru"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}).bru")))
        .find(|p| !p.exists())
        .unwrap_or(first)
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var("APICRAFT_CONFIG_DIR") {
        return Some(dir);
    }
    if cfg!(windows) {
        return var("APPDATA").map(|d| d.join("APICraft"));
    }
    if cfg!(target_os = "macos") {
        return var("HOME").map(|h| h.join("Library/Application Support/APICraft"));
    }
    var("XDG_CONFIG_HOME")
        .map(|d| d.join("apicraft"))
        .or_else(|| var("HOME").map(|h| h.join(".config/apicraft")))
}

/// A stable short key for a collection root (FNV-1a of its canonical path).
fn root_key(root: &Path) -> String {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in canonical.to_string_lossy().bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The file for the collection at `root` in the config folder's `kind` folder.
pub(crate) fn collection_file(kind: &str, root: &Path) -> Option<PathBuf> {
    config_dir().map(|d| d.join(kind).join(format!("{}.json", root_key(root))))
}

/// Writes `text` to `path`, readable by the user alone. The file is replaced in one step, so
/// another process never reads half of it.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), EngineError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(EngineError::Io)?;
    }
    let tmp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = std::fs::write(&tmp, "")
        .and_then(|()| {
            restrict_permissions(&tmp);
            std::fs::write(&tmp, text)
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(EngineError::Io)
}

/// Secret values (`vars:secret`), kept in the user's config folder and never in the collection,
/// so they never reach Git. One JSON file per collection: environment → name → value.
#[derive(Debug, Clone, Default)]
pub struct SecretStore {
    path: Option<PathBuf>,
    values: BTreeMap<String, BTreeMap<String, String>>,
}

impl SecretStore {
    /// The store of the collection at `root` (empty when the user has no config folder).
    #[must_use]
    pub fn for_root(root: &Path) -> Self {
        let path = collection_file("secrets", root);
        let values = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self { path, values }
    }

    /// A store kept in the file `path` (tests, portable setups).
    #[must_use]
    pub fn at(path: PathBuf, _root: &Path) -> Self {
        let values = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self {
            path: Some(path),
            values,
        }
    }

    /// Every secret, by name, across environments.
    #[must_use]
    pub fn all(&self) -> Vec<(String, String)> {
        self.values
            .values()
            .flat_map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())))
            .collect()
    }

    #[must_use]
    pub fn get(&self, env: &str) -> BTreeMap<String, String> {
        self.values.get(env).cloned().unwrap_or_default()
    }

    pub fn set(&mut self, env: &str, key: &str, value: &str) -> Result<(), EngineError> {
        self.values
            .entry(env.to_string())
            .or_default()
            .insert(key.to_string(), value.to_string());
        self.save()
    }

    pub fn remove(&mut self, env: &str, key: &str) -> Result<(), EngineError> {
        if let Some(map) = self.values.get_mut(env) {
            map.remove(key);
        }
        self.save()
    }

    fn save(&self) -> Result<(), EngineError> {
        let Some(path) = &self.path else {
            return Err(EngineError::Other(String::from(
                "no config folder to keep secrets in (set APICRAFT_CONFIG_DIR)",
            )));
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(EngineError::Io)?;
        }
        let text = serde_json::to_string_pretty(&self.values)
            .map_err(|e| EngineError::Other(e.to_string()))?;
        std::fs::write(path, text).map_err(EngineError::Io)?;
        restrict_permissions(path);
        Ok(())
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_paths_outside_the_collection() {
        let root = Path::new("/c");
        assert!(safe_join(root, Path::new("a/b.bru")).is_ok());
        assert!(safe_join(root, Path::new("../x.bru")).is_err());
        assert!(safe_join(root, Path::new("/etc/passwd")).is_err());
        assert!(safe_join(root, Path::new("a/../../x")).is_err());
    }

    #[test]
    fn file_names_are_cleaned() {
        assert_eq!(file_stem_for("Get user/:id?"), "Get user--id-");
        assert_eq!(file_stem_for("  ..  "), "request");
    }
}
