//! Link plugins in the manager (see [`crate::link_plugins`]): folder links expanded into the
//! batch window when they are added, file pages resolved to direct links when they start, and
//! the hosts' limits kept by holding downloads as queued.

use std::sync::Arc;

use parking_lot::Mutex;
use prism_engine::DownloadRequest;
use tokio_util::sync::CancellationToken;

use super::capture::{NewItem, StartMode, name_from_url};
use super::{Core, jobs};
use crate::events::*;
use crate::link_plugins::*;
use crate::model::*;

impl Core {
    /// Install (or remove) the link plugins.
    pub fn set_link_resolver(&self, resolver: Option<Arc<dyn LinkResolver>>) {
        *self.0.link_resolver.lock() = resolver;
    }

    pub(crate) fn link_resolver(&self) -> Option<Arc<dyn LinkResolver>> {
        self.0.link_resolver.lock().clone()
    }

    /// What a plugin would do with `url` (nothing without plugins).
    pub fn link_class(&self, url: &str) -> Option<LinkClass> {
        self.link_resolver()?.classify(url.trim())
    }

    /// A folder link was added: expand it in the background, then open the batch window.
    pub(crate) fn expand_into_batch(&self, url: String) {
        let Some(r) = self.link_resolver() else { return };
        let core = self.clone();
        tokio::spawn(async move {
            match r.expand(url.clone()).await {
                Ok(f) if !f.links.is_empty() => {
                    let title = f.title.unwrap_or_else(|| url.clone());
                    core.open_batch_now(title, Some(url), f.links);
                }
                Ok(_) => core.emit(CoreEvent::LinkProblem { url, message: None }),
                Err(e) => core.emit(CoreEvent::LinkProblem { url, message: Some(e) }),
            }
        });
    }

    /// A batch with folder links in it: expand those, keep the rest, then open the window.
    /// `None` when there is nothing to expand (the batch opens as it is).
    pub(crate) fn expand_batch(&self, title: &str, page_url: &Option<String>, entries: &[BatchEntry]) -> Option<BatchInfo> {
        let r = self.link_resolver()?;
        if !entries.iter().any(|e| r.classify(&e.url) == Some(LinkClass::Folder)) {
            return None;
        }
        let info = BatchInfo { id: String::new(), title: title.to_string(), page_url: page_url.clone(), entries: entries.to_vec() };
        let (core, entries, mut title, page_url) = (self.clone(), entries.to_vec(), title.to_string(), page_url.clone());
        tokio::spawn(async move {
            let single = entries.len() == 1;
            let mut out = Vec::new();
            for e in entries {
                if r.classify(&e.url) != Some(LinkClass::Folder) {
                    out.push(e);
                    continue;
                }
                match r.expand(e.url.clone()).await {
                    Ok(f) => {
                        if single && let Some(t) = f.title {
                            title = t;
                        }
                        out.extend(f.links);
                    }
                    Err(m) => core.emit(CoreEvent::LinkProblem { url: e.url, message: Some(m) }),
                }
            }
            if !out.is_empty() {
                core.open_batch_now(title, page_url, out);
            }
        });
        Some(info)
    }

    /// Copied links added without asking: folders are expanded and their links added too.
    pub(crate) fn add_copied_folders(&self, urls: Vec<String>) {
        let Some(r) = self.link_resolver() else { return };
        let core = self.clone();
        tokio::spawn(async move {
            for url in urls {
                match r.expand(url.clone()).await {
                    Ok(f) if !f.links.is_empty() => {
                        let items = f
                            .links
                            .into_iter()
                            .map(|l| NewItem {
                                url: l.url,
                                file_name: (!l.file_name.is_empty()).then_some(l.file_name),
                                size: l.size,
                                referer: Some(url.clone()),
                                ..Default::default()
                            })
                            .collect();
                        if let Err(e) = core.add_items(items, StartMode::Later) {
                            core.emit(CoreEvent::LinkProblem { url, message: Some(format!("{e:#}")) });
                        }
                    }
                    Ok(_) => core.emit(CoreEvent::LinkProblem { url, message: None }),
                    Err(e) => core.emit(CoreEvent::LinkProblem { url, message: Some(e) }),
                }
            }
        });
    }

    /// The "Download file" dialog's probe for a file page: the plugin's check, not the page.
    pub(crate) async fn plugin_probe(&self, url: &str) -> Option<Result<jobs::ProbeResult, jobs::ProbeFailure>> {
        let r = self.link_resolver()?;
        if r.classify(url) != Some(LinkClass::Hoster) {
            return None;
        }
        Some(match r.check(url.to_string()).await {
            Ok(st) => {
                let st = st.unwrap_or_default();
                Ok(jobs::ProbeResult {
                    final_url: url.to_string(),
                    file_name: st.file_name.unwrap_or_default(),
                    size: st.size,
                    mime: None,
                    resumable: true,
                })
            }
            Err(message) => Err(jobs::ProbeFailure { message, needs_auth: false, browser_only: false }),
        })
    }

    /// Start a download through its hoster plugin. `false`: no plugin takes it, start it as it
    /// is. Otherwise the plugin finds the direct link in the background (or the download waits
    /// as queued for its host), and the engine starts once it has it.
    pub(crate) fn start_through_plugin(&self, item: &DownloadItem) -> bool {
        if item.kind != ItemKind::Http {
            return false;
        }
        let Some(r) = self.link_resolver() else { return false };
        if r.classify(&item.url) != Some(LinkClass::Hoster) {
            return false;
        }
        let id = item.id.clone();
        if self.0.state.lock().resolving.contains_key(&id) {
            return true;
        }
        let Some(slot) = r.try_slot(&item.url) else {
            // The host is busy or asked for a pause: wait as queued; admission tries again each
            // second (and the item is only written when it changes).
            if item.status != Status::Queued || item.error.is_some() {
                self.with_item(&id, |i| {
                    i.status = Status::Queued;
                    i.error = None;
                });
            }
            return true;
        };
        let cancel = CancellationToken::new();
        let detail = Arc::new(Mutex::new(None::<String>));
        self.0.state.lock().resolving.insert(id.clone(), Resolving { cancel: cancel.clone(), detail: detail.clone() });
        self.with_item(&id, |i| {
            i.status = Status::Connecting;
            i.error = None;
            i.last_try_at = Some(now_ms());
        });
        let status: Arc<dyn Fn(String) + Send + Sync> = Arc::new(move |s: String| *detail.lock() = (!s.is_empty()).then_some(s));
        let core = self.clone();
        let url = item.url.clone();
        tokio::spawn(async move {
            let result = r.resolve(url, cancel, status).await;
            core.finish_resolving(&id, slot, result);
        });
        true
    }

    fn finish_resolving(&self, id: &str, slot: Box<dyn std::any::Any + Send>, result: Result<DirectLink, ResolveError>) {
        // Paused or deleted meanwhile: that already set the status.
        if self.0.state.lock().resolving.remove(id).is_none() {
            return;
        }
        match result {
            Ok(direct) => {
                if self.with_item(id, |i| apply_direct(i, &direct)).is_none() {
                    return;
                }
                let Some(item) = self.item(id) else { return };
                match jobs::spawn(self, &item) {
                    Ok(job) => {
                        let mut st = self.0.state.lock();
                        st.jobs.insert(id.to_string(), job);
                        st.slots.insert(id.to_string(), slot);
                        drop(st);
                        super::platform_keep_awake(self);
                    }
                    Err(e) => self.fail_resolving(id, format!("{e:#}")),
                }
            }
            Err(ResolveError::Wait { .. }) => {
                self.with_item(id, |i| i.status = Status::Queued);
            }
            Err(ResolveError::Cancelled) => {
                self.with_item(id, |i| i.status = Status::Paused);
            }
            Err(ResolveError::Failed(m)) => self.fail_resolving(id, m),
        }
    }

    fn fail_resolving(&self, id: &str, error: String) {
        let item = self.with_item(id, |i| {
            i.status = Status::Failed;
            i.error = Some(error);
            i.clone()
        });
        if let Some(item) = item {
            let s = self.settings();
            if s.sounds.enabled && s.sounds.on_failed {
                self.emit(CoreEvent::PlaySound { kind: "failed".into() });
            }
            self.emit(CoreEvent::Failed(item));
        }
    }

    /// Stop finding a direct link (pause, delete). `true` when one was being found.
    pub(crate) fn stop_resolving(&self, id: &str) -> bool {
        match self.0.state.lock().resolving.remove(id) {
            Some(r) => {
                r.cancel.cancel();
                true
            }
            None => false,
        }
    }
}

/// Progress rows for downloads whose direct link is being found ("Waiting 30 s for host").
pub(crate) fn resolving_progress(st: &super::State) -> Vec<Progress> {
    st.resolving
        .iter()
        .filter_map(|(id, r)| {
            let item = st.items.get(id)?;
            Some(Progress {
                id: id.clone(),
                status: Status::Connecting,
                downloaded: item.downloaded,
                size: item.size,
                speed: 0,
                eta_secs: None,
                connections: 0,
                detail: r.detail.lock().clone(),
                fraction: None,
            })
        })
        .collect()
}

/// Put a direct link into an item's stored request: address, cookies, headers, referer, user
/// agent; the host's connection cap; the plugin's name for the file when Prism only guessed one.
fn apply_direct(i: &mut DownloadItem, d: &DirectLink) {
    let name = d.file_name.as_deref().map(super::sanitize_name).filter(|n| !n.is_empty());
    let guessed = i.downloaded == 0 && (i.file_name.is_empty() || i.file_name == name_from_url(&i.url));
    if let Some(value) = i.request.clone()
        && let Ok(mut req) = serde_json::from_value::<DownloadRequest>(value)
    {
        if d.cookies.is_some() {
            req.cookies = d.cookies.clone();
        }
        if d.referer.is_some() {
            req.referer = d.referer.clone();
        }
        if d.user_agent.is_some() {
            req.user_agent = d.user_agent.clone();
        }
        for (k, v) in &d.headers {
            req.headers.retain(|(o, _)| !o.eq_ignore_ascii_case(k));
            req.headers.push((k.clone(), v.clone()));
        }
        if guessed && let Some(n) = &name {
            req.destination.file_name = Some(n.clone());
        }
        // Keep what the stored request has beyond `DownloadRequest` (the HLS/DASH variant).
        if let (Ok(serde_json::Value::Object(new)), Some(serde_json::Value::Object(old))) = (serde_json::to_value(&req), i.request.as_mut()) {
            old.extend(new);
        }
    }
    jobs::set_request_url(i, &d.url);
    if let Some(c) = d.connections {
        i.connections = i.connections.min(c).max(1);
    }
    if guessed && let Some(n) = name {
        i.file_name = n;
    }
    if i.size.is_none() {
        i.size = d.size;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_link_goes_into_the_stored_request() {
        let n = NewItem { url: "https://host.test/f/abc".into(), cookies: Some("old=1".into()), ..Default::default() };
        let mut item = DownloadItem {
            id: "1".into(),
            url: n.url.clone(),
            file_name: name_from_url(&n.url),
            connections: 8,
            request: Some(jobs::request_json(&n, &Default::default())),
            ..Default::default()
        };
        apply_direct(
            &mut item,
            &DirectLink {
                url: "https://cdn.host.test/abc/report.pdf".into(),
                file_name: Some("report.pdf".into()),
                size: Some(10),
                headers: vec![("X-Token".into(), "t".into())],
                cookies: Some("sess=s1".into()),
                referer: Some("https://host.test/f/abc".into()),
                user_agent: None,
                connections: Some(2),
            },
        );
        let req: DownloadRequest = serde_json::from_value(item.request.clone().unwrap()).unwrap();
        assert_eq!(req.url.as_str(), "https://cdn.host.test/abc/report.pdf");
        assert_eq!(req.cookies.as_deref(), Some("sess=s1"));
        assert_eq!(req.referer.as_deref(), Some("https://host.test/f/abc"));
        assert_eq!(req.headers, vec![("X-Token".to_string(), "t".to_string())]);
        assert_eq!(req.destination.file_name.as_deref(), Some("report.pdf"));
        assert_eq!(item.url, "https://host.test/f/abc", "the list keeps the page");
        assert_eq!(item.file_name, "report.pdf");
        assert_eq!(item.connections, 2);
        assert_eq!(item.size, Some(10));
    }
}
