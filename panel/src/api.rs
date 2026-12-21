//! IPC client. Mirrors the previous panel's contract (panel/src/plugins/http.js):
//! base `/api`, password in the `Authentication` header (memory only,
//! never persisted), envelope `{ Success, Message, Result }`, errors
//! carry the server message + HTTP status.

use serde_json::Value;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestInit, Response};

thread_local! {
    static PASSWORD: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn set_password(password: Option<String>) {
    PASSWORD.with(|p| *p.borrow_mut() = password.filter(|s| !s.is_empty()));
}

/// Current in-memory password (Log WS first-message auth needs it).
pub fn password() -> Option<String> {
    PASSWORD.with(|p| p.borrow().clone())
}

pub fn has_password() -> bool {
    PASSWORD.with(|p| p.borrow().is_some())
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub message: String,
    pub status: Option<u16>,
    pub result: Option<Value>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl ApiError {
    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401)
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

fn js_err(context: &str) -> impl Fn(JsValue) -> ApiError + '_ {
    move |_| ApiError {
        message: context.to_string(),
        status: None,
        result: None,
    }
}

/// One request. `path` is relative to `/api/` (e.g. `bot/xrf`).
/// Returns the envelope `Result` on success.
pub async fn request(method: &str, path: &str, body: Option<Value>) -> ApiResult<Value> {
    let url = format!("/api/{}", path.trim_start_matches('/'));
    let headers = Headers::new().map_err(js_err("headers"))?;
    let _ = headers.set("Accept", "application/json");
    PASSWORD.with(|p| {
        if let Some(password) = p.borrow().as_deref() {
            let _ = headers.set("Authentication", password);
        }
    });
    let init = RequestInit::new();
    init.set_method(method);
    init.set_headers(&headers);
    if let Some(body) = &body {
        let _ = headers.set("Content-Type", "application/json");
        init.set_body(&JsValue::from_str(&body.to_string()));
    }
    let request = Request::new_with_str_and_init(&url, &init).map_err(js_err("request"))?;
    let window = web_sys::window().ok_or_else(|| ApiError {
        message: "no window".into(),
        status: None,
        result: None,
    })?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| ApiError {
            message: "Network Error".into(),
            status: None,
            result: None,
        })?
        .dyn_into()
        .map_err(js_err("response"))?;
    let status = response.status();
    let text_promise = response.text().map_err(js_err("body"))?;
    let text = JsFuture::from(text_promise)
        .await
        .map_err(js_err("body"))?
        .as_string()
        .unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let success = parsed
        .get("Success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if status != 200 || !success {
        let message = parsed
            .get("Message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("HTTP Error {status}"));
        return Err(ApiError {
            message,
            status: Some(status),
            result: parsed.get("Result").cloned(),
        });
    }
    Ok(parsed.get("Result").cloned().unwrap_or(Value::Null))
}

pub async fn get(path: &str) -> ApiResult<Value> {
    request("GET", path, None).await
}

pub async fn post(path: &str, body: Value) -> ApiResult<Value> {
    request("POST", path, Some(body)).await
}

pub async fn del(path: &str) -> ApiResult<Value> {
    request("DELETE", path, None).await
}

/// Bot action (start/stop/pause/resume/input...). The previous panel reads
/// the envelope Message here, not Result.
pub async fn bot_action(bot: &str, action: &str, body: Option<Value>) -> ApiResult<String> {
    // Reuse request() but recover Message: on success the server puts
    // the human text in Message and often null Result, so do a raw
    // call through request_message instead.
    let _ = body;
    request_message("POST", &format!("bot/{}/{}", encode(bot), action), body).await
}

pub async fn request_message(method: &str, path: &str, body: Option<Value>) -> ApiResult<String> {
    // Same transport as request(), but returns Message. Implemented
    // by temporarily treating a successful envelope via a marker:
    // simplest correct route is a second fetch implementation.
    let url = format!("/api/{}", path.trim_start_matches('/'));
    let headers = Headers::new().map_err(js_err("headers"))?;
    let _ = headers.set("Accept", "application/json");
    PASSWORD.with(|p| {
        if let Some(password) = p.borrow().as_deref() {
            let _ = headers.set("Authentication", password);
        }
    });
    let init = RequestInit::new();
    init.set_method(method);
    init.set_headers(&headers);
    if let Some(body) = &body {
        let _ = headers.set("Content-Type", "application/json");
        init.set_body(&JsValue::from_str(&body.to_string()));
    }
    let request = Request::new_with_str_and_init(&url, &init).map_err(js_err("request"))?;
    let window = web_sys::window().ok_or_else(|| ApiError {
        message: "no window".into(),
        status: None,
        result: None,
    })?;
    let response: Response = JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|_| ApiError {
            message: "Network Error".into(),
            status: None,
            result: None,
        })?
        .dyn_into()
        .map_err(js_err("response"))?;
    let status = response.status();
    let text = JsFuture::from(response.text().map_err(js_err("body"))?)
        .await
        .map_err(js_err("body"))?
        .as_string()
        .unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let success = parsed
        .get("Success")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let message = parsed
        .get("Message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if status != 200 || !success {
        return Err(ApiError {
            message: if message.is_empty() {
                format!("HTTP Error {status}")
            } else {
                message
            },
            status: Some(status),
            result: parsed.get("Result").cloned(),
        });
    }
    Ok(message)
}

pub async fn command(command: &str) -> ApiResult<Value> {
    post("command", serde_json::json!({ "Command": command })).await
}

/// Percent-encode one path segment (bot names).
pub fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Auth probe, same mapping as panel/src/utils/getStatus.js.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStatus {
    Authenticated,
    Unauthorized,
    NoIpcPassword,
    Forbidden,
    RateLimited,
    GatewayTimeout,
    NetworkError,
    NotConnected,
}

pub async fn probe_status() -> AuthStatus {
    match get("xrf").await {
        Ok(_) => AuthStatus::Authenticated,
        Err(err) => match err.status {
            Some(401) => {
                if err.message.to_lowercase().contains("no ipc password is set") {
                    AuthStatus::NoIpcPassword
                } else {
                    AuthStatus::Unauthorized
                }
            }
            Some(403) => AuthStatus::Forbidden,
            Some(429) => AuthStatus::RateLimited,
            Some(504) => AuthStatus::GatewayTimeout,
            None => AuthStatus::NetworkError,
            _ => AuthStatus::NotConnected,
        },
    }
}
