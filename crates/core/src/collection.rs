use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use crate::bru::{BruParseError, parse_bru_environment, parse_bru_request};
use crate::model::{BruEnvironment, Collection, CollectionItem};

#[derive(Debug)]
pub enum CollectionError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: BruParseError,
    },
}

impl fmt::Display for CollectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read '{}': {source}", path.display())
            }
            Self::Parse { path, source } => {
                write!(f, "failed to parse '{}': {source}", path.display())
            }
        }
    }
}

impl std::error::Error for CollectionError {}

fn read_collection_name(root: &Path) -> String {
    let manifest = root.join("bruno.json");
    if let Ok(content) = fs::read_to_string(&manifest) {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(after_key) = trimmed.strip_prefix("\"name\"")
                && let Some((_, val)) = after_key.split_once(':')
            {
                let cleaned = val.trim().trim_end_matches(',').trim().trim_matches('"');
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    root.file_name()
        .and_then(|s| s.to_str())
        .map_or_else(|| String::from("Collection"), String::from)
}

fn walk_requests(
    root: &Path,
    dir: &Path,
    items: &mut Vec<CollectionItem>,
) -> Result<(), CollectionError> {
    let entries = fs::read_dir(dir).map_err(|source| CollectionError::Io {
        path: dir.to_path_buf(),
        source,
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|source| CollectionError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();

        if path.is_dir() {
            if name_str == "environments" || name_str.starts_with('.') || name_str == "node_modules"
            {
                continue;
            }
            walk_requests(root, &path, items)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("bru")
            && name_str != "collection.bru"
            && name_str != "folder.bru"
        {
            let content = fs::read_to_string(&path).map_err(|source| CollectionError::Io {
                path: path.clone(),
                source,
            })?;
            let request = parse_bru_request(&content).map_err(|source| CollectionError::Parse {
                path: path.clone(),
                source,
            })?;
            let relative_path = path
                .strip_prefix(root)
                .map_or_else(|_| path.clone(), Path::to_path_buf);
            items.push(CollectionItem {
                relative_path,
                absolute_path: path,
                request,
            });
        }
    }

    Ok(())
}

fn load_environments(root: &Path) -> Result<Vec<BruEnvironment>, CollectionError> {
    let env_dir = root.join("environments");
    if !env_dir.is_dir() {
        return Ok(Vec::new());
    }

    let entries = fs::read_dir(&env_dir).map_err(|source| CollectionError::Io {
        path: env_dir.clone(),
        source,
    })?;

    let mut envs = Vec::new();
    for entry_res in entries {
        let entry = entry_res.map_err(|source| CollectionError::Io {
            path: env_dir.clone(),
            source,
        })?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("bru") {
            let env_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .map_or_else(|| String::from("default"), String::from);
            let content = fs::read_to_string(&path).map_err(|source| CollectionError::Io {
                path: path.clone(),
                source,
            })?;
            let env = parse_bru_environment(env_name, &content).map_err(|source| {
                CollectionError::Parse {
                    path: path.clone(),
                    source,
                }
            })?;
            envs.push(env);
        }
    }

    envs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(envs)
}

/// Loads a Bruno-compatible collection directory from local disk.
pub fn load_collection(root: &Path) -> Result<Collection, CollectionError> {
    let name = read_collection_name(root);
    let mut items = Vec::new();
    walk_requests(root, root, &mut items)?;
    items.sort_by(|a, b| {
        a.request
            .meta
            .seq
            .cmp(&b.request.meta.seq)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    let environments = load_environments(root)?;

    Ok(Collection {
        name,
        root: root.to_path_buf(),
        items,
        environments,
    })
}
