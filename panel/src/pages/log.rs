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
/// The live view shows at most this many newest lines; each
/// Load previous click adds one more page of this size.
/// DEBUG lines never reach the view (the backend journal and
/// the retained-log download still carry them).
const PAGE_LINES: usize = 50;

/// Rendered window after `added` live lines arrive. While
/// following, and while merely paused at the live tail, the
/// window stays at PAGE_LINES; it widens only once Load
/// previous has opened older history (visible > PAGE_LINES),
/// so the rows being read do not slide away.
fn widen_visible(visible: usize, added: usize, follow: bool) -> usize {
    if follow || visible <= PAGE_LINES {
        PAGE_LINES
    } else {
        visible + added
    }
}
/// Automatic reconnects are bounded; after this many failed
/// attempts the page stays disconnected with a Retry button.
const MAX_RECONNECT_ATTEMPTS: u32 = 8;
const PING_INTERVAL_MS: i32 = 20_000;
const WATCHDOG_TIMEOUT_MS: f64 = 55_000.0;
/// After silence past the watchdog timeout (typical when a
/// hidden tab's timers were throttled and it becomes visible
/// again), one grace ping is sent and the socket gets this
/// long to answer before it is declared dead.
const WATCHDOG_GRACE_MS: f64 = 10_000.0;
const HANDSHAKE_TIMEOUT_MS: i32 = 10_000;

#[derive(Debug, Clone, PartialEq)]
struct LogEntry {
    id: u64,
    raw: String,
    time: Option<String>,
    process: Option<String>,
    level: String,
    /// Precomputed once at parse for line coloring.
    category: &'static str,
    logger: Option<String>,
    text: String,
}

/// DEBUG/TRACE lines are hidden in the panel Log view only.
fn is_debug_line(raw: &str) -> bool {
    parse_entry(0, raw.to_string()).category == "Debug"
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

/// Fallback for plain-text lines only (no NLog level field):
/// guess the level from an early token. NLog lines carry the
/// backend's authoritative level and are never promoted.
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
                return LogEntry {
                    id,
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
        level: level.to_string(),
        category: level_category(level),
        text: raw.clone(),
        raw,
        time: None,
        process: None,
        logger: None,
    }
}

/// Parse "yyyy-MM-dd HH:MM:SS" into its UTC components.
fn parse_utc_parts(time: &str) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let (date, clock) = time.split_once(' ')?;
    let mut date_parts = date.split('-');
    let mut clock_parts = clock.split(':');
    let year: u32 = date_parts.next()?.parse().ok()?;
    let month: u32 = date_parts.next()?.parse().ok()?;
    let day: u32 = date_parts.next()?.parse().ok()?;
    let hour: u32 = clock_parts.next()?.parse().ok()?;
    let minute: u32 = clock_parts.next()?.parse().ok()?;
    let second: u32 = clock_parts.next()?.parse().ok()?;
    if date_parts.next().is_some()
        || clock_parts.next().is_some()
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    Some((year, month, day, hour, minute, second))
}

/// Milliseconds since the Unix epoch for UTC components
/// (days-from-civil), so no local-timezone Date constructor
/// ever touches the server timestamp.
fn utc_epoch_millis(parts: (u32, u32, u32, u32, u32, u32)) -> f64 {
    let (year, month, day, hour, minute, second) = parts;
    let (y, m) = if month <= 2 {
        (year as i64 - 1, month as i64 + 9)
    } else {
        (year as i64, month as i64 - 3)
    };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let year_of_era = y - era * 400;
    let day_of_year = (153 * m + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    seconds as f64 * 1000.0
}

thread_local! {
    /// Browser locale, read once: `navigator.language`.
    static BROWSER_LOCALE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Cached Intl option objects (time-only, date+time).
    static LOCALE_OPTIONS: RefCell<Option<(JsValue, JsValue)>> =
        const { RefCell::new(None) };
}

fn locale_options(with_date: bool) -> JsValue {
    LOCALE_OPTIONS.with(|cache| {
        if cache.borrow().is_none() {
            let build = |with_date: bool| {
                let options = js_sys::Object::new();
                let set = |key: &str, value: &str| {
                    let _ = js_sys::Reflect::set(
                        &options,
                        &JsValue::from_str(key),
                        &JsValue::from_str(value),
                    );
                };
                if with_date {
                    set("year", "numeric");
                    set("month", "2-digit");
                    set("day", "2-digit");
                }
                set("hour", "2-digit");
                set("minute", "2-digit");
                set("second", "2-digit");
                JsValue::from(options)
            };
            *cache.borrow_mut() = Some((build(false), build(true)));
        }
        let cache = cache.borrow();
        let (time_only, date_time) = cache.as_ref().expect("just built");
        if with_date {
            date_time.clone()
        } else {
            time_only.clone()
        }
    })
}

fn browser_locale() -> String {
    BROWSER_LOCALE.with(|cache| {
        if let Some(locale) = cache.borrow().as_ref() {
            return locale.clone();
        }
        let locale = window()
            .map(|window| window.navigator())
            .and_then(|navigator| navigator.language())
            .filter(|language| !language.trim().is_empty())
            .unwrap_or_else(|| "en-GB".to_string());
        *cache.borrow_mut() = Some(locale.clone());
        locale
    })
}

/// Locale formats: the server timestamp is UTC, so build the
/// instant as UTC and let the browser render it in its own
/// locale and timezone. (The EU/US formats below deliberately
/// show the server clock as written.)
fn format_time_locale(time: &str, with_date: bool) -> Option<String> {
    let parts = parse_utc_parts(time)?;
    let date = js_sys::Date::new(&JsValue::from_f64(utc_epoch_millis(parts)));
    let locale = browser_locale();
    let options = locale_options(with_date);
    let rendered = if with_date {
        date.to_locale_string(&locale, &options)
    } else {
        date.to_locale_time_string_with_options(&locale, &options)
    };
    rendered.as_string().filter(|text| !text.is_empty())
}

/// `time` is "yyyy-MM-dd HH:MM:SS" (UTC); formats mirror the
/// logTimestamp setting.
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
        "timeDateLocale" => format_time_locale(time, true).unwrap_or_else(|| time.to_string()),
        "timeOnlyLocale" => format_time_locale(time, false).unwrap_or_else(|| clock.to_string()),
        // timeOnlyEu / anything else
        _ => clock.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conn {
    Connecting,
    Connected,
    /// Socket is (probably) still open but stopped proving it:
    /// an error event, or silence past the watchdog timeout
    /// while a grace ping is outstanding.
    Degraded,
    /// Closed; automatic reconnect attempt `n` is scheduled.
    Backoff(u32),
    /// Closed and automatic reconnects are used up; only the
    /// manual Reconnect button will try again.
    Exhausted,
    AuthError,
    Mock,
}

impl Conn {
    fn text(self) -> String {
        match self {
            Conn::Connecting => "Connecting…".to_string(),
            Conn::Connected => "Live".to_string(),
            Conn::Degraded => "Connection unstable — waiting for the log stream…".to_string(),
            Conn::Backoff(attempt) => format!(
                "Disconnected — reconnecting (attempt {attempt} of {MAX_RECONNECT_ATTEMPTS})…"
            ),
            Conn::Exhausted => format!(
                "Disconnected — automatic reconnect stopped after \
                 {MAX_RECONNECT_ATTEMPTS} attempts"
            ),
            Conn::AuthError => "Log connection rejected (authentication)".to_string(),
            Conn::Mock => "Mock mode — live log is offline".to_string(),
        }
    }
    fn color(self) -> &'static str {
        match self {
            Conn::Connecting | Conn::Degraded | Conn::Backoff(_) | Conn::Mock => "#f59e0b",
            Conn::Connected => "#22c55e",
            Conn::Exhausted | Conn::AuthError => "#ef4444",
        }
    }
}

/// Cancellation token for history/download requests: Clear and
/// unmount invalidate it, so a late completion cannot prepend,
/// save a file, or toast over the cleared view. Starting a new
/// request mints a fresh token; a stale completion must not
/// touch the busy flags either, because a newer request may
/// own them by then.
#[derive(Clone)]
struct Generation(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl Generation {
    fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)))
    }
    fn begin(&self) -> u64 {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }
    fn invalidate(&self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn is_current(&self, token: u64) -> bool {
        self.0.load(std::sync::atomic::Ordering::SeqCst) == token
    }
}

/// Next paging cursor after a history page. A short or empty
/// page means the start of the retained log was reached, so
/// the cursor ends (0 = "Full log loaded") instead of trusting
/// arithmetic against a TotalLines that may have moved.
fn next_cursor(initialized: Option<u64>, fetched: u64, total: u64, count: u64) -> Option<u64> {
    if fetched == 0 || fetched < count {
        return Some(0);
    }
    match initialized {
        None if fetched <= total => Some(total - fetched),
        Some(at) if fetched <= at => Some(at - fetched),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct Ctx {
    app: AppState,
    lines: RwSignal<Vec<LogEntry>>,
    conn: RwSignal<Conn>,
    follow: RwSignal<bool>,
    new_count: RwSignal<u64>,
    /// Rendered tail window: PAGE_LINES while live, widened by
    /// Load previous and by live lines arriving while the user
    /// reads older history (so their position never shifts).
    visible_count: RwSignal<usize>,
    next_id: StoredValue<u64>,
    /// Live lines waiting for the coalesced flush: a burst used
    /// to re-filter/re-render the whole list per line (O(n^2)).
    pending: StoredValue<Vec<String>>,
    flush_scheduled: StoredValue<bool>,
}

impl Ctx {
    fn make_entry(&self, raw: String) -> LogEntry {
        // try_*: a history fetch may land after unmount.
        let id = self.next_id.try_get_value().unwrap_or(0);
        let _ = self.next_id.try_set_value(id + 1);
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
        let entries: Vec<LogEntry> = batch
            .into_iter()
            .filter(|raw| !is_debug_line(raw))
            .map(|raw| self.make_entry(raw))
            .collect();
        if entries.is_empty() {
            return;
        }
        let count = entries.len() as u64;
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
            // Widen the window by the new rows only when older
            // history was loaded (visible > PAGE_LINES), so the
            // rows being read stay put. Plain pause/scroll-up at
            // the live tail must keep the 50-line cap: widening
            // there let the view grow past 50 without Load
            // previous ever being pressed (user report
            // 2026-12-23).
            let _ = self.visible_count.try_update(|visible| {
                *visible = widen_visible(*visible, count as usize, false);
            });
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
    /// Deadline for the watchdog grace ping; 0 = none sent.
    grace_until_ms: f64,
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
    if inner.destroyed || inner.generation != generation {
        return;
    }
    inner.grace_until_ms = 0.0;
    if inner.auth_proven {
        // A pong/line after a Degraded spell proves the socket
        // again; the stable-timer bookkeeping below is only
        // for the first proof.
        drop(inner);
        if ctx.conn.try_get_untracked() == Some(Conn::Degraded) {
            let _ = ctx.conn.try_set(Conn::Connected);
        }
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
        inner.grace_until_ms = 0.0;
        inner.ws = None;
        if code == 4401 {
            // Auth rejected (wrong/changed password or banned):
            // reconnecting would rack up failed-auth counts.
            // Re-check status so the router returns to Setup.
            let _ = ctx.conn.try_set(Conn::AuthError);
            let app = ctx.app;
            leptos::task::spawn_local(async move {
                let generation = app.auth_generation();
                let status = api::probe_status().await;
                if status != AuthStatus::Authenticated {
                    app.commit_auth_probe(generation, status);
                }
            });
            return;
        }
        inner.attempts += 1;
        if inner.attempts > MAX_RECONNECT_ATTEMPTS {
            // Honest end state: nothing is reconnecting any
            // more until the user presses Reconnect now.
            let _ = ctx.conn.try_set(Conn::Exhausted);
            return;
        }
        let _ = ctx.conn.try_set(Conn::Backoff(inner.attempts));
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
        inner.grace_until_ms = 0.0;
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
                inner.grace_until_ms = 0.0;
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
            // The close event that follows owns reconnect/backoff.
            // Until it arrives the socket may still be open, so
            // say Degraded rather than claiming a disconnect (or
            // that the log is still live).
            let inner = shared_error.borrow();
            if !inner.destroyed
                && inner.generation == generation
                && inner.auth_proven
                && ctx.conn.try_get_untracked() == Some(Conn::Connected)
            {
                let _ = ctx.conn.try_set(Conn::Degraded);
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
        #[derive(PartialEq)]
        enum Verdict {
            Alive,
            GracePing,
            Dead,
        }
        let verdict = {
            let mut inner = shared_watchdog.borrow_mut();
            let now = js_sys::Date::now();
            if inner.destroyed || inner.generation != generation {
                Verdict::Alive
            } else if now - inner.last_seen_ms <= WATCHDOG_TIMEOUT_MS {
                inner.grace_until_ms = 0.0;
                Verdict::Alive
            } else if inner.grace_until_ms == 0.0 {
                // First visible tick after a hidden spell: ping
                // pongs were throttled too, so silence alone
                // does not prove death yet. Send one grace ping
                // and give it WATCHDOG_GRACE_MS to answer; any
                // frame clears the deadline in onmessage.
                match &inner.ws {
                    Some(ws) if ws.ready_state() == web_sys::WebSocket::OPEN => {
                        let _ = ws.send_with_str(&json!({ "type": "ping" }).to_string());
                        inner.grace_until_ms = now + WATCHDOG_GRACE_MS;
                        Verdict::GracePing
                    }
                    _ => {
                        close_socket(&mut inner);
                        Verdict::Dead
                    }
                }
            } else if now > inner.grace_until_ms {
                close_socket(&mut inner);
                Verdict::Dead
            } else {
                Verdict::GracePing
            }
        };
        match verdict {
            Verdict::Alive => {}
            Verdict::GracePing => {
                if ctx.conn.try_get_untracked() == Some(Conn::Connected) {
                    let _ = ctx.conn.try_set(Conn::Degraded);
                }
            }
            Verdict::Dead => {
                handle_close(ctx, &shared_watchdog, generation, 1006);
            }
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
    let visible_count = RwSignal::new(PAGE_LINES);
    let ctx = Ctx {
        app,
        lines: RwSignal::new(Vec::new()),
        conn: RwSignal::new(Conn::Connecting),
        follow: RwSignal::new(true),
        new_count: RwSignal::new(0),
        visible_count,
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
        grace_until_ms: 0.0,
        reconnect_handle: None,
        handshake_handle: None,
        stable_handle: None,
        ping_handle: None,
        watchdog_handle: None,
    }));

    let last_at = RwSignal::new(Option::<u64>::None);
    let loading = RwSignal::new(false);
    let downloading = RwSignal::new(false);
    // Clear/unmount invalidate these so in-flight history and
    // download completions land nowhere.
    let history_generation = Generation::new();
    let download_generation = Generation::new();
    let log_ref = NodeRef::<leptos::html::Div>::new();
    // (total loaded, latest visible window): clone only the
    // rendered window instead of every entry on every append.
    let filtered = Memo::new(move |_| {
        let visible = visible_count.get();
        ctx.lines.with(|list| {
            let total = list.len();
            let start = total.saturating_sub(visible);
            (total, list[start..].to_vec())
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

    // History page load: first call fetches the newest page and
    // dedupes against live lines that arrived meanwhile; later
    // calls page backwards with lastAt.
    let load_previous: Rc<dyn Fn(bool)> = Rc::new({
        let history_generation = history_generation.clone();
        move |auto: bool| {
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
            let token = history_generation.begin();
            let generation = history_generation.clone();
            leptos::task::spawn_local(async move {
                // Collect one page of PAGE_LINES visible lines.
                // The history API pages raw lines (DEBUG included),
                // so keep fetching older raw pages — each sized to
                // the visible lines still missing, so a page can
                // never overshoot — until the page is full or the
                // retained log runs out (cursor 0).
                let mut collected: Vec<String> = Vec::new();
                let mut cursor_state = initialized;
                let mut failure: Option<String> = None;
                for _ in 0..64 {
                    if collected.len() >= PAGE_LINES || cursor_state == Some(0) {
                        break;
                    }
                    if !generation.is_current(token) {
                        return;
                    }
                    let want = (PAGE_LINES - collected.len()) as u64;
                    let path = match cursor_state {
                        None => format!("nlog/file?count={want}"),
                        Some(at) => format!("nlog/file?count={want}&lastAt={at}"),
                    };
                    match api::get_with_timeout(&path, 30_000).await {
                        Ok(response) => match parse_page(&response, want) {
                            Some((content, total)) => {
                                let fetched = content.len() as u64;
                                match next_cursor(cursor_state, fetched, total, want) {
                                    Some(cursor) => {
                                        cursor_state = Some(cursor);
                                        // Pages arrive newest-first in
                                        // this loop; older pages go in
                                        // front of what is collected.
                                        let mut page: Vec<String> = content
                                            .into_iter()
                                            .filter(|line| !is_debug_line(line))
                                            .collect();
                                        page.extend(collected);
                                        collected = page;
                                    }
                                    None => {
                                        failure = Some(
                                            "Log history response was inconsistent; \
                                                 cursor left unchanged."
                                                .to_string(),
                                        );
                                        break;
                                    }
                                }
                            }
                            None => {
                                failure = Some(
                                    "Log history response was malformed; \
                                         cursor left unchanged."
                                        .to_string(),
                                );
                                break;
                            }
                        },
                        Err(err) => {
                            if err.message.to_lowercase().contains("log is empty") {
                                cursor_state = Some(0);
                            } else {
                                failure = Some(err.message);
                            }
                            break;
                        }
                    }
                }
                // Clear/unmount (or a newer load) cancelled this
                // one: no cursor move, no prepend, no toast, and
                // do not clear a busy flag a newer load owns.
                if !generation.is_current(token) {
                    return;
                }
                let _ = loading.try_set(false);
                if collected.is_empty() {
                    if cursor_state == Some(0) {
                        let _ = last_at.try_set(Some(0));
                    } else if !auto {
                        // The automatic first load failing must not
                        // toast over a working live stream; the
                        // button remains the manual retry.
                        if let Some(message) = failure {
                            app.err(message);
                        }
                    }
                    return;
                }
                if let Some(cursor) = cursor_state {
                    let _ = last_at.try_set(Some(cursor));
                }
                prepend(
                    ctx,
                    collected,
                    initialized.is_none(),
                    auto,
                    visible_count,
                    log_ref,
                );
                if !auto {
                    if let Some(message) = failure {
                        app.err(message);
                    }
                }
            });
        }
    });

    if api::mock_mode() {
        let _ = ctx.conn.try_set(Conn::Mock);
        last_at.set(Some(0));
        for line in [
            "Mock mode: this log is fake and no connection was made.",
            "Friday is farming Banishers: Ghosts of New Eden.",
            "Tuesday is farming Yakuza Kiwami 3.",
            "Main is occupied — playing Enlisted on your PC.",
            "DEBUG Friday: Badge scan parser stats: badge_ids=19.",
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
        let history_cleanup = history_generation.clone();
        let download_cleanup = download_generation.clone();
        on_cleanup(move || {
            history_cleanup.invalidate();
            download_cleanup.invalidate();
            run_cleanup(cleanup_id);
        });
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

    let download = {
        let download_generation = download_generation.clone();
        move || {
            if downloading.get_untracked() {
                return;
            }
            if api::mock_mode() {
                ctx.flush_pending();
                let text = ctx.lines.with_untracked(|list| {
                    list.iter()
                        .map(|entry| entry.raw.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                });
                match save_text_file("xrfarm-mock.log", &text) {
                    Ok(()) => app.ok("Downloaded the mock log."),
                    Err(message) => app.err(message),
                }
                return;
            }
            downloading.set(true);
            let token = download_generation.begin();
            let generation = download_generation.clone();
            leptos::task::spawn_local(async move {
                // Page backwards through the log XRFarm retains
                // in memory (500-line pages), capped so a huge
                // buffer cannot wedge the tab. This is not the
                // on-disk log file, and the label/toasts say so.
                const MAX_DOWNLOAD_LINES: usize = 10_000;
                let mut pages: Vec<Vec<String>> = Vec::new();
                let mut collected = 0usize;
                let mut cursor_at: Option<u64> = None;
                let mut total = 0u64;
                let mut failure: Option<String> = None;
                let mut reached_start = false;
                loop {
                    // Stop paging as soon as Clear/unmount (or a
                    // newer download) cancels this one.
                    if !generation.is_current(token) {
                        return;
                    }
                    let path = match cursor_at {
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
                                reached_start = pages.is_empty() || total == 0;
                                break;
                            }
                            let Some(cursor) = next_cursor(cursor_at, fetched, total, 500) else {
                                failure =
                                    Some("Log history response was inconsistent.".to_string());
                                break;
                            };
                            collected += content.len();
                            pages.push(content);
                            if cursor == 0 {
                                reached_start = true;
                                break;
                            }
                            if collected >= MAX_DOWNLOAD_LINES {
                                break;
                            }
                            cursor_at = Some(cursor);
                        }
                        Err(err) => {
                            failure = Some(err.message);
                            break;
                        }
                    }
                }
                if !generation.is_current(token) {
                    return;
                }
                let _ = downloading.try_set(false);
                if pages.is_empty() {
                    app.err(failure.unwrap_or_else(|| "Log is empty.".to_string()));
                    return;
                }
                pages.reverse();
                let lines: Vec<String> = pages.into_iter().flatten().collect();
                // Partial means partial: a failed page, the line
                // cap, or a retained total beyond what was
                // collected must not toast as a full success.
                let partial = failure.is_some() || !reached_start || (total as usize) > lines.len();
                match save_text_file("xrfarm-retained.log", &lines.join("\n")) {
                    Ok(()) if partial => {
                        let reason = failure
                            .map(|message| format!(" ({message})"))
                            .unwrap_or_default();
                        app.err(format!(
                            "Partial download saved: {} of {} retained log \
                             lines{reason}. The rest was not included.",
                            lines.len(),
                            total.max(lines.len() as u64),
                        ));
                    }
                    Ok(()) => app.ok(format!("Downloaded {} retained log lines.", lines.len())),
                    Err(message) => app.err(message),
                }
            });
        }
    };

    let load_button = load_previous.clone();

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page page--fit">
                    <h1 class="page__title">"Log"</h1>
                    <p class="page__subtitle">
                        "Live XRFarm log — latest 50 lines. Load previous to see older lines."
                    </p>
                    <div class="log-toolbar">
                        <button type="button" class="button button--small button--ghost"
                            aria-label="Load 50 previous lines"
                            disabled=move || loading.get() || last_at.get() == Some(0)
                            on:click=move |_| load_button(false)>
                            {move || if api::mock_mode() {
                                view! { {ui::icon("clock")}
                                    <span class="log-btn__full">"Mock log"</span>
                                    <span class="log-btn__short">"Mock"</span> }.into_any()
                            } else if loading.get() {
                                view! { {ui::icon("spinner")}
                                    <span class="log-btn__full">"Loading…"</span>
                                    <span class="log-btn__short">"…"</span> }.into_any()
                            } else if last_at.get() == Some(0) {
                                view! { {ui::icon("check")}
                                    <span class="log-btn__full">"Full log loaded"</span>
                                    <span class="log-btn__short">"Full"</span> }.into_any()
                            } else {
                                view! { {ui::icon("clock")}
                                    <span class="log-btn__full">
                                        {format!("Load {PAGE_LINES} previous lines")}
                                    </span>
                                    <span class="log-btn__short">
                                        {format!("+{PAGE_LINES} older")}
                                    </span> }.into_any()
                            }}
                        </button>
                        <span class="log-status" role="status" title=move || ctx.conn.get().text()>
                            <span style=move || format!(
                                "width:.6em;height:.6em;border-radius:50%;background:{};display:inline-block",
                                ctx.conn.get().color()
                            )></span>
                            <span class="log-status__text">{move || ctx.conn.get().text()}</span>
                        </span>
                        {move || matches!(
                                ctx.conn.get(),
                                Conn::Backoff(_) | Conn::Exhausted | Conn::AuthError | Conn::Degraded
                            )
                            .then(|| {
                                view! {
                                    <button type="button" class="button button--small"
                                        aria-label="Reconnect now"
                                        on:click=move |_| retry.with_value(|retry| retry())>
                                        {ui::icon("restart")}
                                        <span class="log-btn__full">"Reconnect now"</span>
                                        <span class="log-btn__short">"Retry"</span>
                                    </button>
                                }
                            })}
                        <span class="log-toolbar__actions">
                            <button type="button" class="button button--small button--ghost"
                                on:click=move |_| {
                                    let next = !ctx.follow.get_untracked();
                                    ctx.follow.set(next);
                                    if next {
                                        // Back to live: only the
                                        // newest page stays shown.
                                        visible_count.set(PAGE_LINES);
                                        ctx.new_count.set(0);
                                        if let Some(element) = log_ref.get() {
                                            element.set_scroll_top(element.scroll_height());
                                        }
                                    }
                                }>
                                {move || if ctx.follow.get() {
                                    view! { {ui::icon("pause")}
                                        <span class="log-btn__full">"Pause autoscroll"</span>
                                        <span class="log-btn__short">"Pause"</span> }.into_any()
                                } else if ctx.new_count.get() > 0 {
                                    view! { {ui::icon("play")}
                                        <span class="log-btn__full">
                                            {format!("Resume ({} new)", ctx.new_count.get())}
                                        </span>
                                        <span class="log-btn__short">
                                            {format!("Resume ({})", ctx.new_count.get())}
                                        </span> }.into_any()
                                } else {
                                    view! { {ui::icon("play")}
                                        <span class="log-btn__full">"Resume autoscroll"</span>
                                        <span class="log-btn__short">"Resume"</span> }.into_any()
                                }}
                            </button>
                            {move || (visible_count.get() > PAGE_LINES).then(|| view! {
                                <button type="button" class="button button--small"
                                    aria-label="Back to live"
                                    on:click=move |_| {
                                        visible_count.set(PAGE_LINES);
                                        ctx.follow.set(true);
                                        ctx.new_count.set(0);
                                        if let Some(element) = log_ref.get() {
                                            element.set_scroll_top(element.scroll_height());
                                        }
                                    }>
                                    {ui::icon("angle-down")}
                                    <span class="log-btn__full">"Back to live"</span>
                                    <span class="log-btn__short">"Latest"</span>
                                </button>
                            })}
                            <button type="button" class="button button--small button--ghost"
                                aria-label="Clear view"
                                on:click=move |_| {
                                    // Cancel in-flight history/download
                                    // completions: they must not refill
                                    // or save over the cleared view.
                                    history_generation.invalidate();
                                    download_generation.invalidate();
                                    loading.set(false);
                                    downloading.set(false);
                                    ctx.clear_pending();
                                    ctx.lines.set(Vec::new());
                                    ctx.new_count.set(0);
                                    visible_count.set(PAGE_LINES);
                                    if !api::mock_mode() {
                                        // Next Load previous fetches
                                        // the newest page again.
                                        last_at.set(None);
                                    }
                                }>
                                {ui::icon("trash")}
                                <span class="log-btn__full">"Clear view"</span>
                                <span class="log-btn__short">"Clear"</span>
                            </button>
                            <button type="button" class="button button--small button--ghost"
                                title="Downloads the log XRFarm retains in memory \
                                       (up to 10,000 lines), not the on-disk log file"
                                disabled=move || downloading.get()
                                on:click=move |_| download()>
                                {move || if downloading.get() {
                                    view! { {ui::icon("spinner")}
                                        <span class="log-btn__full">"Downloading…"</span>
                                        <span class="log-btn__short">"…"</span> }.into_any()
                                } else if api::mock_mode() {
                                    view! { {ui::icon("download")}
                                        <span class="log-btn__full">"Download mock log"</span>
                                        <span class="log-btn__short">"Download"</span> }.into_any()
                                } else {
                                    view! { {ui::icon("download")}
                                        <span class="log-btn__full">"Download retained log"</span>
                                        <span class="log-btn__short">"Download"</span> }.into_any()
                                }}
                            </button>
                        </span>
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
                                                parts.push(entry.level.to_uppercase());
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
                            <div style="color:var(--color-text-secondary)">"No log lines yet."</div>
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
        // No early return on a full match: later page lines can
        // break it (page [A,B,C] vs live [A,B] overlaps by 0,
        // not 2). Fall back through the prefix function and
        // keep scanning, exactly like KMP search.
        while matched > 0 && (matched == live.len() || *line != live[matched]) {
            matched = pi[matched - 1];
        }
        if *line == live[matched] {
            matched += 1;
        }
    }
    matched.min(page.len())
}

/// Prepend a history page, optionally deduping the overlap with
/// live lines (initial load). A manual load widens the visible
/// window by the number of rows actually inserted — otherwise
/// the new rows land above the rendered tail window and the
/// button appears to do nothing — and scrolls to the boundary
/// between the newly loaded rows and what was already shown.
/// Merge a prepended history page with the live list under the
/// cap, preserving the newest live tail: excess drains from the
/// front (oldest history first), never truncates the tail away.
/// Returns the merged list and how many prepended rows survived.
fn merge_prepended<T>(entries: Vec<T>, old: Vec<T>, cap: usize) -> (Vec<T>, usize) {
    let inserted = entries.len();
    let mut next = entries;
    next.extend(old);
    let excess = next.len().saturating_sub(cap);
    if excess > 0 {
        next.drain(0..excess);
    }
    (next, inserted.saturating_sub(excess))
}

fn prepend(
    ctx: Ctx,
    content: Vec<String>,
    dedupe_tail: bool,
    auto: bool,
    visible_count: RwSignal<usize>,
    log_ref: NodeRef<leptos::html::Div>,
) {
    // Live lines still in the coalescing buffer are part of the
    // live tail: flush first or dedupe compares against a
    // truncated tail and duplicates them.
    ctx.flush_pending();
    let mut lines: Vec<String> = content
        .into_iter()
        .filter(|line| !is_debug_line(line))
        .collect();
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
    let old_height = log_ref
        .get()
        .map(|element| element.scroll_height())
        .unwrap_or(0);
    let entries: Vec<LogEntry> = lines.into_iter().map(|raw| ctx.make_entry(raw)).collect();
    let mut retained = 0usize;
    let _ = ctx.lines.try_update(|list| {
        let old = std::mem::take(list);
        let (next, kept) = merge_prepended(entries, old, MAX_LINES);
        retained = kept;
        *list = next;
    });
    if !auto {
        let _ = visible_count.try_update(|count| *count += retained);
    }
    let element = log_ref.get();
    set_timeout(
        move || {
            if let Some(element) = &element {
                if element.is_connected() {
                    if auto {
                        element.set_scroll_top(element.scroll_height());
                    } else {
                        // The inserted block sits at the top, so
                        // its height is the scroll-height delta
                        // and the boundary with the previously
                        // shown rows is at that offset. Land with
                        // the boundary near the bottom of the
                        // viewport: the last newly loaded rows
                        // are on screen, older ones above.
                        let delta = element.scroll_height() - old_height;
                        let target = (delta - element.client_height() + 48).max(0);
                        element.set_scroll_top(target);
                    }
                }
            }
        },
        std::time::Duration::from_millis(0),
    );
}

/// Save text as a downloaded file. Returns Err with a
/// user-facing message instead of failing silently, so callers
/// never toast success for a file that was not saved.
fn save_text_file(name: &str, text: &str) -> Result<(), String> {
    let fail = || "Download failed — the browser would not save the file.".to_string();
    let window = window().ok_or_else(fail)?;
    let document = window.document().ok_or_else(fail)?;
    let parts = js_sys::Array::of1(&JsValue::from_str(text));
    // BlobPropertyBag is not in this crate's web-sys features,
    // so build the options object and construct Blob through
    // Reflect to still get the text/plain MIME type.
    let options = js_sys::Object::new();
    js_sys::Reflect::set(
        &options,
        &JsValue::from_str("type"),
        &JsValue::from_str("text/plain;charset=utf-8"),
    )
    .map_err(|_| fail())?;
    let blob_constructor = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("Blob"))
        .map_err(|_| fail())?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| fail())?;
    let args = js_sys::Array::of2(&parts, &options);
    let blob = js_sys::Reflect::construct(&blob_constructor, &args)
        .map_err(|_| fail())?
        .dyn_into::<web_sys::Blob>()
        .map_err(|_| fail())?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|_| fail())?;
    let anchor = document
        .create_element("a")
        .map_err(|_| fail())?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| fail())?;
    anchor.set_href(&url);
    anchor.set_download(name);
    // Some browsers ignore clicks on detached anchors: attach,
    // click, detach.
    let body = document.body().ok_or_else(|| {
        let _ = web_sys::Url::revoke_object_url(&url);
        fail()
    })?;
    body.append_child(&anchor).map_err(|_| {
        let _ = web_sys::Url::revoke_object_url(&url);
        fail()
    })?;
    anchor.click();
    let _ = body.remove_child(&anchor);
    // Revoking synchronously can cancel the download in some
    // browsers; give it a moment to start.
    set_timeout(
        move || {
            let _ = web_sys::Url::revoke_object_url(&url);
        },
        std::time::Duration::from_millis(1000),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn live_window_caps_at_page_without_load_previous() {
        // Following the tail: always one page.
        assert_eq!(widen_visible(PAGE_LINES, 120, true), PAGE_LINES);
        // Paused/scrolled up at the live tail without Load
        // previous: still one page, however many lines arrive.
        let mut visible = PAGE_LINES;
        for _ in 0..12 {
            visible = widen_visible(visible, 10, false);
        }
        assert_eq!(visible, PAGE_LINES);
        // After Load previous opened history (100 shown), live
        // lines widen the window so read rows stay put.
        assert_eq!(widen_visible(100, 10, false), 110);
        assert_eq!(widen_visible(150, 1, false), 151);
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
    fn overlap_full_match_can_be_broken_by_later_lines() {
        // Regression: an early return on the full [A,B] match
        // claimed overlap 2 even though the page ends in C.
        assert_eq!(
            overlap_len(&lines(&["A", "B", "C"]), &lines(&["A", "B"])),
            0
        );
        assert_eq!(overlap_len(&lines(&["X", "A", "Y"]), &lines(&["A"])), 0);
        // Genuine full overlaps still count in full.
        assert_eq!(overlap_len(&lines(&["A", "B"]), &lines(&["A", "B"])), 2);
        assert_eq!(
            overlap_len(&lines(&["X", "A", "B"]), &lines(&["A", "B", "C"])),
            2
        );
        // KMP fallback: suffix [A,B] of [A,B,A,B] prefixes [A,B,C].
        assert_eq!(
            overlap_len(&lines(&["A", "B", "A", "B"]), &lines(&["A", "B", "C"])),
            2
        );
    }

    #[test]
    fn prepend_at_cap_keeps_live_tail() {
        let old: Vec<i32> = (0..2000).collect();
        let (merged, retained) = merge_prepended(vec![-2, -1], old, 2000);
        assert_eq!(merged.len(), 2000);
        assert_eq!(retained, 0);
        assert_eq!(merged.last(), Some(&1999), "newest live line survives");
        let (merged, retained) = merge_prepended(vec![-2, -1], vec![0, 1, 2], 4);
        assert_eq!(merged, vec![-1, 0, 1, 2]);
        assert_eq!(retained, 1);
    }

    #[test]
    fn cursor_ends_on_short_or_empty_page() {
        // Short page: start of retained log reached.
        assert_eq!(next_cursor(None, 30, 1000, 50), Some(0));
        assert_eq!(next_cursor(Some(40), 40, 1000, 50), Some(0));
        assert_eq!(next_cursor(None, 0, 1000, 50), Some(0));
        assert_eq!(next_cursor(Some(500), 0, 1000, 50), Some(0));
        // Full pages page backwards by arithmetic.
        assert_eq!(next_cursor(None, 50, 1000, 50), Some(950));
        assert_eq!(next_cursor(Some(950), 50, 1000, 50), Some(900));
        assert_eq!(next_cursor(Some(50), 50, 1000, 50), Some(0));
        // Inconsistent full page: no cursor move.
        assert_eq!(next_cursor(None, 50, 40, 50), None);
        assert_eq!(next_cursor(Some(40), 50, 1000, 50), None);
    }

    #[test]
    fn generation_invalidation_cancels_completion() {
        let generation = Generation::new();
        let token = generation.begin();
        assert!(generation.is_current(token));
        generation.invalidate();
        assert!(!generation.is_current(token));
        // A newer request mints a fresh token; the stale one
        // stays stale.
        let newer = generation.begin();
        assert!(generation.is_current(newer));
        assert!(!generation.is_current(token));
    }

    #[test]
    fn utc_parts_parsing() {
        assert_eq!(
            parse_utc_parts("2026-12-22 01:02:03"),
            Some((2026, 12, 22, 1, 2, 3))
        );
        assert_eq!(parse_utc_parts("2026-13-22 01:02:03"), None);
        assert_eq!(parse_utc_parts("2026-12-22 25:02:03"), None);
        assert_eq!(parse_utc_parts("not a time"), None);
        assert_eq!(utc_epoch_millis((1970, 1, 1, 0, 0, 0)), 0.0);
        assert_eq!(
            utc_epoch_millis((2026, 12, 22, 1, 2, 3)),
            1_797_901_323_000.0
        );
        // Non-locale formats show the server clock as written.
        assert_eq!(format_time("2026-12-22 01:02:03", "timeOnlyEu"), "01:02:03");
        assert_eq!(
            format_time("2026-12-22 13:02:03", "timeDateUs"),
            "12/22/26 1:02:03 PM"
        );
    }

    #[test]
    fn nlog_level_is_authoritative_not_promoted() {
        // An INFO line whose text mentions an error stays Info:
        // the backend level wins over detect_level promotion.
        let entry = parse_entry(
            1,
            "2026-12-22 01:02:03|XRFarm|Info|XRFarm|Sunday: Trade offer check failed.".to_string(),
        );
        assert_eq!(entry.level, "Info");
        assert_eq!(entry.category, "Info");
        let entry = parse_entry(
            2,
            "2026-12-22 01:02:03|XRFarm|Warn|XRFarm|Sunday: Connection lost.".to_string(),
        );
        assert_eq!(entry.level, "Warn");
        assert_eq!(entry.category, "Warn");
        // Plain-text lines keep the detect_level fallback.
        let entry = parse_entry(3, "ERROR: something broke".to_string());
        assert_eq!(entry.level, "Error");
        assert_eq!(entry.category, "Error");
        let entry = parse_entry(4, "just a plain line".to_string());
        assert_eq!(entry.level, "Info");
    }

    #[test]
    fn debug_lines_are_hidden() {
        assert!(is_debug_line(
            "2026-12-22 01:02:03|XRFarm|Debug|XRFarm|Friday: parser stats"
        ));
        assert!(is_debug_line("DEBUG plain diagnostic"));
        assert!(!is_debug_line(
            "2026-12-22 01:02:03|XRFarm|Info|XRFarm|Friday: Badge scan completed."
        ));
        assert!(!is_debug_line(
            "2026-12-22 01:02:03|XRFarm|Warn|XRFarm|Sunday: Connection lost."
        ));
        assert!(!is_debug_line("just a plain line"));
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
