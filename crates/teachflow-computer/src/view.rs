//! The mini browser: shows a page of the controlled Chrome somewhere else and
//! lets the user work in it.
//!
//! AI chats do not allow other pages to embed them, so the dashboard cannot put
//! them in a frame. Chrome sends pictures of the page instead, and mouse and
//! keyboard go back the same way. Nothing here is stored or logged: the user
//! types passwords into these pages.

use crate::browser::BrowserAdapter;
use crate::cdp::CdpClient;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use teachflow_core::computer::ComputerError;
use tokio::sync::{mpsc, oneshot, watch};

/// Pictures are numbered across all views, so that "newer than" also works
/// right after switching to another page.
static NEXT_PICTURE: AtomicU64 = AtomicU64::new(1);

/// A view nobody looks at any more ends by itself.
const IDLE_LIMIT: Duration = Duration::from_secs(20);
const CALL_LIMIT: Duration = Duration::from_secs(10);
/// A click can close the page it was made in, and then nobody answers.
const PAGE_CHANGED: &str = "the page changed";

pub struct Picture {
    pub number: u64,
    pub jpeg: Vec<u8>,
    /// Size of the page area it shows, in page pixels.
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct PageInfo {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    /// The page opened another window (a sign-in, usually), and this is it.
    pub popup: bool,
    pub closed: bool,
}

/// What the user did in the picture. Positions are parts of its size, 0 to 1.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Move {
        x: f64,
        y: f64,
        #[serde(default)]
        buttons: u32,
        #[serde(default)]
        modifiers: u32,
    },
    Down {
        x: f64,
        y: f64,
        button: MouseButton,
        #[serde(default = "one")]
        clicks: u32,
        #[serde(default)]
        modifiers: u32,
    },
    Up {
        x: f64,
        y: f64,
        button: MouseButton,
        #[serde(default = "one")]
        clicks: u32,
        #[serde(default)]
        modifiers: u32,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        #[serde(default)]
        modifiers: u32,
    },
    Key {
        down: bool,
        key: String,
        #[serde(default)]
        code: String,
        #[serde(default)]
        key_code: u32,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        modifiers: u32,
    },
    /// Pasted or composed text.
    Text { text: String },
    /// Choice from a list that was reported by an earlier `Down`.
    Pick { index: i64 },
    /// Ask for the selected text.
    Copy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

fn one() -> u32 {
    1
}

impl MouseButton {
    fn name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Middle => "middle",
            MouseButton::Right => "right",
        }
    }
}

/// Chrome draws the list of a `<select>` outside the page, so it is missing in
/// the pictures. The dashboard shows the list itself.
const SELECT_AT: &str = r#"((x, y) => {
  let e = document.elementFromPoint(x, y);
  while (e && e.shadowRoot) {
    const inner = e.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === e) break;
    e = inner;
  }
  const s = e && e.closest && e.closest('select');
  return s && !s.disabled && !s.multiple && s.size < 2 ? s : null;
})"#;

const SELECT_CONTENT: &str = r#"function () {
  const r = this.getBoundingClientRect();
  return {
    options: Array.from(this.options).slice(0, 500).map((o) => ({ label: o.label || o.text, disabled: o.disabled })),
    selected: this.selectedIndex,
    x: r.left / innerWidth, y: r.bottom / innerHeight, width: r.width / innerWidth
  };
}"#;

const SELECT_CHOOSE: &str = r#"function (index) {
  this.focus();
  if (index < 0 || index >= this.options.length || index === this.selectedIndex) return;
  this.selectedIndex = index;
  this.dispatchEvent(new Event('input', { bubbles: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
}"#;

struct Call {
    method: String,
    params: Value,
    reply: oneshot::Sender<Result<Value, String>>,
}

pub struct LiveView {
    root: String,
    calls: mpsc::UnboundedSender<Call>,
    pictures: watch::Receiver<Option<Arc<Picture>>>,
    info: watch::Receiver<PageInfo>,
    last_used: Arc<Mutex<Instant>>,
    /// The `<select>` whose list is open in the dashboard.
    open_list: Mutex<Option<String>>,
    /// The press opened a list instead, so the release must not reach the page.
    skip_release: AtomicBool,
    /// The size the window was last fitted to. Fitting to the same size
    /// again only makes the page flash.
    fitted: Mutex<Option<(u32, u32)>>,
    worker: tokio::task::JoinHandle<()>,
}

impl Drop for LiveView {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

impl LiveView {
    pub fn open(browser: Arc<BrowserAdapter>, tab_id: &str) -> Self {
        let (calls, incoming) = mpsc::unbounded_channel();
        let (picture_out, pictures) = watch::channel(None);
        let (info_out, info) = watch::channel(PageInfo {
            tab_id: tab_id.to_string(),
            ..PageInfo::default()
        });
        let last_used = Arc::new(Mutex::new(Instant::now()));
        let worker = Worker {
            browser,
            root: tab_id.to_string(),
            calls: incoming,
            pictures: picture_out,
            info: info_out,
            last_used: last_used.clone(),
        };
        Self {
            root: tab_id.to_string(),
            calls,
            pictures,
            info,
            last_used,
            open_list: Mutex::new(None),
            skip_release: AtomicBool::new(false),
            fitted: Mutex::new(None),
            worker: tokio::spawn(worker.run()),
        }
    }

    /// The page this view was opened for, whatever it shows right now.
    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn info(&self) -> PageInfo {
        let mut info = self.info.borrow().clone();
        info.closed |= self.worker.is_finished();
        info
    }

    pub fn is_closed(&self) -> bool {
        self.worker.is_finished()
    }

    /// The next picture after number `after`; `None` when nothing changes on
    /// the page for `wait`.
    pub async fn next_picture(&self, after: u64, wait: Duration) -> Result<Option<Arc<Picture>>, String> {
        *self.last_used.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
        let mut pictures = self.pictures.clone();
        let newer = pictures.wait_for(|p| p.as_ref().is_some_and(|p| p.number > after));
        let picture = match tokio::time::timeout(wait, newer).await {
            Ok(Ok(picture)) => Ok(picture.clone()),
            Ok(Err(_)) => Err("the page was closed".into()),
            Err(_) => Ok(None),
        };
        picture
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        self.calls
            .send(Call {
                method: method.to_string(),
                params,
                reply,
            })
            .map_err(|_| "the page was closed".to_string())?;
        match tokio::time::timeout(CALL_LIMIT, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(PAGE_CHANGED.into()),
            Err(_) => Err("the page does not react".into()),
        }
    }

    async fn call_on(&self, object: &str, function: &str, arguments: Value) -> Result<Value, String> {
        let result = self
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": function,
                    "arguments": arguments,
                    "returnByValue": true,
                    "userGesture": true
                }),
            )
            .await?;
        Ok(result["result"]["value"].clone())
    }

    fn page_point(&self, x: f64, y: f64) -> (f64, f64) {
        let (width, height) = self
            .pictures
            .borrow()
            .as_ref()
            .map(|p| (p.width, p.height))
            .unwrap_or((0.0, 0.0));
        (x.clamp(0.0, 1.0) * width, y.clamp(0.0, 1.0) * height)
    }

    async fn list_at(&self, x: f64, y: f64) -> Option<Value> {
        let found = self
            .call(
                "Runtime.evaluate",
                json!({ "expression": format!("{SELECT_AT}({x}, {y})"), "returnByValue": false }),
            )
            .await
            .ok()?;
        let object = found["result"]["objectId"].as_str()?.to_string();
        let content = self.call_on(&object, SELECT_CONTENT, json!([])).await.ok()?;
        *self.open_list.lock().unwrap_or_else(|p| p.into_inner()) = Some(object);
        Some(content)
    }

    async fn mouse(
        &self,
        kind: &str,
        (x, y): (f64, f64),
        button: &str,
        modifiers: u32,
        extra: Value,
    ) -> Result<(), String> {
        let mut params = json!({
            "type": kind, "x": x, "y": y, "button": button, "modifiers": modifiers, "pointerType": "mouse"
        });
        if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
            params.extend(extra.clone());
        }
        self.call("Input.dispatchMouseEvent", params).await.map(|_| ())
    }

    /// Pass on what the user did. Returns something only when the dashboard has
    /// to act: `{"list": ...}` to show choices, `{"copied": "..."}`.
    pub async fn input(&self, event: InputEvent) -> Result<Option<Value>, String> {
        match self.pass_on(event).await {
            Err(e) if e == PAGE_CHANGED => Ok(None),
            result => result,
        }
    }

    async fn pass_on(&self, event: InputEvent) -> Result<Option<Value>, String> {
        match event {
            InputEvent::Move { x, y, buttons, modifiers } => {
                let button = if buttons & 1 != 0 { "left" } else { "none" };
                self.mouse("mouseMoved", self.page_point(x, y), button, modifiers, json!({ "buttons": buttons }))
                    .await?;
            }
            InputEvent::Down { x, y, button, clicks, modifiers } => {
                let point = self.page_point(x, y);
                self.skip_release.store(false, Ordering::SeqCst);
                if button == MouseButton::Left {
                    if let Some(list) = self.list_at(point.0, point.1).await {
                        self.skip_release.store(true, Ordering::SeqCst);
                        return Ok(Some(json!({ "list": list })));
                    }
                }
                self.mouse("mousePressed", point, button.name(), modifiers, json!({ "clickCount": clicks.clamp(1, 3) }))
                    .await?;
            }
            InputEvent::Up { x, y, button, clicks, modifiers } => {
                if self.skip_release.swap(false, Ordering::SeqCst) {
                    return Ok(None);
                }
                self.mouse(
                    "mouseReleased",
                    self.page_point(x, y),
                    button.name(),
                    modifiers,
                    json!({ "clickCount": clicks.clamp(1, 3) }),
                )
                .await?;
            }
            InputEvent::Wheel { x, y, dx, dy, modifiers } => {
                self.mouse(
                    "mouseWheel",
                    self.page_point(x, y),
                    "none",
                    modifiers,
                    json!({ "deltaX": dx.clamp(-2000.0, 2000.0), "deltaY": dy.clamp(-2000.0, 2000.0) }),
                )
                .await?;
            }
            InputEvent::Key { down, key, code, key_code, text, modifiers } => {
                let text = text.filter(|t| down && !t.is_empty());
                let kind = match (down, &text) {
                    (false, _) => "keyUp",
                    (true, Some(_)) => "keyDown",
                    (true, None) => "rawKeyDown",
                };
                let mut params = json!({
                    "type": kind, "key": key, "code": code, "modifiers": modifiers,
                    "windowsVirtualKeyCode": key_code, "nativeVirtualKeyCode": key_code
                });
                if let Some(text) = text {
                    params["text"] = json!(text);
                    params["unmodifiedText"] = params["text"].clone();
                }
                self.call("Input.dispatchKeyEvent", params).await?;
            }
            InputEvent::Text { text } => {
                self.call("Input.insertText", json!({ "text": text })).await?;
            }
            InputEvent::Pick { index } => {
                let object = self.open_list.lock().unwrap_or_else(|p| p.into_inner()).take();
                if let Some(object) = object {
                    self.call_on(&object, SELECT_CHOOSE, json!([{ "value": index }])).await?;
                }
            }
            InputEvent::Copy => {
                let result = self
                    .call(
                        "Runtime.evaluate",
                        json!({ "expression": "String(getSelection() || '')", "returnByValue": true }),
                    )
                    .await?;
                return Ok(Some(json!({ "copied": result["result"]["value"] })));
            }
        }
        Ok(None)
    }

    pub async fn navigate(&self, url: &str) -> Result<(), String> {
        let result = self.call("Page.navigate", json!({ "url": url })).await?;
        match result.get("errorText").and_then(Value::as_str) {
            Some(problem) => Err(format!("cannot open {url}: {problem}")),
            None => Ok(()),
        }
    }

    pub async fn reload(&self) -> Result<(), String> {
        self.call("Page.reload", json!({})).await.map(|_| ())
    }

    /// `-1` goes back, `1` forward.
    pub async fn history(&self, step: i64) -> Result<(), String> {
        let history = self.call("Page.getNavigationHistory", json!({})).await?;
        let index = history["currentIndex"].as_i64().unwrap_or(0) + step;
        let entry = usize::try_from(index).ok().and_then(|i| history["entries"].get(i));
        if let Some(id) = entry.and_then(|e| e["id"].as_i64()) {
            self.call("Page.navigateToHistoryEntry", json!({ "entryId": id })).await?;
        }
        Ok(())
    }

    /// Close a window that the page opened. The page itself stays.
    pub async fn close_popup(&self) -> Result<(), String> {
        if self.info().popup {
            match self.call("Page.close", json!({})).await {
                Err(e) if e != PAGE_CHANGED => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    /// Give the browser window the size of the panel, so that the page is laid
    /// out for it and the text stays sharp.
    pub async fn fit(&self, width: u32, height: u32) -> Result<(), String> {
        let (width, height) = (width.clamp(360, 1800), height.clamp(320, 1400));
        {
            let fitted = self.fitted.lock().unwrap_or_else(|p| p.into_inner());
            if *fitted == Some((width, height)) {
                return Ok(());
            }
        }
        let frame = self
            .call(
                "Runtime.evaluate",
                json!({ "expression": "[outerWidth - innerWidth, outerHeight - innerHeight]", "returnByValue": true }),
            )
            .await?;
        let extra = |i: usize| frame["result"]["value"][i].as_i64().unwrap_or(0).clamp(0, 300);
        let window = self.call("Browser.getWindowForTarget", json!({})).await?;
        self.call(
            "Browser.setWindowBounds",
            json!({
                "windowId": window["windowId"],
                "bounds": {
                    "width": i64::from(width) + extra(0),
                    "height": i64::from(height) + extra(1)
                }
            }),
        )
        .await?;
        *self.fitted.lock().unwrap_or_else(|p| p.into_inner()) = Some((width, height));
        Ok(())
    }
}

enum Waiting {
    Reply(oneshot::Sender<Result<Value, String>>),
    Size,
    Picture,
}

enum Next {
    /// Show the window that the page just opened.
    Popup(String),
    Reconnect,
    End,
}

struct Worker {
    browser: Arc<BrowserAdapter>,
    root: String,
    calls: mpsc::UnboundedReceiver<Call>,
    pictures: watch::Sender<Option<Arc<Picture>>>,
    info: watch::Sender<PageInfo>,
    last_used: Arc<Mutex<Instant>>,
}

impl Worker {
    async fn run(mut self) {
        // The page and the windows it opened; the last one is shown.
        let mut windows = vec![self.root.clone()];
        let mut failures = 0;
        while let Some(current) = windows.last().cloned() {
            match self.browser.connect(&current).await {
                Ok(client) => {
                    failures = 0;
                    match self.show(client, &current, &windows).await {
                        Next::Popup(id) => windows.push(id),
                        Next::Reconnect => tokio::time::sleep(Duration::from_millis(150)).await,
                        Next::End => return,
                    }
                }
                Err(ComputerError::TabNotFound(_)) => {
                    windows.pop();
                }
                Err(_) => {
                    failures += 1;
                    if failures > 10 {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        }
    }

    fn publish(&self, data: &Value, (width, height): (f64, f64)) -> bool {
        let jpeg = data
            .as_str()
            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok());
        let Some(jpeg) = jpeg else { return false };
        self.pictures.send_replace(Some(Arc::new(Picture {
            number: NEXT_PICTURE.fetch_add(1, Ordering::SeqCst),
            jpeg,
            width,
            height,
        })));
        true
    }

    async fn show(&mut self, mut client: CdpClient, current: &str, windows: &[String]) -> Next {
        let setup = [
            ("Page.enable", json!({})),
            // The window never has the real focus; without this the cursor and
            // some sign-in forms do not work.
            ("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })),
            (
                "Page.startScreencast",
                json!({ "format": "jpeg", "quality": 75, "maxWidth": 1800, "maxHeight": 1600, "everyNthFrame": 1 }),
            ),
        ];
        for (method, params) in setup {
            if client.send(method, params).await.is_err() {
                return Next::Reconnect;
            }
        }
        let mut waiting: HashMap<u64, Waiting> = HashMap::new();
        if let Ok(id) = client.send("Page.getLayoutMetrics", json!({})).await {
            waiting.insert(id, Waiting::Size);
        }
        self.info.send_modify(|info| {
            info.tab_id = current.to_string();
            info.popup = windows.len() > 1;
        });
        let mut size = (1280.0, 800.0);
        let mut has_picture = false;
        let mut tick = tokio::time::interval(Duration::from_millis(600));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                message = client.next_message() => {
                    let Ok(message) = message else { return Next::Reconnect };
                    if let Some(id) = message["id"].as_u64() {
                        let result = match message.get("error") {
                            Some(e) => Err(e["message"].as_str().unwrap_or("the page refused").to_string()),
                            None => Ok(message["result"].clone()),
                        };
                        match (waiting.remove(&id), result) {
                            (Some(Waiting::Reply(reply)), result) => {
                                let _ = reply.send(result);
                            }
                            (Some(Waiting::Size), Ok(result)) => {
                                let area = &result["cssVisualViewport"];
                                if let (Some(w), Some(h)) = (area["clientWidth"].as_f64(), area["clientHeight"].as_f64()) {
                                    size = (w, h);
                                }
                            }
                            (Some(Waiting::Picture), Ok(result)) if !has_picture => {
                                has_picture = self.publish(&result["data"], size);
                            }
                            _ => {}
                        }
                        continue;
                    }
                    let params = &message["params"];
                    match message["method"].as_str() {
                        Some("Page.screencastFrame") => {
                            let session = params["sessionId"].clone();
                            if client.send("Page.screencastFrameAck", json!({ "sessionId": session })).await.is_err() {
                                return Next::Reconnect;
                            }
                            let area = &params["metadata"];
                            if let (Some(w), Some(h)) = (area["deviceWidth"].as_f64(), area["deviceHeight"].as_f64()) {
                                size = (w, h);
                            }
                            has_picture |= self.publish(&params["data"], size);
                        }
                        Some("Page.javascriptDialogOpening") => {
                            // It is not in the picture either. Questions get the
                            // answer that changes nothing.
                            let accept = matches!(params["type"].as_str(), Some("alert" | "beforeunload"));
                            let _ = client.send("Page.handleJavaScriptDialog", json!({ "accept": accept })).await;
                        }
                        _ => {}
                    }
                }
                call = self.calls.recv() => {
                    let Some(call) = call else { return Next::End };
                    match client.send(&call.method, call.params).await {
                        Ok(id) => {
                            waiting.insert(id, Waiting::Reply(call.reply));
                        }
                        Err(_) => return Next::Reconnect,
                    }
                }
                _ = tick.tick() => {
                    let idle = self.last_used.lock().unwrap_or_else(|p| p.into_inner()).elapsed();
                    if idle > IDLE_LIMIT {
                        return Next::End;
                    }
                    if !has_picture && !waiting.values().any(|w| matches!(w, Waiting::Picture)) {
                        // A page that stands still may never send a first picture.
                        if let Ok(id) = client.send("Page.captureScreenshot", json!({ "format": "jpeg", "quality": 75 })).await {
                            waiting.insert(id, Waiting::Picture);
                        }
                    }
                    let Ok(tabs) = self.browser.windows_of(&self.root).await else { continue };
                    if let Some(tab) = tabs.iter().find(|t| t.id == current) {
                        self.info.send_if_modified(|info| {
                            let changed = info.url != tab.url || info.title != tab.title;
                            info.url.clone_from(&tab.url);
                            info.title.clone_from(&tab.title);
                            changed
                        });
                    }
                    if let Some(new) = tabs.iter().find(|t| !windows.contains(&t.id)) {
                        return Next::Popup(new.id.clone());
                    }
                }
            }
        }
    }
}
