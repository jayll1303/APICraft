use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use crate::bru::{BruParseError, parse_bru_environment, parse_bru_folder, parse_bru_request};
use crate::model::{BruEnvironment, Collection, CollectionItem, FolderConfig};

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
    let from_manifest = fs::read_to_string(root.join("bruno.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json.get("name")?.as_str().map(str::to_string))
        .filter(|name| !name.trim().is_empty());
    from_manifest.unwrap_or_else(|| {
        root.file_name()
            .and_then(|s| s.to_str())
            .map_or_else(|| String::from("Collection"), String::from)
    })
}

/// What a walk of the collection's folders collects.
#[derive(Default)]
struct Walk {
    items: Vec<CollectionItem>,
    folders: Vec<PathBuf>,
    folder_configs: BTreeMap<PathBuf, FolderConfig>,
}

/// Whether a directory under the collection root is skipped by the walk.
#[must_use]
pub fn is_ignored_dir(name: &str) -> bool {
    name == "environments" || name.starts_with('.') || name == "node_modules" || name == "target"
}

fn read_text(path: &Path) -> Result<String, CollectionError> {
    fs::read_to_string(path).map_err(|source| CollectionError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn walk_requests(root: &Path, dir: &Path, walk: &mut Walk) -> Result<(), CollectionError> {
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

        let relative = path
            .strip_prefix(root)
            .map_or_else(|_| path.clone(), Path::to_path_buf);

        if path.is_dir() {
            if is_ignored_dir(&name_str) {
                continue;
            }
            walk.folders.push(relative);
            walk_requests(root, &path, walk)?;
        } else if name_str == "folder.bru" {
            let content = read_text(&path)?;
            let cfg = parse_bru_folder(&content).map_err(|source| CollectionError::Parse {
                path: path.clone(),
                source,
            })?;
            let folder = relative.parent().map(Path::to_path_buf).unwrap_or_default();
            walk.folder_configs.insert(folder, cfg);
        } else if path.extension().and_then(|e| e.to_str()) == Some("bru")
            && name_str != "collection.bru"
        {
            let content = read_text(&path)?;
            let request = parse_bru_request(&content).map_err(|source| CollectionError::Parse {
                path: path.clone(),
                source,
            })?;
            walk.items.push(CollectionItem {
                relative_path: relative,
                absolute_path: path,
                request,
            });
        }
    }

    Ok(())
}

/// The environments of the collection at `root`, by name.
///
/// # Errors
/// Fails when a file cannot be read or is no environment.
pub fn load_environments(root: &Path) -> Result<Vec<BruEnvironment>, CollectionError> {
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
    let mut walk = Walk::default();
    walk_requests(root, root, &mut walk)?;
    let Walk {
        mut items,
        mut folders,
        folder_configs,
    } = walk;
    folders.sort();
    items.sort_by(|a, b| {
        a.request
            .meta
            .seq
            .cmp(&b.request.meta.seq)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
    let environments = load_environments(root)?;

    let collection_bru = root.join("collection.bru");
    let root_config = if collection_bru.is_file() {
        let content = read_text(&collection_bru)?;
        parse_bru_folder(&content).map_err(|source| CollectionError::Parse {
            path: collection_bru.clone(),
            source,
        })?
    } else {
        FolderConfig::default()
    };

    let dotenv_path = root.join(".env");
    let dotenv = if dotenv_path.is_file() {
        parse_dotenv(&read_text(&dotenv_path)?)
    } else {
        BTreeMap::new()
    };

    Ok(Collection {
        name,
        root: root.to_path_buf(),
        items,
        environments,
        folders,
        root_config,
        folder_configs,
        dotenv,
    })
}

/// Parses a `.env` file: `KEY=value` lines, `#` comments, optional `export ` and quotes.
#[must_use]
pub fn parse_dotenv(input: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim();
            let unquoted = v
                .strip_prefix('"')
                .and_then(|x| x.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')))
                .unwrap_or(v);
            out.insert(k.trim().to_string(), unquoted.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AuthConfig;

    #[test]
    fn loads_folders_configs_and_dotenv() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = std::env::temp_dir().join(format!("apicraft_core_walk_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("users/admin"))?;
        fs::write(tmp.join("bruno.json"), r#"{"name": "Walk"}"#)?;
        fs::write(
            tmp.join("collection.bru"),
            "headers {\n  X-App: apicraft\n}\n\nauth {\n  mode: bearer\n}\n\nauth:bearer {\n  token: root\n}\n",
        )?;
        fs::write(
            tmp.join("users/folder.bru"),
            "headers {\n  X-App: users\n  X-Folder: yes\n}\n",
        )?;
        fs::write(
            tmp.join("users/admin/list.bru"),
            "meta {\n  name: List\n  type: http\n  seq: 1\n}\n\nget {\n  url: http://h/\n  body: none\n  auth: inherit\n}\n",
        )?;
        fs::write(tmp.join(".env"), "# c\nexport TOKEN=\"abc\"\nPLAIN=1\n")?;

        let col = load_collection(&tmp)?;
        assert_eq!(col.name, "Walk");
        assert_eq!(
            col.folders,
            vec![PathBuf::from("users"), PathBuf::from("users/admin")]
        );
        assert_eq!(col.dotenv.get("TOKEN").map(String::as_str), Some("abc"));
        let rel = PathBuf::from("users/admin/list.bru");
        let item = col.item(&rel).ok_or("missing item")?;
        let eff = col.effective_request(&rel, &item.request);
        assert_eq!(
            eff.auth,
            AuthConfig::Bearer {
                token: String::from("root")
            }
        );
        let app = eff.headers.iter().find(|h| h.key == "X-App").ok_or("hdr")?;
        assert_eq!(app.value, "users");
        assert_eq!(eff.headers.len(), 2);
        let _ = fs::remove_dir_all(&tmp);
        Ok(())
    }
}
