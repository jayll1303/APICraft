//! `collection.import_openapi`: an OpenAPI or Swagger file (JSON or YAML) written into the open
//! collection as `.bru` requests, with an environment for the variables they read.

use std::path::{Path, PathBuf};

use apicraft_core::{BruEnvironment, OpenApiImport, import_openapi, serialize_bru_request};
use serde::Serialize;
use serde_json::{Map, Number, Value};
use yaml_rust2::{Yaml, YamlLoader};

use crate::{EngineError, file_stem_for, safe_join};

/// What an import wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub title: String,
    #[serde(serialize_with = "crate::slash::vec")]
    pub written: Vec<PathBuf>,
    /// Requests whose file already existed and was kept (pass `overwrite` to replace them).
    #[serde(serialize_with = "crate::slash::vec")]
    pub skipped: Vec<PathBuf>,
    pub environment: String,
    /// Variables the environment needs values for, secrets included.
    pub needs_values: Vec<String>,
}

fn yaml_to_json(yaml: &Yaml) -> Value {
    match yaml {
        Yaml::Real(text) => text
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map_or_else(|| Value::String(text.clone()), Value::Number),
        Yaml::Integer(n) => Value::from(*n),
        Yaml::String(s) => Value::String(s.clone()),
        Yaml::Boolean(b) => Value::Bool(*b),
        Yaml::Array(items) => Value::Array(items.iter().map(yaml_to_json).collect()),
        Yaml::Hash(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let key = match k {
                    Yaml::String(s) | Yaml::Real(s) => s.clone(),
                    Yaml::Integer(n) => n.to_string(),
                    Yaml::Boolean(b) => b.to_string(),
                    _ => continue,
                };
                out.insert(key, yaml_to_json(v));
            }
            Value::Object(out)
        }
        Yaml::Alias(_) | Yaml::Null | Yaml::BadValue => Value::Null,
    }
}

/// `text` as JSON, else as YAML (its first document).
///
/// # Errors
/// Fails when `text` is neither.
pub fn parse_document(text: &str) -> Result<Value, EngineError> {
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Ok(value);
    }
    let docs = YamlLoader::load_from_str(text)
        .map_err(|e| EngineError::InvalidArgs(format!("not JSON or YAML: {e}")))?;
    docs.first()
        .map(yaml_to_json)
        .ok_or_else(|| EngineError::InvalidArgs(String::from("the file is empty")))
}

/// Writes `import` under `root`/`folder`, keeping existing files unless `overwrite`, and adds
/// its variables to the environment `env` (created when missing). Returns the report and the
/// environment to write.
///
/// # Errors
/// Fails when a path leaves the collection or a file cannot be written.
pub fn write_import(
    root: &Path,
    folder: &Path,
    import: &OpenApiImport,
    mut env: BruEnvironment,
    overwrite: bool,
) -> Result<(ImportReport, BruEnvironment), EngineError> {
    let target = safe_join(root, folder)?;
    let mut report = ImportReport {
        title: import.title.clone(),
        written: Vec::new(),
        skipped: Vec::new(),
        environment: env.name.clone(),
        needs_values: Vec::new(),
    };
    for item in &import.requests {
        let dir = if item.folder.is_empty() {
            target.clone()
        } else {
            safe_join(&target, Path::new(&file_stem_for(&item.folder)))?
        };
        let file = dir.join(format!("{}.bru", file_stem_for(&item.file_stem)));
        let relative = file
            .strip_prefix(root)
            .map(Path::to_path_buf)
            .map_err(|_| EngineError::InvalidPath(file.display().to_string()))?;
        if file.exists() && !overwrite {
            report.skipped.push(relative);
            continue;
        }
        std::fs::create_dir_all(&dir).map_err(EngineError::Io)?;
        std::fs::write(&file, serialize_bru_request(&item.request)).map_err(EngineError::Io)?;
        report.written.push(relative);
    }
    for kv in &import.env_vars {
        if !env.vars.iter().any(|v| v.key == kv.key) && !env.secret_keys.contains(&kv.key) {
            env.vars.push(kv.clone());
        }
    }
    for key in &import.secret_keys {
        if !env.secret_keys.contains(key) && !env.vars.iter().any(|v| v.key == *key) {
            env.secret_keys.push(key.clone());
        }
    }
    report.needs_values = env
        .vars
        .iter()
        .filter(|v| v.value.is_empty())
        .map(|v| v.key.clone())
        .chain(env.secret_keys.iter().cloned())
        .collect();
    Ok((report, env))
}

/// Reads and converts the OpenAPI file at `file`.
///
/// # Errors
/// Fails when the file cannot be read or is not an OpenAPI document.
pub fn read_openapi(file: &Path) -> Result<OpenApiImport, EngineError> {
    let text = std::fs::read_to_string(file).map_err(EngineError::Io)?;
    import_openapi(&parse_document(&text)?).map_err(EngineError::InvalidArgs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_yaml_documents() -> Result<(), EngineError> {
        let v = parse_document(
            "openapi: 3.0.0\ninfo:\n  title: Y\npaths:\n  /a:\n    get:\n      responses:\n        '200': {description: ok}\n",
        )?;
        assert_eq!(v["openapi"], "3.0.0");
        assert!(v.pointer("/paths/~1a/get/responses/200").is_some());
        assert!(parse_document("").is_err());
        Ok(())
    }
}
