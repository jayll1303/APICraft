use std::collections::{BTreeMap, BTreeSet};

/// Replaces `{{variable}}` placeholders using `vars`. Unknown variables are preserved verbatim.
#[must_use]
pub fn interpolate(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        if let Some(end) = after_open.find("}}") {
            let key = after_open[..end].trim();
            if let Some(value) = vars.get(key) {
                out.push_str(value);
            } else {
                out.push_str("{{");
                out.push_str(&after_open[..end]);
                out.push_str("}}");
            }
            rest = &after_open[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }

    out.push_str(rest);
    out
}

/// The names of the `{{variables}}` in `input` that `vars` has no value for, in order, once each.
#[must_use]
pub fn unresolved_variables(input: &str, vars: &BTreeMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            break;
        };
        let key = after_open[..end].trim();
        if !vars.contains_key(key) && seen.insert(key) {
            out.push(key.to_string());
        }
        rest = &after_open[end + 2..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_known_and_keeps_unknown() {
        let mut vars = BTreeMap::new();
        vars.insert(String::from("host"), String::from("http://127.0.0.1:8080"));
        vars.insert(String::from("version"), String::from("v1"));

        let actual = interpolate("{{host}}/api/{{ version }}/{{missing}}", &vars);
        assert_eq!(actual, "http://127.0.0.1:8080/api/v1/{{missing}}");
    }
}
