//! The one way out of a plugin: a request handed to a [`Transport`]. The app's transport is
//! [`ReqwestTransport`] (its proxy and user agent); tests use [`Recorded`], which answers from
//! saved responses and never touches the network.

use std::collections::VecDeque;
use std::time::Duration;

use parking_lot::Mutex;

use crate::BoxFuture;

/// The most a plugin reads of one answer: pages and API replies, not files.
pub const MAX_BODY: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Head,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        match s.to_ascii_uppercase().as_str() {
            "GET" => Some(Method::Get),
            "POST" => Some(Method::Post),
            "HEAD" => Some(Method::Head),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Head => "HEAD",
        }
    }
}

/// One request, without redirects: the session follows them itself so it sees every cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: Method,
    pub url: url::Url,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// The address this answer came from (after the session followed redirects).
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn headers_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn is_redirect(&self) -> bool {
        matches!(self.status, 301 | 302 | 303 | 307 | 308) && self.header("location").is_some()
    }
}

/// Sends one request and reads its answer (at most [`MAX_BODY`] bytes of it).
pub trait Transport: Send + Sync {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, String>>;
}

/// The app's HTTP client for plugins: no redirects (the session follows them), the app's proxy,
/// a timeout, and a cap on what it reads.
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    /// `proxy`: an `http://`, `https://` or `socks5h://` address; `Some("")` for none at all;
    /// `None` for the system's.
    pub fn new(proxy: Option<&str>, timeout: Duration) -> Result<Self, String> {
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(timeout)
            .timeout(timeout * 4);
        match proxy {
            Some("") => b = b.no_proxy(),
            Some(p) => b = b.proxy(reqwest::Proxy::all(p).map_err(|e| e.to_string())?),
            None => {}
        }
        Ok(Self { client: b.build().map_err(|e| e.to_string())? })
    }
}

impl Transport for ReqwestTransport {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, String>> {
        Box::pin(async move {
            let method = match request.method {
                Method::Get => reqwest::Method::GET,
                Method::Post => reqwest::Method::POST,
                Method::Head => reqwest::Method::HEAD,
            };
            let mut b = self.client.request(method, request.url.as_str());
            for (k, v) in &request.headers {
                b = b.header(k.as_str(), v.as_str());
            }
            if let Some(body) = request.body {
                b = b.body(body);
            }
            let mut resp = b.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let url = resp.url().to_string();
            let headers = resp
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                .collect();
            let mut body = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                if body.len() + chunk.len() > MAX_BODY {
                    return Err(format!("the answer from {url} is larger than {} MiB", MAX_BODY >> 20));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Response { status, url, headers, body })
        })
    }
}

/// Saved answers for tests: each request takes the first saved answer for its method and
/// address (an answer saved twice is given twice), and every request is kept for checking.
#[derive(Default)]
pub struct Recorded {
    answers: Mutex<VecDeque<(Method, String, Response)>>,
    sent: Mutex<Vec<Request>>,
}

impl Recorded {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `method url` with `status`, `headers` and `body`.
    pub fn on(self, method: Method, url: &str, status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Self {
        self.answers.lock().push_back((
            method,
            url.to_string(),
            Response {
                status,
                url: url.to_string(),
                headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                body: body.into(),
            },
        ));
        self
    }

    /// The requests sent so far.
    pub fn sent(&self) -> Vec<Request> {
        self.sent.lock().clone()
    }
}

impl Transport for Recorded {
    fn send(&self, request: Request) -> BoxFuture<'_, Result<Response, String>> {
        let url = request.url.to_string();
        let method = request.method;
        self.sent.lock().push(request);
        let found = {
            let mut a = self.answers.lock();
            a.iter().position(|(m, u, _)| *m == method && *u == url).and_then(|i| a.remove(i)).map(|(_, _, r)| r)
        };
        Box::pin(async move { found.ok_or_else(|| format!("no recorded answer for {} {url}", method.as_str())) })
    }
}
