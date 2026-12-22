//! Mass Editor: one scrolling page of modern cards. Select bots,
//! tick the config fields to apply, edit their values, and the
//! checked fields are merged over each selected bot's own fresh
//! config. Unchecked fields are never touched. The field list is
//! the union of the first selected bot's config keys and the bot
//! schema (a sparse config must not hide properties), grouped by
//! the same categories as the previous panel. The schema loads in
//! parallel and never blocks the fields from appearing.

use crate::api;
use crate::pages::bots::{chip_text, BotAvatar};
use crate::pages::config_editor::{load_schema, EnumDropdown, FieldKind, FieldSchema, SchemaKind};
use crate::state::{use_app, Route};
use crate::ui;
use leptos::prelude::*;
use serde_json::{json, Map, Value};
use wasm_bindgen::JsCast;

/// (name, description, fields) — the bot config categories.
const CATEGORIES: &[(&str, &str, &[&str])] = &[
    (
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
    (
        "Idle games",
        "Played when no card drops remain. Any playable game may be added.",
        &["GamesPlayedWhileIdle"],
    ),
    (
        "Farming",
        "How this bot hunts trading-card drops.",
        &["FarmingPreferences", "FarmingOrders", "HoursUntilCardDrops"],
    ),
    (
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
    (
        "Access & safety",
        "Who may command this bot, and Family View.",
        &["SteamUserPermissions", "SteamParentalCode"],
    ),
    (
        "Connection",
        "Optional web proxy for this bot's Steam web requests.",
        &["WebProxy", "WebProxyUsername", "WebProxyPassword"],
    ),
    (
        "Customization",
        "How the login looks to Steam, and leftover preferences.",
        &[
            "GamingDeviceType",
            "MachineName",
            "OnlineFlags",
            "RedeemingPreferences",
        ],
    ),
];

/// Identity fields never mass-write; UseLoginKeys is dead;
/// RemoteCommunication was removed from the panel on purpose.
const HIDDEN: &[&str] = &["Name", "SteamLogin", "UseLoginKeys", "RemoteCommunication"];

/// Empty means "leave each bot's own value alone". Every secret
/// starts empty: the first bot's (masked) secret must never be
/// pre-filled into a mass write. A Null draft is the explicit
/// "clear on save" sentinel (posted as "").
const KEEP_UNCHANGED: &[&str] = &[
    "SteamPassword",
    "SteamParentalCode",
    "WebProxyPassword",
    "SteamTradeToken",
];

const SECRET: &[&str] = &[
    "SteamPassword",
    "SteamParentalCode",
    "WebProxyPassword",
    "SteamTradeToken",
];

/// Enum/flags fields stored as numbers in the config.
const NUMERIC_ENUM: &[&str] = &[
    "BotBehaviour",
    "FarmingPreferences",
    "GamingDeviceType",
    "OnlineFlags",
    "OnlineStatus",
    "PasswordFormat",
    "RedeemingPreferences",
    "TradingPreferences",
    "UserInterfaceMode",
];

/// List fields whose items are numbers even when currently empty.
const NUMERIC_LIST: &[&str] = &[
    "GamesPlayedWhileIdle",
    "FarmingOrders",
    "CompleteTypesToSend",
    "LootableTypes",
    "MatchableTypes",
    "TransferableTypes",
];

#[derive(Debug, Clone, PartialEq)]
struct Draft {
    key: String,
    apply: bool,
    value: Value,
    original: Value,
    epoch: u64,
}

/// Exact key only: a response without this bot's entry is an
/// error, never a fallback to some other bot's config (which a
/// mass save would then write back over this bot).
fn extract_config(response: &Value, name: &str) -> Option<Map<String, Value>> {
    response
        .get(name)
        .and_then(|bot| bot.get("BotConfig"))
        .and_then(Value::as_object)
        .cloned()
}

#[derive(Clone, Copy, PartialEq)]
enum GridState {
    Loading,
    /// First bot load failed: an error with Retry, not
    /// "Loading bots…" forever.
    LoadFailed,
    Empty,
    Grid,
}

/// Empty value for a schema field the bot config does not carry
/// (sparse config): the editor must still offer the property,
/// starting from the schema default / kind-empty value. Only a
/// ticked Apply ever writes it, so showing it is safe.
fn schema_empty(field: &FieldSchema) -> Value {
    if let Some(default) = &field.default {
        return default.clone();
    }
    match &field.kind {
        FieldKind::Boolean => json!(false),
        FieldKind::Number { .. } | FieldKind::Flag { .. } => json!(0),
        FieldKind::Enum { values } => values
            .first()
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| json!(0)),
        FieldKind::List { .. } | FieldKind::HashSet { .. } => json!([]),
        FieldKind::Dictionary { .. } => json!({}),
        FieldKind::Text | FieldKind::UInt64 | FieldKind::Unknown => Value::Null,
    }
}

fn build_drafts(config: &Map<String, Value>, epoch: u64, schema: &[FieldSchema]) -> Vec<Draft> {
    // Field list = config keys ∪ schema fields. A sparse bot
    // config (only explicitly-set keys) must not hide the rest
    // of the properties — that left the editor nearly empty.
    let known = |key: &str| {
        config.contains_key(key) || schema.iter().any(|field| field.param == key)
    };
    let mut ordered: Vec<String> = Vec::new();
    for (_, _, fields) in CATEGORIES {
        for field in *fields {
            if known(field) && !ordered.iter().any(|key| key == field) {
                ordered.push(field.to_string());
            }
        }
    }
    let mut rest: Vec<String> = config
        .keys()
        .cloned()
        .chain(schema.iter().map(|field| field.param.clone()))
        .filter(|key| !ordered.contains(key))
        .collect();
    rest.sort();
    rest.dedup();
    // Schema order for the rest (the editor's field order), then
    // alphabetical for anything the schema does not know.
    rest.sort_by(|a, b| {
        let rank = |key: &String| {
            schema
                .iter()
                .position(|field| &field.param == key)
                .unwrap_or(usize::MAX)
        };
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    ordered.extend(rest);

    ordered
        .into_iter()
        .filter(|key| !HIDDEN.contains(&key.as_str()) && !key.starts_with("s_"))
        .map(|key| {
            // Secrets start empty (keep-unchanged): the first
            // bot's secret must never be pre-filled into a mass
            // write to the others.
            let value = if KEEP_UNCHANGED.contains(&key.as_str()) {
                json!("")
            } else if let Some(value) = config.get(&key) {
                value.clone()
            } else if let Some(field) = schema.iter().find(|field| field.param == key) {
                schema_empty(field)
            } else {
                Value::Null
            };
            Draft {
                original: value.clone(),
                key,
                apply: false,
                value,
                epoch,
            }
        })
        .collect()
}

/// Rebuild drafts from a newly-first-selected bot without losing
/// work: fields the user ticked or edited keep their draft value
/// and Apply tick; untouched fields refresh from the new bot.
fn merge_drafts(old: Vec<Draft>, mut fresh: Vec<Draft>) -> Vec<Draft> {
    for draft in &mut fresh {
        if let Some(previous) = old.iter().find(|item| item.key == draft.key) {
            // Keep every existing row mounted (epoch is the <For>
            // key): remounting loses focus and in-progress text.
            // Untouched values refresh in place via the editors'
            // draft-synced buffers.
            draft.epoch = previous.epoch;
            if previous.apply || previous.value != previous.original {
                draft.value = previous.value.clone();
                draft.apply = previous.apply;
            }
        }
    }
    fresh
}

/// Dirty-check signature. Secret values are normalised to a
/// state token so plaintext never sits in the saved signature.
fn draft_signature(list: &[Draft]) -> String {
    list.iter()
        .filter(|draft| draft.apply || draft.value != draft.original)
        .map(|draft| {
            if SECRET.contains(&draft.key.as_str()) {
                let state = if draft.value.is_null() {
                    "clear"
                } else if draft.value.as_str() == Some("") {
                    "keep"
                } else {
                    "set"
                };
                format!("{}:{}={state}", draft.key, draft.apply as u8)
            } else {
                format!("{}:{}={}", draft.key, draft.apply as u8, draft.value)
            }
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn parse_number(text: &str, original: &Value) -> Option<Value> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let wants_float = original.is_f64() && !original.is_i64() && !original.is_u64()
        || text.contains('.')
        || text.contains('e')
        || text.contains('E');
    if wants_float {
        return text
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(Value::Number);
    }
    if let Ok(value) = text.parse::<u64>() {
        return Some(json!(value));
    }
    if let Ok(value) = text.parse::<i64>() {
        return Some(json!(value));
    }
    text.parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
}

fn value_summary(key: &str, value: &Value) -> String {
    match value {
        Value::Null if SECRET.contains(&key) => "Clear on save".to_string(),
        Value::Null => "Empty".to_string(),
        Value::Bool(true) => "On".to_string(),
        Value::Bool(false) => "Off".to_string(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => {
            if SECRET.contains(&key) {
                if text.is_empty() {
                    "Keep unchanged".to_string()
                } else {
                    "••••••".to_string()
                }
            } else if text.is_empty() {
                "Empty".to_string()
            } else {
                text.clone()
            }
        }
        Value::Array(items) => {
            let shown: Vec<String> = items
                .iter()
                .take(6)
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .collect();
            let more = items.len().saturating_sub(shown.len());
            if more > 0 {
                format!("{} (+{more} more)", shown.join(", "))
            } else if shown.is_empty() {
                "Empty list".to_string()
            } else {
                shown.join(", ")
            }
        }
        Value::Object(map) => format!("{} entries", map.len()),
    }
}

fn field_help(key: &str) -> Option<&'static str> {
    match key {
        "SteamPassword" => Some(
            "Leave empty to keep each bot's own password. One password written \
             to many bots is almost never intended.",
        ),
        "SteamParentalCode" => Some("Leave empty to keep each bot's own Family View PIN."),
        "SteamTradeToken" => Some("Leave empty to keep each bot's own trade token."),
        "WebProxyPassword" => Some("Leave empty to keep each bot's own proxy password."),
        "GamesPlayedWhileIdle" => Some("AppIDs played when no card drops remain."),
        "SteamUserPermissions" => {
            Some("JSON object mapping SteamID to access level, e.g. {\"76561198000000000\": 3}.")
        }
        "Enabled" => Some("Disabled bots do not log in or farm."),
        _ if NUMERIC_ENUM.contains(&key) => {
            Some("Numeric enum/flags value, as stored in the bot config.")
        }
        _ => None,
    }
}

type Errors = RwSignal<Vec<(String, String)>>;

fn set_error(errors: Errors, key: &str, message: Option<String>) {
    errors.update(|list| {
        list.retain(|(existing, _)| existing != key);
        if let Some(message) = message {
            list.push((key.to_string(), message));
        }
    });
}

/// Text buffer synced with the draft value: typing updates the
/// buffer and records the draft value it produced (`last`), so
/// the sync effect only rewrites the buffer on EXTERNAL draft
/// changes (Clear/Keep buttons, apply reset, first-bot switch)
/// and never reformats in-progress typing. Without this the
/// secret input kept showing the typed secret after Clear/Keep/
/// a successful apply reset the draft.
fn synced_text_buffer(
    current: impl Fn() -> Value + Clone + 'static,
    initial: &Value,
    format: impl Fn(&Value) -> String + Clone + 'static,
) -> (RwSignal<String>, StoredValue<Value>) {
    let buffer = RwSignal::new(format(initial));
    let last = StoredValue::new(initial.clone());
    Effect::new(move |_| {
        let value = current();
        if value != last.get_value() {
            last.set_value(value.clone());
            buffer.set(format(&value));
        }
    });
    (buffer, last)
}

/// One field row: label + Apply switch + type-inferred editor.
/// Editing a value ticks Apply automatically.
fn field_row(
    drafts: RwSignal<Vec<Draft>>,
    errors: Errors,
    draft: Draft,
    schema_signal: RwSignal<Vec<FieldSchema>>,
    locked: RwSignal<bool>,
) -> impl IntoView {
    let key = draft.key.clone();
    let original = draft.original.clone();
    let initial = draft.value.clone();
    let control_id = format!("mass-{key}");
    let help_id = format!("{control_id}-help");
    let error_id = format!("{control_id}-error");

    let set_value = {
        let key = key.clone();
        move |value: Value| {
            drafts.update(|list| {
                if let Some(found) = list.iter_mut().find(|item| item.key == key) {
                    found.value = value;
                    found.apply = true;
                }
            });
        }
    };
    let current = {
        let key = key.clone();
        move || {
            drafts.with(|list| {
                list.iter()
                    .find(|item| item.key == key)
                    .map(|item| item.value.clone())
                    .unwrap_or(Value::Null)
            })
        }
    };
    let current_untracked = {
        let key = key.clone();
        move || {
            drafts.with_untracked(|list| {
                list.iter()
                    .find(|item| item.key == key)
                    .map(|item| item.value.clone())
                    .unwrap_or(Value::Null)
            })
        }
    };
    // Per-field schema memo: the schema arriving after the rows
    // render upgrades this row's editor in place instead of
    // remounting the whole row via the <For> key.
    let schema_memo = {
        let key = key.clone();
        Memo::new(move |_| {
            schema_signal.with(|fields| {
                fields.iter().find(|field| field.param == key).cloned()
            })
        })
    };

    // Schema-aware editors first (enum dropdown, flag chips,
    // enum-list picker); the type-inferred editors below are the
    // fallback when the schema could not be loaded (mock mode).
    // Reactive on the per-field schema memo only.
    let editor_current = current.clone();
    let editor_current_untracked = current_untracked.clone();
    let editor_set_value = set_value.clone();
    let editor_key = key.clone();
    let editor_control_id = control_id.clone();
    let editor_help_id = help_id.clone();
    let editor_error_id = error_id.clone();
    let editor_original = original.clone();
    let editor_initial = initial.clone();
    let editor = move || {
        let schema = schema_memo.get();
        let current = editor_current.clone();
        let current_untracked = editor_current_untracked.clone();
        let set_value = editor_set_value.clone();
        let key = editor_key.clone();
        let control_id = editor_control_id.clone();
        let help_id = editor_help_id.clone();
        let error_id = editor_error_id.clone();
        let original = editor_original.clone();
        let initial = editor_initial.clone();
        let schema_editor = schema.as_ref().and_then(|field| match &field.kind {
        FieldKind::Enum { values } => {
            let options = values.clone();
            let current = current.clone();
            let set_value = set_value.clone();
            Some(
                view! {
                    <EnumDropdown
                        options=Signal::derive(move || options.clone())
                        value=Signal::derive(move || current())
                        id=control_id.clone()
                        label=key.clone()
                        placeholder=Signal::derive(|| "Select option".to_string())
                        disabled=Signal::derive(move || locked.get())
                        on_select=Callback::new(move |value: Value| set_value(value))
                    />
                }
                .into_any(),
            )
        }
        FieldKind::Flag { values } => {
            let values = values.clone();
            let current = current.clone();
            let set_value = set_value.clone();
            Some(
                view! {
                    <div id=control_id.clone() class="chips" role="group" aria-label=key.clone()>
                        {values.into_iter().map(|(name, flag)| {
                            let current_selected = current.clone();
                            let current_click = current.clone();
                            let set_value = set_value.clone();
                            let selected = move || {
                                let value = current_selected().as_i64().unwrap_or(0);
                                if flag == 0 { value == 0 } else { value & flag == flag }
                            };
                            let selected_style = selected.clone();
                            view! {
                                <button type="button" class="chip"
                                    disabled=move || locked.get()
                                    aria-pressed=move || selected().to_string()
                                    style=move || if selected_style() {
                                        "background:var(--accent);color:#1c0d02;border:0;cursor:pointer;font:inherit"
                                    } else {
                                        "border:0;cursor:pointer;font:inherit"
                                    }
                                    on:click=move |_| {
                                        let value = current_click().as_i64().unwrap_or(0);
                                        let next = if flag == 0 {
                                            0
                                        } else if value & flag == flag {
                                            value & !flag
                                        } else {
                                            value | flag
                                        };
                                        set_value(json!(next));
                                    }>
                                    {name}
                                </button>
                            }
                        }).collect_view()}
                    </div>
                }
                .into_any(),
            )
        }
        FieldKind::List { element } | FieldKind::HashSet { element }
            if matches!(element.kind, FieldKind::Enum { .. }) =>
        {
            let FieldKind::Enum { values } = &element.kind else {
                return None;
            };
            let values = values.clone();
            let values_chips = values.clone();
            let current = current.clone();
            let current_options = current.clone();
            let current_chips = current.clone();
            let set_value = set_value.clone();
            let set_value_chips = set_value.clone();
            Some(
                view! {
                    <EnumDropdown
                        options=Signal::derive(move || {
                            let selected = match current_options() {
                                Value::Array(items) => items,
                                _ => Vec::new(),
                            };
                            values
                                .iter()
                                .filter(|(_, value)| !selected.contains(value))
                                .cloned()
                                .collect::<Vec<_>>()
                        })
                        value=Signal::derive(|| Value::Null)
                        id=control_id.clone()
                        label=key.clone()
                        placeholder=Signal::derive(|| "Add value…".to_string())
                        disabled=Signal::derive(move || locked.get())
                        on_select=Callback::new(move |value: Value| {
                            let mut items = match current() {
                                Value::Array(items) => items,
                                _ => Vec::new(),
                            };
                            if !items.contains(&value) {
                                items.push(value);
                                set_value(Value::Array(items));
                            }
                        })
                    />
                    <div class="chips" style="margin-top:.6em">
                        <For
                            each={
                                let current_chips = current_chips.clone();
                                move || match current_chips() {
                                    Value::Array(items) => items,
                                    _ => Vec::new(),
                                }
                            }
                            key=|item| item.to_string()
                            children=move |item| {
                                let label = values_chips
                                    .iter()
                                    .find(|(_, value)| *value == item)
                                    .map(|(name, _)| name.clone())
                                    .unwrap_or_else(|| item.to_string());
                                let remove_label = format!("Remove {label}");
                                let current = current_chips.clone();
                                let set_value = set_value_chips.clone();
                                view! {
                                    <span class="chip">
                                        {label}
                                        <button type="button" aria-label=remove_label
                                            disabled=move || locked.get()
                                            on:click=move |_| {
                                                if let Value::Array(mut items) = current() {
                                                    items.retain(|existing| existing != &item);
                                                    set_value(Value::Array(items));
                                                }
                                            }>
                                            "×"
                                        </button>
                                    </span>
                                }
                            }/>
                    </div>
                }
                .into_any(),
            )
        }
            _ => None,
        });

        schema_editor.unwrap_or_else(|| match &initial {
        Value::Bool(_) => {
            let current_class = current.clone();
            let current_aria = current.clone();
            let current_click = current.clone();
            let current_knob = current.clone();
            let current_label = current.clone();
            let set_value = set_value.clone();
            view! {
                <div style="display:flex;align-items:center;gap:.7em">
                    <button type="button" id=control_id.clone()
                        aria-label=key.clone()
                        disabled=move || locked.get()
                        class=move || if current_class() == json!(true) {
                            "toggle toggle--on"
                        } else {
                            "toggle"
                        }
                        role="switch"
                        aria-checked=move || (current_aria() == json!(true)).to_string()
                        on:click=move |_| {
                            let next = current_click() != json!(true);
                            set_value(json!(next));
                        }>
                        <span class="toggle__knob">
                            {move || (current_knob() == json!(true))
                                .then(|| ui::icon("check"))}
                        </span>
                    </button>
                    <span>
                        {move || if current_label() == json!(true) {
                            "On"
                        } else {
                            "Off"
                        }}
                    </span>
                </div>
            }
            .into_any()
        }
        Value::Number(_) => {
            let set_value = set_value.clone();
            let key = key.clone();
            let original = original.clone();
            let (buffer, last) = synced_text_buffer(
                current.clone(),
                &current_untracked(),
                |value: &Value| {
                    if value.is_null() {
                        String::new()
                    } else {
                        value.to_string()
                            .trim_matches('"')
                            .to_string()
                    }
                },
            );
            let range = schema.as_ref().and_then(|field| match &field.kind {
                FieldKind::Number { max } => Some((
                    field
                        .minimum
                        .as_deref()
                        .and_then(|m| m.parse::<i64>().ok())
                        .unwrap_or(0),
                    field
                        .maximum
                        .as_deref()
                        .and_then(|m| m.parse::<i64>().ok())
                        .unwrap_or(*max as i64)
                        .min(*max as i64),
                )),
                _ => None,
            });
            view! {
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=control_id.clone() class="input" type="text" inputmode="decimal"
                    aria-describedby=format!("{help_id} {error_id}")
                    disabled=move || locked.get()
                    prop:value=move || buffer.get()
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlInputElement>()
                        else {
                            return;
                        };
                        buffer.set(element.value());
                        match parse_number(&element.value(), &original) {
                            Some(value)
                                if range.is_some_and(|(min, max)| {
                                    value.as_i64().is_none_or(|n| n < min || n > max)
                                }) =>
                            {
                                let (min, max) = range.unwrap();
                                set_error(
                                    errors,
                                    &key,
                                    Some(format!("Enter a number from {min} to {max}.")),
                                );
                            }
                            Some(value) => {
                                set_error(errors, &key, None);
                                last.set_value(value.clone());
                                set_value(value);
                            }
                            None => set_error(
                                errors,
                                &key,
                                Some("Enter a number.".to_string()),
                            ),
                        }
                    }/>
            }
            .into_any()
        }
        Value::Array(_) => {
            let current = current.clone();
            let set_value = set_value.clone();
            let current_add = current.clone();
            let set_value_add = set_value.clone();
            let current_empty = current.clone();
            let add_text = RwSignal::new(String::new());
            let key_add = key.clone();
            let add_item = move || {
                let text = add_text.get_untracked().trim().to_string();
                if text.is_empty() {
                    return;
                }
                let mut items = match current_add() {
                    Value::Array(items) => items,
                    _ => Vec::new(),
                };
                let numeric =
                    NUMERIC_LIST.contains(&key_add.as_str()) || items.iter().any(Value::is_number);
                let item = if numeric {
                    match parse_number(&text, &json!(0)) {
                        Some(value) => value,
                        None => {
                            set_error(errors, &key_add, Some("Enter a number to add.".to_string()));
                            return;
                        }
                    }
                } else {
                    json!(text)
                };
                set_error(errors, &key_add, None);
                if !items.contains(&item) {
                    items.push(item);
                }
                add_text.set(String::new());
                set_value_add(Value::Array(items));
            };
            let add_item_enter = add_item.clone();
            let current_chips = current.clone();
            let set_value_chips = set_value.clone();
            view! {
                <div>
                    <div class="chips">
                        <For
                            each=move || match current_chips() {
                                Value::Array(items) => items,
                                _ => Vec::new(),
                            }
                            key=|item| item.to_string()
                            children=move |item| {
                                let label = match &item {
                                    Value::String(text) => text.clone(),
                                    other => other.to_string(),
                                };
                                let remove_label = format!("Remove {label}");
                                let current = current.clone();
                                let set_value = set_value_chips.clone();
                                view! {
                                    <span class="chip">
                                        {label}
                                        <button type="button"
                                            aria-label=remove_label
                                            disabled=move || locked.get()
                                            on:click=move |_| {
                                                if let Value::Array(mut items) = current() {
                                                    items.retain(|existing| existing != &item);
                                                    set_value(Value::Array(items));
                                                }
                                            }>
                                            "×"
                                        </button>
                                    </span>
                                }
                            }/>
                        {move || match current_empty() {
                            Value::Array(items) if items.is_empty() => {
                                view! {
                                    <span style="color:var(--color-text-secondary);font-size:.88em">
                                        "Empty list"
                                    </span>
                                }
                                .into_any()
                            }
                            _ => view! { <span></span> }.into_any(),
                        }}
                    </div>
                    <div style="display:flex;gap:.5rem;margin-top:.55em">
                        <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=control_id.clone() class="input" type="text"
                            disabled=move || locked.get()
                            placeholder=if NUMERIC_LIST.contains(&key.as_str()) {
                                "Add AppID / number…"
                            } else {
                                "Add value…"
                            }
                            prop:value=move || add_text.get()
                            on:input=move |ev| {
                                if let Some(target) = ev.target() {
                                    if let Ok(element) =
                                        target.dyn_into::<web_sys::HtmlInputElement>()
                                    {
                                        add_text.set(element.value());
                                    }
                                }
                            }
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                if ev.key() == "Enter" {
                                    ev.prevent_default();
                                    add_item_enter();
                                }
                            }/>
                        <button type="button" class="button button--small button--ghost"
                            disabled=move || locked.get()
                            on:click=move |_| add_item()>
                            "Add"
                        </button>
                    </div>
                </div>
            }
            .into_any()
        }
        Value::Object(_) => {
            let set_value = set_value.clone();
            let key = key.clone();
            let (buffer, last) = synced_text_buffer(
                current.clone(),
                &current_untracked(),
                |value: &Value| {
                    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string())
                },
            );
            view! {
                <textarea autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=control_id.clone() class="textarea" spellcheck="false"
                    aria-describedby=format!("{help_id} {error_id}")
                    disabled=move || locked.get()
                    prop:value=move || buffer.get()
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlTextAreaElement>()
                        else {
                            return;
                        };
                        buffer.set(element.value());
                        match serde_json::from_str::<Value>(&element.value()) {
                            Ok(value @ Value::Object(_)) => {
                                // Schema-aware: permission values
                                // must be known access levels and
                                // keys SteamIDs.
                                let invalid = if key == "SteamUserPermissions" {
                                    value.as_object().is_some_and(|map| {
                                        map.iter().any(|(id, level)| {
                                            id.len() < 17
                                                || !id.bytes().all(|b| b.is_ascii_digit())
                                                || !matches!(level.as_i64(), Some(0..=3))
                                        })
                                    })
                                } else {
                                    false
                                };
                                if invalid {
                                    set_error(
                                        errors,
                                        &key,
                                        Some(
                                            "Keys must be SteamIDs and values access levels 0-3."
                                                .to_string(),
                                        ),
                                    );
                                } else {
                                    set_error(errors, &key, None);
                                    last.set_value(value.clone());
                                    set_value(value);
                                }
                            }
                            _ => set_error(
                                errors,
                                &key,
                                Some("Enter a valid JSON object.".to_string()),
                            ),
                        }
                    }></textarea>
            }
            .into_any()
        }
        // String, or Null (optional text: empty stays null).
        _ => {
            let set_value = set_value.clone();
            let was_null = original.is_null();
            let (buffer, last) = synced_text_buffer(
                current.clone(),
                &current_untracked(),
                |value: &Value| value.as_str().unwrap_or_default().to_string(),
            );
            let is_secret = SECRET.contains(&key.as_str());
            let current_secret = current.clone();
            let set_value_clear = set_value.clone();
            let set_value_keep = set_value.clone();
            view! {
                <div>
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=control_id.clone() class="input"
                    aria-describedby=format!("{help_id} {error_id}")
                    disabled=move || locked.get()
                    type=if is_secret { "password" } else { "text" }
                   
                    placeholder=if KEEP_UNCHANGED.contains(&key.as_str()) {
                        "Keep unchanged"
                    } else if was_null {
                        "Empty"
                    } else {
                        ""
                    }
                    prop:value=move || buffer.get()
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlInputElement>()
                        else {
                            return;
                        };
                        let text = element.value();
                        buffer.set(text.clone());
                        let value = if was_null && text.is_empty() {
                            Value::Null
                        } else {
                            json!(text)
                        };
                        last.set_value(value.clone());
                        set_value(value);
                    }/>
                {is_secret.then(|| view! {
                    <div style="margin-top:.45em">
                        {move || {
                            let set_value_keep = set_value_keep.clone();
                            let set_value_clear = set_value_clear.clone();
                            if current_secret().is_null() {
                            view! {
                                <span class="field__help">
                                    "Each selected bot's stored value will be cleared. "
                                </span>
                                <button type="button" class="button button--ghost button--small"
                                    disabled=move || locked.get()
                                    on:click=move |_| set_value_keep(json!(""))>
                                    "Keep unchanged instead"
                                </button>
                            }.into_any()
                            } else {
                            view! {
                                <button type="button" class="button button--ghost button--small"
                                    disabled=move || locked.get()
                                    on:click=move |_| set_value_clear(Value::Null)>
                                    "Clear on selected bots"
                                </button>
                            }.into_any()
                            }
                        }}
                    </div>
                })}
                </div>
            }
            .into_any()
        }
        })
    };

    let key_apply = key.clone();
    let key_state = key.clone();
    let key_checked = key.clone();
    let key_error = key.clone();
    view! {
        <div class="field" style="border-bottom:1px solid var(--color-border);padding-bottom:1.15em">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:1em">
                <label class="field__label" for=control_id>{key.clone()}</label>
                <label style="display:inline-flex;align-items:center;gap:.5em;font-size:.85em;font-weight:600;cursor:pointer">
                    "Apply"
                    <button type="button"
                        class=move || {
                            let applied = drafts.with(|list| {
                                list.iter()
                                    .find(|item| item.key == key_state)
                                    .map(|item| item.apply)
                                    .unwrap_or(false)
                            });
                            if applied { "toggle toggle--on" } else { "toggle" }
                        }
                        role="switch"
                        disabled=move || locked.get()
                        aria-checked=move || drafts.with(|list| {
                            list.iter()
                                .find(|item| item.key == key_checked)
                                .map(|item| item.apply)
                                .unwrap_or(false)
                        }).to_string()
                        aria-label=format!("Apply {key} to selected bots")
                        on:click=move |_| {
                            drafts.update(|list| {
                                if let Some(found) =
                                    list.iter_mut().find(|item| item.key == key_apply)
                                {
                                    found.apply = !found.apply;
                                }
                            });
                        }>
                        <span class="toggle__knob"></span>
                    </button>
                </label>
            </div>
            {editor}
            {field_help(&key).map(|help| view! {
                <p class="field__help" id=help_id>{help}</p>
            })}
            <div id=error_id>
                {move || errors.with(|list| {
                    list.iter()
                        .find(|(existing, _)| existing == &key_error)
                        .map(|(_, message)| message.clone())
                }).map(|message| view! {
                    <p class="field__error" role="alert">{message}</p>
                })}
            </div>
        </div>
    }
}

#[component]
pub fn MassPage() -> impl IntoView {
    let app = use_app();
    let selected = RwSignal::new(Vec::<String>::new());
    let bot_search = RwSignal::new(String::new());
    let field_search = RwSignal::new(String::new());
    let drafts = RwSignal::new(Vec::<Draft>::new());
    let errors: Errors = RwSignal::new(Vec::new());
    let loaded_for = RwSignal::new(Option::<String>::None);
    let schema = RwSignal::new(Vec::<FieldSchema>::new());
    let retry_counter = RwSignal::new(0u64);
    let saved_signature = RwSignal::new(String::new());
    let loading_fields = RwSignal::new(false);
    let load_error = RwSignal::new(Option::<String>::None);
    // Separate from load_error: schema and config load in
    // parallel, and the config landing must not clear a schema
    // failure (or vice versa).
    let schema_error = RwSignal::new(Option::<String>::None);
    let epoch = StoredValue::new(0u64);
    let load_generation = StoredValue::new(0u64);
    // Last loaded bot config, so a schema arriving after the
    // fields can add schema-only properties without a refetch.
    let last_config = StoredValue::new(Option::<Map<String, Value>>::None);
    let results = RwSignal::new(Vec::<(String, bool, String)>::new());
    // Memos gate every subtree below: refresh_bots sets
    // bots_loaded=true and replaces the bot list on each poll,
    // and `selected` changes on every toggle, so subscribing a
    // view closure to those raw signals would remount the bot
    // grid / field cards (losing focus, reloading avatars) on
    // every poll and every selection change. Memos only notify
    // when their value actually changes.
    let has_selected = Memo::new(move |_| selected.with(|list| !list.is_empty()));
    // Memoised so an unrelated settings change does not rebuild
    // the field sections (remounting every row).
    let display_categories_memo = Memo::new(move |_| {
        app.setting("displayCategories", json!(true))
            .as_bool()
            .unwrap_or(true)
    });
    let grid_state = Memo::new(move |_| {
        if !app.bots_loaded.get() && app.bots_stale.get() {
            GridState::LoadFailed
        } else if !app.bots_loaded.get() {
            GridState::Loading
        } else if app.bots.with(|bots| bots.is_empty()) {
            GridState::Empty
        } else {
            GridState::Grid
        }
    });
    // (selected, total) for the header line.
    let counts = Memo::new(move |_| {
        (
            selected.with(|list| list.len()),
            app.bots.with(|bots| bots.len()),
        )
    });
    // Visible bot names; equal across status-only polls, so
    // <For> keeps every grid button mounted.
    let visible_names = Memo::new(move |_| {
        let query = bot_search.get().to_lowercase();
        app.bots.with(|bots| {
            bots.iter()
                .filter(|bot| query.is_empty() || bot.name.to_lowercase().contains(&query))
                .map(|bot| bot.name.clone())
                .collect::<Vec<_>>()
        })
    });
    let applied_count =
        Memo::new(move |_| drafts.with(|list| list.iter().filter(|draft| draft.apply).count()));
    let chosen_drafts = Memo::new(move |_| {
        drafts.with(|list| {
            list.iter()
                .filter(|draft| draft.apply)
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let has_results = Memo::new(move |_| results.with(|list| !list.is_empty()));
    let confirm = RwSignal::new(false);
    let applying = RwSignal::new(false);
    let progress = RwSignal::new((0usize, 0usize));
    // Unsaved guard: ticked/edited drafts that differ from the
    // last successful apply signature.
    let dirty = Memo::new(move |_| {
        let signature = drafts.with(|list| draft_signature(list));
        !signature.is_empty() && signature != saved_signature.get()
    });
    Effect::new(move |_| app.set_unsaved(dirty.get()));
    on_cleanup(move || app.set_unsaved(false));

    // Keep the selection pointing at live bots: a deleted bot
    // must not stay selected (and get saved to) forever.
    Effect::new(move |_| {
        // Subscribed to the bot list only; bots_loaded is set on
        // every poll and must not retrigger this effect.
        let names: Vec<String> = app
            .bots
            .with(|bots| bots.iter().map(|bot| bot.name.clone()).collect());
        if !app.bots_loaded.get_untracked() {
            return;
        }
        if selected.with_untracked(|list| list.iter().any(|name| !names.contains(name))) {
            selected.update(|list| list.retain(|name| names.contains(name)));
        }
    });

    // Load the field list from the first selected bot whenever
    // that bot changes. Every change starts a new generation, so
    // a slow fetch for a previously-first bot can never commit
    // over the current selection; edited/ticked drafts survive
    // the switch (merge_drafts).
    let retry_handled = StoredValue::new(0u64);
    Effect::new(move |_| {
        let first = selected.with(|list| list.first().cloned());
        let retry = retry_counter.get();
        let Some(first) = first else {
            load_generation.update_value(|generation| *generation += 1);
            // Deselecting everything must not leave a typed
            // secret sitting in a draft for the next selection.
            drafts.update(|list| {
                for draft in list.iter_mut() {
                    if SECRET.contains(&draft.key.as_str()) {
                        draft.value = json!("");
                        draft.apply = false;
                    }
                }
            });
            loaded_for.set(None);
            load_error.set(None);
            schema_error.set(None);
            loading_fields.set(false);
            return;
        };
        if loaded_for.get_untracked().as_deref() == Some(first.as_str())
            && retry == retry_handled.get_value()
        {
            return;
        }
        retry_handled.set_value(retry);
        loading_fields.set(true);
        load_error.set(None);
        schema_error.set(None);
        let generation = load_generation.get_value() + 1;
        load_generation.set_value(generation);
        let name = first.clone();
        // Schema loads in parallel, never blocking the fields:
        // the swagger fetch can take seconds (30s timeout), and
        // awaiting it first left the properties blank meanwhile.
        // When it lands, schema-only properties are merged in.
        {
            let name = name.clone();
            leptos::task::spawn_local(async move {
                let fields = match load_schema(SchemaKind::Bot).await {
                    Ok(fields) => fields,
                    Err(message) => {
                        // Schema-only properties would silently be
                        // missing from the editor; surface it with
                        // the same Retry as a config load failure.
                        if load_generation.try_get_value() == Some(generation) {
                            let _ = schema_error.try_set(Some(format!(
                                "Could not load the config schema: {message}"
                            )));
                        }
                        return;
                    }
                };
                let _ = schema.try_set(fields.clone());
                // Generation alone decides currency: loaded_for
                // is set a beat after last_config, and requiring
                // it here could skip the merge in that window.
                let _ = &name;
                if load_generation.try_get_value() != Some(generation) {
                    return;
                }
                let Some(config) = last_config.try_get_value().flatten() else {
                    return;
                };
                let next_epoch = epoch.try_get_value().unwrap_or(0) + 1;
                let _ = epoch.try_set_value(next_epoch);
                let fresh = build_drafts(&config, next_epoch, &fields);
                let old = drafts.try_get_untracked().unwrap_or_default();
                let _ = drafts.try_set(merge_drafts(old, fresh));
            });
        }
        leptos::task::spawn_local(async move {
            let fetched =
                api::get_with_timeout(&format!("bot/{}", api::encode(&name)), 30_000).await;
            if load_generation.try_get_value() != Some(generation)
                || selected
                    .try_with_untracked(|list| list.first().cloned())
                    .flatten()
                    .as_deref()
                    != Some(name.as_str())
            {
                return; // stale: a newer first-selected bot owns the page
            }
            let _ = loading_fields.try_set(false);
            let config = match &fetched {
                Ok(response) => extract_config(response, &name),
                Err(_) => None,
            }
            .or_else(|| {
                app.bot(&name)
                    .and_then(|bot| bot.config.as_object().cloned())
            });
            match config {
                Some(config) => {
                    let _ = last_config.try_set_value(Some(config.clone()));
                    let next_epoch = epoch.try_get_value().unwrap_or(0) + 1;
                    let _ = epoch.try_set_value(next_epoch);
                    let fields = schema.try_get_untracked().unwrap_or_default();
                    let fresh = build_drafts(&config, next_epoch, &fields);
                    let old = drafts.try_get_untracked().unwrap_or_default();
                    let merged = merge_drafts(old, fresh);
                    // Errors for fields that refreshed untouched
                    // are stale; keep only edited-field errors.
                    let edited: Vec<String> = merged
                        .iter()
                        .filter(|draft| draft.apply || draft.value != draft.original)
                        .map(|draft| draft.key.clone())
                        .collect();
                    let _ = errors.try_update(|list| {
                        list.retain(|(key, _)| edited.contains(key));
                    });
                    let _ = drafts.try_set(merged);
                    let _ = loaded_for.try_set(Some(name));
                    let _ = load_error.try_set(None);
                }
                None => {
                    let message = match fetched {
                        Err(err) => err.message,
                        Ok(_) => "The bot config could not be read.".to_string(),
                    };
                    // loaded_for stays on the previous bot: the
                    // drafts on screen are still that bot's, and
                    // claiming otherwise mislabels them. Retry
                    // (retry_counter) is the way back.
                    let _ = load_error.try_set(Some(message));
                }
            }
        });
    });

    let checked = move || {
        drafts.with_untracked(|list| {
            list.iter()
                .filter(|draft| draft.apply)
                .map(|draft| (draft.key.clone(), draft.value.clone()))
                .collect::<Vec<_>>()
        })
    };

    let apply = move || {
        confirm.set(false);
        if applying.get_untracked() {
            return;
        }
        let bots = selected.get_untracked();
        let changes = checked();
        if bots.is_empty() || changes.is_empty() {
            return;
        }
        applying.set(true);
        let signature = drafts.with_untracked(|list| draft_signature(list));
        results.set(Vec::new());
        progress.set((0, bots.len()));
        leptos::task::spawn_local(async move {
            let mut saved = 0usize;
            let mut unchanged = 0usize;
            let mut failures = 0usize;
            for (index, name) in bots.iter().enumerate() {
                let _ = progress.try_set((index + 1, bots.len()));
                match save_for_bot(name, &changes).await {
                    Ok(true) => {
                        saved += 1;
                        let _ = results.try_update(|list| {
                            list.push((name.clone(), true, "Saved".to_string()))
                        });
                    }
                    Ok(false) => {
                        unchanged += 1;
                        let _ = results.try_update(|list| {
                            list.push((name.clone(), true, "Already matches — skipped".to_string()))
                        });
                    }
                    Err(message) => {
                        failures += 1;
                        app.err(format!("{name}: {message}"));
                        let _ =
                            results.try_update(|list| list.push((name.clone(), false, message)));
                    }
                }
            }
            let _ = applying.try_set(false);
            if failures == 0 {
                // Refresh originals so drafts are not stale, and
                // clear typed secrets: they must not linger in
                // the page (or be re-applied to a new selection).
                let _ = drafts.try_update(|list| {
                    for draft in list.iter_mut() {
                        if SECRET.contains(&draft.key.as_str()) {
                            draft.value = json!("");
                            draft.original = json!("");
                            draft.apply = false;
                        } else if draft.apply {
                            draft.original = draft.value.clone();
                        }
                    }
                });
                let current = drafts
                    .try_with_untracked(|list| draft_signature(list))
                    .unwrap_or(signature);
                let _ = saved_signature.try_set(current);
            }
            if failures > 0 {
                app.err(format!("Could not save {failures} of {} bots.", bots.len()));
            } else if saved > 0 {
                app.ok(format!(
                    "Config for {} {} been saved!",
                    saved,
                    if saved == 1 { "bot has" } else { "bots have" }
                ));
            } else {
                app.ok(format!(
                    "Config properties are already of the same value for the \
                     selected {}!",
                    if unchanged == 1 { "bot" } else { "bots" }
                ));
            }
            app.refresh_bots().await;
        });
    };

    let categories: Vec<(&'static str, &'static str, Option<&'static [&'static str]>)> = CATEGORIES
        .iter()
        .map(|(name, description, fields)| (*name, *description, Some(*fields)))
        .chain([(
            "Everything else",
            "Config fields that do not belong to a card above.",
            None,
        )])
        .collect();

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page">
                    <h1 class="page__title">"Mass Editor"</h1>
                    <p class="page__subtitle">
                        "Apply the same config changes to several bots at once."
                    </p>

                    <section class="card">
                        <h2 class="card__title">"Select bots"</h2>
                        <p class="card__desc">
                            "Bots to edit."
                        </p>
                        <div style="display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-bottom:1rem">
                            <span style="font-weight:600">
                                {move || {
                                    let (chosen, total) = counts.get();
                                    format!("{chosen} of {total} selected")
                                }}
                            </span>
                            <button type="button" class="button button--small button--ghost"
                                disabled=move || applying.get()
                                on:click=move |_| {
                                    selected.set(
                                        app.bots.with_untracked(|bots| {
                                            bots.iter().map(|bot| bot.name.clone()).collect()
                                        }),
                                    );
                                }>
                                "Select all"
                            </button>
                            <button type="button" class="button button--small button--ghost"
                                disabled=move || applying.get()
                                on:click=move |_| selected.set(Vec::new())>
                                "Deselect all"
                            </button>
                            <input class="search" type="search" name="xrf-search-bots" autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" placeholder="Search bots…"
                                disabled=move || applying.get()
                                aria-label="Search bots" style="margin-left:auto"
                                prop:value=move || bot_search.get()
                                on:input=move |ev| {
                                    if let Some(target) = ev.target() {
                                        if let Ok(element) =
                                            target.dyn_into::<web_sys::HtmlInputElement>()
                                        {
                                            bot_search.set(element.value());
                                        }
                                    }
                                }/>
                        </div>
                        {move || match grid_state.get() {
                            GridState::LoadFailed => view! {
                                    <div class="empty-note">
                                        <p role="alert">
                                            "Could not load the bot list. Check the connection, then retry."
                                        </p>
                                        <button type="button" class="button"
                                            on:click=move |_| {
                                                leptos::task::spawn_local(async move {
                                                    app.refresh_bots().await;
                                                });
                                            }>
                                            "Retry"
                                        </button>
                                    </div>
                                }
                                .into_any(),
                            GridState::Loading => view! {
                                    <p class="empty-note">
                                        {ui::icon("spinner")} " Loading bots…"
                                    </p>
                                }
                                .into_any(),
                            GridState::Empty => {
                                view! {
                                    <div class="empty-note">
                                        <p>"No bots found"</p>
                                        <button type="button" class="button"
                                            on:click=move |_| app.navigate(Route::BotCreate)>
                                            "Create a bot"
                                        </button>
                                    </div>
                                }
                                .into_any()
                            }
                            GridState::Grid => {
                                view! {
                                    <div class="mass-grid">
                                        <For
                                            each=move || visible_names.get()
                                            key=|name| name.clone()
                                            children=move |name| {
                                                let name_click = name.clone();
                                                let name_selected = name.clone();
                                                let name_info = name.clone();
                                                // Per-bot memos: toggling another
                                                // bot or a status-only poll does
                                                // not touch this button's DOM.
                                                let is_selected = Memo::new(move |_| {
                                                    selected.with(|list| {
                                                        list.contains(&name_selected)
                                                    })
                                                });
                                                // (status text, chip, status class)
                                                let info = Memo::new(move |_| {
                                                    app.bot(&name_info).map(|bot| {
                                                        (
                                                            bot.status_text(),
                                                            chip_text(&bot),
                                                            bot.status().class(),
                                                        )
                                                    })
                                                });
                                                view! {
                                                    <button type="button"
                                                        disabled=move || applying.get()
                                                        class=move || if is_selected.get() {
                                                            "mass-bot mass-bot--selected"
                                                        } else {
                                                            "mass-bot"
                                                        }
                                                        style="position:relative"
                                                        aria-pressed=move || {
                                                            is_selected.get().to_string()
                                                        }
                                                        on:click=move |_| {
                                                            selected.update(|list| {
                                                                if let Some(pos) = list
                                                                    .iter()
                                                                    .position(|item| {
                                                                        item == &name_click
                                                                    })
                                                                {
                                                                    list.remove(pos);
                                                                } else {
                                                                    list.push(name_click.clone());
                                                                }
                                                            });
                                                        }>
                                                        {move || is_selected.get().then(|| view! {
                                                            <span style="position:absolute;top:.45em;right:.45em;width:1.35em;height:1.35em;border-radius:50%;background:var(--accent);color:#1c0d02;display:grid;place-items:center;font-size:.75em">
                                                                {ui::icon("check")}
                                                            </span>
                                                        })}
                                                        <BotAvatar name=name.clone()
                                                            class="bot__avatar"/>
                                                        <span class="bot__status">
                                                            <span class="bot__status-property bot__status-property--name">
                                                                {name.clone()}
                                                            </span>
                                                            <span class="bot__status-property bot__status-property--text">
                                                                {move || info.get()
                                                                    .map(|i| i.0)
                                                                    .unwrap_or_default()}
                                                            </span>
                                                        </span>
                                                        {move || info.get().map(|(_, chip, class)| {
                                                            view! {
                                                                <span class=format!(
                                                                    "bot__chip {class}"
                                                                )>
                                                                    <span class="bot__chip-dot"></span>
                                                                    {chip}
                                                                </span>
                                                            }
                                                        })}
                                                    </button>
                                                }
                                            }/>
                                    </div>
                                }
                                .into_any()
                            }
                        }}
                    </section>

                    {move || has_selected.get().then(|| view! {
                        <div>
                            <div style="display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin:1.4rem 0 1rem">
                                <h2 style="font-size:1.15rem;margin:0">
                                    "Choose fields to apply"
                                </h2>
                                <span style="color:var(--color-text-secondary);font-size:.9em">
                                    {move || format!("{} chosen", applied_count.get())}
                                </span>
                                <input class="search" type="search" name="xrf-search-properties" autocomplete="off"
                                    data-form-type="other"
                                    data-lpignore="true" data-1p-ignore="true"
                                    disabled=move || applying.get()
                                    placeholder="Search properties…"
                                    aria-label="Search properties"
                                    style="margin-left:auto"
                                    prop:value=move || field_search.get()
                                    on:input=move |ev| {
                                        if let Some(target) = ev.target() {
                                            if let Ok(element) = target
                                                .dyn_into::<web_sys::HtmlInputElement>()
                                            {
                                                field_search.set(element.value());
                                            }
                                        }
                                    }/>
                            </div>
                            <p class="page__subtitle" style="margin-bottom:1rem">
                                "Only ticked properties change. Values start from the first selected bot"
                                {move || loaded_for.get()
                                    .map(|name| format!(" ({name})"))
                                    .unwrap_or_default()}
                                "."
                            </p>
                            {move || loading_fields.get().then(|| view! {
                                <p class="empty-note">
                                    {ui::icon("spinner")} " Loading config fields…"
                                </p>
                            })}
                            {move || load_error.get().or_else(|| schema_error.get()).map(|message| view! {
                                <div class="card">
                                    <h3 class="card__title">"Could not load the Mass Editor"</h3>
                                    <p class="card__desc">{message}</p>
                                    <p style="text-align:center">
                                        <button type="button"
                                            class="button button--small button--ghost"
                                            on:click=move |_| {
                                                load_error.set(None);
                                                schema_error.set(None);
                                                loaded_for.set(None);
                                                retry_counter.update(|count| *count += 1);
                                            }>
                                            "Retry"
                                        </button>
                                    </p>
                                </div>
                            })}
                        </div>
                    })}

                    {move || has_selected.get().then(|| {
                        // displayCategories setting: one flat card
                        // when off, category cards when on.
                        let display_categories = display_categories_memo.get();
                        let sections: Vec<(
                            &'static str,
                            &'static str,
                            Option<&'static [&'static str]>,
                        )> = if display_categories {
                            categories.clone()
                        } else {
                            vec![(
                                "All properties",
                                "Every config field, in schema order.",
                                None,
                            )]
                        };
                        sections.into_iter().map(|(name, description, fields)| {
                            let in_category = move |key: &str| match fields {
                                Some(list) => list.contains(&key),
                                None => {
                                    !display_categories
                                        || !CATEGORIES.iter().any(
                                            |(_, _, category_fields)| {
                                                category_fields.contains(&key)
                                            },
                                        )
                                }
                            };
                            // Keys-only memo: editing a value does
                            // not change the key list, so <For> is
                            // not re-diffed and rows keep focus.
                            let visible_keys = Memo::new(move |_| {
                                let query = field_search.get().to_lowercase();
                                drafts.with(|list| {
                                    list.iter()
                                        .filter(|draft| {
                                            in_category(&draft.key)
                                                && (query.is_empty()
                                                    || draft
                                                        .key
                                                        .to_lowercase()
                                                        .contains(&query))
                                        })
                                        .map(|draft| (draft.epoch, draft.key.clone()))
                                        .collect::<Vec<_>>()
                                })
                            });
                            view! {
                                <section class="card"
                                    style=move || {
                                        if visible_keys.get().is_empty() {
                                            "display:none"
                                        } else {
                                            ""
                                        }
                                    }>
                                    <h3 class="card__title">{name}</h3>
                                    <p class="card__desc">{description}</p>
                                    <For
                                        each=move || visible_keys.get()
                                        key=|entry| entry.clone()
                                        children=move |(_, key)| {
                                            let draft = drafts
                                                .with_untracked(|list| {
                                                    list.iter()
                                                        .find(|draft| draft.key == key)
                                                        .cloned()
                                                })
                                                .unwrap_or(Draft {
                                                    key: key.clone(),
                                                    apply: false,
                                                    value: Value::Null,
                                                    original: Value::Null,
                                                    epoch: 0,
                                                });
                                            field_row(
                                                drafts,
                                                errors,
                                                draft,
                                                schema,
                                                applying,
                                            )
                                        }/>
                                </section>
                            }
                        }).collect_view()
                    })}

                    {move || has_selected.get().then(|| view! {
                        <section class="card">
                            <h3 class="card__title">"Check"</h3>
                            <p class="card__desc">
                                "Check the selected bots and properties before saving. \
                                 Bots whose config already matches these values are \
                                 skipped automatically."
                            </p>
                            <p>
                                <b>"Selected bots: "</b>
                                {move || selected.get().join(", ")}
                            </p>
                            {move || {
                                let chosen: Vec<Draft> = chosen_drafts.get();
                                if chosen.is_empty() {
                                    view! {
                                        <p class="empty-note">
                                            "Choose at least one property above to edit \
                                             its value here."
                                        </p>
                                    }
                                    .into_any()
                                } else {
                                    view! {
                                        <ul style="line-height:1.8;margin:0;padding-left:1.3em">
                                            {chosen.into_iter().map(|draft| view! {
                                                <li>
                                                    <b>{draft.key.clone()}</b>
                                                    {format!(
                                                        ": {}",
                                                        value_summary(&draft.key, &draft.value)
                                                    )}
                                                </li>
                                            }).collect_view()}
                                        </ul>
                                    }
                                    .into_any()
                                }
                            }}
                            {move || has_results.get().then(|| view! {
                                <div style="margin-top:1.2em">
                                    <p><b>"Result"</b></p>
                                    <ul style="line-height:1.8;margin:0;padding-left:1.3em">
                                        <For each=move || results.get()
                                            key=|(name, ok, message)| (name.clone(), *ok, message.clone())
                                            children=move |(name, ok, message)| view! {
                                                <li style=if ok { "" } else { "color:var(--color-error)" }>
                                                    <b>{name}</b>
                                                    {format!(": {message}")}
                                                </li>
                                            }/>
                                    </ul>
                                </div>
                            })}
                        </section>
                    })}

                    {move || has_selected.get().then(|| view! {
                        <button type="button" class="button floating-save"
                            disabled=move || applying.get() || applied_count.get() == 0
                            on:pointermove=move |ev| ui::magnetic(&ev)
                            on:pointerleave=move |ev| ui::magnetic_reset(&ev)
                            on:click=move |_| {
                                let invalid = errors.with_untracked(|list| {
                                    list.iter().any(|(key, _)| {
                                        drafts.with_untracked(|drafts| {
                                            drafts.iter().any(|draft| {
                                                draft.apply && &draft.key == key
                                            })
                                        })
                                    })
                                });
                                if invalid {
                                    app.err("Some values are invalid; fix the marked fields first.");
                                } else {
                                    confirm.set(true);
                                }
                            }>
                            {move || if applying.get() {
                                let (done, total) = progress.get();
                                format!("Saving {done}/{total}...")
                            } else {
                                let count = counts.get().0;
                                format!(
                                    "Save to {count} {}",
                                    if count == 1 { "bot" } else { "bots" }
                                )
                            }}
                        </button>
                    })}

                    {move || confirm.get().then(|| {
                        let bots = selected.get_untracked();
                        let chosen: Vec<Draft> = drafts.with_untracked(|list| {
                            list.iter().filter(|draft| draft.apply).cloned().collect()
                        });
                        let password_warning = bots.len() > 1
                            && chosen.iter().any(|draft| {
                                draft.key == "SteamPassword"
                                    && draft.value.as_str().is_some_and(|text| !text.is_empty())
                            });
                        view! {
                            <ui::Modal wide=Signal::derive(|| false)
                                label="Confirm mass edit"
                                on_close=Callback::new(move |_| confirm.set(false))>
                                <div class="confirm">
                                    <h3>
                                        {format!(
                                            "Apply {} {} to {} {}?",
                                            chosen.len(),
                                            if chosen.len() == 1 { "property" } else { "properties" },
                                            bots.len(),
                                            if bots.len() == 1 { "bot" } else { "bots" }
                                        )}
                                    </h3>
                                    <p>{bots.join(", ")}</p>
                                    <ul style="line-height:1.8;margin:0 0 1em;padding-left:1.3em">
                                        {chosen.into_iter().map(|draft| view! {
                                            <li>
                                                <b>{draft.key.clone()}</b>
                                                {format!(
                                                    ": {}",
                                                    value_summary(&draft.key, &draft.value)
                                                )}
                                            </li>
                                        }).collect_view()}
                                    </ul>
                                    {password_warning.then(|| view! {
                                        <p class="field__error">
                                            {format!(
                                                "The same SteamPassword will be written to \
                                                 {} bots. Are you sure?",
                                                bots.len()
                                            )}
                                        </p>
                                    })}
                                    <p>
                                        "Unchecked properties stay as each bot has them. \
                                         Bots that already match are skipped."
                                    </p>
                                    <div class="confirm__actions">
                                        <button type="button" class="button button--ghost"
                                            autofocus=true
                                            on:click=move |_| confirm.set(false)>
                                            "Cancel"
                                        </button>
                                        <button type="button" class="button"
                                            on:click=move |_| apply()>
                                            "Apply"
                                        </button>
                                    </div>
                                </div>
                            </ui::Modal>
                        }
                    })}
                </div>
            </main>
        </div>
    }
}

/// Fetch-compare-post for one bot. Ok(true) saved, Ok(false)
/// already matched and was skipped.
async fn save_for_bot(name: &str, changes: &[(String, Value)]) -> Result<bool, String> {
    // Fetch-merge-post of the whole config is inherently racy:
    // a change landing between fetch and post would be
    // overwritten. Mitigate client-side by re-fetching just
    // before posting and restarting the merge on the newest
    // config when it moved (bounded attempts, then report a
    // conflict instead of clobbering).
    for attempt in 0..3 {
        let response = api::get_with_timeout(&format!("bot/{}", api::encode(name)), 30_000)
            .await
            .map_err(|err| err.message)?;
        let old_config = extract_config(&response, name)
            .ok_or_else(|| "The bot config could not be read.".to_string())?;

        let mut effective: Vec<(&String, &Value)> = Vec::new();
        for (key, value) in changes {
            // Last line of defence: identity fields never mass-write.
            if key == "Name" || key == "SteamLogin" {
                continue;
            }
            // Keep-unchanged secrets: empty never overwrites a bot's
            // own secret. Null is the explicit clear sentinel and
            // posts "" (the server's clear semantics).
            if KEEP_UNCHANGED.contains(&key.as_str()) && value.as_str() == Some("") {
                continue;
            }
            effective.push((key, value));
        }
        if effective.is_empty() {
            return Ok(false);
        }
        if effective.iter().all(|(key, value)| {
            if KEEP_UNCHANGED.contains(&key.as_str()) && value.is_null() {
                // Clearing an already-empty secret is a no-op.
                matches!(old_config.get(key.as_str()), None | Some(Value::Null))
                    || old_config.get(key.as_str()).and_then(Value::as_str) == Some("")
            } else {
                old_config.get(key.as_str()) == Some(*value)
            }
        }) {
            return Ok(false);
        }

        // Double-check: has the config moved since the fetch?
        let recheck = api::get_with_timeout(&format!("bot/{}", api::encode(name)), 30_000)
            .await
            .map_err(|err| err.message)?;
        let current = extract_config(&recheck, name)
            .ok_or_else(|| "The bot config could not be read.".to_string())?;
        if current != old_config {
            if attempt == 2 {
                return Err(
                    "Config kept changing elsewhere; nothing was overwritten. Try again."
                        .to_string(),
                );
            }
            continue;
        }

        let mut merged = current;
        for (key, value) in &effective {
            let posted = if KEEP_UNCHANGED.contains(&key.as_str()) && value.is_null() {
                json!("")
            } else {
                (*value).clone()
            };
            merged.insert((*key).clone(), posted);
            // Keep exact string twins of 64-bit IDs in sync.
            let twin = format!("s_{key}");
            if merged.contains_key(&twin) {
                merged.insert(twin, json!(value.to_string()));
            }
        }
        api::post_with_timeout(
            &format!("bot/{}", api::encode(name)),
            json!({ "botConfig": Value::Object(merged) }),
            api::ACTION_TIMEOUT_MS,
        )
        .await
        .map_err(|err| err.message)?;
        return Ok(true);
    }
    Err("Config kept changing elsewhere; nothing was overwritten. Try again.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_preserve_edits_across_first_bot_change() {
        let config_a: Map<String, Value> =
            serde_json::from_value(json!({"Enabled": true, "HoursUntilCardDrops": 3})).unwrap();
        let config_b: Map<String, Value> =
            serde_json::from_value(json!({"Enabled": false, "HoursUntilCardDrops": 5})).unwrap();
        let mut old = build_drafts(&config_a, 1, &[]);
        old.iter_mut()
            .find(|draft| draft.key == "HoursUntilCardDrops")
            .unwrap()
            .value = json!(9);
        old.iter_mut()
            .find(|draft| draft.key == "HoursUntilCardDrops")
            .unwrap()
            .apply = true;
        let merged = merge_drafts(old, build_drafts(&config_b, 2, &[]));
        let hours = merged
            .iter()
            .find(|draft| draft.key == "HoursUntilCardDrops")
            .unwrap();
        assert_eq!(hours.value, json!(9));
        assert!(hours.apply);
        let enabled = merged.iter().find(|draft| draft.key == "Enabled").unwrap();
        assert_eq!(enabled.value, json!(false));
    }

    #[test]
    fn sparse_config_still_offers_schema_properties() {
        // Regression: a bot config carrying only set keys left
        // the Mass Editor with almost no properties to edit.
        let config: Map<String, Value> =
            serde_json::from_value(json!({"Enabled": true, "SteamLogin": "friday"})).unwrap();
        let schema = vec![
            FieldSchema::boolean("Enabled", "Enabled", "", false),
            FieldSchema::boolean("AcceptGifts", "AcceptGifts", "", false),
            FieldSchema::enumeration(
                "OnlineStatus",
                "OnlineStatus",
                "",
                vec![("Online".to_string(), json!(1))],
                json!(1),
            ),
        ];
        let drafts = build_drafts(&config, 1, &schema);
        let keys: Vec<&str> = drafts.iter().map(|draft| draft.key.as_str()).collect();
        assert!(keys.contains(&"Enabled"), "{keys:?}");
        assert!(keys.contains(&"AcceptGifts"), "{keys:?}");
        assert!(keys.contains(&"OnlineStatus"), "{keys:?}");
        assert!(!keys.contains(&"SteamLogin"), "identity stays hidden");
        let gifts = drafts.iter().find(|draft| draft.key == "AcceptGifts").unwrap();
        assert_eq!(gifts.value, json!(false));
        assert!(!gifts.apply, "schema-only fields start unticked");
    }

    #[test]
    fn signature_hides_secret_plaintext() {
        let draft = Draft {
            key: "SteamPassword".to_string(),
            original: json!(""),
            value: json!("hunter2"),
            apply: true,
            epoch: 1,
        };
        let signature = draft_signature(&[draft]);
        assert!(!signature.contains("hunter2"));
        assert!(signature.contains("SteamPassword:1=set"));
    }

    #[test]
    fn signature_tracks_apply_tick_and_merge_keeps_epochs() {
        let mut draft = Draft {
            key: "Enabled".to_string(),
            original: json!(false),
            value: json!(true),
            apply: false,
            epoch: 7,
        };
        let unticked = draft_signature(&[draft.clone()]);
        draft.apply = true;
        assert_ne!(unticked, draft_signature(&[draft]));
        // Untouched rows keep their epoch across a merge (no
        // remount on schema/first-bot refresh).
        let config_a: Map<String, Value> =
            serde_json::from_value(json!({"Enabled": true})).unwrap();
        let config_b: Map<String, Value> =
            serde_json::from_value(json!({"Enabled": false})).unwrap();
        let merged = merge_drafts(
            build_drafts(&config_a, 3, &[]),
            build_drafts(&config_b, 9, &[]),
        );
        assert!(merged.iter().all(|draft| draft.epoch == 3));
    }

    #[test]
    fn secrets_start_empty() {
        let config: Map<String, Value> = serde_json::from_value(json!({
            "SteamPassword": "mask", "SteamTradeToken": "mask",
            "WebProxyPassword": "mask", "SteamParentalCode": "mask"
        }))
        .unwrap();
        for draft in build_drafts(&config, 1, &[]) {
            assert_eq!(draft.value, json!(""), "{}", draft.key);
        }
        assert_eq!(
            value_summary("SteamPassword", &Value::Null),
            "Clear on save"
        );
    }
}
