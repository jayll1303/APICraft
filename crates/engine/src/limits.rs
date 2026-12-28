//! Secrets that may only go to chosen hosts.
//!
//! A run gives a limited secret to variables and scripts only when the request goes to one of its
//! hosts. The finished request, and every redirect, is then searched for limited values that got
//! in some other way: a copy in a runtime variable, or an address the server made up. The rules
//! are the same for people, scripts and agents.

use std::collections::BTreeMap;
use std::fmt;
use std::net::Ipv6Addr;

use apicraft_core::{BruRequest, interpolate, unresolved_variables};
use apicraft_http::{PreparedRequest, request_host};

use crate::agent::host_allowed;
use crate::{EngineError, Redactor};

type Vars = BTreeMap<String, String>;

/// `hosts` as they are stored: lowercase, checked, without duplicates.
///
/// # Errors
/// Names the first one that is not a host.
pub(crate) fn parse_hosts(hosts: &[String]) -> Result<Vec<String>, EngineError> {
    let mut out: Vec<String> = Vec::new();
    for host in hosts.iter().flat_map(|h| h.split(',')).map(str::trim) {
        if host.is_empty() {
            continue;
        }
        let host = host.to_ascii_lowercase();
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let host = if bare.parse::<Ipv6Addr>().is_ok() {
            bare.to_string()
        } else {
            host
        };
        let (name, wide) = match host.strip_prefix("*.") {
            Some(base) => (base, true),
            None => (host.as_str(), false),
        };
        let plain = name.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });
        // `*.com` would be no limit at all.
        if !(plain && (!wide || name.contains('.')) || host.parse::<Ipv6Addr>().is_ok()) {
            return Err(EngineError::InvalidArgs(format!(
                "'{host}' is not a host: give a name such as api.example.com, or \
                 *.example.com for a domain and its subdomains, without https://, port or path"
            )));
        }
        if !out.contains(&host) {
            out.push(host);
        }
    }
    Ok(out)
}

#[derive(Clone)]
struct Limited {
    key: String,
    value: String,
    hosts: Vec<String>,
}

/// What a run may do with the secrets that are limited or cannot be read.
#[derive(Clone, Default)]
pub struct SecretRules {
    /// The limited secrets of the active environment.
    own: Vec<Limited>,
    /// Every other limited value the session knows: those of the other environments.
    others: Vec<Limited>,
    /// Secrets without a value, and why.
    unreadable: Option<(Vec<String>, String)>,
    /// Secret values given for this session alone, by name: to hide them.
    given: Vec<(String, String)>,
}

/// Leaves the values out.
impl fmt::Debug for SecretRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRules").finish_non_exhaustive()
    }
}

/// The host `url` leads to once `vars` are filled in; none when that is not known yet.
fn target(url: &str, vars: &Vars) -> Option<String> {
    let url = interpolate(url.trim(), vars);
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", &url));
    // The rest may still hold variables without a value, which no parser takes.
    let authority = rest.split(['/', '?', '#']).next()?;
    request_host(&format!("{scheme}://{authority}/"))
}

fn allows(limited: &Limited, host: Option<&str>) -> bool {
    !limited.hosts.is_empty() && host.is_some_and(|h| host_allowed(h, &limited.hosts))
}

fn refusal(limited: &Limited, host: Option<&str>) -> String {
    format!(
        "secret '{}' may only be sent to {}, not to {}",
        limited.key,
        limited.hosts.join(", "),
        host.unwrap_or("an address that is not known")
    )
}

impl SecretRules {
    /// Adds a limited secret of the active environment.
    pub(crate) fn add_own(&mut self, key: &str, value: &str, hosts: &[String]) {
        self.own.push(Limited {
            key: key.to_string(),
            value: value.to_string(),
            hosts: hosts.to_vec(),
        });
    }

    /// Adds a limited value that requests cannot name, but a variable may have a copy of.
    pub(crate) fn add_other(&mut self, key: &str, value: &str, hosts: &[String]) {
        self.others.push(Limited {
            key: key.to_string(),
            value: value.to_string(),
            hosts: hosts.to_vec(),
        });
    }

    pub(crate) fn set_given(&mut self, values: Vec<(String, String)>) {
        self.given = values;
    }

    pub(crate) fn given(&self) -> &[(String, String)] {
        &self.given
    }

    pub(crate) fn set_unreadable(&mut self, keys: Vec<String>, why: String) {
        self.unreadable = Some((keys, why));
    }

    /// The limited secrets by name, wherever they may go: to show which variables have a value.
    pub(crate) fn own_values(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.own.iter().map(|l| (l.key.clone(), l.value.clone()))
    }

    fn is_own(&self, key: &str) -> bool {
        self.own.iter().any(|l| l.key == key)
    }

    /// The limited values that must not reach `host`. A value the active environment may send
    /// there is fine, even if another environment has the same one.
    fn barred(&self, host: Option<&str>) -> Vec<&Limited> {
        let fine: Vec<&str> = self
            .own
            .iter()
            .filter(|l| allows(l, host))
            .map(|l| l.value.as_str())
            .collect();
        self.own
            .iter()
            .chain(&self.others)
            .filter(|l| !l.value.is_empty() && !allows(l, host))
            .filter(|l| !fine.contains(&l.value.as_str()))
            .collect()
    }

    /// `vars` without the entries that hold a value barred from `host`.
    fn without_barred(&self, vars: &Vars, host: Option<&str>) -> Vars {
        let barred = self.barred(host);
        if barred.is_empty() {
            return vars.clone();
        }
        let search = Search::new(&barred);
        vars.iter()
            .filter(|(_, v)| !barred.iter().any(|l| l.value == **v) && search.find(v).is_none())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Adds the secrets that may go to `host` and have no value in `env` yet.
    fn add_allowed(&self, env: &mut Vars, host: Option<&str>) {
        for limited in self.own.iter().filter(|l| allows(l, host)) {
            env.entry(limited.key.clone())
                .or_insert_with(|| limited.value.clone());
        }
    }

    /// The runtime and environment variables the scripts of a request to `url` may read.
    /// `variables` gives the values a request reads from both.
    pub(crate) fn before_scripts(
        &self,
        url: &str,
        runtime: &Vars,
        env: &Vars,
        variables: impl Fn(&Vars, &Vars) -> Vars,
    ) -> (Option<String>, Vars, Vars) {
        let host = target(url, &variables(runtime, env));
        let runtime = self.without_barred(runtime, host.as_deref());
        let mut env = self.without_barred(env, host.as_deref());
        self.add_allowed(&mut env, host.as_deref());
        (host, runtime, env)
    }

    /// The values that fill in `request`. `seen_for` is the host whose secrets a script could
    /// already read, if one ran. `all` are the variables before any was kept from the scripts.
    ///
    /// # Errors
    /// Why the request must not be sent: it needs a secret that may not go to its host, or that
    /// cannot be read.
    pub(crate) fn fill(
        &self,
        request: &BruRequest,
        runtime: &Vars,
        env: &Vars,
        all: [&Vars; 2],
        seen_for: Option<Option<&str>>,
        variables: impl Fn(&Vars, &Vars) -> Vars,
    ) -> Result<Vars, String> {
        let mut plain = env.clone();
        plain.retain(|key, _| !self.is_own(key));
        let host = target(&request.url, &variables(runtime, &plain));
        let host = host.as_deref();
        if let Some(before) = seen_for
            && let Some(limited) = self
                .own
                .iter()
                .find(|l| allows(l, before) && !allows(l, host))
        {
            return Err(format!(
                "a script changed where the request goes after it could read a limited secret: {}",
                refusal(limited, host)
            ));
        }
        let mut allowed_env = self.without_barred(env, host);
        self.add_allowed(&mut allowed_env, host);
        let vars = variables(&self.without_barred(runtime, host), &allowed_env);

        let missing = needed(request, &vars);
        let mut barred = self.barred(host).into_iter();
        if let Some(limited) = barred.find(|l| {
            // Under its own name, or under that of a variable with a copy.
            missing.iter().any(|name| {
                (self.is_own(name) && *name == l.key)
                    || all
                        .iter()
                        .filter_map(|m| m.get(name))
                        .any(|v| Search::new(&[*l]).find(v).is_some() || *v == l.value)
            })
        }) {
            return Err(refusal(limited, host));
        }
        if let Some((keys, why)) = &self.unreadable
            && let Some(key) = missing.iter().find(|name| keys.contains(name))
        {
            return Err(format!("secret '{key}' has no value: {why}"));
        }
        Ok(vars)
    }

    /// Whether `request` is free of values its host must not get.
    ///
    /// # Errors
    /// Which secret it holds.
    pub(crate) fn check(&self, request: &PreparedRequest) -> Result<(), String> {
        let host = request_host(&request.url);
        let barred = self.barred(host.as_deref());
        if barred.is_empty() {
            return Ok(());
        }
        let search = Search::new(&barred);
        let headers = request.headers.iter().flat_map(|(k, v)| [k, v]);
        let messages = request.socket.iter().flat_map(|socket| &socket.messages);
        let found = std::iter::once(&request.url)
            .chain(headers)
            .chain(messages)
            .chain(std::iter::once(&request.body_text()))
            .find_map(|text| {
                search
                    .find(text)
                    .map(|i| refusal(barred[i], host.as_deref()))
            });
        found.map_or(Ok(()), Err)
    }
}

/// The variables without a value that `request` uses, directly or through one of its own vars.
fn needed(request: &BruRequest, vars: &Vars) -> Vec<String> {
    let text = crate::run::variable_text(request);
    let mut missing = unresolved_variables(&text, vars);
    let used = unresolved_variables(&text, &Vars::new());
    for kv in &request.pre_request_vars {
        if kv.enabled && used.contains(&kv.key) {
            // A value that stands for a missing one was filled in with the placeholder itself.
            let filled = vars.get(&kv.key).cloned().unwrap_or_default();
            missing.extend(unresolved_variables(&filled, vars));
        }
    }
    missing
}

/// Finds secret values in a text, also escaped or percent-encoded.
struct Search(Vec<Redactor>);

impl Search {
    fn new(secrets: &[&Limited]) -> Self {
        Self(
            secrets
                .iter()
                .map(|l| Redactor::new(&[(l.key.clone(), l.value.clone())]))
                .collect(),
        )
    }

    /// Which secret `text` holds.
    fn find(&self, text: &str) -> Option<usize> {
        self.0.iter().position(|secret| secret.finds(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(list: &[&str]) -> Result<Vec<String>, EngineError> {
        parse_hosts(&list.iter().map(|h| (*h).to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn hosts_are_checked_and_normalised() -> Result<(), EngineError> {
        assert_eq!(
            hosts(&["API.Example.com, *.x.io", "[::1]", "x_y", "api.example.com"])?,
            ["api.example.com", "*.x.io", "::1", "x_y"]
        );
        assert!(hosts(&["", " , "])?.is_empty());
        for bad in [
            "https://x.com",
            "x.com/a",
            "x.com:80",
            "*",
            "*.com",
            "a*.x.com",
            "x..com",
            "u@x.com",
            "müller.de",
        ] {
            assert!(hosts(&[bad]).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn the_target_is_the_host_the_transport_connects_to() {
        let vars = Vars::from([(String::from("h"), String::from("https://API.test:8443"))]);
        let t = |url: &str| target(url, &vars);
        assert_eq!(t("{{h}}/x?y={{z}}").as_deref(), Some("api.test"));
        assert_eq!(t("localhost:80/x").as_deref(), Some("localhost"));
        assert_eq!(
            t("http://good.test@evil.test/").as_deref(),
            Some("evil.test")
        );
        assert_eq!(t("http://good.test\\@evil.test/"), None);
        assert_eq!(t("http://{{z}}.test/"), None);
        assert_eq!(t(""), None);
    }
}
