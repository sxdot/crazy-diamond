//! Plugin updates without an app release: an index of rule files at the update address.
//!
//! ```json
//! { "plugins": [ { "file": "pixeldrain.toml", "sha256": "…" } ] }
//! ```
//!
//! `file` is relative to the index. Each file is fetched through the plugins' own session (so the
//! app's proxy applies), checked against its SHA-256, loaded as a rule (a file that does not load
//! is refused) and saved as `updates/<plugin id>.toml`; the id comes from the rule, so a file name
//! in the index can never write outside that folder. The app writes the files; rules never do.

use std::path::Path;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::rule::RulePlugin;
use crate::session::Session;
use crate::{Plugin, PluginError, Result};

#[derive(Debug, Clone, Deserialize)]
pub struct Index {
    pub plugins: Vec<IndexEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IndexEntry {
    pub file: String,
    pub sha256: String,
}

/// What an update did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateReport {
    /// Plugin ids whose file changed.
    pub updated: Vec<String>,
    /// Files that were refused, and why.
    pub failed: Vec<(String, String)>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

/// Fetch the index at `index_url` and save every new or changed rule into `dir/updates`.
pub async fn update(session: &Session, index_url: &str, dir: &Path) -> Result<UpdateReport> {
    let resp = session.get(index_url).await?;
    if resp.status >= 400 {
        return Err(PluginError::Failed(format!("the plugin index answered HTTP {}", resp.status)));
    }
    let index: Index =
        serde_json::from_slice(&resp.body).map_err(|e| PluginError::Failed(format!("the plugin index is not valid: {e}")))?;
    let base = url::Url::parse(&resp.url).map_err(|e| PluginError::Failed(e.to_string()))?;
    let updates = dir.join("updates");
    let mut report = UpdateReport::default();
    for entry in index.plugins {
        let want = entry.sha256.trim().to_ascii_lowercase();
        // Already have exactly this file (as an update or built in): nothing to fetch.
        let have = |id_file: &Path| std::fs::read(id_file).is_ok_and(|b| sha256_hex(&b) == want);
        if crate::registry::BUILTIN.iter().any(|(_, t)| sha256_hex(t.as_bytes()) == want)
            || std::fs::read_dir(&updates).ok().is_some_and(|d| d.flatten().any(|e| have(&e.path())))
        {
            continue;
        }
        let Ok(file_url) = base.join(&entry.file) else {
            report.failed.push((entry.file.clone(), "bad address".into()));
            continue;
        };
        let r = match session.get(file_url.as_str()).await {
            Ok(r) if r.status < 400 => r,
            Ok(r) => {
                report.failed.push((entry.file.clone(), format!("HTTP {}", r.status)));
                continue;
            }
            Err(e) => {
                report.failed.push((entry.file.clone(), e.to_string()));
                continue;
            }
        };
        if sha256_hex(&r.body) != want {
            report.failed.push((entry.file.clone(), "its checksum does not match the index".into()));
            continue;
        }
        let text = String::from_utf8_lossy(&r.body).into_owned();
        let plugin = match RulePlugin::from_toml(&text) {
            Ok(p) => p,
            Err(e) => {
                report.failed.push((entry.file.clone(), e));
                continue;
            }
        };
        std::fs::create_dir_all(&updates).map_err(|e| PluginError::Failed(e.to_string()))?;
        let path = updates.join(format!("{}.toml", plugin.id()));
        std::fs::write(&path, text.as_bytes()).map_err(|e| PluginError::Failed(format!("{}: {e}", path.display())))?;
        report.updated.push(plugin.id().to_string());
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::http::{Method, Recorded};
    use crate::session::{CookieJar, SessionOptions};

    const RULE: &str = "[plugin]\nid = \"newhost\"\nname = \"New host\"\nversion = \"1\"\ntype = \"hoster\"\n\
        url_pattern = '^https://new\\.test/(?P<id>\\w+)'\n[resolve]\nsteps = []\n\
        [resolve.output]\ndirect_url = \"https://new.test/dl/{{id}}\"\n";

    #[tokio::test]
    async fn saves_checked_rules_and_refuses_the_rest() {
        let sum = sha256_hex(RULE.as_bytes());
        let index = format!(
            r#"{{"plugins":[{{"file":"newhost.toml","sha256":"{sum}"}},{{"file":"bad.toml","sha256":"{}"}},{{"file":"x/../../evil.toml","sha256":"00"}}]}}"#,
            sha256_hex(b"not a rule")
        );
        let t = Arc::new(
            Recorded::new()
                .on(Method::Get, "https://up.test/plugins/index.json", 200, &[], index)
                .on(Method::Get, "https://up.test/plugins/newhost.toml", 200, &[], RULE)
                .on(Method::Get, "https://up.test/plugins/bad.toml", 200, &[], "not a rule")
                .on(Method::Get, "https://up.test/evil.toml", 200, &[], "x"),
        );
        let s = Session::new(t, Arc::new(CookieJar::new()), SessionOptions::default());
        let dir = tempfile::tempdir().unwrap();
        let r = update(&s, "https://up.test/plugins/index.json", dir.path()).await.unwrap();
        assert_eq!(r.updated, ["newhost"]);
        assert_eq!(r.failed.len(), 2, "{:?}", r.failed);
        assert_eq!(std::fs::read_to_string(dir.path().join("updates/newhost.toml")).unwrap(), RULE);
        assert_eq!(std::fs::read_dir(dir.path().join("updates")).unwrap().count(), 1);
        // A second run finds nothing new and asks for nothing but the index.
        let t = Arc::new(Recorded::new().on(
            Method::Get,
            "https://up.test/plugins/index.json",
            200,
            &[],
            format!(r#"{{"plugins":[{{"file":"newhost.toml","sha256":"{sum}"}}]}}"#),
        ));
        let s = Session::new(t.clone(), Arc::new(CookieJar::new()), SessionOptions::default());
        let r = update(&s, "https://up.test/plugins/index.json", dir.path()).await.unwrap();
        assert!(r.updated.is_empty() && r.failed.is_empty());
        assert_eq!(t.sent().len(), 1);
    }

    /// The index in the repository lists every built-in rule with its current checksum.
    #[test]
    fn repository_index_matches_the_rule_files() {
        let index: Index = serde_json::from_str(include_str!("../../../plugins/index.json")).unwrap();
        assert_eq!(index.plugins.len(), crate::registry::BUILTIN.len());
        for (name, text) in crate::registry::BUILTIN {
            let e = index.plugins.iter().find(|e| e.file == *name).unwrap_or_else(|| panic!("{name} is not in plugins/index.json"));
            assert_eq!(e.sha256, sha256_hex(text.as_bytes()), "plugins/index.json has an old checksum for {name}: run scripts/plugin-index.sh");
        }
    }
}
