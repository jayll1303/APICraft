//! `collection.import` with the files in `fixtures/`. Every secret in them starts with
//! `fixture-`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}

struct Setup {
    dir: PathBuf,
    session: EngineSession,
}

impl Setup {
    fn new(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("apicraft_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("collection");
        std::fs::create_dir_all(&root)?;
        std::fs::write(root.join("bruno.json"), r#"{"name":"C"}"#)?;
        let mut session = EngineSession::default();
        session.dispatch(EngineCommand::OpenCollection { path: root.clone() })?;
        session.secrets = SecretStore::at(dir.join("secrets.json"), Err(String::from("a test")));
        Ok(Self { dir, session })
    }

    fn read(&self, name: &str) -> std::io::Result<String> {
        std::fs::read_to_string(self.dir.join("collection").join(name))
    }

    fn import(&mut self, files: &[&str], more: Value) -> Result<Value, EngineError> {
        let files: Vec<PathBuf> = files.iter().map(|f| fixture(f)).collect();
        let mut args = json!({"files": files});
        if let (Some(args), Some(more)) = (args.as_object_mut(), more.as_object()) {
            args.extend(more.clone());
        }
        self.session.dispatch_json("collection.import", &args)
    }

    fn curl(&mut self, path: &str) -> Result<String, Box<dyn std::error::Error>> {
        let out = self
            .session
            .dispatch_json("request.curl", &json!({"path": path}))?;
        Ok(out["command"].as_str().ok_or("no command")?.to_string())
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn every_file(dir: &Path, out: &mut Vec<(PathBuf, String)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            every_file(&path, out)?;
        } else {
            let text = std::fs::read_to_string(&path)?;
            out.push((path, text));
        }
    }
    Ok(())
}

/// What a report lists as left out, as `kind|location|detail`.
fn left_out(report: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    Ok(report["unsupported"]
        .as_array()
        .ok_or("unsupported")?
        .iter()
        .map(|u| {
            [&u["kind"], &u["location"], &u["detail"]]
                .map(|v| v.as_str().unwrap_or_default())
                .join("|")
        })
        .collect())
}

const POSTMAN: &[&str] = &[
    "postman/shop.postman_collection.json",
    "postman/staging.postman_environment.json",
    "postman/production.postman_environment.json",
];

#[test]
fn a_postman_collection_becomes_requests_that_send_the_same() -> TestResult {
    let mut s = Setup::new("import_postman")?;
    let out = s.import(POSTMAN, json!({"environment": "Staging"}))?;
    assert_eq!(out["title"], "Shop");
    assert_eq!(out["environments"], json!(["Staging", "Production"]));
    assert_eq!(s.session.active_environment_name(), Some("Staging"));

    let list = s.session.dispatch_json("collection.list", &json!({}))?;
    let paths: Vec<&str> = list["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .filter_map(|r| r["path"].as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "Health.bru",
            "Orders/Find orders.bru",
            "Orders/Find orders (2).bru",
            "Orders/Admin/Log in.bru",
            "Upload.bru",
            "Sign.bru",
        ],
        "in Postman's order"
    );

    // A variable inside a variable, the folder's API key, a path parameter, a name with a colon.
    let find = s.curl("Orders/Find orders.bru")?;
    assert!(
        find.contains(
            "'https://staging.shop.test/v1/orders/42?filter%3Astate=open&limit=20&q=a%20b'"
        ),
        "{find}"
    );
    assert!(find.contains("X-Api-Key: fixture-api-key-1"), "{find}");
    assert!(
        !find.contains("X-Debug") && !find.contains("Bearer"),
        "{find}"
    );
    // `noauth` in a request and in a folder switches the inherited auth off.
    assert!(!s.curl("Health.bru")?.contains("Bearer"));
    let login = s.curl("Orders/Admin/Log in.bru")?;
    assert!(!login.contains("X-Api-Key"), "{login}");
    assert!(
        login.contains("{\n  \"user\": \"ada\",\n  \"password\": \"fixture-password-1\"\n}"),
        "{login}"
    );
    let sign = s.curl("Sign.bru")?;
    assert!(
        sign.contains("'https://api.shop.test/signed?api_key=fixture-query-key-1'"),
        "{sign}"
    );
    let upload = s.read("Upload.bru")?;
    assert!(upload.contains("photo: @file(photo.png)"), "{upload}");
    assert!(
        s.read("Orders/folder.bru")?
            .contains("Everything about orders.")
    );

    s.session
        .dispatch_json("env.select", &json!({"name": "Production"}))?;
    assert!(
        s.curl("Health.bru")?
            .contains("'https://api.shop.test/v1/health'")
    );
    Ok(())
}

#[test]
fn no_secret_is_written_into_the_collection_or_the_report() -> TestResult {
    let mut s = Setup::new("import_secrets")?;
    let out = s.import(POSTMAN, json!({}))?;
    let mut files = vec![(PathBuf::from("the report"), out.to_string())];
    every_file(&s.dir.join("collection"), &mut files)?;
    assert!(files.len() > 8, "{files:?}");
    for (path, text) in &files {
        assert!(!text.contains("fixture-"), "{}: {text}", path.display());
    }
    // They are where secrets belong, for each environment.
    let stored = std::fs::read_to_string(s.dir.join("secrets.json"))?;
    let stored: Value = serde_json::from_str(&stored)?;
    assert_eq!(stored["Staging"]["session"], "fixture-session-1");
    assert_eq!(stored["Staging"]["pin code"], "fixture-vault-1");
    for name in ["Staging", "Production"] {
        assert_eq!(stored[name]["apiKey"], "fixture-api-key-1");
        assert_eq!(stored[name]["password"], "fixture-password-1");
    }
    Ok(())
}

#[test]
fn the_report_counts_requests_and_lists_what_was_left_out() -> TestResult {
    let mut s = Setup::new("import_report")?;
    let out = s.import(POSTMAN, json!({"environment": "Staging"}))?;
    assert_eq!(
        out["summary"],
        json!({"imported": 6, "ready": 2, "missing_variables": 2, "unsupported_scripts": 1})
    );
    let request = |path: &str| {
        out["requests"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["path"] == path)
            .cloned()
            .unwrap_or_default()
    };
    assert_eq!(request("Health.bru")["ready"], true);
    assert_eq!(request("Orders/Find orders.bru")["ready"], true);
    assert_eq!(
        request("Orders/Find orders (2).bru")["missing_variables"],
        json!(["orderId"])
    );
    // The script is the folder's.
    assert_eq!(
        request("Orders/Admin/Log in.bru")["unsupported_scripts"],
        true
    );
    assert_eq!(request("Upload.bru")["missing_variables"], json!(["$guid"]));
    assert_eq!(request("Sign.bru")["ready"], false);

    let left = left_out(&out)?;
    for wanted in [
        "example|Health|1 saved responses",
        "script|Orders / Admin|test script, 3 lines of JavaScript",
        "value|Upload|line breaks in the form field 'note' became spaces",
        "body|Upload|the form field 'photo' uploads 'photo.png'; copy that file to the collection's folder",
        "auth|Sign|'awsv4' authentication",
        "method|Purge|the method PURGE; not imported",
        "variable|Shop|Postman's own variable {{$guid}}, used 1 times",
    ] {
        assert!(
            left.iter().any(|l| l == wanted),
            "no '{wanted}' in {left:#?}"
        );
    }
    assert_eq!(left.len(), 7, "{left:#?}");

    // Production has no value for the session, which only some requests would need.
    let again = s.import(
        POSTMAN,
        json!({"environment": "Production", "overwrite": true}),
    )?;
    assert_eq!(again["needs_values"], json!(["session"]));
    Ok(())
}

#[test]
fn importing_again_keeps_files_and_values_unless_told_otherwise() -> TestResult {
    let mut s = Setup::new("import_again")?;
    s.import(POSTMAN, json!({}))?;
    let environment = s.read("environments/Staging.bru")?;
    let request = s.read("Orders/Find orders.bru")?;
    s.session.dispatch_json(
        "env.set_var",
        &json!({"name": "Staging", "key": "host", "value": "localhost"}),
    )?;

    let again = s.import(POSTMAN, json!({}))?;
    assert_eq!(again["summary"]["imported"], 0);
    assert_eq!(again["skipped"].as_array().map(Vec::len), Some(8));
    assert!(
        s.read("environments/Staging.bru")?
            .contains("host: localhost")
    );
    let kept = again["kept_variables"].to_string();
    assert!(kept.contains("Staging: host"), "{kept}");

    let over = s.import(POSTMAN, json!({"overwrite": true}))?;
    assert_eq!(over["summary"]["imported"], 6);
    assert_eq!(
        s.read("environments/Staging.bru")?,
        environment,
        "no second set of secrets"
    );
    assert_eq!(s.read("Orders/Find orders.bru")?, request);
    Ok(())
}

#[test]
fn refuses_what_it_cannot_import() -> TestResult {
    let mut s = Setup::new("import_refused")?;
    let file = s.dir.join("x.json");
    for (text, wanted) in [
        (r#"{"hello": 1}"#, "not a file APICraft can import"),
        (r#"{"order": [], "requests": []}"#, "Collection v2.1"),
    ] {
        std::fs::write(&file, text)?;
        let result = s
            .session
            .dispatch_json("collection.import", &json!({"files": [file]}));
        let error = result.err().ok_or("imported")?.to_string();
        assert!(error.contains(wanted), "{error}");
    }
    let twice = s.import(&[POSTMAN[0], POSTMAN[0]], json!({}));
    assert!(twice.is_err_and(|e| e.to_string().contains("one Postman collection")));
    let none = s.import(POSTMAN, json!({"environment": "Dev"}));
    assert!(none.is_err_and(|e| e.to_string().contains("Staging, Production")));
    assert!(
        s.session
            .active_collection()
            .is_some_and(|c| c.items.is_empty())
    );
    Ok(())
}

const INSOMNIA: &[&str] = &["insomnia/shop.yaml"];

#[test]
fn an_insomnia_collection_becomes_requests_that_send_the_same() -> TestResult {
    let mut s = Setup::new("import_insomnia")?;
    let out = s.import(INSOMNIA, json!({}))?;
    assert_eq!(out["title"], "Shop");
    assert_eq!(out["environments"], json!(["Staging", "Production"]));

    let list = s.session.dispatch_json("collection.list", &json!({}))?;
    let paths: Vec<&str> = list["requests"]
        .as_array()
        .ok_or("requests")?
        .iter()
        .filter_map(|r| r["path"].as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "Health.bru",
            "Orders/Log in.bru",
            "Orders/Find order.bru",
            "Orders/Search.bru",
            "Upload.bru",
        ],
        "in Insomnia's order"
    );

    // Nested variables, the folder's auth and headers, a path parameter and a plus sign.
    let find = s.curl("Orders/Find order.bru")?;
    assert!(
        find.contains("'https://staging.shop.test/v1/orders/42?q=a%20b&size=20&sign=1%2B1'"),
        "{find}"
    );
    assert!(find.contains("Bearer fixture-token-1"), "{find}");
    assert!(find.contains("X-Shop: 7"), "{find}");
    assert!(
        find.contains("application/json") && !find.contains("text/plain"),
        "{find}"
    );
    let login = s.curl("Orders/Log in.bru")?;
    assert!(!login.contains("Bearer"), "{login}");
    assert!(
        login.contains(r#"{"user": "ada", "password": "fixture-password-1"}"#),
        "{login}"
    );
    let search = s.curl("Orders/Search.bru")?;
    assert!(
        search.contains("X-Api-Key: fixture-api-key-1") && search.contains("query Find"),
        "{search}"
    );
    let upload = s.read("Upload.bru")?;
    assert!(upload.contains("photo: @file(photo.png)"), "{upload}");
    // The boundary is only known when the form is sent.
    assert!(!upload.contains("Content-Type"), "{upload}");

    s.session
        .dispatch_json("env.select", &json!({"name": "Production"}))?;
    assert!(
        s.curl("Health.bru")?
            .contains("'https://shop.test/v1/health'")
    );
    Ok(())
}

#[test]
fn an_insomnia_import_reports_what_it_left_out_and_shows_no_secret() -> TestResult {
    let mut s = Setup::new("import_insomnia_report")?;
    let out = s.import(INSOMNIA, json!({}))?;
    assert_eq!(
        out["summary"],
        json!({"imported": 5, "ready": 3, "missing_variables": 1, "unsupported_scripts": 1})
    );
    // Insomnia encrypts its vault, so the value has to be typed in.
    assert_eq!(out["needs_values"], json!(["vault.signing"]));
    let left = left_out(&out)?;
    for wanted in [
        "method|Live prices|a WebSocket request; not imported",
        "script|Orders / Log in|test script, 2 lines of JavaScript",
        "setting|Upload|redirects are not followed",
        "body|Upload|the form field 'photo' uploads 'photo.png'; copy that file to the collection's folder",
        "setting|Shop|1 stored cookies",
        "variable|Shop|Insomnia's template tag or filter {{$uuid}}, used 1 times",
    ] {
        assert!(
            left.iter().any(|l| l == wanted),
            "no '{wanted}' in {left:#?}"
        );
    }
    assert_eq!(left.len(), 6, "{left:#?}");

    let mut files = vec![(PathBuf::from("the report"), out.to_string())];
    every_file(&s.dir.join("collection"), &mut files)?;
    assert!(files.len() > 7, "{files:?}");
    for (path, text) in &files {
        assert!(!text.contains("fixture-"), "{}: {text}", path.display());
    }
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(s.dir.join("secrets.json"))?)?;
    assert_eq!(stored["Staging"]["token"], "fixture-token-1");
    assert_eq!(stored["Production"]["token"], "fixture-token-2");
    assert!(!stored.to_string().contains("fixture-encrypted"));
    Ok(())
}

#[test]
fn an_older_insomnia_export_is_imported_too() -> TestResult {
    let mut s = Setup::new("import_insomnia_v4")?;
    let out = s.import(&["insomnia/shop-v4.json"], json!({}))?;
    assert_eq!(out["title"], "Old shop");
    assert_eq!(out["environments"], json!(["Local"]));
    assert_eq!(
        out["summary"],
        json!({"imported": 2, "ready": 1, "missing_variables": 0, "unsupported_scripts": 1})
    );
    assert_eq!(
        left_out(&out)?,
        [
            "script|Orders / Add order|pre-request script, 1 lines of JavaScript",
            "method|Stock|a gRPC request; not imported",
        ]
    );
    let add = s.curl("Orders/Add order.bru")?;
    assert!(
        add.contains("'http://localhost:3000/orders'") && add.contains(r#"{"note": "hi"}"#),
        "{add}"
    );
    assert!(!s.read("Orders/Add order.bru")?.contains("fixture-"));

    let both = s.import(&[POSTMAN[0], INSOMNIA[0]], json!({}));
    assert!(both.is_err_and(|e| e.to_string().contains("one after the other")));
    Ok(())
}

#[test]
fn imported_secrets_go_to_the_keychain_and_obey_a_host_limit() -> TestResult {
    let mut s = Setup::new("import_keychain")?;
    let keychain = Arc::new(crate::secrets::tests::Memory::default());
    let open = |dir: &Path| SecretStore::at(dir.join("secrets.json"), Ok(keychain.clone()));
    s.session.secrets = open(&s.dir);
    s.import(INSOMNIA, json!({}))?;

    let mut files = Vec::new();
    every_file(&s.dir, &mut files)?;
    for (path, text) in &files {
        assert!(!text.contains("fixture-"), "{}: {text}", path.display());
    }
    assert!(!s.dir.join("secrets.json").exists());
    let stored = open(&s.dir);
    assert_eq!(stored.status().store, "keychain");
    let value = |env: &str| stored.get(env).get("token").cloned();
    assert_eq!(value("Staging").as_deref(), Some("fixture-token-1"));
    assert_eq!(value("Production").as_deref(), Some("fixture-token-2"));

    // The request goes to staging.shop.test.
    s.session.dispatch_json(
        "secrets.limit",
        &json!({"key": "token", "hosts": ["other.test"]}),
    )?;
    let refused = s.curl("Orders/Find order.bru").err().ok_or("allowed")?;
    let refused = refused.to_string();
    assert!(
        refused.contains("'token' may only be sent to other.test"),
        "{refused}"
    );
    // Importing again, even over the old value, keeps the limit.
    s.import(INSOMNIA, json!({"overwrite": true}))?;
    assert!(s.curl("Orders/Find order.bru").is_err());
    s.session.dispatch_json(
        "secrets.limit",
        &json!({"key": "token", "hosts": ["*.shop.test"]}),
    )?;
    assert!(
        s.curl("Orders/Find order.bru")?
            .contains("Bearer fixture-token-1")
    );
    Ok(())
}

#[test]
fn an_import_cannot_put_a_variable_where_tokens_are() -> TestResult {
    let mut s = Setup::new("import_reserved")?;
    let file = s.dir.join("x.json");
    std::fs::write(
        &file,
        r#"{"name": "E", "values": [{"key": "$oauth2.credentials", "value": "x", "type": "secret"}]}"#,
    )?;
    let refused = s
        .session
        .dispatch_json("collection.import", &json!({"files": [file]}));
    assert!(refused.is_err_and(|e| e.to_string().contains("cannot start with $oauth2.")));
    assert!(s.read("environments/E.bru").is_err());
    Ok(())
}

/// An environment `staging` with a variable and a secret.
fn with_staging(tag: &str) -> Result<Setup, Box<dyn std::error::Error>> {
    let mut s = Setup::new(tag)?;
    s.session
        .dispatch_json("env.create", &json!({"name": "staging"}))?;
    for (key, value, secret) in [
        ("tenant", "mine", false),
        ("host", "old.test", false),
        ("pin", "fixture-pin-1", true),
    ] {
        s.session.dispatch_json(
            "env.set_var",
            &json!({"key": key, "value": value, "secret": secret}),
        )?;
    }
    Ok(s)
}

fn environment_files(s: &Setup) -> std::io::Result<Vec<String>> {
    std::fs::read_dir(s.dir.join("collection/environments"))?
        .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
        .collect()
}

#[test]
fn an_import_completes_an_environment_written_with_other_capitals() -> TestResult {
    let mut s = with_staging("import_case")?;
    let file = s.dir.join("env.json");
    std::fs::write(
        &file,
        r#"{"name": "Staging", "values": [{"key": "host", "value": "new.test"},
            {"key": "extra", "value": "1"}, {"key": "pin", "value": "fixture-pin-2", "type": "secret"}]}"#,
    )?;
    let mut import = |overwrite: bool| {
        s.session.dispatch_json(
            "collection.import",
            &json!({"files": [&file], "overwrite": overwrite}),
        )
    };
    let report = import(false)?;
    assert_eq!(report["environments"], json!(["staging"]));
    assert_eq!(
        report["kept_variables"],
        json!(["staging: host", "staging: pin"])
    );
    let replaced = import(true)?;
    assert_eq!(replaced["kept_variables"], json!([]));

    assert_eq!(environment_files(&s)?, ["staging.bru"]);
    let text = s.read("environments/staging.bru")?;
    for part in ["tenant: mine", "host: new.test", "extra: 1", "pin"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let values = s.session.environment_values("staging");
    assert_eq!(values.get("pin").map(String::as_str), Some("fixture-pin-2"));
    assert_eq!(s.session.active_environment_name(), Some("staging"));
    Ok(())
}

#[test]
fn creating_an_environment_never_empties_one() -> TestResult {
    let mut s = with_staging("create_case")?;
    let before = s.read("environments/staging.bru")?;
    // The last two are the same file name once the characters no file may have are replaced.
    s.session
        .dispatch_json("env.create", &json!({"name": "a-b"}))?;
    for name in ["Staging", "STAGING ", "a/b", "A:B"] {
        let refused = s
            .session
            .dispatch_json("env.create", &json!({"name": name}));
        assert!(
            matches!(refused, Err(EngineError::AlreadyExists(_))),
            "{name}: {refused:?}"
        );
    }
    assert_eq!(s.read("environments/staging.bru")?, before);
    assert_eq!(environment_files(&s)?.len(), 2);
    Ok(())
}

#[test]
fn requests_and_folders_with_other_capitals_are_kept() -> TestResult {
    let mut s = Setup::new("request_case")?;
    let old = "meta {\n  name: old\n  type: http\n  seq: 1\n}\n\nget {\n  url: http://h/old\n}\n";
    std::fs::create_dir_all(s.dir.join("collection/users"))?;
    std::fs::write(s.dir.join("collection/users/list.bru"), old)?;
    s.session.dispatch_json("collection.reload", &json!({}))?;
    s.session
        .dispatch_json("folder.create", &json!({"path": "Users"}))?;
    s.session.dispatch_json(
        "request.create",
        &json!({"folder": "users", "name": "List", "url": "http://h/new"}),
    )?;
    assert_eq!(s.read("users/list.bru")?, old);

    let file = s.dir.join("c.json");
    std::fs::write(
        &file,
        r#"{"info": {"name": "C"}, "item": [{"name": "Users", "item": [
            {"name": "LIST", "request": {"url": "http://h/{{nobody}}"}}]}]}"#,
    )?;
    let mut import = |overwrite: bool| {
        s.session.dispatch_json(
            "collection.import",
            &json!({"files": [&file], "overwrite": overwrite}),
        )
    };
    import(false)?;
    let replaced = import(true)?;
    assert_eq!(replaced["summary"]["missing_variables"], 1, "{replaced}");
    if cfg!(windows) {
        assert_eq!(replaced["requests"][0]["path"], "users/list.bru");
    }
    Ok(())
}

#[test]
fn the_history_of_one_collection_shows_no_secret_after_the_next_is_opened() -> TestResult {
    let mut s = Setup::new("history_case")?;
    s.session.set_agent_dir(s.dir.join("agent"));
    s.session
        .dispatch_json("env.create", &json!({"name": "dev"}))?;
    s.session.dispatch_json(
        "env.set_var",
        &json!({"key": "api_key", "value": "fixture-key-1", "secret": true}),
    )?;
    std::fs::write(
        s.dir.join("collection/r.bru"),
        "meta {\n  name: R\n}\n\nget {\n  url: http://127.0.0.1:1/x?key={{api_key}}\n}\n",
    )?;
    s.session.dispatch_json("collection.reload", &json!({}))?;
    let run = json!({"path": "r.bru"});
    s.session.dispatch_json("request.run", &run)?;
    s.session.enable_agent_mode();
    s.session.dispatch_json("request.run", &run)?;

    let first = s.dir.join("collection");
    let other = s.dir.join("other");
    s.session
        .dispatch_json("collection.create", &json!({"path": other}))?;
    let history = s.session.dispatch_json("history.list", &json!({}))?;
    let shown = history.to_string();
    assert!(!shown.contains("fixture-key-1"), "{shown}");
    assert_eq!(shown.matches("[secret:api_key]").count(), 2, "{shown}");

    // A line of the history still leads to the request, which is sent with the real value.
    let path = history["entries"][0]["path"].clone();
    s.session
        .dispatch_json("collection.open", &json!({"path": first}))?;
    s.session.secrets = SecretStore::at(s.dir.join("secrets.json"), Err(String::from("a test")));
    let plan = s
        .session
        .plan_run(Path::new(path.as_str().ok_or("no path")?), None)?;
    assert!(plan.prepared()?.url.contains("fixture-key-1"));
    Ok(())
}

/// An import, or a step of it, that takes time in proportion to the square of its size needs
/// minutes for this many.
#[test]
fn thousands_of_requests_are_imported_in_reasonable_time() -> TestResult {
    const COUNT: usize = 3000;
    let mut s = Setup::new("import_many")?;
    let file = s.dir.join("many.json");
    let items: Vec<Value> = (0..COUNT)
        .map(|n| {
            json!({"name": "Same name", "request": {
                "method": "GET",
                "url": format!("https://api.test/{n}/{{{{v{n}}}}}"),
                "auth": {"type": "bearer", "bearer": [{"key": "token", "value": format!("fixture-token-{n:05}")}]},
            }})
        })
        .collect();
    let variables: Vec<Value> = (0..COUNT)
        .map(|n| json!({"key": format!("v{n}"), "value": if n == 7 { "" } else { "1" }}))
        .collect();
    let schema = "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";
    let doc =
        json!({"info": {"name": "Many", "schema": schema}, "item": items, "variable": variables});
    std::fs::write(&file, doc.to_string())?;

    let started = std::time::Instant::now();
    let out = s
        .session
        .dispatch_json("collection.import", &json!({"files": [file]}))?;
    let took = started.elapsed();
    assert_eq!(out["summary"]["imported"], COUNT);
    assert_eq!(out["summary"]["missing_variables"], 1);
    assert_eq!(out["summary"]["ready"], COUNT - 1);
    let environment = out["environment"].as_str().ok_or("no environment")?;
    assert_eq!(s.session.secrets.get(environment).len(), COUNT);
    assert!(took.as_secs() < 45, "{took:?}");
    Ok(())
}
