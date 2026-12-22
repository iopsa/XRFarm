//! Merged Configuration page: XRF global config, IP bans and UI
//! config as stacked sections with pill tabs scrolling between them
//! and one floating Save (UI settings + XRF config; bans act
//! immediately). Theme dark/light and the accent picker apply
//! instantly, like the previous panel.

use crate::api;
use crate::pages::config_editor::{
    download_config, global_categories, load_schema, merge_config_changes,
    models_semantically_equal, normalize_model, scroll_to_id, strip_for_post, validate_changed,
    Category, ConfigEditor, FieldSchema, PendingEntries, SchemaKind, Toggle,
};
use crate::state::{storage_get, storage_set, use_app, Route};
use crate::ui::{icon, magnetic, magnetic_reset};
use leptos::prelude::*;
use serde_json::{json, Map, Value};

/// UI preferences: (settings key, localStorage key, default). Same
/// keys/defaults as the previous panel's SETTING_DEFS so switching panels
/// keeps every preference. `selectedBots` is deliberately not edited
/// here; it is preserved untouched in the settings map.
fn setting_defs() -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("defaultView", "settings:default-view", json!("bots")),
        (
            "notificationPosition",
            "settings:notification-position",
            json!("rightBottom"),
        ),
        ("nicknames", "settings:nicknames", json!(false)),
        ("gameName", "settings:game-name", json!(false)),
        (
            "displayCategories",
            "settings:display-categories",
            json!(true),
        ),
        ("timestamps", "settings:timestamps", json!(false)),
        ("tooltipDelay", "settings:tooltip-delay", json!(800)),
        (
            "orderDisabledBotsLast",
            "settings:orderDisabledBotsLast",
            json!(false),
        ),
        ("logInformation", "settings:logInformation", json!(13)),
        ("logTimestamp", "settings:logTimestamp", json!("timeOnlyEu")),
        (
            "orderBotsNumeric",
            "settings:orderBotsNumeric",
            json!(false),
        ),
    ]
}

fn ui_schema() -> Vec<FieldSchema> {
    let text = |pairs: &[(&str, &str)]| -> Vec<(String, Value)> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), json!(value)))
            .collect()
    };
    vec![
        FieldSchema::enumeration(
            "defaultView",
            "Default page",
            "Page opened by default.",
            text(&[
                ("Bots", "bots"),
                ("Console", "console"),
                ("Log", "log"),
                ("Config", "config"),
                ("Mass Editor", "mass-editor"),
                ("Last visited page", "_last-visited-page"),
            ]),
            json!("bots"),
        ),
        FieldSchema::enumeration(
            "notificationPosition",
            "Notification position",
            "Where notifications appear.",
            text(&[
                ("Left top", "leftTop"),
                ("Left bottom", "leftBottom"),
                ("Right top", "rightTop"),
                ("Right bottom", "rightBottom"),
                ("Center top", "centerTop"),
                ("Center bottom", "centerBottom"),
            ]),
            json!("rightBottom"),
        ),
        FieldSchema::boolean(
            "displayCategories",
            "Display categories",
            "Group config fields into categories.",
            true,
        ),
        FieldSchema::enumeration(
            "tooltipDelay",
            "Tooltip delay",
            "How fast tooltips appear.",
            vec![
                ("Instant".to_string(), json!(0)),
                ("Delayed (800ms)".to_string(), json!(800)),
                ("Hide tooltips".to_string(), json!(600_000)),
            ],
            json!(800),
        ),
        FieldSchema::boolean(
            "nicknames",
            "Nicknames",
            "Show Steam nicknames instead of bot names.",
            false,
        ),
        FieldSchema::boolean(
            "gameName",
            "Game names only",
            "Show game names only, without banners.",
            false,
        ),
        FieldSchema::boolean(
            "orderBotsNumeric",
            "Order bots numeric",
            "Sort bots by number instead of name.",
            false,
        ),
        FieldSchema::boolean(
            "orderDisabledBotsLast",
            "Order disabled bots last",
            "Show disabled bots last.",
            false,
        ),
        FieldSchema::boolean(
            "timestamps",
            "Timestamps",
            "Show timestamps in the Console.",
            false,
        ),
        FieldSchema::flag(
            "logInformation",
            "Log information",
            "Information shown on each log line.",
            vec![
                ("None".to_string(), 0),
                ("Time".to_string(), 1),
                ("Process".to_string(), 2),
                ("Level".to_string(), 4),
                ("Logger".to_string(), 8),
                ("All".to_string(), 15),
            ],
            13,
        ),
        FieldSchema::enumeration(
            "logTimestamp",
            "Timestamp format",
            "Log timestamp format.",
            text(&[
                ("HH:MM:SS", "timeOnlyEu"),
                ("Display time in your locale format", "timeOnlyLocale"),
                ("HH:MM:SS PM/AM", "timeOnlyUs"),
                ("DD.MM.YY HH:MM:SS", "timeDateEu"),
                ("Display date and time in your locale format", "timeDateLocale"),
                ("MM/DD/YY HH:MM:SS PM/AM", "timeDateUs"),
            ]),
            json!("timeOnlyEu"),
        ),
    ]
}

fn ui_categories() -> Vec<Category> {
    let cat = |name: &str, description: &str, fields: &[&str]| Category {
        name: name.to_string(),
        description: description.to_string(),
        fields: fields.iter().map(|f| f.to_string()).collect(),
    };
    vec![
        cat(
            "General",
            "General panel settings.",
            &[
                "defaultView",
                "notificationPosition",
                "displayCategories",
                "tooltipDelay",
            ],
        ),
        cat(
            "Bots",
            "Bot card labels and order.",
            &[
                "nicknames",
                "gameName",
                "orderBotsNumeric",
                "orderDisabledBotsLast",
            ],
        ),
        cat("Console", "Console settings.", &["timestamps"]),
        cat(
            "Log",
            "Log page settings.",
            &["logInformation", "logTimestamp"],
        ),
    ]
}

/// Initial UI model: server-synced settings map first, then the
/// per-key localStorage copies, then defaults. (The foundation does
/// not hydrate `app.settings` from localStorage at startup, so the
/// local copies are read here directly.)
fn initial_ui_model(app: crate::state::AppState) -> Value {
    let mut object = Map::new();
    for (key, storage_key, default) in setting_defs() {
        let mut value = app
            .settings
            .with_untracked(|settings| settings.get(key).cloned())
            .or_else(|| storage_get(storage_key))
            .filter(|value| {
                // Only trust a stored value of the default's type.
                std::mem::discriminant(value) == std::mem::discriminant(&default)
            })
            .unwrap_or_else(|| default.clone());
        if key == "defaultView" && matches!(value.as_str(), Some("xrf-config") | Some("ui-config"))
        {
            value = json!("config");
        }
        // The Commands grid moved into the Console help drawer;
        // stored defaultView=commands now means the Console.
        if key == "defaultView" && value.as_str() == Some("commands") {
            value = json!("console");
        }
        // Malformed stored values (unknown enum option) fall back
        // to the default instead of being re-saved forever.
        let valid = match key {
            "defaultView" => matches!(
                value.as_str(),
                Some("bots" | "console" | "log" | "config" | "mass-editor" | "_last-visited-page")
            ),
            "notificationPosition" => matches!(
                value.as_str(),
                Some(
                    "leftTop"
                        | "leftBottom"
                        | "rightTop"
                        | "rightBottom"
                        | "centerTop"
                        | "centerBottom"
                )
            ),
            "tooltipDelay" => matches!(value.as_i64(), Some(0 | 800 | 600_000)),
            "logInformation" => value.as_i64().is_some_and(|n| (0..=15).contains(&n)),
            "logTimestamp" => matches!(
                value.as_str(),
                Some(
                    "timeOnlyEu"
                        | "timeOnlyLocale"
                        | "timeOnlyUs"
                        | "timeDateEu"
                        | "timeDateLocale"
                        | "timeDateUs"
                )
            ),
            _ => true,
        };
        if !valid {
            value = default;
        }
        object.insert(key.to_string(), value);
    }
    Value::Object(object)
}

const ACCENT_SWATCHES: [(&str, &str); 8] = [
    ("Orange", "#e86a2c"),
    ("Green", "#22c55e"),
    ("Blue", "#3b82f6"),
    ("Purple", "#8b5cf6"),
    ("Pink", "#ec4899"),
    ("Red", "#ef4444"),
    ("Teal", "#14b8a6"),
    ("Gold", "#d97706"),
];

/// Parse an `ipc/bans` response: a JSON array of IP strings.
/// Anything else is malformed (an error), never an empty list.
fn parse_bans(response: &Value) -> Result<Vec<String>, String> {
    match response.as_array() {
        Some(items) if items.iter().all(|item| item.is_string()) => Ok(items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect()),
        _ => Err("The IP ban list response was malformed.".to_string()),
    }
}

#[component]
pub fn ConfigPage() -> impl IntoView {
    let app = use_app();

    // XRF global config section.
    let xrf_model = RwSignal::new(Value::Object(Map::new()));
    let xrf_snapshot = RwSignal::new(Value::Null);
    let xrf_schema = RwSignal::new(Vec::<FieldSchema>::new());
    let xrf_loading = RwSignal::new(true);
    let xrf_error = RwSignal::new(String::new());
    let xrf_loaded = RwSignal::new(false);
    let xrf_editor_key = RwSignal::new(0u64);
    let xrf_load_key = RwSignal::new(0u64);
    let xrf_conflict = RwSignal::new(false);

    // UI settings section.
    let ui_model = RwSignal::new(initial_ui_model(app));
    let ui_snapshot = RwSignal::new(ui_model.get_untracked());
    // IP bans section.
    let bans = RwSignal::new(Vec::<String>::new());
    let bans_loading = RwSignal::new(true);
    let bans_error = RwSignal::new(String::new());
    let bans_generation = StoredValue::new(0u64);
    // Un-added list/dictionary entry text counts as unsaved.
    let pending = PendingEntries::new();
    let bans_visible = RwSignal::new(100usize);
    let bans_removing = RwSignal::new(Option::<String>::None);
    let bans_confirm_all = RwSignal::new(false);

    let saving = RwSignal::new(false);
    let active_tab = RwSignal::new("config-section-xrf".to_string());

    let dirty_memo = Memo::new(move |_| {
        (xrf_loaded.get()
            && xrf_model.with(|model| {
                xrf_snapshot.with(|snapshot| {
                    xrf_schema.with(|schema| !models_semantically_equal(model, snapshot, schema))
                })
            }))
            || ui_model.with(|model| {
                ui_snapshot
                    .with(|snapshot| !models_semantically_equal(model, snapshot, &ui_schema()))
            })
            || pending.any()
    });
    let dirty = move || dirty_memo.get();
    Effect::new(move |_| app.set_unsaved(dirty_memo.get()));
    on_cleanup(move || app.set_unsaved(false));
    // displayCategories is frozen at mount (untracked): neither
    // toggling the UI draft nor an async preferences fetch
    // landing later may regroup/remount both editors (losing
    // field buffers, pending entry text and focus). It updates
    // only when Save actually applies the UI settings.
    let display_categories = RwSignal::new(
        ui_model
            .get_untracked()
            .get("displayCategories")
            .and_then(Value::as_bool)
            .unwrap_or(true),
    );
    // Rebase the UI draft onto app.settings whenever they change
    // underneath us (async fetch_preferences landing, another
    // tab/client sync) — but only while the UI section itself is
    // clean, so a local draft is never clobbered. Without this,
    // Save would re-apply (and re-post, with a fresh timestamp)
    // the stale mount-time values over the newer ones.
    Effect::new(move |_| {
        app.settings.with(|_| ());
        if ui_model.get_untracked() == ui_snapshot.get_untracked() {
            let rebased = initial_ui_model(app);
            if rebased != ui_model.get_untracked() {
                ui_model.set(rebased.clone());
                ui_snapshot.set(rebased);
            }
        }
    });

    let xrf_load_generation = StoredValue::new(0u64);
    Effect::new(move |_| {
        let _ = xrf_load_key.get();
        let generation = xrf_load_generation.get_value() + 1;
        xrf_load_generation.set_value(generation);
        xrf_loading.set(true);
        xrf_loaded.set(false);
        xrf_error.set(String::new());
        xrf_conflict.set(false);
        leptos::task::spawn_local(async move {
            let schema_result = load_schema(SchemaKind::Global).await;
            let config_result = if api::mock_mode() {
                Ok(json!({ "GlobalConfig": app.xrf.get_untracked().global_config }))
            } else {
                api::get_with_timeout("xrf", 30_000).await
            };
            if xrf_load_generation.try_get_value() != Some(generation) {
                return;
            }
            match (schema_result, config_result) {
                (Ok(fields), Ok(response)) => {
                    // Malformed payload must not become an empty
                    // model whose save overwrites the real config.
                    let Some(mut config) = response
                        .get("GlobalConfig")
                        .filter(|config| config.is_object())
                        .cloned()
                    else {
                        let message = "The XRF config response was malformed.".to_string();
                        xrf_error.set(message.clone());
                        app.err(message);
                        xrf_loading.set(false);
                        return;
                    };
                    normalize_model(&mut config, &fields);
                    // Categorisation is decided at render time
                    // from the frozen displayCategories value
                    // (schema sorted there when uncategorised),
                    // so the two can never disagree.
                    xrf_schema.set(fields);
                    xrf_snapshot.set(config.clone());
                    xrf_model.set(config);
                    xrf_editor_key.update(|key| *key += 1);
                    xrf_loaded.set(true);
                }
                (Err(message), _) => {
                    xrf_error.set(message.clone());
                    app.err(message);
                }
                (_, Err(err)) => {
                    xrf_error.set(err.message.clone());
                    app.err(err.message);
                }
            }
            xrf_loading.set(false);
        });
    });

    let refresh_bans = move || {
        // Generation guard: a slower earlier refresh (or one
        // started before a removal) must never overwrite a newer
        // list or clear a newer error/loading state.
        // try_*: a removal finishing after the page unmounted
        // calls this with disposed signals — that must be a
        // no-op, not a panic.
        let Some(generation) = bans_generation.try_update_value(|generation| {
            *generation += 1;
            *generation
        }) else {
            return;
        };
        if api::mock_mode() {
            let _ = bans.try_set(Vec::new());
            let _ = bans_error.try_set(String::new());
            let _ = bans_loading.try_set(false);
            return;
        }
        if bans_loading.try_get_untracked().is_none() {
            return;
        }
        bans_loading.set(true);
        leptos::task::spawn_local(async move {
            let outcome = match api::get_with_timeout("ipc/bans", 30_000).await {
                Ok(response) => parse_bans(&response),
                Err(err) => Err(err.message),
            };
            if bans_generation.try_get_value() != Some(generation) {
                return;
            }
            match outcome {
                Ok(list) => {
                    let _ = bans.try_set(list);
                    let _ = bans_error.try_set(String::new());
                }
                Err(message) => {
                    // Keep the last known list (labelled stale in
                    // the view); with no list yet this is a plain
                    // error state, distinct from "no banned IPs".
                    let _ = bans_error.try_set(message.clone());
                    app.err(message);
                }
            }
            let _ = bans_loading.try_set(false);
        });
    };
    refresh_bans();

    let remove_ban = move |ip: Option<String>| {
        if bans_removing.get_untracked().is_some() {
            return;
        }
        bans_removing.set(Some(ip.clone().unwrap_or_default()));
        leptos::task::spawn_local(async move {
            let path = match &ip {
                Some(ip) => format!("ipc/bans/{}", api::encode(ip)),
                None => "ipc/bans".to_string(),
            };
            match api::del_with_timeout(&path, 30_000).await {
                Ok(_) => {
                    app.ok(match &ip {
                        Some(ip) => format!("Removed banned IP: {ip}"),
                        None => "Removed all banned IPs".to_string(),
                    });
                    let _ = bans_confirm_all.try_set(false);
                    refresh_bans();
                }
                Err(err) => app.err(err.message),
            }
            let _ = bans_removing.try_set(None);
        });
    };

    let apply_ui_settings = move || {
        // Only when the UI section actually changed: applying a
        // stale-but-clean draft would overwrite newer settings
        // (async fetch / another client) and bump the sync
        // timestamp so the stale copy wins everywhere.
        if ui_model.get_untracked() == ui_snapshot.get_untracked() {
            return;
        }
        let model = ui_model.get_untracked();
        // Timestamp first so cross-tab/server sync sees the new
        // updated-at with the values, not after them.
        storage_set("settings:updated-at", &json!(js_sys::Date::now()));
        for (key, storage_key, default) in setting_defs() {
            let value = model.get(key).cloned().unwrap_or(default);
            storage_set(storage_key, &value);
            app.settings.update(|settings| {
                settings.insert(key.to_string(), value);
            });
        }
        // Preserve settings this page does not edit (selectedBots)
        // in the posted snapshot even if the foundation never
        // hydrated them into app.settings.
        if app
            .settings
            .with_untracked(|settings| !settings.contains_key("selectedBots"))
        {
            if let Some(selected) = storage_get("settings:selected-bots") {
                app.settings.update(|settings| {
                    settings.insert("selectedBots".to_string(), selected);
                });
            }
        }
        app.post_preferences();
        // The frozen categorisation updates only now that Save
        // has applied the setting (and only if it changed, so
        // the editors do not remount on every save).
        let categorized = model
            .get("displayCategories")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if display_categories.get_untracked() != categorized {
            display_categories.set(categorized);
        }
        ui_snapshot.set(model);
    };

    let on_save = move |_| {
        if saving.get_untracked() {
            return;
        }
        if pending.any() {
            // Un-added entry text is not in either model: saving
            // would silently drop it behind a success toast.
            app.err(
                "You typed a list entry but did not add it. Press Add on that field, or clear the text, then Save.",
            );
            return;
        }
        if xrf_loading.get_untracked() {
            // The XRF section has not loaded yet: saving now
            // could only apply UI settings while claiming
            // "Settings saved!" for the whole page.
            app.err("XRF config is still loading — wait for it, then Save.");
            return;
        }
        // Validate everything before applying anything: a bad
        // XRF value must not leave UI settings half-saved behind
        // an error toast.
        // Changed fields only: unchanged legacy values (in the
        // XRF file or stored UI settings) never block a save.
        let ui_errors = validate_changed(
            &ui_model.get_untracked(),
            &ui_snapshot.get_untracked(),
            &ui_schema(),
        );
        if !ui_errors.is_empty() {
            app.err(format!(
                "Some UI settings are invalid. ({})",
                ui_errors.join("; ")
            ));
            return;
        }
        if xrf_loaded.get_untracked() {
            let ours = xrf_model.get_untracked();
            let errors = validate_changed(
                &ours,
                &xrf_snapshot.get_untracked(),
                &xrf_schema.get_untracked(),
            );
            if !errors.is_empty() {
                app.err(format!(
                    "Some values are invalid. Fix the highlighted fields and try again. ({})",
                    errors.join("; ")
                ));
                return;
            }
        }
        apply_ui_settings();
        if api::mock_mode() {
            app.info("Mock mode — UI settings applied locally, nothing was sent.");
            return;
        }

        if !xrf_loaded.get_untracked() {
            app.ok("Settings saved!");
            if !xrf_error.get_untracked().is_empty() {
                app.err("XRF config was not saved because it failed to load.");
            }
            return;
        }
        let mut ours = xrf_model.get_untracked();
        if models_semantically_equal(
            &ours,
            &xrf_snapshot.get_untracked(),
            &xrf_schema.get_untracked(),
        ) {
            app.ok("Settings saved!");
            return;
        }
        saving.set(true);
        leptos::task::spawn_local(async move {
            let outcome = save_global(
                app,
                &mut ours,
                xrf_model,
                xrf_snapshot.get_untracked(),
                xrf_schema.get_untracked(),
                xrf_editor_key,
            )
            .await;
            let _ = saving.try_set(false);
            match outcome {
                GlobalOutcome::NoChanges => {
                    // Rebase to the submitted model (ours), not
                    // the live one: edits during save stay dirty.
                    let _ = xrf_snapshot.try_set(ours.clone());
                    let _ = xrf_conflict.try_set(false);
                    app.ok("Settings saved!");
                }
                GlobalOutcome::Conflict(fields) => {
                    app.err(format!(
                        "XRF config was changed elsewhere ({}). Reload it to see the current values; your XRF edits will be discarded. UI settings were saved.",
                        fields.join(", ")
                    ));
                    let _ = xrf_conflict.try_set(true);
                }
                GlobalOutcome::Saved {
                    password_changed,
                    password_cleared,
                } => {
                    let _ = xrf_snapshot.try_set(ours.clone());
                    let _ = xrf_conflict.try_set(false);
                    app.refresh_xrf().await;
                    app.ok(if password_cleared {
                        "Settings and XRF config saved! The IPC password was cleared — the panel now only answers local requests."
                    } else if password_changed {
                        "Settings and XRF config saved! The new IPC password is active now. Some other changes may need a restart to apply."
                    } else {
                        "Settings and XRF config saved! Some changes may need a restart to apply."
                    });
                }
                GlobalOutcome::Failed(message) => {
                    app.err(format!("XRF config was not saved: {message}"));
                }
            }
        });
    };

    let tabs: Vec<(&str, &str)> = vec![
        ("config-section-xrf", "XRF Config"),
        ("config-section-bans", "IP Bans"),
        ("config-section-ui", "UI Config"),
    ];

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page">
                    <h1 class="page__title">"Configuration"</h1>
                    <p class="page__subtitle">
                        "Global settings for the farm. Changes apply when you save."
                        {move || dirty().then(|| view! {
                            <span style="color:var(--accent-text);font-weight:700">
                                " ● Unsaved changes"
                            </span>
                        })}
                    </p>

                    <nav class="tabs" aria-label="Sections">
                        {tabs.into_iter().map(|(id, label)| {
                            let id_click = id.to_string();
                            let id_class = id.to_string();
                            view! {
                                <button
                                    type="button"
                                    class=move || if active_tab.get() == id_class {
                                        "active"
                                    } else {
                                        ""
                                    }
                                    on:click=move |_| {
                                        active_tab.set(id_click.clone());
                                        scroll_to_id(&id_click);
                                    }
                                >
                                    {label}
                                </button>
                            }
                        }).collect_view()}
                    </nav>

                    <section
                        id="config-section-xrf"
                        aria-label="XRF Config"
                        style="scroll-margin-top:8.5rem"
                    >
                        <p class="page__subtitle">
                            "Saving the XRF config may restart XRFarm for some changes. "
                            "A new IPC password takes effect immediately, without a restart."
                        </p>
                        {move || if xrf_loading.get() {
                            view! {
                                <p class="empty-note">{icon("spinner")}" Loading…"</p>
                            }.into_any()
                        } else if !xrf_error.get().is_empty() {
                            view! {
                                <div class="card">
                                    <p class="empty-note">
                                        {format!(
                                            "Could not load this config: {}",
                                            xrf_error.get()
                                        )}
                                    </p>
                                    <div style="text-align:center">
                                        <button
                                            type="button"
                                            class="button"
                                            on:click=move |_| {
                                                xrf_load_key.update(|key| *key += 1)
                                            }
                                        >
                                            "Retry"
                                        </button>
                                    </div>
                                </div>
                            }.into_any()
                        } else {
                            view! {
                                {move || xrf_conflict.get().then(|| view! {
                                    <div class="card" role="alertdialog" aria-label="Config conflict">
                                        <p style="margin:0 0 1em">
                                            "The XRF config changed elsewhere. Reload it and discard your XRF edits?"
                                        </p>
                                        <div style="display:flex;gap:.6rem;justify-content:flex-end">
                                            <button
                                                type="button"
                                                class="button button--ghost"
                                                on:click=move |_| xrf_conflict.set(false)
                                            >
                                                "Keep editing"
                                            </button>
                                            <button
                                                type="button"
                                                class="button button--danger"
                                                on:click=move |_| {
                                                    xrf_load_key.update(|key| *key += 1)
                                                }
                                            >
                                                "Reload"
                                            </button>
                                        </div>
                                    </div>
                                })}
                                {move || {
                                    let _key = xrf_editor_key.get();
                                    let categorized = display_categories.get();
                                    // Consistent with the frozen
                                    // value: categorised groups in
                                    // category order, uncategorised
                                    // one alphabetical list.
                                    let mut schema = xrf_schema.get_untracked();
                                    if !categorized {
                                        schema.sort_by(|a, b| a.param_name.cmp(&b.param_name));
                                    }
                                    view! {
                                        <ConfigEditor
                                            model=xrf_model
                                            snapshot=xrf_snapshot
                                            pending=pending
                                            schema=schema
                                            categories=if categorized {
                                                global_categories()
                                            } else {
                                                Vec::new()
                                            }
                                            id_prefix="xrf"
                                            on_change=None
                                        />
                                    }
                                }}
                                <div style="text-align:center;margin:1em 0">
                                    <button
                                        type="button"
                                        class="button button--ghost"
                                        disabled=move || !xrf_loaded.get()
                                        on:click=move |_| {
                                            download_config(&xrf_model.get_untracked(), "XRF")
                                        }
                                    >
                                        {icon("download")}" Download raw config file"
                                    </button>
                                </div>
                            }.into_any()
                        }}
                    </section>

                    <section
                        id="config-section-bans"
                        aria-label="IP Bans"
                        style="scroll-margin-top:8.5rem"
                    >
                        <div class="card">
                            <h3 class="card__title">"IP Bans"</h3>
                            <p class="card__desc">"IP addresses blocked from the panel"</p>
                            <div style="display:flex;gap:.6rem;justify-content:center;margin-bottom:1em;flex-wrap:wrap">
                                <button
                                    type="button"
                                    class="button button--ghost button--small"
                                    disabled=move || bans_loading.get()
                                    on:click=move |_| refresh_bans()
                                >
                                    {move || if bans_loading.get() {
                                        view! { <span>{icon("spinner")}</span> }.into_any()
                                    } else {
                                        view! { <span>"Refresh"</span> }.into_any()
                                    }}
                                </button>
                                {move || (!bans.get().is_empty()).then(|| {
                                    if bans_confirm_all.get() {
                                        view! {
                                            <button
                                                type="button"
                                                class="button button--danger button--small"
                                                disabled=move || bans_removing.get().is_some()
                                                on:click=move |_| remove_ban(None)
                                            >
                                                {format!(
                                                    "Confirm: remove all {} banned IPs?",
                                                    bans.get_untracked().len()
                                                )}
                                            </button>
                                            <button
                                                type="button"
                                                class="button button--ghost button--small"
                                                on:click=move |_| bans_confirm_all.set(false)
                                            >
                                                "Cancel"
                                            </button>
                                        }.into_any()
                                    } else {
                                        view! {
                                            <button
                                                type="button"
                                                class="button button--small"
                                                on:click=move |_| bans_confirm_all.set(true)
                                            >
                                                "Remove all bans"
                                            </button>
                                        }.into_any()
                                    }
                                })}
                            </div>
                            {move || if bans_loading.get() && bans.get().is_empty()
                                && bans_error.get().is_empty()
                            {
                                view! {
                                    <p class="empty-note">{icon("spinner")}" Loading…"</p>
                                }.into_any()
                            } else if bans.get().is_empty() && !bans_error.get().is_empty() {
                                // Error, not empty: never claim there
                                // are no bans when the list failed
                                // to load.
                                view! {
                                    <div>
                                        <p class="empty-note">
                                            {format!(
                                                "Could not load the IP ban list: {}",
                                                bans_error.get()
                                            )}
                                        </p>
                                        <div style="text-align:center">
                                            <button
                                                type="button"
                                                class="button"
                                                disabled=move || bans_loading.get()
                                                on:click=move |_| refresh_bans()
                                            >
                                                "Retry"
                                            </button>
                                        </div>
                                    </div>
                                }.into_any()
                            } else if bans.get().is_empty() {
                                view! {
                                    <p class="empty-note">"✓ No banned IPs to show"</p>
                                }.into_any()
                            } else {
                                view! {
                                    <div>
                                        {move || (!bans_error.get().is_empty()).then(|| view! {
                                            <p class="empty-note" role="status">
                                                {format!(
                                                    "Showing the last known list; refreshing it failed: {}",
                                                    bans_error.get()
                                                )}
                                            </p>
                                            <div style="text-align:center;margin-bottom:1em">
                                                <button
                                                    type="button"
                                                    class="button button--ghost button--small"
                                                    disabled=move || bans_loading.get()
                                                    on:click=move |_| refresh_bans()
                                                >
                                                    "Retry"
                                                </button>
                                            </div>
                                        })}
                                        {move || bans_loading.get().then(|| view! {
                                            <p class="empty-note" role="status">
                                                {icon("spinner")}" Refreshing…"
                                            </p>
                                        })}
                                        {move || bans.get().into_iter()
                                            .take(bans_visible.get())
                                            .map(|ip| {
                                                let ip_remove = ip.clone();
                                                let ip_busy = ip.clone();
                                                view! {
                                                    <div class="ban-row">
                                                        <span style="font-weight:600">{ip}</span>
                                                        <button
                                                            type="button"
                                                            class="button button--ghost button--small"
                                                            aria-label="Remove ban"
                                                            disabled=move || bans_removing.get().is_some()
                                                            on:click=move |_| {
                                                                remove_ban(Some(ip_remove.clone()))
                                                            }
                                                        >
                                                            {move || if bans_removing.get().as_deref()
                                                                == Some(ip_busy.as_str())
                                                            {
                                                                view! { <span>{icon("spinner")}</span> }
                                                                    .into_any()
                                                            } else {
                                                                view! { <span>{icon("trash")}</span> }
                                                                    .into_any()
                                                            }}
                                                        </button>
                                                    </div>
                                                }
                                            }).collect_view()}
                                        {move || (bans.get().len() > bans_visible.get()).then(|| view! {
                                            <div style="text-align:center;margin-top:1em">
                                                <button
                                                    type="button"
                                                    class="button button--ghost"
                                                    on:click=move |_| {
                                                        bans_visible.update(|limit| *limit += 100)
                                                    }
                                                >
                                                    {format!(
                                                        "Show {} more",
                                                        bans.get_untracked().len()
                                                            - bans_visible.get_untracked()
                                                    )}
                                                </button>
                                            </div>
                                        })}
                                    </div>
                                }.into_any()
                            }}
                        </div>
                    </section>

                    <section
                        id="config-section-ui"
                        aria-label="UI Config"
                        style="scroll-margin-top:8.5rem"
                    >
                        <div class="card">
                            <h3 class="card__title">"Theme"</h3>
                            <p class="card__desc">
                                "Accent color for highlights and effects."
                            </p>
                            <div class="field">
                                <span class="field__label">"Dark mode"</span>
                                <Toggle
                                    checked=Signal::derive(move || app.dark.get())
                                    label="Dark mode"
                                    on_toggle=Callback::new(move |dark: bool| app.set_dark(dark))
                                />
                            </div>
                            <div class="field">
                                <span class="field__label">"Accent"</span>
                                <div class="swatches">
                                    {ACCENT_SWATCHES.into_iter().map(|(name, hex)| {
                                        view! {
                                            <button
                                                type="button"
                                                title=name
                                                aria-label=name
                                                aria-pressed=move || {
                                                    if app.accent.get().eq_ignore_ascii_case(hex) {
                                                        "true"
                                                    } else {
                                                        "false"
                                                    }
                                                }
                                                class=move || if app.accent.get()
                                                    .eq_ignore_ascii_case(hex)
                                                {
                                                    "swatch swatch--active"
                                                } else {
                                                    "swatch"
                                                }
                                                style=format!(
                                                    "background:{hex};color:#fff;font-weight:800"
                                                )
                                                on:click=move |_| app.set_accent(hex.to_string())
                                            >
                                                {move || app.accent.get()
                                                    .eq_ignore_ascii_case(hex)
                                                    .then(|| "✔")}
                                            </button>
                                        }
                                    }).collect_view()}
                                    <label
                                        style="align-items:center;cursor:pointer;display:flex;font-size:.9em;font-weight:600;gap:.6rem"
                                    >
                                        <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true"
                                            type="color"
                                            style="background:none;border:0;cursor:pointer;height:40px;padding:0;width:40px"
                                            prop:value=move || app.accent.get()
                                            on:input=move |ev| {
                                                app.set_accent(event_target_value(&ev))
                                            }
                                        />
                                        "Custom"
                                    </label>
                                </div>
                            </div>
                        </div>

                        {move || {
                            let categorized = display_categories.get();
                            let mut schema = ui_schema();
                            if !categorized {
                                schema.sort_by(|a, b| a.param_name.cmp(&b.param_name));
                            }
                            view! {
                                <ConfigEditor
                                    model=ui_model
                                    snapshot=ui_snapshot
                                    pending=pending
                                    schema=schema
                                    categories=if categorized {
                                        ui_categories()
                                    } else {
                                        Vec::new()
                                    }
                                    id_prefix="ui"
                                    on_change=None
                                />
                            }
                        }}
                    </section>

                    <section aria-label="Tools" style="margin-top:1.5rem">
                        <div class="card">
                            <h2 class="card__title">"Tools"</h2>
                            <p class="page__subtitle">
                                "For editing config files on the server only."
                            </p>
                            <div style="display:flex;flex-wrap:wrap;gap:.6rem;justify-content:center">
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| app.navigate(Route::PasswordEncrypt)>
                                    "Password Encrypt"
                                </button>
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| app.navigate(Route::IpcHash)>
                                    "IPC Hash"
                                </button>
                            </div>
                        </div>
                    </section>
                </div>
            </main>

            <button
                type="button"
                class="button floating-save"
                data-magnetic-base="translateX(-50%)"
                disabled=move || saving.get() || xrf_loading.get()
                on:pointermove=move |ev| magnetic(&ev)
                on:pointerleave=move |ev| magnetic_reset(&ev)
                on:click=on_save
            >
                {move || if saving.get() || xrf_loading.get() {
                    view! { <span>{icon("spinner")}</span> }.into_any()
                } else {
                    view! { <span>"Save"</span> }.into_any()
                }}
            </button>
        </div>
    }
}

enum GlobalOutcome {
    NoChanges,
    Conflict(Vec<String>),
    Saved {
        password_changed: bool,
        password_cleared: bool,
    },
    Failed(String),
}

/// Fetch-current, three-way merge on conflict, post the global
/// config. A newly typed IPC password takes effect on the server as
/// soon as the save lands, so the in-memory panel password is
/// updated to match instead of logging the user out.
async fn save_global(
    app: crate::state::AppState,
    ours: &mut Value,
    model: RwSignal<Value>,
    snapshot: Value,
    schema: Vec<FieldSchema>,
    editor_key: RwSignal<u64>,
) -> GlobalOutcome {
    let current_response = match api::get_with_timeout("xrf", 30_000).await {
        Ok(response) => response,
        Err(err) => return GlobalOutcome::Failed(err.message),
    };
    let Some(mut current) = current_response
        .get("GlobalConfig")
        .filter(|config| config.is_object())
        .cloned()
    else {
        return GlobalOutcome::Failed(
            "The XRF config response was malformed; nothing was saved.".to_string(),
        );
    };
    normalize_model(&mut current, &schema);

    if models_semantically_equal(ours, &current, &schema) {
        return GlobalOutcome::NoChanges;
    }
    let base = snapshot;
    if base != current {
        let (merged, conflicts) = merge_config_changes(&base, ours, &current, &schema);
        if !conflicts.is_empty() {
            return GlobalOutcome::Conflict(conflicts);
        }
        *ours = merged;
        let _ = model.try_set(ours.clone());
        let _ = editor_key.try_update(|key| *key += 1);
        app.info("XRF config changed elsewhere; your edits were merged in.");
        if models_semantically_equal(ours, &current, &schema) {
            return GlobalOutcome::NoChanges;
        }
    }

    // An invalid LicenseID already in the file is hidden from the
    // editor and must not block every save invisibly: drop the
    // unchanged invalid value from the post (server regenerates /
    // ignores it), mirroring the previous panel.
    let mut posted = strip_for_post(ours);
    if let Some(object) = posted.as_object_mut() {
        let invalid_license = object
            .get("LicenseID")
            .and_then(Value::as_str)
            .map(|license| {
                let hex: String = license.chars().filter(|c| *c != '-').collect();
                !(hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit()))
            })
            .unwrap_or(false);
        if invalid_license {
            if object.get("LicenseID") == current.get("LicenseID") {
                object.remove("LicenseID");
            } else {
                return GlobalOutcome::Failed(
                    "LicenseID is not a valid GUID; the config was not saved.".to_string(),
                );
            }
        }
    }

    let new_password = ours
        .get("IPCPassword")
        .and_then(Value::as_str)
        .filter(|password| !password.is_empty())
        .filter(|password| Some(*password) != base.get("IPCPassword").and_then(Value::as_str))
        .map(str::to_string);

    if let Err(err) = api::post_with_timeout(
        "xrf",
        json!({ "globalConfig": posted }),
        api::ACTION_TIMEOUT_MS,
    )
    .await
    {
        return GlobalOutcome::Failed(err.message);
    }
    // Clearing the IPC password must clear the client header
    // too, or every later request 401s with the old password.
    let password_cleared = ours.get("IPCPassword").and_then(Value::as_str) == Some("")
        && base
            .get("IPCPassword")
            .and_then(Value::as_str)
            .is_some_and(|password| !password.is_empty());
    let password_changed = new_password.is_some() || password_cleared;
    if password_cleared {
        api::set_password(None);
        api::delete_session().await;
    } else if let Some(password) = new_password {
        api::set_password(Some(password));
        // The password change revoked every persistent session
        // (including this browser's); mint a fresh one under the
        // new password so the owner is not logged out by their
        // own rotation.
        api::create_session().await;
    }
    GlobalOutcome::Saved {
        password_changed,
        password_cleared,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bans_distinguishes_error_from_empty() {
        assert_eq!(parse_bans(&json!([])).unwrap(), Vec::<String>::new());
        assert_eq!(
            parse_bans(&json!(["203.0.113.7"])).unwrap(),
            vec!["203.0.113.7".to_string()]
        );
        assert!(parse_bans(&json!({})).is_err());
        assert!(parse_bans(&json!([42])).is_err());
        assert!(parse_bans(&Value::Null).is_err());
    }
}
