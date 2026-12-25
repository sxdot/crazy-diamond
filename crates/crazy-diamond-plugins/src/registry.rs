//! Which plugins exist and which one takes a link.
//!
//! Three places, by `plugin.id`:
//! 1. the user's own rule files in the plugins folder (`<data>/plugins/*.toml`): always win, so
//!    a user can fix or replace any plugin at once;
//! 2. updates fetched from the update address (`<data>/plugins/updates/*.toml`);
//! 3. the rules built into the app (`plugins/*.toml` in the repository).
//!
//! Between 2 and 3 the higher version wins, so an old update never shadows a newer app.

use std::path::Path;
use std::sync::Arc;

use crate::rule::{RulePlugin, version_cmp, version_parts};
use crate::settings::PluginSettings;
use crate::{Kind, Plugin};

/// The rule files built into the app.
pub const BUILTIN: &[(&str, &str)] = &[
    ("shortlinks.toml", include_str!("../../../plugins/shortlinks.toml")),
    ("github-release.toml", include_str!("../../../plugins/github-release.toml")),
    ("pixeldrain.toml", include_str!("../../../plugins/pixeldrain.toml")),
    ("pixeldrain-list.toml", include_str!("../../../plugins/pixeldrain-list.toml")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Builtin,
    Updated,
    User,
}

/// What the settings show about a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: Kind,
    pub source: Source,
    pub hosts: Vec<String>,
}

#[derive(Default)]
pub struct Registry {
    plugins: Vec<(Arc<dyn Plugin>, Source)>,
    /// Rule files that did not load: file name and why.
    pub errors: Vec<(String, String)>,
}

impl Registry {
    /// Only the built-in rules (tests; or no data folder).
    pub fn builtin() -> Self {
        let mut r = Registry::default();
        for (name, text) in BUILTIN {
            r.add_text(name, text, Source::Builtin);
        }
        r
    }

    /// The built-in rules, the updates in `dir/updates` and the user's rules in `dir`.
    pub fn load(dir: &Path) -> Self {
        let mut r = Self::builtin();
        for (sub, source) in [(dir.join("updates"), Source::Updated), (dir.to_path_buf(), Source::User)] {
            let Ok(entries) = std::fs::read_dir(&sub) else { continue };
            let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect();
            files.sort();
            for path in files {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match std::fs::read_to_string(&path) {
                    Ok(text) => r.add_text(&name, &text, source),
                    Err(e) => r.errors.push((name, e.to_string())),
                }
            }
        }
        r
    }

    fn add_text(&mut self, name: &str, text: &str, source: Source) {
        match RulePlugin::from_toml(text) {
            Ok(p) => self.add(Arc::new(p), source),
            Err(e) => {
                tracing::warn!("plugin {name} did not load: {e}");
                self.errors.push((name.to_string(), e));
            }
        }
    }

    /// Add a plugin, replacing one with the same id when the precedence above says so.
    pub fn add(&mut self, p: Arc<dyn Plugin>, source: Source) {
        if let Some(i) = self.plugins.iter().position(|(o, _)| o.id() == p.id()) {
            let (old, old_source) = &self.plugins[i];
            let replace = match (source, *old_source) {
                (Source::User, _) => true,
                (_, Source::User) => false,
                _ => version_cmp(&version_parts(&p.version()), &version_parts(&old.version())).is_gt(),
            };
            if replace {
                self.plugins[i] = (p, source);
            }
        } else {
            self.plugins.push((p, source));
        }
    }

    /// The plugin that takes `url`, among those switched on. The user's own rules are asked
    /// first.
    pub fn find(&self, url: &str, settings: &PluginSettings) -> Option<Arc<dyn Plugin>> {
        let on = |p: &&(Arc<dyn Plugin>, Source)| settings.is_on(p.0.id()) && p.0.matches(url);
        self.plugins
            .iter()
            .filter(|p| p.1 == Source::User)
            .find(on)
            .or_else(|| self.plugins.iter().filter(|p| p.1 != Source::User).find(on))
            .map(|p| p.0.clone())
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Plugin>> {
        self.plugins.iter().find(|p| p.0.id() == id).map(|p| p.0.clone())
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        let mut out: Vec<PluginInfo> = self
            .plugins
            .iter()
            .map(|(p, s)| PluginInfo { id: p.id().into(), name: p.name().into(), version: p.version(), kind: p.kind(), source: *s, hosts: p.hosts() })
            .collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_rule_loads() {
        let r = Registry::builtin();
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.list().len(), BUILTIN.len());
    }

    #[test]
    fn user_rules_win_and_newer_updates_replace_builtins() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("updates")).unwrap();
        let rule = |version: &str, name: &str| {
            format!(
                "[plugin]\nid = \"pixeldrain\"\nname = \"{name}\"\nversion = \"{version}\"\ntype = \"hoster\"\n\
                 url_pattern = '^https://pixeldrain\\.com/u/(?P<id>\\w+)'\n\
                 [resolve]\nsteps = []\n[resolve.output]\ndirect_url = \"https://pixeldrain.com/api/file/{{{{id}}}}\"\n"
            )
        };
        std::fs::write(dir.path().join("updates/pixeldrain.toml"), rule("999.0", "Updated")).unwrap();
        let r = Registry::load(dir.path());
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(r.get("pixeldrain").unwrap().name(), "Updated");
        // An old update loses to the built-in one.
        std::fs::write(dir.path().join("updates/pixeldrain.toml"), rule("0.1", "Old")).unwrap();
        assert_ne!(Registry::load(dir.path()).get("pixeldrain").unwrap().name(), "Old");
        // The user's own file wins whatever its version.
        std::fs::write(dir.path().join("pixeldrain.toml"), rule("0.0.1", "Mine")).unwrap();
        let r = Registry::load(dir.path());
        assert_eq!(r.get("pixeldrain").unwrap().name(), "Mine");
        let info = r.list().into_iter().find(|i| i.id == "pixeldrain").unwrap();
        assert_eq!(info.source, Source::User);
        // A broken file is reported, not fatal.
        std::fs::write(dir.path().join("broken.toml"), "[plugin]\nid = 1").unwrap();
        assert_eq!(Registry::load(dir.path()).errors.len(), 1);
    }

    #[test]
    fn finds_by_address_and_skips_disabled() {
        let r = Registry::builtin();
        let mut s = PluginSettings::default();
        assert_eq!(r.find("https://pixeldrain.com/u/abc123", &s).unwrap().id(), "pixeldrain");
        assert_eq!(r.find("https://pixeldrain.com/l/abc123", &s).unwrap().id(), "pixeldrain-list");
        assert_eq!(r.find("https://github.com/BurntSushi/ripgrep/releases/tag/14.1.1", &s).unwrap().id(), "github-release");
        assert!(r.find("https://example.com/file.zip", &s).is_none());
        s.disabled.push("pixeldrain".into());
        assert!(r.find("https://pixeldrain.com/u/abc123", &s).is_none());
        s.disabled.clear();
        s.enabled = false;
        assert!(r.find("https://pixeldrain.com/u/abc123", &s).is_none());
    }
}
