//! What an importer makes of another tool's export, and the file names it gives the result.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::{BruRequest, FolderConfig, KeyValue, OpenApiImport, is_ignored_dir};

/// The longest file or folder name an import uses, in characters. Other tools name requests after
/// their whole URL.
const MAX_STEM: usize = 80;
/// The longest file or folder name without its extension, in bytes. File systems allow 255; the
/// rest is for a number, an extension and what is put in front of a reserved name.
pub const MAX_NAME_BYTES: usize = 200;

/// One imported request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedRequest {
    /// Folder relative to the import target, `/` between levels (empty for the root).
    pub folder: String,
    /// A file name without `.bru`.
    pub file_stem: String,
    pub request: BruRequest,
    /// Scripts that did not come along would run with this request, its folders' included.
    pub scripts: bool,
    /// Something the request needs in order to be sent as before could not be converted.
    pub incomplete: bool,
}

/// An environment to create or complete.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportedEnvironment {
    /// Empty when the source names none; the caller picks one then.
    pub name: String,
    pub vars: Vec<KeyValue>,
    /// Names and values that belong in the secret store. An empty value is still to be set.
    pub secrets: Vec<(String, String)>,
}

impl ImportedEnvironment {
    /// Whether a variable or secret has a name that starts with `prefix`.
    #[must_use]
    pub fn has_name(&self, prefix: &str) -> bool {
        self.vars.iter().any(|kv| kv.key.starts_with(prefix))
            || self.secrets.iter().any(|(key, _)| key.starts_with(prefix))
    }
}

/// Something in the source that has no `.bru` equivalent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unsupported {
    /// Where it was: `Users / Get user`, or the collection's name.
    pub location: String,
    /// `script`, `auth`, `body`, `method`, `variable`, `value`, `setting` or `example`.
    pub kind: &'static str,
    /// What it is. Never holds the source's own text, which may be secret.
    pub detail: String,
}

/// What an export becomes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CollectionImport {
    pub title: String,
    pub requests: Vec<ImportedRequest>,
    /// Settings files, by folder relative to the import target (empty for the target itself).
    pub folders: Vec<(String, FolderConfig)>,
    /// At least one.
    pub environments: Vec<ImportedEnvironment>,
    pub unsupported: Vec<Unsupported>,
}

impl From<OpenApiImport> for CollectionImport {
    fn from(api: OpenApiImport) -> Self {
        Self {
            title: api.title,
            requests: api.requests,
            folders: Vec::new(),
            environments: vec![ImportedEnvironment {
                name: String::new(),
                vars: api.env_vars,
                secrets: api
                    .secret_keys
                    .into_iter()
                    .map(|key| (key, String::new()))
                    .collect(),
            }],
            unsupported: Vec::new(),
        }
    }
}

/// The start of `name` that has at most `max` bytes, cut between characters. Nothing is left at the
/// end that a file name cannot end with.
#[must_use]
pub fn cut_name(name: &str, max: usize) -> &str {
    if name.len() <= max {
        return name;
    }
    name[..name.floor_char_boundary(max)].trim_end_matches(['.', ' '])
}

/// `name` as a file or folder name that every system accepts and the collection loader reads as
/// a plain request or folder.
fn safe_stem(name: &str, fallback: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|{}".contains(c) || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .take(MAX_STEM)
        .collect();
    // Eighty characters can be 320 bytes. A number and a prefix still have to fit.
    let stem = cut_name(cleaned.trim_matches(['.', '-', ' ']), MAX_NAME_BYTES - 20);
    let stem = if stem.is_empty() { fallback } else { stem };
    let lower = stem.to_ascii_lowercase();
    let device = lower.split('.').next().unwrap_or_default().trim_end();
    let numbered = |prefix: &str| {
        device
            .strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && n.starts_with(|c: char| c.is_ascii_digit()))
    };
    let reserved = matches!(device, "con" | "prn" | "aux" | "nul")
        || numbered("com")
        || numbered("lpt")
        // `folder.bru` and `collection.bru` are settings files, not requests.
        || matches!(lower.as_str(), "folder" | "collection")
        || is_ignored_dir(&lower);
    if reserved {
        format!("{fallback} {stem}")
    } else {
        stem.to_string()
    }
}

/// Gives every file and folder of an import its own name. Names that differ only in case count
/// as the same, as they are on Windows and macOS.
#[derive(Debug, Default)]
pub(crate) struct FileNames {
    taken: BTreeSet<String>,
    /// The number to try next for a name that is taken. All lower ones are taken as well.
    next: BTreeMap<String, usize>,
}

impl FileNames {
    /// A free name for `name` in `folder`: itself, else `name (2)` and so on.
    pub(crate) fn pick(&mut self, folder: &str, name: &str, fallback: &str) -> String {
        let stem = safe_stem(name, fallback);
        let key = |name: &str| format!("{folder}/{fallback}/{}", name.to_lowercase());
        if self.taken.insert(key(&stem)) {
            return stem;
        }
        let next = self.next.entry(key(&stem)).or_insert(2);
        loop {
            let free = format!("{stem} ({next})");
            *next += 1;
            if self.taken.insert(key(&free)) {
                return free;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_unique() {
        let mut names = FileNames::default();
        assert_eq!(names.pick("", "Get user/:id?", "request"), "Get user--id");
        assert_eq!(
            names.pick("", "get USER/:id?", "request"),
            "get USER--id (2)"
        );
        assert_eq!(names.pick("a", "Get user/:id?", "request"), "Get user--id");
        assert_eq!(names.pick("", "folder", "request"), "request folder");
        assert_eq!(
            names.pick("", "environments", "folder"),
            "folder environments"
        );
        assert_eq!(names.pick("", "aux", "request"), "request aux");
        assert_eq!(names.pick("", " .. ", "request"), "request");
        assert_eq!(names.pick("", &"x".repeat(300), "request").len(), MAX_STEM);
    }

    #[test]
    fn long_names_of_wide_characters_fit_a_file_system() {
        let mut names = FileNames::default();
        for wide in ["😀", "漢", "é"] {
            let name = wide.repeat(300);
            let first = names.pick("", &name, "request");
            let second = names.pick("", &name, "request");
            assert_ne!(first, second);
            assert!(second.ends_with(" (2)"), "{second}");
            assert!(second.len() <= MAX_NAME_BYTES, "{}", second.len());
            assert!(first.starts_with(wide));
        }
        assert_eq!(cut_name("añb", 2), "a");
        assert_eq!(cut_name("a. ñ", 4), "a");
        assert_eq!(cut_name("añb", 4), "añb");
    }
}
