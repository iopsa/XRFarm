//! Global app state (Leptos context), routing, preferences.
//! Preferences use the same localStorage keys and the same server
//! snapshot (`/api/storage/xrfui-settings`) as the previous panel, so
//! switching panels keeps dark mode / accent / UI settings.

use crate::api::{self, AuthStatus};
use crate::model::{parse_bot_map, Bot};
use leptos::prelude::*;
use serde_json::{json, Map, Value};
use wasm_bindgen::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    Bots,
    Bot(String),
    BotConfig(String),
    BotCreate,
    BotCopy(String),
    BotDelete(String),
    BotInput(String, i64),
    BotBgr(String),
    Console,
    Log,
    Config,
    MassEditor,
    PasswordEncrypt,
    IpcHash,
    Setup,
    Welcome,
    /// Unknown deep link: shown as a real not-found page instead
    /// of silently landing on Bots (which hid broken links).
    NotFound(String),
}

impl Route {
    pub fn parse(path: &str) -> Route {
        let parts: Vec<&str> = path
            .trim_matches('/')
            .split('/')
            .filter(|p| !p.is_empty())
            .collect();
        match parts.as_slice() {
            [] | ["bots"] | ["home"] => Route::Bots,
            ["console"] | ["commands"] => Route::Console,
            ["log"] => Route::Log,
            ["config"] | ["ui-config"] | ["xrf-config"] | ["xrf-bans"] => Route::Config,
            ["mass-editor"] => Route::MassEditor,
            ["password-encrypt"] | ["encrypt"] => Route::PasswordEncrypt,
            ["ipc-hash"] | ["hash"] => Route::IpcHash,
            ["setup"] => Route::Setup,
            ["welcome"] => Route::Welcome,
            ["bot", "new"] => Route::BotCreate,
            ["bot", name] => Route::Bot(api::decode(name)),
            ["bot", name, "config"] => Route::BotConfig(api::decode(name)),
            ["bot", name, "copy"] => Route::BotCopy(api::decode(name)),
            ["bot", name, "delete"] => Route::BotDelete(api::decode(name)),
            ["bot", name, "bgr"] => Route::BotBgr(api::decode(name)),
            ["bot", name, "input", kind] => {
                Route::BotInput(api::decode(name), kind.parse().unwrap_or(0))
            }
            _ => Route::NotFound(path.to_string()),
        }
    }

    /// Overlay routes render over the (persistent) Bots page.
    pub fn is_overlay(&self) -> bool {
        matches!(
            self,
            Route::Bot(_)
                | Route::BotConfig(_)
                | Route::BotCreate
                | Route::BotCopy(_)
                | Route::BotDelete(_)
                | Route::BotInput(_, _)
                | Route::BotBgr(_)
        )
    }

    /// Main pages remembered for defaultView=_last-visited-page.
    fn is_main_page(&self) -> bool {
        matches!(
            self,
            Route::Bots
                | Route::Console
                | Route::Log
                | Route::Config
                | Route::MassEditor
                | Route::PasswordEncrypt
                | Route::IpcHash
        )
    }

    pub fn path(&self) -> String {
        match self {
            Route::Bots => "/bots".into(),
            Route::Bot(name) => format!("/bot/{}", api::encode(name)),
            Route::BotConfig(name) => format!("/bot/{}/config", api::encode(name)),
            Route::BotCreate => "/bot/new".into(),
            Route::BotCopy(name) => format!("/bot/{}/copy", api::encode(name)),
            Route::BotDelete(name) => format!("/bot/{}/delete", api::encode(name)),
            Route::BotInput(name, kind) => {
                format!("/bot/{}/input/{}", api::encode(name), kind)
            }
            Route::BotBgr(name) => format!("/bot/{}/bgr", api::encode(name)),
            Route::Console => "/console".into(),
            Route::Log => "/log".into(),
            Route::Config => "/config".into(),
            Route::MassEditor => "/mass-editor".into(),
            Route::PasswordEncrypt => "/password-encrypt".into(),
            Route::IpcHash => "/ipc-hash".into(),
            Route::Setup => "/setup".into(),
            Route::Welcome => "/welcome".into(),
            Route::NotFound(path) => {
                if path.starts_with('/') {
                    path.clone()
                } else {
                    format!("/{path}")
                }
            }
        }
    }

    /// Which header nav item lights up.
    pub fn nav(&self) -> &'static str {
        match self {
            Route::Console => "Console",
            Route::Log => "Log",
            Route::Config => "Config",
            Route::MassEditor => "Mass Editor",
            Route::PasswordEncrypt | Route::IpcHash => "Config",
            _ => "Bots",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub kind: ToastKind,
}

#[derive(Debug, Clone, Default)]
pub struct XrfInfo {
    pub version: String,
    pub build_variant: String,
    pub memory_kb: u64,
    pub start_ms: f64,
    pub global_config: Value,
}

/// Poll requests abort after this long so a hung connection cannot
/// wedge the single-flight poller (or lock a refresh forever).
const POLL_TIMEOUT_MS: i32 = 8_000;
const BOTS_POLL_MS: u64 = 2_500;
const BOTS_POLL_TRANSITIONAL_MS: u64 = 1_000;
const BOTS_POLL_BACKOFF_CAP_MS: u64 = 30_000;
const XRF_POLL_MS: u64 = 60_000;
const XRF_POLL_BACKOFF_CAP_MS: u64 = 300_000;

/// Non-reactive polling bookkeeping: sequence numbers (a response
/// only commits if it is still the latest, non-invalidated flight),
/// single-flight guards, and consecutive-failure counts for backoff.
#[derive(Debug, Clone, Default)]
struct PollState {
    bots_seq: u64,
    bots_inflight: Option<u64>,
    /// Flights with seq <= this were invalidated (logout); their
    /// responses must never commit.
    bots_invalidated_through: u64,
    /// The in-flight seq a waiting explicit refresh already claimed
    /// a follow-up flight for, so N waiters queue one re-fetch, not N.
    bots_rerun_claimed: Option<u64>,
    bots_failures: u32,
    bots_last_ok: bool,
    xrf_seq: u64,
    xrf_inflight: Option<u64>,
    xrf_invalidated_through: u64,
    xrf_failures: u32,
}

async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Exponential backoff: base, 2x, 4x, ... capped, plus small jitter
/// so several open panels do not retry in lockstep.
fn backoff_ms(base: u64, failures: u32, cap: u64) -> u64 {
    if failures == 0 {
        return base;
    }
    let shift = (failures - 1).min(6);
    let delay = base.saturating_mul(1u64 << shift).min(cap);
    delay + (js_sys::Math::random() * 250.0) as u64
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub route: RwSignal<Route>,
    pub auth: RwSignal<Option<AuthStatus>>,
    pub bots: RwSignal<Vec<Bot>>,
    /// Latch: `false -> true` only, on the first successful bot list
    /// (or mock seed). Never reset — not on poll failure, not on
    /// logout — so the skeleton shows once, not on every hiccup or
    /// re-login. Use [`AppState::show_bots_skeleton`] for rendering
    /// and [`AppState::bots_stale`] for "showing last good data".
    pub bots_loaded: RwSignal<bool>,
    /// Memoised skeleton gate: true only before the first successful
    /// load and while no load has failed yet (a failed first load
    /// shows the empty/stale state instead of skeleton forever).
    pub show_bots_skeleton: Memo<bool>,
    /// True when the last bot refresh failed/timed out/was malformed
    /// and `bots` is the last good list. Cleared on next success.
    pub bots_stale: RwSignal<bool>,
    /// `Date.now()` of the last successful bot refresh (0 = never).
    pub bots_last_success_ms: RwSignal<f64>,
    pub xrf: RwSignal<XrfInfo>,
    /// Same stale semantics as `bots_stale`, for the xrf info poll.
    pub xrf_stale: RwSignal<bool>,
    pub dark: RwSignal<bool>,
    pub accent: RwSignal<String>,
    pub settings: RwSignal<Map<String, Value>>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub now_ms: RwSignal<f64>,
    /// A page with unsaved edits registers here (see
    /// `set_unsaved`); navigate()/popstate then ask before
    /// discarding instead of silently losing the edits.
    pub unsaved: RwSignal<bool>,
    /// Route a guarded navigation is waiting to confirm.
    pub pending_route: RwSignal<Option<Route>>,
    /// A logout request is in flight: the header button disables
    /// itself and repeat clicks are ignored until it settles.
    pub logging_out: RwSignal<bool>,
    poll: StoredValue<PollState>,
    /// Preference-post debounce/sequence state: a burst of accent
    /// changes posts once, and a post that lands while another is
    /// in flight re-posts the latest snapshot afterwards, so an
    /// older snapshot can never overwrite a newer one server-side.
    pref_gen: StoredValue<u64>,
    pref_posting: StoredValue<bool>,
    pref_pending: StoredValue<bool>,
    /// Bumped on every auth transition: a slow auth probe that
    /// started before a fresh login must not commit its stale
    /// Unauthorized over it.
    auth_gen: StoredValue<u64>,
    /// Monotonic toast ids (time+random collided within a ms).
    toast_seq: StoredValue<u64>,
}

pub fn storage_get(key: &str) -> Option<Value> {
    // Mock mode is isolated: it neither reads the user's real
    // preferences (a saved status filter could hide mock bots)
    // nor writes/removes anything in their storage.
    if api::mock_mode() {
        return None;
    }
    let storage = web_sys::window()?.local_storage().ok()??;
    let raw = storage
        .get_item(&format!("xrf:{key}"))
        .ok()
        .flatten()
        .or_else(|| storage.get_item(&format!("xrf-ui:{key}")).ok().flatten())?;
    serde_json::from_str(&raw).ok()
}

pub fn storage_set(key: &str, value: &Value) {
    if api::mock_mode() {
        return;
    }
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item(&format!("xrf:{key}"), &value.to_string());
    }
}

pub fn storage_remove(key: &str) {
    if api::mock_mode() {
        return;
    }
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.remove_item(&format!("xrf:{key}"));
        let _ = storage.remove_item(&format!("xrf-ui:{key}"));
    }
}

/// Theme flips must land instantly. Bot cards carry a 0.85s
/// background-color transition for the hover-tint fade-out, and a
/// dark/light flip changes that same background, so the cards
/// cross-faded for ~0.9s while the rest of the panel switched at
/// once (user report 2026-12-22, measured 908ms to settle). Tag
/// <html> for two frames around the change; style.css kills
/// transitions under `.theme-switching` (the switch knob keeps
/// its slide), then the class comes off and hover fades work as
/// before. A generation counter keeps rapid toggles from having
/// an earlier timer strip the class mid-flip.
fn suppress_theme_transitions() {
    thread_local! {
        static GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }
    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(root) = window.document().and_then(|d| d.document_element()) else {
        return;
    };
    let _ = root.class_list().add_1("theme-switching");
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    let remove = Closure::once_into_js(move || {
        if GENERATION.with(|g| g.get()) != generation {
            return;
        }
        if let Some(root) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.document_element())
        {
            let _ = root.class_list().remove_1("theme-switching");
        }
    });
    // Double rAF: the first frame paints the new theme with
    // transitions suppressed, removal lands after that paint.
    let inner = Closure::once_into_js(move || {
        if let Some(window) = web_sys::window() {
            let _ = window.request_animation_frame(remove.unchecked_ref());
        }
    });
    let _ = window.request_animation_frame(inner.unchecked_ref());
}

/// History URLs keep the mock/theme query: navigating inside
/// `?mock=1` must not drop it, or a reload/deep link silently
/// leaves mock mode (and a copied link stops being a mock link).
/// Other query pairs are not carried across routes.
pub fn with_preserved_query(path: &str) -> String {
    let Some(search) = web_sys::window().and_then(|w| w.location().search().ok()) else {
        return path.to_string();
    };
    let kept: Vec<&str> = search
        .trim_start_matches('?')
        .split('&')
        .filter(|pair| {
            *pair == "mock=1"
                || pair.starts_with("theme=")
                    && pair.len() > "theme=".len()
                    && pair["theme=".len()..]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .collect();
    if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    }
}

fn initial_dark() -> bool {
    if let Some(Value::Bool(dark)) = storage_get("layout:dark-mode") {
        return dark;
    }
    web_sys::window()
        .and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten())
        .map(|mq| mq.matches())
        .unwrap_or(false)
}

fn initial_accent() -> String {
    if let Some(Value::String(accent)) = storage_get("layout:accent") {
        if valid_hex(&accent) {
            return accent;
        }
    }
    "#e86a2c".to_string()
}

pub fn valid_hex(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn accent_rgb(hex: &str) -> (u8, u8, u8) {
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(hex.get(range).unwrap_or("0"), 16).unwrap_or(0)
    };
    (parse(1..3), parse(3..5), parse(5..7))
}

/// Settings-map key <-> localStorage key (same keys as Vue).
/// Hydration reads them; applying a newer server snapshot writes
/// them back per key so localStorage never stays stale.
const SETTINGS_KEYS: &[(&str, &str)] = &[
    ("defaultView", "settings:default-view"),
    ("notificationPosition", "settings:notification-position"),
    ("nicknames", "settings:nicknames"),
    ("gameName", "settings:game-name"),
    ("displayCategories", "settings:display-categories"),
    ("selectedBots", "settings:selected-bots"),
    ("timestamps", "settings:timestamps"),
    ("tooltipDelay", "settings:tooltip-delay"),
    ("orderDisabledBotsLast", "settings:orderDisabledBotsLast"),
    ("logInformation", "settings:logInformation"),
    ("logTimestamp", "settings:logTimestamp"),
    ("orderBotsNumeric", "settings:orderBotsNumeric"),
];

/// UI settings from localStorage `settings:*`, so pages reading
/// app.settings see saved values before the server snapshot
/// arrives.
fn hydrate_settings() -> Map<String, Value> {
    let mut map = Map::new();
    for (key, storage_key) in SETTINGS_KEYS {
        if let Some(value) = storage_get(storage_key) {
            map.insert(key.to_string(), value);
        }
    }
    map
}

/// Structural validation for the `xrf` payload: an object whose
/// known fields, when present and non-null, have the right types.
/// Anything else is malformed and must not replace the last good
/// info (e.g. a proxy error page parsed as JSON, a truncated body).
fn valid_xrf_payload(response: &Value) -> bool {
    if !response.is_object() {
        return false;
    }
    for field in ["Version", "BuildVariant", "ProcessStartTime"] {
        if let Some(value) = response.get(field) {
            if !value.is_null() && !value.is_string() {
                return false;
            }
        }
    }
    if let Some(memory) = response.get("MemoryUsage") {
        if !memory.is_null() && memory.as_u64().is_none() {
            return false;
        }
    }
    if let Some(config) = response.get("GlobalConfig") {
        if !config.is_null() && !config.is_object() {
            return false;
        }
    }
    true
}

thread_local! {
    static SCROLL_POSITIONS: std::cell::RefCell<std::collections::HashMap<String, f64>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

fn main_scroller() -> Option<web_sys::Element> {
    web_sys::window()?
        .document()?
        .query_selector(".main-container")
        .ok()
        .flatten()
}

fn remember_scroll(route: &Route) {
    if route.is_overlay() {
        return;
    }
    if let Some(element) = main_scroller() {
        SCROLL_POSITIONS.with(|map| {
            map.borrow_mut()
                .insert(route.path(), element.scroll_top() as f64);
        });
    }
}

fn saved_scroll(route: &Route) -> f64 {
    SCROLL_POSITIONS.with(|map| map.borrow().get(&route.path()).copied().unwrap_or(0.0))
}

fn scroll_main_to(top: f64) {
    if let Some(element) = main_scroller() {
        element.set_scroll_top(top as i32);
    }
}

impl AppState {
    pub fn new() -> AppState {
        let path = web_sys::window()
            .and_then(|w| w.location().pathname().ok())
            .unwrap_or_else(|| "/bots".into());
        // Legacy hygiene, same as the previous panel: the IPC password is
        // never persisted; clear old stored copies wherever they are.
        storage_remove("ipc-password");
        storage_remove("cache:authentication-required");
        let bots_loaded = RwSignal::new(false);
        let bots_stale = RwSignal::new(false);
        let settings = hydrate_settings();
        // defaultView only applies to the bare root; any real
        // deep link wins. "_last-visited-page" reopens the last
        // main page this browser visited.
        let initial_route = if path == "/" || path.is_empty() {
            match settings.get("defaultView").and_then(Value::as_str) {
                Some("console" | "commands") => Route::Console,
                Some("log") => Route::Log,
                Some("config") => Route::Config,
                Some("mass-editor") => Route::MassEditor,
                Some("_last-visited-page") => storage_get("settings:last-visited-page")
                    .and_then(|value| value.as_str().map(str::to_string))
                    .map(|saved| Route::parse(&saved))
                    .filter(|route| route.is_main_page())
                    .unwrap_or(Route::Bots),
                _ => Route::Bots,
            }
        } else {
            Route::parse(&path)
        };
        if initial_route.path() != path {
            if let Some(window) = web_sys::window() {
                if let Ok(history) = window.history() {
                    let _ = history.replace_state_with_url(
                        &JsValue::NULL,
                        "",
                        Some(&with_preserved_query(&initial_route.path())),
                    );
                }
            }
        }
        AppState {
            route: RwSignal::new(initial_route),
            auth: RwSignal::new(None),
            bots: RwSignal::new(Vec::new()),
            bots_loaded,
            show_bots_skeleton: Memo::new(move |_| !bots_loaded.get() && !bots_stale.get()),
            bots_stale,
            bots_last_success_ms: RwSignal::new(0.0),
            xrf: RwSignal::new(XrfInfo::default()),
            xrf_stale: RwSignal::new(false),
            dark: RwSignal::new(initial_dark()),
            accent: RwSignal::new(initial_accent()),
            settings: RwSignal::new(settings),
            toasts: RwSignal::new(Vec::new()),
            now_ms: RwSignal::new(js_sys::Date::now()),
            unsaved: RwSignal::new(false),
            pending_route: RwSignal::new(None),
            logging_out: RwSignal::new(false),
            poll: StoredValue::new(PollState::default()),
            pref_gen: StoredValue::new(0),
            pref_posting: StoredValue::new(false),
            pref_pending: StoredValue::new(false),
            auth_gen: StoredValue::new(0),
            toast_seq: StoredValue::new(0),
        }
    }

    /// Register/clear unsaved edits on the current page. Pages
    /// call this from an effect mirroring their dirty state and
    /// clear it on cleanup, so the guard never outlives the page.
    pub fn set_unsaved(&self, dirty: bool) {
        if self.unsaved.get_untracked() != dirty {
            self.unsaved.set(dirty);
        }
        if !dirty {
            self.pending_route.set(None);
        }
    }

    pub fn navigate(&self, route: Route) {
        self.navigate_inner(route, false, false);
    }

    /// Navigate without adding a history entry (login, logout,
    /// after delete/rename/create): Back must not return to a
    /// form for a bot that no longer exists under that name.
    pub fn navigate_replace(&self, route: Route) {
        // Completion navigations (login/logout/delete/rename/
        // create) are intentional: they clear the unsaved guard
        // instead of being blocked by the form they finish.
        self.unsaved.set(false);
        self.pending_route.set(None);
        self.navigate_inner(route, true, true);
    }

    /// Confirm a guarded navigation: discard and go.
    pub fn confirm_pending_route(&self) {
        if let Some(route) = self.pending_route.get_untracked() {
            self.pending_route.set(None);
            self.unsaved.set(false);
            self.navigate_inner(route, false, true);
        }
    }

    pub fn cancel_pending_route(&self) {
        self.pending_route.set(None);
    }

    fn navigate_inner(&self, route: Route, replace: bool, force: bool) {
        let current = self.route.get_untracked();
        if route == current {
            // Same-route nav (clicking the active header pill):
            // no history entry, no remount; just return to top
            // unless an overlay is open over the grid.
            if !route.is_overlay() {
                scroll_main_to(0.0);
            }
            return;
        }
        if !force && self.unsaved.get_untracked() && !matches!(route, Route::Setup) {
            self.pending_route.set(Some(route));
            return;
        }
        remember_scroll(&current);
        if let Some(window) = web_sys::window() {
            if let Ok(history) = window.history() {
                if replace {
                    let _ = history.replace_state_with_url(
                        &JsValue::NULL,
                        "",
                        Some(&with_preserved_query(&route.path())),
                    );
                } else {
                    let _ = history.push_state_with_url(
                        &JsValue::NULL,
                        "",
                        Some(&with_preserved_query(&route.path())),
                    );
                }
            }
        }
        if route.is_main_page() {
            storage_set("settings:last-visited-page", &json!(route.path()));
        }
        let preserve_scroll = current.is_overlay()
            || route.is_overlay()
            || matches!(current, Route::Bots) && route.is_overlay();
        self.route.set(route.clone());
        if !preserve_scroll {
            // Fresh page starts at the top; popstate restores.
            set_timeout(
                move || scroll_main_to(0.0),
                std::time::Duration::from_millis(0),
            );
        }
    }

    /// Back/forward: restore the scroll position the page had,
    /// and honour the unsaved guard by pushing the current route
    /// back onto history until the user confirms.
    pub fn handle_popstate(&self, path: &str) {
        let target = Route::parse(path);
        let current = self.route.get_untracked();
        if target == current {
            return;
        }
        if self.unsaved.get_untracked() {
            if let Some(window) = web_sys::window() {
                if let Ok(history) = window.history() {
                    let _ = history.push_state_with_url(
                        &JsValue::NULL,
                        "",
                        Some(&with_preserved_query(&current.path())),
                    );
                }
            }
            self.pending_route.set(Some(target));
            return;
        }
        remember_scroll(&current);
        let preserve_scroll = current.is_overlay() || target.is_overlay();
        self.route.set(target.clone());
        if !preserve_scroll {
            let saved = saved_scroll(&target);
            set_timeout(
                move || scroll_main_to(saved),
                std::time::Duration::from_millis(0),
            );
        }
    }

    pub fn toast(&self, text: impl Into<String>, kind: ToastKind) {
        let text = text.into();
        // Identical repeats (a poll error every cycle, a double
        // click) collapse into the toast already on screen.
        if self
            .toasts
            .with_untracked(|list| list.iter().any(|t| t.text == text && t.kind == kind))
        {
            return;
        }
        let id = self.toast_seq.get_value().wrapping_add(1);
        self.toast_seq.set_value(id);
        self.toasts.update(|list| {
            list.push(Toast { id, text, kind });
            if list.len() > 5 {
                list.remove(0);
            }
        });
        let toasts = self.toasts;
        set_timeout(
            move || {
                let _ = toasts.try_update(|list| list.retain(|t| t.id != id));
            },
            std::time::Duration::from_millis(if kind == ToastKind::Error {
                7000
            } else {
                4000
            }),
        );
    }

    pub fn dismiss_toast(&self, id: u64) {
        self.toasts.update(|list| list.retain(|t| t.id != id));
    }

    pub fn ok(&self, text: impl Into<String>) {
        self.toast(text, ToastKind::Success);
    }
    pub fn info(&self, text: impl Into<String>) {
        self.toast(text, ToastKind::Info);
    }
    pub fn err(&self, text: impl Into<String>) {
        self.toast(text, ToastKind::Error);
    }

    pub fn authenticated(&self) -> bool {
        self.auth.get() == Some(AuthStatus::Authenticated)
    }

    /// Current auth generation: capture before an async probe,
    /// commit with `commit_auth_probe`.
    pub fn auth_generation(&self) -> u64 {
        self.auth_gen.get_value()
    }

    /// The one auth-transition writer: bumps the generation (so
    /// in-flight probes from before cannot commit over this) and,
    /// on losing authentication, clears any pending Unsaved
    /// navigation — the dialog must not outlive the session over
    /// the login page.
    pub fn set_auth(&self, status: AuthStatus) {
        self.auth_gen.set_value(self.auth_gen.get_value().wrapping_add(1));
        if status != AuthStatus::Authenticated {
            self.pending_route.set(None);
            self.unsaved.set(false);
        }
        let _ = self.auth.try_set(Some(status));
    }

    /// Commit an async probe result only if no auth transition
    /// happened while it was in flight. Returns whether it
    /// committed.
    pub fn commit_auth_probe(&self, generation: u64, status: AuthStatus) -> bool {
        if self.auth_gen.get_value() != generation {
            return false;
        }
        self.set_auth(status);
        true
    }

    /// Flip the `bots_loaded` latch. The only writer: it can go
    /// `false -> true` and never back (see the field docs).
    pub(crate) fn mark_bots_loaded(&self) {
        if !self.bots_loaded.get_untracked() {
            self.bots_loaded.set(true);
        }
    }

    pub fn bot(&self, name: &str) -> Option<Bot> {
        self.bots
            .with(|bots| bots.iter().find(|b| b.name == name).cloned())
    }

    pub fn setting(&self, key: &str, default: Value) -> Value {
        self.settings
            .with(|settings| settings.get(key).cloned().unwrap_or(default))
    }

    pub fn set_dark(&self, dark: bool) {
        if self.dark.get_untracked() != dark {
            suppress_theme_transitions();
        }
        self.dark.set(dark);
        storage_set("layout:dark-mode", &json!(dark));
        storage_set("layout:dark-mode-at", &json!(js_sys::Date::now()));
        self.post_preferences();
    }

    pub fn set_accent(&self, accent: String) {
        if !valid_hex(&accent) {
            return;
        }
        self.accent.set(accent.clone());
        storage_set("layout:accent", &json!(accent));
        storage_set("layout:accent-at", &json!(js_sys::Date::now()));
        self.post_preferences();
    }

    /// Post the merged preference snapshot (server replaces whole
    /// value). Debounced and sequenced: rapid accent/dark changes
    /// coalesce into one post of the latest snapshot, and a change
    /// made while a post is in flight re-posts afterwards instead
    /// of racing it. Best effort: on the login page this 401s and
    /// the local copy already saved the choice.
    pub fn post_preferences(&self) {
        if api::mock_mode() || !self.authenticated() {
            return;
        }
        let generation = self.pref_gen.get_value() + 1;
        self.pref_gen.set_value(generation);
        let app = *self;
        set_timeout(
            move || {
                if app.pref_gen.get_value() != generation {
                    return; // a newer change superseded this timer
                }
                app.post_preferences_now();
            },
            std::time::Duration::from_millis(400),
        );
    }

    fn post_preferences_now(&self) {
        if api::mock_mode() || !self.authenticated() {
            return;
        }
        if self.pref_posting.get_value() {
            self.pref_pending.set_value(true);
            return;
        }
        self.pref_posting.set_value(true);
        self.pref_pending.set_value(false);
        let app = *self;
        leptos::task::spawn_local(async move {
            // The storage endpoint replaces the whole value for
            // the key (no server-side merge), so a dark/accent
            // toggle posting a snapshot built from a stale local
            // settings map would overwrite newer settings another
            // client saved. Refresh first and adopt any group
            // (dark / accent / settings) whose server timestamp
            // is newer; the snapshot below is then the merge of
            // the newest of each. A missing entry means there is
            // nothing to overwrite; any other read failure aborts
            // the post rather than overwriting blind (the local
            // copy already saved the choice, and the next change
            // retries the sync).
            let server = api::get_with_timeout("storage/xrfui-settings", POLL_TIMEOUT_MS).await;
            let may_post = match server {
                Ok(response) => {
                    app.apply_server_preferences(&response);
                    true
                }
                Err(err) => err.message.contains("Couldn't find a storage entry"),
            };
            if may_post && app.authenticated() {
                let snapshot = json!({
                    "darkMode": app.dark.get_untracked(),
                    "darkModeAt": storage_get("layout:dark-mode-at").unwrap_or(json!(0)),
                    "accent": app.accent.get_untracked(),
                    "accentAt": storage_get("layout:accent-at").unwrap_or(json!(0)),
                    "settings": Value::Object(app.settings.get_untracked()),
                    "settingsAt": storage_get("settings:updated-at").unwrap_or(json!(0)),
                });
                let _ = api::post_with_timeout("storage/xrfui-settings", snapshot, POLL_TIMEOUT_MS)
                    .await;
            }
            app.pref_posting.set_value(false);
            if app.pref_pending.get_value() {
                app.post_preferences_now();
            }
        });
    }

    /// Read server preferences after auth; newer timestamp wins.
    pub async fn fetch_preferences(&self) {
        if api::mock_mode() {
            return;
        }
        let Ok(response) = api::get_with_timeout("storage/xrfui-settings", POLL_TIMEOUT_MS).await
        else {
            return;
        };
        self.apply_server_preferences(&response);
    }

    /// Apply a server preference snapshot group by group: a
    /// group (dark / accent / settings) is adopted only when
    /// its server timestamp beats the local one, and adoption
    /// writes localStorage (per settings key, plus
    /// `settings:updated-at`) so the local timestamps never
    /// stay stale and re-win against the server later.
    fn apply_server_preferences(&self, response: &Value) {
        let local_dark_at = storage_get("layout:dark-mode-at")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if let (Some(server_dark), Some(server_at)) = (
            response.get("darkMode").and_then(Value::as_bool),
            response.get("darkModeAt").and_then(Value::as_f64),
        ) {
            if server_at > local_dark_at {
                if self.dark.get_untracked() != server_dark {
                    suppress_theme_transitions();
                }
                self.dark.set(server_dark);
                storage_set("layout:dark-mode", &json!(server_dark));
                storage_set("layout:dark-mode-at", &json!(server_at));
            }
        }
        let local_accent_at = storage_get("layout:accent-at")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if let (Some(server_accent), Some(server_at)) = (
            response.get("accent").and_then(Value::as_str),
            response.get("accentAt").and_then(Value::as_f64),
        ) {
            if valid_hex(server_accent) && server_at > local_accent_at {
                self.accent.set(server_accent.to_string());
                storage_set("layout:accent", &json!(server_accent));
                storage_set("layout:accent-at", &json!(server_at));
            }
        }
        if let Some(Value::Object(server_settings)) = response.get("settings") {
            let local_at = storage_get("settings:updated-at")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let server_at = response
                .get("settingsAt")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            if server_at > local_at && !server_settings.is_empty() {
                self.settings.set(server_settings.clone());
                for (key, storage_key) in SETTINGS_KEYS {
                    if let Some(value) = server_settings.get(*key) {
                        storage_set(storage_key, value);
                    }
                }
                storage_set("settings:updated-at", &json!(server_at));
            }
        }
    }

    /// Explicit xrf refresh (startup, config save). Supersedes any
    /// in-flight poll: the older response is discarded by sequence
    /// check instead of overwriting fresher data.
    pub async fn refresh_xrf(&self) {
        self.refresh_xrf_inner().await;
    }

    /// Poll xrf info; returns the delay until the next poll
    /// (60s normally, exponential backoff up to 5min on failure).
    /// Skips entirely while another xrf flight is in progress.
    pub async fn poll_xrf(&self) -> u64 {
        if self.poll.with_value(|p| p.xrf_inflight.is_some()) {
            return XRF_POLL_MS;
        }
        self.refresh_xrf_inner().await;
        let failures = self.poll.with_value(|p| p.xrf_failures);
        backoff_ms(XRF_POLL_MS, failures, XRF_POLL_BACKOFF_CAP_MS)
    }

    async fn refresh_xrf_inner(&self) -> bool {
        if api::mock_mode() {
            return true;
        }
        let seq = self.poll.with_value(|p| p.xrf_seq) + 1;
        self.poll.update_value(|p| {
            p.xrf_seq = seq;
            p.xrf_inflight = Some(seq);
        });
        let result = api::get_with_timeout("xrf", POLL_TIMEOUT_MS).await;
        // Only the latest, non-invalidated flight may commit.
        let eligible = self
            .poll
            .with_value(|p| p.xrf_seq == seq && seq > p.xrf_invalidated_through);
        let mut ok = false;
        if eligible {
            match result {
                Ok(response) if valid_xrf_payload(&response) => {
                    let start_ms = response
                        .get("ProcessStartTime")
                        .and_then(Value::as_str)
                        .map(|text| js_sys::Date::parse(text))
                        .filter(|ms| ms.is_finite())
                        .unwrap_or(0.0);
                    let info = XrfInfo {
                        version: response
                            .get("Version")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        build_variant: response
                            .get("BuildVariant")
                            .and_then(Value::as_str)
                            .unwrap_or("Generic")
                            .to_string(),
                        memory_kb: response
                            .get("MemoryUsage")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        start_ms,
                        global_config: response.get("GlobalConfig").cloned().unwrap_or(Value::Null),
                    };
                    let unchanged = self.xrf.with_untracked(|old| {
                        old.version == info.version
                            && old.build_variant == info.build_variant
                            && old.memory_kb == info.memory_kb
                            && old.start_ms == info.start_ms
                            && old.global_config == info.global_config
                    });
                    if !unchanged {
                        self.xrf.set(info);
                    }
                    self.xrf_stale.set(false);
                    ok = true;
                }
                Ok(_) => {
                    // Malformed payload: keep last good info.
                    self.xrf_stale.set(true);
                }
                Err(err) => {
                    if err.is_unauthorized() {
                        self.set_auth(AuthStatus::Unauthorized);
                    }
                    self.xrf_stale.set(true);
                }
            }
        }
        self.poll.update_value(|p| {
            if p.xrf_inflight == Some(seq) {
                p.xrf_inflight = None;
            }
            if eligible {
                if ok {
                    p.xrf_failures = 0;
                } else {
                    p.xrf_failures = p.xrf_failures.saturating_add(1);
                }
            }
        });
        ok
    }

    /// Explicit bot refresh (startup, login, after an action).
    /// Single-flight: if a fetch is already running this waits for
    /// it, then runs one follow-up flight so the caller never reads
    /// pre-action data; extra concurrent callers share that
    /// follow-up instead of queueing one each. Returns success.
    pub async fn refresh_bots(&self) -> bool {
        self.refresh_bots_inner(false).await
    }

    /// Poll the bot list; returns the delay until the next poll
    /// (1s while a bot is transitional, 2.5s normally, exponential
    /// backoff up to 30s on failure). Skips while a flight is
    /// already in progress.
    pub async fn poll_bots(&self) -> u64 {
        self.refresh_bots_inner(true).await;
        let failures = self.poll.with_value(|p| p.bots_failures);
        if failures > 0 {
            return backoff_ms(BOTS_POLL_MS, failures, BOTS_POLL_BACKOFF_CAP_MS);
        }
        let transitional = self
            .bots
            .with_untracked(|bots| bots.iter().any(|b| b.transitional()));
        if transitional {
            BOTS_POLL_TRANSITIONAL_MS
        } else {
            BOTS_POLL_MS
        }
    }

    async fn refresh_bots_inner(&self, poll: bool) -> bool {
        if api::mock_mode() {
            return true;
        }
        // Claim the single flight, waiting out an in-flight fetch
        // when this is an explicit refresh (see refresh_bots docs).
        let seq = {
            let mut waited_for: Option<u64> = None;
            let mut waited_ms = 0;
            loop {
                let inflight = self.poll.with_value(|p| p.bots_inflight);
                match inflight {
                    None => {
                        if let Some(waited) = waited_for {
                            let claimed = self.poll.with_value(|p| p.bots_rerun_claimed);
                            if claimed == Some(waited) {
                                // Another waiter already ran the
                                // follow-up flight for us.
                                return self.poll.with_value(|p| p.bots_last_ok);
                            }
                            self.poll.update_value(|p| {
                                p.bots_rerun_claimed = Some(waited);
                            });
                        }
                        let seq = self.poll.with_value(|p| p.bots_seq) + 1;
                        self.poll.update_value(|p| {
                            p.bots_seq = seq;
                            p.bots_inflight = Some(seq);
                        });
                        break seq;
                    }
                    Some(current) => {
                        if poll {
                            return self.poll.with_value(|p| p.bots_last_ok);
                        }
                        if waited_for.is_none() {
                            waited_for = Some(current);
                        }
                        // The flight has an 8s timeout; the cap only
                        // guards against a wedged timer.
                        if waited_ms >= POLL_TIMEOUT_MS + 4_000 {
                            return self.poll.with_value(|p| p.bots_last_ok);
                        }
                        sleep_ms(50).await;
                        waited_ms += 50;
                        if let Some(waited) = waited_for {
                            let invalidated = self.poll.with_value(|p| p.bots_invalidated_through);
                            if invalidated >= waited {
                                // Logged out while waiting: do not
                                // re-fetch against a dead session.
                                return false;
                            }
                        }
                    }
                }
            }
        };

        let result = api::get_with_timeout("bot/xrf", POLL_TIMEOUT_MS).await;
        let eligible = self
            .poll
            .with_value(|p| p.bots_seq == seq && seq > p.bots_invalidated_through);
        let mut ok = false;
        if eligible {
            match result {
                Ok(response) => match parse_bot_map(&response) {
                    Ok(bots) => {
                        self.commit_bots(bots);
                        ok = true;
                    }
                    Err(_) => {
                        // Malformed/duplicate payload: keep the last
                        // good list, flag stale, back off.
                        self.bots_stale.set(true);
                    }
                },
                Err(err) if err.message.contains("Couldn't find any bot") => {
                    // Fresh install: zero bots is a valid empty list,
                    // not an error (backend quirk both panels see).
                    self.commit_bots(Vec::new());
                    ok = true;
                }
                Err(err) => {
                    if err.is_unauthorized() {
                        self.set_auth(AuthStatus::Unauthorized);
                    }
                    self.bots_stale.set(true);
                }
            }
            if ok {
                self.bots_stale.set(false);
                self.bots_last_success_ms.set(js_sys::Date::now());
                self.mark_bots_loaded();
            }
        }
        self.poll.update_value(|p| {
            if p.bots_inflight == Some(seq) {
                p.bots_inflight = None;
            }
            if eligible {
                p.bots_last_ok = ok;
                if ok {
                    p.bots_failures = 0;
                } else {
                    p.bots_failures = p.bots_failures.saturating_add(1);
                }
            }
        });
        ok
    }

    /// Commit a validated bot list. Coarsely-equal lists (only
    /// time-remaining seconds / config churn moved — see Bot's
    /// PartialEq) refresh the stored copy silently, without
    /// notifying subscribers, so cards do not re-render every poll
    /// while untracked readers still see fresh config/time.
    fn commit_bots(&self, bots: Vec<Bot>) {
        let (coarse_same, exact_same) = self.bots.with_untracked(|old| {
            (
                old.len() == bots.len() && old.iter().zip(&bots).all(|(a, b)| a == b),
                old.len() == bots.len() && old.iter().zip(&bots).all(|(a, b)| a.exact_eq(b)),
            )
        });
        if coarse_same {
            if !exact_same {
                self.bots.update_untracked(|old| *old = bots);
            }
        } else {
            self.bots.set(bots);
        }
    }

    /// True only when the loaded global config proves no IPC
    /// password is set (open/loopback mode: `IPCPassword` is the
    /// empty string, not the masked placeholder). Unknown before
    /// the first xrf load, so callers must not hide logout then.
    pub fn ipc_password_known_absent(&self) -> bool {
        self.xrf.with(|info| {
            info.global_config.get("IPCPassword").and_then(Value::as_str) == Some("")
        })
    }

    pub fn logout(&self) {
        if api::mock_mode() {
            self.err("Mock mode — logout is disabled. Remove ?mock=1 to exit.");
            return;
        }
        if self.logging_out.get_untracked() {
            return; // double-click: one request already in flight
        }
        if self.unsaved.get_untracked() {
            // Logging out would discard the edits silently; the
            // unsaved guard owns that decision, so block here.
            self.err("You have unsaved changes — save or discard them before logging out.");
            return;
        }
        if self.ipc_password_known_absent() {
            // Open mode: the backend authenticates loopback
            // callers with no password/session, so there is
            // nothing to log out of — a "logout" would land on
            // the login page and the next probe (or refresh)
            // would walk straight back in. Say so instead.
            self.err(
                "No IPC password is set, so there is no login session to end.                  Set an IPC password in Config to require login.",
            );
            return;
        }
        self.logging_out.set(true);
        // Revoke the persistent session first and await it: a
        // refresh right after logout must land on the login
        // page, not resurrect the cookie session. The local
        // teardown runs only after the server confirms the
        // session is gone (401 counts: already gone), so the UI
        // never claims logged-out while the cookie is valid;
        // on failure the user stays logged in and can retry.
        let app = *self;
        leptos::task::spawn_local(async move {
            let gone = api::delete_session().await;
            app.logging_out.set(false);
            if gone {
                app.finish_logout();
                app.ok("Logged out.");
            } else {
                app.err("Logout failed — you are still logged in. Please try again.");
            }
        });
    }

    fn finish_logout(&self) {
        api::set_password(None);
        // Typed-secret control buffers must not survive logout
        // into the next login on this tab.
        crate::pages::config_editor::clear_secret_buffers();
        // Invalidate in-flight polls so a late response cannot
        // repopulate the list (or flip auth) after logout.
        self.poll.update_value(|p| {
            p.bots_invalidated_through = p.bots_seq;
            p.xrf_invalidated_through = p.xrf_seq;
            p.bots_failures = 0;
            p.xrf_failures = 0;
            p.bots_last_ok = false;
        });
        self.set_auth(AuthStatus::Unauthorized);
        self.bots.set(Vec::new());
        self.bots_stale.set(false);
        self.xrf_stale.set(false);
        self.bots_last_success_ms.set(0.0);
        // bots_loaded stays latched true by design (false -> true
        // only); show_bots_skeleton therefore stays false and a
        // re-login goes straight to the (refreshing) grid.
        self.unsaved.set(false);
        self.pending_route.set(None);
        self.logging_out.set(false);
        self.navigate_replace(Route::Setup);
    }
}

pub fn use_app() -> AppState {
    expect_context::<AppState>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_parse_and_paths() {
        assert_eq!(Route::parse("/bots"), Route::Bots);
        assert_eq!(Route::parse("/password-encrypt"), Route::PasswordEncrypt);
        assert_eq!(Route::parse("/ipc-hash"), Route::IpcHash);
        assert_eq!(Route::Bot("a b".into()).path(), "/bot/a%20b");
        assert!(matches!(Route::parse("/nope/deep"), Route::NotFound(_)));
        assert!(Route::Bot("Friday".into()).is_overlay());
        assert!(!Route::Console.is_overlay());
        assert_eq!(Route::parse("/console"), Route::Console);
        // Legacy /commands deep links land on the Console.
        assert_eq!(Route::parse("/commands"), Route::Console);
        assert_eq!(Route::Console.path(), "/console");
    }
}
