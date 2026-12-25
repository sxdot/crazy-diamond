//! Crazy Diamond's link plugins, after JDownloader 2's two kinds of site plugin:
//!
//! - a **decrypter** (crawler) takes a folder, album, release or link-protector address and
//!   returns the file links behind it, which go to the batch window and are matched again
//!   (a folder of file-host pages goes on to that host's hoster plugin);
//! - a **hoster** takes a file host's page and, right before the download starts, makes the
//!   same requests the page itself makes (forms, hidden fields, cookies, the host's API) to get
//!   a direct link, which the engine then downloads with the session's cookies and headers.
//!
//! Plugins are rule files (TOML, see [`rule`]): data, not code. A rule can only describe HTTP
//! requests, which [`session::Session`] sends through the app's own client, and pull values out
//! of the answers with regular expressions, JSON paths and CSS selectors. Nothing in a rule can
//! read or write files or start programs, so rules can be updated from the network without a new
//! release and without trusting their author with the computer.
//!
//! What is deliberately not here: automatic captcha solving, solving services, OCR, and any
//! evasion of bot detection. A captcha is shown to the user ([`CaptchaPrompt`]).

pub mod extract;
pub mod http;
pub mod registry;
pub mod resolver;
pub mod rule;
pub mod session;
pub mod settings;
pub mod template;
pub mod update;

use std::future::Future;
use std::pin::Pin;

pub use registry::{PluginInfo, Registry, Source};
pub use resolver::{Resolver, SlotGuard};
pub use settings::{Account, PluginSettings};

/// A boxed future, so plugin traits stay object safe without an extra dependency.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a plugin does with the links it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A folder, album or protector address that stands for other links.
    Decrypter,
    /// A file page whose direct link is found right before downloading.
    Hoster,
}

/// One link a decrypter found, with what the site said about it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoundLink {
    pub url: String,
    pub name: Option<String>,
    pub size: Option<u64>,
}

/// A decrypter's answer: the links behind the address and the folder's own name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expanded {
    pub title: Option<String>,
    pub links: Vec<FoundLink>,
}

/// A hoster's quick check of a file page (`check_status`): its name and size, without
/// waiting or solving anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileStatus {
    pub name: Option<String>,
    pub size: Option<u64>,
}

/// A hoster's answer: the direct link and everything the engine must send with it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub url: String,
    pub name: Option<String>,
    pub size: Option<u64>,
    /// Extra request headers (never `Cookie`, `Referer` or `User-Agent`: those have their own
    /// fields).
    pub headers: Vec<(String, String)>,
    /// The session's cookies for the direct link, as one `Cookie` header value.
    pub cookies: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    /// The most connections the host allows for one file (`None`: the user's setting).
    pub connections: Option<u8>,
    /// Whether the direct link can be resumed (`None`: the engine finds out).
    pub resumable: Option<bool>,
}

/// Why a plugin could not finish.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum PluginError {
    /// The file or folder is gone (the rule's own words).
    #[error("{0}")]
    Offline(String),
    /// The rule asked for something the answers did not have, or a request failed.
    #[error("{0}")]
    Failed(String),
    /// The site needs an account, or the account was refused.
    #[error("{0}")]
    Login(String),
    /// The host wants a pause before the next download (a free-user cooldown it enforces).
    /// The queue holds this host's downloads for that long; other hosts go on.
    #[error("{host} asks to wait {secs} s before the next download")]
    WaitRequired { host: String, secs: u64 },
    /// The user closed the captcha window or paused the download.
    #[error("cancelled")]
    Cancelled,
    /// The rule file itself is wrong.
    #[error("plugin error: {0}")]
    Rule(String),
}

pub type Result<T> = std::result::Result<T, PluginError>;

/// A captcha the site wants solved, shown to the user as it is.
#[derive(Debug, Clone)]
pub struct CaptchaRequest {
    /// The plugin's name, for the window title.
    pub plugin: String,
    /// The page that asked for it.
    pub page_url: String,
    /// The image as the site sent it (PNG, JPEG, GIF or WebP), fetched with the session's
    /// cookies so the answer belongs to this session.
    pub image: Vec<u8>,
    /// What the rule says to type (may be empty).
    pub hint: String,
}

/// Shows a captcha to the user and returns what they typed (`None`: they closed it). The app
/// implements this with a window; there is no automatic solver.
pub trait CaptchaPrompt: Send + Sync {
    fn ask(&self, request: CaptchaRequest) -> BoxFuture<'static, Option<String>>;
}

/// No one to ask (tests, or a headless run): every captcha is cancelled.
pub struct NoCaptcha;

impl CaptchaPrompt for NoCaptcha {
    fn ask(&self, _request: CaptchaRequest) -> BoxFuture<'static, Option<String>> {
        Box::pin(async { None })
    }
}

/// Per-host limits a plugin asks for; the queue keeps them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Downloads from this host at the same time (0: no limit).
    pub max_downloads: u32,
    /// Shortest time between two requests the plugin makes to the host, in milliseconds.
    pub min_interval_ms: u64,
    /// Connections per download (0: the user's setting).
    pub max_connections: u8,
}

/// A site plugin. Rule files ([`rule::RulePlugin`]) implement it; a plugin written in Rust
/// could too, compiled into the app.
pub trait Plugin: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    /// As the rule writes it (`1.2.0`); compared with [`rule::version_cmp`].
    fn version(&self) -> String;
    fn kind(&self) -> Kind;
    /// Whether this plugin handles the address.
    fn matches(&self, url: &str) -> bool;
    /// The hosts its accounts and cookies belong to.
    fn hosts(&self) -> Vec<String>;
    fn limits(&self) -> Limits;
    /// Decrypter: the links behind the address.
    fn decrypt<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Expanded>>;
    /// Hoster: name and size, quickly (no waits, no captcha). `None` when the rule has no
    /// check.
    fn check_status<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Option<FileStatus>>>;
    /// Hoster: the direct link, waiting out the host's timer when it has one.
    fn resolve_download<'a>(&'a self, cx: &'a Context<'a>, url: &'a str) -> BoxFuture<'a, Result<Resolved>>;
    /// Sign in with `cx.account` now (Settings › Plugins › Accounts). Plugins without a login
    /// have nothing to do.
    fn login<'a>(&'a self, _cx: &'a Context<'a>) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

/// Everything a plugin may use: the session (HTTP through the app's client, cookies), the
/// user's account for the host, the captcha window and a way to say what it is doing.
pub struct Context<'a> {
    pub session: &'a session::Session,
    pub account: Option<Account>,
    pub captcha: &'a dyn CaptchaPrompt,
    pub cancel: tokio_util::sync::CancellationToken,
    /// The plugins signed in during this session (by id), so an account logs in once.
    pub logged_in: &'a parking_lot::Mutex<std::collections::HashSet<String>>,
    /// "Waiting 30 s", shown in the download's row.
    pub status: &'a (dyn Fn(String) + Send + Sync),
}

impl Context<'_> {
    /// Sleep for a host's timer, saying so each second; stops early when cancelled.
    pub async fn wait(&self, secs: u64, host: &str) -> Result<()> {
        let mut left = secs;
        while left > 0 {
            (self.status)(format!("Waiting {left} s for {host}"));
            tokio::select! {
                _ = self.cancel.cancelled() => return Err(PluginError::Cancelled),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
            left -= 1;
        }
        (self.status)(String::new());
        Ok(())
    }
}

/// Lifecycle events other parts of the app can hook into (JDownloader's add-ons). A hook gets
/// no file or process access from here either: it is Rust code compiled into the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// A download finished; the path is where it was saved.
    FileComplete { url: String, path: String },
    /// A queue has nothing left to download.
    QueueEmpty { queue: String },
}

pub trait LifecycleHook: Send + Sync {
    fn on_event(&self, event: &LifecycleEvent);
}
