//! The built-in plugins and the rule engine against recorded answers (`tests/fixtures`); nothing
//! here reaches the network.

use std::sync::Arc;

use crazy_diamond_plugins::http::{Method, Recorded};
use crazy_diamond_plugins::registry::Source;
use crazy_diamond_plugins::rule::RulePlugin;
use crazy_diamond_plugins::{
    Account, BoxFuture, CaptchaPrompt, CaptchaRequest, Kind, PluginError, PluginSettings, Registry, Resolver,
};
use parking_lot::Mutex;
use tokio_util::sync::CancellationToken;

const GH: &str = include_str!("fixtures/github-release-ripgrep-14.1.1.json");
const PD_INFO: &str = include_str!("fixtures/pixeldrain-file-info.json");
const PD_LIST: &str = include_str!("fixtures/pixeldrain-list.json");
const PD_404: &str = include_str!("fixtures/pixeldrain-not-found.json");

fn resolver(t: Recorded) -> (Resolver, Arc<Recorded>) {
    resolver_with(t, Registry::builtin(), PluginSettings::default())
}

fn resolver_with(t: Recorded, registry: Registry, settings: PluginSettings) -> (Resolver, Arc<Recorded>) {
    let t = Arc::new(t);
    (Resolver::in_memory(t.clone(), registry, settings), t)
}

fn header<'a>(req: &'a crazy_diamond_plugins::http::Request, name: &str) -> Option<&'a str> {
    req.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn quiet() -> impl Fn(String) + Send + Sync {
    |_| {}
}

#[tokio::test]
async fn github_release_lists_its_assets() {
    let (r, t) = resolver(Recorded::new().on(
        Method::Get,
        "https://api.github.com/repos/BurntSushi/ripgrep/releases/tags/14.1.1",
        200,
        &[("Content-Type", "application/json")],
        GH,
    ));
    let url = "https://github.com/BurntSushi/ripgrep/releases/tag/14.1.1";
    assert_eq!(r.classify(url), Some(Kind::Decrypter));
    let e = r.expand(url, CancellationToken::new()).await.unwrap();
    assert_eq!(e.title.as_deref(), Some("ripgrep 14.1.1"));
    assert_eq!(e.links.len(), 3);
    assert_eq!(
        e.links[0].url,
        "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-aarch64-apple-darwin.tar.gz"
    );
    assert_eq!(e.links[0].name.as_deref(), Some("ripgrep-14.1.1-aarch64-apple-darwin.tar.gz"));
    assert_eq!(e.links[0].size, Some(1787248));
    assert_eq!(e.links[2].size, Some(2047405));
    let sent = t.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(header(&sent[0], "accept"), Some("application/vnd.github+json"));
    // No account: no credentials.
    assert_eq!(header(&sent[0], "authorization"), None);
}

#[tokio::test]
async fn github_latest_release_with_a_token_account() {
    let settings = PluginSettings {
        accounts: vec![Account { host: "github.com".into(), username: "me".into(), password: "tok".into(), ..Default::default() }],
        ..Default::default()
    };
    let (r, t) = resolver_with(
        Recorded::new().on(Method::Get, "https://api.github.com/repos/BurntSushi/ripgrep/releases/latest", 200, &[], GH),
        Registry::builtin(),
        settings,
    );
    let e = r.expand("https://github.com/BurntSushi/ripgrep/releases/latest", CancellationToken::new()).await.unwrap();
    assert_eq!(e.links.len(), 3);
    // "me:tok" in Basic credentials.
    assert_eq!(header(&t.sent()[0], "authorization"), Some("Basic bWU6dG9r"));
}

#[tokio::test]
async fn github_rate_limit_is_reported_in_words() {
    let (r, _) = resolver(Recorded::new().on(
        Method::Get,
        "https://api.github.com/repos/a/b/releases/tags/v1",
        403,
        &[],
        r#"{"message":"API rate limit exceeded for 203.0.113.9.","documentation_url":"https://docs.github.com/rest"}"#,
    ));
    let err = r.expand("https://github.com/a/b/releases/tag/v1", CancellationToken::new()).await.unwrap_err();
    assert_eq!(err, PluginError::Failed("GitHub releases: the site says “API rate limit exceeded”".into()));
}

#[tokio::test]
async fn short_link_gives_its_target_without_following_it() {
    let (r, t) = resolver(Recorded::new().on(
        Method::Get,
        "https://tinyurl.com/2p8a7c6k",
        308,
        &[("content-type", "text/html; charset=utf-8"), ("location", "https://x52xt.app.link/ULAy4d9Tfqb")],
        "",
    ));
    let e = r.expand("https://tinyurl.com/2p8a7c6k", CancellationToken::new()).await.unwrap();
    assert_eq!(e.links.len(), 1);
    assert_eq!(e.links[0].url, "https://x52xt.app.link/ULAy4d9Tfqb");
    assert_eq!(t.sent().len(), 1, "the target itself is not fetched");
}

#[tokio::test]
async fn short_link_to_a_pixeldrain_list_is_followed_into_the_list() {
    let (r, _) = resolver(
        Recorded::new()
            .on(Method::Get, "https://is.gd/trip", 301, &[("Location", "https://pixeldrain.com/l/Lst9876")], "")
            .on(Method::Get, "https://pixeldrain.com/api/list/Lst9876", 200, &[], PD_LIST),
    );
    let e = r.expand("https://is.gd/trip", CancellationToken::new()).await.unwrap();
    let urls: Vec<&str> = e.links.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(urls, ["https://pixeldrain.com/u/AbCd1234", "https://pixeldrain.com/u/EfGh5678"]);
    // The folder's files go on to the Pixeldrain hoster when they download.
    assert_eq!(r.classify(urls[0]), Some(Kind::Hoster));
}

#[tokio::test]
async fn pixeldrain_list_names_and_sizes() {
    let (r, _) = resolver(Recorded::new().on(Method::Get, "https://pixeldrain.com/api/list/Lst9876", 200, &[], PD_LIST));
    let e = r.expand("https://pixeldrain.com/l/Lst9876", CancellationToken::new()).await.unwrap();
    assert_eq!(e.title.as_deref(), Some("Trip 2026"));
    assert_eq!(e.links[1].name.as_deref(), Some("notes.txt"));
    assert_eq!(e.links[1].size, Some(2048));
}

#[tokio::test]
async fn pixeldrain_list_that_is_gone() {
    let (r, _) = resolver(Recorded::new().on(Method::Get, "https://pixeldrain.com/api/list/nope", 404, &[], PD_404));
    let err = r.expand("https://pixeldrain.com/l/nope", CancellationToken::new()).await.unwrap_err();
    assert!(matches!(err, PluginError::Offline(_)), "{err:?}");
}

#[tokio::test]
async fn pixeldrain_check_and_resolve() {
    let (r, t) = resolver(
        Recorded::new()
            .on(Method::Get, "https://pixeldrain.com/api/file/AbCd1234/info", 200, &[], PD_INFO)
            .on(Method::Get, "https://pixeldrain.com/api/file/AbCd1234/info", 200, &[], PD_INFO)
            .on(Method::Get, "https://pixeldrain.com/api/file/gone/info", 404, &[], PD_404),
    );
    let st = r.check("https://pixeldrain.com/u/AbCd1234").await.unwrap().unwrap();
    assert_eq!(st.name.as_deref(), Some("holiday photos.zip"));
    assert_eq!(st.size, Some(104857600));
    let d = r.resolve("https://pixeldrain.com/u/AbCd1234", CancellationToken::new(), &quiet()).await.unwrap();
    assert_eq!(d.url, "https://pixeldrain.com/api/file/AbCd1234?download");
    assert_eq!(d.name.as_deref(), Some("holiday photos.zip"));
    assert_eq!(d.size, Some(104857600));
    assert_eq!(d.resumable, Some(true));
    assert!(d.headers.is_empty(), "no account, no credentials: {:?}", d.headers);
    assert_eq!(t.sent().len(), 2);
    let err = r.check("https://pixeldrain.com/u/gone").await.unwrap_err();
    assert!(matches!(err, PluginError::Offline(_)), "{err:?}");
}

#[tokio::test]
async fn pixeldrain_api_key_goes_with_the_download() {
    let settings = PluginSettings {
        accounts: vec![Account { host: "pixeldrain.com".into(), password: "key".into(), ..Default::default() }],
        ..Default::default()
    };
    let (r, t) = resolver_with(
        Recorded::new().on(Method::Get, "https://pixeldrain.com/api/file/AbCd1234/info", 200, &[], PD_INFO),
        Registry::builtin(),
        settings,
    );
    let d = r.resolve("https://pixeldrain.com/u/AbCd1234", CancellationToken::new(), &quiet()).await.unwrap();
    // ":key" in Basic credentials, for the API request and the download alike.
    assert_eq!(header(&t.sent()[0], "authorization"), Some("Basic OmtleQ=="));
    assert_eq!(d.headers, vec![("Authorization".to_string(), "Basic OmtleQ==".to_string())]);
}

#[test]
fn per_host_download_limit() {
    let (r, _) = resolver(Recorded::new());
    let url = "https://pixeldrain.com/u/AbCd1234";
    let slots: Vec<_> = (0..3).map(|_| r.try_slot(url).expect("free slot")).collect();
    assert!(r.try_slot(url).is_none(), "Pixeldrain allows three at once");
    // Other hosts are not held up.
    assert!(r.try_slot("https://example.com/a.zip").is_some());
    drop(slots);
    assert!(r.try_slot(url).is_some());
}

/// A made-up file host that does what real ones do: a session cookie, a form with hidden
/// fields, a captcha image, a timer the server enforces, and a redirect to the file.
const FORM_HOST: &str = r#"
[plugin]
id = "formhost"
name = "Form host"
version = "1.0.0"
type = "hoster"
domains = ["files.test"]
url_pattern = '^https://files\.test/f/(?P<id>\w+)$'

[limits]
max_connections = 1

[[resolve.steps]]
url = "{{original_url}}"
offline_if_body_contains = ["File not found"]
login_if_contains = ["Premium members only"]
cooldown = { regex = 'wait (\d+) minutes', unit = "minutes" }
extract = [
  { var = "img", css = "img#captcha", attr = "src" },
  { var = "wait", regex = 'data-wait="(\d+)"', default = "0" },
]

[[resolve.steps]]
captcha = { image = "{{img}}", var = "code", hint = "Type the letters" }

[[resolve.steps]]
sleep_var = "wait"

[[resolve.steps]]
form = "form#dl"
body_form = { captcha = "{{code}}" }
follow_redirects = false
ok_status = [302]
extract = [{ var = "direct", header = "location" }]

[resolve.output]
direct_url = "{{direct}}"
headers = { Referer = "{{original_url}}", "X-Requested-With" = "CrazyDiamond" }
"#;

const FORM_PAGE: &str = r#"<html><body>
<form id="dl" method="post" action="/f/abc/go">
  <input type="hidden" name="op" value="download2">
  <input type="hidden" name="token" value="t0k3n">
  <img id="captcha" src="/captcha/abc.png">
  <input type="text" name="captcha" value="">
  <input type="submit" value="Download">
</form>
<span data-wait="1"></span>
<script>var jsOnlyTimer = 60;</script>
</body></html>"#;

struct TypedCaptcha {
    seen: Mutex<Vec<CaptchaRequest>>,
}

impl CaptchaPrompt for TypedCaptcha {
    fn ask(&self, request: CaptchaRequest) -> BoxFuture<'static, Option<String>> {
        self.seen.lock().push(request);
        Box::pin(async { Some("x7k2".to_string()) })
    }
}

fn form_registry(extra: &str) -> Registry {
    let mut reg = Registry::default();
    let text = FORM_HOST.replace("[limits]", &format!("{extra}\n[limits]"));
    reg.add(Arc::new(RulePlugin::from_toml(&text).unwrap()), Source::User);
    reg
}

#[tokio::test]
async fn form_host_with_cookie_captcha_wait_and_redirect() {
    let png = b"\x89PNG\r\n\x1a\nfake".to_vec();
    let (r, t) = resolver_with(
        Recorded::new()
            .on(Method::Get, "https://files.test/f/abc", 200, &[("Set-Cookie", "sess=s1; Domain=files.test; Path=/")], FORM_PAGE)
            .on(Method::Get, "https://files.test/captcha/abc.png", 200, &[("Content-Type", "image/png")], png.clone())
            .on(Method::Post, "https://files.test/f/abc/go", 302, &[("Location", "https://dl.files.test/abc/report.pdf?t=9")], ""),
        form_registry(""),
        PluginSettings::default(),
    );
    let captcha = Arc::new(TypedCaptcha { seen: Mutex::new(Vec::new()) });
    r.set_captcha_prompt(captcha.clone());
    let statuses = Mutex::new(Vec::new());
    let started = std::time::Instant::now();
    let d = r
        .resolve("https://files.test/f/abc", CancellationToken::new(), &|s: String| statuses.lock().push(s))
        .await
        .unwrap();
    // The server's one-second timer was waited out; the 60 s JavaScript one was not.
    assert!(started.elapsed() >= std::time::Duration::from_millis(900));
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert!(statuses.lock().iter().any(|s| s == "Waiting 1 s for files.test"));
    assert_eq!(d.url, "https://dl.files.test/abc/report.pdf?t=9");
    assert_eq!(d.cookies.as_deref(), Some("sess=s1"), "the session goes with the download");
    assert_eq!(d.referer.as_deref(), Some("https://files.test/f/abc"));
    assert_eq!(d.headers, vec![("X-Requested-With".to_string(), "CrazyDiamond".to_string())]);
    assert_eq!(d.connections, Some(1));
    // The user saw the image the session fetched.
    let seen = captcha.seen.lock();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].image, png);
    assert_eq!(seen[0].hint, "Type the letters");
    // The form went with its hidden fields, the typed answer and the cookie.
    let sent = t.sent();
    let post = sent.iter().find(|q| q.method == Method::Post).unwrap();
    assert_eq!(String::from_utf8(post.body.clone().unwrap()).unwrap(), "op=download2&token=t0k3n&captcha=x7k2");
    assert_eq!(header(post, "cookie"), Some("sess=s1"));
    assert_eq!(header(post, "content-type"), Some("application/x-www-form-urlencoded"));
    assert_eq!(header(&sent[1], "cookie"), Some("sess=s1"), "the captcha image belongs to the session");
}

#[tokio::test]
async fn closing_the_captcha_cancels() {
    let (r, _) = resolver_with(
        Recorded::new()
            .on(Method::Get, "https://files.test/f/abc", 200, &[], FORM_PAGE)
            .on(Method::Get, "https://files.test/captcha/abc.png", 200, &[], "img"),
        form_registry(""),
        PluginSettings::default(),
    );
    // The default prompt has no one to ask.
    let err = r.resolve("https://files.test/f/abc", CancellationToken::new(), &quiet()).await.unwrap_err();
    assert_eq!(err, PluginError::Cancelled);
}

#[tokio::test]
async fn host_cooldown_holds_the_host() {
    let (r, _) = resolver_with(
        Recorded::new().on(Method::Get, "https://files.test/f/abc", 200, &[], "<p>Please wait 5 minutes before your next download</p>"),
        form_registry(""),
        PluginSettings::default(),
    );
    let err = r.resolve("https://files.test/f/abc", CancellationToken::new(), &quiet()).await.unwrap_err();
    assert_eq!(err, PluginError::WaitRequired { host: "files.test".into(), secs: 300 });
    assert!(r.try_slot("https://files.test/f/other").is_none());
    let left = r.held_for("https://files.test/f/other").unwrap();
    assert!(left.as_secs() > 290);
    assert!(r.try_slot("https://pixeldrain.com/u/x").is_some(), "other hosts go on");
}

#[tokio::test]
async fn offline_and_account_only_files() {
    let (r, _) = resolver_with(
        Recorded::new()
            .on(Method::Get, "https://files.test/f/gone", 200, &[], "<h1>File not found</h1>")
            .on(Method::Get, "https://files.test/f/prem", 200, &[], "<h1>Premium members only</h1>"),
        form_registry(""),
        PluginSettings::default(),
    );
    assert!(matches!(r.resolve("https://files.test/f/gone", CancellationToken::new(), &quiet()).await, Err(PluginError::Offline(_))));
    assert!(matches!(r.resolve("https://files.test/f/prem", CancellationToken::new(), &quiet()).await, Err(PluginError::Login(_))));
}

const LOGIN: &str = r#"
[login]
success_if_contains = ["Signed in as"]
[[login.steps]]
url = "https://files.test/login"
[[login.steps]]
form = "form#login"
body_form = { user = "{{username}}", pass = "{{password}}" }
"#;

const LOGIN_PAGE: &str = r#"<form id="login" method="post" action="/login"><input type="hidden" name="csrf" value="c1"><input name="user"><input name="pass" type="password"></form>"#;

#[tokio::test]
async fn signs_in_once_per_session() {
    let settings = PluginSettings {
        accounts: vec![Account { host: "files.test".into(), username: "me".into(), password: "pw".into(), ..Default::default() }],
        ..Default::default()
    };
    let rule = form_registry(LOGIN);
    let page = |rec: Recorded| {
        rec.on(Method::Get, "https://files.test/f/abc", 200, &[], "wait 1 minutes")
    };
    let (r, t) = resolver_with(
        page(page(
            Recorded::new()
                .on(Method::Get, "https://files.test/login", 200, &[], LOGIN_PAGE)
                .on(Method::Post, "https://files.test/login", 200, &[("Set-Cookie", "auth=ok; Path=/")], "Signed in as me"),
        )),
        rule,
        settings,
    );
    // Both runs end in the made-up cooldown; what matters is the login before them.
    for _ in 0..2 {
        let _ = r.resolve("https://files.test/f/abc", CancellationToken::new(), &quiet()).await;
    }
    let sent = t.sent();
    let logins: Vec<_> = sent.iter().filter(|q| q.url.path() == "/login").collect();
    assert_eq!(logins.len(), 2, "one login page and one login form, once");
    assert_eq!(String::from_utf8(logins[1].body.clone().unwrap()).unwrap(), "csrf=c1&user=me&pass=pw");
    let pages: Vec<_> = sent.iter().filter(|q| q.url.path() == "/f/abc").collect();
    assert!(pages.iter().all(|q| header(q, "cookie") == Some("auth=ok")));
}

#[tokio::test]
async fn refused_login_is_a_login_error() {
    let settings = PluginSettings {
        accounts: vec![Account { host: "files.test".into(), username: "me".into(), password: "bad".into(), ..Default::default() }],
        ..Default::default()
    };
    let (r, _) = resolver_with(
        Recorded::new()
            .on(Method::Get, "https://files.test/login", 200, &[], LOGIN_PAGE)
            .on(Method::Post, "https://files.test/login", 200, &[], "Wrong password"),
        form_registry(LOGIN),
        settings,
    );
    let err = r.resolve("https://files.test/f/abc", CancellationToken::new(), &quiet()).await.unwrap_err();
    assert!(matches!(err, PluginError::Login(_)), "{err:?}");
}

#[tokio::test]
async fn imported_browser_cookies_are_used() {
    let settings = PluginSettings {
        accounts: vec![Account { host: "files.test".into(), cookies: "files.test\tFALSE\t/\tTRUE\t0\tsid\tfrom-browser".into(), ..Default::default() }],
        ..Default::default()
    };
    let (r, t) = resolver_with(
        Recorded::new().on(Method::Get, "https://files.test/f/abc", 200, &[], "File not found"),
        form_registry(""),
        settings,
    );
    let _ = r.resolve("https://files.test/f/abc", CancellationToken::new(), &quiet()).await;
    assert_eq!(header(&t.sent()[0], "cookie"), Some("sid=from-browser"));
}

#[test]
fn bad_rules_are_refused_with_a_reason() {
    let base = FORM_HOST;
    let cases = [
        (base.replace("url_pattern = '^https://files", "url_pattern = '(^https://files"), "url_pattern"),
        (base.replace("{{direct}}", "{{direct | rot13}}"), "unknown filter"),
        (base.replace(r#"header = "location""#, r#"header = "location", json = "$.x""#), "exactly one"),
        (base.replace("type = \"hoster\"", "type = \"crawler\""), "crawler needs"),
        (base.replace("id = \"formhost\"", "id = \"../x\""), "plugin id"),
        (base.replace("[[resolve.steps]]\nsleep_var", "[[resolve.steps]]\nrun = \"rm -rf /\"\nsleep_var"), "unknown field"),
    ];
    for (text, want) in cases {
        let err = RulePlugin::from_toml(&text).unwrap_err();
        assert!(err.contains(want), "{want}: {err}");
    }
}
