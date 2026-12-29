//! Minimal Chrome DevTools Protocol client over a raw WebSocket.
//!
//! No chromedriver / puppeteer dependency: we speak JSON-RPC directly to the
//! page target WebSocket exposed by Chrome's remote debugging port.

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

const CALL_TIMEOUT: Duration = Duration::from_secs(30);

pub struct CdpClient {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl CdpClient {
    pub async fn connect(ws_url: &str) -> Result<Self, String> {
        let (ws, _response) = tokio::time::timeout(Duration::from_secs(10), connect_async(ws_url))
            .await
            .map_err(|_| "timed out connecting to the DevTools WebSocket".to_string())?
            .map_err(|e| format!("DevTools WebSocket connection failed: {e}"))?;
        Ok(Self { ws, next_id: 1 })
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match tokio::time::timeout(CALL_TIMEOUT, self.call_inner(method, params)).await {
            Ok(result) => result,
            Err(_) => Err(format!("CDP command {method} timed out")),
        }
    }

    /// Send a command without waiting for its result, which arrives later as a
    /// message with the returned id.
    pub async fn send(&mut self, method: &str, params: Value) -> Result<u64, String> {
        let id = self.next_id;
        self.next_id += 1;
        let payload = json!({ "id": id, "method": method, "params": params });
        self.ws
            .send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| format!("failed to send CDP command {method}: {e}"))?;
        Ok(id)
    }

    /// The next result or event. Dropping the future loses nothing.
    pub async fn next_message(&mut self) -> Result<Value, String> {
        loop {
            match self.ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    if let Ok(value) = serde_json::from_str(&text.to_string()) {
                        return Ok(value);
                    }
                }
                Some(Ok(Message::Close(_))) | None => return Err("DevTools connection closed".into()),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(format!("DevTools read error: {e}")),
            }
        }
    }

    async fn call_inner(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.send(method, params).await?;
        loop {
            let message = self
                .ws
                .next()
                .await
                .ok_or_else(|| format!("DevTools connection closed while waiting for {method}"))?
                .map_err(|e| format!("DevTools read error while waiting for {method}: {e}"))?;
            match message {
                Message::Text(text) => {
                    let text = text.to_string();
                    let Ok(value) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if value.get("id").and_then(|v| v.as_u64()) == Some(id) {
                        if let Some(error) = value.get("error") {
                            let message = error
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("unknown CDP error");
                            return Err(format!("CDP {method} failed: {message}"));
                        }
                        return Ok(value.get("result").cloned().unwrap_or(Value::Null));
                    }
                    // Events (no matching id) are ignored.
                }
                Message::Ping(payload) => {
                    let _ = self.ws.send(Message::Pong(payload)).await;
                }
                Message::Close(frame) => {
                    return Err(format!(
                        "DevTools connection closed while waiting for {method}: {frame:?}"
                    ));
                }
                _ => {}
            }
        }
    }

    /// Evaluate an expression and return its JSON value.
    pub async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                    "replMode": false
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            let text = exception
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(|d| d.as_str())
                .or_else(|| exception.get("text").and_then(|t| t.as_str()))
                .unwrap_or("JavaScript exception");
            return Err(format!("page script error: {}", text.chars().take(300).collect::<String>()));
        }
        let remote = result.get("result").cloned().unwrap_or(Value::Null);
        if remote.get("type").and_then(|t| t.as_str()) == Some("undefined") {
            return Ok(Value::Null);
        }
        Ok(remote.get("value").cloned().unwrap_or(Value::Null))
    }

    /// Evaluate an expression and return the remote object id (for DOM APIs).
    pub async fn evaluate_object_id(&mut self, expression: &str) -> Result<Option<String>, String> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": false,
                    "awaitPromise": true,
                    "userGesture": true
                }),
            )
            .await?;
        if let Some(exception) = result.get("exceptionDetails") {
            return Err(format!("page script error: {}", exception));
        }
        let remote = result.get("result").cloned().unwrap_or(Value::Null);
        if remote.get("subtype").and_then(|s| s.as_str()) == Some("null") {
            return Ok(None);
        }
        Ok(remote
            .get("objectId")
            .and_then(|v| v.as_str())
            .map(str::to_string))
    }

    pub async fn close(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(2), self.ws.close(None)).await;
    }
}
