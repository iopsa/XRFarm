//! Global app state (Leptos context), routing, preferences.
//! Preferences use the same localStorage keys and the same server
//! snapshot (`/api/storage/xrfui-settings`) as the previous panel, so
//! switching panels keeps dark mode / accent / UI settings.

use crate::api::{self, AuthStatus};
use crate::model::Bot;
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
    Commands,
    Log,
    Config,
    MassEditor,
    Setup,
    Welcome,
}

impl Route {
    pub fn parse(path: &str) -> Route {
        let parts: Vec<&str> = path.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        match parts.as_slice() {
            [] | ["bots"] | ["home"] => Route::Bots,
            ["commands"] => Route::Commands,
            ["log"] => Route::Log,
            ["config"] | ["ui-config"] | ["xrf-config"] | ["xrf-bans"] => Route::Config,
            ["mass-editor"] => Route::MassEditor,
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
            _ => Route::Bots,
        }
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
            Route::Commands => "/commands".into(),
            Route::Log => "/log".into(),
            Route::Config => "/config".into(),
            Route::MassEditor => "/mass-editor".into(),
            Route::Setup => "/setup".into(),
            Route::Welcome => "/welcome".into(),
        }
    }

    /// Which header nav item lights up.
    pub fn nav(&self) -> &'static str {
        match self {
            Route::Commands => "Console",
            Route::Log => "Log",
            Route::Config => "Config",
            Route::MassEditor => "Mass Editor",
            _ => "Bots",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
}

#[derive(Debug, Clone, Default)]
pub struct XrfInfo {
    pub version: String,
    pub build_variant: String,
    pub memory_kb: u64,
    pub start_ms: f64,
    pub global_config: Value,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub route: RwSignal<Route>,
    pub auth: RwSignal<Option<AuthStatus>>,
    pub bots: RwSignal<Vec<Bot>>,
    pub bots_loaded: RwSignal<bool>,
    pub xrf: RwSignal<XrfInfo>,
    pub dark: RwSignal<bool>,
    pub accent: RwSignal<String>,
    pub settings: RwSignal<Map<String, Value>>,
    pub toasts: RwSignal<Vec<Toast>>,
    pub now_ms: RwSignal<f64>,
}

pub fn storage_get(key: &str) -> Option<Value> {
    let storage = web_sys::window()?.local_storage().ok()??;
    let raw = storage
        .get_item(&format!("xrf:{key}"))
        .ok()
        .flatten()
        .or_else(|| storage.get_item(&format!("xrf-ui:{key}")).ok().flatten())?;
    serde_json::from_str(&raw).ok()
}

pub fn storage_set(key: &str, value: &Value) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.set_item(&format!("xrf:{key}"), &value.to_string());
    }
}

pub fn storage_remove(key: &str) {
    if let Some(storage) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = storage.remove_item(&format!("xrf:{key}"));
        let _ = storage.remove_item(&format!("xrf-ui:{key}"));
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
    text.len() == 7
        && text.starts_with('#')
        && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

pub fn accent_rgb(hex: &str) -> (u8, u8, u8) {
    let parse = |range: std::ops::Range<usize>| {
        u8::from_str_radix(hex.get(range).unwrap_or("0"), 16).unwrap_or(0)
    };
    (parse(1..3), parse(3..5), parse(5..7))
}

/// UI settings from localStorage `settings:*` (same keys as Vue),
/// so pages reading app.settings see saved values before the
/// server snapshot arrives.
fn hydrate_settings() -> Map<String, Value> {
    const KEYS: &[(&str, &str)] = &[
        ("defaultView", "settings:default-view"),
        ("notificationPosition", "settings:notification-position"),
        ("nicknames", "settings:nicknames"),
        ("gameName", "settings:game-name"),
        ("displayCategories", "settings:display-categories"),
        ("selectedBots", "settings:selected-bots"),
        ("timestamps", "settings:timestamps"),
        ("tooltipDelay", "settings:tooltip-delay"),
        ("orderDisabledBotsLast", "settings:orderDisabledBotsLast"),
        ("previousAmount", "settings:previousAmount"),
        ("logInformation", "settings:logInformation"),
        ("logTimestamp", "settings:logTimestamp"),
        ("orderBotsNumeric", "settings:orderBotsNumeric"),
    ];
    let mut map = Map::new();
    for (key, storage_key) in KEYS {
        if let Some(value) = storage_get(storage_key) {
            map.insert(key.to_string(), value);
        }
    }
    map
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
        AppState {
            route: RwSignal::new(Route::parse(&path)),
            auth: RwSignal::new(None),
            bots: RwSignal::new(Vec::new()),
            bots_loaded: RwSignal::new(false),
            xrf: RwSignal::new(XrfInfo::default()),
            dark: RwSignal::new(initial_dark()),
            accent: RwSignal::new(initial_accent()),
            settings: RwSignal::new(hydrate_settings()),
            toasts: RwSignal::new(Vec::new()),
            now_ms: RwSignal::new(js_sys::Date::now()),
        }
    }

    pub fn navigate(&self, route: Route) {
        if let Some(window) = web_sys::window() {
            if let Ok(history) = window.history() {
                let _ = history.push_state_with_url(
                    &JsValue::NULL,
                    "",
                    Some(&route.path()),
                );
            }
        }
        self.route.set(route);
    }

    pub fn toast(&self, text: impl Into<String>, error: bool) {
        let id = (js_sys::Date::now() * 1000.0) as u64
            + (js_sys::Math::random() * 1000.0) as u64;
        self.toasts.update(|list| {
            list.push(Toast {
                id,
                text: text.into(),
                error,
            });
            if list.len() > 5 {
                list.remove(0);
            }
        });
        let toasts = self.toasts;
        set_timeout(
            move || toasts.update(|list| list.retain(|t| t.id != id)),
            std::time::Duration::from_millis(if error { 7000 } else { 4000 }),
        );
    }

    pub fn ok(&self, text: impl Into<String>) {
        self.toast(text, false);
    }
    pub fn err(&self, text: impl Into<String>) {
        self.toast(text, true);
    }

    pub fn authenticated(&self) -> bool {
        self.auth.get() == Some(AuthStatus::Authenticated)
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
    /// value). Best effort: on the login page this 401s and the
    /// local copy already saved the choice.
    pub fn post_preferences(&self) {
        if !self.authenticated() {
            return;
        }
        let snapshot = json!({
            "darkMode": self.dark.get_untracked(),
            "darkModeAt": storage_get("layout:dark-mode-at").unwrap_or(json!(0)),
            "accent": self.accent.get_untracked(),
            "accentAt": storage_get("layout:accent-at").unwrap_or(json!(0)),
            "settings": Value::Object(self.settings.get_untracked()),
            "settingsAt": storage_get("settings:updated-at").unwrap_or(json!(0)),
        });
        leptos::task::spawn_local(async move {
            let _ = api::post("storage/xrfui-settings", snapshot).await;
        });
    }

    /// Read server preferences after auth; newer timestamp wins.
    pub async fn fetch_preferences(&self) {
        let Ok(response) = api::get("storage/xrfui-settings").await else {
            return;
        };
        let local_dark_at = storage_get("layout:dark-mode-at")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if let (Some(server_dark), Some(server_at)) = (
            response.get("darkMode").and_then(Value::as_bool),
            response.get("darkModeAt").and_then(Value::as_f64),
        ) {
            if server_at > local_dark_at {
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
            if server_at >= local_at && !server_settings.is_empty() {
                self.settings.set(server_settings.clone());
            }
        }
    }

    pub async fn refresh_xrf(&self) {
        if let Ok(response) = api::get("xrf").await {
            let start_ms = response
                .get("ProcessStartTime")
                .and_then(Value::as_str)
                .map(|text| js_sys::Date::parse(text))
                .unwrap_or(0.0);
            self.xrf.set(XrfInfo {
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
                global_config: response
                    .get("GlobalConfig")
                    .cloned()
                    .unwrap_or(Value::Null),
            });
        }
    }

    pub async fn refresh_bots(&self) -> bool {
        match api::get("bot/xrf").await {
            Ok(response) => {
                let mut bots: Vec<Bot> = response
                    .as_object()
                    .map(|map| {
                        map.values().filter_map(Bot::from_value).collect()
                    })
                    .unwrap_or_default();
                bots.sort_by(|a, b| a.name.cmp(&b.name));
                // Skip the commit when nothing changed so cards do
                // not re-render every poll (previous panel does the same).
                let unchanged = self.bots_loaded.get_untracked()
                    && self.bots.with_untracked(|old| *old == bots);
                if !unchanged {
                    self.bots.set(bots);
                }
                self.bots_loaded.set(true);
                true
            }
            Err(err) => {
                if err.message.contains("Couldn't find any bot") {
                    // Fresh install: zero bots is a valid empty list,
                    // not an error (backend quirk both panels see).
                    self.bots.set(Vec::new());
                    self.bots_loaded.set(true);
                    return true;
                }
                if err.is_unauthorized() {
                    self.auth.set(Some(AuthStatus::Unauthorized));
                }
                false
            }
        }
    }

    pub fn logout(&self) {
        api::set_password(None);
        self.auth.set(Some(AuthStatus::Unauthorized));
        self.bots.set(Vec::new());
        self.bots_loaded.set(false);
        self.navigate(Route::Setup);
    }
}

pub fn use_app() -> AppState {
    expect_context::<AppState>()
}
