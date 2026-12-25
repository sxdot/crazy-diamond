//! A hook for link plugins (Crazy Diamond's `crazy-diamond-plugins`): the core asks it about
//! every link that is added and every download that starts, and knows nothing else about it.
//!
//! - A **folder** link (an album, a release, a link protector) is expanded when it is added, and
//!   its links go to the batch window instead.
//! - A **hoster** link (a file host's page) stays in the list as the page; right before it
//!   downloads, the hook finds the direct link, and the engine downloads that with the cookies and
//!   headers the hook returns. Each start finds a fresh link, so expiring links don't matter.
//! - The hook may hold a download back: a host at its plugin's limit of downloads at once, or
//!   one that asked for a pause. The download waits as queued and starts when a slot frees.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::events::BatchEntry;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkClass {
    /// Stands for other links: expanded when added.
    Folder,
    /// A file page: resolved to a direct link when it starts.
    Hoster,
}

/// The links behind a folder link.
#[derive(Debug, Clone, Default)]
pub struct FolderLinks {
    /// The folder's own name, for the batch window's heading.
    pub title: Option<String>,
    pub links: Vec<BatchEntry>,
}

/// What a hoster says about a file page without downloading it.
#[derive(Debug, Clone, Default)]
pub struct FileStatus {
    pub file_name: Option<String>,
    pub size: Option<u64>,
}

/// A direct link and what the engine must send with it.
#[derive(Debug, Clone, Default)]
pub struct DirectLink {
    pub url: String,
    pub file_name: Option<String>,
    pub size: Option<u64>,
    pub headers: Vec<(String, String)>,
    pub cookies: Option<String>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    /// The most connections the host allows for one download.
    pub connections: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveError {
    /// The download fails with this message.
    Failed(String),
    /// The host asked for a pause: the download waits as queued.
    Wait { secs: u64 },
    /// Stopped (the user closed the captcha, or paused): the download is paused.
    Cancelled,
}

pub trait LinkResolver: Send + Sync {
    /// What a plugin does with `url`, if one takes it. Called often: must be quick.
    fn classify(&self, url: &str) -> Option<LinkClass>;
    fn expand(&self, url: String) -> BoxFuture<Result<FolderLinks, String>>;
    /// `Ok(None)`: the plugin has no quick check; the name comes with the download.
    fn check(&self, url: String) -> BoxFuture<Result<Option<FileStatus>, String>>;
    /// `status` hears what is happening ("Waiting 30 s for host"), shown in the download's row.
    fn resolve(&self, url: String, cancel: CancellationToken, status: Arc<dyn Fn(String) + Send + Sync>) -> BoxFuture<Result<DirectLink, ResolveError>>;
    /// A slot for a download of `url`, held while it runs; `None`: not now.
    fn try_slot(&self, url: &str) -> Option<Box<dyn Any + Send>>;
}

/// A download whose direct link is being found.
pub(crate) struct Resolving {
    pub cancel: CancellationToken,
    pub detail: Arc<parking_lot::Mutex<Option<String>>>,
}
