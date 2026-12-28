//! Cookies kept between requests, after RFC 6265: what a `Set-Cookie` header may store, and which
//! stored cookies a request sends.
//!
//! The jar is plain data. Where it is kept, and whether it is used at all, is the engine's choice.

use std::fmt;
use std::net::IpAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use ureq::http::Uri;

/// The largest `name=value` kept, in bytes.
const MAX_COOKIE_BYTES: usize = 4096;
/// Cookies kept per domain; the oldest go first.
const MAX_PER_DOMAIN: usize = 180;
/// The furthest expiry kept, in seconds from now (400 days, as RFC 6265bis asks).
const MAX_AGE_SECS: u64 = 400 * 24 * 60 * 60;

/// Seconds since the Unix epoch.
#[must_use]
pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The parts of a URL that decide which cookies belong to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieOrigin {
    /// Lowercase, without a port or IPv6 brackets.
    host: String,
    path: String,
    https: bool,
}

impl CookieOrigin {
    /// Reads `url` with the parser the transport connects with, so the cookies always match the
    /// host the request goes to.
    #[must_use]
    pub fn parse(url: &str) -> Option<Self> {
        Self::of(&url.parse::<Uri>().ok()?)
    }

    pub(crate) fn of(uri: &Uri) -> Option<Self> {
        let host = uri.host()?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        if host.is_empty() {
            return None;
        }
        Some(Self {
            host: host.to_ascii_lowercase(),
            path: uri.path().to_string(),
            https: matches!(uri.scheme_str(), Some("https" | "wss")),
        })
    }

    /// The path a cookie gets when it names none (RFC 6265, 5.1.4).
    fn default_path(&self) -> String {
        match self.path.rfind('/') {
            Some(i) if i > 0 && self.path.starts_with('/') => self.path[..i].to_string(),
            _ => String::from("/"),
        }
    }
}

/// The host a request to `url` connects to: lowercase, without a port or IPv6 brackets. Read with
/// the transport's own parser, like [`CookieOrigin`].
#[must_use]
pub fn request_host(url: &str) -> Option<String> {
    CookieOrigin::parse(url).map(|origin| origin.host)
}

/// One stored cookie.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    /// The cookie goes to `domain` alone, not to its subdomains.
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Seconds since the Unix epoch; none for a session cookie.
    pub expires: Option<u64>,
}

/// Leaves the value out, so a cookie never reaches a log through `{:?}`.
impl fmt::Debug for Cookie {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cookie")
            .field("name", &self.name)
            .field("domain", &self.domain)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Cookie {
    fn expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|t| t <= now)
    }

    fn matches(&self, origin: &CookieOrigin) -> bool {
        let host_ok = if self.host_only {
            origin.host == self.domain
        } else {
            domain_match(&origin.host, &self.domain)
        };
        host_ok && path_match(&origin.path, &self.path) && (origin.https || !self.secure)
    }
}

/// The name and value at the start of a `Set-Cookie` header.
#[must_use]
pub fn set_cookie_pair(header: &str) -> Option<(&str, &str)> {
    let pair = header.split(';').next().unwrap_or_default();
    let (name, value) = pair.split_once('=')?;
    let name = name.trim();
    (!name.is_empty()).then(|| (name, value.trim()))
}

fn is_ip(host: &str) -> bool {
    host.parse::<IpAddr>().is_ok()
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain
        || (!is_ip(host)
            && host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.')))
}

fn path_match(path: &str, cookie_path: &str) -> bool {
    path.strip_prefix(cookie_path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || cookie_path.ends_with('/'))
}

/// Whether anyone can register names under `domain` (`com`, `co.uk`, `github.io`).
fn is_public_suffix(domain: &str) -> bool {
    psl::suffix_str(domain).is_none_or(|suffix| suffix == domain)
}

/// The cookies of one session. Every method takes the time, so expiry can be tested.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CookieJar {
    /// Oldest first.
    cookies: Vec<Cookie>,
}

impl CookieJar {
    /// The cookies that have not expired, oldest first.
    pub fn iter(&self, now: u64) -> impl Iterator<Item = &Cookie> {
        self.cookies.iter().filter(move |c| !c.expired(now))
    }

    /// Takes in one `Set-Cookie` header of a response from `origin`. Returns whether it was
    /// accepted (a cookie that deletes another one is).
    ///
    /// Refused: cookies for a domain the host is not in, for a public suffix, `Secure` ones over
    /// plain HTTP, and oversized or malformed ones.
    pub fn store(&mut self, origin: &CookieOrigin, header: &str, now: u64) -> bool {
        self.cookies.retain(|c| !c.expired(now));
        let Some(cookie) = parse(origin, header, now) else {
            return false;
        };
        // Plain HTTP must not replace or shadow a cookie that was set over HTTPS.
        if !origin.https
            && self.cookies.iter().any(|c| {
                c.secure
                    && c.name == cookie.name
                    && (domain_match(&c.domain, &cookie.domain)
                        || domain_match(&cookie.domain, &c.domain))
                    && path_match(&cookie.path, &c.path)
            })
        {
            return false;
        }
        // `host_only` is not part of a cookie's identity: `Domain=` naming the host itself
        // replaces the cookie that was set without it.
        let same = self.cookies.iter().position(|c| {
            c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path
        });
        match (same, cookie.expired(now)) {
            (Some(i), true) => {
                self.cookies.remove(i);
            }
            (None, true) => {}
            (Some(i), false) => self.cookies[i] = cookie,
            (None, false) => {
                let of_domain = |c: &Cookie| c.domain == cookie.domain;
                if self.cookies.iter().filter(|c| of_domain(c)).count() >= MAX_PER_DOMAIN
                    && let Some(oldest) = self.cookies.iter().position(of_domain)
                {
                    self.cookies.remove(oldest);
                }
                self.cookies.push(cookie);
            }
        }
        true
    }

    /// The cookies a request to `origin` sends: longest path first, then oldest first.
    #[must_use]
    pub fn matching(&self, origin: &CookieOrigin, now: u64) -> Vec<&Cookie> {
        let mut out: Vec<&Cookie> = self.iter(now).filter(|c| c.matches(origin)).collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        out
    }

    /// Removes the cookies of `domain` (all domains when none) called `name` (all names when
    /// none), and returns how many went.
    pub fn clear(&mut self, domain: Option<&str>, name: Option<&str>) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| {
            domain.is_some_and(|d| !c.domain.eq_ignore_ascii_case(d.trim_start_matches('.')))
                || name.is_some_and(|n| c.name != n)
        });
        before - self.cookies.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }
}

fn parse(origin: &CookieOrigin, header: &str, now: u64) -> Option<Cookie> {
    if header.chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    let (name, value) = set_cookie_pair(header)?;
    if name.len() + value.len() > MAX_COOKIE_BYTES {
        return None;
    }
    let mut domain = String::new();
    let mut path = None;
    let mut secure = false;
    let mut http_only = false;
    let mut expires = None;
    let mut max_age = None;
    // The last attribute of a kind wins.
    for attribute in header.split(';').skip(1) {
        let (key, val) = attribute.split_once('=').unwrap_or((attribute, ""));
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" => {
                domain = val.strip_prefix('.').unwrap_or(val).to_ascii_lowercase();
            }
            "path" => path = val.starts_with('/').then(|| val.to_string()),
            "secure" => secure = true,
            "httponly" => http_only = true,
            "expires" => expires = parse_date(val).or(expires),
            "max-age" => max_age = parse_max_age(val, now).or(max_age),
            _ => {}
        }
    }

    let host_only = domain.is_empty() || domain == origin.host && is_ip(&domain);
    let host_only = if host_only {
        true
    } else if is_public_suffix(&domain) {
        // A host that is itself a public suffix (`localhost`) may set a cookie for itself.
        if domain != origin.host {
            return None;
        }
        true
    } else if domain_match(&origin.host, &domain) {
        false
    } else {
        return None;
    };
    let named_path = path.is_some();
    let path = path.unwrap_or_else(|| origin.default_path());

    if secure && !origin.https {
        return None;
    }
    let prefix = |p: &str| {
        name.get(..p.len())
            .is_some_and(|n| n.eq_ignore_ascii_case(p))
    };
    if prefix("__Secure-") && !secure {
        return None;
    }
    if prefix("__Host-") && !(secure && domain.is_empty() && named_path && path == "/") {
        return None;
    }

    Some(Cookie {
        name: name.to_string(),
        value: value.to_string(),
        domain: if host_only {
            origin.host.clone()
        } else {
            domain
        },
        host_only,
        path,
        secure,
        http_only,
        expires: max_age
            .or(expires)
            .map(|t| t.min(now.saturating_add(MAX_AGE_SECS))),
    })
}

/// The expiry a `Max-Age` value means: the past for zero and negative numbers.
fn parse_max_age(value: &str, now: u64) -> Option<u64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() < value.len() {
        return Some(0);
    }
    match digits.parse::<u64>() {
        Ok(0) => Some(0),
        Ok(secs) => Some(now.saturating_add(secs)),
        // More digits than fit: as late as possible.
        Err(_) => Some(u64::MAX),
    }
}

/// Reads a cookie date the way RFC 6265 (5.1.1) does, which accepts the formats servers really
/// send. Dates before 1970 count as 1970.
fn parse_date(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut time: Option<(u64, u64, u64)> = None;
    let mut day: Option<u64> = None;
    let mut month: Option<u64> = None;
    let mut year: Option<u64> = None;
    // The number a token starts with, when it has `min..=max` digits and no more.
    let number = |token: &str, min: usize, max: usize| -> Option<u64> {
        let len = token.bytes().take_while(u8::is_ascii_digit).count();
        if (min..=max).contains(&len) {
            token[..len].parse().ok()
        } else {
            None
        }
    };
    let clock = |token: &str| -> Option<(u64, u64, u64)> {
        let mut parts = token.splitn(3, ':');
        let hour = parts.next().filter(|p| p.len() <= 2)?;
        let minute = parts.next().filter(|p| p.len() <= 2)?;
        Some((
            number(hour, 1, 2)?,
            number(minute, 1, 2)?,
            number(parts.next()?, 1, 2)?,
        ))
    };
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')) {
        if token.is_empty() {
            continue;
        }
        if time.is_none()
            && let Some(t) = clock(token)
        {
            time = Some(t);
        } else if day.is_none()
            && let Some(d) = number(token, 1, 2)
        {
            day = Some(d);
        } else if month.is_none()
            && let Some(m) = token.get(..3).and_then(|t| {
                let t = t.to_ascii_lowercase();
                (1..).zip(MONTHS).find(|(_, name)| *name == t)
            })
        {
            month = Some(m.0);
        } else if year.is_none()
            && let Some(y) = number(token, 2, 4)
        {
            year = Some(match y {
                70..=99 => y + 1900,
                0..=69 => y + 2000,
                _ => y,
            });
        }
    }
    let ((h, min, s), d, m, y) = (time?, day?, month?, year?);
    if !(1..=31).contains(&d) || y < 1601 || h > 23 || min > 59 || s > 59 {
        return None;
    }
    if y < 1970 {
        return Some(0);
    }
    // Days since 1970, counting years from March so a leap day comes last.
    let (yy, mm) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = yy * 365 + yy / 4 - yy / 100 + yy / 400 + (mm * 153 + 2) / 5 + d - 1;
    let days = days.checked_sub(719_468)?;
    Some(days * 86_400 + h * 3600 + min * 60 + s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn origin(url: &str) -> CookieOrigin {
        CookieOrigin::parse(url).unwrap_or(CookieOrigin {
            host: String::new(),
            path: String::new(),
            https: false,
        })
    }

    fn sent(jar: &CookieJar, url: &str, now: u64) -> String {
        jar.matching(&origin(url), now)
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn jar(url: &str, headers: &[&str]) -> CookieJar {
        let mut jar = CookieJar::default();
        for h in headers {
            assert!(jar.store(&origin(url), h, NOW), "refused {h}");
        }
        jar
    }

    fn refuses(url: &str, header: &str) -> bool {
        let mut jar = CookieJar::default();
        !jar.store(&origin(url), header, NOW) && jar.is_empty()
    }

    #[test]
    fn a_cookie_is_known_by_name_domain_and_path() {
        let url = "http://h.example.com/";
        let mut jar = jar(url, &["a=1", "a=2; Domain=h.example.com"]);
        assert_eq!(sent(&jar, url, NOW), "a=2");
        assert_eq!(sent(&jar, "http://x.h.example.com/", NOW), "a=2");
        assert!(jar.store(&origin(url), "a=3", NOW));
        assert_eq!(sent(&jar, url, NOW), "a=3");
        assert_eq!(sent(&jar, "http://x.h.example.com/", NOW), "");
        assert!(jar.store(&origin(url), "a=; Domain=h.example.com; Max-Age=0", NOW));
        assert!(jar.is_empty());
    }

    #[test]
    fn a_cookie_without_domain_stays_on_its_host() {
        let jar = jar("http://api.example.com/", &["a=1"]);
        assert_eq!(sent(&jar, "http://API.example.com:81/x", NOW), "a=1");
        assert_eq!(sent(&jar, "http://v2.api.example.com/", NOW), "");
        assert_eq!(sent(&jar, "http://example.com/", NOW), "");
    }

    #[test]
    fn a_domain_cookie_reaches_subdomains_only() {
        let jar = jar("http://api.example.com/", &["a=1; Domain=.Example.com"]);
        assert_eq!(sent(&jar, "http://example.com/", NOW), "a=1");
        assert_eq!(sent(&jar, "http://x.y.example.com/", NOW), "a=1");
        assert_eq!(sent(&jar, "http://badexample.com/", NOW), "");
        assert_eq!(sent(&jar, "http://example.com.evil.net/", NOW), "");
    }

    #[test]
    fn refuses_foreign_domains_and_public_suffixes() {
        for (url, domain) in [
            ("http://evil.com/", "example.com"),
            ("http://example.com/", "api.example.com"),
            ("http://badexample.com/", "example.com"),
            ("http://example.com/", "com"),
            ("http://example.com/", ".com"),
            ("http://example.com/", "com."),
            ("http://shop.example.co.uk/", "co.uk"),
            ("http://me.github.io/", "github.io"),
            ("http://a.xn--55qx5d.cn/", "xn--55qx5d.cn"),
            ("http://api.internal/", "internal"),
            ("http://127.0.0.1/", "0.0.1"),
            ("http://127.0.0.1/", "1"),
        ] {
            assert!(refuses(url, &format!("a=1; Domain={domain}")), "{domain}");
        }
    }

    #[test]
    fn hosts_may_name_themselves() {
        for (url, domain) in [
            ("http://localhost:3000/", "localhost"),
            ("http://127.0.0.1/", "127.0.0.1"),
            ("http://me.github.io/", "me.github.io"),
        ] {
            let jar = jar(url, &[&format!("a=1; Domain={domain}")]);
            assert_eq!(sent(&jar, url, NOW), "a=1");
        }
        let jar = jar("http://[::1]:8080/", &["a=1"]);
        assert_eq!(sent(&jar, "http://[::1]/", NOW), "a=1");
    }

    #[test]
    fn paths_match_whole_segments_and_the_longest_goes_first() {
        let jar = jar(
            "http://h.test/app/login",
            &["root=1; Path=/", "own=2", "deep=3; Path=/app/x/"],
        );
        assert_eq!(sent(&jar, "http://h.test/app", NOW), "own=2; root=1");
        assert_eq!(sent(&jar, "http://h.test/apple", NOW), "root=1");
        assert_eq!(
            sent(&jar, "http://h.test/app/x/y", NOW),
            "deep=3; own=2; root=1"
        );
    }

    #[test]
    fn cookies_expire_and_can_be_replaced_or_deleted() {
        let url = "http://h.test/";
        let mut jar = jar(url, &["a=1; Max-Age=60", "b=2"]);
        assert_eq!(sent(&jar, url, NOW + 59), "a=1; b=2");
        assert_eq!(sent(&jar, url, NOW + 60), "b=2");
        assert!(jar.store(&origin(url), "a=3", NOW));
        assert_eq!(sent(&jar, url, NOW), "a=3; b=2");
        assert!(jar.store(&origin(url), "a=; Max-Age=0", NOW));
        assert!(jar.store(
            &origin(url),
            "b=; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            NOW
        ));
        assert!(jar.is_empty());
        // Max-Age wins over Expires.
        assert!(jar.store(
            &origin(url),
            "c=1; Max-Age=5; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            NOW
        ));
        assert_eq!(sent(&jar, url, NOW), "c=1");
    }

    #[test]
    fn reads_the_date_formats_servers_send() {
        for text in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            assert_eq!(parse_date(text), Some(784_111_777), "{text}");
        }
        assert_eq!(
            parse_date("Tue, 29 Feb 2028 00:00:00 GMT"),
            Some(1_835_395_200)
        );
        assert_eq!(parse_date("tomorrow"), None);
        assert_eq!(parse_date("Sun, 06 Nov 1994 25:00:00 GMT"), None);
    }

    #[test]
    fn secure_cookies_need_https() {
        assert!(refuses("http://h.test/", "a=1; Secure"));
        let mut jar = jar("https://h.test/", &["a=1; Secure", "b=2"]);
        assert_eq!(sent(&jar, "https://h.test/", NOW), "a=1; b=2");
        assert_eq!(sent(&jar, "http://h.test/", NOW), "b=2");
        // Plain HTTP cannot overwrite it either.
        assert!(!jar.store(&origin("http://h.test/"), "a=evil", NOW));
        assert_eq!(sent(&jar, "https://h.test/", NOW), "a=1; b=2");
    }

    #[test]
    fn name_prefixes_are_enforced() {
        let url = "https://h.test/";
        assert!(refuses(url, "__Secure-a=1"));
        assert!(refuses(url, "__Host-a=1; Secure; Path=/; Domain=h.test"));
        assert!(refuses(url, "__Host-a=1; Secure"));
        assert!(!refuses(url, "__Host-a=1; Secure; Path=/"));
    }

    #[test]
    fn refuses_malformed_and_oversized_cookies() {
        let url = "http://h.test/";
        assert!(refuses(url, "novalue"));
        assert!(refuses(url, "=x"));
        assert!(refuses(url, "a=1\r\nX: y"));
        assert!(refuses(url, &format!("a={}", "x".repeat(5000))));
    }

    #[test]
    fn a_domain_keeps_a_limited_number_of_cookies() {
        let url = "http://h.test/";
        let mut jar = CookieJar::default();
        for n in 0..=MAX_PER_DOMAIN {
            assert!(jar.store(&origin(url), &format!("c{n}=1"), NOW));
        }
        assert_eq!(jar.iter(NOW).count(), MAX_PER_DOMAIN);
        assert!(jar.iter(NOW).all(|c| c.name != "c0"));
    }

    #[test]
    fn clears_by_domain_and_name() {
        let mut jar = jar("http://a.test/", &["x=1", "y=2"]);
        assert!(jar.store(&origin("http://b.test/"), "x=3", NOW));
        assert_eq!(jar.clear(Some("a.test"), Some("x")), 1);
        assert_eq!(jar.clear(Some("nowhere.test"), None), 0);
        assert_eq!(jar.clear(None, None), 2);
        assert!(jar.is_empty());
    }

    #[test]
    fn debug_output_has_no_value() {
        let jar = jar("http://a.test/", &["sid=hunter2-cookie"]);
        assert!(!format!("{jar:?}").contains("hunter2"));
    }
}
