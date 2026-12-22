//! Schema-driven config editor shared by the bot config modal, the
//! merged Configuration page and (by design) the Mass Editor.
//!
//! Schema source: `GET /swagger/XRF/swagger.json`, the same document
//! the previous panel reads. The bot/global config schemas live in the
//! `BotConfig` / `GlobalConfig` properties of the POST request bodies
//! (`/Api/Bot/{botNames}`, `/Api/XRF`) and carry everything the editor
//! needs: types, formats, defaults, enum name->value maps
//! (`x-definition`, `format: "flags"` for flag enums), ranges,
//! `x-security-critical`, `x-key-type` for dictionaries and
//! `uniqueItems` for hash sets. The `/api/type/...` decomposition was
//! rejected: it only reports coarse .NET type names and defaults, with
//! no enum/flag/dictionary detail.
//!
//! The swagger fetch attaches the in-memory IPC password when one
//! is set (the backend also allows the bare bootstrap fetch), is
//! single-flight, and its cache expires after five minutes so a
//! restarted/upgraded backend's schema is picked up.
//!
//! Model contract: the editor edits a whole config object in an
//! `RwSignal<Value>` in place. Fields the schema hides, and unknown
//! extra keys already in the model, are never touched, so posting the
//! whole model back preserves them. Secret fields
//! (password/parental-code/trade-token) render empty with a
//! "<keep unchanged>" placeholder when a value is stored: the server
//! masks stored secrets in GET responses and treats the posted mask
//! as "keep", so an untouched field round-trips the mask and an
//! emptied field restores it instead of clearing the secret. Typing a
//! new value replaces it, and the explicit Clear button posts an
//! empty string, which the server treats as clearing the secret.
//!
//! Field controls keep small local buffers (number/secret/tag entry),
//! so remount the editor (e.g. key it) when swapping in a different
//! bot's model rather than replacing the model under a mounted editor.

use crate::api;
use crate::model::clean_game_name;
use crate::state::use_app;
use crate::ui::icon;
use leptos::prelude::*;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Headers, Request, RequestInit, Response};

// ---------------------------------------------------------------------
// Schema model
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaKind {
    Bot,
    Global,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FieldKind {
    Boolean,
    Text,
    /// 64-bit integer edited as its exact `s_<field>` string twin.
    UInt64,
    /// byte / uint16 / uint32; `max` is the type ceiling.
    Number {
        max: u64,
    },
    Enum {
        values: Vec<(String, Value)>,
    },
    Flag {
        values: Vec<(String, i64)>,
    },
    List {
        element: Box<FieldSchema>,
    },
    HashSet {
        element: Box<FieldSchema>,
    },
    Dictionary {
        key: Box<FieldSchema>,
        value: Box<FieldSchema>,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldSchema {
    /// Config property name as the server spells it (`SteamLogin`).
    pub param: String,
    /// Key actually read/written in the model (`s_SteamOwnerID` for
    /// uint64 fields, otherwise the same as `param`).
    pub param_name: String,
    /// Display label; falls back to `param`.
    pub label: Option<String>,
    pub help: Option<String>,
    pub kind: FieldKind,
    /// Schema default. `None` for security-critical fields: an
    /// untouched one must stay absent/unchanged, never become null.
    pub default: Option<Value>,
    pub nullable: bool,
    pub security_critical: bool,
    /// Exact decimal text (schema bounds can exceed f64 precision).
    pub minimum: Option<String>,
    pub maximum: Option<String>,
    pub max_items: Option<usize>,
    /// Extra values that are valid despite the declared range
    /// (e.g. `0` for SteamOwnerID), not a whitelist.
    pub valid_values: Vec<Value>,
    pub placeholder: Option<String>,
}

impl FieldSchema {
    fn blank(param: &str, kind: FieldKind) -> FieldSchema {
        FieldSchema {
            param: param.to_string(),
            param_name: param.to_string(),
            label: None,
            help: None,
            kind,
            default: None,
            nullable: false,
            security_critical: false,
            minimum: None,
            maximum: None,
            max_items: None,
            valid_values: Vec::new(),
            placeholder: None,
        }
    }

    /// Manual field constructors for non-schema editors (UI settings).
    pub fn boolean(param: &str, label: &str, help: &str, default: bool) -> FieldSchema {
        let mut field = FieldSchema::blank(param, FieldKind::Boolean);
        field.label = Some(label.to_string());
        field.help = Some(help.to_string());
        field.default = Some(json!(default));
        field
    }

    pub fn enumeration(
        param: &str,
        label: &str,
        help: &str,
        values: Vec<(String, Value)>,
        default: Value,
    ) -> FieldSchema {
        let mut field = FieldSchema::blank(param, FieldKind::Enum { values });
        field.label = Some(label.to_string());
        field.help = Some(help.to_string());
        field.default = Some(default);
        field
    }

    pub fn flag(
        param: &str,
        label: &str,
        help: &str,
        values: Vec<(String, i64)>,
        default: i64,
    ) -> FieldSchema {
        let mut field = FieldSchema::blank(param, FieldKind::Flag { values });
        field.label = Some(label.to_string());
        field.help = Some(help.to_string());
        field.default = Some(json!(default));
        field
    }

    pub fn display_label(&self) -> String {
        self.label.clone().unwrap_or_else(|| self.param.clone())
    }

    fn is_secret(&self) -> bool {
        let param = self.param.to_ascii_lowercase();
        param.contains("password") || param.contains("parentalcode") || param.contains("tradetoken")
    }
}

/// Synthetic bot-name field. `Name` is not part of the BotConfig
/// schema; the bot config page binds it to a separate signal and
/// renames through `POST bot/{name}/rename` on save.
pub fn name_field() -> FieldSchema {
    let mut field = FieldSchema::blank("Name", FieldKind::Text);
    field.help = Some(
        "The bot's name in this panel and its config file name. Changing it renames the bot when you save."
            .to_string(),
    );
    field
}

#[derive(Debug, Clone, PartialEq)]
pub struct Category {
    pub name: String,
    pub description: String,
    pub fields: Vec<String>,
}

fn category(name: &str, description: &str, fields: &[&str]) -> Category {
    Category {
        name: name.to_string(),
        description: description.to_string(),
        fields: fields.iter().map(|f| f.to_string()).collect(),
    }
}

/// "Modern cards" grouping (user choice 2026-12-12), same groups and
/// descriptions as the previous panel. Fields not listed land in "Other".
pub fn bot_categories() -> Vec<Category> {
    vec![
        category(
            "Account",
            "How this bot signs in, and how friends see it.",
            &[
                "Name",
                "SteamLogin",
                "SteamPassword",
                "PasswordFormat",
                "Enabled",
                "OnlineStatus",
                "BotBehaviour",
            ],
        ),
        category(
            "Idle games",
            "Played when no card drops remain. Any playable game may be added.",
            &["GamesPlayedWhileIdle"],
        ),
        category(
            "Farming",
            "How this bot hunts trading-card drops.",
            &["FarmingPreferences", "FarmingOrders", "HoursUntilCardDrops"],
        ),
        category(
            "Trading",
            "What may leave this inventory without asking you.",
            &[
                "SteamTradeToken",
                "AcceptGifts",
                "TradingPreferences",
                "TradeCheckPeriod",
                "SendTradePeriod",
                "CompleteTypesToSend",
                "LootableTypes",
                "TransferableTypes",
                "MatchableTypes",
            ],
        ),
        category(
            "Access & safety",
            "Who may command this bot, and Family View.",
            &["SteamUserPermissions", "SteamParentalCode"],
        ),
        category(
            "Connection",
            "Optional web proxy for this bot's Steam web requests.",
            &["WebProxy", "WebProxyUsername", "WebProxyPassword"],
        ),
        category(
            "Customization",
            "How the login looks to Steam, and leftover preferences.",
            &[
                "GamingDeviceType",
                "MachineName",
                "OnlineFlags",
                "RedeemingPreferences",
            ],
        ),
    ]
}

pub fn global_categories() -> Vec<Category> {
    vec![
        category(
            "Owner & access",
            "Who commands the bots, and who may open this panel.",
            &["SteamOwnerID", "IPCPassword", "IPCPasswordFormat"],
        ),
        category(
            "Farming rhythm",
            "How often bots look for card drops, and how patiently they retry.",
            &[
                "FarmingDelay",
                "MaxFarmingTime",
                "MinFarmingDelayAfterBlock",
            ],
        ),
        category(
            "Trading",
            "Limits that apply to trade offers across the farm.",
            &["MaxTradeHoldDuration"],
        ),
        category(
            "Connection",
            "Optional web proxy for Steam web requests.",
            &["WebProxy", "WebProxyUsername", "WebProxyPassword"],
        ),
        category(
            "Customization",
            "Accounts the farm should keep at arm's length.",
            &["Blacklist"],
        ),
    ]
}

pub fn category_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    slug.trim_end_matches('-').to_string()
}

pub fn scroll_to_id(id: &str) {
    if let Some(element) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(id))
    {
        // Respect reduced motion, and move focus to the section
        // heading so keyboard/screen-reader users land where the
        // tab click scrolled to (tabindex=-1: focusable, not in
        // the tab order).
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_behavior(if crate::ui::prefers_reduced_motion() {
            web_sys::ScrollBehavior::Auto
        } else {
            web_sys::ScrollBehavior::Smooth
        });
        options.set_block(web_sys::ScrollLogicalPosition::Start);
        element.scroll_into_view_with_scroll_into_view_options(&options);
        let heading = element
            .query_selector("h2, h3")
            .ok()
            .flatten()
            .unwrap_or_else(|| element.clone());
        let _ = heading.set_attribute("tabindex", "-1");
        if let Ok(heading) = heading.dyn_into::<web_sys::HtmlElement>() {
            let _ = heading.focus();
        }
    }
}

// ---------------------------------------------------------------------
// Help texts (plain English, written for XRFarm's actual behaviour)
// ---------------------------------------------------------------------

fn parameter_help(param: &str) -> Option<&'static str> {
    Some(match param {
        // Bot config
        "AcceptGifts" => "Automatically accept games gifted to this bot. Off means you accept gifts yourself in Steam. Default: off.",
        "BotBehaviour" => "Small automatic housekeeping: rejecting invalid friend/group invites and trade offers, marking messages as read. Leave all unticked to do none of it. Default: nothing ticked.",
        "CompleteTypesToSend" => "When items are sent to the master account (loot), these types are only sent as complete sets, e.g. a full set of trading cards. Default: none.",
        "Enabled" => "Turns this bot on or off. Enabled bots log in and farm; disabled bots stay offline. Default: off for a new bot.",
        "FarmingOrders" => "The order games are farmed in, e.g. fewest card drops left first. Leave empty to let the bot decide. Default: empty.",
        "FarmingPreferences" => "Extra farming behaviour: pause by default, skip refundable or unplayed games, send farmed items to the master when done. Default: nothing ticked.",
        "GamesPlayedWhileIdle" => "Games the bot pretends to play when no cards remain, so playtime keeps growing. Type a name or AppID and pick from the list; owning the game is not required. Default: none.",
        "GamingDeviceType" => "What device Steam thinks this bot is on, e.g. a normal PC or a Steam Deck. Only changes how the login looks. Default: StandardPC.",
        "HoursUntilCardDrops" => "Playtime a game needs before Steam starts dropping its cards. Games below it are farmed together first; 0 if drops start right away. Default: 3.",
        "LootableTypes" => "Item types the loot command may send to the master account. Default: booster packs, foil cards and trading cards.",
        "MachineName" => "Computer name Steam sees at login. Empty uses this computer's real name. Changing it looks like a new device, so a Steam Guard check may follow.",
        "MatchableTypes" => "Item types that may be traded when SteamTradeMatcher is on. Default: trading cards only.",
        "OnlineFlags" => "Extra details shown with the bot's Steam status, e.g. appearing on mobile or in VR. Most people leave this empty. Default: nothing ticked.",
        "OnlineStatus" => "Status shown on the bot's Steam profile after login: Online, Busy, Away, Snooze, LookingToTrade, LookingToPlay or Invisible. Default: Online.",
        "PasswordFormat" => "How the Steam password is stored: plain text, encrypted (AES), or read from a file/environment variable. In this panel, pick the format, type the real password above and Save — XRFarm encrypts it for storage itself. Do NOT paste output from the Password Encrypt tool here; that output is only for editing the config file directly. With EnvironmentVariable, SteamPassword holds the variable name; with File, the file path. Default: PlainText.",
        "RedeemingPreferences" => "What happens to game keys received in Steam chat: forward to the master, share with other bots, or keep keys for owned games. Default: nothing ticked, keys redeem on this bot.",
        "SendTradePeriod" => "How often, in days, farmed items are automatically sent to the master account. 0 turns this off. Default: 0.",
        "SteamLogin" => "The Steam account name this bot logs in with. Always fill it in here; empty only for bots that should ask at startup.",
        "SteamParentalCode" => "Steam Family View PIN for this account, if Family View is on. Leave empty otherwise. An untouched field keeps the stored PIN.",
        "SteamPassword" => "Password of the Steam account above. In this panel, type the real password and Save — XRFarm encrypts it for storage itself (see PasswordFormat). Do NOT paste an encrypted value from the Password Encrypt tool here; that tool's output is only for editing the config file directly. If PasswordFormat is EnvironmentVariable, enter the variable name here instead; if File, enter the file path. Leave the field untouched to keep the stored password.",
        "SteamTradeToken" => "Trade token so other accounts can send trade offers without being friends (Steam trade offer privacy settings). Empty if the bot only trades with friends.",
        "SteamUserPermissions" => "Steam accounts that may command this bot: FamilySharing (borrow the library), Operator (most commands) or Master (full control, receives loot). One SteamID per row.",
        "TradeCheckPeriod" => "How often, in seconds, the bot checks for trade offers to accept automatically, e.g. donations. Default: 60.",
        "TradingPreferences" => "Which offers the bot accepts by itself. AcceptDonations accepts give-only offers; offers asking for the bot's items always wait for you. SteamTradeMatcher enables fair card-for-card trades. Default: nothing ticked.",
        "TransferableTypes" => "Item types the transfer command may move to another account. Default: booster packs, foil cards and trading cards.",
        // Global config
        "Blacklist" => "Games the bots must never farm, by AppID, e.g. a game you play yourself. Default: empty.",
        "FarmingDelay" => "How often, in minutes, bots check for new games to farm. Lower reacts quicker but asks Steam more often. Default: 15.",
        "IPCPassword" => "Password for this web panel. In this panel, type the real password and Save — XRFarm hashes it for storage itself (see IPCPasswordFormat). Do NOT paste a hash from the IPC Hash tool here; that tool's output is only for editing the config file directly. Empty means no password, and the panel then only listens on this computer (127.0.0.1). Always set one before exposing the panel. A new password takes effect as soon as you save; leave the field untouched to keep the current one.",
        "IPCPasswordFormat" => "How the panel password is stored: plain text, or hashed (SCrypt/Pbkdf2) so it cannot be read back. In this panel, pick the format, type the real password above and Save — XRFarm hashes it itself. Do NOT paste output from the IPC Hash tool here; that output is only for editing the config file directly. Changing the format requires entering the actual password. Default: PlainText.",
        "MaxFarmingTime" => "Longest time, in hours, a bot farms one game in a single session before moving on. Default: 10.",
        "MaxTradeHoldDuration" => "Trade offers with a hold longer than this many days are not accepted automatically. Default: 15.",
        "MinFarmingDelayAfterBlock" => "After Steam rate-limits a bot, wait at least this many minutes before checking for cards again. Default: 60.",
        "SteamOwnerID" => "SteamID of the owner account. Bots accept its commands as master and send looted items to it. 0 means no owner is set.",
        // Both
        "WebProxy" => "Send Steam web traffic through a proxy, written as address:port (or a proxy URL). On a bot this overrides the global proxy. Empty means a direct connection; most people leave this empty.",
        "WebProxyPassword" => "Password for the proxy above, if it needs one. Leave untouched to keep the stored password.",
        "WebProxyUsername" => "Username for the proxy above, if it needs one. Leave empty otherwise.",
        _ => return None,
    })
}

// ---------------------------------------------------------------------
// Schema loading
// ---------------------------------------------------------------------

thread_local! {
    static SWAGGER_CACHE: RefCell<Option<(f64, Value)>> = const { RefCell::new(None) };
    static SWAGGER_INFLIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

const SWAGGER_CACHE_TTL_MS: f64 = 300_000.0;

fn swagger_cached() -> Option<Value> {
    SWAGGER_CACHE.with(|cache| {
        cache
            .borrow()
            .as_ref()
            .filter(|(fetched_at, _)| js_sys::Date::now() - fetched_at < SWAGGER_CACHE_TTL_MS)
            .map(|(_, document)| document.clone())
    })
}

/// Config fields kept only so ASF config files keep loading; the
/// server never reads them, so the panel does not show them. Values
/// already in a config survive saves because the whole loaded model
/// is posted back and unrendered fields are never modified.
fn hidden_fields(kind: SchemaKind) -> &'static [&'static str] {
    match kind {
        SchemaKind::Bot => &["UseLoginKeys"],
        SchemaKind::Global => &[
            "AutoRestart",
            "CommandPrefix",
            "ConfirmationsLimiterDelay",
            "ConnectionTimeout",
            "CurrentCulture",
            "Debug",
            "DefaultBot",
            "FilterBadBots",
            "GiftsLimiterDelay",
            "Headless",
            "IdleFarmingPeriod",
            "InventoryLimiterDelay",
            // IPC is built in and always on; nothing to switch.
            "IPC",
            "LicenseID",
            "LoginLimiterDelay",
            "OptimizationMode",
            "PluginsUpdateList",
            "PluginsUpdateMode",
            "ShutdownIfPossible",
            "SteamMessagePrefix",
            "SteamProtocols",
            "UpdateChannel",
            "UpdatePeriod",
            "WebLimiterDelay",
        ],
    }
}

async fn fetch_swagger() -> Result<Value, String> {
    // Mock mode is fully offline: load_schema serves a built-in
    // representative schema instead of fetching.
    if api::mock_mode() {
        return Err("Mock mode — the config schema was not fetched.".to_string());
    }
    // Single-flight: parallel editor mounts share one fetch;
    // waiters re-check the cache, and one becomes the fetcher if
    // the first attempt failed.
    loop {
        if let Some(cached) = swagger_cached() {
            return Ok(cached);
        }
        if !SWAGGER_INFLIGHT.with(|inflight| inflight.get()) {
            break;
        }
        let promise = js_sys::Promise::new(&mut |resolve, _reject| {
            if let Some(window) = web_sys::window() {
                let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 50);
            }
        });
        let _ = JsFuture::from(promise).await;
    }
    SWAGGER_INFLIGHT.with(|inflight| inflight.set(true));
    let outcome = fetch_swagger_once().await;
    SWAGGER_INFLIGHT.with(|inflight| inflight.set(false));
    outcome
}

async fn fetch_swagger_once() -> Result<Value, String> {
    let headers = Headers::new().map_err(|_| "headers".to_string())?;
    let _ = headers.set("Accept", "application/json");
    if let Some(password) = api::password() {
        let _ = headers.set("Authentication", &password);
    }
    let init = RequestInit::new();
    init.set_method("GET");
    init.set_headers(&headers);
    // Bounded like every other non-polling request.
    let controller = web_sys::AbortController::new().ok();
    if let Some(controller) = &controller {
        init.set_signal(Some(&controller.signal()));
    }
    let request = Request::new_with_str_and_init("/swagger/XRF/swagger.json", &init)
        .map_err(|_| "request".to_string())?;
    let window = web_sys::window().ok_or_else(|| "no window".to_string())?;
    let timer = controller.as_ref().and_then(|controller| {
        let controller = controller.clone();
        let closure = Closure::once_into_js(move || controller.abort());
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                closure.unchecked_ref(),
                api::DEFAULT_TIMEOUT_MS,
            )
            .ok()
    });
    let outcome = async {
        let response: Response = JsFuture::from(window.fetch_with_request(&request))
            .await
            .map_err(|_| "Network Error".to_string())?
            .dyn_into()
            .map_err(|_| "response".to_string())?;
        let status = response.status();
        let text = JsFuture::from(response.text().map_err(|_| "body".to_string())?)
            .await
            .map_err(|_| "body".to_string())?
            .as_string()
            .unwrap_or_default();
        if status != 200 {
            return Err(format!("Could not load the config schema (HTTP {status})"));
        }
        let document: Value =
            serde_json::from_str(&text).map_err(|_| "Invalid config schema".to_string())?;
        if !document.is_object() || document.get("paths").is_none() {
            return Err("Invalid config schema".to_string());
        }
        Ok(document)
    }
    .await;
    if let Some(timer) = timer {
        window.clear_timeout_with_handle(timer);
    }
    let document = outcome?;
    SWAGGER_CACHE.with(|cache| *cache.borrow_mut() = Some((js_sys::Date::now(), document.clone())));
    Ok(document)
}

fn deref<'a>(document: &'a Value, schema: &'a Value) -> &'a Value {
    let mut current = schema;
    for _ in 0..8 {
        let Some(reference) = current.get("$ref").and_then(Value::as_str) else {
            return current;
        };
        let Some(name) = reference.rsplit('/').next() else {
            return current;
        };
        match document
            .get("components")
            .and_then(|c| c.get("schemas"))
            .and_then(|s| s.get(name))
        {
            Some(target) => current = target,
            None => return current,
        }
    }
    current
}

fn schema_types(schema: &Value) -> Vec<String> {
    match schema.get("type") {
        Some(Value::String(single)) => vec![single.clone()],
        Some(Value::Array(many)) => many
            .iter()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn bound_text(schema: &Value, key: &str) -> Option<String> {
    schema.get(key).and_then(|value| match value {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    })
}

fn key_kind(x_key_type: Option<&str>) -> FieldKind {
    match x_key_type {
        Some("System.Boolean") => FieldKind::Boolean,
        Some("System.Byte") => FieldKind::Number { max: 255 },
        Some("System.UInt16") => FieldKind::Number { max: 65_535 },
        Some("System.UInt32") => FieldKind::Number { max: 4_294_967_295 },
        Some("System.UInt64") => FieldKind::UInt64,
        Some("System.String") | Some("System.Guid") => FieldKind::Text,
        _ => FieldKind::Unknown,
    }
}

/// Resolve one property schema (nested `$ref`s are followed here).
fn resolve_field(document: &Value, param: &str, raw_schema: &Value) -> FieldSchema {
    let schema = deref(document, raw_schema);
    let mut field = FieldSchema::blank(param, FieldKind::Unknown);
    field.help = parameter_help(param).map(str::to_string);
    field.security_critical = schema
        .get("x-security-critical")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    field.minimum = bound_text(schema, "minimum");
    field.maximum = bound_text(schema, "maximum");
    field.max_items = schema
        .get("maxItems")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    if let Some(values) = schema.get("x-valid-values").and_then(Value::as_array) {
        field.valid_values = values.clone();
    }
    // Security-critical fields get no default: untouched stays out of
    // the post / keeps the stored value, a null would clear it.
    if !field.security_critical {
        if let Some(default) = raw_schema.get("default").or_else(|| schema.get("default")) {
            field.default = Some(default.clone());
        }
    }
    if param == "SteamLogin" {
        field.placeholder = Some("<keep unchanged>".to_string());
    }

    // Enums carry their name -> value map in x-definition.
    if let Some(definition) = schema.get("x-definition").and_then(Value::as_object) {
        let mut pairs: Vec<(String, i64)> = definition
            .iter()
            .filter_map(|(name, value)| value.as_i64().map(|v| (name.clone(), v)))
            .collect();
        pairs.sort_by_key(|(_, value)| *value);
        field.kind = if schema.get("format").and_then(Value::as_str) == Some("flags") {
            FieldKind::Flag { values: pairs }
        } else {
            FieldKind::Enum {
                values: pairs
                    .into_iter()
                    .map(|(name, value)| (name, json!(value)))
                    .collect(),
            }
        };
        return field;
    }

    let types = schema_types(schema);
    field.nullable = types.iter().any(|t| t == "null");
    let format = schema.get("format").and_then(Value::as_str).unwrap_or("");
    field.kind = match format {
        "uint8" => FieldKind::Number { max: 255 },
        "uint16" => FieldKind::Number { max: 65_535 },
        "uint32" => FieldKind::Number { max: 4_294_967_295 },
        "uint64" => FieldKind::UInt64,
        "uuid" => FieldKind::Text,
        _ if types.iter().any(|t| t == "boolean") => FieldKind::Boolean,
        _ if types.iter().any(|t| t == "string") => FieldKind::Text,
        _ if types.iter().any(|t| t == "array") => {
            let items = schema.get("items").cloned().unwrap_or(Value::Null);
            let element = Box::new(resolve_field(document, "", &items));
            if schema
                .get("uniqueItems")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                FieldKind::HashSet { element }
            } else {
                FieldKind::List { element }
            }
        }
        _ if types.iter().any(|t| t == "object")
            && schema.get("additionalProperties").is_some() =>
        {
            let value_schema = schema
                .get("additionalProperties")
                .cloned()
                .unwrap_or(Value::Null);
            let mut key = FieldSchema::blank(
                "",
                key_kind(schema.get("x-key-type").and_then(Value::as_str)),
            );
            key.param_name = String::new();
            FieldKind::Dictionary {
                key: Box::new(key),
                value: Box::new(resolve_field(document, "", &value_schema)),
            }
        }
        _ if types.iter().any(|t| t == "integer" || t == "number") => {
            FieldKind::Number { max: 4_294_967_295 }
        }
        _ => FieldKind::Unknown,
    };
    if field.kind == FieldKind::UInt64 {
        field.param_name = format!("s_{param}");
    }
    field
}

/// Load the editor schema for a bot or the global config.
/// Representative built-in schema for mock mode, so config pages
/// render offline instead of erroring. Saves still refuse.
fn mock_schema(kind: SchemaKind) -> Vec<FieldSchema> {
    let text = |param: &str| {
        let mut field = FieldSchema::blank(param, FieldKind::Text);
        field.help = parameter_help(param).map(str::to_string);
        field
    };
    let number = |param: &str, default: i64| {
        let mut field = FieldSchema::blank(param, FieldKind::Number { max: 4_294_967_295 });
        field.help = parameter_help(param).map(str::to_string);
        field.default = Some(json!(default));
        field
    };
    match kind {
        SchemaKind::Global => vec![
            text("IPCPassword"),
            FieldSchema::enumeration(
                "IPCPasswordFormat",
                "IPCPasswordFormat",
                parameter_help("IPCPasswordFormat").unwrap_or_default(),
                vec![
                    ("PlainText".to_string(), json!(0)),
                    ("SCrypt".to_string(), json!(1)),
                    ("Pbkdf2".to_string(), json!(2)),
                ],
                json!(0),
            ),
            number("FarmingDelay", 15),
            number("MaxFarmingTime", 10),
            {
                let mut field = FieldSchema::blank(
                    "Blacklist",
                    FieldKind::HashSet {
                        element: Box::new(FieldSchema::blank(
                            "",
                            FieldKind::Number { max: 4_294_967_295 },
                        )),
                    },
                );
                field.help = parameter_help("Blacklist").map(str::to_string);
                field.default = Some(json!([]));
                field
            },
        ],
        SchemaKind::Bot => vec![
            text("SteamLogin"),
            text("SteamPassword"),
            FieldSchema::boolean(
                "Enabled",
                "Enabled",
                parameter_help("Enabled").unwrap_or_default(),
                false,
            ),
            FieldSchema::enumeration(
                "OnlineStatus",
                "OnlineStatus",
                parameter_help("OnlineStatus").unwrap_or_default(),
                vec![
                    ("Online".to_string(), json!(1)),
                    ("Busy".to_string(), json!(2)),
                    ("Away".to_string(), json!(3)),
                ],
                json!(1),
            ),
            number("HoursUntilCardDrops", 3),
            {
                let mut field = FieldSchema::blank(
                    "GamesPlayedWhileIdle",
                    FieldKind::HashSet {
                        element: Box::new(FieldSchema::blank(
                            "",
                            FieldKind::Number { max: 4_294_967_295 },
                        )),
                    },
                );
                field.help = parameter_help("GamesPlayedWhileIdle").map(str::to_string);
                field.default = Some(json!([]));
                field
            },
        ],
    }
}

pub async fn load_schema(kind: SchemaKind) -> Result<Vec<FieldSchema>, String> {
    if api::mock_mode() {
        return Ok(mock_schema(kind));
    }
    let document = fetch_swagger().await?;
    let (path, property) = match kind {
        SchemaKind::Bot => ("/Api/Bot/{botNames}", "BotConfig"),
        SchemaKind::Global => ("/Api/XRF", "GlobalConfig"),
    };
    let body_schema = document
        .get("paths")
        .and_then(|paths| paths.get(path))
        .and_then(|op| op.get("post"))
        .and_then(|post| post.get("requestBody"))
        .and_then(|body| body.get("content"))
        .and_then(|content| content.get("application/json"))
        .and_then(|json| json.get("schema"))
        .ok_or_else(|| format!("No {property} schema in the OpenAPI document"))?;
    let body_schema = deref(&document, body_schema);
    let config_schema = body_schema
        .get("properties")
        .and_then(|props| props.get(property))
        .ok_or_else(|| format!("No {property} schema in the OpenAPI document"))?;
    let config_schema = deref(&document, config_schema);
    let properties = config_schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("No {property} properties in the OpenAPI document"))?;

    let hidden = hidden_fields(kind);
    let mut fields = Vec::new();
    for (param, property_schema) in properties {
        if hidden.contains(&param.as_str()) {
            continue;
        }
        // uint64 properties are listed twice; the s_ copy is the
        // string twin and is derived from the numeric property.
        if param.starts_with("s_") {
            continue;
        }
        fields.push(resolve_field(&document, param, property_schema));
    }
    Ok(fields)
}

// ---------------------------------------------------------------------
// Model helpers
// ---------------------------------------------------------------------

/// Normalize a loaded config for editing: every uint64 field gets its
/// exact `s_<field>` string twin and the numeric twin is dropped, so
/// a save can never post a rounded ID back. (Rust's `Value` keeps
/// u64 exact, unlike JS, so deriving the twin here is lossless.)
pub fn normalize_model(model: &mut Value, schema: &[FieldSchema]) {
    let Some(object) = model.as_object_mut() else {
        return;
    };
    for field in schema {
        if field.kind != FieldKind::UInt64 {
            continue;
        }
        if object.contains_key(&field.param_name) {
            object.remove(&field.param);
        } else if let Some(numeric) = object.remove(&field.param) {
            let text = match &numeric {
                Value::Number(number) => number.to_string(),
                Value::String(text) => text.clone(),
                _ => continue,
            };
            object.insert(field.param_name.clone(), Value::String(text));
        }
    }
}

/// Copy of a model ready to post: numeric uint64 twins stripped
/// wherever the exact `s_` string is present.
pub fn strip_for_post(model: &Value) -> Value {
    let mut copy = model.clone();
    if let Some(object) = copy.as_object_mut() {
        let twins: Vec<String> = object
            .keys()
            .filter_map(|key| key.strip_prefix("s_").map(str::to_string))
            .collect();
        for twin in twins {
            object.remove(&twin);
        }
    }
    copy
}

/// JSON equality tolerant of int/float spelling (`15` vs `15.0`)
/// without losing precision on big integers: integer-like numbers
/// compare exactly, a float only compares equal below 2^53.
fn json_value_eq(a: &Value, b: &Value) -> bool {
    if a == b {
        return true;
    }
    let (Value::Number(a), Value::Number(b)) = (a, b) else {
        return false;
    };
    match (a.as_i64(), b.as_i64()) {
        (Some(a), Some(b)) => return a == b,
        _ => {}
    }
    match (a.as_u64(), b.as_u64()) {
        (Some(a), Some(b)) => return a == b,
        _ => {}
    }
    match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => {
            a == b && a.abs() < 9_007_199_254_740_992.0 && b.abs() < 9_007_199_254_740_992.0
        }
        _ => false,
    }
}

/// Does `value` spell the field's schema default? UInt64 fields
/// live in the model as their exact `s_` string twin while the
/// schema default is numeric, so compare decimal text there.
fn is_schema_default(field: &FieldSchema, value: &Value) -> bool {
    let Some(default) = &field.default else {
        return false;
    };
    if json_value_eq(value, default) {
        return true;
    }
    if field.kind == FieldKind::UInt64 {
        let text = |v: &Value| match v {
            Value::String(text) => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        };
        return text(value).is_some() && text(value) == text(default);
    }
    false
}

/// Semantic equality of one config key across two models: an
/// absent key equals a present key holding exactly the schema
/// default (the server applies that default anyway), so merely
/// materialising a default is not a change. Careful with null:
/// absent equals present-null ONLY when null IS the schema
/// default; an explicit null on a nullable field with a non-null
/// default is a real change, and security-critical fields (no
/// default) never equate absent with anything. Unknown keys
/// (not in the schema) compare exactly.
pub fn field_semantically_equal(
    key: &str,
    a: Option<&Value>,
    b: Option<&Value>,
    schema: &[FieldSchema],
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => json_value_eq(a, b),
        (Some(present), None) | (None, Some(present)) => schema
            .iter()
            .find(|field| field.param_name == key)
            .is_some_and(|field| is_schema_default(field, present)),
    }
}

/// Whole-model semantic equality (see `field_semantically_equal`).
/// Used for dirty checks only; payloads are never rewritten, so
/// an explicit default already in the model is still posted
/// as-is when something else changes.
pub fn models_semantically_equal(a: &Value, b: &Value, schema: &[FieldSchema]) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else {
        return a == b;
    };
    a.keys()
        .chain(b.keys())
        .all(|key| field_semantically_equal(key, a.get(key), b.get(key), schema))
}

/// Three-way merge for a save-time conflict: keys only the local
/// model changed apply onto the current server copy, keys only the
/// server changed are kept, keys both sides changed differently are
/// reported as conflicts. Deletions count as changes.
pub fn merge_config_changes(
    base: &Value,
    local: &Value,
    server: &Value,
    schema: &[FieldSchema],
) -> (Value, Vec<String>) {
    let empty = Map::new();
    let base = base.as_object().unwrap_or(&empty);
    let local = local.as_object().unwrap_or(&empty);
    let server = server.as_object().unwrap_or(&empty);
    let mut merged = server.clone();
    let mut conflicts = Vec::new();
    let keys: HashSet<&String> = base
        .keys()
        .chain(local.keys())
        .chain(server.keys())
        .collect();
    for key in keys {
        let in_base = base.get(key);
        let in_local = local.get(key);
        let in_server = server.get(key);
        // Semantic: materialising a schema default the base
        // omitted is not a local change, so it can neither
        // conflict with nor overwrite a real server change.
        let local_changed = !field_semantically_equal(key, in_local, in_base, schema);
        let server_changed = in_server != in_base;
        if !local_changed {
            continue;
        }
        if !server_changed {
            match in_local {
                Some(value) => {
                    merged.insert(key.clone(), value.clone());
                }
                None => {
                    merged.remove(key);
                }
            }
            continue;
        }
        if !field_semantically_equal(key, in_local, in_server, schema) {
            conflicts.push(key.clone());
        }
    }
    conflicts.sort();
    (Value::Object(merged), conflicts)
}

/// Download a config as `<name>.json`, restoring uint64 twins to
/// exact numeric form. Masked secrets download as the mask, exactly
/// like the previous panel (the real values never reach the browser).
pub fn download_config(model: &Value, name: &str) {
    let mut copy = model.clone();
    if let Some(object) = copy.as_object_mut() {
        let twins: Vec<(String, String)> = object
            .iter()
            .filter_map(|(key, value)| {
                let base = key.strip_prefix("s_")?;
                let text = value.as_str()?;
                text.parse::<u64>().ok()?;
                Some((key.clone(), base.to_string()))
            })
            .collect();
        for (twin, base) in twins {
            if let Some(Value::String(text)) = object.remove(&twin) {
                if let Ok(number) = text.parse::<u64>() {
                    object.insert(base, json!(number));
                }
            }
        }
    }
    let text = serde_json::to_string_pretty(&copy).unwrap_or_default();
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(&text));
    let Ok(blob) = web_sys::Blob::new_with_str_sequence(&parts) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Ok(element) = document.create_element("a") else {
        return;
    };
    let Ok(anchor) = element.dyn_into::<web_sys::HtmlAnchorElement>() else {
        return;
    };
    anchor.set_href(&url);
    anchor.set_download(&format!("{name}.json"));
    if let Some(body) = document.body() {
        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);
    }
    set_timeout(
        move || {
            let _ = web_sys::Url::revoke_object_url(&url);
        },
        std::time::Duration::from_millis(1000),
    );
}

// ---------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------

fn is_valid_value_exempt(value: &Value, field: &FieldSchema) -> bool {
    field.valid_values.iter().any(|allowed| {
        allowed == value
            || match (allowed, value) {
                (Value::Number(a), Value::String(b)) => a.to_string() == *b,
                (Value::String(a), Value::Number(b)) => *a == b.to_string(),
                _ => false,
            }
    })
}

fn validate_value(value: &Value, field: &FieldSchema, errors: &mut Vec<String>) {
    if value.is_null() {
        let optional = field.nullable
            || matches!(field.kind, FieldKind::Text | FieldKind::Unknown)
            || field.default == Some(Value::Null);
        if !optional {
            errors.push("must not be empty".to_string());
        }
        return;
    }
    match &field.kind {
        FieldKind::Boolean => {
            if !value.is_boolean() {
                errors.push("must be on or off".to_string());
            }
        }
        FieldKind::Text => {
            if !value.is_string() {
                errors.push("must be text".to_string());
            }
        }
        FieldKind::UInt64 => {
            let text = match value {
                Value::String(text) => text.trim().to_string(),
                Value::Number(number) => number.to_string(),
                _ => {
                    errors.push("is not a number".to_string());
                    return;
                }
            };
            if text.is_empty() || !text.chars().all(|c| c.is_ascii_digit()) {
                errors.push("is not a number".to_string());
                return;
            }
            let Ok(number) = text.parse::<u128>() else {
                errors.push("is too large".to_string());
                return;
            };
            if number > u64::MAX as u128 {
                errors.push(format!("is greater than allowed ({})", u64::MAX));
                return;
            }
            if is_valid_value_exempt(value, field) {
                return;
            }
            if let Some(minimum) = field
                .minimum
                .as_deref()
                .and_then(|m| m.parse::<u128>().ok())
            {
                if number < minimum {
                    errors.push(format!("is lesser than allowed ({minimum})"));
                }
            }
            if let Some(maximum) = field
                .maximum
                .as_deref()
                .and_then(|m| m.parse::<u128>().ok())
            {
                if number > maximum {
                    errors.push(format!("is greater than allowed ({maximum})"));
                }
            }
        }
        FieldKind::Number { max } => {
            let number = match value {
                Value::Number(number) => number.as_i64(),
                Value::String(text) => text.trim().parse::<i64>().ok(),
                _ => None,
            };
            let Some(number) = number else {
                errors.push("is not a number".to_string());
                return;
            };
            let minimum = field
                .minimum
                .as_deref()
                .and_then(|m| m.parse::<i64>().ok())
                .unwrap_or(0)
                .max(0);
            let maximum = field
                .maximum
                .as_deref()
                .and_then(|m| m.parse::<i64>().ok())
                .unwrap_or(*max as i64)
                .min(*max as i64);
            if number < minimum {
                errors.push(format!("is lesser than allowed ({minimum})"));
            }
            if number > maximum {
                errors.push(format!("is greater than allowed ({maximum})"));
            }
        }
        FieldKind::Enum { values } => {
            if !values.iter().any(|(_, allowed)| allowed == value) {
                errors.push("is not one of the allowed values".to_string());
            }
        }
        FieldKind::Flag { .. } => match value.as_i64() {
            Some(number) if number >= 0 => {}
            _ => errors.push("is not a valid selection".to_string()),
        },
        FieldKind::List { element } | FieldKind::HashSet { element } => {
            let Some(items) = value.as_array() else {
                errors.push("must be a list".to_string());
                return;
            };
            if let Some(max_items) = field.max_items {
                if items.len() > max_items {
                    errors.push(format!("has more than {max_items} items"));
                }
            }
            for item in items {
                validate_value(item, element, errors);
            }
        }
        FieldKind::Dictionary { key, value: entry } => {
            let Some(object) = value.as_object() else {
                errors.push("must be a set of entries".to_string());
                return;
            };
            for (entry_key, entry_value) in object {
                validate_value(&Value::String(entry_key.clone()), key, errors);
                validate_value(entry_value, entry, errors);
            }
        }
        FieldKind::Unknown => {}
    }
}

/// Validate a whole model against the schema. Returns
/// `"<Field>: <problem>"` strings; empty means saveable. Untouched
/// security-critical fields (absent, no default) never block a save.
///
/// Note: `x-valid-values` is treated as exemptions from the range
/// (its ASF meaning: `0` is a valid SteamOwnerID), not as a
/// whitelist. The previous validator treats it as a whitelist, which
/// would flag every real SteamOwnerID and the default
/// LootableTypes; that behaviour is deliberately not mirrored.
#[allow(dead_code)] // kept for whole-model validation consumers
pub fn validate_model(model: &Value, schema: &[FieldSchema]) -> Vec<String> {
    let mut errors = Vec::new();
    for field in schema {
        let value = model
            .get(&field.param_name)
            .cloned()
            .or_else(|| field.default.clone());
        let Some(value) = value else {
            continue;
        };
        let mut field_errors = Vec::new();
        validate_value(&value, field, &mut field_errors);
        field_errors.sort();
        field_errors.dedup();
        for error in field_errors {
            errors.push(format!("{}: {}", field.display_label(), error));
        }
    }
    errors
}

/// Validate only fields that changed (semantically) versus the
/// loaded snapshot. A legacy value already stored in the file
/// that the current schema rejects (unknown enum member, out of
/// range, ...) must not block saving unrelated edits forever:
/// unchanged, it passes through untouched; the moment the user
/// edits that field, the new value is validated normally.
pub fn validate_changed(model: &Value, snapshot: &Value, schema: &[FieldSchema]) -> Vec<String> {
    let mut errors = Vec::new();
    for field in schema {
        let current = model.get(&field.param_name);
        let loaded = snapshot.get(&field.param_name);
        if field_semantically_equal(&field.param_name, current, loaded, schema) {
            continue;
        }
        let Some(value) = current.cloned().or_else(|| field.default.clone()) else {
            continue;
        };
        let mut field_errors = Vec::new();
        validate_value(&value, field, &mut field_errors);
        field_errors.sort();
        field_errors.dedup();
        for error in field_errors {
            errors.push(format!("{}: {}", field.display_label(), error));
        }
    }
    errors
}

// ---------------------------------------------------------------------
// Shared controls
// ---------------------------------------------------------------------

/// Slider toggle with a ✔/✖ knob.
#[component]
pub fn Toggle(
    checked: Signal<bool>,
    on_toggle: Callback<bool>,
    #[prop(optional, into)] label: String,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] describedby: String,
) -> impl IntoView {
    view! {
        <button
            type="button"
            role="switch"
            id=id
            aria-describedby=if describedby.is_empty() {
                None
            } else {
                Some(describedby)
            }
            aria-label=label
            aria-checked=move || if checked.get() { "true" } else { "false" }
            class=move || if checked.get() { "toggle toggle--on" } else { "toggle" }
            on:click=move |_| on_toggle.run(!checked.get_untracked())
        >
            <span class="toggle__knob">{move || if checked.get() { "✔" } else { "✖" }}</span>
        </button>
    }
}

/// Custom pill dropdown (menu pattern): chevron rotates open,
/// the selected item is bold with a ✔ and `aria-checked`.
/// Keyboard: Arrow keys open/roam, Home/End jump, Escape closes
/// and refocuses the button, Tab/focus-out closes. Selecting
/// refocuses the button so focus never drops to <body> when the
/// menu unmounts.
#[component]
pub fn EnumDropdown(
    options: Signal<Vec<(String, Value)>>,
    value: Signal<Value>,
    on_select: Callback<Value>,
    placeholder: Signal<String>,
    disabled: Signal<bool>,
    #[prop(optional, into)] label: String,
    #[prop(optional, into)] id: String,
    #[prop(optional, into)] describedby: String,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let root_ref = NodeRef::<leptos::html::Div>::new();
    let button_ref = NodeRef::<leptos::html::Button>::new();
    let selected_name = move || {
        let current = value.get();
        options
            .get()
            .into_iter()
            .find(|(_, option)| *option == current)
            .map(|(name, _)| name)
            .unwrap_or_else(|| placeholder.get())
    };
    let close_and_refocus = move || {
        open.set(false);
        if let Some(button) = button_ref.get() {
            let _ = button.focus();
        }
    };
    view! {
        <div
            class=move || if open.get() { "dropdown dropdown--open" } else { "dropdown" }
            node_ref=root_ref
            on:focusout=move |ev: web_sys::FocusEvent| {
                let inside = match (root_ref.get(), ev.related_target()) {
                    (Some(root), Some(target)) => target
                        .dyn_into::<web_sys::Element>()
                        .map(|element| {
                            let root: &web_sys::Element = root.as_ref();
                            root.contains(Some(&element))
                        })
                        .unwrap_or(false),
                    _ => false,
                };
                if !inside {
                    open.set(false);
                }
            }
            on:keydown=move |ev: web_sys::KeyboardEvent| {
                match ev.key().as_str() {
                    "Escape" if open.get_untracked() => {
                        ev.prevent_default();
                        ev.stop_propagation();
                        close_and_refocus();
                    }
                    "Tab" if open.get_untracked() => {
                        open.set(false);
                    }
                    "ArrowDown" | "ArrowUp" | "Home" | "End" => {
                        if disabled.get_untracked() {
                            return;
                        }
                        if let Some(root) = root_ref.get() {
                            let root: &web_sys::Element = root.as_ref();
                            if !open.get_untracked() {
                                ev.prevent_default();
                                open.set(true);
                                crate::ui::focus_first_later(
                                    root.clone(),
                                    ".dropdown__item[aria-checked=\"true\"], .dropdown__item",
                                );
                            } else {
                                crate::ui::roving_keydown(&ev, root, ".dropdown__item");
                            }
                        }
                    }
                    _ => {}
                }
            }
        >
            <button
                type="button"
                class="dropdown__button"
                node_ref=button_ref
                id=id
                aria-describedby=if describedby.is_empty() {
                    None
                } else {
                    Some(describedby)
                }
                aria-label=if label.is_empty() {
                    None
                } else {
                    Some(label.clone())
                }
                aria-haspopup="menu"
                aria-expanded=move || if open.get() { "true" } else { "false" }
                disabled=move || disabled.get()
                on:click=move |_| {
                    if !disabled.get_untracked() {
                        open.update(|o| *o = !*o);
                    }
                }
            >
                <span>{selected_name}</span>
                {icon("angle-down")}
            </button>
            {move || open.get().then(|| view! {
                <div
                    style="position:fixed;inset:0;z-index:59" aria-hidden="true"
                    on:click=move |_| open.set(false)
                ></div>
                <div class="dropdown__menu" role="menu" aria-label=label.clone()>
                    {options.get().into_iter().map(|(name, option)| {
                        let option_click = option.clone();
                        let option_class = option.clone();
                        let option_check = option.clone();
                        view! {
                            <button
                                type="button"
                                role="menuitemradio"
                                aria-checked=move || if value.get() == option_check { "true" } else { "false" }
                                class=move || if value.get() == option_class {
                                    "dropdown__item dropdown__item--selected"
                                } else {
                                    "dropdown__item"
                                }
                                on:click=move |_| {
                                    on_select.run(option_click.clone());
                                    close_and_refocus();
                                }
                            >
                                <span>{name}</span>
                                {move || (value.get() == option).then(|| view! { <span aria-hidden="true">"✔"</span> })}
                            </button>
                        }
                    }).collect_view()}
                    {move || options.get().is_empty().then(|| view! {
                        <p class="empty-note" style="padding:.6em 1em;text-align:left">
                            {move || placeholder.get()}
                        </p>
                    })}
                </div>
            })}
        </div>
    }
}

// ---------------------------------------------------------------------
// Field controls
// ---------------------------------------------------------------------

fn effective_value(model: RwSignal<Value>, field: &FieldSchema) -> Value {
    model.with(|model| {
        model
            .get(&field.param_name)
            .cloned()
            .or_else(|| field.default.clone())
            .unwrap_or(Value::Null)
    })
}

fn set_model_value(
    model: RwSignal<Value>,
    field: &FieldSchema,
    value: Value,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) {
    let param_name = field.param_name.clone();
    let remove = delete_defaults && field.default.as_ref() == Some(&value);
    model.update(|model| {
        if !model.is_object() {
            *model = Value::Object(Map::new());
        }
        if let Some(object) = model.as_object_mut() {
            if remove {
                object.remove(&param_name);
            } else {
                object.insert(param_name.clone(), value);
            }
        }
    });
    if let Some(on_change) = on_change {
        on_change.run(param_name);
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn default_placeholder(field: &FieldSchema) -> String {
    if let Some(placeholder) = &field.placeholder {
        return placeholder.clone();
    }
    field.default.as_ref().map(value_text).unwrap_or_default()
}

fn array_items(model: RwSignal<Value>, field: &FieldSchema) -> Vec<Value> {
    effective_value(model, field)
        .as_array()
        .cloned()
        .unwrap_or_default()
}

thread_local! {
    /// Local control buffers (secret typed/cleared, tag entry)
    /// surviving an editor remount — e.g. toggling
    /// displayCategories regroups the cards and remounts every
    /// FieldControl, which used to lose a typed secret's buffer
    /// (model held it, input showed "<keep unchanged>") and the
    /// explicit-clear state. Entries are keyed by bot + control
    /// and only restored when they still match the model, so a
    /// buffer can never leak into another bot's editor.
    static BUFFER_CACHE: RefCell<HashMap<String, String>> =
        RefCell::new(HashMap::new());
}

fn buffer_get(key: &str) -> Option<String> {
    BUFFER_CACHE.with(|cache| cache.borrow().get(key).cloned())
}

/// Drop every cached control buffer (typed secrets included).
/// Called on logout: the cache is thread-local and would
/// otherwise survive into the next login on this tab.
pub fn clear_secret_buffers() {
    BUFFER_CACHE.with(|cache| cache.borrow_mut().clear());
}

fn buffer_set(key: &str, value: &str) {
    BUFFER_CACHE.with(|cache| {
        if value.is_empty() {
            cache.borrow_mut().remove(key);
        } else {
            cache
                .borrow_mut()
                .insert(key.to_string(), value.to_string());
        }
    });
}

/// Registry of un-added list/dictionary entry text, so typing an
/// entry without pressing Add still counts as unsaved changes
/// (the text lives only in the control, not the model). A page
/// creates one registry, passes it to `ConfigEditor`, and folds
/// `any()` into its dirty check. Editors mounted without a
/// registry (the default) register nowhere: a no-op, so other
/// consumers of the editor are unaffected.
#[derive(Clone, Copy)]
pub struct PendingEntries {
    entries: RwSignal<HashMap<String, bool>>,
}

impl PendingEntries {
    pub fn new() -> PendingEntries {
        PendingEntries {
            entries: RwSignal::new(HashMap::new()),
        }
    }

    /// Tracked read for dirty memos.
    pub fn any(&self) -> bool {
        self.entries
            .with(|entries| entries.values().any(|pending| *pending))
    }

    fn set(&self, id: &str, pending: bool) {
        let current = self
            .entries
            .with_untracked(|entries| entries.get(id).copied().unwrap_or(false));
        if current == pending {
            return;
        }
        self.entries.update(|entries| {
            if pending {
                entries.insert(id.to_string(), true);
            } else {
                entries.remove(id);
            }
        });
    }
}

impl Default for PendingEntries {
    fn default() -> Self {
        Self::new()
    }
}

/// Whitespace-only entry text is not a pending change.
fn pending_text_dirty(texts: &[&str]) -> bool {
    texts.iter().any(|text| !text.trim().is_empty())
}

/// One control's slot in the pending registry (absent registry =
/// no-op). Deregisters on cleanup so a remounted/unmounted
/// control never leaves phantom dirt behind.
#[derive(Clone, Copy)]
struct PendingHandle {
    registry: Option<PendingEntries>,
    id: StoredValue<String>,
}

impl PendingHandle {
    fn update_texts(&self, texts: &[&str]) {
        if let Some(registry) = self.registry {
            registry.set(&self.id.get_value(), pending_text_dirty(texts));
        }
    }

    fn clear(&self) {
        if let Some(registry) = self.registry {
            registry.set(&self.id.get_value(), false);
        }
    }
}

fn pending_handle(control_id: &str) -> PendingHandle {
    let handle = PendingHandle {
        registry: use_context::<PendingEntries>(),
        id: StoredValue::new(control_id.to_string()),
    };
    on_cleanup(move || handle.clear());
    handle
}

#[component]
fn FieldControl(
    model: RwSignal<Value>,
    snapshot: Option<RwSignal<Value>>,
    schema: FieldSchema,
    id_prefix: String,
    bot_name: Option<String>,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> impl IntoView {
    let field = StoredValue::new(schema);
    let control_id = format!("{}-{}", id_prefix, field.get_value().param_name);
    let label = field.get_value().display_label();
    let help = field.get_value().help.clone();
    let help_id = format!("{control_id}-help");
    let error_id = format!("{control_id}-error");
    let describedby = if help.is_some() {
        format!("{help_id} {error_id}")
    } else {
        error_id.clone()
    };
    // Narrow memo: the whole model changes on every keystroke in
    // ANY field; subscribing every control to it re-rendered the
    // entire editor per keystroke. This memo only notifies when
    // THIS field's effective value changes.
    let field_value = Memo::new(move |_| effective_value(model, &field.get_value()));

    let set_value = move |value: Value| {
        set_model_value(model, &field.get_value(), value, delete_defaults, on_change);
    };

    let control = match field.get_value().kind.clone() {
        FieldKind::Boolean => {
            let checked = Signal::derive(move || field_value.get().as_bool().unwrap_or(false));
            view! {
                <Toggle
                    checked=checked
                    id=control_id.clone()
                    describedby=describedby.clone()
                    label=label.clone()
                    on_toggle=Callback::new(move |value: bool| set_value(json!(value)))
                />
            }
            .into_any()
        }
        FieldKind::Enum { values } => {
            let options = Signal::derive(move || values.clone());
            let value = Signal::derive(move || field_value.get());
            view! {
                <EnumDropdown
                    options=options
                    value=value
                    id=control_id.clone()
                    describedby=describedby.clone()
                    label=label.clone()
                    placeholder=Signal::derive(|| "Select option".to_string())
                    disabled=Signal::derive(|| false)
                    on_select=Callback::new(move |value: Value| set_value(value))
                />
            }
            .into_any()
        }
        FieldKind::Flag { values } => {
            let current = move || field_value.get().as_i64().unwrap_or(0);
            view! {
                <div id=control_id.clone() class="chips" role="group" aria-label=label.clone()
                    aria-describedby=describedby.clone()>
                    {values.into_iter().map(|(name, flag)| {
                        let selected = move || {
                            let current = current();
                            if flag == 0 { current == 0 } else { current & flag == flag }
                        };
                        view! {
                            <button
                                type="button"
                                class="chip"
                                aria-pressed=move || if selected() { "true" } else { "false" }
                                style=move || if selected() {
                                    "background:var(--accent);color:#1c0d02;border:0;cursor:pointer;font:inherit"
                                } else {
                                    "border:0;cursor:pointer;font:inherit"
                                }
                                on:click=move |_| {
                                    let current = current();
                                    let next = if flag == 0 {
                                        0
                                    } else if current & flag == flag {
                                        current & !flag
                                    } else {
                                        current | flag
                                    };
                                    set_value(json!(next));
                                }
                            >
                                {name}
                            </button>
                        }
                    }).collect_view()}
                </div>
            }
            .into_any()
        }
        FieldKind::Text if field.get_value().is_secret() => {
            // Stored secrets arrive masked; render empty and keep the
            // loaded value in the model until a new one is typed.
            // Emptying the field restores the loaded value instead of
            // clearing the secret.
            let model_value =
                model.with_untracked(|m| m.get(&field.get_value().param_name).cloned());
            // Restore the typed/cleared buffer across an editor
            // remount (displayCategories regroup) when it still
            // matches the model; otherwise it is stale/another
            // bot's and is dropped.
            let buffer_key = format!("{}:{}", bot_name.clone().unwrap_or_default(), control_id);
            let restored = buffer_get(&buffer_key).and_then(|raw| {
                let parsed: Value = serde_json::from_str(&raw).ok()?;
                let typed = parsed.get("typed")?.as_str()?.to_string();
                let cleared = parsed.get("cleared")?.as_bool()?;
                let initial = parsed.get("initial").cloned().unwrap_or(Value::Null);
                let model_text = model_value
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if (!typed.is_empty() && model_text == typed) || (cleared && model_text.is_empty())
                {
                    Some((typed, cleared, initial))
                } else {
                    None
                }
            });
            if restored.is_none() {
                buffer_set(&buffer_key, "");
            }
            let (restored_typed, restored_cleared, restored_initial) = restored.unwrap_or_default();
            // Reactive, not frozen at mount: after a save the
            // snapshot catches up with the model and the effect
            // below rebases this state onto the committed value,
            // so "Clear stored value"/"Keep stored value" never
            // resurrect a secret that was just cleared/replaced.
            let initial = RwSignal::new(if restored_initial.is_null() {
                model_value.clone()
            } else {
                Some(restored_initial)
            });
            let has_stored = Signal::derive(move || {
                initial
                    .get()
                    .as_ref()
                    .and_then(Value::as_str)
                    .map(|text| !text.is_empty())
                    .unwrap_or(false)
            });
            let typed = RwSignal::new(restored_typed);
            let visible = RwSignal::new(false);
            // Explicit clear: emptying the input alone restores
            // the stored mask (keep), so clearing needs its own
            // deliberate action posting "".
            let cleared = RwSignal::new(restored_cleared);
            let buffer_key_store = buffer_key.clone();
            let store_buffer = move |typed_text: &str, cleared_now: bool| {
                if typed_text.is_empty() && !cleared_now {
                    buffer_set(&buffer_key_store, "");
                } else {
                    buffer_set(
                        &buffer_key_store,
                        &json!({
                            "typed": typed_text,
                            "cleared": cleared_now,
                            "initial": initial.get_untracked(),
                        })
                        .to_string(),
                    );
                }
            };
            let fallback_placeholder = default_placeholder(&field.get_value());
            // Rebase onto the committed (snapshot) value once
            // this field is clean versus the snapshot. While a
            // save is in flight the snapshot still holds the old
            // value, so a typed/cleared edit (model != snapshot)
            // is never clobbered; an edit made during the save
            // likewise keeps model != snapshot afterwards and
            // survives. Only a truly clean field rebases.
            if let Some(snapshot) = snapshot {
                let param_name = field.get_value().param_name.clone();
                let committed_param = param_name.clone();
                let buffer_key_rebase = buffer_key.clone();
                let clean = Memo::new(move |_| {
                    let current = model.with(|model| model.get(&param_name).cloned());
                    let loaded = snapshot.with(|snapshot| snapshot.get(&param_name).cloned());
                    (current == loaded).then_some(current)
                });
                Effect::new(move |_| {
                    let Some(committed) = clean.get() else {
                        return;
                    };
                    if initial.get_untracked() != committed
                        || !typed.get_untracked().is_empty()
                        || cleared.get_untracked()
                    {
                        initial.set(committed);
                        typed.set(String::new());
                        cleared.set(false);
                        visible.set(false);
                        buffer_set(&buffer_key_rebase, "");
                    }
                });
                // A save landing while a further edit is in
                // progress (model != snapshot, so the clean
                // rebase above must not clobber typed/cleared)
                // still moves the restore target: emptying the
                // input or "Keep stored value" must restore the
                // newly committed value, not the pre-save one.
                // Only a snapshot *change* counts, so a restored
                // buffer at mount keeps its original initial.
                let committed = Memo::new(move |_| {
                    snapshot.with(|snapshot| snapshot.get(&committed_param).cloned())
                });
                let previous_committed = StoredValue::new(None::<Option<Value>>);
                let store_buffer_commit = store_buffer.clone();
                Effect::new(move |_| {
                    let committed = committed.get();
                    let previous = previous_committed.get_value();
                    if previous.as_ref() == Some(&committed) {
                        return;
                    }
                    previous_committed.set_value(Some(committed.clone()));
                    if previous.is_none() {
                        return;
                    }
                    if initial.get_untracked() != committed {
                        initial.set(committed);
                        if !typed.get_untracked().is_empty() || cleared.get_untracked() {
                            store_buffer_commit(&typed.get_untracked(), cleared.get_untracked());
                        }
                    }
                });
            }
            view! {
                <div>
                <div class="input-wrap">
                    <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                        id=control_id.clone()
                        class="input"
                        aria-describedby=describedby.clone()
                        type=move || if visible.get() { "text" } else { "password" }
                       
                        placeholder=move || if cleared.get() {
                            "<will be cleared on save>".to_string()
                        } else if has_stored.get() {
                            "<keep unchanged>".to_string()
                        } else {
                            fallback_placeholder.clone()
                        }
                        prop:value=move || typed.get()
                        on:input={
                            let store_buffer = store_buffer.clone();
                            move |ev| {
                            let text = event_target_value(&ev);
                            typed.set(text.clone());
                            cleared.set(false);
                            store_buffer(&text, false);
                            if text.is_empty() {
                                match initial.get_untracked() {
                                    Some(value) => set_value(value),
                                    None => {
                                        let param_name = field.get_value().param_name.clone();
                                        model.update(|model| {
                                            if let Some(object) = model.as_object_mut() {
                                                object.remove(&param_name);
                                            }
                                        });
                                    }
                                }
                            } else {
                                set_value(Value::String(text));
                            }
                            }
                        }
                    />
                    <button
                        type="button"
                        class="input-eye"
                        aria-label=move || if visible.get() { "Hide value" } else { "Show value" }
                        on:click=move |_| visible.update(|v| *v = !*v)
                    >
                        {move || if visible.get() { icon("eye-off") } else { icon("eye") }}
                    </button>
                </div>
                {move || has_stored.get().then(|| {
                    let store_buffer = store_buffer.clone();
                    view! {
                    <div style="margin-top:.45em">
                        {move || if cleared.get() {
                            view! {
                                <span class="field__help">
                                    "The stored value will be cleared when you save. "
                                </span>
                                <button type="button" class="button button--ghost button--small"
                                    on:click={
                                        let store_buffer = store_buffer.clone();
                                        move |_| {
                                        cleared.set(false);
                                        store_buffer("", false);
                                        match initial.get_untracked() {
                                            Some(value) => set_value(value),
                                            None => set_value(Value::Null),
                                        }
                                        }
                                    }>
                                    "Keep stored value"
                                </button>
                            }.into_any()
                        } else {
                            view! {
                                <button type="button" class="button button--ghost button--small"
                                    on:click={
                                        let store_buffer = store_buffer.clone();
                                        move |_| {
                                            cleared.set(true);
                                            typed.set(String::new());
                                            store_buffer("", true);
                                            set_value(Value::String(String::new()));
                                        }
                                    }>
                                    "Clear stored value"
                                </button>
                            }.into_any()
                        }}
                    </div>
                    }
                })}
                </div>
            }
            .into_any()
        }
        FieldKind::Text => {
            let placeholder = default_placeholder(&field.get_value());
            let nullable = field.get_value().nullable;
            view! {
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                    id=control_id.clone()
                    class="input"
                    aria-describedby=describedby.clone()
                    type="text"
                    placeholder=placeholder
                    prop:value=move || value_text(&field_value.get())
                    on:input=move |ev| {
                        let text = event_target_value(&ev);
                        if text.is_empty() && nullable {
                            set_value(Value::Null);
                        } else {
                            set_value(Value::String(text));
                        }
                    }
                />
            }
            .into_any()
        }
        FieldKind::UInt64 => {
            let buffer = RwSignal::new(value_text(&effective_value(model, &field.get_value())));
            let placeholder = default_placeholder(&field.get_value());
            view! {
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                    id=control_id.clone()
                    class="input"
                    aria-describedby=describedby.clone()
                    type="text"
                    inputmode="numeric"
                    placeholder=placeholder
                    prop:value=move || buffer.get()
                    on:input=move |ev| {
                        let text: String = event_target_value(&ev)
                            .chars()
                            .filter(|c| c.is_ascii_digit())
                            .collect();
                        buffer.set(text.clone());
                        set_value(Value::String(text));
                    }
                />
            }
            .into_any()
        }
        FieldKind::Number { max } => {
            let buffer = RwSignal::new(value_text(&effective_value(model, &field.get_value())));
            let placeholder = default_placeholder(&field.get_value());
            let minimum = field
                .get_value()
                .minimum
                .clone()
                .unwrap_or_else(|| "0".to_string());
            let maximum = field
                .get_value()
                .maximum
                .clone()
                .unwrap_or_else(|| max.to_string());
            let nullable = field.get_value().nullable;
            view! {
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                    id=control_id.clone()
                    class="input"
                    aria-describedby=describedby.clone()
                    type="number"
                    inputmode="numeric"
                    min=minimum
                    max=maximum
                    step="1"
                    placeholder=placeholder
                    prop:value=move || buffer.get()
                    on:input=move |ev| {
                        let text = event_target_value(&ev);
                        buffer.set(text.clone());
                        if text.trim().is_empty() {
                            if nullable {
                                set_value(Value::Null);
                            } else {
                                // Kept as an invalid marker so
                                // validation blocks the save visibly
                                // instead of silently restoring a
                                // default.
                                set_value(Value::String(String::new()));
                            }
                        } else if let Ok(number) = text.trim().parse::<i64>() {
                            set_value(json!(number));
                        } else {
                            set_value(Value::String(text));
                        }
                    }
                />
            }
            .into_any()
        }
        FieldKind::List { element } | FieldKind::HashSet { element } => {
            let is_set = matches!(field.get_value().kind, FieldKind::HashSet { .. });
            if field.get_value().param == "GamesPlayedWhileIdle" {
                if let Some(bot) = bot_name.clone() {
                    // Label/help render in the outer field wrapper.
                    return_games_picker(
                        model,
                        field.get_value(),
                        bot,
                        control_id.clone(),
                        describedby.clone(),
                        delete_defaults,
                        on_change,
                    )
                } else {
                    scalar_list_control(
                        model,
                        field,
                        element,
                        is_set,
                        control_id.clone(),
                        label.clone(),
                        delete_defaults,
                        on_change,
                    )
                }
            } else if matches!(element.kind, FieldKind::Enum { .. }) {
                enum_list_control(
                    model,
                    field,
                    element,
                    is_set,
                    label.clone(),
                    delete_defaults,
                    on_change,
                )
            } else if matches!(
                element.kind,
                FieldKind::Number { .. } | FieldKind::Text | FieldKind::UInt64
            ) {
                scalar_list_control(
                    model,
                    field,
                    element,
                    is_set,
                    control_id.clone(),
                    label.clone(),
                    delete_defaults,
                    on_change,
                )
            } else {
                view! {
                    <span class="field__help">"Unknown field type"</span>
                }
                .into_any()
            }
        }
        FieldKind::Dictionary { .. } => dictionary_control(
            model,
            field,
            control_id.clone(),
            label.clone(),
            delete_defaults,
            on_change,
        ),
        FieldKind::Unknown => view! {
            <span class="field__help">
                "Unknown field type"
                {move || {
                    let value = effective_value(model, &field.get_value());
                    if value.is_null() {
                        String::new()
                    } else {
                        format!(": {}", value_text(&value))
                    }
                }}
            </span>
        }
        .into_any(),
    };

    // An invalid value that is unchanged versus the loaded
    // snapshot is legacy data: shown, but non-blocking (saving
    // validates changed fields only). Editing it makes it a
    // normal blocking error until it is valid or reverted.
    let legacy_field = field.get_value();
    let legacy_unchanged = Memo::new(move |_| match snapshot {
        Some(snapshot) => model.with(|model| {
            snapshot.with(|snapshot| {
                field_semantically_equal(
                    &legacy_field.param_name,
                    model.get(&legacy_field.param_name),
                    snapshot.get(&legacy_field.param_name),
                    std::slice::from_ref(&legacy_field),
                )
            })
        }),
        None => false,
    });
    let errors = Memo::new(move |_| {
        let value = field_value.get();
        if value.is_null() && field.get_value().default.is_none() {
            return (Vec::new(), true);
        }
        // A masked secret is not the real value; never flag its shape.
        if field.get_value().is_secret() {
            return (Vec::new(), true);
        }
        let mut errors = Vec::new();
        validate_value(&value, &field.get_value(), &mut errors);
        errors.sort();
        errors.dedup();
        (errors, !legacy_unchanged.get())
    });

    view! {
        <div class="field">
            <label class="field__label" for=control_id>{label}</label>
            {help.map(|help| view! { <p class="field__help" id=help_id>{help}</p> })}
            {control}
            <div id=error_id>
                {move || {
                    let (errors, blocking) = errors.get();
                    errors.into_iter().map(|error| {
                        if blocking {
                            view! {
                                <p class="field__error" role="alert">
                                    {format!("Value {error}!")}
                                </p>
                            }.into_any()
                        } else {
                            view! {
                                <p class="field__help">
                                    {format!(
                                        "Stored value {error}. It is unchanged, so it will not block saving; edit it to fix it."
                                    )}
                                </p>
                            }.into_any()
                        }
                    }).collect_view()
                }}
            </div>
        </div>
    }
}

// The list/dictionary arms live in helpers so FieldControl's match
// stays one expression per kind (and the games picker needs no
// early return past the label/help wrapper).

#[allow(clippy::too_many_arguments)]
fn return_games_picker(
    model: RwSignal<Value>,
    schema: FieldSchema,
    bot_name: String,
    control_id: String,
    describedby: String,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> AnyView {
    view! {
        <GamesPicker
            model=model
            schema=schema
            bot_name=bot_name
            control_id=control_id
            describedby=describedby
            delete_defaults=delete_defaults
            on_change=on_change
        />
    }
    .into_any()
}

#[allow(clippy::too_many_arguments)]
fn enum_list_control(
    model: RwSignal<Value>,
    field: StoredValue<FieldSchema>,
    element: Box<FieldSchema>,
    is_set: bool,
    label: String,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> AnyView {
    let FieldKind::Enum { values } = element.kind.clone() else {
        return view! { <span class="field__help">"Unknown field type"</span> }.into_any();
    };
    let set_value = move |value: Value| {
        set_model_value(model, &field.get_value(), value, delete_defaults, on_change);
    };
    let values_stored = StoredValue::new(values);
    let options = Signal::derive(move || {
        let selected = array_items(model, &field.get_value());
        values_stored
            .get_value()
            .into_iter()
            .filter(|(_, value)| !selected.contains(value))
            .collect::<Vec<_>>()
    });
    let placeholder = Signal::derive(move || {
        if options.get().is_empty() {
            "All values selected".to_string()
        } else {
            "Select option".to_string()
        }
    });
    let disabled = Signal::derive(move || options.get().is_empty());
    view! {
        <EnumDropdown
            options=options
            value=Signal::derive(|| Value::Null)
            label=label
            placeholder=placeholder
            disabled=disabled
            on_select=Callback::new(move |value: Value| {
                let mut items = array_items(model, &field.get_value());
                if !items.contains(&value) {
                    items.push(value);
                    if is_set {
                        items.sort_by_key(|item| item.as_i64().unwrap_or(0));
                    }
                    set_value(Value::Array(items));
                }
            })
        />
        <div class="chips" style="margin-top:.6em">
            {move || array_items(model, &field.get_value()).into_iter().enumerate().map(|(index, item)| {
                let name = values_stored.get_value().into_iter()
                    .find(|(_, value)| *value == item)
                    .map(|(name, _)| name)
                    .unwrap_or_else(|| value_text(&item));
                let remove_label = format!("Remove {name}");
                view! {
                    <span class="chip">
                        {name}
                        <button
                            type="button"
                            aria-label=remove_label
                            on:click=move |_| {
                                let mut items = array_items(model, &field.get_value());
                                if index < items.len() {
                                    items.remove(index);
                                    set_value(Value::Array(items));
                                }
                            }
                        >
                            "✕"
                        </button>
                    </span>
                }
            }).collect_view()}
        </div>
    }
    .into_any()
}

#[allow(clippy::too_many_arguments)]
fn scalar_list_control(
    model: RwSignal<Value>,
    field: StoredValue<FieldSchema>,
    element: Box<FieldSchema>,
    is_set: bool,
    control_id: String,
    label: String,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> AnyView {
    let set_value = move |value: Value| {
        set_model_value(model, &field.get_value(), value, delete_defaults, on_change);
    };
    let entry = RwSignal::new(String::new());
    let error = RwSignal::new(String::new());
    let pending = pending_handle(&control_id);
    let element_schema = StoredValue::new((*element).clone());
    let add = move || {
        let text = entry.get_untracked().trim().to_string();
        if text.is_empty() {
            return;
        }
        let element = element_schema.get_value();
        let parsed = match element.kind {
            FieldKind::Number { .. } => text.parse::<i64>().map(|n| json!(n)).ok(),
            _ => Some(Value::String(text.clone())),
        };
        let Some(value) = parsed else {
            error.set("Value is not a number!".to_string());
            return;
        };
        let mut errors = Vec::new();
        validate_value(&value, &element, &mut errors);
        if let Some(first) = errors.first() {
            error.set(format!("Value {first}!"));
            return;
        }
        let mut items = array_items(model, &field.get_value());
        if let Some(max_items) = field.get_value().max_items {
            if items.len() >= max_items && !items.contains(&value) {
                error.set(format!("More than {max_items} items!"));
                return;
            }
        }
        if !items.contains(&value) {
            items.push(value);
            if is_set {
                items.sort_by(|a, b| match (a.as_i64(), b.as_i64()) {
                    (Some(a), Some(b)) => a.cmp(&b),
                    _ => value_text(a).cmp(&value_text(b)),
                });
            }
            set_value(Value::Array(items));
        }
        entry.set(String::new());
        pending.clear();
        error.set(String::new());
    };
    view! {
        <div class="chips" style="margin-bottom:.6em">
            {move || array_items(model, &field.get_value()).into_iter().enumerate().map(|(index, item)| {
                let label = value_text(&item);
                let remove_label = format!("Remove {label}");
                view! {
                    <span class="chip">
                        {label}
                        <button
                            type="button"
                            aria-label=remove_label
                            on:click=move |_| {
                                let mut items = array_items(model, &field.get_value());
                                if index < items.len() {
                                    items.remove(index);
                                    set_value(Value::Array(items));
                                }
                            }
                        >
                            "✕"
                        </button>
                    </span>
                }
            }).collect_view()}
        </div>
        <div style="display:flex;gap:.6em">
            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                id=control_id
                class="input"
                type="text"
                inputmode=move || match element_schema.get_value().kind {
                    FieldKind::Text => "text",
                    _ => "numeric",
                }
                aria-label=label
                prop:value=move || entry.get()
                on:input=move |ev| {
                    let text = event_target_value(&ev);
                    pending.update_texts(&[&text]);
                    entry.set(text);
                }
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if ev.key() == "Enter" {
                        ev.prevent_default();
                        add();
                    }
                }
            />
            <button type="button" class="button button--ghost" on:click=move |_| add()>
                "Add"
            </button>
        </div>
        {move || (!error.get().is_empty()).then(|| view! {
            <p class="field__error">{move || error.get()}</p>
        })}
    }
    .into_any()
}

fn dictionary_control(
    model: RwSignal<Value>,
    field: StoredValue<FieldSchema>,
    control_id: String,
    label: String,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> AnyView {
    let FieldKind::Dictionary { key, value } = field.get_value().kind.clone() else {
        return view! { <span class="field__help">"Unknown field type"</span> }.into_any();
    };
    let set_value = move |value: Value| {
        set_model_value(model, &field.get_value(), value, delete_defaults, on_change);
    };
    let app = use_app();
    let entry_key = RwSignal::new(String::new());
    let entry_error = RwSignal::new(String::new());
    let is_permissions = field.get_value().param == "SteamUserPermissions";
    let value_schema = StoredValue::new((*value).clone());
    let key_schema = StoredValue::new((*key).clone());
    let initial_entry_value = match &value.kind {
        FieldKind::Enum { values } => values
            .first()
            .map(|(_, v)| v.clone())
            .unwrap_or(Value::Null),
        _ => Value::String(String::new()),
    };
    let entry_value = RwSignal::new(initial_entry_value.clone());
    let initial_entry_value = StoredValue::new(initial_entry_value);
    let pending = pending_handle(&control_id);
    let datalist_id = format!("{control_id}-bots");

    let add = move || {
        let key_text = entry_key.get_untracked().trim().to_string();
        if key_text.is_empty() {
            return;
        }
        if is_permissions {
            let valid = key_text.len() >= 17
                && key_text.len() <= 18
                && key_text.chars().all(|c| c.is_ascii_digit())
                && !key_text.starts_with('0');
            if !valid {
                entry_error.set("Enter a valid SteamID (17-18 digits).".to_string());
                return;
            }
        } else {
            let mut errors = Vec::new();
            validate_value(
                &Value::String(key_text.clone()),
                &key_schema.get_value(),
                &mut errors,
            );
            if let Some(first) = errors.first() {
                entry_error.set(format!("Key {first}!"));
                return;
            }
        }
        let mut object = effective_value(model, &field.get_value())
            .as_object()
            .cloned()
            .unwrap_or_default();
        object.insert(key_text, entry_value.get_untracked());
        set_value(Value::Object(object));
        entry_key.set(String::new());
        // Reset a typed text value too, so the pending registry
        // deregistration below is truthful; an enum selection is
        // kept for the next entry and never counts as pending.
        if matches!(value_schema.get_value().kind, FieldKind::Enum { .. }) {
            // keep selection
        } else {
            entry_value.set(initial_entry_value.get_value());
        }
        pending.clear();
        entry_error.set(String::new());
    };

    let value_control = match value.kind.clone() {
        FieldKind::Enum { values } => {
            let options = Signal::derive(move || values.clone());
            view! {
                <div style="flex:1;min-width:10em">
                    <EnumDropdown
                        options=options
                        value=Signal::derive(move || entry_value.get())
                        label=format!("{label} value")
                        placeholder=Signal::derive(|| "Select option".to_string())
                        disabled=Signal::derive(|| false)
                        on_select=Callback::new(move |value: Value| entry_value.set(value))
                    />
                </div>
            }
            .into_any()
        }
        _ => view! {
            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                class="input"
                type="text"
                style="flex:1;min-width:10em"
                aria-label=format!("{label} value")
                prop:value=move || value_text(&entry_value.get())
                on:input=move |ev| {
                    let text = event_target_value(&ev);
                    let key = entry_key.get_untracked();
                    pending.update_texts(&[&key, &text]);
                    entry_value.set(Value::String(text));
                }
            />
        }
        .into_any(),
    };

    view! {
        <div style="display:flex;gap:.6em;flex-wrap:wrap">
            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                id=control_id
                class="input"
                type="text"
                inputmode=if is_permissions { "numeric" } else { "text" }
                style="flex:2;min-width:12em"
                placeholder=if is_permissions { "SteamID" } else { "Key" }
                list=if is_permissions { datalist_id.clone() } else { String::new() }
                aria-label=label
                prop:value=move || entry_key.get()
                on:input=move |ev| {
                    let text = event_target_value(&ev);
                    let value = value_text(&entry_value.get_untracked());
                    // An enum value selection alone is not pending
                    // text; only a typed text value counts.
                    let value_text_pending =
                        if matches!(value_schema.get_value().kind, FieldKind::Enum { .. }) {
                            ""
                        } else {
                            value.as_str()
                        };
                    pending.update_texts(&[&text, value_text_pending]);
                    entry_key.set(text);
                }
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    if ev.key() == "Enter" {
                        ev.prevent_default();
                        add();
                    }
                }
            />
            {is_permissions.then(|| view! {
                <datalist id=datalist_id.clone()>
                    {move || app.bots.get().into_iter().filter_map(|bot| {
                        bot.steam_id.map(|steam_id| view! {
                            <option value=steam_id label=bot.name.clone()></option>
                        })
                    }).collect_view()}
                </datalist>
            })}
            {value_control}
            <button type="button" class="button button--ghost" on:click=move |_| add()>
                "Add"
            </button>
        </div>
        {move || (!entry_error.get().is_empty()).then(|| view! {
            <p class="field__error">{move || entry_error.get()}</p>
        })}
        <div class="chips" style="margin-top:.6em">
            {move || {
                let object = effective_value(model, &field.get_value())
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                object.into_iter().map(|(entry_key_text, entry_val)| {
                    let resolved = match &value_schema.get_value().kind {
                        FieldKind::Enum { values } => values
                            .iter()
                            .find(|(_, v)| *v == entry_val)
                            .map(|(name, _)| name.clone())
                            .unwrap_or_else(|| value_text(&entry_val)),
                        _ => value_text(&entry_val),
                    };
                    let bot_note = if is_permissions {
                        app.bots.with(|bots| {
                            bots.iter()
                                .find(|bot| bot.steam_id.as_deref() == Some(entry_key_text.as_str()))
                                .map(|bot| format!(" ({})", bot.name))
                                .unwrap_or_default()
                        })
                    } else {
                        String::new()
                    };
                    let remove_key = entry_key_text.clone();
                    view! {
                        <span class="chip">
                            {format!("{entry_key_text}{bot_note} => {resolved}")}
                            <button
                                type="button"
                                aria-label=format!("Remove {entry_key_text}")
                                on:click=move |_| {
                                    let mut object = effective_value(model, &field.get_value())
                                        .as_object()
                                        .cloned()
                                        .unwrap_or_default();
                                    object.remove(&remove_key);
                                    set_value(Value::Object(object));
                                }
                            >
                                "✕"
                            </button>
                        </span>
                    }
                }).collect_view()
            }}
        </div>
    }
    .into_any()
}

// ---------------------------------------------------------------------
// GamesPlayedWhileIdle picker
// ---------------------------------------------------------------------

/// Type-to-search game picker. Shows nothing until the user types,
/// then at most 10 results from `GET bot/{name}/GamesSearch`
/// (owned matches plus any other playable app; ownership is not
/// required). Selected games are chips with resolved names.
thread_local! {
    /// Resolved game names per (bot, AppID), shared across picker
    /// remounts; INFLIGHT single-flights name resolution so two
    /// pickers (or a remount) never resolve the same game twice
    /// in parallel — the old code fired up to 50 requests at once.
    static GAME_NAME_CACHE: RefCell<HashMap<(String, u64), String>> =
        RefCell::new(HashMap::new());
    static GAME_NAME_INFLIGHT: RefCell<HashSet<(String, u64)>> =
        RefCell::new(HashSet::new());
}

/// Parse a `GamesSearch` response envelope: `{ "<bot>": [...] }`.
/// A missing/non-array bot entry is a malformed response (an
/// error), never an empty result list; likewise a non-empty list
/// with no parseable game. Selected games are excluded and at
/// most 10 results are returned.
fn parse_games_search(
    response: &Value,
    bot_name: &str,
    selected: &[u64],
) -> Result<Vec<(u64, String)>, String> {
    let Some(list) = response.get(bot_name).and_then(Value::as_array) else {
        return Err("The game search response was malformed.".to_string());
    };
    let games: Vec<(u64, String)> = list
        .iter()
        .filter_map(|game| {
            let app_id = game.get("AppID")?.as_u64()?;
            let name = clean_game_name(game.get("Name").and_then(Value::as_str).unwrap_or(""));
            Some((app_id, name))
        })
        .filter(|(app_id, _)| !selected.contains(app_id))
        .take(10)
        .collect();
    if games.is_empty()
        && !list.is_empty()
        && list
            .iter()
            .all(|game| game.get("AppID").and_then(Value::as_u64).is_none())
    {
        return Err("The game search response was malformed.".to_string());
    }
    Ok(games)
}

/// Rebuild the picker model array from the chosen AppIDs while
/// preserving entries that are not u64 AppIDs (legacy/hand-edited
/// config: strings, negatives, floats) in place. Dropping them
/// on the first pick/remove silently rewrote the saved list.
fn merge_picker_items(raw: &[Value], ids: &[u64]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut emitted: Vec<u64> = Vec::new();
    for item in raw {
        match item.as_u64() {
            Some(id) => {
                if ids.contains(&id) && !emitted.contains(&id) {
                    out.push(json!(id));
                    emitted.push(id);
                }
            }
            None => out.push(item.clone()),
        }
    }
    for id in ids {
        if !emitted.contains(id) {
            out.push(json!(id));
            emitted.push(*id);
        }
    }
    out
}

#[component]
fn GamesPicker(
    model: RwSignal<Value>,
    schema: FieldSchema,
    bot_name: String,
    control_id: String,
    describedby: String,
    delete_defaults: bool,
    on_change: Option<Callback<String>>,
) -> impl IntoView {
    let field = StoredValue::new(schema);
    let bot = StoredValue::new(bot_name.clone());
    let names = RwSignal::new(HashMap::<u64, String>::new());
    let query = RwSignal::new(String::new());
    let results = RwSignal::new(Vec::<(u64, String)>::new());
    let loading = RwSignal::new(false);
    // Search failed (distinct from "no game found"); the online
    // hint is only set when the bot is actually offline.
    let search_failed = RwSignal::new(false);
    let offline_hint = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let pending = pending_handle(&control_id);
    let app = use_app();
    let search_seq = RwSignal::new(0u64);
    let active_index = RwSignal::new(None::<usize>);
    let input_ref = NodeRef::<leptos::html::Input>::new();
    let abort = StoredValue::new_local(None::<web_sys::AbortController>);
    let listbox_id = format!("{control_id}-listbox");

    on_cleanup(move || {
        // A search landing after unmount must not touch signals
        // or keep a request running for a dead picker.
        if let Some(Some(controller)) = abort.try_update_value(|slot| slot.take()) {
            controller.abort();
        }
        let _ = search_seq.try_update(|seq| *seq += 1);
    });

    let raw_items = move || -> Vec<Value> {
        // try_with: async/timer callers may run after the owning
        // page (and its model signal) was disposed.
        model
            .try_with(|model| {
                model
                    .get(&field.get_value().param_name)
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    };
    let selected = move || -> Vec<u64> { raw_items().iter().filter_map(Value::as_u64).collect() };
    // Saved entries that are not AppIDs: shown, kept on edit,
    // removable only by their own explicit button.
    let invalid_items = move || -> Vec<Value> {
        raw_items()
            .into_iter()
            .filter(|item| item.as_u64().is_none())
            .collect()
    };
    let set_selected = move |ids: Vec<u64>| {
        set_model_value(
            model,
            &field.get_value(),
            Value::Array(merge_picker_items(&raw_items(), &ids)),
            delete_defaults,
            on_change,
        );
    };

    // Resolve names for already-selected games: cache first,
    // then ONE sequential flight for the rest (single-flighted
    // globally), best effort — an unresolvable chip shows AppID.
    {
        // All selected games, not just the first 50: the rest
        // used to show bare AppIDs with no explanation. The
        // flight below is sequential + cached, so this stays
        // one request at a time.
        let initial: Vec<u64> = selected();
        let mut missing = Vec::new();
        for app_id in &initial {
            let cached = GAME_NAME_CACHE
                .with(|cache| cache.borrow().get(&(bot_name.clone(), *app_id)).cloned());
            match cached {
                Some(name) => {
                    names.update(|names| {
                        names.insert(*app_id, name);
                    });
                }
                None => missing.push(*app_id),
            }
        }
        if !missing.is_empty() && !api::mock_mode() {
            leptos::task::spawn_local(async move {
                for app_id in missing {
                    let key = (bot_name.clone(), app_id);
                    // Another picker is resolving it: wait for
                    // the cache instead of duplicating the fetch.
                    let mut waits = 0;
                    loop {
                        if let Some(name) =
                            GAME_NAME_CACHE.with(|cache| cache.borrow().get(&key).cloned())
                        {
                            let _ = names.try_update(|names| {
                                names.insert(app_id, name);
                            });
                            break;
                        }
                        let inflight = GAME_NAME_INFLIGHT.with(|set| set.borrow().contains(&key));
                        if !inflight {
                            GAME_NAME_INFLIGHT.with(|set| set.borrow_mut().insert(key.clone()));
                            let path =
                                format!("bot/{}/GamesSearch?q={}", api::encode(&bot_name), app_id);
                            if let Ok(response) = api::get_with_timeout(&path, 10_000).await {
                                if let Some(list) =
                                    response.get(&bot_name).and_then(Value::as_array)
                                {
                                    if let Some(hit) = list.iter().find(|game| {
                                        game.get("AppID").and_then(Value::as_u64) == Some(app_id)
                                    }) {
                                        if let Some(name) = hit.get("Name").and_then(Value::as_str)
                                        {
                                            let name = clean_game_name(name);
                                            GAME_NAME_CACHE.with(|cache| {
                                                cache
                                                    .borrow_mut()
                                                    .insert(key.clone(), name.clone());
                                            });
                                            let _ = names.try_update(|names| {
                                                names.insert(app_id, name);
                                            });
                                        }
                                    }
                                }
                            }
                            GAME_NAME_INFLIGHT.with(|set| set.borrow_mut().remove(&key));
                            break;
                        }
                        waits += 1;
                        if waits > 40 {
                            break;
                        }
                        let promise = js_sys::Promise::new(&mut |resolve, _reject| {
                            if let Some(window) = web_sys::window() {
                                let _ = window
                                    .set_timeout_with_callback_and_timeout_and_arguments_0(
                                        &resolve, 250,
                                    );
                            }
                        });
                        let _ = JsFuture::from(promise).await;
                    }
                }
            });
        }
    }

    let pick = Callback::new(move |app_id: u64| {
        let mut ids = selected();
        if !ids.contains(&app_id) {
            if let Some(max_items) = field.get_value().max_items {
                if ids.len() + invalid_items().len() >= max_items {
                    error.set(format!("More than {max_items} items!"));
                    return;
                }
            }
            ids.push(app_id);
            set_selected(ids);
        }
        if let Some(Some(controller)) = abort.try_update_value(|slot| slot.take()) {
            controller.abort();
        }
        query.set(String::new());
        pending.clear();
        error.set(String::new());
        search_failed.set(false);
        offline_hint.set(false);
        results.set(Vec::new());
        active_index.set(None);
        let _ = search_seq.try_update(|seq| *seq += 1);
        loading.set(false);
        if let Some(input) = input_ref.get() {
            let _ = input.focus();
        }
    });
    let pick_key = pick;
    let pick_click = pick;

    let on_search_input = move |ev: web_sys::Event| {
        let text = event_target_value(&ev);
        pending.update_texts(&[&text]);
        query.set(text.clone());
        error.set(String::new());
        search_failed.set(false);
        offline_hint.set(false);
        active_index.set(None);
        let seq = search_seq.try_get_untracked().unwrap_or(0) + 1;
        let _ = search_seq.try_set(seq);
        // Superseded searches are aborted, not just ignored.
        if let Some(Some(controller)) = abort.try_update_value(|slot| slot.take()) {
            controller.abort();
        }
        if text.trim().is_empty() {
            results.set(Vec::new());
            loading.set(false);
            return;
        }
        loading.set(true);
        results.set(Vec::new());
        let bot_name = bot.get_value();
        set_timeout(
            move || {
                if search_seq.try_get_untracked() != Some(seq) {
                    return;
                }
                let query_text = text.trim().to_string();
                let exclude = selected()
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                let controller = web_sys::AbortController::new().ok();
                let signal = controller.as_ref().map(|c| c.signal());
                abort.set_value(controller);
                leptos::task::spawn_local(async move {
                    let path = format!(
                        "bot/{}/GamesSearch?q={}&exclude={}",
                        api::encode(&bot_name),
                        api::encode(&query_text),
                        api::encode(&exclude)
                    );
                    let outcome = match signal {
                        Some(signal) => api::get_with_signal(&path, 15_000, signal).await,
                        None => api::get_with_timeout(&path, 15_000).await,
                    };
                    if search_seq.try_get_untracked() != Some(seq) {
                        return;
                    }
                    match outcome {
                        Ok(response) => match parse_games_search(&response, &bot_name, &selected())
                        {
                            Ok(games) => {
                                for (app_id, name) in &games {
                                    GAME_NAME_CACHE.with(|cache| {
                                        cache
                                            .borrow_mut()
                                            .insert((bot_name.clone(), *app_id), name.clone());
                                    });
                                }
                                let _ = names.try_update(|names| {
                                    for (app_id, name) in &games {
                                        names.insert(*app_id, name.clone());
                                    }
                                });
                                let _ = results.try_set(games);
                            }
                            Err(message) => {
                                // Malformed envelope: an error, not
                                // "no game found", and no online
                                // hint (the server did answer).
                                let _ = results.try_set(Vec::new());
                                let _ = search_failed.try_set(true);
                                let _ = error.try_set(message);
                            }
                        },
                        Err(err) => {
                            if err.kind == api::ApiErrorKind::Aborted {
                                return;
                            }
                            let _ = results.try_set(Vec::new());
                            let _ = search_failed.try_set(true);
                            // The online hint only when this bot
                            // is actually offline; otherwise the
                            // real error message stands alone.
                            let bot_offline = app
                                .bots
                                .with_untracked(|bots| {
                                    bots.iter()
                                        .find(|bot| bot.name == bot_name)
                                        .map(|bot| !bot.connected)
                                })
                                .unwrap_or(false);
                            let _ = offline_hint.try_set(bot_offline);
                            let _ = error.try_set(err.message);
                        }
                    }
                    if search_seq.try_get_untracked() == Some(seq) {
                        let _ = loading.try_set(false);
                    }
                });
            },
            std::time::Duration::from_millis(350),
        );
    };

    let expanded = Memo::new(move |_| !query.get().trim().is_empty());
    let option_prefix = StoredValue::new(control_id.clone());
    let listbox_id_menu = StoredValue::new(listbox_id.clone());
    view! {
        <div class="chips" style="margin-bottom:.6em">
            {move || selected().into_iter().map(|app_id| {
                let label = move || {
                    names.with(|names| match names.get(&app_id) {
                        Some(name) if !name.is_empty() => format!("{name} ({app_id})"),
                        _ => app_id.to_string(),
                    })
                };
                view! {
                    <span class="chip">
                        {label}
                        <button
                            type="button"
                            aria-label=format!("Remove {app_id}")
                            on:click=move |_| {
                                set_selected(
                                    selected().into_iter().filter(|id| *id != app_id).collect(),
                                );
                            }
                        >
                            "✕"
                        </button>
                    </span>
                }
            }).collect_view()}
            {move || invalid_items().into_iter().map(|item| {
                let shown = match &item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                let remove_item = item.clone();
                view! {
                    <span class="chip">
                        {format!("Not an AppID: {shown}")}
                        <button
                            type="button"
                            aria-label=format!("Remove invalid entry {shown}")
                            on:click=move |_| {
                                let mut removed = false;
                                let kept: Vec<Value> = raw_items()
                                    .into_iter()
                                    .filter(|existing| {
                                        if !removed && *existing == remove_item {
                                            removed = true;
                                            false
                                        } else {
                                            true
                                        }
                                    })
                                    .collect();
                                set_model_value(
                                    model,
                                    &field.get_value(),
                                    Value::Array(kept),
                                    delete_defaults,
                                    on_change,
                                );
                            }
                        >
                            "✕"
                        </button>
                    </span>
                }
            }).collect_view()}
        </div>
        {move || (!invalid_items().is_empty()).then(|| view! {
            <p class="field__error" role="alert">
                "Some saved entries above are not valid AppIDs. They are kept                  unchanged when you edit this list; remove one with its ✕ if                  it should not be there."
            </p>
        })}
        <div class="dropdown">
            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                id=control_id.clone()
                class="input"
                type="text"
                node_ref=input_ref
                role="combobox"
                aria-expanded=move || expanded.get().to_string()
                aria-controls=listbox_id.clone()
                aria-activedescendant=move || {
                    active_index.get().map(|index| format!("{control_id}-option-{index}"))
                }
                aria-autocomplete="list"
                name="xrf-search-games"
                placeholder="Search by name or AppID"
                aria-describedby=describedby
                prop:value=move || query.get()
                on:input=on_search_input
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    let count = results.get_untracked().len();
                    match ev.key().as_str() {
                        "ArrowDown" if count > 0 => {
                            ev.prevent_default();
                            let next = match active_index.get_untracked() {
                                Some(index) => (index + 1) % count,
                                None => 0,
                            };
                            active_index.set(Some(next));
                        }
                        "ArrowUp" if count > 0 => {
                            ev.prevent_default();
                            let next = match active_index.get_untracked() {
                                Some(index) => (index + count - 1) % count,
                                None => count - 1,
                            };
                            active_index.set(Some(next));
                        }
                        "Enter" => {
                            if let Some(index) = active_index.get_untracked() {
                                if let Some((app_id, _)) =
                                    results.get_untracked().get(index).cloned()
                                {
                                    ev.prevent_default();
                                    pick_key.run(app_id);
                                }
                            }
                        }
                        "Escape" if expanded.get_untracked() => {
                            ev.prevent_default();
                            ev.stop_propagation();
                            if let Some(Some(controller)) =
                                abort.try_update_value(|slot| slot.take())
                            {
                                controller.abort();
                            }
                            let _ = search_seq.try_update(|seq| *seq += 1);
                            query.set(String::new());
                            pending.clear();
                            results.set(Vec::new());
                            active_index.set(None);
                            loading.set(false);
                        }
                        _ => {}
                    }
                }
            />
            {move || expanded.get().then(|| view! {
                <div class="dropdown__menu" role="listbox" id=listbox_id_menu.get_value()
                    aria-label="Game search results">
                    {move || if loading.get() {
                        view! {
                            <p class="empty-note" style="padding:.6em 1em;text-align:left"
                                role="status">
                                "Searching…"
                            </p>
                        }.into_any()
                    } else if results.get().is_empty() {
                        view! {
                            <p class="empty-note" style="padding:.6em 1em;text-align:left"
                                role="status">
                                {if search_failed.get() {
                                    if offline_hint.get() {
                                        "Game search failed. This bot is offline, and searching its games requires it to be online."
                                    } else {
                                        "Game search failed."
                                    }
                                } else {
                                    "No playable game found."
                                }}
                            </p>
                        }.into_any()
                    } else {
                        results.get().into_iter().enumerate().map(|(index, (app_id, name))| {
                            let label = if name.is_empty() {
                                app_id.to_string()
                            } else {
                                format!("{name} ({app_id})")
                            };
                            view! {
                                <button
                                    type="button"
                                    role="option"
                                    id=format!("{}-option-{index}", option_prefix.get_value())
                                    aria-selected=move || {
                                        (active_index.get() == Some(index)).to_string()
                                    }
                                    class=move || if active_index.get() == Some(index) {
                                        "dropdown__item dropdown__item--selected"
                                    } else {
                                        "dropdown__item"
                                    }
                                    on:click=move |_| pick_click.run(app_id)
                                >
                                    <span>{label}</span>
                                </button>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            })}
        </div>
        {move || (!error.get().is_empty()).then(|| view! {
            <p class="field__error" role="alert">{move || error.get()}</p>
        })}
    }
}

// ---------------------------------------------------------------------
// Editor
// ---------------------------------------------------------------------

/// Schema-driven editor: category cards (centered title +
/// description) with label + help + control per field. Fields not in
/// any category land in an "Other" card; with no categories at all,
/// every field renders in one untitled card in schema order.
///
/// `bot_name` enables the GamesPlayedWhileIdle picker (without it
/// that field falls back to plain AppID chips). `delete_defaults`
/// removes a key from the model when it is set back to its schema
/// default (Mass Editor semantics); whole-config editors pass false
/// and post the loaded model back whole. `snapshot` (the loaded
/// model) lets secret fields rebase after a save and legacy
/// invalid values render non-blocking; `pending` collects
/// un-added list/dictionary entry text for the page's dirty
/// check. Both are optional: without them those behaviours are
/// simply off, so other consumers are unaffected.
#[component]
pub fn ConfigEditor(
    model: RwSignal<Value>,
    schema: Vec<FieldSchema>,
    categories: Vec<Category>,
    #[prop(optional)] bot_name: Option<String>,
    #[prop(optional, into)] id_prefix: String,
    #[prop(optional)] delete_defaults: bool,
    #[prop(optional)] snapshot: Option<RwSignal<Value>>,
    #[prop(optional)] pending: Option<PendingEntries>,
    on_change: Option<Callback<String>>,
) -> impl IntoView {
    if let Some(pending) = pending {
        provide_context(pending);
    }
    let id_prefix = if id_prefix.is_empty() {
        "config".to_string()
    } else {
        id_prefix
    };

    if schema.is_empty() {
        return view! { <p class="empty-note">"No fields to show."</p> }.into_any();
    }

    // Group once: category order and field order inside a category
    // come from the category definition, not the schema order.
    let by_param: HashMap<String, FieldSchema> = schema
        .iter()
        .map(|field| (field.param.clone(), field.clone()))
        .collect();
    let mut groups: Vec<(Option<Category>, Vec<FieldSchema>)> = Vec::new();
    if categories.is_empty() {
        groups.push((None, schema.clone()));
    } else {
        let mut categorized: HashSet<String> = HashSet::new();
        for cat in &categories {
            let fields: Vec<FieldSchema> = cat
                .fields
                .iter()
                .filter_map(|param| {
                    categorized.insert(param.clone());
                    by_param.get(param).cloned()
                })
                .collect();
            if !fields.is_empty() {
                groups.push((Some(cat.clone()), fields));
            }
        }
        let uncategorized: Vec<FieldSchema> = schema
            .iter()
            .filter(|field| !categorized.contains(&field.param))
            .cloned()
            .collect();
        if !uncategorized.is_empty() {
            groups.push((
                Some(Category {
                    name: "Other".to_string(),
                    description: "Everything else this config carries.".to_string(),
                    fields: Vec::new(),
                }),
                uncategorized,
            ));
        }
    }

    view! {
        <div>
            {groups.into_iter().map(|(cat, fields)| {
                let card_id = cat.as_ref().map(|cat| {
                    format!("{}-{}", id_prefix, category_slug(&cat.name))
                });
                view! {
                    <section
                        class="card"
                        id=card_id.unwrap_or_default()
                        style="scroll-margin-top:8.5rem"
                    >
                        {cat.map(|cat| view! {
                            <h3 class="card__title">{cat.name}</h3>
                            <p class="card__desc">{cat.description}</p>
                        })}
                        {fields.into_iter().map(|field| view! {
                            <FieldControl
                                model=model
                                snapshot=snapshot
                                schema=field
                                id_prefix=id_prefix.clone()
                                bot_name=bot_name.clone()
                                delete_defaults=delete_defaults
                                on_change=on_change
                            />
                        }).collect_view()}
                    </section>
                }
            }).collect_view()}
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Vec<FieldSchema> {
        let mut nullable = FieldSchema::blank("Nullable", FieldKind::Text);
        nullable.nullable = true;
        nullable.default = Some(json!("fallback"));
        let mut null_default = FieldSchema::blank("NullDefault", FieldKind::Text);
        null_default.nullable = true;
        null_default.default = Some(Value::Null);
        let mut secret = FieldSchema::blank("SteamPassword", FieldKind::Text);
        secret.security_critical = true;
        let mut owner = FieldSchema::blank("SteamOwnerID", FieldKind::UInt64);
        owner.param_name = "s_SteamOwnerID".to_string();
        owner.default = Some(json!(0));
        vec![
            FieldSchema::boolean("Enabled", "Enabled", "", false),
            FieldSchema::enumeration(
                "OnlineStatus",
                "OnlineStatus",
                "",
                vec![("Online".to_string(), json!(1))],
                json!(1),
            ),
            nullable,
            null_default,
            secret,
            owner,
        ]
    }

    #[test]
    fn explicit_default_is_not_dirty() {
        let schema = schema();
        assert!(models_semantically_equal(
            &json!({ "Enabled": false, "OnlineStatus": 1 }),
            &json!({}),
            &schema
        ));
        assert!(!models_semantically_equal(
            &json!({ "Enabled": true }),
            &json!({}),
            &schema
        ));
        // Unknown keys compare exactly.
        assert!(!models_semantically_equal(
            &json!({ "Legacy": false }),
            &json!({}),
            &schema
        ));
    }

    #[test]
    fn null_semantics_are_careful() {
        let schema = schema();
        // Explicit null on a nullable field with a non-null
        // default is a real change, not the default.
        assert!(!models_semantically_equal(
            &json!({ "Nullable": null }),
            &json!({}),
            &schema
        ));
        // Null IS the default here: absent == present null.
        assert!(models_semantically_equal(
            &json!({ "NullDefault": null }),
            &json!({}),
            &schema
        ));
        // Security-critical (no default): absent != null/empty.
        assert!(!models_semantically_equal(
            &json!({ "SteamPassword": null }),
            &json!({}),
            &schema
        ));
        assert!(!models_semantically_equal(
            &json!({ "SteamPassword": "" }),
            &json!({}),
            &schema
        ));
    }

    #[test]
    fn uint64_string_twin_matches_numeric_default() {
        let schema = schema();
        assert!(models_semantically_equal(
            &json!({ "s_SteamOwnerID": "0" }),
            &json!({}),
            &schema
        ));
        assert!(!models_semantically_equal(
            &json!({ "s_SteamOwnerID": "76561198000000000" }),
            &json!({}),
            &schema
        ));
    }

    #[test]
    fn merge_ignores_materialised_default_locally() {
        let schema = schema();
        // Local only materialised the default; server really
        // changed it: server wins, no conflict.
        let (merged, conflicts) = merge_config_changes(
            &json!({}),
            &json!({ "Enabled": false }),
            &json!({ "Enabled": true }),
            &schema,
        );
        assert!(conflicts.is_empty());
        assert_eq!(merged, json!({ "Enabled": true }));
        // A real local change still applies / conflicts.
        let (merged, conflicts) = merge_config_changes(
            &json!({ "Enabled": false }),
            &json!({ "Enabled": true }),
            &json!({ "Enabled": false }),
            &schema,
        );
        assert!(conflicts.is_empty());
        assert_eq!(merged, json!({ "Enabled": true }));
    }

    #[test]
    fn unchanged_legacy_value_does_not_block() {
        let schema = schema();
        let snapshot = json!({ "OnlineStatus": 99, "Enabled": false });
        // Unrelated edit: legacy enum value passes through.
        assert!(validate_changed(
            &json!({ "OnlineStatus": 99, "Enabled": true }),
            &snapshot,
            &schema
        )
        .is_empty());
        // Editing the legacy field to another invalid value blocks.
        assert!(!validate_changed(
            &json!({ "OnlineStatus": 98, "Enabled": false }),
            &snapshot,
            &schema
        )
        .is_empty());
        // Fixing it passes.
        assert!(validate_changed(
            &json!({ "OnlineStatus": 1, "Enabled": false }),
            &snapshot,
            &schema
        )
        .is_empty());
    }

    #[test]
    fn pending_text_whitespace_is_not_dirty() {
        assert!(!pending_text_dirty(&["", "  ", "\t\n"]));
        assert!(pending_text_dirty(&["", " 730 "]));
        assert!(pending_text_dirty(&["76561198000000000", ""]));
    }

    #[test]
    fn picker_preserves_non_appid_entries() {
        let raw = vec![json!(730), json!("legacy"), json!(-1), json!(570)];
        // Removing 730 and adding 440 keeps the invalid entries.
        assert_eq!(
            merge_picker_items(&raw, &[570, 440]),
            vec![json!("legacy"), json!(-1), json!(570), json!(440)]
        );
        assert_eq!(
            merge_picker_items(&raw, &[]),
            vec![json!("legacy"), json!(-1)]
        );
    }

    #[test]
    fn games_search_envelope_parsing() {
        let ok = json!({ "Friday": [{ "AppID": 730, "Name": "Counter-Strike 2" }] });
        assert_eq!(
            parse_games_search(&ok, "Friday", &[]).unwrap(),
            vec![(730, "Counter-Strike 2".to_string())]
        );
        // Selected excluded, empty list is a real empty result.
        assert!(parse_games_search(&ok, "Friday", &[730])
            .unwrap()
            .is_empty());
        assert!(parse_games_search(&json!({ "Friday": [] }), "Friday", &[])
            .unwrap()
            .is_empty());
        // Malformed envelopes are errors, not empty results.
        assert!(parse_games_search(&json!({}), "Friday", &[]).is_err());
        assert!(parse_games_search(&json!({ "Friday": "nope" }), "Friday", &[]).is_err());
        assert!(
            parse_games_search(&json!({ "Friday": [{ "Name": "?" }] }), "Friday", &[]).is_err()
        );
    }
}
