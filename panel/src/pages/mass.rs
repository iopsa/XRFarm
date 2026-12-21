//! Mass Editor: one scrolling page of modern cards. Select bots,
//! tick the config fields to apply, edit their values, and the
//! checked fields are merged over each selected bot's own fresh
//! config. Unchecked fields are never touched. The field list is
//! schema-less: keys and value types come from the first selected
//! bot's config, grouped by the same categories as the previous panel.

use crate::api;
use crate::pages::bots::{chip_text, BotAvatar};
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

/// Empty means "leave each bot's own value alone".
const KEEP_UNCHANGED: &[&str] = &["SteamPassword", "SteamParentalCode"];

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
    Empty,
    Grid,
}

fn build_drafts(config: &Map<String, Value>, epoch: u64) -> Vec<Draft> {
    let mut ordered: Vec<String> = Vec::new();
    for (_, _, fields) in CATEGORIES {
        for field in *fields {
            if config.contains_key(*field) && !ordered.iter().any(|key| key == field) {
                ordered.push(field.to_string());
            }
        }
    }
    let mut rest: Vec<String> = config
        .keys()
        .filter(|key| !ordered.contains(key))
        .cloned()
        .collect();
    rest.sort();
    ordered.extend(rest);

    ordered
        .into_iter()
        .filter(|key| !HIDDEN.contains(&key.as_str()) && !key.starts_with("s_"))
        .map(|key| {
            // Secrets that are keep-unchanged start empty: the
            // first bot's password must never be pre-filled into
            // a mass write to the others.
            let value = if KEEP_UNCHANGED.contains(&key.as_str()) {
                json!("")
            } else {
                config.get(&key).cloned().unwrap_or(Value::Null)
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

/// One field row: label + Apply switch + type-inferred editor.
/// Editing a value ticks Apply automatically.
fn field_row(drafts: RwSignal<Vec<Draft>>, errors: Errors, draft: Draft) -> impl IntoView {
    let key = draft.key.clone();
    let original = draft.original.clone();
    let initial = draft.value.clone();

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

    let editor = match &initial {
        Value::Bool(_) => {
            let current_class = current.clone();
            let current_aria = current.clone();
            let current_click = current.clone();
            let current_knob = current.clone();
            let current_label = current.clone();
            let set_value = set_value.clone();
            view! {
                <div style="display:flex;align-items:center;gap:.7em">
                    <button type="button"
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
            view! {
                <input class="input" type="text" inputmode="decimal"
                    prop:value=initial.to_string()
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlInputElement>()
                        else {
                            return;
                        };
                        match parse_number(&element.value(), &original) {
                            Some(value) => {
                                set_error(errors, &key, None);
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
                                let current = current.clone();
                                let set_value = set_value_chips.clone();
                                view! {
                                    <span class="chip">
                                        {label}
                                        <button type="button" aria-label="Remove"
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
                        <input class="input" type="text"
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
            let initial_json =
                serde_json::to_string_pretty(&initial).unwrap_or_else(|_| "{}".to_string());
            view! {
                <textarea class="textarea" spellcheck="false"
                    prop:value=initial_json
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlTextAreaElement>()
                        else {
                            return;
                        };
                        match serde_json::from_str::<Value>(&element.value()) {
                            Ok(value @ Value::Object(_)) => {
                                set_error(errors, &key, None);
                                set_value(value);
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
            let initial_text = initial.as_str().unwrap_or_default().to_string();
            view! {
                <input class="input"
                    type=if SECRET.contains(&key.as_str()) { "password" } else { "text" }
                    autocomplete="off"
                    placeholder=if KEEP_UNCHANGED.contains(&key.as_str()) {
                        "Keep unchanged"
                    } else if was_null {
                        "Empty"
                    } else {
                        ""
                    }
                    prop:value=initial_text
                    on:input=move |ev| {
                        let Some(target) = ev.target() else { return };
                        let Ok(element) = target.dyn_into::<web_sys::HtmlInputElement>()
                        else {
                            return;
                        };
                        let text = element.value();
                        if was_null && text.is_empty() {
                            set_value(Value::Null);
                        } else {
                            set_value(json!(text));
                        }
                    }/>
            }
            .into_any()
        }
    };

    let key_apply = key.clone();
    let key_state = key.clone();
    let key_error = key.clone();
    view! {
        <div class="field" style="border-bottom:1px solid var(--color-border);padding-bottom:1.15em">
            <div style="display:flex;align-items:center;justify-content:space-between;gap:1em">
                <label class="field__label">{key.clone()}</label>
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
            {field_help(&key).map(|help| view! { <p class="field__help">{help}</p> })}
            {move || errors.with(|list| {
                list.iter()
                    .find(|(existing, _)| existing == &key_error)
                    .map(|(_, message)| message.clone())
            }).map(|message| view! { <p class="field__error">{message}</p> })}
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
    let loading_fields = RwSignal::new(false);
    let load_error = RwSignal::new(Option::<String>::None);
    let epoch = StoredValue::new(0u64);
    let load_generation = StoredValue::new(0u64);
    let results = RwSignal::new(Vec::<(String, bool, String)>::new());
    // Memos gate every subtree below: refresh_bots sets
    // bots_loaded=true and replaces the bot list on each poll,
    // and `selected` changes on every toggle, so subscribing a
    // view closure to those raw signals would remount the bot
    // grid / field cards (losing focus, reloading avatars) on
    // every poll and every selection change. Memos only notify
    // when their value actually changes.
    let has_selected = Memo::new(move |_| selected.with(|list| !list.is_empty()));
    let grid_state = Memo::new(move |_| {
        if !app.bots_loaded.get() {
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
                .filter(|bot| {
                    query.is_empty() || bot.name.to_lowercase().contains(&query)
                })
                .map(|bot| bot.name.clone())
                .collect::<Vec<_>>()
        })
    });
    let applied_count = Memo::new(move |_| {
        drafts.with(|list| list.iter().filter(|draft| draft.apply).count())
    });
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
    // that bot changes. loaded_for/loading_fields are tracked so
    // a first-bot change during a load is picked up when the
    // load settles instead of being dropped.
    Effect::new(move |_| {
        let first = selected.with(|list| list.first().cloned());
        let Some(first) = first else { return };
        if loaded_for.get().as_deref() == Some(first.as_str()) || loading_fields.get() {
            return;
        }
        loading_fields.set(true);
        load_error.set(None);
        let generation = load_generation.get_value() + 1;
        load_generation.set_value(generation);
        let name = first.clone();
        leptos::task::spawn_local(async move {
            let fetched = api::get(&format!("bot/{}", api::encode(&name))).await;
            if load_generation.get_value() != generation {
                return;
            }
            loading_fields.set(false);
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
                    let next_epoch = epoch.get_value() + 1;
                    epoch.set_value(next_epoch);
                    drafts.set(build_drafts(&config, next_epoch));
                    errors.set(Vec::new());
                    loaded_for.set(Some(name));
                }
                None => {
                    let message = match fetched {
                        Err(err) => err.message,
                        Ok(_) => "The bot config could not be read.".to_string(),
                    };
                    load_error.set(Some(message));
                    // Mark attempted so the load effect does not
                    // retry in a loop; the Retry button clears it.
                    loaded_for.set(Some(name));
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
        results.set(Vec::new());
        progress.set((0, bots.len()));
        leptos::task::spawn_local(async move {
            let mut saved = 0usize;
            let mut unchanged = 0usize;
            let mut failures = 0usize;
            for (index, name) in bots.iter().enumerate() {
                progress.set((index + 1, bots.len()));
                match save_for_bot(name, &changes).await {
                    Ok(true) => {
                        saved += 1;
                        results.update(|list| list.push((name.clone(), true, "Saved".to_string())));
                    }
                    Ok(false) => {
                        unchanged += 1;
                        results.update(|list| {
                            list.push((name.clone(), true, "Already matches — skipped".to_string()))
                        });
                    }
                    Err(message) => {
                        failures += 1;
                        app.err(format!("{name}: {message}"));
                        results.update(|list| list.push((name.clone(), false, message)));
                    }
                }
            }
            applying.set(false);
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
                            "Select the bots you want to edit config properties for."
                        </p>
                        <div style="display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-bottom:1rem">
                            <span style="font-weight:600">
                                {move || {
                                    let (chosen, total) = counts.get();
                                    format!("{chosen} of {total} selected")
                                }}
                            </span>
                            <button type="button" class="button button--small button--ghost"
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
                                on:click=move |_| selected.set(Vec::new())>
                                "Deselect all"
                            </button>
                            <input class="search" type="search" placeholder="Search bots…"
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
                                                            <span style="position:absolute;top:.45em;right:.45em;width:1.35em;height:1.35em;border-radius:50%;background:var(--accent);color:#fff;display:grid;place-items:center;font-size:.75em">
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
                                <input class="search" type="search"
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
                                "Only ticked properties will be overwritten; everything \
                                 else stays as each bot has it. Values start from the \
                                 first selected bot"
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
                            {move || load_error.get().map(|message| view! {
                                <div class="card">
                                    <h3 class="card__title">"Could not load the Mass Editor"</h3>
                                    <p class="card__desc">{message}</p>
                                    <p style="text-align:center">
                                        <button type="button"
                                            class="button button--small button--ghost"
                                            on:click=move |_| {
                                                load_error.set(None);
                                                loaded_for.set(None);
                                            }>
                                            "Retry"
                                        </button>
                                    </p>
                                </div>
                            })}
                        </div>
                    })}

                    {move || has_selected.get().then(|| {
                        categories.clone().into_iter().map(|(name, description, fields)| {
                            let in_category = move |draft: &Draft| match fields {
                                Some(list) => list.contains(&draft.key.as_str()),
                                None => !CATEGORIES.iter().any(|(_, _, category_fields)| {
                                    category_fields.contains(&draft.key.as_str())
                                }),
                            };
                            let in_category_card = in_category.clone();
                            view! {
                                <section class="card"
                                    style=move || {
                                        let query = field_search.get().to_lowercase();
                                        let any = drafts.with(|list| {
                                            list.iter().any(|draft| {
                                                in_category_card(draft)
                                                    && (query.is_empty()
                                                        || draft
                                                            .key
                                                            .to_lowercase()
                                                            .contains(&query))
                                            })
                                        });
                                        if any { "" } else { "display:none" }
                                    }>
                                    <h3 class="card__title">{name}</h3>
                                    <p class="card__desc">{description}</p>
                                    <For
                                        each=move || {
                                            let query = field_search.get().to_lowercase();
                                            drafts.with(|list| {
                                                list.iter()
                                                    .filter(|draft| {
                                                        in_category(draft)
                                                            && (query.is_empty()
                                                                || draft
                                                                    .key
                                                                    .to_lowercase()
                                                                    .contains(&query))
                                                    })
                                                    .cloned()
                                                    .collect::<Vec<_>>()
                                            })
                                        }
                                        key=|draft| (draft.epoch, draft.key.clone())
                                        children=move |draft| field_row(drafts, errors, draft)/>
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
                                                <li style=if ok { "" } else { "color:#b91c1c" }>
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
    let response = api::get(&format!("bot/{}", api::encode(name)))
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
        // own password/PIN.
        if KEEP_UNCHANGED.contains(&key.as_str()) && (value.is_null() || value.as_str() == Some(""))
        {
            continue;
        }
        effective.push((key, value));
    }
    if effective.is_empty() {
        return Ok(false);
    }
    if effective
        .iter()
        .all(|(key, value)| old_config.get(key.as_str()) == Some(*value))
    {
        return Ok(false);
    }

    let mut merged = old_config.clone();
    for (key, value) in &effective {
        merged.insert((*key).clone(), (*value).clone());
        // Keep the exact string twin of a 64-bit ID in sync.
        if key.as_str() == "SteamMasterClanID" && merged.contains_key("s_SteamMasterClanID") {
            merged.insert("s_SteamMasterClanID".to_string(), json!(value.to_string()));
        }
    }
    api::post(
        &format!("bot/{}", api::encode(name)),
        json!({ "botConfig": Value::Object(merged) }),
    )
    .await
    .map_err(|err| err.message)?;
    Ok(true)
}
