//! The plugins as the app uses them: which links they take, expanding folders when links are
//! added, finding direct links when downloads start, and the per-host limits the queue keeps.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

use crate::http::Transport;
use crate::registry::{PluginInfo, Registry};
use crate::session::{CookieJar, Session, SessionOptions};
use crate::settings::{PluginSettings, normalize_host};
use crate::{CaptchaPrompt, Context, Expanded, FileStatus, FoundLink, Kind, NoCaptcha, Plugin, PluginError, Resolved, Result};

/// How deep a folder of folders is followed.
const MAX_DEPTH: usize = 3;
/// Links one expansion may return.
const MAX_LINKS: usize = 5000;

/// Held while a download from a limited host runs; dropping it frees the slot.
pub struct SlotGuard {
    key: Option<String>,
    active: Arc<Mutex<HashMap<String, usize>>>,
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Some(k) = &self.key {
            let mut a = self.active.lock();
            if let Some(n) = a.get_mut(k) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    a.remove(k);
                }
            }
        }
    }
}

pub struct Resolver {
    /// `<data>/plugins`: the user's rules, `updates/` and `settings.json`.
    dir: Option<PathBuf>,
    registry: RwLock<Arc<Registry>>,
    settings: RwLock<PluginSettings>,
    session: Session,
    captcha: RwLock<Arc<dyn CaptchaPrompt>>,
    logged_in: Mutex<HashSet<String>>,
    /// Downloads running per plugin id, for `max_concurrent_downloads`.
    active: Arc<Mutex<HashMap<String, usize>>>,
    /// Hosts the queue holds until then (a cooldown the host asked for).
    cooldown: Mutex<HashMap<String, Instant>>,
}

impl Resolver {
    /// The app's resolver: rules and settings from `dir`, requests through `transport`.
    pub fn new(dir: &Path, transport: Arc<dyn Transport>) -> Self {
        let r = Self::with(Some(dir.to_path_buf()), transport, Registry::load(dir), PluginSettings::load(dir));
        r.seed_cookies(&r.settings());
        r
    }

    /// A resolver with given rules and settings that saves nothing (tests).
    pub fn in_memory(transport: Arc<dyn Transport>, registry: Registry, settings: PluginSettings) -> Self {
        let r = Self::with(None, transport, registry, settings);
        r.seed_cookies(&r.settings());
        r
    }

    fn with(dir: Option<PathBuf>, transport: Arc<dyn Transport>, registry: Registry, settings: PluginSettings) -> Self {
        Self {
            dir,
            registry: RwLock::new(Arc::new(registry)),
            settings: RwLock::new(settings),
            session: Session::new(transport, Arc::new(CookieJar::new()), SessionOptions::default()),
            captcha: RwLock::new(Arc::new(NoCaptcha)),
            logged_in: Mutex::new(HashSet::new()),
            active: Arc::new(Mutex::new(HashMap::new())),
            cooldown: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn set_captcha_prompt(&self, prompt: Arc<dyn CaptchaPrompt>) {
        *self.captcha.write() = prompt;
    }

    pub fn set_user_agent(&self, user_agent: &str) {
        if !user_agent.trim().is_empty() {
            self.session.set_options(SessionOptions { user_agent: user_agent.trim().to_string() });
        }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Read the rule files again (after an update, or the user edited one).
    pub fn reload(&self) {
        if let Some(dir) = &self.dir {
            *self.registry.write() = Arc::new(Registry::load(dir));
        }
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.registry.read().list()
    }

    /// Rule files that did not load (file name, why).
    pub fn load_errors(&self) -> Vec<(String, String)> {
        self.registry.read().errors.clone()
    }

    pub fn settings(&self) -> PluginSettings {
        self.settings.read().clone()
    }

    /// Change the settings and save them. Accounts whose cookies or password changed start a new
    /// session for their host.
    pub fn set_settings(&self, new: PluginSettings) -> std::io::Result<()> {
        let old = std::mem::replace(&mut *self.settings.write(), new.clone());
        for a in &old.accounts {
            if !new.accounts.contains(a) {
                self.session.jar.clear_domain(&normalize_host(&a.host));
                self.forget_logins(&a.host);
            }
        }
        let added: Vec<_> = new.accounts.iter().filter(|a| !old.accounts.contains(a)).cloned().collect();
        for a in &added {
            self.forget_logins(&a.host);
        }
        self.seed_cookies(&PluginSettings { accounts: added, ..new.clone() });
        match &self.dir {
            Some(d) => new.save(d),
            None => Ok(()),
        }
    }

    fn forget_logins(&self, host: &str) {
        let reg = self.registry.read().clone();
        let host = normalize_host(host);
        let mut l = self.logged_in.lock();
        for info in reg.list() {
            if info.hosts.iter().any(|h| *h == host || h.ends_with(&format!(".{host}")) || host.ends_with(&format!(".{h}"))) {
                l.remove(&info.id);
            }
        }
    }

    fn seed_cookies(&self, s: &PluginSettings) {
        for a in &s.accounts {
            if !a.cookies.trim().is_empty() {
                let n = self.session.jar.import(&normalize_host(&a.host), &a.cookies);
                tracing::info!(host = %a.host, "{n} cookies imported for plugins");
            }
        }
    }

    fn find(&self, url: &str) -> Option<Arc<dyn Plugin>> {
        let s = self.settings.read();
        self.registry.read().find(url.trim(), &s)
    }

    /// What a plugin would do with `url`, if one takes it.
    pub fn classify(&self, url: &str) -> Option<Kind> {
        self.find(url).map(|p| p.kind())
    }

    /// The id and name of the plugin that takes `url`.
    pub fn plugin_for(&self, url: &str) -> Option<(String, String)> {
        self.find(url).map(|p| (p.id().to_string(), p.name().to_string()))
    }

    fn context<'a>(
        &'a self,
        plugin: &dyn Plugin,
        url: &str,
        captcha: &'a dyn CaptchaPrompt,
        cancel: CancellationToken,
        status: &'a (dyn Fn(String) + Send + Sync),
    ) -> Context<'a> {
        let s = self.settings.read();
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        let account = s
            .account_for(&host)
            .or_else(|| plugin.hosts().iter().find_map(|h| s.account_for(h)))
            .cloned();
        Context { session: &self.session, account, captcha, cancel, logged_in: &self.logged_in, status }
    }

    /// The links behind a folder or protector address, following folders inside it (up to
    /// three deep). Links no decrypter takes are returned as they are, for the hosters and the
    /// engine.
    pub async fn expand(&self, url: &str, cancel: CancellationToken) -> Result<Expanded> {
        let captcha = self.captcha.read().clone();
        let quiet = |_: String| {};
        let mut out = Expanded::default();
        let mut todo: VecDeque<(FoundLink, usize)> = VecDeque::from([(FoundLink { url: url.trim().to_string(), ..Default::default() }, 0)]);
        let mut seen = HashSet::new();
        let mut first = true;
        while let Some((link, depth)) = todo.pop_front() {
            if !seen.insert(link.url.clone()) {
                continue;
            }
            let plugin = match self.find(&link.url) {
                Some(p) if p.kind() == Kind::Decrypter && depth < MAX_DEPTH => p,
                _ => {
                    out.links.push(link);
                    if out.links.len() >= MAX_LINKS {
                        break;
                    }
                    continue;
                }
            };
            let cx = self.context(&*plugin, &link.url, &*captcha, cancel.clone(), &quiet);
            match plugin.decrypt(&cx, &link.url).await {
                Ok(e) => {
                    if first {
                        out.title = e.title;
                    }
                    for l in e.links {
                        todo.push_back((l, depth + 1));
                    }
                }
                // The address asked for comes first; a folder inside it that fails is skipped.
                Err(e) if first => return Err(e),
                Err(e) => tracing::warn!("{}: {e}", link.url),
            }
            first = false;
        }
        Ok(out)
    }

    /// A hoster's quick check of a file page (name, size, whether it is gone).
    pub async fn check(&self, url: &str) -> Result<Option<FileStatus>> {
        let Some(plugin) = self.find(url).filter(|p| p.kind() == Kind::Hoster) else { return Ok(None) };
        let captcha = self.captcha.read().clone();
        let quiet = |_: String| {};
        let cx = self.context(&*plugin, url, &*captcha, CancellationToken::new(), &quiet);
        plugin.check_status(&cx, url).await
    }

    /// The direct link of a file page, right before it downloads. `status` hears what the
    /// plugin is doing ("Waiting 30 s for host").
    pub async fn resolve(&self, url: &str, cancel: CancellationToken, status: &(dyn Fn(String) + Send + Sync)) -> Result<Resolved> {
        let plugin = self
            .find(url)
            .filter(|p| p.kind() == Kind::Hoster)
            .ok_or_else(|| PluginError::Rule(format!("no hoster plugin takes {url}")))?;
        let captcha = self.captcha.read().clone();
        let cx = self.context(&*plugin, url, &*captcha, cancel, status);
        let r = plugin.resolve_download(&cx, url).await;
        if let Err(PluginError::WaitRequired { host, secs }) = &r {
            self.hold_host(host, Duration::from_secs(*secs));
        }
        r
    }

    /// Hold a host's downloads in the queue for `d`.
    pub fn hold_host(&self, host: &str, d: Duration) {
        self.cooldown.lock().insert(normalize_host(host), Instant::now() + d);
    }

    /// How long a host is still held, if it is.
    pub fn held_for(&self, url: &str) -> Option<Duration> {
        let host = normalize_host(url);
        let now = Instant::now();
        let mut c = self.cooldown.lock();
        c.retain(|_, until| *until > now);
        c.iter().filter(|(h, _)| host == **h || host.ends_with(&format!(".{h}"))).map(|(_, until)| *until - now).max()
    }

    /// A download slot for `url`: `None` while its host is at its plugin's limit or held for a
    /// cooldown. Links no plugin limits always get one.
    pub fn try_slot(&self, url: &str) -> Option<SlotGuard> {
        if self.held_for(url).is_some() {
            return None;
        }
        let Some(plugin) = self.find(url) else { return Some(SlotGuard { key: None, active: self.active.clone() }) };
        let max = plugin.limits().max_downloads as usize;
        if max == 0 {
            return Some(SlotGuard { key: None, active: self.active.clone() });
        }
        let key = plugin.id().to_string();
        let mut a = self.active.lock();
        let n = a.entry(key.clone()).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(SlotGuard { key: Some(key), active: self.active.clone() })
    }

    /// Check an account now (the Accounts window's “Sign in” button): run the plugin's login.
    pub async fn test_login(&self, host: &str) -> Result<String> {
        let reg = self.registry.read().clone();
        let host = normalize_host(host);
        let info = reg
            .list()
            .into_iter()
            .find(|i| i.hosts.iter().any(|h| *h == host || host.ends_with(&format!(".{h}")) || h.ends_with(&format!(".{host}"))))
            .ok_or_else(|| PluginError::Rule(format!("no plugin for {host}")))?;
        self.logged_in.lock().remove(&info.id);
        let plugin = reg.get(&info.id).ok_or_else(|| PluginError::Rule(info.id.clone()))?;
        let start = format!("https://{host}/");
        let captcha = self.captcha.read().clone();
        let quiet = |_: String| {};
        let cx = self.context(&*plugin, &start, &*captcha, CancellationToken::new(), &quiet);
        if cx.account.is_none() {
            return Err(PluginError::Login(format!("no account for {host}")));
        }
        plugin.login(&cx).await?;
        Ok(info.name)
    }
}
