//! IPC client. Mirrors the previous panel's contract (panel/src/plugins/http.js):
//! base `/api`, password in the `Authentication` header (memory only,
//! never persisted), envelope `{ Success, Message, Result }`, errors
//! carry the server message + HTTP status.
//!
//! Mock mode (`?mock=1`, set once at startup via [`set_mock_mode`])
//! short-circuits every request here, at the transport layer, so no
//! page action — bot start/stop, config save, restart, command — can
//! reach a real backend while fake data is on screen. Requests fail
//! with [`ApiErrorKind::Mock`] instead of pretending to succeed, so
//! callers do not toast a fake "saved"/"deleted" either.

use serde_json::Value;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{AbortController, Headers, Request, RequestInit, Response};

thread_local! {
    static PASSWORD: RefCell<Option<String>> = const { RefCell::new(None) };
    static MOCK_MODE: RefCell<bool> = const { RefCell::new(false) };
}

/// Enable/disable mock mode. Called once from `main` after the
/// strict `?mock=1` check; nothing else should toggle it.
pub fn set_mock_mode(enabled: bool) {
    MOCK_MODE.with(|m| *m.borrow_mut() = enabled);
    if enabled {
        // A mock session must never carry a real credential.
        set_password(None);
    }
}

pub fn mock_mode() -> bool {
    MOCK_MODE.with(|m| *m.borrow())
}

pub fn set_password(password: Option<String>) {
    if mock_mode() && password.is_some() {
        return;
    }
    PASSWORD.with(|p| *p.borrow_mut() = password.filter(|s| !s.is_empty()));
}

/// Current in-memory password (Log WS first-message auth needs it).
pub fn password() -> Option<String> {
    if mock_mode() {
        return None;
    }
    PASSWORD.with(|p| p.borrow().clone())
}

pub fn has_password() -> bool {
    !mock_mode() && PASSWORD.with(|p| p.borrow().is_some())
}

/// Why a request failed, beyond the human message. Polling uses this
/// to tell a timeout/malformed payload (keep last good data, back
/// off) apart from an auth failure (drop to the login page).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// Server answered with an error envelope / HTTP error status.
    Http,
    /// Fetch itself failed (offline, DNS, connection reset).
    Network,
    /// The per-request timeout aborted the fetch.
    Timeout,
    /// Body was not a well-formed `{ Success, Message, Result }`
    /// envelope, or the request path itself was invalid.
    Malformed,
    /// Mock mode: the request was never sent.
    Mock,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub message: String,
    pub status: Option<u16>,
    pub result: Option<Value>,
    pub kind: ApiErrorKind,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl ApiError {
    fn new(message: impl Into<String>, kind: ApiErrorKind) -> ApiError {
        ApiError {
            message: message.into(),
            status: None,
            result: None,
            kind,
        }
    }

    fn mock() -> ApiError {
        ApiError::new(
            "Mock mode — no request was sent to XRFarm.",
            ApiErrorKind::Mock,
        )
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401)
    }

    pub fn is_mock(&self) -> bool {
        self.kind == ApiErrorKind::Mock
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

fn js_err(context: &str) -> impl Fn(JsValue) -> ApiError + '_ {
    move |_| ApiError::new(context.to_string(), ApiErrorKind::Network)
}

struct Envelope {
    message: String,
    result: Value,
}

/// Reject paths that could escape the `/api/` base (absolute URLs,
/// protocol-relative, backslashes, `..` segments, control chars).
/// Bot names arrive percent-encoded, so legitimate paths never
/// contain these.
fn validate_path(path: &str) -> ApiResult<String> {
    let path = path.trim_start_matches('/');
    let invalid = path.is_empty()
        || path.contains("://")
        || path.contains('\\')
        || path.chars().any(|c| c.is_control() || c == ' ')
        || path
            .split(['/', '?'])
            .any(|segment| segment == ".." || segment == ".");
    if invalid {
        return Err(ApiError::new(
            "Invalid request path.",
            ApiErrorKind::Malformed,
        ));
    }
    Ok(format!("/api/{path}"))
}

/// One request. `path` is relative to `/api/` (e.g. `bot/xrf`).
/// `timeout_ms` aborts the fetch (headers + body) after that long;
/// polling passes a timeout so a hung connection cannot wedge the
/// single-flight poller, while long actions (bot creation waiting
/// for Steam approval) pass `None` via [`request`].
async fn transport(
    method: &str,
    path: &str,
    body: Option<Value>,
    timeout_ms: Option<i32>,
) -> ApiResult<Envelope> {
    if mock_mode() {
        return Err(ApiError::mock());
    }
    let url = validate_path(path)?;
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
    let window = web_sys::window().ok_or_else(|| {
        ApiError::new("no window", ApiErrorKind::Network)
    })?;

    // AbortController + timer for the timeout. The closure lives
    // until the request settles and the timer is cleared, so nothing
    // is forgotten/leaked per request.
    let controller = match timeout_ms {
        Some(_) => AbortController::new().ok(),
        None => None,
    };
    let mut timer: Option<i32> = None;
    let mut abort_closure: Option<Closure<dyn FnMut()>> = None;
    if let (Some(controller), Some(timeout_ms)) = (&controller, timeout_ms) {
        init.set_signal(Some(&controller.signal()));
        let controller = controller.clone();
        let closure = Closure::wrap(Box::new(move || controller.abort())
            as Box<dyn FnMut()>);
        timer = window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                closure.as_ref().unchecked_ref(),
                timeout_ms.max(1),
            )
            .ok();
        abort_closure = Some(closure);
    }
    let timed_out = |controller: &Option<AbortController>| {
        controller
            .as_ref()
            .map(|c| c.signal().aborted())
            .unwrap_or(false)
    };

    let outcome = async {
        let request =
            Request::new_with_str_and_init(&url, &init).map_err(js_err("request"))?;
        let response: Response = JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|_| {
                if timed_out(&controller) {
                    ApiError::new("Request timed out.", ApiErrorKind::Timeout)
                } else {
                    ApiError::new("Network Error", ApiErrorKind::Network)
                }
            })?
            .dyn_into()
            .map_err(js_err("response"))?;
        let status = response.status();
        let text = JsFuture::from(response.text().map_err(js_err("body"))?)
            .await
            .map_err(|_| {
                if timed_out(&controller) {
                    ApiError::new("Request timed out.", ApiErrorKind::Timeout)
                } else {
                    ApiError::new("Network Error", ApiErrorKind::Network)
                }
            })?
            .as_string()
            .unwrap_or_default();
        parse_envelope(status, &text)
    }
    .await;

    if let Some(timer) = timer {
        window.clear_timeout_with_handle(timer);
    }
    drop(abort_closure);
    outcome
}

/// Validate the `{ Success, Message, Result }` envelope. A body that
/// is not JSON, not an object, or has no boolean `Success` is
/// malformed — never silently treated as an empty success.
fn parse_envelope(status: u16, text: &str) -> ApiResult<Envelope> {
    let parsed: Value = serde_json::from_str(text).map_err(|_| ApiError {
        message: "Malformed response from XRFarm.".into(),
        status: Some(status),
        result: None,
        kind: ApiErrorKind::Malformed,
    })?;
    let Some(success) = parsed.get("Success").and_then(Value::as_bool) else {
        return Err(ApiError {
            message: "Malformed response from XRFarm.".into(),
            status: Some(status),
            result: None,
            kind: ApiErrorKind::Malformed,
        });
    };
    if let Some(message) = parsed.get("Message") {
        if !message.is_null() && !message.is_string() {
            return Err(ApiError {
                message: "Malformed response from XRFarm.".into(),
                status: Some(status),
                result: None,
                kind: ApiErrorKind::Malformed,
            });
        }
    }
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
            kind: ApiErrorKind::Http,
        });
    }
    Ok(Envelope {
        message,
        result: parsed.get("Result").cloned().unwrap_or(Value::Null),
    })
}

/// One request, no timeout. Returns the envelope `Result`.
pub async fn request(method: &str, path: &str, body: Option<Value>) -> ApiResult<Value> {
    Ok(transport(method, path, body, None).await?.result)
}

/// One request aborted after `timeout_ms`. Returns the envelope
/// `Result`. Polling and other must-not-hang reads use this.
pub async fn request_with_timeout(
    method: &str,
    path: &str,
    body: Option<Value>,
    timeout_ms: i32,
) -> ApiResult<Value> {
    Ok(transport(method, path, body, Some(timeout_ms)).await?.result)
}

pub async fn get(path: &str) -> ApiResult<Value> {
    request("GET", path, None).await
}

pub async fn get_with_timeout(path: &str, timeout_ms: i32) -> ApiResult<Value> {
    request_with_timeout("GET", path, None, timeout_ms).await
}

pub async fn post(path: &str, body: Value) -> ApiResult<Value> {
    request("POST", path, Some(body)).await
}

pub async fn post_with_timeout(
    path: &str,
    body: Value,
    timeout_ms: i32,
) -> ApiResult<Value> {
    request_with_timeout("POST", path, Some(body), timeout_ms).await
}

pub async fn del(path: &str) -> ApiResult<Value> {
    request("DELETE", path, None).await
}

/// Bot action (start/stop/pause/resume/input...). The previous panel
/// reads the envelope Message here, not Result. In mock mode this is
/// a no-op that reports itself instead of sending anything.
pub async fn bot_action(bot: &str, action: &str, body: Option<Value>) -> ApiResult<String> {
    if mock_mode() {
        return Ok("Mock mode — no action was sent.".to_string());
    }
    request_message("POST", &format!("bot/{}/{}", encode(bot), action), body).await
}

/// Same transport as [`request`], but returns the envelope Message.
pub async fn request_message(
    method: &str,
    path: &str,
    body: Option<Value>,
) -> ApiResult<String> {
    Ok(transport(method, path, body, None).await?.message)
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
    if mock_mode() {
        return AuthStatus::Authenticated;
    }
    match get_with_timeout("xrf", 8_000).await {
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
