//! A plugin's way to the network: one shared cookie jar (per domain, as a browser keeps it),
//! redirects followed by hand so every `Set-Cookie` lands in the jar, the user agent, and the
//! per-host gap between requests that a rule asks for.
//!
//! The jar is shared by every link of every plugin: a captcha solved or an account signed in for
//! `part1.rar` serves `part2.rar` … `part20.rar` too.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::http::{Method, Request, Response, Transport};
use crate::{PluginError, Result};

/// Redirects followed for one request.
const MAX_REDIRECTS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lower-case, without a leading dot.
    pub domain: String,
    /// Only for exactly `domain` (no `Domain=` attribute), not its subdomains.
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
}

/// Cookies by domain. Expiry dates are not tracked: a session lives as long as the app runs,
/// and a server deletes a cookie with `Max-Age=0` or a date in the past, which is honoured.
#[derive(Debug, Default)]
pub struct CookieJar {
    cookies: Mutex<Vec<Cookie>>,
}

fn domain_matches(cookie: &Cookie, host: &str) -> bool {
    if cookie.host_only {
        host == cookie.domain
    } else {
        host == cookie.domain || host.ends_with(&format!(".{}", cookie.domain))
    }
}

fn path_matches(cookie_path: &str, path: &str) -> bool {
    path == cookie_path
        || (path.starts_with(cookie_path) && (cookie_path.ends_with('/') || path[cookie_path.len()..].starts_with('/')))
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    fn put(&self, c: Cookie) {
        let mut all = self.cookies.lock();
        all.retain(|o| !(o.name == c.name && o.domain == c.domain && o.path == c.path));
        all.push(c);
    }

    fn remove(&self, name: &str, domain: &str, path: &str) {
        self.cookies.lock().retain(|o| !(o.name == name && o.domain == domain && o.path == path));
    }

    /// Store one `Set-Cookie` header received from `url`.
    pub fn store(&self, url: &url::Url, header: &str) {
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|nv| nv.split_once('=')) else { return };
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        let mut c = Cookie {
            name,
            value: value.trim().trim_matches('"').to_string(),
            domain: host.clone(),
            host_only: true,
            path: default_path(url),
            secure: false,
        };
        let mut delete = false;
        for attr in parts {
            let (k, v) = attr.split_once('=').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((attr.trim(), ""));
            match k.to_ascii_lowercase().as_str() {
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    // A host may only set cookies for itself or a domain above it.
                    if !d.is_empty() && (host == d || host.ends_with(&format!(".{d}"))) && d.contains('.') {
                        c.domain = d;
                        c.host_only = false;
                    } else if !d.is_empty() {
                        return;
                    }
                }
                "path" if v.starts_with('/') => c.path = v.to_string(),
                "secure" => c.secure = true,
                "max-age" => delete |= v.parse::<i64>().is_ok_and(|n| n <= 0),
                "expires" => delete |= expired(v),
                _ => {}
            }
        }
        if delete {
            self.remove(&c.name, &c.domain, &c.path);
        } else {
            self.put(c);
        }
    }

    /// The `Cookie` header for a request to `url`, if any cookie applies.
    pub fn header_for(&self, url: &url::Url) -> Option<String> {
        let host = url.host_str()?.to_ascii_lowercase();
        let path = url.path();
        let https = url.scheme() == "https";
        let all = self.cookies.lock();
        let mut found: Vec<&Cookie> = all
            .iter()
            .filter(|c| domain_matches(c, &host) && path_matches(&c.path, path) && (https || !c.secure))
            .collect();
        // Longer paths first, as browsers send them.
        found.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        (!found.is_empty()).then(|| found.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; "))
    }

    /// Add cookies the user copied from their browser for `domain`: a `Cookie` header value
    /// (`a=1; b=2`) or a Netscape `cookies.txt` export (the lines for other domains are skipped).
    /// Returns how many were added.
    pub fn import(&self, domain: &str, text: &str) -> usize {
        let domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        let mut n = 0;
        let netscape = text.lines().any(|l| l.split('\t').count() >= 7);
        if netscape {
            for line in text.lines() {
                let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
                if line.starts_with('#') {
                    continue;
                }
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() < 7 {
                    continue;
                }
                let d = f[0].trim_start_matches('.').to_ascii_lowercase();
                if !(d == domain || d.ends_with(&format!(".{domain}")) || domain.ends_with(&format!(".{d}"))) {
                    continue;
                }
                self.put(Cookie {
                    name: f[5].to_string(),
                    value: f[6].trim_end_matches(['\r', '\n']).to_string(),
                    domain: d,
                    host_only: !f[1].eq_ignore_ascii_case("TRUE"),
                    path: if f[2].starts_with('/') { f[2].to_string() } else { "/".into() },
                    secure: f[3].eq_ignore_ascii_case("TRUE"),
                });
                n += 1;
            }
        } else {
            let text = text.trim();
            let text = text.strip_prefix("Cookie:").or_else(|| text.strip_prefix("cookie:")).unwrap_or(text);
            for pair in text.split(';') {
                let Some((k, v)) = pair.split_once('=') else { continue };
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                self.put(Cookie {
                    name: k.to_string(),
                    value: v.trim().to_string(),
                    domain: domain.clone(),
                    host_only: false,
                    path: "/".into(),
                    secure: false,
                });
                n += 1;
            }
        }
        n
    }

    /// Forget every cookie of `domain` and its subdomains (signing out, or new cookies imported).
    pub fn clear_domain(&self, domain: &str) {
        let d = domain.trim_start_matches('.').to_ascii_lowercase();
        self.cookies.lock().retain(|c| !(c.domain == d || c.domain.ends_with(&format!(".{d}"))));
    }

    pub fn len(&self) -> usize {
        self.cookies.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn default_path(url: &url::Url) -> String {
    let p = url.path();
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

/// Whether an `Expires` date lies in the past. Only the year is read: servers that delete a
/// cookie this way use a date decades ago (`Thu, 01 Jan 1970 …`).
fn expired(v: &str) -> bool {
    v.split([' ', '-'])
        .filter_map(|w| w.parse::<i32>().ok())
        .find(|y| *y > 1900)
        .is_some_and(|y| y < 2000)
}

/// What a session sends with every request.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub user_agent: String,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            user_agent: "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0".into(),
        }
    }
}

/// Sends a plugin's requests: through the transport, with the jar's cookies and the user agent,
/// following redirects, and keeping each host's gap between requests.
pub struct Session {
    transport: Arc<dyn Transport>,
    pub jar: Arc<CookieJar>,
    options: Mutex<SessionOptions>,
    /// When each host was last asked, for `min_interval_ms`.
    last: Mutex<HashMap<String, Instant>>,
}

/// One request as a rule step describes it.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: Method,
    pub url: url::Url,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub follow_redirects: bool,
    /// Wait at least this long since the last request to the same host.
    pub min_interval: Duration,
}

impl Session {
    pub fn new(transport: Arc<dyn Transport>, jar: Arc<CookieJar>, options: SessionOptions) -> Self {
        Self { transport, jar, options: Mutex::new(options), last: Mutex::new(HashMap::new()) }
    }

    pub fn set_options(&self, options: SessionOptions) {
        *self.options.lock() = options;
    }

    pub fn user_agent(&self) -> String {
        self.options.lock().user_agent.clone()
    }

    async fn pace(&self, host: &str, gap: Duration) {
        if gap.is_zero() {
            return;
        }
        let wait = {
            let mut last = self.last.lock();
            let now = Instant::now();
            let next = last.get(host).map(|t| *t + gap).filter(|t| *t > now);
            // Book the slot now, so two links of one host don't both go at once.
            last.insert(host.to_string(), next.unwrap_or(now));
            next.map(|t| t - now)
        };
        if let Some(w) = wait {
            tokio::time::sleep(w).await;
        }
    }

    /// Send a request (only `http` and `https`), following redirects when asked.
    pub async fn send(&self, call: Call) -> Result<Response> {
        let mut url = call.url.clone();
        let mut method = call.method;
        let mut body = call.body.clone();
        let mut headers = call.headers.clone();
        for _ in 0..=MAX_REDIRECTS {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(PluginError::Failed(format!("a plugin may only use http and https, not {}", url.scheme())));
            }
            let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
            self.pace(&host, call.min_interval).await;
            let mut h: Vec<(String, String)> =
                headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("cookie")).cloned().collect();
            if !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
                h.push(("User-Agent".into(), self.user_agent()));
            }
            if let Some(c) = self.jar.header_for(&url) {
                h.push(("Cookie".into(), c));
            }
            let resp = self
                .transport
                .send(Request { method, url: url.clone(), headers: h, body: body.clone() })
                .await
                .map_err(PluginError::Failed)?;
            for sc in resp.headers_named("set-cookie") {
                self.jar.store(&url, sc);
            }
            if !(call.follow_redirects && resp.is_redirect()) {
                return Ok(Response { url: url.to_string(), ..resp });
            }
            let next = url
                .join(resp.header("location").unwrap_or_default())
                .map_err(|e| PluginError::Failed(format!("bad redirect from {url}: {e}")))?;
            // 303, and 301/302 after a POST, continue as GET without the body (as browsers do).
            if resp.status == 303 || (matches!(resp.status, 301 | 302) && method == Method::Post) {
                method = Method::Get;
                body = None;
                headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
            }
            url = next;
        }
        Err(PluginError::Failed(format!("too many redirects from {}", call.url)))
    }

    /// GET with the defaults.
    pub async fn get(&self, url: &str) -> Result<Response> {
        let url = url::Url::parse(url).map_err(|e| PluginError::Failed(format!("{url}: {e}")))?;
        self.send(Call {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: None,
            follow_redirects: true,
            min_interval: Duration::ZERO,
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::Recorded;

    fn u(s: &str) -> url::Url {
        url::Url::parse(s).unwrap()
    }

    #[test]
    fn cookies_follow_domain_and_path_rules() {
        let jar = CookieJar::new();
        jar.store(&u("https://www.example.com/a/b"), "sid=1; Path=/; Domain=.example.com");
        jar.store(&u("https://www.example.com/a/b"), "local=2");
        jar.store(&u("https://www.example.com/"), "evil=3; Domain=other.com");
        jar.store(&u("https://www.example.com/"), "sec=4; Secure; Path=/");
        assert_eq!(jar.header_for(&u("https://cdn.example.com/x")).as_deref(), Some("sid=1"));
        assert_eq!(jar.header_for(&u("https://www.example.com/a/c")).as_deref(), Some("local=2; sid=1; sec=4"));
        assert_eq!(jar.header_for(&u("http://www.example.com/")).as_deref(), Some("sid=1"));
        assert_eq!(jar.header_for(&u("https://other.com/")), None);
        jar.store(&u("https://www.example.com/"), "sid=; Domain=example.com; Path=/; Max-Age=0");
        assert_eq!(jar.header_for(&u("https://cdn.example.com/x")), None);
        jar.store(&u("https://www.example.com/a/b"), "local=; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(jar.header_for(&u("https://www.example.com/a/c")).as_deref(), Some("sec=4"));
    }

    #[test]
    fn imports_a_cookie_header_and_cookies_txt() {
        let jar = CookieJar::new();
        assert_eq!(jar.import("example.com", "Cookie: a=1; b=2"), 2);
        assert_eq!(jar.header_for(&u("https://dl.example.com/f")).as_deref(), Some("a=1; b=2"));
        let txt = "# Netscape HTTP Cookie File\n\
                   .host.org\tTRUE\t/\tTRUE\t0\tlogin\txyz\n\
                   #HttpOnly_host.org\tFALSE\t/\tFALSE\t0\tsess\tq\n\
                   .elsewhere.net\tTRUE\t/\tFALSE\t0\tno\tpe\n";
        let jar = CookieJar::new();
        assert_eq!(jar.import("host.org", txt), 2);
        assert_eq!(jar.header_for(&u("https://host.org/")).as_deref(), Some("login=xyz; sess=q"));
        assert_eq!(jar.header_for(&u("https://www.host.org/")).as_deref(), Some("login=xyz"));
        jar.clear_domain("host.org");
        assert!(jar.is_empty());
    }

    #[tokio::test]
    async fn follows_redirects_and_keeps_their_cookies() {
        let t = Arc::new(
            Recorded::new()
                .on(Method::Post, "https://a.test/go", 302, &[("Location", "/next"), ("Set-Cookie", "s=1; Path=/")], "")
                .on(Method::Get, "https://a.test/next", 200, &[], "done"),
        );
        let s = Session::new(t.clone(), Arc::new(CookieJar::new()), SessionOptions::default());
        let r = s
            .send(Call {
                method: Method::Post,
                url: u("https://a.test/go"),
                headers: vec![("Content-Type".into(), "application/x-www-form-urlencoded".into())],
                body: Some(b"x=1".to_vec()),
                follow_redirects: true,
                min_interval: Duration::ZERO,
            })
            .await
            .unwrap();
        assert_eq!(r.text(), "done");
        assert_eq!(r.url, "https://a.test/next");
        let sent = t.sent();
        assert_eq!(sent[1].method, Method::Get);
        assert!(sent[1].body.is_none());
        assert!(sent[1].headers.iter().any(|(k, v)| k == "Cookie" && v == "s=1"));
        assert!(sent[1].headers.iter().all(|(k, _)| k != "Content-Type"));
    }

    #[tokio::test]
    async fn refuses_other_schemes() {
        let s = Session::new(Arc::new(Recorded::new()), Arc::new(CookieJar::new()), SessionOptions::default());
        assert!(matches!(s.get("file:///etc/passwd").await, Err(PluginError::Failed(_))));
    }
}
