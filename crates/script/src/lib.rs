//! Request scripts for APICraft: pre-request, post-response and test scripts, run in a sandboxed
//! [Rhai](https://rhai.rs) engine. Scripts reach nothing outside what this crate hands them: no
//! files, no network, no processes, and a bounded number of operations.
//!
//! # What a script sees
//!
//! | Name | Phase | What |
//! | --- | --- | --- |
//! | `req` | all | the request: `req.url`, `req.method`, `req.body`, `req.headers` (map); `req.set_header(name, value)`, `req.remove_header(name)` |
//! | `res` | post-response, tests | the response: `res.status`, `res.body` (parsed JSON, else text), `res.text`, `res.headers` (map), `res.time` (ms); `res.header(name)` |
//! | `vars` | all | `vars.get(name)`, `vars.set(name, value)`, `vars.has(name)`: runtime variables, which later requests read as `{{name}}` |
//! | `env` | all | `env.get(name)`, `env.set(name, value)`: the active environment for this session |
//! | `log(value)`, `print(value)` | all | a line in the run's log |
//! | `test(name, \|\| { ... })` | all | a named check: it passes unless its closure throws |
//! | `expect(condition, message)`, `expect_eq(actual, expected)` | all | throw when the check fails |
//!
//! For simple scripts written for other `.bru` tools, method spellings such as `bru.setVar`,
//! `bru.getVar`, `bru.setEnvVar`, `bru.getEnvVar`, `res.getStatus()`, `res.getBody()`,
//! `res.getHeader(name)`, `req.setHeader(name, value)` and `req.getUrl()` also work. Their
//! JavaScript syntax does not: Rhai uses `let`, `==`, `#{ }` maps and `|| { }` closures.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use rhai::{Dynamic, Engine, EvalAltResult, FnPtr, ImmutableString, Map, NativeCallContext, Scope};
use serde::{Deserialize, Serialize};

/// Which script of a request runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    PreRequest,
    PostResponse,
    Tests,
}

impl Phase {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::PreRequest => "pre-request script",
            Self::PostResponse => "post-response script",
            Self::Tests => "tests",
        }
    }
}

/// The request as a script sees and changes it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

/// The response as a script sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ScriptResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub duration_ms: u128,
}

/// Everything a script reads and may change.
#[derive(Debug, Clone, Default)]
pub struct ScriptContext {
    /// Runtime variables (`vars.set`); they outlive the request.
    pub vars: BTreeMap<String, String>,
    /// The active environment's variables (`env.set` changes them for the session).
    pub env: BTreeMap<String, String>,
    pub request: ScriptRequest,
    pub response: Option<ScriptResponse>,
}

/// The result of one `test(...)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub error: Option<String>,
}

/// What a script run produced.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScriptOutcome {
    pub logs: Vec<String>,
    pub tests: Vec<TestResult>,
    /// The error that stopped the script, if one did.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    ctx: ScriptContext,
    logs: Vec<String>,
    tests: Vec<TestResult>,
}

type Shared = Rc<RefCell<State>>;

#[derive(Debug, Clone)]
struct ReqHandle(Shared);
#[derive(Debug, Clone)]
struct ResHandle(Shared);
#[derive(Debug, Clone)]
struct VarsHandle(Shared);
#[derive(Debug, Clone)]
struct EnvHandle(Shared);

/// A runtime value as stored in a variable: strings as they are, anything else as JSON.
fn dynamic_to_string(value: &Dynamic) -> String {
    if value.is_string() {
        return value.clone().into_string().unwrap_or_default();
    }
    if value.is_unit() {
        return String::new();
    }
    if (value.is_map() || value.is_array())
        && let Ok(json) = rhai::serde::from_dynamic::<serde_json::Value>(value)
    {
        return json.to_string();
    }
    value.to_string()
}

fn json_to_dynamic(value: &serde_json::Value) -> Dynamic {
    rhai::serde::to_dynamic(value).unwrap_or(Dynamic::UNIT)
}

fn headers_map(headers: &[(String, String)]) -> Map {
    let mut map = Map::new();
    for (k, v) in headers {
        map.insert(k.to_ascii_lowercase().into(), Dynamic::from(v.clone()));
    }
    map
}

fn find_header(headers: &[(String, String)], name: &str) -> Dynamic {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map_or(Dynamic::UNIT, |(_, v)| Dynamic::from(v.clone()))
}

fn response_or_err(state: &Shared) -> Result<ScriptResponse, Box<EvalAltResult>> {
    state
        .borrow()
        .ctx
        .response
        .clone()
        .ok_or_else(|| "there is no response yet (pre-request script)".into())
}

fn set_header(state: &Shared, name: &str, value: &Dynamic) {
    let value = dynamic_to_string(value);
    let mut st = state.borrow_mut();
    let headers = &mut st.ctx.request.headers;
    if let Some(existing) = headers
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
    {
        existing.1 = value;
    } else {
        headers.push((name.to_string(), value));
    }
}

fn register_request(engine: &mut Engine) {
    engine.register_type_with_name::<ReqHandle>("Request");
    engine.register_get("url", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.url.clone()
    });
    engine.register_set("url", |r: &mut ReqHandle, v: ImmutableString| {
        r.0.borrow_mut().ctx.request.url = v.to_string();
    });
    engine.register_get("method", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.method.clone()
    });
    engine.register_set("method", |r: &mut ReqHandle, v: ImmutableString| {
        r.0.borrow_mut().ctx.request.method = v.to_ascii_uppercase();
    });
    engine.register_get("body", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.body.clone()
    });
    engine.register_set("body", |r: &mut ReqHandle, v: Dynamic| {
        r.0.borrow_mut().ctx.request.body = dynamic_to_string(&v);
    });
    engine.register_get("headers", |r: &mut ReqHandle| {
        headers_map(&r.0.borrow().ctx.request.headers)
    });
    engine.register_fn("set_header", |r: &mut ReqHandle, n: &str, v: Dynamic| {
        set_header(&r.0, n, &v);
    });
    engine.register_fn("setHeader", |r: &mut ReqHandle, n: &str, v: Dynamic| {
        set_header(&r.0, n, &v);
    });
    engine.register_fn("remove_header", |r: &mut ReqHandle, n: &str| {
        r.0.borrow_mut()
            .ctx
            .request
            .headers
            .retain(|(k, _)| !k.eq_ignore_ascii_case(n));
    });
    engine.register_fn("header", |r: &mut ReqHandle, n: &str| {
        find_header(&r.0.borrow().ctx.request.headers, n)
    });
    engine.register_fn("getHeader", |r: &mut ReqHandle, n: &str| {
        find_header(&r.0.borrow().ctx.request.headers, n)
    });
    engine.register_fn("getUrl", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.url.clone()
    });
    engine.register_fn("setUrl", |r: &mut ReqHandle, v: &str| {
        r.0.borrow_mut().ctx.request.url = v.to_string();
    });
    engine.register_fn("getMethod", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.method.clone()
    });
    engine.register_fn("getBody", |r: &mut ReqHandle| {
        r.0.borrow().ctx.request.body.clone()
    });
    engine.register_fn("setBody", |r: &mut ReqHandle, v: Dynamic| {
        r.0.borrow_mut().ctx.request.body = dynamic_to_string(&v);
    });
}

fn register_response(engine: &mut Engine) {
    engine.register_type_with_name::<ResHandle>("Response");
    let status = |r: &mut ResHandle| -> Result<i64, Box<EvalAltResult>> {
        Ok(i64::from(response_or_err(&r.0)?.status))
    };
    engine.register_get("status", status);
    engine.register_fn("getStatus", status);
    let body = |r: &mut ResHandle| -> Result<Dynamic, Box<EvalAltResult>> {
        let resp = response_or_err(&r.0)?;
        Ok(
            serde_json::from_str::<serde_json::Value>(&resp.body).map_or_else(
                |_| Dynamic::from(resp.body.clone()),
                |j| json_to_dynamic(&j),
            ),
        )
    };
    engine.register_get("body", body);
    engine.register_fn("getBody", body);
    engine.register_get(
        "text",
        |r: &mut ResHandle| -> Result<String, Box<EvalAltResult>> {
            Ok(response_or_err(&r.0)?.body)
        },
    );
    let headers = |r: &mut ResHandle| -> Result<Map, Box<EvalAltResult>> {
        Ok(headers_map(&response_or_err(&r.0)?.headers))
    };
    engine.register_get("headers", headers);
    engine.register_fn("getHeaders", headers);
    let header = |r: &mut ResHandle, n: &str| -> Result<Dynamic, Box<EvalAltResult>> {
        Ok(find_header(&response_or_err(&r.0)?.headers, n))
    };
    engine.register_fn("header", header);
    engine.register_fn("getHeader", header);
    let time = |r: &mut ResHandle| -> Result<i64, Box<EvalAltResult>> {
        Ok(i64::try_from(response_or_err(&r.0)?.duration_ms).unwrap_or(i64::MAX))
    };
    engine.register_get("time", time);
    engine.register_fn("getResponseTime", time);
}

fn register_vars(engine: &mut Engine) {
    engine.register_type_with_name::<VarsHandle>("Vars");
    engine.register_type_with_name::<EnvHandle>("Env");
    let get_var = |h: &mut VarsHandle, n: &str| {
        h.0.borrow()
            .ctx
            .vars
            .get(n)
            .map_or(Dynamic::UNIT, |v| Dynamic::from(v.clone()))
    };
    let set_var = |h: &mut VarsHandle, n: &str, v: Dynamic| {
        h.0.borrow_mut()
            .ctx
            .vars
            .insert(n.to_string(), dynamic_to_string(&v));
    };
    engine.register_fn("get", get_var);
    engine.register_fn("set", set_var);
    engine.register_fn("getVar", get_var);
    engine.register_fn("setVar", set_var);
    engine.register_fn("has", |h: &mut VarsHandle, n: &str| {
        h.0.borrow().ctx.vars.contains_key(n)
    });
    engine.register_fn("hasVar", |h: &mut VarsHandle, n: &str| {
        h.0.borrow().ctx.vars.contains_key(n)
    });
    // `bru` is the vars handle too, so `bru.getEnvVar` needs these on it.
    engine.register_fn("getEnvVar", |h: &mut VarsHandle, n: &str| {
        h.0.borrow()
            .ctx
            .env
            .get(n)
            .map_or(Dynamic::UNIT, |v| Dynamic::from(v.clone()))
    });
    engine.register_fn("setEnvVar", |h: &mut VarsHandle, n: &str, v: Dynamic| {
        h.0.borrow_mut()
            .ctx
            .env
            .insert(n.to_string(), dynamic_to_string(&v));
    });
    engine.register_fn("get", |h: &mut EnvHandle, n: &str| {
        h.0.borrow()
            .ctx
            .env
            .get(n)
            .map_or(Dynamic::UNIT, |v| Dynamic::from(v.clone()))
    });
    engine.register_fn("set", |h: &mut EnvHandle, n: &str, v: Dynamic| {
        h.0.borrow_mut()
            .ctx
            .env
            .insert(n.to_string(), dynamic_to_string(&v));
    });
    engine.register_fn("has", |h: &mut EnvHandle, n: &str| {
        h.0.borrow().ctx.env.contains_key(n)
    });
}

fn register_checks(engine: &mut Engine, state: &Shared) {
    let st = state.clone();
    engine.register_fn(
        "test",
        move |ctx: NativeCallContext, name: &str, body: FnPtr| {
            let result = body.call_within_context::<Dynamic>(&ctx, ());
            st.borrow_mut().tests.push(TestResult {
                name: name.to_string(),
                passed: result.is_ok(),
                error: result.err().map(|e| e.to_string()),
            });
        },
    );
    engine.register_fn("expect", |cond: bool| -> Result<(), Box<EvalAltResult>> {
        if cond {
            Ok(())
        } else {
            Err("expectation failed".into())
        }
    });
    engine.register_fn(
        "expect",
        |cond: bool, message: &str| -> Result<(), Box<EvalAltResult>> {
            if cond { Ok(()) } else { Err(message.into()) }
        },
    );
    engine.register_fn(
        "expect_eq",
        |actual: Dynamic, expected: Dynamic| -> Result<(), Box<EvalAltResult>> {
            let a = dynamic_to_string(&actual);
            let e = dynamic_to_string(&expected);
            if a == e {
                Ok(())
            } else {
                Err(format!("expected {e}, got {a}").into())
            }
        },
    );
    let st = state.clone();
    engine.register_fn("log", move |v: Dynamic| {
        st.borrow_mut().logs.push(dynamic_to_string(&v));
    });
    let st = state.clone();
    engine.on_print(move |text| st.borrow_mut().logs.push(text.to_string()));
    let st = state.clone();
    engine.on_debug(move |text, _, _| st.borrow_mut().logs.push(text.to_string()));
}

/// A sandboxed engine for `state`.
fn engine_for(state: &Shared) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_operations(2_000_000);
    engine.set_max_call_levels(64);
    engine.set_max_expr_depths(128, 64);
    engine.set_max_string_size(16 * 1024 * 1024);
    engine.set_max_array_size(1_000_000);
    engine.set_max_map_size(1_000_000);
    engine.disable_symbol("eval");
    register_request(&mut engine);
    register_response(&mut engine);
    register_vars(&mut engine);
    register_checks(&mut engine, state);
    engine
}

/// Runs `source` as `phase` against `ctx`, and writes back what the script changed (variables,
/// environment, and in the pre-request phase the request).
pub fn run_script(phase: Phase, source: &str, ctx: &mut ScriptContext) -> ScriptOutcome {
    if source.trim().is_empty() {
        return ScriptOutcome::default();
    }
    let state: Shared = Rc::new(RefCell::new(State {
        ctx: ctx.clone(),
        logs: Vec::new(),
        tests: Vec::new(),
    }));
    let engine = engine_for(&state);
    let mut scope = Scope::new();
    scope.push("req", ReqHandle(state.clone()));
    scope.push_constant("res", ResHandle(state.clone()));
    scope.push_constant("vars", VarsHandle(state.clone()));
    scope.push_constant("bru", VarsHandle(state.clone()));
    scope.push_constant("env", EnvHandle(state.clone()));

    let result = engine.run_with_scope(&mut scope, source);
    drop(scope);
    drop(engine);

    let st = state.take();
    let mut new_ctx = st.ctx;
    if phase != Phase::PreRequest {
        // Only a pre-request script can still change what is sent.
        new_ctx.request = ctx.request.clone();
    }
    *ctx = new_ctx;
    ScriptOutcome {
        logs: st.logs,
        tests: st.tests,
        error: result.err().map(|e| format!("{}: {e}", phase.label())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(body: &str) -> ScriptResponse {
        ScriptResponse {
            status: 200,
            headers: vec![(String::from("X-Rate"), String::from("9"))],
            body: body.to_string(),
            duration_ms: 5,
        }
    }

    #[test]
    fn pre_request_changes_request_and_vars() {
        let mut ctx = ScriptContext {
            request: ScriptRequest {
                method: String::from("GET"),
                url: String::from("http://h/a"),
                ..ScriptRequest::default()
            },
            ..ScriptContext::default()
        };
        let out = run_script(
            Phase::PreRequest,
            r#"
                let n = 2 + 3;
                vars.set("n", n);
                bru.setVar("who", "ada");
                req.set_header("X-Trace", "t-" + n);
                req.url = req.url + "?n=" + n;
                log("ready " + vars.get("who"));
            "#,
            &mut ctx,
        );
        assert_eq!(out.error, None);
        assert_eq!(ctx.vars.get("n").map(String::as_str), Some("5"));
        assert_eq!(ctx.request.url, "http://h/a?n=5");
        assert_eq!(
            ctx.request.headers,
            vec![(String::from("X-Trace"), String::from("t-5"))]
        );
        assert_eq!(out.logs, vec![String::from("ready ada")]);
    }

    #[test]
    fn post_response_reads_json_and_tests_record_results() {
        let mut ctx = ScriptContext {
            response: Some(response(r#"{"token":"abc","items":[1,2,3]}"#)),
            ..ScriptContext::default()
        };
        let out = run_script(
            Phase::Tests,
            r#"
                bru.setVar("token", res.getBody().token);
                test("status ok", || expect(res.status == 200));
                test("three items", || expect_eq(res.body.items.len(), 3));
                test("fails", || expect(res.header("x-rate") == "10", "rate should be 10"));
            "#,
            &mut ctx,
        );
        assert_eq!(out.error, None);
        assert_eq!(ctx.vars.get("token").map(String::as_str), Some("abc"));
        assert_eq!(out.tests.len(), 3);
        assert!(out.tests[0].passed && out.tests[1].passed);
        assert!(!out.tests[2].passed);
        assert!(
            out.tests[2]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("rate should be 10"))
        );
    }

    #[test]
    fn errors_and_runaway_loops_are_reported_not_fatal() {
        let mut ctx = ScriptContext::default();
        let out = run_script(Phase::PostResponse, "res.status", &mut ctx);
        assert!(out.error.is_some());
        let out = run_script(Phase::PreRequest, "loop { }", &mut ctx);
        assert!(out.error.is_some());
        let out = run_script(Phase::PreRequest, "let x = ;", &mut ctx);
        assert!(out.error.is_some());
    }
}
