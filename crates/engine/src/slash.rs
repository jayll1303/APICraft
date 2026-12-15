//! Paths relative to a collection are written with `/` in command output on every platform, so
//! scripts, agents and MCP clients see the same paths on Windows as elsewhere.

use std::path::{Path, PathBuf};

use serde::Serializer;

/// `path` with `/` between its parts.
#[must_use]
pub fn to_slash(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[allow(clippy::ptr_arg)]
pub fn path<S: Serializer>(path: &PathBuf, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&to_slash(path))
}

#[allow(clippy::ref_option)]
pub fn opt<S: Serializer>(path: &Option<PathBuf>, s: S) -> Result<S::Ok, S::Error> {
    match path {
        Some(p) => s.serialize_some(&to_slash(p)),
        None => s.serialize_none(),
    }
}

#[allow(clippy::ptr_arg)]
pub fn vec<S: Serializer>(paths: &Vec<PathBuf>, s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(paths.iter().map(|p| to_slash(p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_parts_with_slashes() {
        let p: PathBuf = ["auth", "List users.bru"].iter().collect();
        assert_eq!(to_slash(&p), "auth/List users.bru");
        assert_eq!(to_slash(Path::new("a.bru")), "a.bru");
    }
}
