//! The one browser of the app.
//!
//! It starts when the user picks a chat and stays open between tasks, so the
//! chat keeps its sign-in and its conversation. Every chat has a window of its
//! own; tasks borrow the browser and never close it.

use crate::chat_brain::{brain_markers_for_url, known_site, ChatBrain, ChatStatus};
use crate::server::ServerEvent;
use crate::setup::{Borrowed, BrowserSettings};
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use teachflow_computer::{BrowserAdapter, BrowserConfig, FileAdapter, LiveView};
use teachflow_core::permissions::STATE_DIR;
use teachflow_core::types::{origin_of, short_id};
use tokio::sync::broadcast;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub status: ChatStatus,
}

/// What the dashboard shows about the browser.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct HubView {
    /// Chrome or a chat is on its way.
    pub busy: bool,
    pub running: bool,
    pub separate_window: bool,
    /// There is no hidden display, so Chrome runs in its windowless mode.
    pub windowless: bool,
    pub chats: Vec<ChatView>,
    pub error: Option<String>,
}

struct Chat {
    id: String,
    url: String,
    brain: Arc<ChatBrain>,
    watcher: tokio::task::JoinHandle<()>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.watcher.abort();
    }
}

#[derive(Default)]
struct Inner {
    browser: Option<Arc<BrowserAdapter>>,
    chats: Vec<Chat>,
    /// The session that used the browser last.
    used_by: Option<String>,
}

pub struct BrowserHub {
    home: PathBuf,
    settings: BrowserSettings,
    chat_timeout: Duration,
    inner: tokio::sync::Mutex<Inner>,
    /// A copy that can be read while the browser is starting.
    view: Mutex<HubView>,
    live: Mutex<Option<Arc<LiveView>>>,
    events: broadcast::Sender<ServerEvent>,
}

/// Turn what the user typed into the address of a chat.
pub fn chat_address(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let local = ["localhost", "127.0.0.1", "[::1]"].iter().any(|h| raw.starts_with(h));
    let full = match (raw.contains("://"), local) {
        (true, _) => raw.to_string(),
        (false, true) => format!("http://{raw}"),
        (false, false) => format!("https://{raw}"),
    };
    let url = url::Url::parse(&full).map_err(|_| format!("'{raw}' is not a web address"))?;
    let named = url.host_str().is_some_and(|h| h.contains('.') || h == "localhost" || h.starts_with('['));
    if !matches!(url.scheme(), "http" | "https") || !named {
        return Err(format!("'{raw}' is not a web address"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("leave the name and password out of the address; sign in on the page".into());
    }
    Ok(match known_site(url.as_str()) {
        Some(site) => site.url.to_string(),
        None => url.to_string(),
    })
}

impl BrowserHub {
    pub fn new(
        home: PathBuf,
        settings: BrowserSettings,
        chat_timeout: Duration,
        events: broadcast::Sender<ServerEvent>,
    ) -> Arc<Self> {
        Arc::new(Self {
            home,
            settings,
            chat_timeout,
            inner: tokio::sync::Mutex::default(),
            view: Mutex::default(),
            live: Mutex::new(None),
            events,
        })
    }

    pub fn view(&self) -> HubView {
        self.view.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn change(&self, change: impl FnOnce(&mut HubView)) {
        let after = {
            let mut view = self.view.lock().unwrap_or_else(|p| p.into_inner());
            let before = view.clone();
            change(&mut view);
            if *view == before {
                return;
            }
            view.clone()
        };
        let _ = self.events.send(ServerEvent {
            kind: "browser".into(),
            data: json!(after),
        });
    }

    async fn ensure_browser(&self, inner: &mut Inner) -> Result<Arc<BrowserAdapter>, String> {
        if let Some(browser) = &inner.browser {
            if browser.version().await.is_ok() {
                return Ok(browser.clone());
            }
            tracing::warn!("Chrome is gone; starting it again");
            self.forget_browser(inner).await;
        }
        let separate = self.view().separate_window;
        let files = FileAdapter::new(&self.home).map_err(|e| e.to_string())?;
        let cfg = BrowserConfig {
            chrome_path: self.settings.chrome_path.clone(),
            remote_debugging_port: self.settings.attach_port,
            hidden: !separate,
            ..BrowserConfig::for_workspace(files.workspace(), self.settings.headless)
        };
        let browser = BrowserAdapter::start(cfg, files).await.map_err(|e| e.to_string())?;
        let windowless = !browser.is_visible() && !browser.has_hidden_display();
        let browser = Arc::new(browser);
        inner.browser = Some(browser.clone());
        self.change(|v| {
            v.running = true;
            v.windowless = windowless;
        });
        Ok(browser)
    }

    async fn forget_browser(&self, inner: &mut Inner) {
        self.hide();
        inner.chats.clear();
        inner.used_by = None;
        if let Some(browser) = inner.browser.take() {
            browser.shutdown().await;
        }
        self.change(|v| {
            v.running = false;
            v.chats.clear();
        });
    }

    /// Open a chat, or return it when it is open already.
    pub async fn open_chat(self: &Arc<Self>, address: &str) -> Result<Arc<ChatBrain>, String> {
        let url = chat_address(address)?;
        let mut inner = self.inner.lock().await;
        self.change(|v| {
            v.busy = true;
            v.error = None;
        });
        let result = self.open_chat_in(&mut inner, &url).await;
        self.change(|v| {
            v.busy = false;
            v.error = result.as_ref().err().cloned();
        });
        result
    }

    async fn open_chat_in(self: &Arc<Self>, inner: &mut Inner, url: &str) -> Result<Arc<ChatBrain>, String> {
        let browser = self.ensure_browser(inner).await?;
        let same = |chat: &Chat| origin_of(&chat.url) == origin_of(url);
        if let Some(at) = inner.chats.iter().position(same) {
            let chat = &inner.chats[at];
            if chat.brain.status().await != ChatStatus::Closed {
                return Ok(chat.brain.clone());
            }
            self.drop_chat(inner, at);
        }
        let brain = ChatBrain::open(browser, url, self.chat_timeout)
            .await
            .map_err(|e| e.to_string())?
            .in_mini_browser();
        let brain = Arc::new(brain);
        let id = format!("chat-{}", short_id());
        self.change(|v| {
            v.chats.push(ChatView {
                id: id.clone(),
                name: brain.site_name(),
                url: url.to_string(),
                status: ChatStatus::Opening,
            })
        });
        inner.chats.push(Chat {
            watcher: tokio::spawn(watch(Arc::downgrade(self), id.clone(), brain.clone())),
            id,
            url: url.to_string(),
            brain: brain.clone(),
        });
        Ok(brain)
    }

    fn drop_chat(&self, inner: &mut Inner, at: usize) {
        let chat = inner.chats.remove(at);
        self.change(|v| v.chats.retain(|c| c.id != chat.id));
    }

    pub async fn close_chat(&self, id: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        let at = inner
            .chats
            .iter()
            .position(|c| c.id == id)
            .ok_or("this chat is not open")?;
        let tab = inner.chats[at].brain.tab_id().to_string();
        self.drop_chat(&mut inner, at);
        if let Some(browser) = &inner.browser {
            browser.close_brain_tab(&tab).await.map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// The tab of an open chat.
    pub async fn chat_tab(&self, id: &str) -> Option<String> {
        let inner = self.inner.lock().await;
        inner
            .chats
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.brain.tab_id().to_string())
    }

    /// Everything a task of `session` needs. A chat goes on with its
    /// conversation in the same session, and starts a new one in another.
    pub async fn lend(self: &Arc<Self>, session: &str, chat: Option<&str>) -> Result<Borrowed, String> {
        let brain = match chat {
            Some(address) => Some(self.open_chat(address).await?),
            None => None,
        };
        let mut inner = self.inner.lock().await;
        let browser = match (self.ensure_browser(&mut inner).await, &brain) {
            (Ok(browser), _) => Some(browser),
            (Err(e), Some(_)) => return Err(e),
            // With an API model, files and commands work without a browser.
            (Err(e), None) => {
                tracing::warn!("this task has no browser: {e}");
                None
            }
        };
        let other_session = inner.used_by.as_deref() != Some(session);
        inner.used_by = Some(session.to_string());
        let mut markers: Vec<String> = inner
            .chats
            .iter()
            .flat_map(|c| brain_markers_for_url(&c.url))
            .collect();
        markers.sort();
        markers.dedup();
        // Loading a page takes a moment, and the panel must work meanwhile.
        drop(inner);
        if other_session {
            if let Some(browser) = &browser {
                close_work_tabs(browser).await;
            }
            if let Some(brain) = &brain {
                if let Err(e) = brain.start_over().await {
                    tracing::warn!("could not start a new conversation: {e}");
                }
            }
        }
        Ok(Borrowed {
            browser,
            chat: brain,
            chat_markers: markers,
            private_dir: Some(self.home.join(STATE_DIR)),
            // The desk lends its vault and its screen after this.
            vault: None,
            screen: None,
        })
    }

    /// Show a page of the browser in the dashboard.
    pub async fn show(&self, tab_id: &str) -> Result<Arc<LiveView>, String> {
        if let Some(view) = self.shown().filter(|v| v.root() == tab_id) {
            return Ok(view);
        }
        let browser = self.inner.lock().await.browser.clone().ok_or("the browser is not running")?;
        let view = Arc::new(LiveView::open(browser, tab_id));
        *self.live.lock().unwrap_or_else(|p| p.into_inner()) = Some(view.clone());
        Ok(view)
    }

    pub fn shown(&self) -> Option<Arc<LiveView>> {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .filter(|v| !v.is_closed())
    }

    /// The browser, when it is running. Forgetting a site and sharing the
    /// display with the screen go through it.
    pub async fn browser(&self) -> Option<Arc<BrowserAdapter>> {
        self.inner.lock().await.browser.clone()
    }

    /// Show a page the agent opened: a login page the user signs in on, for
    /// example.
    pub async fn open_page(&self, tab_id: &str) -> Result<(), String> {
        self.show(tab_id).await.map(|_| ())
    }

    /// Open an address in a new page and show it.
    pub async fn open_url(self: &Arc<Self>, url: &str) -> Result<String, String> {
        let browser = {
            let mut inner = self.inner.lock().await;
            self.ensure_browser(&mut inner).await?
        };
        let tab = browser
            .open_tab(url, None)
            .await
            .map_err(|e| e.to_string())?;
        self.show(&tab.id).await?;
        Ok(tab.id)
    }

    /// Forget a site: its cookies and stored page data go, so the browser
    /// treats the next visit as a first one.
    pub async fn forget_site(&self, origin: &str) {
        if let Some(browser) = self.browser().await {
            browser.forget_site(origin).await;
        }
    }

    /// Stop sending pictures. The pages go on.
    pub fn hide(&self) {
        self.live.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    /// Move Chrome to a normal window on the screen, or back into the app. The
    /// sign-ins are in the profile, so they survive the restart.
    pub async fn use_separate_window(self: &Arc<Self>, separate: bool) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if self.view().separate_window == separate {
            return Ok(());
        }
        let open: Vec<String> = inner.chats.iter().map(|c| c.url.clone()).collect();
        self.change(|v| v.busy = true);
        self.forget_browser(&mut inner).await;
        self.change(|v| v.separate_window = separate);
        let mut result = self.ensure_browser(&mut inner).await.map(|_| ());
        for url in open {
            if result.is_ok() {
                result = self.open_chat_in(&mut inner, &url).await.map(|_| ());
            }
        }
        self.change(|v| {
            v.busy = false;
            v.error = result.as_ref().err().cloned();
        });
        result
    }

    /// Close Chrome properly, so that it saves the sign-ins.
    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        self.forget_browser(&mut inner).await;
    }
}

/// Pages that a task of another session left open.
async fn close_work_tabs(browser: &BrowserAdapter) {
    if browser.is_attached() {
        // These are the user's own tabs.
        return;
    }
    for tab in browser.list_tabs().await.unwrap_or_default() {
        if !tab.is_brain_tab && tab.url != "about:blank" {
            let _ = browser.close_tab(&tab.id).await;
        }
    }
}

/// Keep the status next to the chat's name right, also while no task runs.
async fn watch(hub: Weak<BrowserHub>, id: String, brain: Arc<ChatBrain>) {
    loop {
        let status = brain.status().await;
        let Some(hub) = hub.upgrade() else { return };
        hub.change(|v| {
            if let Some(chat) = v.chats.iter_mut().find(|c| c.id == id) {
                chat.status = status;
            }
        });
        drop(hub);
        let pause = match status {
            ChatStatus::Closed => return,
            ChatStatus::Ready => 6_000,
            _ => 1_000,
        };
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses_become_chat_addresses() {
        for (typed, address) in [
            ("chatgpt.com", "https://chatgpt.com/"),
            ("https://chatgpt.com/c/123?x=1", "https://chatgpt.com/"),
            (" claude.ai ", "https://claude.ai/new"),
            ("chat.mistral.ai/chat", "https://chat.mistral.ai/chat"),
            ("localhost:3000", "http://localhost:3000/"),
        ] {
            assert_eq!(chat_address(typed).unwrap(), address, "{typed}");
        }
        for wrong in ["", "hello", "file:///etc/passwd", "javascript:alert(1)", "https://me:secret@chat.example/"] {
            assert!(chat_address(wrong).is_err(), "{wrong}");
        }
    }
}
