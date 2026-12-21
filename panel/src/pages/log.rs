//! Log page: history from `GET nlog/file`, then the live stream
//! over `WS /api/nlog`. Browsers cannot set headers on a
//! WebSocket, so the IPC password goes in the first message
//! (`{"type":"auth","password":…}`); the server streams nothing
//! until it verifies, answers `{"type":"ping"}` with the plain
//! text `pong` only inside the authenticated loop, and closes a
//! rejected auth with code 4401. Log frames are
//! `{"Result":"yyyy-MM-dd HH:MM:SS|process|level|logger|text"}`.

use crate::api::{self, AuthStatus};
use crate::state::{use_app, AppState};
use crate::ui;
use leptos::prelude::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use wasm_bindgen::prelude::*;

/// Live lines are capped so a long-lived tab cannot grow without
/// bound; older history stays available via Load previous.
const MAX_LINES: usize = 2000;
/// Automatic reconnects are bounded; after this many failed
/// attempts the page stays disconnected with a Retry button.
const MAX_RECONNECT_ATTEMPTS: u32 = 8;
const PING_INTERVAL_MS: i32 = 20_000;
const WATCHDOG_TIMEOUT_MS: f64 = 55_000.0;
const HANDSHAKE_TIMEOUT_MS: i32 = 10_000;

#[derive(Debug, Clone, PartialEq)]
struct LogEntry {
    id: u64,
    raw: String,
    time: Option<String>,
    process: Option<String>,
    level: String,
    /// Precomputed once at parse: filtering/counting used to
    /// lowercase every level and raw line on every append.
    category: &'static str,
    search_text: String,
    logger: Option<String>,
    text: String,
}

fn level_category(level: &str) -> &'static str {
    match level.to_lowercase().as_str() {
        "info" | "information" => "Info",
        "warn" | "warning" => "Warn",
        "error" | "fatal" => "Error",
        "debug" | "trace" => "Debug",
        _ => "Other",
    }
}

/// The backend wraps timestamped lines as level Info, so a line
/// that is really about an error would render plain. Promote the
/// level when an early token says so.
fn detect_level(text: &str) -> Option<&'static str> {
    for token in text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .take(6)
    {
        match token.to_ascii_uppercase().as_str() {
            "ERROR" | "FATAL" => return Some("Error"),
            "WARN" | "WARNING" => return Some("Warn"),
            "DEBUG" | "TRACE" => return Some("Debug"),
            _ => {}
        }
    }
    None
}

fn parse_entry(id: u64, raw: String) -> LogEntry {
    let mut parts = raw.splitn(5, '|');
    let (time, process, level, logger, text) = (
        parts.next().unwrap_or_default(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    );
    let looks_like_time = time.len() == 19
        && time.as_bytes()[4] == b'-'
        && time.as_bytes()[7] == b'-'
        && time.as_bytes()[10] == b' '
        && time.as_bytes()[13] == b':'
        && time.as_bytes()[16] == b':';
    if looks_like_time {
        if let (Some(process), Some(level), Some(logger), Some(text)) =
            (process, level, logger, text)
        {
            if !process.is_empty() && !level.is_empty() && !logger.is_empty() {
                let level = if level_category(level) == "Info" {
                    detect_level(text).unwrap_or(level)
                } else {
                    level
                };
                return LogEntry {
                    id,
                    search_text: raw.to_lowercase(),
                    raw: raw.clone(),
                    time: Some(time.to_string()),
                    process: Some(process.to_string()),
                    category: level_category(level),
                    level: level.to_string(),
                    logger: Some(logger.to_string()),
                    text: text.to_string(),
                };
            }
        }
    }
    let level = detect_level(&raw).unwrap_or("Info");
    LogEntry {
        id,
        search_text: raw.to_lowercase(),
        level: level.to_string(),
        category: level_category(level),
        text: raw.clone(),
        raw,
        time: None,
        process: None,
        logger: None,
    }
}

/// `time` is "yyyy-MM-dd HH:MM:SS"; formats mirror the Vue
/// logTimestamp setting without a Date parse.
fn format_time(time: &str, format: &str) -> String {
    let (date, clock) = time.split_once(' ').unwrap_or(("", time));
    let mut date_parts = date.split('-');
    let (year, month, day) = (
        date_parts.next().unwrap_or_default(),
        date_parts.next().unwrap_or_default(),
        date_parts.next().unwrap_or_default(),
    );
    let short_year = year.get(2..).unwrap_or(year);
    let us_clock = |clock: &str| {
        let hour: u32 = clock.get(0..2).and_then(|h| h.parse().ok()).unwrap_or(0);
        let suffix = if hour >= 12 { "PM" } else { "AM" };
        let hour12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        format!("{hour12}:{} {suffix}", clock.get(3..).unwrap_or_default())
    };
    match format {
        "timeOnlyUs" => us_clock(clock),
        "timeDateEu" => format!("{day}.{month}.{short_year} {clock}"),
        "timeDateUs" => format!("{month}/{day}/{short_year} {}", us_clock(clock)),
        "timeDateLocale" => time.to_string(),
        // timeOnlyEu / timeOnlyLocale / anything else
        _ => clock.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conn {
    Connecting,
    Connected,
    Disconnected,
    AuthError,
    Mock,
}

impl Conn {
    fn text(self) -> &'static str {
        match self {
            Conn::Connecting => "Connecting…",
            Conn::Connected => "Live",
            Conn::Disconnected => "Disconnected — reconnecting…",
            Conn::AuthError => "Log connection rejected (authentication)",
            Conn::Mock => "Mock mode — live log is offline",
        }
    }
    fn color(self) -> &'static str {
        match self {
            Conn::Connecting => "#f59e0b",
            Conn::Connected => "#22c55e",
            Conn::Disconnected | Conn::AuthError => "#ef4444",
            Conn::Mock => "#f59e0b",
        }
    }
}

#[derive(Clone, Copy)]
struct Ctx {
    app: AppState,
    lines: RwSignal<Vec<LogEntry>>,
    conn: RwSignal<Conn>,
    follow: RwSignal<bool>,
    new_count: RwSignal<u64>,
    next_id: StoredValue<u64>,
    /// Live lines waiting for the coalesced flush: a burst used
    /// to re-filter/re-render the whole list per line (O(n^2)).
    pending: StoredValue<Vec<String>>,
    flush_scheduled: StoredValue<bool>,
}

impl Ctx {
    fn make_entry(&self, raw: String) -> LogEntry {
        let id = self.next_id.get_value();
        self.next_id.set_value(id + 1);
        parse_entry(id, raw)
    }

    fn append(&self, raw: String) {
        let scheduled = self
            .pending
            .try_update_value(|pending| {
                pending.push(raw);
                self.flush_scheduled.try_get_value().unwrap_or(false)
            })
            .unwrap_or(true);
        if scheduled {
            return;
        }
        let _ = self.flush_scheduled.try_set_value(true);
        let ctx = *self;
        set_timeout(
            move || ctx.flush_pending(),
            std::time::Duration::from_millis(50),
        );
    }

    fn flush_pending(&self) {
        let _ = self.flush_scheduled.try_set_value(false);
        let Some(batch) = self.pending.try_update_value(std::mem::take) else {
            return;
        };
        if batch.is_empty() {
            return;
        }
        let count = batch.len() as u64;
        let entries: Vec<LogEntry> = batch.into_iter().map(|raw| self.make_entry(raw)).collect();
        let _ = self.lines.try_update(|list| {
            list.extend(entries);
            // Drain in chunks so the front-shift is amortised
            // instead of O(n) on every line past the cap.
            if list.len() > MAX_LINES + 500 {
                let excess = list.len() - MAX_LINES;
                list.drain(0..excess);
            }
        });
        if self.follow.try_get_untracked() == Some(false) {
            let _ = self.new_count.try_update(|total| *total += count);
        }
    }

    fn clear_pending(&self) {
        let _ = self.pending.try_update_value(|pending| pending.clear());
    }
}

struct WsInner {
    ws: Option<web_sys::WebSocket>,
    closures: Vec<Box<dyn std::any::Any>>,
    generation: u64,
    destroyed: bool,
    attempts: u32,
    delay_ms: i32,
    auth_proven: bool,
    last_seen_ms: f64,
    reconnect_handle: Option<i32>,
    handshake_handle: Option<i32>,
    stable_handle: Option<i32>,
    ping_handle: Option<i32>,
    watchdog_handle: Option<i32>,
}

type Shared = Rc<RefCell<WsInner>>;

fn window() -> Option<web_sys::Window> {
    web_sys::window()
}

fn clear_timeout(handle: &mut Option<i32>) {
    if let (Some(id), Some(window)) = (handle.take(), window()) {
        window.clear_timeout_with_handle(id);
    }
}

fn clear_interval(handle: &mut Option<i32>) {
    if let (Some(id), Some(window)) = (handle.take(), window()) {
        window.clear_interval_with_handle(id);
    }
}

fn set_timeout_once<F: FnOnce() + 'static>(ms: i32, callback: F) -> Option<i32> {
    let window = window()?;
    let js_callback = Closure::once_into_js(callback);
    window
        .set_timeout_with_callback_and_timeout_and_arguments_0(js_callback.unchecked_ref(), ms)
        .ok()
}

/// Null the handlers before closing so a deliberate close never
/// runs the reconnect path.
fn close_socket(inner: &mut WsInner) {
    if let Some(ws) = inner.ws.take() {
        ws.set_onopen(None);
        ws.set_onmessage(None);
        ws.set_onclose(None);
        ws.set_onerror(None);
        let _ = ws.close();
    }
}

fn stop_heartbeat(inner: &mut WsInner) {
    clear_interval(&mut inner.ping_handle);
    clear_interval(&mut inner.watchdog_handle);
}

fn prove_auth(ctx: Ctx, shared: &Shared, generation: u64) {
    let mut inner = shared.borrow_mut();
    if inner.destroyed || inner.generation != generation || inner.auth_proven {
        return;
    }
    inner.auth_proven = true;
    clear_timeout(&mut inner.handshake_handle);
    let _ = ctx.conn.try_set(Conn::Connected);
    // Backoff resets only after the authenticated socket has
    // stayed up a while: resetting on open let a socket that dies
    // ~1s in reconnect at the minimum delay forever.
    clear_timeout(&mut inner.stable_handle);
    let shared_stable = shared.clone();
    inner.stable_handle = set_timeout_once(10_000, move || {
        let mut inner = shared_stable.borrow_mut();
        inner.stable_handle = None;
        if !inner.destroyed && inner.generation == generation && inner.auth_proven {
            inner.delay_ms = 1000;
            inner.attempts = 0;
        }
    });
}

fn handle_close(ctx: Ctx, shared: &Shared, generation: u64, code: u16) {
    let schedule = {
        let mut inner = shared.borrow_mut();
        if inner.destroyed || inner.generation != generation {
            return;
        }
        clear_timeout(&mut inner.handshake_handle);
        clear_timeout(&mut inner.stable_handle);
        stop_heartbeat(&mut inner);
        inner.auth_proven = false;
        inner.ws = None;
        if code == 4401 {
            // Auth rejected (wrong/changed password or banned):
            // reconnecting would rack up failed-auth counts.
            // Re-check status so the router returns to Setup.
            let _ = ctx.conn.try_set(Conn::AuthError);
            let app = ctx.app;
            leptos::task::spawn_local(async move {
                let status = api::probe_status().await;
                if status != AuthStatus::Authenticated {
                    app.auth.set(Some(status));
                }
            });
            return;
        }
        let _ = ctx.conn.try_set(Conn::Disconnected);
        inner.attempts += 1;
        if inner.attempts > MAX_RECONNECT_ATTEMPTS {
            return;
        }
        let delay = inner.delay_ms;
        inner.delay_ms = (inner.delay_ms * 2).min(30_000);
        delay
    };
    let shared_retry = shared.clone();
    let handle = set_timeout_once(schedule, move || {
        {
            let mut inner = shared_retry.borrow_mut();
            inner.reconnect_handle = None;
            if inner.destroyed {
                return;
            }
        }
        connect(ctx, &shared_retry);
    });
    shared.borrow_mut().reconnect_handle = handle;
}

fn connect(ctx: Ctx, shared: &Shared) {
    // Mock mode is truly offline: no WebSocket is ever opened.
    if api::mock_mode() {
        let _ = ctx.conn.try_set(Conn::Mock);
        return;
    }
    let generation = {
        let mut inner = shared.borrow_mut();
        if inner.destroyed {
            return;
        }
        clear_timeout(&mut inner.reconnect_handle);
        clear_timeout(&mut inner.handshake_handle);
        clear_timeout(&mut inner.stable_handle);
        stop_heartbeat(&mut inner);
        close_socket(&mut inner);
        // Previous socket's closures are dead once its handlers
        // are nulled; drop them here, never inside a callback.
        inner.closures.clear();
        inner.generation += 1;
        inner.auth_proven = false;
        inner.last_seen_ms = js_sys::Date::now();
        inner.generation
    };
    let _ = ctx.conn.try_set(Conn::Connecting);

    let Some(window) = window() else { return };
    let location = window.location();
    let protocol = location.protocol().unwrap_or_else(|_| "http:".into());
    let host = location.host().unwrap_or_default();
    let scheme = if protocol == "https:" { "wss" } else { "ws" };
    // No password in the URL: query strings land in proxy and
    // server logs. It goes in the first message after upgrade.
    let url = format!("{scheme}://{host}/api/nlog");
    let Ok(ws) = web_sys::WebSocket::new(&url) else {
        handle_close(ctx, shared, generation, 1006);
        return;
    };

    let mut closures: Vec<Box<dyn std::any::Any>> = Vec::new();

    // Handshake bound: a proxy that accepts but never completes
    // the upgrade/auth would otherwise sit "Connecting" forever.
    {
        let shared_handshake = shared.clone();
        let handle = set_timeout_once(HANDSHAKE_TIMEOUT_MS, move || {
            let stuck = {
                let mut inner = shared_handshake.borrow_mut();
                inner.handshake_handle = None;
                if inner.destroyed || inner.generation != generation || inner.auth_proven {
                    false
                } else {
                    close_socket(&mut inner);
                    true
                }
            };
            if stuck {
                handle_close(ctx, &shared_handshake, generation, 1006);
            }
        });
        shared.borrow_mut().handshake_handle = handle;
    }

    {
        let shared_open = shared.clone();
        let ws_open = ws.clone();
        let on_open = Closure::wrap(Box::new(move || {
            {
                let mut inner = shared_open.borrow_mut();
                if inner.destroyed || inner.generation != generation {
                    return;
                }
                inner.last_seen_ms = js_sys::Date::now();
            }
            // Not "Live" yet: the upgrade succeeding says nothing
            // about the password. The server sends no auth-ok
            // frame; it answers a ping with "pong" only inside
            // the authenticated loop, so an immediate ping behind
            // the auth message is the auth proof.
            let auth = json!({ "type": "auth", "password": api::password() });
            let _ = ws_open.send_with_str(&auth.to_string());
            let _ = ws_open.send_with_str(&json!({ "type": "ping" }).to_string());
            start_heartbeat(ctx, &shared_open, generation, &ws_open);
        }) as Box<dyn FnMut()>);
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        closures.push(Box::new(on_open));
    }

    {
        let shared_message = shared.clone();
        let on_message = Closure::wrap(Box::new(move |event: web_sys::MessageEvent| {
            {
                let mut inner = shared_message.borrow_mut();
                if inner.destroyed || inner.generation != generation {
                    return;
                }
                inner.last_seen_ms = js_sys::Date::now();
            }
            let Some(data) = event.data().as_string() else {
                return;
            };
            if data == "pong" {
                prove_auth(ctx, &shared_message, generation);
                return;
            }
            let Ok(frame) = serde_json::from_str::<Value>(&data) else {
                return;
            };
            // Control frames are not log lines.
            let Some(line) = frame.get("Result").and_then(Value::as_str) else {
                return;
            };
            // A log line only streams after auth, so it proves
            // it too (covers a pong that raced a log burst).
            prove_auth(ctx, &shared_message, generation);
            ctx.append(line.to_string());
        }) as Box<dyn FnMut(web_sys::MessageEvent)>);
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        closures.push(Box::new(on_message));
    }

    {
        let shared_close = shared.clone();
        let on_close = Closure::wrap(Box::new(move |event: web_sys::CloseEvent| {
            handle_close(ctx, &shared_close, generation, event.code());
        }) as Box<dyn FnMut(web_sys::CloseEvent)>);
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        closures.push(Box::new(on_close));
    }

    {
        let shared_error = shared.clone();
        let on_error = Closure::wrap(Box::new(move |_: web_sys::Event| {
            // The close event that follows owns reconnect/backoff;
            // just stop claiming the log is live.
            let inner = shared_error.borrow();
            if !inner.destroyed
                && inner.generation == generation
                && ctx.conn.try_get_untracked() == Some(Conn::Connected)
            {
                let _ = ctx.conn.try_set(Conn::Disconnected);
            }
        }) as Box<dyn FnMut(web_sys::Event)>);
        ws.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        closures.push(Box::new(on_error));
    }

    let mut inner = shared.borrow_mut();
    inner.ws = Some(ws);
    inner.closures = closures;
}

fn start_heartbeat(ctx: Ctx, shared: &Shared, generation: u64, ws: &web_sys::WebSocket) {
    let Some(window) = window() else { return };
    // Application-level ping/pong: protocol pings are invisible
    // to JS, so only a text pong (or a log line) proves the
    // socket is alive.
    let ws_ping = ws.clone();
    let ping = Closure::wrap(Box::new(move || {
        if ws_ping.ready_state() == web_sys::WebSocket::OPEN {
            let _ = ws_ping.send_with_str(&json!({ "type": "ping" }).to_string());
        }
    }) as Box<dyn FnMut()>);
    let ping_handle = window
        .set_interval_with_callback_and_timeout_and_arguments_0(
            ping.as_ref().unchecked_ref(),
            PING_INTERVAL_MS,
        )
        .ok();

    let shared_watchdog = shared.clone();
    let watchdog = Closure::wrap(Box::new(move || {
        // Timers are throttled while hidden; do not churn
        // reconnects nobody can see.
        let hidden = web_sys::window()
            .and_then(|window| window.document())
            .map(|document| document.hidden())
            .unwrap_or(false);
        if hidden {
            return;
        }
        let dead = {
            let mut inner = shared_watchdog.borrow_mut();
            if inner.destroyed || inner.generation != generation {
                false
            } else if js_sys::Date::now() - inner.last_seen_ms > WATCHDOG_TIMEOUT_MS {
                close_socket(&mut inner);
                true
            } else {
                false
            }
        };
        if dead {
            handle_close(ctx, &shared_watchdog, generation, 1006);
        }
    }) as Box<dyn FnMut()>);
    let watchdog_handle = window
        .set_interval_with_callback_and_timeout_and_arguments_0(
            watchdog.as_ref().unchecked_ref(),
            5000,
        )
        .ok();

    let mut inner = shared.borrow_mut();
    stop_heartbeat(&mut inner);
    inner.ping_handle = ping_handle;
    inner.watchdog_handle = watchdog_handle;
    inner.closures.push(Box::new(ping));
    inner.closures.push(Box::new(watchdog));
}

thread_local! {
    static CLEANUPS: std::cell::RefCell<std::collections::HashMap<u64, std::rc::Rc<std::cell::RefCell<WsInner>>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static NEXT_CLEANUP: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn register_cleanup(shared: std::rc::Rc<std::cell::RefCell<WsInner>>) -> u64 {
    let id = NEXT_CLEANUP.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    });
    CLEANUPS.with(|map| map.borrow_mut().insert(id, shared));
    id
}

fn run_cleanup(id: u64) {
    let shared = CLEANUPS.with(|map| map.borrow_mut().remove(&id));
    if let Some(shared) = shared {
        let mut inner = shared.borrow_mut();
        inner.destroyed = true;
        clear_timeout(&mut inner.reconnect_handle);
        clear_timeout(&mut inner.handshake_handle);
        clear_timeout(&mut inner.stable_handle);
        stop_heartbeat(&mut inner);
        close_socket(&mut inner);
        inner.closures.clear();
    }
}

#[component]
pub fn LogPage() -> impl IntoView {
    let app = use_app();
    let ctx = Ctx {
        app,
        lines: RwSignal::new(Vec::new()),
        conn: RwSignal::new(Conn::Connecting),
        follow: RwSignal::new(true),
        new_count: RwSignal::new(0),
        next_id: StoredValue::new(1),
        pending: StoredValue::new(Vec::new()),
        flush_scheduled: StoredValue::new(false),
    };
    let shared: Shared = Rc::new(RefCell::new(WsInner {
        ws: None,
        closures: Vec::new(),
        generation: 0,
        destroyed: false,
        attempts: 0,
        delay_ms: 1000,
        auth_proven: false,
        last_seen_ms: js_sys::Date::now(),
        reconnect_handle: None,
        handshake_handle: None,
        stable_handle: None,
        ping_handle: None,
        watchdog_handle: None,
    }));

    let last_at = RwSignal::new(Option::<u64>::None);
    let loading = RwSignal::new(false);
    let downloading = RwSignal::new(false);
    let levels = RwSignal::new(vec!["Info", "Warn", "Error", "Debug", "Other"]);
    let search = RwSignal::new(String::new());
    let visible_count = RwSignal::new(400usize);
    let log_ref = NodeRef::<leptos::html::Div>::new();
    let level_counts = Memo::new(move |_| {
        ctx.lines.with(|list| {
            let mut counts = [0usize; 5];
            for entry in list {
                let index = match entry.category {
                    "Info" => 0,
                    "Warn" => 1,
                    "Error" => 2,
                    "Debug" => 3,
                    _ => 4,
                };
                counts[index] += 1;
            }
            counts
        })
    });
    // (total matching, latest visible window): one pass, cloning
    // only the rendered window instead of every matching entry
    // on every append.
    let filtered = Memo::new(move |_| {
        let selected = levels.get();
        let query = search.get().to_lowercase();
        let visible = visible_count.get();
        ctx.lines.with(|list| {
            let mut total = 0usize;
            let mut window: std::collections::VecDeque<LogEntry> =
                std::collections::VecDeque::new();
            for entry in list {
                if selected.contains(&entry.category)
                    && (query.is_empty() || entry.search_text.contains(&query))
                {
                    total += 1;
                    window.push_back(entry.clone());
                    if window.len() > visible {
                        window.pop_front();
                    }
                }
            }
            (total, window.into_iter().collect::<Vec<_>>())
        })
    });
    let layout_format = Memo::new(move |_| {
        (
            app.setting("logInformation", json!(13))
                .as_i64()
                .unwrap_or(13),
            app.setting("logTimestamp", json!("timeOnlyEu"))
                .as_str()
                .unwrap_or("timeOnlyEu")
                .to_string(),
        )
    });

    let page_count = move || {
        app.setting("previousAmount", json!(50))
            .as_u64()
            .unwrap_or(50)
            .clamp(1, 500)
    };

    // History page load: first call fetches the newest page and
    // dedupes against live lines that arrived meanwhile; later
    // calls page backwards with lastAt.
    let load_previous: Rc<dyn Fn(bool)> = Rc::new(move |auto: bool| {
        if api::mock_mode() || loading.get_untracked() {
            return;
        }
        let initialized = last_at.get_untracked();
        if initialized == Some(0) {
            return;
        }
        if !auto {
            ctx.follow.set(false);
        }
        loading.set(true);
        let count = page_count();
        leptos::task::spawn_local(async move {
            let path = match initialized {
                None => format!("nlog/file?count={count}"),
                Some(at) => format!("nlog/file?count={count}&lastAt={at}"),
            };
            match api::get_with_timeout(&path, 30_000).await {
                Ok(response) => match parse_page(&response, count) {
                    Some((content, total)) => {
                        let fetched = content.len() as u64;
                        let cursor = match initialized {
                            None if fetched <= total => Some(total - fetched),
                            Some(at) if fetched <= at => Some(at - fetched),
                            _ => None,
                        };
                        match cursor {
                            Some(cursor) => {
                                let _ = last_at.try_set(Some(cursor));
                                prepend(ctx, content, initialized.is_none(), auto, log_ref);
                            }
                            None => {
                                if !auto {
                                    app.err(
                                        "Log history response was inconsistent; \
                                             cursor left unchanged."
                                            .to_string(),
                                    );
                                }
                            }
                        }
                    }
                    None => {
                        if !auto {
                            app.err(
                                "Log history response was malformed; \
                                     cursor left unchanged."
                                    .to_string(),
                            );
                        }
                    }
                },
                Err(err) => {
                    if err.message.to_lowercase().contains("log is empty") {
                        let _ = last_at.try_set(Some(0));
                    } else if !auto {
                        // The automatic first load failing must not
                        // toast over a working live stream; the
                        // button remains the manual retry.
                        app.err(err.message);
                    }
                }
            }
            let _ = loading.try_set(false);
        });
    });

    if api::mock_mode() {
        let _ = ctx.conn.try_set(Conn::Mock);
        last_at.set(Some(0));
        for line in [
            "Mock mode: this log is fake and no connection was made.",
            "Friday is farming Banishers: Ghosts of New Eden.",
            "Tuesday is farming Yakuza Kiwami 3.",
            "Main is occupied — playing Enlisted on your PC.",
        ] {
            ctx.append(line.to_string());
        }
    } else {
        connect(ctx, &shared);
        load_previous(true);
    }

    {
        // on_cleanup closures must be Send; Rc<WsInner> is not.
        // Park the Rc in a thread_local registry and capture only
        // the id (WASM is single-threaded, this is sound here).
        let cleanup_id = register_cleanup(shared.clone());
        on_cleanup(move || run_cleanup(cleanup_id));
    }

    // Autoscroll while following the tail.
    Effect::new(move |_| {
        ctx.lines.with(|_| {});
        if ctx.follow.get() {
            ctx.new_count.set(0);
            let element = log_ref.get();
            set_timeout(
                move || {
                    if let Some(element) = &element {
                        if element.is_connected() {
                            element.set_scroll_top(element.scroll_height());
                        }
                    }
                },
                std::time::Duration::from_millis(0),
            );
        }
    });

    let retry = StoredValue::new_local({
        let shared_retry = shared.clone();
        move || {
            {
                let mut inner = shared_retry.borrow_mut();
                inner.attempts = 0;
                inner.delay_ms = 1000;
            }
            connect(ctx, &shared_retry);
        }
    });

    let download = move || {
        if downloading.get_untracked() {
            return;
        }
        if api::mock_mode() {
            let text = ctx.lines.with_untracked(|list| {
                list.iter()
                    .map(|entry| entry.raw.clone())
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            save_text_file("xrfarm-mock.log", &text);
            return;
        }
        downloading.set(true);
        leptos::task::spawn_local(async move {
            // Page backwards through the whole retained log
            // (500-line pages) instead of only the latest page,
            // capped so a huge buffer cannot wedge the tab.
            const MAX_DOWNLOAD_LINES: usize = 10_000;
            let mut pages: Vec<Vec<String>> = Vec::new();
            let mut collected = 0usize;
            let mut last_at: Option<u64> = None;
            let mut total = 0u64;
            let mut failure: Option<String> = None;
            loop {
                let path = match last_at {
                    None => "nlog/file?count=500".to_string(),
                    Some(at) => format!("nlog/file?count=500&lastAt={at}"),
                };
                match api::get_with_timeout(&path, 30_000).await {
                    Ok(response) => {
                        let Some((content, page_total)) = parse_page(&response, 500) else {
                            failure = Some("Log history response was malformed.".to_string());
                            break;
                        };
                        total = page_total;
                        let fetched = content.len() as u64;
                        if fetched == 0 {
                            break;
                        }
                        let cursor = match last_at {
                            None if fetched <= total => total - fetched,
                            Some(at) if fetched <= at => at - fetched,
                            _ => {
                                failure =
                                    Some("Log history response was inconsistent.".to_string());
                                break;
                            }
                        };
                        collected += content.len();
                        pages.push(content);
                        if cursor == 0 || fetched < 500 || collected >= MAX_DOWNLOAD_LINES {
                            break;
                        }
                        last_at = Some(cursor);
                    }
                    Err(err) => {
                        failure = Some(err.message);
                        break;
                    }
                }
            }
            let _ = downloading.try_set(false);
            if pages.is_empty() {
                app.err(failure.unwrap_or_else(|| "Log is empty.".to_string()));
                return;
            }
            pages.reverse();
            let lines: Vec<String> = pages.into_iter().flatten().collect();
            save_text_file("xrfarm.log", &lines.join("\n"));
            if failure.is_some() || (total as usize) > lines.len() {
                app.ok(format!(
                    "Downloaded {} log lines (the retained log may hold more).",
                    lines.len()
                ));
            }
        });
    };

    let load_button = load_previous.clone();

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page">
                    <h1 class="page__title">"Log"</h1>
                    <p class="page__subtitle">
                        "Live XRFarm log. Scroll up to pause following the tail."
                    </p>
                    <div style="display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-bottom:.8rem">
                        <button type="button" class="button button--small button--ghost"
                            disabled=move || loading.get() || last_at.get() == Some(0)
                            on:click=move |_| load_button(false)>
                            {move || if api::mock_mode() {
                                view! { "Mock log" }.into_any()
                            } else if loading.get() {
                                view! { {ui::icon("spinner")} " Loading…" }.into_any()
                            } else if last_at.get() == Some(0) {
                                view! { "Full log loaded" }.into_any()
                            } else {
                                view! {
                                    {format!("Load {} previous lines", page_count())}
                                }.into_any()
                            }}
                        </button>
                        <span role="status" style="display:inline-flex;align-items:center;gap:.45em;font-size:.9em">
                            <span style=move || format!(
                                "width:.6em;height:.6em;border-radius:50%;background:{};display:inline-block",
                                ctx.conn.get().color()
                            )></span>
                            {move || ctx.conn.get().text()}
                        </span>
                        {move || matches!(ctx.conn.get(), Conn::Disconnected | Conn::AuthError)
                            .then(|| {
                                view! {
                                    <button type="button" class="button button--small"
                                        on:click=move |_| retry.with_value(|retry| retry())>
                                        "Reconnect now"
                                    </button>
                                }
                            })}
                        <span style="margin-left:auto;display:inline-flex;gap:.6rem;flex-wrap:wrap">
                            <button type="button" class="button button--small button--ghost"
                                on:click=move |_| {
                                    let next = !ctx.follow.get_untracked();
                                    ctx.follow.set(next);
                                    if next {
                                        ctx.new_count.set(0);
                                        if let Some(element) = log_ref.get() {
                                            element.set_scroll_top(element.scroll_height());
                                        }
                                    }
                                }>
                                {move || if ctx.follow.get() {
                                    "Pause autoscroll".to_string()
                                } else if ctx.new_count.get() > 0 {
                                    format!("Resume ({} new)", ctx.new_count.get())
                                } else {
                                    "Resume autoscroll".to_string()
                                }}
                            </button>
                            <button type="button" class="button button--small button--ghost"
                                on:click=move |_| {
                                    ctx.clear_pending();
                                    ctx.lines.set(Vec::new());
                                    ctx.new_count.set(0);
                                    visible_count.set(400);
                                    if !api::mock_mode() {
                                        // Next Load previous fetches
                                        // the newest page again.
                                        last_at.set(None);
                                    }
                                }>
                                "Clear view"
                            </button>
                            <button type="button" class="button button--small button--ghost"
                                disabled=move || downloading.get()
                                on:click=move |_| download()>
                                {move || if downloading.get() {
                                    view! { {ui::icon("spinner")} " Downloading…" }.into_any()
                                } else {
                                    view! { {ui::icon("download")} " Download log" }.into_any()
                                }}
                            </button>
                        </span>
                    </div>
                    <div style="display:flex;flex-wrap:wrap;gap:.45em;align-items:center;margin-bottom:.8rem">
                        {["Info", "Warn", "Error", "Debug", "Other"].into_iter().map(|level| {
                            view! {
                                <button type="button" class="chip"
                                    style=move || if levels.get().contains(&level) {
                                        "border:2px solid var(--accent);cursor:pointer;font:inherit"
                                    } else {
                                        "border:2px solid transparent;opacity:.65;cursor:pointer;font:inherit"
                                    }
                                    aria-pressed=move || levels.get().contains(&level).to_string()
                                    on:click=move |_| {
                                        visible_count.set(400);
                                        levels.update(|selected| {
                                            if let Some(pos) =
                                                selected.iter().position(|item| *item == level)
                                            {
                                                selected.remove(pos);
                                            } else {
                                                selected.push(level);
                                            }
                                        });
                                    }>
                                    {level}
                                    " "
                                    {move || {
                                        let index = match level {
                                            "Info" => 0,
                                            "Warn" => 1,
                                            "Error" => 2,
                                            "Debug" => 3,
                                            _ => 4,
                                        };
                                        level_counts.get()[index]
                                    }}
                                </button>
                            }
                        }).collect_view()}
                        <input class="search" type="search" placeholder="Filter text…"
                            aria-label="Filter log text" style="margin-left:auto;min-width:160px"
                            prop:value=move || search.get()
                            on:input=move |ev| {
                                if let Some(target) = ev.target() {
                                    if let Ok(element) =
                                        target.dyn_into::<web_sys::HtmlInputElement>()
                                    {
                                        visible_count.set(400);
                                        search.set(element.value());
                                    }
                                }
                            }/>
                    </div>
                    <div class="log-view" node_ref=log_ref role="log" aria-live="off" aria-label="Log"
                        on:scroll=move |_| {
                            if let Some(element) = log_ref.get() {
                                let near_bottom = element.scroll_top()
                                    + element.client_height()
                                    >= element.scroll_height() - 20;
                                ctx.follow.set(near_bottom);
                                if near_bottom {
                                    ctx.new_count.set(0);
                                }
                            }
                        }>
                        {move || {
                            let hidden = filtered
                                .get()
                                .0
                                .saturating_sub(visible_count.get());
                            (hidden > 0).then(|| view! {
                                <div style="margin-bottom:.6em">
                                    <button type="button"
                                        class="button button--small button--ghost"
                                        on:click=move |_| {
                                            visible_count.update(|count| *count += 400)
                                        }>
                                        {format!(
                                            "Show earlier loaded lines ({hidden} hidden)"
                                        )}
                                    </button>
                                </div>
                            })
                        }}
                        <For
                            each=move || filtered.get().1
                            key=|entry| entry.id
                            children=move |entry| {
                                let class = match entry.category {
                                    "Warn" => "log-line--warn",
                                    "Error" => "log-line--error",
                                    "Debug" => "log-line--debug",
                                    _ => "",
                                };
                                view! {
                                    <div class=class>
                                        {move || {
                                            // logInformation is a layout
                                            // bitmask: time 1, process 2,
                                            // level 4, logger 8.
                                            let (layout, timestamp_format) =
                                                layout_format.get();
                                            let mut parts: Vec<String> = Vec::new();
                                            if layout & 1 != 0 {
                                                if let Some(time) = &entry.time {
                                                    parts.push(format!(
                                                        "[{}]",
                                                        format_time(
                                                            time,
                                                            &timestamp_format,
                                                        )
                                                    ));
                                                }
                                            }
                                            if layout & 2 != 0 {
                                                if let Some(process) = &entry.process {
                                                    parts.push(process.clone());
                                                }
                                            }
                                            if layout & 4 != 0 && entry.time.is_some() {
                                                parts.push(entry.level.clone());
                                            }
                                            if layout & 8 != 0 {
                                                if let Some(logger) = &entry.logger {
                                                    parts.push(logger.clone());
                                                }
                                            }
                                            parts.push(">".to_string());
                                            parts.push(entry.text.clone());
                                            parts.join(" ")
                                        }}
                                    </div>
                                }
                            }/>
                        {move || ctx.lines.with(|list| list.is_empty()).then(|| view! {
                            <div style="color:var(--text-secondary)">"No log lines yet."</div>
                        })}
                    </div>
                </div>
            </main>
        </div>
    }
}

/// Validate a history page: Content must be an array of
/// strings no longer than requested and TotalLines must be
/// present. Filtering non-strings (the old behaviour) silently
/// undercounted fetched lines and corrupted the paging cursor.
fn parse_page(response: &Value, count: u64) -> Option<(Vec<String>, u64)> {
    let items = response.get("Content")?.as_array()?;
    if items.len() as u64 > count {
        return None;
    }
    let mut content = Vec::with_capacity(items.len());
    for item in items {
        content.push(item.as_str()?.to_string());
    }
    let total = response.get("TotalLines")?.as_u64()?;
    Some((content, total))
}

/// Longest overlap between the suffix of `page` and the prefix
/// of `live` (KMP automaton over whole lines): the naive
/// try-every-size comparison is O(n^2) on repetitive logs.
fn overlap_len(page: &[String], live: &[String]) -> usize {
    if page.is_empty() || live.is_empty() {
        return 0;
    }
    // Prefix function for the live prefix pattern.
    let mut pi = vec![0usize; live.len()];
    let mut k = 0usize;
    for i in 1..live.len() {
        while k > 0 && live[i] != live[k] {
            k = pi[k - 1];
        }
        if live[i] == live[k] {
            k += 1;
        }
        pi[i] = k;
    }
    let mut matched = 0usize;
    for line in page {
        while matched > 0 && *line != live[matched] {
            matched = pi[matched - 1];
        }
        if *line == live[matched] {
            matched += 1;
        }
        if matched == live.len() {
            // Whole live buffer overlaps; more page lines would
            // extend past it, which cannot dedupe further.
            return live.len().min(page.len());
        }
    }
    matched.min(page.len())
}

/// Prepend a history page, optionally deduping the overlap with
/// live lines (initial load) and keeping the reader's place.
fn prepend(
    ctx: Ctx,
    content: Vec<String>,
    dedupe_tail: bool,
    auto: bool,
    log_ref: NodeRef<leptos::html::Div>,
) {
    let mut lines = content;
    if dedupe_tail {
        let live: Vec<String> = ctx
            .lines
            .try_with_untracked(|list| list.iter().map(|entry| entry.raw.clone()).collect())
            .unwrap_or_default();
        if !live.is_empty() {
            // Longest overlap between the end of the fetched page
            // and the start of the live lines, comparing whole
            // raw lines so identical texts at different times are
            // not deduped away.
            let overlap = overlap_len(&lines, &live);
            lines.truncate(lines.len() - overlap);
        }
    }
    if lines.is_empty() {
        return;
    }
    let (old_height, old_top) = log_ref
        .get()
        .map(|element| (element.scroll_height(), element.scroll_top()))
        .unwrap_or((0, 0));
    let entries: Vec<LogEntry> = lines.into_iter().map(|raw| ctx.make_entry(raw)).collect();
    let _ = ctx.lines.try_update(|list| {
        let mut next = entries;
        next.extend(list.drain(..));
        // Load-previous keeps the loaded (older) window; the
        // newest tail beyond the cap remains in the file log.
        next.truncate(MAX_LINES);
        *list = next;
    });
    let element = log_ref.get();
    set_timeout(
        move || {
            if let Some(element) = &element {
                if element.is_connected() {
                    if auto {
                        element.set_scroll_top(element.scroll_height());
                    } else {
                        let delta = element.scroll_height() - old_height;
                        element.set_scroll_top(old_top + delta);
                    }
                }
            }
        },
        std::time::Duration::from_millis(0),
    );
}

fn save_text_file(name: &str, text: &str) {
    let Some(window) = window() else { return };
    let Some(document) = window.document() else {
        return;
    };
    let parts = js_sys::Array::of1(&JsValue::from_str(text));
    let Ok(blob) = web_sys::Blob::new_with_str_sequence(&parts) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(element) = document.create_element("a") {
        if let Ok(anchor) = element.dyn_into::<web_sys::HtmlAnchorElement>() {
            anchor.set_href(&url);
            anchor.set_download(name);
            anchor.click();
        }
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn overlap_suffix_prefix() {
        assert_eq!(
            overlap_len(&lines(&["a", "b", "c"]), &lines(&["b", "c", "d"])),
            2
        );
        assert_eq!(
            overlap_len(&lines(&["a", "a", "a"]), &lines(&["a", "a"])),
            2
        );
        assert_eq!(overlap_len(&lines(&["a", "b"]), &lines(&["c"])), 0);
        assert_eq!(overlap_len(&lines(&[]), &lines(&["a"])), 0);
    }

    #[test]
    fn page_validation() {
        let ok = json!({"Content": ["a", "b"], "TotalLines": 10});
        assert_eq!(
            parse_page(&ok, 50).map(|(c, t)| (c.len(), t)),
            Some((2, 10))
        );
        let bad = json!({"Content": ["a", 3], "TotalLines": 10});
        assert!(parse_page(&bad, 50).is_none());
        let long = json!({"Content": ["a", "b"], "TotalLines": 10});
        assert!(parse_page(&long, 1).is_none());
    }
}
