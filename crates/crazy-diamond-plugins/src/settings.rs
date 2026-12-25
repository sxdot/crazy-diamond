//! The plugins' settings, kept apart from Prism's (`plugins/settings.json` in the data
//! folder), so Prism's settings file and its upgrades stay untouched.
//!
//! Account passwords and cookies are stored as typed, like the proxy password in Prism's own
//! settings; the data folder is private to the user (Prism restricts its permissions).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where the plugins Crazy Diamond ships are updated from: an index in this repository.
pub const DEFAULT_UPDATE_URL: &str = "https://raw.githubusercontent.com/sxdot/crazy-diamond/main/plugins/index.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginSettings {
    /// Plugins on at all; off, links go to the engine as typed.
    pub enabled: bool,
    /// Look for plugin updates when the app starts.
    pub auto_update: bool,
    pub update_url: String,
    /// Plugin ids the user turned off.
    pub disabled: Vec<String>,
    /// The user's own accounts and cookies, by host.
    pub accounts: Vec<Account>,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self { enabled: true, auto_update: true, update_url: DEFAULT_UPDATE_URL.into(), disabled: Vec::new(), accounts: Vec::new() }
    }
}

/// An account (or a browser session) on one host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Account {
    /// `example.com`; also covers its subdomains.
    pub host: String,
    pub username: String,
    /// The password, or the API key of hosts that take one.
    pub password: String,
    /// Cookies copied from the browser: a `Cookie` header value or a `cookies.txt` export.
    pub cookies: String,
}

impl Account {
    /// Whether this account belongs to `host` (the host itself or a subdomain of it).
    pub fn covers(&self, host: &str) -> bool {
        let mine = normalize_host(&self.host);
        let host = normalize_host(host);
        !mine.is_empty() && (host == mine || host.ends_with(&format!(".{mine}")))
    }
}

/// `https://www.Example.com/` → `www.example.com`.
pub fn normalize_host(h: &str) -> String {
    let h = h.trim();
    let h = h.split_once("://").map_or(h, |(_, r)| r);
    h.split(['/', '?', '#']).next().unwrap_or_default().trim_start_matches('.').to_ascii_lowercase()
}

impl PluginSettings {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("settings.json")
    }

    /// The saved settings, or the defaults when there are none (or they don't parse).
    pub fn load(dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).unwrap_or_default())?;
        std::fs::rename(tmp, Self::path(dir))
    }

    /// The account for a host: the most specific one that covers it.
    pub fn account_for(&self, host: &str) -> Option<&Account> {
        self.accounts.iter().filter(|a| a.covers(host)).max_by_key(|a| normalize_host(&a.host).len())
    }

    pub fn is_on(&self, id: &str) -> bool {
        self.enabled && !self.disabled.iter().any(|d| d == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_cover_subdomains_and_the_most_specific_wins() {
        let s = PluginSettings {
            accounts: vec![
                Account { host: "example.com".into(), username: "a".into(), ..Default::default() },
                Account { host: "https://dl.example.com/".into(), username: "b".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        assert_eq!(s.account_for("www.example.com").unwrap().username, "a");
        assert_eq!(s.account_for("dl.example.com").unwrap().username, "b");
        assert!(s.account_for("badexample.com").is_none());
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = PluginSettings::load(dir.path());
        assert_eq!(s, PluginSettings::default());
        s.disabled.push("x".into());
        s.save(dir.path()).unwrap();
        assert_eq!(PluginSettings::load(dir.path()), s);
        assert!(!s.is_on("x"));
        assert!(s.is_on("y"));
    }
}
