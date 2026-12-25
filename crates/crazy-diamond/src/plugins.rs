//! Link plugins (`crazy-diamond-plugins`) in the app: installed into the core as its link
//! resolver, the captcha window, the "Plugins and accounts" window, updates, and the lifecycle
//! hooks.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crazy_diamond_plugins::{self as cdp, Account, Kind, PluginError, Resolver, Source};
use prism_core::events::BatchEntry;
use prism_core::link_plugins as lp;
use prism_core::manager::Core;
use prism_core::settings::{ProxyMode, Settings};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio_util::sync::CancellationToken;

use crate::app::{app, open_folder};
use crate::i18n;
use crate::{AccountRow, CaptchaWindow, PluginRow, PluginsWindow};

static RESOLVER: OnceLock<Arc<Resolver>> = OnceLock::new();

/// The plugins, once [`install`] ran.
pub fn resolver() -> Option<Arc<Resolver>> {
    RESOLVER.get().cloned()
}

/// Where the user's rule files, the updates and the plugin settings live.
pub fn plugins_dir(core: &Core) -> PathBuf {
    core.data_dir().join("plugins")
}

/// The app's proxy, as the plugins' client takes it (`Some("")`: none).
fn proxy_url(s: &Settings) -> Option<String> {
    let p = &s.proxy;
    let scheme = match p.mode {
        ProxyMode::None => return Some(String::new()),
        ProxyMode::System => return None,
        ProxyMode::Http => "http",
        ProxyMode::Socks5 => "socks5h",
    };
    let address = p.address.trim();
    if address.is_empty() {
        return None;
    }
    let raw = if address.contains("://") { address.to_string() } else { format!("{scheme}://{address}") };
    let mut url = url::Url::parse(&raw).ok()?;
    if !p.username.is_empty() {
        let _ = url.set_username(&p.username);
        let _ = url.set_password(Some(&p.password));
    }
    Some(url.to_string())
}

/// Load the plugins and hand them to the core. Their requests go through the app's proxy and
/// user agent.
pub fn install(core: &Core, rt: &tokio::runtime::Handle) {
    let s = core.settings();
    let timeout = Duration::from_secs(s.connection.connect_timeout_secs.clamp(5, 120));
    let transport = match cdp::http::ReqwestTransport::new(proxy_url(&s).as_deref(), timeout) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!("plugins: no HTTP client ({e}); plugins are off");
            return;
        }
    };
    let r = Arc::new(Resolver::new(&plugins_dir(core), Arc::new(transport)));
    r.set_user_agent(&s.connection.user_agent);
    r.set_captcha_prompt(Arc::new(CaptchaUi));
    for (file, why) in r.load_errors() {
        tracing::warn!("plugin {file}: {why}");
    }
    tracing::info!("{} link plugins", r.plugins().len());
    if RESOLVER.set(r.clone()).is_err() {
        return;
    }
    core.set_link_resolver(Some(Arc::new(Adapter(r.clone()))));
    add_hook(Arc::new(LogHook));
    let ps = r.settings();
    if ps.enabled && ps.auto_update && !ps.update_url.trim().is_empty() {
        rt.spawn(async move {
            match update(&r).await {
                Ok(rep) if !rep.updated.is_empty() => tracing::info!("plugins updated: {}", rep.updated.join(", ")),
                Ok(rep) => {
                    for (f, why) in rep.failed {
                        tracing::warn!("plugin update {f}: {why}");
                    }
                }
                Err(e) => tracing::warn!("plugin update: {e}"),
            }
        });
    }
}

/// Fetch the plugin index and load what changed.
async fn update(r: &Resolver) -> cdp::Result<cdp::update::UpdateReport> {
    let s = r.settings();
    let dir = r.dir().ok_or_else(|| PluginError::Failed("no plugins folder".into()))?.to_path_buf();
    let rep = cdp::update::update(r.session(), s.update_url.trim(), &dir).await?;
    if !rep.updated.is_empty() {
        r.reload();
    }
    Ok(rep)
}

// ---------------------------------------------------------------- the core's link resolver

struct Adapter(Arc<Resolver>);

impl lp::LinkResolver for Adapter {
    fn classify(&self, url: &str) -> Option<lp::LinkClass> {
        self.0.classify(url).map(|k| match k {
            Kind::Decrypter => lp::LinkClass::Folder,
            Kind::Hoster => lp::LinkClass::Hoster,
        })
    }

    fn expand(&self, url: String) -> lp::BoxFuture<Result<lp::FolderLinks, String>> {
        let r = self.0.clone();
        Box::pin(async move {
            let e = r.expand(&url, CancellationToken::new()).await.map_err(|e| e.to_string())?;
            Ok(lp::FolderLinks {
                title: e.title,
                links: e
                    .links
                    .into_iter()
                    .map(|l| BatchEntry { url: l.url, file_name: l.name.unwrap_or_default(), size: l.size, ..Default::default() })
                    .collect(),
            })
        })
    }

    fn check(&self, url: String) -> lp::BoxFuture<Result<Option<lp::FileStatus>, String>> {
        let r = self.0.clone();
        Box::pin(async move {
            let st = r.check(&url).await.map_err(|e| e.to_string())?;
            Ok(st.map(|s| lp::FileStatus { file_name: s.name, size: s.size }))
        })
    }

    fn resolve(
        &self,
        url: String,
        cancel: CancellationToken,
        status: Arc<dyn Fn(String) + Send + Sync>,
    ) -> lp::BoxFuture<Result<lp::DirectLink, lp::ResolveError>> {
        let r = self.0.clone();
        Box::pin(async move {
            match r.resolve(&url, cancel, &*status).await {
                Ok(d) => Ok(lp::DirectLink {
                    url: d.url,
                    file_name: d.name,
                    size: d.size,
                    headers: d.headers,
                    cookies: d.cookies,
                    referer: d.referer,
                    user_agent: d.user_agent,
                    connections: d.connections,
                }),
                Err(PluginError::WaitRequired { secs, .. }) => Err(lp::ResolveError::Wait { secs }),
                Err(PluginError::Cancelled) => Err(lp::ResolveError::Cancelled),
                Err(e) => Err(lp::ResolveError::Failed(e.to_string())),
            }
        })
    }

    fn try_slot(&self, url: &str) -> Option<Box<dyn std::any::Any + Send>> {
        self.0.try_slot(url).map(|g| Box::new(g) as Box<dyn std::any::Any + Send>)
    }
}

// ---------------------------------------------------------------- lifecycle hooks

static HOOKS: Mutex<Vec<Arc<dyn cdp::LifecycleHook>>> = Mutex::new(Vec::new());

/// Register a hook for download events (built into the app: hooks get no file or process
/// access from the plugin system).
pub fn add_hook(h: Arc<dyn cdp::LifecycleHook>) {
    HOOKS.lock().unwrap_or_else(|e| e.into_inner()).push(h);
}

/// Tell every hook about an event.
pub fn lifecycle(event: cdp::LifecycleEvent) {
    let hooks = HOOKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for h in hooks {
        h.on_event(&event);
    }
}

/// The built-in hook: the log.
struct LogHook;

impl cdp::LifecycleHook for LogHook {
    fn on_event(&self, event: &cdp::LifecycleEvent) {
        tracing::debug!("lifecycle: {event:?}");
    }
}

// ---------------------------------------------------------------- captcha window

/// Shows the captcha image in a window for the user to type; nothing solves it for them.
struct CaptchaUi;

impl cdp::CaptchaPrompt for CaptchaUi {
    fn ask(&self, request: cdp::CaptchaRequest) -> cdp::BoxFuture<'static, Option<String>> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let shown = slint::invoke_from_event_loop(move || open_captcha(request, tx));
        Box::pin(async move {
            if shown.is_err() {
                return None;
            }
            rx.await.ok().flatten()
        })
    }
}

type Answer = Rc<RefCell<Option<tokio::sync::oneshot::Sender<Option<String>>>>>;

thread_local! {
    /// The open captcha windows, by a number of their own.
    static CAPTCHAS: RefCell<Vec<(u64, CaptchaWindow)>> = const { RefCell::new(Vec::new()) };
    static NEXT_CAPTCHA: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn decode(bytes: &[u8]) -> Option<slint::Image> {
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(img.as_raw(), w, h);
    Some(slint::Image::from_rgba8(buf))
}

fn open_captcha(request: cdp::CaptchaRequest, tx: tokio::sync::oneshot::Sender<Option<String>>) {
    let Some(picture) = decode(&request.image) else {
        app().main.set_message(i18n::t_with("{plugin} sent a captcha picture that cannot be shown", &[("plugin", request.plugin)]).into());
        let _ = tx.send(None);
        return;
    };
    let w = match CaptchaWindow::new() {
        Ok(w) => w,
        Err(e) => {
            tracing::error!("captcha window: {e}");
            let _ = tx.send(None);
            return;
        }
    };
    w.set_plugin(request.plugin.clone().into());
    w.set_page(request.page_url.clone().into());
    w.set_hint(request.hint.clone().into());
    w.set_picture(picture);
    let answer: Answer = Rc::new(RefCell::new(Some(tx)));
    let id = NEXT_CAPTCHA.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let finish = {
        let answer = answer.clone();
        let weak = w.as_weak();
        move |text: Option<String>| {
            if let Some(tx) = answer.borrow_mut().take() {
                let _ = tx.send(text);
            }
            if let Some(w) = weak.upgrade() {
                let _ = w.hide();
            }
            // Dropped on the next turn, not inside its own callback.
            crate::app::later(move || CAPTCHAS.with(|c| c.borrow_mut().retain(|(n, _)| *n != id)));
        }
    };
    let f = finish.clone();
    let weak = w.as_weak();
    w.on_ok(move || {
        let text = weak.upgrade().map(|w| w.get_answer().trim().to_string()).filter(|t| !t.is_empty());
        if text.is_some() {
            f(text);
        }
    });
    let f = finish.clone();
    w.on_cancel(move || f(None));
    let f = finish;
    w.window().on_close_requested(move || {
        f(None);
        slint::CloseRequestResponse::HideWindow
    });
    if let Err(e) = w.show() {
        tracing::error!("captcha window: {e}");
    }
    crate::app::notify(&i18n::t("A file host asks for a captcha"), &request.plugin);
    CAPTCHAS.with(|c| c.borrow_mut().push((id, w)));
}

// ---------------------------------------------------------------- settings

/// The plugin settings as the Settings page reads them (`plugins.*`).
pub fn settings_json() -> Value {
    resolver().map(|r| serde_json::to_value(r.settings()).unwrap_or_default()).unwrap_or_else(|| {
        serde_json::to_value(cdp::PluginSettings::default()).unwrap_or_default()
    })
}

/// Save one plugin setting from the Settings page (`key` without `plugins.`).
pub fn save_setting(key: &str, value: Value) {
    let Some(r) = resolver() else { return };
    let mut v = serde_json::to_value(r.settings()).unwrap_or_default();
    v[key] = value;
    let result = serde_json::from_value::<cdp::PluginSettings>(v)
        .map_err(|e| e.to_string())
        .and_then(|s| r.set_settings(s).map_err(|e| e.to_string()));
    if let Err(e) = result {
        app().main.set_message(i18n::t_with("Could not save the setting: {e}", &[("e", e)]).into());
    }
}

/// The Settings page's plugin buttons.
pub fn action(name: &str) {
    match name {
        "plugins-accounts" => open_window(),
        "plugins-folder" => {
            let dir = plugins_dir(&app().core);
            let _ = std::fs::create_dir_all(&dir);
            open_folder(&dir);
        }
        "plugins-update" => {
            let Some(r) = resolver() else { return };
            app().main.set_message(i18n::t("Looking for plugin updates…").into());
            app().rt.spawn(async move {
                let text = match update(&r).await {
                    Ok(rep) if !rep.updated.is_empty() => i18n::t_with("Plugins updated: {names}", &[("names", rep.updated.join(", "))]),
                    Ok(rep) if !rep.failed.is_empty() => {
                        let e = rep.failed.iter().map(|(f, why)| format!("{f}: {why}")).collect::<Vec<_>>().join("; ");
                        i18n::t_with("Some plugins could not be updated: {e}", &[("e", e)])
                    }
                    Ok(_) => i18n::t("The plugins are up to date"),
                    Err(e) => i18n::t_with("Could not update the plugins: {e}", &[("e", e.to_string())]),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    app().main.set_message(text.into());
                    refill();
                });
            });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- "Plugins and accounts"

struct Win {
    window: PluginsWindow,
    selected: Option<usize>,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.borrow_mut().as_mut().map(f))
}

fn kind_label(k: Kind) -> String {
    match k {
        Kind::Hoster => i18n::t("File host"),
        Kind::Decrypter => i18n::t("Folders and links"),
    }
}

fn source_label(s: Source) -> String {
    match s {
        Source::Builtin => i18n::t("built in"),
        Source::Updated => i18n::t("updated"),
        Source::User => i18n::t("your own"),
    }
}

fn account_detail(a: &Account) -> String {
    let mut parts = Vec::new();
    if !a.username.is_empty() {
        parts.push(a.username.clone());
    } else if !a.password.is_empty() {
        parts.push(i18n::t("API key"));
    }
    if !a.cookies.trim().is_empty() {
        parts.push(i18n::t("browser cookies"));
    }
    parts.join(" · ")
}

/// Fill the window from the plugins and their settings.
fn refill() {
    let Some(r) = resolver() else { return };
    let s = r.settings();
    with(|w| {
        let rows: Vec<PluginRow> = r
            .plugins()
            .into_iter()
            .map(|p| PluginRow {
                on: !s.disabled.contains(&p.id),
                name: p.name.into(),
                detail: format!("{} · {} · {} · {}", kind_label(p.kind), p.version, source_label(p.source), p.hosts.join(", ")).into(),
            })
            .collect();
        w.window.set_plugins(ModelRc::new(VecModel::from(rows)));
        let errors = r.load_errors();
        w.window.set_problems(if errors.is_empty() {
            "".into()
        } else {
            let list = errors.iter().map(|(f, why)| format!("{f}: {why}")).collect::<Vec<_>>().join("; ");
            i18n::t_with("These rule files did not load: {list}", &[("list", list)]).into()
        });
        let accounts: Vec<AccountRow> =
            s.accounts.iter().map(|a| AccountRow { host: a.host.clone().into(), detail: account_detail(a).into() }).collect();
        w.window.set_accounts(ModelRc::new(VecModel::from(accounts)));
        w.window.set_selected(w.selected.map_or(-1, |i| i as i32));
    });
}

fn show_account(w: &mut Win, a: Option<&Account>) {
    let a = a.cloned().unwrap_or_default();
    w.window.set_host(a.host.into());
    w.window.set_username(a.username.into());
    w.window.set_password(a.password.into());
    w.window.set_cookies(a.cookies.into());
    w.window.set_selected(w.selected.map_or(-1, |i| i as i32));
}

fn say(text: String) {
    with(|w| w.window.set_info(text.into()));
}

/// Save the account in the editor; returns its host.
fn save_account() -> Option<String> {
    let r = resolver()?;
    let mut s = r.settings();
    let (account, selected) = with(|w| {
        (
            Account {
                host: cdp::settings::normalize_host(&w.window.get_host()),
                username: w.window.get_username().trim().to_string(),
                password: w.window.get_password().to_string(),
                cookies: w.window.get_cookies().to_string(),
            },
            w.selected,
        )
    })?;
    if account.host.is_empty() {
        return None;
    }
    let at = selected.filter(|&i| i < s.accounts.len()).or_else(|| s.accounts.iter().position(|a| a.host == account.host));
    let index = match at {
        Some(i) => {
            s.accounts[i] = account.clone();
            i
        }
        None => {
            s.accounts.push(account.clone());
            s.accounts.len() - 1
        }
    };
    if let Err(e) = r.set_settings(s) {
        say(i18n::t_with("Could not save the setting: {e}", &[("e", e.to_string())]));
        return None;
    }
    with(|w| {
        w.selected = Some(index);
        w.window.set_host(account.host.clone().into());
    });
    refill();
    Some(account.host)
}

pub fn open_window() {
    if WIN.with(|w| w.borrow().is_some()) {
        with(|w| {
            let _ = w.window.show();
        });
        return;
    }
    let window = match PluginsWindow::new() {
        Ok(w) => w,
        Err(e) => return tracing::error!("plugins window: {e}"),
    };
    window.on_toggle(|i, on| {
        let Some(r) = resolver() else { return };
        let Some(info) = r.plugins().into_iter().nth(i as usize) else { return };
        let mut s = r.settings();
        s.disabled.retain(|d| *d != info.id);
        if !on {
            s.disabled.push(info.id);
        }
        if let Err(e) = r.set_settings(s) {
            say(i18n::t_with("Could not save the setting: {e}", &[("e", e.to_string())]));
        }
        refill();
    });
    window.on_pick(|i| {
        let Some(r) = resolver() else { return };
        let s = r.settings();
        with(|w| {
            w.selected = Some(i as usize);
            show_account(w, s.accounts.get(i as usize));
            w.window.set_info("".into());
        });
    });
    window.on_add(|| {
        with(|w| {
            w.selected = None;
            show_account(w, None);
            w.window.set_info("".into());
        });
    });
    window.on_save(|| {
        if let Some(host) = save_account() {
            say(i18n::t_with("Saved the account for {host}", &[("host", host)]));
        }
    });
    window.on_remove(|| {
        let Some(r) = resolver() else { return };
        let Some(i) = with(|w| w.selected).flatten() else { return };
        let mut s = r.settings();
        if i < s.accounts.len() {
            s.accounts.remove(i);
        }
        if let Err(e) = r.set_settings(s) {
            say(i18n::t_with("Could not save the setting: {e}", &[("e", e.to_string())]));
        }
        with(|w| {
            w.selected = None;
            show_account(w, None);
        });
        refill();
    });
    window.on_import_cookies(|| {
        app().rt.spawn(async {
            let Some(file) = rfd::AsyncFileDialog::new().add_filter("cookies.txt", &["txt"]).pick_file().await else { return };
            let text = std::fs::read_to_string(file.path());
            let _ = slint::invoke_from_event_loop(move || match text {
                Ok(t) => with(|w| {
                    // A cookies.txt export names its domains: take the first one when no host was typed.
                    if w.window.get_host().trim().is_empty()
                        && let Some(d) = t.lines().find(|l| !l.starts_with('#') && l.split('\t').count() >= 7).and_then(|l| l.split('\t').next())
                    {
                        w.window.set_host(d.trim_start_matches('.').into());
                    }
                    w.window.set_cookies(t.into());
                    w.window.set_info(i18n::t("Cookies read; Save keeps them for this host").into());
                })
                .unwrap_or(()),
                Err(e) => say(i18n::t_with("Could not read the file: {e}", &[("e", e.to_string())])),
            });
        });
    });
    window.on_sign_in(|| {
        let Some(r) = resolver() else { return };
        let Some(host) = save_account() else { return };
        with(|w| {
            w.window.set_busy(true);
            w.window.set_info(i18n::t_with("Signing in to {host}…", &[("host", host.clone())]).into());
        });
        app().rt.spawn(async move {
            let text = match r.test_login(&host).await {
                Ok(name) => i18n::t_with("Signed in to {host} ({plugin})", &[("host", host), ("plugin", name)]),
                Err(e) => i18n::t_with("Could not sign in: {e}", &[("e", e.to_string())]),
            };
            let _ = slint::invoke_from_event_loop(move || {
                with(|w| {
                    w.window.set_busy(false);
                    w.window.set_info(text.into());
                });
            });
        });
    });
    window.on_close(|| {
        crate::app::later(|| {
            WIN.with(|w| {
                if let Some(w) = w.borrow_mut().take() {
                    let _ = w.window.hide();
                }
            });
        });
    });
    window.window().on_close_requested(|| {
        crate::app::later(|| WIN.with(|w| drop(w.borrow_mut().take())));
        slint::CloseRequestResponse::HideWindow
    });
    if let Err(e) = window.show() {
        tracing::error!("plugins window: {e}");
    }
    WIN.with(|w| *w.borrow_mut() = Some(Win { window, selected: None }));
    refill();
}

/// The language changed: the window's own words come from Rust.
pub fn retranslate() {
    refill();
}
