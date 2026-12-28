//! Files on disk: safe paths inside a collection, request file names, and private files in the
//! user's config folder.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use apicraft_core::{MAX_NAME_BYTES, cut_name};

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

/// A file name for a request called `name`: characters that some systems refuse are replaced, and
/// what makes it too long is left out.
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
    let cleaned = cut_name(cleaned.trim_matches('.').trim(), MAX_NAME_BYTES);
    if cleaned.is_empty() {
        String::from("request")
    } else {
        cleaned.to_string()
    }
}

/// `stem (n)`, no longer than a file name may be.
pub(crate) fn numbered_stem(stem: &str, n: usize) -> String {
    let number = format!(" ({n})");
    format!(
        "{}{number}",
        cut_name(stem, MAX_NAME_BYTES.saturating_sub(number.len()))
    )
}

/// Whether two names are the same but for capitals. On Windows and macOS they are one file.
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A path in `dir` for `<stem>.bru` that no file uses yet: `stem.bru`, `stem (2).bru`, …
#[must_use]
pub fn free_file(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.bru"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{}.bru", numbered_stem(stem, n))))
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
/// another process never reads half of it. Only one writer at a time: the caller holds a lock.
/// What a writer that died left behind is overwritten by the next.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), EngineError> {
    replace_file(path, text, false)
}

/// Like [`write_private`], but the text is on the disk itself before it replaces the file, so a
/// power cut does not leave an empty one.
pub(crate) fn write_durable(path: &Path, text: &str) -> Result<(), EngineError> {
    replace_file(path, text, true)
}

fn replace_file(path: &Path, text: &str, sync: bool) -> Result<(), EngineError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(EngineError::Io)?;
    }
    let tmp = path.with_extension("tmp");
    let written = std::fs::write(&tmp, "")
        .and_then(|()| {
            restrict_permissions(&tmp);
            let mut file = std::fs::File::options().write(true).open(&tmp)?;
            file.write_all(text.as_bytes())?;
            if sync { file.sync_all() } else { Ok(()) }
        })
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written.map_err(EngineError::Io)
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

    #[test]
    fn long_names_of_wide_characters_fit_a_file_system() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("apicraft_long_names_{}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        for name in [
            "😀".repeat(300),
            "ế".repeat(300),
            format!("a{}", "漢".repeat(300)),
        ] {
            let stem = file_stem_for(&name);
            assert!(name.starts_with(&stem) && stem.len() > 100);
            // The same name again and again: each gets a file of its own.
            for n in 1..=11 {
                let file = free_file(&dir, &stem);
                let length = file.file_name().map_or(0, |f| f.to_string_lossy().len());
                assert!(length <= 255, "{length}");
                assert!(n == 1 || file.to_string_lossy().ends_with(&format!(" ({n}).bru")));
                std::fs::write(&file, "x")?;
            }
        }
        std::fs::remove_dir_all(&dir)
    }
}
