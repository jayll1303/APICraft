//! `collection.import` and `collection.import_openapi`: files other tools export, written into the
//! open collection as `.bru` requests, with environments for the variables they read. Credentials
//! go to the secret store, never into the collection.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use apicraft_core::{
    BruEnvironment, CollectionImport, CollectionItem, ImportedEnvironment, KeyValue, PostmanFile,
    Unsupported, import_insomnia, import_openapi, import_postman, insomnia_environment_names,
    insomnia_file, postman_environment_name, postman_file, serialize_bru_folder,
    serialize_bru_request, unresolved_variables,
};
use apicraft_http::HttpTransport;
use serde::Serialize;
use serde_json::{Map, Number, Value};
use yaml_rust2::{Yaml, YamlLoader};

use crate::store::numbered_stem;
use crate::{EngineError, EngineSession, file_stem_for, safe_join};

/// What an import wrote, and what is left to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportReport {
    pub title: String,
    #[serde(serialize_with = "crate::slash::vec")]
    pub written: Vec<PathBuf>,
    /// Files that already existed and were kept (pass `overwrite` to replace them).
    #[serde(serialize_with = "crate::slash::vec")]
    pub skipped: Vec<PathBuf>,
    /// The environment the counts below hold for.
    pub environment: String,
    /// Variables that environment needs values for, secrets included.
    pub needs_values: Vec<String>,
    /// Every environment the import created or completed.
    pub environments: Vec<String>,
    /// Variables that already had another value, which was kept, as `environment: name`.
    pub kept_variables: Vec<String>,
    pub summary: ImportSummary,
    pub requests: Vec<ImportedRequestReport>,
    /// What has no equivalent and was left out.
    pub unsupported: Vec<Unsupported>,
}

/// How many requests were imported. One request can both miss variables and have scripts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ImportSummary {
    pub imported: usize,
    pub ready: usize,
    pub missing_variables: usize,
    pub unsupported_scripts: usize,
}

/// The state of one imported request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ImportedRequestReport {
    #[serde(serialize_with = "crate::slash::path")]
    pub path: PathBuf,
    /// It can be sent as it is and does what it did before.
    pub ready: bool,
    pub missing_variables: Vec<String>,
    pub unsupported_scripts: bool,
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

impl ImportedRequestReport {
    /// Why the request is not ready, in one line.
    #[must_use]
    pub fn attention(&self) -> String {
        let mut out = Vec::new();
        if !self.missing_variables.is_empty() {
            out.push(format!("misses {}", self.missing_variables.join(", ")));
        }
        if self.unsupported_scripts {
            out.push(String::from("has scripts that do not run"));
        }
        if out.is_empty() && !self.ready {
            out.push(String::from("has parts that were not converted"));
        }
        out.join("; ")
    }
}

/// The documents of one import.
enum Source {
    OpenApi(Value),
    Postman(Vec<Value>),
    Insomnia(Vec<Value>),
}

/// Reads `files` and finds out what they are.
fn read_source(files: &[PathBuf]) -> Result<Source, EngineError> {
    let mut postman = Vec::new();
    let mut insomnia = Vec::new();
    for file in files {
        let named = |e: String| EngineError::InvalidArgs(format!("{}: {e}", file.display()));
        let text = std::fs::read_to_string(file).map_err(|e| named(e.to_string()))?;
        let doc = parse_document(&text).map_err(|e| named(e.to_string()))?;
        if doc.get("openapi").is_some() || doc.get("swagger").is_some() {
            if files.len() > 1 {
                return Err(named(String::from(
                    "import an OpenAPI file on its own, without other files",
                )));
            }
            return Ok(Source::OpenApi(doc));
        }
        if postman_file(&doc).map_err(named)?.is_some() {
            postman.push(doc);
        } else if insomnia_file(&doc).map_err(named)? {
            insomnia.push(doc);
        } else {
            return Err(named(String::from(
                "not a file APICraft can import (OpenAPI 3.x, Swagger 2.0, Postman collection \
                 v2.1, Postman environment, Insomnia export)",
            )));
        }
    }
    let refused = |e: &str| Err(EngineError::InvalidArgs(String::from(e)));
    match (postman.is_empty(), insomnia.is_empty()) {
        (true, true) => refused("no file to import"),
        (false, false) => refused("import Postman and Insomnia files one after the other"),
        (false, true) => Ok(Source::Postman(postman)),
        (true, false) => Ok(Source::Insomnia(insomnia)),
    }
}

impl Source {
    /// The environments the documents define, each with its own file name.
    fn environment_names(&self) -> Vec<String> {
        let given: Vec<String> = match self {
            Self::OpenApi(_) => Vec::new(),
            Self::Postman(docs) => docs
                .iter()
                .filter(|doc| matches!(postman_file(doc), Ok(Some(PostmanFile::Environment))))
                .map(postman_environment_name)
                .collect(),
            Self::Insomnia(docs) => insomnia_environment_names(&docs.iter().collect::<Vec<_>>()),
        };
        let mut names: Vec<String> = Vec::new();
        let mut taken = BTreeSet::new();
        for given in given {
            let base = file_stem_for(&given);
            let mut name = base.clone();
            let mut n = 2;
            while !taken.insert(name.to_lowercase()) {
                name = numbered_stem(&base, n);
                n += 1;
            }
            names.push(name);
        }
        names
    }

    fn convert(
        &self,
        existing: &BTreeMap<String, Option<String>>,
    ) -> Result<CollectionImport, EngineError> {
        match self {
            Self::OpenApi(doc) => import_openapi(doc).map(CollectionImport::from),
            Self::Postman(docs) => import_postman(&docs.iter().collect::<Vec<_>>(), existing),
            Self::Insomnia(docs) => import_insomnia(&docs.iter().collect::<Vec<_>>(), existing),
        }
        .map_err(EngineError::InvalidArgs)
    }
}

/// An environment with the variables of an import added, and the secret values to store for it.
struct Merged {
    environment: BruEnvironment,
    secrets: Vec<(String, String)>,
    /// Variables that keep a value other than the imported one.
    kept: Vec<String>,
}

/// Adds the variables of `import` to `environment`. One that has a value already keeps it unless
/// `replace`.
fn merge(
    mut environment: BruEnvironment,
    stored: &BTreeMap<String, String>,
    import: &ImportedEnvironment,
    replace: bool,
) -> Merged {
    let mut secrets = Vec::new();
    let mut kept = Vec::new();
    // Where the first variable of each name is. One that becomes a secret leaves a gap until the
    // end, so that the places stay right.
    let mut vars: Vec<Option<KeyValue>> = environment.vars.into_iter().map(Some).collect();
    let mut places: HashMap<String, usize> = HashMap::new();
    for (i, kv) in vars.iter().flatten().enumerate() {
        places.entry(kv.key.clone()).or_insert(i);
    }
    let secret_keys = &mut environment.secret_keys;
    let mut known_secrets: BTreeSet<String> = secret_keys.iter().cloned().collect();
    let imported = import.vars.iter().map(|kv| (kv.clone(), false)).chain(
        import
            .secrets
            .iter()
            .map(|(key, value)| (KeyValue::new(key, value, true), true)),
    );
    for (new, secret) in imported {
        let plain = places.get(&new.key).copied();
        let current = match plain.and_then(|i| vars.get(i)?.as_ref()) {
            Some(kv) => kv.value.clone(),
            None => stored.get(&new.key).cloned().unwrap_or_default(),
        };
        if plain.is_none() && !known_secrets.contains(&new.key) {
            if !secret {
                places.insert(new.key.clone(), vars.len());
                vars.push(Some(new));
                continue;
            }
            known_secrets.insert(new.key.clone());
            secret_keys.push(new.key.clone());
        } else if new.value.is_empty() || new.value == current {
            continue;
        } else if !current.is_empty() && !replace {
            kept.push(new.key);
            continue;
        } else if let Some(i) = plain {
            if !secret {
                vars[i] = Some(new);
                continue;
            }
            vars[i] = None;
            places.remove(&new.key);
            known_secrets.insert(new.key.clone());
            secret_keys.push(new.key.clone());
        }
        if !new.value.is_empty() {
            secrets.push((new.key, new.value));
        }
    }
    environment.vars = vars.into_iter().flatten().collect();
    Merged {
        environment,
        secrets,
        kept,
    }
}

/// The folder of `target` that an import calls `folder`.
fn folder_in(target: &Path, folder: &str) -> Result<PathBuf, EngineError> {
    folder
        .split('/')
        .filter(|name| !name.is_empty())
        .try_fold(target.to_path_buf(), |dir, name| {
            safe_join(&dir, Path::new(&file_stem_for(name)))
        })
}

fn lower_case(path: &Path) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

/// The names for the environments of `source`, and which of them the report is about.
fn target_environments(
    source: &Source,
    wanted: Option<String>,
    active: Option<&str>,
) -> Result<(Vec<String>, usize), EngineError> {
    let names = source.environment_names();
    let (names, primary) = match (wanted, names.len()) {
        (wanted, 0) => {
            let format = match source {
                Source::OpenApi(_) => "openapi",
                Source::Postman(_) => "postman",
                Source::Insomnia(_) => "insomnia",
            };
            let name = wanted.unwrap_or_else(|| active.unwrap_or(format).to_string());
            (vec![name], 0)
        }
        (Some(name), 1) => (vec![name], 0),
        (Some(name), _) => {
            let primary = names.iter().position(|n| *n == name).ok_or_else(|| {
                EngineError::InvalidArgs(format!(
                    "'{name}' is none of the imported environments ({})",
                    names.join(", ")
                ))
            })?;
            (names, primary)
        }
        (None, _) => (names, 0),
    };
    Ok((names.iter().map(|n| file_stem_for(n)).collect(), primary))
}

impl<T: HttpTransport + 'static> EngineSession<T> {
    /// Imports `files` into `folder` of the open collection. Existing files and variable values
    /// are kept unless `overwrite`.
    pub(crate) fn import(
        &mut self,
        files: &[PathBuf],
        folder: &Path,
        environment: Option<String>,
        overwrite: bool,
    ) -> Result<ImportReport, EngineError> {
        let root = self.collection()?.root.clone();
        let target = safe_join(&root, folder)?;
        let source = read_source(files)?;
        let lock = self.lock_environments()?;
        let (names, primary) =
            target_environments(&source, environment, self.active_env.as_deref())?;
        let environments: Vec<BruEnvironment> = names
            .iter()
            .map(|name| match self.similar_environment(name) {
                Some(known) => Ok(known.clone()),
                None => self.new_environment(name),
            })
            .collect::<Result<_, _>>()?;
        let names: Vec<String> = environments.iter().map(|e| e.name.clone()).collect();
        let import = source.convert(&self.existing_variables(&names))?;

        // An OpenAPI file has only example values, which never replace real ones.
        let replace = overwrite && !matches!(source, Source::OpenApi(_));
        if (import.environments.iter()).any(|e| e.has_name(crate::oauth::PREFIX)) {
            return Err(EngineError::InvalidArgs(format!(
                "variable names cannot start with {}",
                crate::oauth::PREFIX
            )));
        }
        let mut kept_variables = Vec::new();
        for (environment, imported) in environments.into_iter().zip(&import.environments) {
            let name = &environment.name.clone();
            let merged = merge(environment, &self.secrets.get(name), imported, replace);
            // Secrets first: when they cannot be stored, the collection has not changed yet.
            if !merged.secrets.is_empty() {
                self.note_chosen(&merged.secrets);
                self.secrets.update(name, &merged.secrets, &[])?;
            }
            self.write_environment(&merged.environment)?;
            kept_variables.extend(merged.kept.iter().map(|key| format!("{name}: {key}")));
        }
        drop(lock);

        let mut written = Vec::new();
        let mut skipped = Vec::new();
        let mut write = |file: &Path, text: String| -> Result<Option<PathBuf>, EngineError> {
            let relative = file
                .strip_prefix(&root)
                .map(Path::to_path_buf)
                .map_err(|_| EngineError::InvalidPath(file.display().to_string()))?;
            if file.exists() && !overwrite {
                skipped.push(relative);
                return Ok(None);
            }
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(EngineError::Io)?;
            }
            std::fs::write(file, text).map_err(EngineError::Io)?;
            written.push(relative.clone());
            Ok(Some(relative))
        };
        let mut imported = Vec::new();
        for item in &import.requests {
            let file = folder_in(&target, &item.folder)?
                .join(format!("{}.bru", file_stem_for(&item.file_stem)));
            if let Some(path) = write(&file, serialize_bru_request(&item.request))? {
                imported.push((path, item.scripts, item.incomplete));
            }
        }
        for (name, config) in &import.folders {
            let dir = folder_in(&target, name)?;
            let file = if dir == root {
                "collection.bru"
            } else {
                "folder.bru"
            };
            write(&dir.join(file), serialize_bru_folder(config))?;
        }
        self.reload()?;

        let environment = names.get(primary).cloned().unwrap_or_default();
        if self.active_env.is_none() {
            self.active_env = Some(environment.clone());
        }
        let paths = self.paths_on_disk();
        let values = self.known_values(&environment);
        let requests: Vec<ImportedRequestReport> = imported
            .into_iter()
            .map(|(path, scripts, incomplete)| {
                let item = paths.get(&path).or_else(|| paths.get(&lower_case(&path)));
                let missing = item.map_or_else(Vec::new, |i| self.missing_variables(i, &values));
                let path = item.map_or(path, |i| i.relative_path.clone());
                ImportedRequestReport {
                    ready: missing.is_empty() && !scripts && !incomplete,
                    missing_variables: missing,
                    unsupported_scripts: scripts,
                    path,
                }
            })
            .collect();
        let count = |wanted: fn(&ImportedRequestReport) -> bool| {
            requests.iter().filter(|r| wanted(r)).count()
        };
        Ok(ImportReport {
            title: import.title,
            written,
            skipped,
            needs_values: self.empty_variables(&environment),
            environment,
            environments: names,
            kept_variables,
            summary: ImportSummary {
                imported: requests.len(),
                ready: count(|r| r.ready),
                missing_variables: count(|r| !r.missing_variables.is_empty()),
                unsupported_scripts: count(|r| r.unsupported_scripts),
            },
            requests,
            unsupported: import.unsupported,
        })
    }

    /// The requests of the collection by path, and by path in lower case: a file that was there
    /// before an import keeps its own capitals.
    fn paths_on_disk(&self) -> HashMap<PathBuf, &CollectionItem> {
        let items = || self.collection.iter().flat_map(|col| &col.items);
        let mut out = HashMap::new();
        for item in items() {
            out.entry(lower_case(&item.relative_path)).or_insert(item);
        }
        // Last, so that a path as it is written always leads to its own request.
        out.extend(items().map(|item| (item.relative_path.clone(), item)));
        out
    }

    /// The values requests read in environment `name`, without those that are empty.
    fn known_values(&self, name: &str) -> BTreeMap<String, String> {
        let mut values = self.environment_values(name);
        let dotenv = self.collection.iter().flat_map(|col| &col.dotenv);
        values.extend(dotenv.map(|(key, value)| (format!("process.env.{key}"), value.clone())));
        values.retain(|_, value| !value.is_empty());
        values
    }

    /// The variables the environments `names` have, with the value when it is the same in all.
    fn existing_variables(&self, names: &[String]) -> BTreeMap<String, Option<String>> {
        let mut out: BTreeMap<String, Option<String>> = BTreeMap::new();
        for name in names {
            let Ok(known) = self.environment(name) else {
                continue;
            };
            let mut values: BTreeMap<String, String> = known
                .secret_keys
                .iter()
                .map(|key| (key.clone(), String::new()))
                .chain(
                    known
                        .vars
                        .iter()
                        .map(|kv| (kv.key.clone(), kv.value.clone())),
                )
                .collect();
            values.extend(self.secrets.get(name));
            for (key, value) in values {
                out.entry(key)
                    .and_modify(|known| {
                        if known.as_ref() != Some(&value) {
                            *known = None;
                        }
                    })
                    .or_insert(Some(value));
            }
        }
        out
    }

    /// The variables of environment `name` that have no value.
    fn empty_variables(&self, name: &str) -> Vec<String> {
        let Ok(known) = self.environment(name) else {
            return Vec::new();
        };
        let stored = self.secrets.get(name);
        known
            .vars
            .iter()
            .filter(|kv| kv.enabled && kv.value.is_empty())
            .map(|kv| kv.key.clone())
            .chain(
                known
                    .secret_keys
                    .iter()
                    .filter(|key| stored.get(*key).is_none_or(String::is_empty))
                    .cloned(),
            )
            .collect()
    }

    /// The variables `item` reads that have a value neither in `values` nor in its own.
    fn missing_variables(
        &self,
        item: &CollectionItem,
        values: &BTreeMap<String, String>,
    ) -> Vec<String> {
        let Some(collection) = &self.collection else {
            return Vec::new();
        };
        let request = collection.effective_request(&item.relative_path, &item.request);
        // The last of the same name counts, also when it is empty.
        let own: HashMap<&str, bool> = request
            .pre_request_vars
            .iter()
            .filter(|kv| kv.enabled)
            .map(|kv| (kv.key.as_str(), !kv.value.is_empty()))
            .collect();
        let text = crate::run::all_variable_text(&request);
        let names: BTreeSet<String> = unresolved_variables(&text, &BTreeMap::new())
            .into_iter()
            .filter(|name| match own.get(name.as_str()) {
                Some(has_value) => !has_value,
                None => !values.contains_key(name),
            })
            .collect();
        names.into_iter().collect()
    }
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
