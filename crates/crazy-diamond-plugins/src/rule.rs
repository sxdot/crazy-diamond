//! Rule files: a plugin written as data.
//!
//! ```toml
//! [plugin]
//! id = "example-host"            # letters, digits, - and _
//! name = "Example File Host"
//! version = "1.0.0"              # newer versions replace older ones
//! type = "hoster"                # "hoster", or "crawler" (a decrypter)
//! domains = ["examplehost.com"]  # where its accounts and cookies belong
//! url_pattern = '^https?://(?:www\.)?examplehost\.com/f/(?P<file_id>[a-zA-Z0-9]+)'
//!
//! [limits]
//! max_connections = 4            # per download (0: the user's setting)
//! max_concurrent_downloads = 2   # from this host at once (0: no limit)
//! min_interval_ms = 1000         # between two requests to the host
//! resumable = true
//!
//! [check]                        # hoster: name and size when the link is added
//! url = "https://examplehost.com/api/{{file_id}}/info"
//! offline_if_status = [404, 410]
//! extract = { filename = { json = "$.data.name" }, size_bytes = { json = "$.data.size" } }
//!
//! [[resolve.steps]]              # hoster: right before the download starts
//! url = "https://examplehost.com/f/{{file_id}}"
//! extract = [
//!   { var = "csrf_token", css = 'meta[name="csrf-token"]', attr = "content" },
//!   { var = "wait_seconds", regex = 'var countdown = (\d+);', default = "0" },
//! ]
//! [[resolve.steps]]
//! sleep_var = "wait_seconds"     # only for timers the server enforces
//! [[resolve.steps]]
//! method = "POST"
//! url = "https://examplehost.com/f/{{file_id}}"
//! headers = { "X-CSRF-Token" = "{{csrf_token}}" }
//! body_form = { id = "{{file_id}}", action = "download" }
//! extract = [{ var = "final_url", json = "$.download_url" }]
//! [resolve.output]
//! direct_url = "{{final_url}}"
//! ```
//!
//! A crawler has `[[crawl.steps]]` and `[crawl.output]` (`urls`, optional `filenames`,
//! `sizes`, `package_name`, `base_url`); a `multiple = true` extractor makes a list, and the
//! output gives one link per element.
//!
//! Every step may also: send a form of the previous page (`form = "form#download"`, its hidden
//! fields included, `body_form` overriding them); show a captcha image to the user
//! (`captcha = { image = "{{img}}", var = "code" }`); stop with a message
//! (`offline_if_status`, `offline_if_body_contains`, `abort_if_contains`, `login_if_contains`);
//! or ask the queue to hold the host (`cooldown = { regex = 'wait (\d+) minutes', unit =
//! "minutes" }`). `when = "var"` / `unless = "var"` run a step only if a variable is (not) set.
//!
//! `[login]` signs in with the user's account for the host (`{{username}}`, `{{password}}`)
//! once per session, before the first step that needs it; `auth = true` on a step or the output
//! sends the account as HTTP Basic credentials instead (API keys).
//!
//! A timer that only runs in the page's JavaScript needs no step: the plugin simply asks for the
//! next page at once.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine as _;
use regex::Regex;
use serde::Deserialize;

use crate::extract::{self, Compiled, Extractor};
use crate::http::{Method, Response};
use crate::session::Call;
use crate::template::{self, Missing};
use crate::{BoxFuture, Context, Expanded, FileStatus, FoundLink, Kind, Limits, Plugin, PluginError, Resolved, Result};

/// Steps in one pipeline.
const MAX_STEPS: usize = 32;
/// A server timer longer than this holds the host in the queue instead of a download slot.
const MAX_SLEEP_SECS: u64 = 300;
/// Links one crawler may return.
const MAX_LINKS: usize = 5000;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleFile {
    pub plugin: Meta,
    #[serde(default)]
    pub limits: LimitsSpec,
    pub login: Option<Login>,
    pub check: Option<Step>,
    pub resolve: Option<Resolve>,
    pub crawl: Option<Crawl>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meta {
    pub id: String,
    pub name: String,
    pub version: Version,
    #[serde(rename = "type")]
    pub kind: KindSpec,
    #[serde(default)]
    pub domains: Vec<String>,
    pub url_pattern: OneOrMany<String>,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum KindSpec {
    Hoster,
    Crawler,
    Decrypter,
}

/// `"1.2.0"` or `3`; compared number by number.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Version {
    Number(u64),
    Text(String),
}

impl Version {
    pub fn parts(&self) -> Vec<u64> {
        match self {
            Version::Number(n) => vec![*n],
            Version::Text(t) => t.split(['.', '-']).map(|p| p.trim().parse().unwrap_or(0)).collect(),
        }
    }

    pub fn display(&self) -> String {
        match self {
            Version::Number(n) => n.to_string(),
            Version::Text(t) => t.clone(),
        }
    }
}

/// The numbers of a version string (`1.2.0` → `[1, 2, 0]`).
pub fn version_parts(v: &str) -> Vec<u64> {
    Version::Text(v.to_string()).parts()
}

/// Compare two versions number by number (`1.10` > `1.9`, `1.0` == `1`).
pub fn version_cmp(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    (0..n).map(|i| a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0))).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T: Clone> OneOrMany<T> {
    pub fn to_vec(&self) -> Vec<T> {
        match self {
            OneOrMany::One(t) => vec![t.clone()],
            OneOrMany::Many(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsSpec {
    pub max_connections: u8,
    pub max_concurrent_downloads: u32,
    pub min_interval_ms: u64,
    pub resumable: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    pub steps: Vec<Step>,
    /// The last answer must contain one of these, or the login failed.
    #[serde(default)]
    pub success_if_contains: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resolve {
    pub steps: Vec<Step>,
    pub output: HosterOutput,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crawl {
    pub steps: Vec<Step>,
    pub output: CrawlOutput,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HosterOutput {
    pub direct_url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    pub filename: Option<String>,
    pub size_bytes: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    /// Send the session's cookies with the download (default on).
    #[serde(default = "yes")]
    pub cookies: bool,
    /// Send the account as HTTP Basic credentials.
    #[serde(default)]
    pub auth: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrawlOutput {
    pub urls: String,
    pub filenames: Option<String>,
    pub sizes: Option<String>,
    pub package_name: Option<String>,
    /// Relative links are made absolute against this (default: the last page).
    pub base_url: Option<String>,
    /// Keep only links matching this pattern.
    pub filter: Option<String>,
}

/// `extract` as a list (`[{ var = "a", … }]`) or a table (`{ a = { … } }`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ExtractSpec {
    List(Vec<Extractor>),
    Map(BTreeMap<String, Extractor>),
}

impl Default for ExtractSpec {
    fn default() -> Self {
        ExtractSpec::List(Vec::new())
    }
}

impl ExtractSpec {
    fn entries(&self) -> Vec<Extractor> {
        match self {
            ExtractSpec::List(v) => v.clone(),
            ExtractSpec::Map(m) => m.iter().map(|(k, e)| Extractor { var: k.clone(), ..e.clone() }).collect(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cooldown {
    /// Its group 1 (or `value`) is the number.
    pub regex: String,
    #[serde(default = "seconds")]
    pub unit: String,
}

fn seconds() -> String {
    "seconds".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptchaSpec {
    /// The image's address (a template).
    pub image: String,
    /// The variable the user's answer goes into.
    pub var: String,
    #[serde(default)]
    pub hint: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub name: Option<String>,
    pub when: Option<String>,
    pub unless: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
    /// Send this form of the previous page (a CSS selector).
    pub form: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body_form: BTreeMap<String, String>,
    pub body_json: Option<String>,
    pub body: Option<String>,
    pub content_type: Option<String>,
    #[serde(default = "yes")]
    pub follow_redirects: bool,
    #[serde(default)]
    pub auth: bool,
    #[serde(default)]
    pub extract: ExtractSpec,
    pub sleep_var: Option<String>,
    pub captcha: Option<CaptchaSpec>,
    pub cooldown: Option<Cooldown>,
    #[serde(default)]
    pub ok_status: Vec<u16>,
    #[serde(default)]
    pub offline_if_status: Vec<u16>,
    #[serde(default)]
    pub offline_if_body_contains: Vec<String>,
    #[serde(default)]
    pub abort_if_contains: Vec<String>,
    #[serde(default)]
    pub login_if_contains: Vec<String>,
}

/// A step ready to run: its extractors and cooldown pattern compiled.
#[derive(Debug, Clone)]
struct Ready {
    step: Step,
    extract: Vec<Compiled>,
    cooldown: Option<(Regex, u64)>,
}

/// A loaded rule file.
#[derive(Debug, Clone)]
pub struct RulePlugin {
    pub file: RuleFile,
    patterns: Vec<Regex>,
    kind: Kind,
    login: Vec<Ready>,
    check: Option<Ready>,
    steps: Vec<Ready>,
    filter: Option<Regex>,
}

fn prepare(step: &Step, what: &str) -> std::result::Result<Ready, String> {
    let extract = step.extract.entries().into_iter().map(Compiled::new).collect::<std::result::Result<Vec<_>, _>>().map_err(|e| format!("{what}: {e}"))?;
    if let Some(m) = &step.method
        && Method::parse(m).is_none()
    {
        return Err(format!("{what}: unknown method {m}"));
    }
    let cooldown = match &step.cooldown {
        Some(c) => {
            let unit = match c.unit.as_str() {
                "seconds" | "s" => 1,
                "minutes" | "min" => 60,
                "hours" | "h" => 3600,
                u => return Err(format!("{what}: unknown cooldown unit {u}")),
            };
            Some((Regex::new(&c.regex).map_err(|e| format!("{what}: cooldown: {e}"))?, unit))
        }
        None => None,
    };
    let mut templates: Vec<&String> = step.headers.values().chain(step.body_form.values()).collect();
    templates.extend(step.url.iter().chain(step.body_json.iter()).chain(step.body.iter()));
    if let Some(c) = &step.captcha {
        templates.push(&c.image);
    }
    check_templates(templates.into_iter(), what)?;
    Ok(Ready { step: step.clone(), extract, cooldown })
}

fn check_templates<'a>(ts: impl Iterator<Item = &'a String>, what: &str) -> std::result::Result<(), String> {
    for t in ts {
        for (name, filters) in template::expressions(t) {
            if name.is_empty() {
                return Err(format!("{what}: empty {{{{}}}} in {t}"));
            }
            if let Some(f) = filters.iter().find(|f| !template::FILTERS.contains(&f.as_str())) {
                return Err(format!("{what}: unknown filter {f} in {t}"));
            }
        }
    }
    Ok(())
}

impl RulePlugin {
    /// Read and check a rule file. Anything wrong is reported now, not when a link needs it.
    pub fn from_toml(text: &str) -> std::result::Result<Self, String> {
        let file: RuleFile = toml::from_str(text).map_err(|e| e.to_string())?;
        Self::new(file)
    }

    pub fn new(file: RuleFile) -> std::result::Result<Self, String> {
        let m = &file.plugin;
        if m.id.is_empty() || !m.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("plugin id `{}` may only use letters, digits, - and _", m.id));
        }
        let patterns = m
            .url_pattern
            .to_vec()
            .iter()
            .map(|p| Regex::new(p).map_err(|e| format!("url_pattern: {e}")))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if patterns.is_empty() {
            return Err("url_pattern is empty".into());
        }
        let kind = match m.kind {
            KindSpec::Hoster => Kind::Hoster,
            KindSpec::Crawler | KindSpec::Decrypter => Kind::Decrypter,
        };
        let pipeline = match kind {
            Kind::Hoster => {
                let r = file.resolve.as_ref().ok_or("a hoster needs [resolve] with [resolve.output]")?;
                let mut out: Vec<&String> = r.output.headers.values().collect();
                out.push(&r.output.direct_url);
                out.extend(r.output.filename.iter().chain(r.output.size_bytes.iter()).chain(r.output.referer.iter()).chain(r.output.user_agent.iter()));
                check_templates(out.into_iter(), "resolve.output")?;
                &r.steps
            }
            Kind::Decrypter => {
                let c = file.crawl.as_ref().ok_or("a crawler needs [crawl] with [crawl.output]")?;
                let o = &c.output;
                check_templates(
                    std::iter::once(&o.urls).chain(o.filenames.iter()).chain(o.sizes.iter()).chain(o.package_name.iter()).chain(o.base_url.iter()),
                    "crawl.output",
                )?;
                &c.steps
            }
        };
        let login_steps = file.login.as_ref().map(|l| l.steps.as_slice()).unwrap_or_default();
        if pipeline.len() > MAX_STEPS || login_steps.len() > MAX_STEPS {
            return Err(format!("at most {MAX_STEPS} steps"));
        }
        let steps = pipeline.iter().enumerate().map(|(i, s)| prepare(s, &format!("step {}", i + 1))).collect::<std::result::Result<Vec<_>, _>>()?;
        let login = login_steps.iter().enumerate().map(|(i, s)| prepare(s, &format!("login step {}", i + 1))).collect::<std::result::Result<Vec<_>, _>>()?;
        let check = file.check.as_ref().map(|s| prepare(s, "check")).transpose()?;
        let filter = file.crawl.as_ref().and_then(|c| c.output.filter.as_deref()).map(|f| Regex::new(f).map_err(|e| format!("crawl.output.filter: {e}"))).transpose()?;
        Ok(Self { file, patterns, kind, login, check, steps, filter })
    }

    fn captures(&self, url: &str) -> Option<HashMap<String, Vec<String>>> {
        self.patterns.iter().find_map(|re| {
            let c = re.captures(url)?;
            let mut vars = HashMap::new();
            for name in re.capture_names().flatten() {
                if let Some(m) = c.name(name) {
                    vars.insert(name.to_string(), vec![m.as_str().to_string()]);
                }
            }
            Some(vars)
        })
    }

    fn start<'a>(&'a self, cx: &'a Context<'a>, url: &str) -> Result<Run<'a>> {
        let vars = self.captures(url).ok_or_else(|| PluginError::Rule(format!("{} does not handle {url}", self.file.plugin.id)))?;
        Ok(self.run_with(cx, url, vars))
    }

    fn run_with<'a>(&'a self, cx: &'a Context<'a>, url: &str, mut vars: HashMap<String, Vec<String>>) -> Run<'a> {
        vars.insert("original_url".into(), vec![url.to_string()]);
        vars.insert("url".into(), vec![url.to_string()]);
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        vars.insert("host".into(), vec![host.clone()]);
        if let Some(a) = &cx.account {
            vars.insert("username".into(), vec![a.username.clone()]);
            vars.insert("password".into(), vec![a.password.clone()]);
        }
        Run { plugin: self, cx, vars, last: None, host }
    }

    fn display_name(&self) -> &str {
        &self.file.plugin.name
    }
}

/// One run of a pipeline: its variables and the last answer.
struct Run<'a> {
    plugin: &'a RulePlugin,
    cx: &'a Context<'a>,
    vars: HashMap<String, Vec<String>>,
    last: Option<Response>,
    host: String,
}

impl Run<'_> {
    fn lookup(&self, name: &str) -> Option<String> {
        if name == "page_url" {
            return self.last.as_ref().map(|r| r.url.clone()).or_else(|| self.lookup("original_url"));
        }
        self.vars.get(name).and_then(|v| v.first().cloned())
    }

    fn render(&self, t: &str) -> Result<String> {
        template::render(t, &|n| self.lookup(n)).map_err(|Missing(n)| {
            PluginError::Failed(format!("{}: found nothing for {{{{{n}}}}}", self.plugin.display_name()))
        })
    }

    fn set(&self, name: &str) -> bool {
        self.vars.get(name).is_some_and(|v| v.iter().any(|s| !s.is_empty()))
    }

    fn basic_auth(&self) -> Option<(String, String)> {
        let a = self.cx.account.as_ref()?;
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", a.username, a.password));
        Some(("Authorization".into(), format!("Basic {token}")))
    }

    async fn run_all(&mut self, steps: &[Ready]) -> Result<()> {
        for s in steps {
            if self.cx.cancel.is_cancelled() {
                return Err(PluginError::Cancelled);
            }
            self.step(s).await?;
        }
        Ok(())
    }

    async fn step(&mut self, ready: &Ready) -> Result<()> {
        let s = &ready.step;
        if s.when.as_deref().is_some_and(|v| !self.set(v)) || s.unless.as_deref().is_some_and(|v| self.set(v)) {
            return Ok(());
        }
        let name = self.plugin.display_name().to_string();
        if s.url.is_some() || s.form.is_some() || s.method.is_some() {
            let resp = self.request(s).await?;
            let text = resp.text();
            if s.offline_if_status.contains(&resp.status) {
                return Err(PluginError::Offline(format!("{name}: the file is gone (HTTP {})", resp.status)));
            }
            if let Some(hit) = s.offline_if_body_contains.iter().find(|t| text.contains(t.as_str())) {
                return Err(PluginError::Offline(format!("{name}: the file is gone (the page says “{hit}”)")));
            }
            if s.login_if_contains.iter().any(|t| text.contains(t.as_str())) {
                return Err(PluginError::Login(format!("{name}: this file needs an account on {}", self.host)));
            }
            if let Some(hit) = s.abort_if_contains.iter().find(|t| text.contains(t.as_str())) {
                return Err(PluginError::Failed(format!("{name}: the site says “{hit}”")));
            }
            if let Some((re, unit)) = &ready.cooldown
                && let Some(c) = re.captures(&text)
            {
                let n: f64 = c.name("value").or_else(|| c.get(1)).and_then(|m| m.as_str().parse().ok()).unwrap_or(1.0);
                return Err(PluginError::WaitRequired { host: self.host.clone(), secs: (n * *unit as f64).ceil().max(1.0) as u64 });
            }
            let ok = if s.ok_status.is_empty() { resp.status < 400 } else { s.ok_status.contains(&resp.status) };
            if !ok {
                return Err(PluginError::Failed(format!("{name}: HTTP {} from {}", resp.status, resp.url)));
            }
            self.last = Some(resp);
        }
        for ex in &ready.extract {
            let found = match &self.last {
                Some(r) => ex.find(r),
                None => Vec::new(),
            };
            let values = if found.is_empty() {
                match &ex.spec.default {
                    Some(d) => vec![self.render(d)?],
                    None if ex.spec.multiple => Vec::new(),
                    None => {
                        let page = self.last.as_ref().map(|r| r.url.clone()).unwrap_or_default();
                        return Err(PluginError::Failed(format!("{name}: could not find {} on {page}", ex.spec.var)));
                    }
                }
            } else {
                found
            };
            self.vars.insert(ex.spec.var.clone(), values);
        }
        if let Some(c) = &s.captcha {
            let image_url = self.render(&c.image)?;
            let page_url = self.lookup("page_url").unwrap_or_default();
            let image_url = url::Url::parse(&page_url).ok().and_then(|b| b.join(&image_url).ok()).map(|u| u.to_string()).unwrap_or(image_url);
            let img = self.cx.session.get(&image_url).await?;
            if img.status >= 400 {
                return Err(PluginError::Failed(format!("{name}: the captcha image did not load (HTTP {})", img.status)));
            }
            (self.cx.status)(format!("Waiting for you to type the captcha for {}", self.host));
            let answer = tokio::select! {
                _ = self.cx.cancel.cancelled() => None,
                a = self.cx.captcha.ask(crate::CaptchaRequest { plugin: name.clone(), page_url, image: img.body, hint: c.hint.clone() }) => a,
            };
            (self.cx.status)(String::new());
            match answer {
                Some(a) if !a.trim().is_empty() => {
                    self.vars.insert(c.var.clone(), vec![a.trim().to_string()]);
                }
                _ => return Err(PluginError::Cancelled),
            }
        }
        if let Some(v) = &s.sleep_var {
            let raw = self.lookup(v).unwrap_or_default();
            let secs = raw.trim().parse::<f64>().map_err(|_| PluginError::Failed(format!("{name}: the wait `{raw}` is not a number")))?;
            let secs = secs.max(0.0).ceil() as u64;
            if secs > MAX_SLEEP_SECS {
                return Err(PluginError::WaitRequired { host: self.host.clone(), secs });
            }
            self.cx.wait(secs, &self.host).await?;
        }
        Ok(())
    }

    async fn request(&self, s: &Step) -> Result<Response> {
        let name = self.plugin.display_name();
        let form = match &s.form {
            Some(sel) => {
                let last = self.last.as_ref().ok_or_else(|| PluginError::Rule(format!("{name}: `form` needs a page from an earlier step")))?;
                Some(extract::form(&last.text(), &last.url, sel).ok_or_else(|| PluginError::Failed(format!("{name}: no form {sel} on {}", last.url)))?)
            }
            None => None,
        };
        let mut fields: Vec<(String, String)> = form.as_ref().map(|f| f.fields.clone()).unwrap_or_default();
        for (k, v) in &s.body_form {
            let v = self.render(v)?;
            match fields.iter_mut().find(|(n, _)| n == k) {
                Some(f) => f.1 = v,
                None => fields.push((k.clone(), v)),
            }
        }
        let method = match (&s.method, &form) {
            (Some(m), _) => Method::parse(m).unwrap_or(Method::Get),
            (None, Some(f)) => Method::parse(&f.method).unwrap_or(Method::Get),
            (None, None) if !s.body_form.is_empty() || s.body.is_some() || s.body_json.is_some() => Method::Post,
            _ => Method::Get,
        };
        let target = match (&s.url, &form) {
            (Some(u), _) => self.render(u)?,
            (None, Some(f)) => f.action.clone(),
            (None, None) => self.lookup("original_url").unwrap_or_default(),
        };
        let base = self.last.as_ref().and_then(|r| url::Url::parse(&r.url).ok());
        let mut url = match &base {
            Some(b) => b.join(target.trim()),
            None => url::Url::parse(target.trim()),
        }
        .map_err(|e| PluginError::Failed(format!("{name}: bad address {target}: {e}")))?;
        let mut headers = Vec::new();
        for (k, v) in &s.headers {
            headers.push((k.clone(), self.render(v)?));
        }
        if s.auth
            && let Some(h) = self.basic_auth()
        {
            headers.push(h);
        }
        let mut body = None;
        let has_type = |h: &Vec<(String, String)>| h.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        if let Some(j) = &s.body_json {
            body = Some(self.render(j)?.into_bytes());
            if !has_type(&headers) {
                headers.push(("Content-Type".into(), "application/json".into()));
            }
        } else if let Some(b) = &s.body {
            body = Some(self.render(b)?.into_bytes());
            if let Some(t) = &s.content_type
                && !has_type(&headers)
            {
                headers.push(("Content-Type".into(), t.clone()));
            }
        } else if !fields.is_empty() {
            let encoded = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields.iter()).finish();
            if method == Method::Post {
                body = Some(encoded.into_bytes());
                if !has_type(&headers) {
                    headers.push(("Content-Type".into(), "application/x-www-form-urlencoded".into()));
                }
            } else {
                url.query_pairs_mut().extend_pairs(fields.iter());
            }
        }
        if let Some(prev) = &self.last
            && !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("referer"))
        {
            // As a browser would: the page the form or link was on.
            headers.push(("Referer".into(), prev.url.clone()));
        }
        self.cx
            .session
            .send(Call {
                method,
                url,
                headers,
                body,
                follow_redirects: s.follow_redirects,
                min_interval: Duration::from_millis(self.plugin.file.limits.min_interval_ms),
            })
            .await
    }

    /// Sign in with the user's account once per session, when the rule can and there is one.
    async fn login_if_needed(&mut self) -> Result<()> {
        let Some(login) = &self.plugin.file.login else { return Ok(()) };
        let Some(account) = &self.cx.account else { return Ok(()) };
        if account.username.is_empty() && account.password.is_empty() {
            return Ok(());
        }
        let id = self.plugin.file.plugin.id.clone();
        if self.cx.logged_in.lock().contains(&id) {
            return Ok(());
        }
        (self.cx.status)(format!("Signing in to {}", self.host));
        let plugin = self.plugin;
        self.run_all(&plugin.login).await?;
        (self.cx.status)(String::new());
        if !login.success_if_contains.is_empty() {
            let text = self.last.as_ref().map(Response::text).unwrap_or_default();
            if !login.success_if_contains.iter().any(|t| text.contains(t.as_str())) {
                return Err(PluginError::Login(format!("{}: the account for {} was refused", self.plugin.display_name(), self.host)));
            }
        }
        self.cx.logged_in.lock().insert(id);
        // The pipeline itself starts from the link, not the login page.
        self.last = None;
        Ok(())
    }

    /// Values of a list output: one per element of the longest list variable it uses.
    fn list(&self, t: &str) -> Result<Vec<String>> {
        let n = template::expressions(t)
            .iter()
            .filter_map(|(v, _)| self.vars.get(v).map(Vec::len))
            .max()
            .unwrap_or(1);
        let mut out = Vec::with_capacity(n);
        for i in 0..n.min(MAX_LINKS) {
            let lookup = |name: &str| -> Option<String> {
                match self.vars.get(name) {
                    Some(v) if v.len() > 1 => v.get(i).cloned(),
                    Some(v) => v.first().cloned(),
                    None => self.lookup(name),
                }
            };
            out.push(template::render(t, &lookup).map_err(|Missing(n)| {
                PluginError::Failed(format!("{}: found nothing for {{{{{n}}}}}", self.plugin.display_name()))
            })?);
        }
        Ok(out)
    }
}

impl Plugin for RulePlugin {
    fn id(&self) -> &str {
        &self.file.plugin.id
    }

    fn name(&self) -> &str {
        &self.file.plugin.name
    }

    fn version(&self) -> String {
        self.file.plugin.version.display()
    }

    fn kind(&self) -> Kind {
        self.kind
    }

    fn matches(&self, url: &str) -> bool {
        self.patterns.iter().any(|p| p.is_match(url))
    }

    fn hosts(&self) -> Vec<String> {
        self.file.plugin.domains.iter().map(|d| d.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_ascii_lowercase()).collect()
    }

    fn limits(&self) -> Limits {
        let l = self.file.limits;
        Limits { max_downloads: l.max_concurrent_downloads, min_interval_ms: l.min_interval_ms, max_connections: l.max_connections }
    }

    fn decrypt<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Expanded>> {
        Box::pin(async move {
            let Some(crawl) = &self.file.crawl else { return Err(PluginError::Rule(format!("{} is not a crawler", self.id()))) };
            let mut run = self.start(cx, url)?;
            run.login_if_needed().await?;
            run.run_all(&self.steps).await?;
            let o = &crawl.output;
            let base = match &o.base_url {
                Some(b) => Some(run.render(b)?),
                None => run.lookup("page_url"),
            }
            .and_then(|b| url::Url::parse(&b).ok());
            let urls = run.list(&o.urls)?;
            let names = o.filenames.as_deref().map(|t| run.list(t)).transpose()?;
            let sizes = o.sizes.as_deref().map(|t| run.list(t)).transpose()?;
            let mut links = Vec::new();
            for (i, u) in urls.iter().enumerate() {
                let u = u.trim();
                if u.is_empty() {
                    continue;
                }
                let abs = match &base {
                    Some(b) => b.join(u).map(|x| x.to_string()).unwrap_or_else(|_| u.to_string()),
                    None => u.to_string(),
                };
                if !(abs.starts_with("http://") || abs.starts_with("https://") || abs.starts_with("magnet:")) {
                    continue;
                }
                if self.filter.as_ref().is_some_and(|f| !f.is_match(&abs)) {
                    continue;
                }
                let pick = |l: &Option<Vec<String>>| l.as_ref().and_then(|v| if v.len() == urls.len() { v.get(i) } else { v.first() }).cloned();
                links.push(FoundLink {
                    url: abs,
                    name: pick(&names).filter(|n| !n.trim().is_empty()),
                    size: pick(&sizes).and_then(|s| s.trim().parse().ok()),
                });
            }
            let title = match &o.package_name {
                Some(t) => Some(run.render(t)?).filter(|t| !t.trim().is_empty()),
                None => None,
            };
            Ok(Expanded { title, links })
        })
    }

    fn check_status<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Option<FileStatus>>> {
        Box::pin(async move {
            let Some(check) = &self.check else { return Ok(None) };
            let mut run = self.start(cx, url)?;
            run.step(check).await?;
            Ok(Some(FileStatus {
                name: run.lookup("filename").filter(|n| !n.trim().is_empty()),
                size: run.lookup("size_bytes").and_then(|s| s.trim().parse().ok()),
            }))
        })
    }

    fn login<'a>(&'a self, cx: &'a Context<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if self.file.login.is_none() {
                return Ok(());
            }
            let host = self.hosts().into_iter().next().unwrap_or_default();
            let mut run = self.run_with(cx, &format!("https://{host}/"), HashMap::new());
            run.login_if_needed().await
        })
    }

    fn resolve_download<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Resolved>> {
        Box::pin(async move {
            let Some(resolve) = &self.file.resolve else { return Err(PluginError::Rule(format!("{} is not a hoster", self.id()))) };
            let mut run = self.start(cx, url)?;
            run.login_if_needed().await?;
            run.run_all(&self.steps).await?;
            let o = &resolve.output;
            let direct = run.render(&o.direct_url)?;
            let base = run.lookup("page_url").and_then(|b| url::Url::parse(&b).ok());
            let direct_url = match &base {
                Some(b) => b.join(direct.trim()),
                None => url::Url::parse(direct.trim()),
            }
            .map_err(|e| PluginError::Failed(format!("{}: bad direct link {direct}: {e}", self.name())))?;
            if !matches!(direct_url.scheme(), "http" | "https") {
                return Err(PluginError::Failed(format!("{}: the direct link is not http(s)", self.name())));
            }
            let mut headers = Vec::new();
            for (k, v) in &o.headers {
                let v = run.render(v)?;
                match k.to_ascii_lowercase().as_str() {
                    "cookie" | "referer" | "user-agent" => {}
                    _ => headers.push((k.clone(), v)),
                }
            }
            let referer = match &o.referer {
                Some(r) => Some(run.render(r)?),
                None => o.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("referer")).map(|(_, v)| run.render(v)).transpose()?,
            };
            if o.auth
                && let Some(h) = run.basic_auth()
            {
                headers.push(h);
            }
            let l = self.file.limits;
            Ok(Resolved {
                url: direct_url.to_string(),
                name: o.filename.as_deref().map(|t| run.render(t)).transpose()?.filter(|n| !n.trim().is_empty()),
                size: o.size_bytes.as_deref().map(|t| run.render(t)).transpose()?.and_then(|s| s.trim().parse().ok()),
                headers,
                cookies: if o.cookies { cx.session.jar.header_for(&direct_url) } else { None },
                referer,
                user_agent: Some(match &o.user_agent {
                    Some(u) => run.render(u)?,
                    None => cx.session.user_agent(),
                }),
                connections: (l.max_connections > 0).then_some(l.max_connections),
                resumable: l.resumable,
            })
        })
    }
}
