//! Bot config modal: schema-driven editor over the Bots page with a
//! floating Save + Copy pair, a static raw-config download at the
//! form bottom, rename-on-save and an unsaved-changes guard.

use crate::api;
use crate::pages::bots::BotAvatar;
use crate::pages::config_editor::{
    bot_categories, category_slug, download_config, load_schema, merge_config_changes,
    models_semantically_equal, name_field, normalize_model, scroll_to_id, strip_for_post,
    validate_changed, Category, ConfigEditor, FieldSchema, PendingEntries, SchemaKind,
};
use crate::state::{use_app, Route};
use crate::ui::{icon, magnetic, magnetic_reset, Modal};
use leptos::prelude::*;
use serde_json::{json, Map, Value};

/// Mirror of the previous panel's bot-name rules (the server enforces the
/// same on create/rename): names become a route segment, a
/// comma-joined API target, a command target and a config file name.
fn bot_name_error(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        return Some("empty");
    }
    if name != name.trim() || name.chars().count() > 64 {
        return Some("invalid");
    }
    if name.eq_ignore_ascii_case("xrf") || name.eq_ignore_ascii_case("new") {
        return Some("reserved");
    }
    if name == "." || name == ".." || name.ends_with('.') {
        return Some("invalid");
    }
    if name.starts_with('@') || name.starts_with('!') {
        return Some("invalid");
    }
    if name.chars().any(|c| {
        matches!(
            c,
            '/' | '\\' | ',' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '#' | '%' | ';'
        ) || c.is_control()
    }) {
        return Some("invalid");
    }
    None
}

/// This bot's config from a `bot/{name}` response, exact key
/// only. A missing entry (deleted/renamed bot, stale deep link)
/// is an error state — never fall back to another bot's config,
/// which Save would then write over this bot.
fn exact_config(response: &Value, name: &str) -> Option<Value> {
    response
        .get(name)
        .and_then(|bot| bot.get("BotConfig"))
        .filter(|config| config.is_object())
        .cloned()
}

fn not_found(name: &str) -> String {
    format!("Bot \"{name}\" was not found. It may have been deleted or renamed.")
}

#[derive(Clone, PartialEq)]
enum ConfigView {
    Loading,
    Error(String),
    Ready,
}

#[component]
pub fn BotConfigPage(name: String) -> impl IntoView {
    let app = use_app();
    let bot_name = StoredValue::new(name.clone());

    let model = RwSignal::new(Value::Object(Map::new()));
    let snapshot = RwSignal::new(Value::Null);
    let schema = RwSignal::new(Vec::<FieldSchema>::new());
    let categories = RwSignal::new(Vec::<Category>::new());
    let loading = RwSignal::new(true);
    let load_error = RwSignal::new(String::new());
    let loaded = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let editor_key = RwSignal::new(0u64);
    let load_key = RwSignal::new(0u64);
    let active_tab = RwSignal::new(String::new());
    // Reload-after-conflict awaiting confirmation. Leaving the
    // page (close/copy) is guarded once by the global unsaved
    // dialog on navigate; no inline leave prompt here.
    let pending_reload = RwSignal::new(false);
    // Un-added list/dictionary entry text counts as unsaved.
    let pending = PendingEntries::new();
    // While a rename save is in flight the editor is locked:
    // editing (or leaving) mid-rename could act on a stale bot
    // identity once the rename lands. Non-rename saves do not
    // lock; edits during those stay dirty as before.
    let rename_lock = RwSignal::new(false);

    // Memos gate the modal subtrees: model changes on every
    // keystroke and the bot list on every poll, so raw-signal
    // subscriptions would remount the header/editor constantly.
    let dirty = Memo::new(move |_| {
        (loaded.get()
            && model.with(|model| {
                snapshot.with(|snapshot| {
                    schema.with(|schema| !models_semantically_equal(model, snapshot, schema))
                })
            }))
            || pending.any()
    });
    Effect::new(move |_| app.set_unsaved(dirty.get()));
    on_cleanup(move || app.set_unsaved(false));
    let profile_status = Memo::new(move |_| {
        app.bot(&bot_name.get_value())
            .map(|bot| bot.status_text())
            .unwrap_or_default()
    });
    let view_state = Memo::new(move |_| {
        if loading.get() {
            ConfigView::Loading
        } else if load_error.with(|message| !message.is_empty()) {
            ConfigView::Error(load_error.get())
        } else {
            ConfigView::Ready
        }
    });
    let load_generation = StoredValue::new(0u64);

    // Load (and reload) the schema + current bot config. The model
    // carries a synthetic `Name` key for the rename field; it is
    // stripped again before posting/downloading.
    Effect::new(move |_| {
        let _ = load_key.get();
        let name = bot_name.get_value();
        loading.set(true);
        loaded.set(false);
        load_error.set(String::new());
        pending_reload.set(false);
        let generation = load_generation.get_value() + 1;
        load_generation.set_value(generation);
        leptos::task::spawn_local(async move {
            let display_categories = app.settings.with_untracked(|settings| {
                settings
                    .get("displayCategories")
                    .and_then(Value::as_bool)
                    .unwrap_or(true)
            });
            let schema_result = load_schema(SchemaKind::Bot).await;
            let config_result = if api::mock_mode() {
                match app.bot(&name) {
                    Some(bot) => Ok(json!({ name.clone(): { "BotConfig": bot.config } })),
                    None => Err(crate::api::ApiError {
                        message: not_found(&name),
                        status: Some(404),
                        result: None,
                        kind: crate::api::ApiErrorKind::Http,
                    }),
                }
            } else {
                api::get_with_timeout(&format!("bot/{}", api::encode(&name)), 30_000).await
            };
            if load_generation.try_get_value() != Some(generation) {
                return;
            }
            match (schema_result, config_result) {
                (Ok(mut fields), Ok(response)) => {
                    let Some(mut config) = exact_config(&response, &name) else {
                        let message = not_found(&name);
                        load_error.set(message.clone());
                        app.err(message);
                        loading.set(false);
                        return;
                    };
                    normalize_model(&mut config, &fields);
                    if let Some(object) = config.as_object_mut() {
                        object.insert("Name".to_string(), json!(name));
                    }
                    fields.insert(0, name_field());
                    if display_categories {
                        categories.set(bot_categories());
                    } else {
                        fields.sort_by(|a, b| a.param_name.cmp(&b.param_name));
                        categories.set(Vec::new());
                    }
                    schema.set(fields);
                    snapshot.set(config.clone());
                    model.set(config);
                    editor_key.update(|key| *key += 1);
                    loaded.set(true);
                }
                (Err(message), _) => {
                    load_error.set(message.clone());
                    app.err(message);
                }
                (_, Err(err)) => {
                    load_error.set(err.message.clone());
                    app.err(err.message);
                }
            }
            loading.set(false);
        });
    });

    // Navigate directly: when dirty, the global unsaved guard
    // intercepts and shows the single modal confirmation.
    let request_leave = move |action: &'static str| {
        if rename_lock.get_untracked() {
            return;
        }
        match action {
            "copy" => app.navigate(Route::BotCopy(bot_name.get_value())),
            _ => app.navigate(Route::Bots),
        }
    };
    let confirm_reload = move |_| {
        pending_reload.set(false);
        load_key.update(|key| *key += 1);
    };

    let on_save = move |_| {
        if saving.get_untracked() || loading.get_untracked() || !loaded.get_untracked() {
            return;
        }
        if pending.any() {
            // Un-added entry text lives only in the control, not
            // the model: saving now would silently drop it (and
            // navigate away on success). Make the user Add/clear.
            app.err(
                "You typed a list entry but did not add it. Press Add on that field, or clear the text, then Save.",
            );
            return;
        }
        let name = bot_name.get_value();
        let mut ours = model.get_untracked();
        let new_name = ours
            .get("Name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let renaming = new_name != name;

        // Only changed fields validate: an unchanged legacy
        // value already in the file must not block this save.
        let errors = validate_changed(&ours, &snapshot.get_untracked(), &schema.get_untracked());
        if !errors.is_empty() {
            app.err(format!(
                "Some values are invalid. Fix the highlighted fields and try again. ({})",
                errors.join("; ")
            ));
            return;
        }
        if renaming {
            match bot_name_error(&new_name) {
                Some("reserved") => {
                    app.err(format!(
                        "You can't name your bot {new_name} - that name is reserved"
                    ));
                    return;
                }
                Some(_) => {
                    app.err("That bot name is not allowed. Avoid slashes, commas and leading @ or !, and keep it under 64 characters.");
                    return;
                }
                None => {}
            }
            let exists = app.bots.with_untracked(|bots| {
                bots.iter()
                    .any(|bot| bot.name != name && bot.name.eq_ignore_ascii_case(&new_name))
            });
            if exists {
                app.err(format!("There's already a bot named {new_name}"));
                return;
            }
        }

        if api::mock_mode() {
            app.err("Mock mode — nothing was sent to XRFarm.");
            return;
        }
        saving.set(true);
        if renaming {
            rename_lock.set(true);
        }
        let snapshot_value = snapshot.get_untracked();
        let schema_value = schema.get_untracked();
        leptos::task::spawn_local(async move {
            let result = save_bot(
                app,
                &name,
                &new_name,
                &mut ours,
                model,
                snapshot,
                snapshot_value,
                schema_value,
                editor_key,
            )
            .await;
            let _ = saving.try_set(false);
            // rename_lock is released per outcome below, after
            // any navigation, so the editor cannot be touched
            // between the rename landing and the route change.
            // The user may have navigated away (browser back /
            // header nav bypass the unsaved guard) while saving:
            // report the outcome, but only navigate if this
            // config modal is still the current route.
            let still_here = app.route.get_untracked() == Route::BotConfig(name.clone());
            match result {
                SaveOutcome::NoChanges => {
                    let _ = rename_lock.try_set(false);
                    // Rebase to the model as submitted (ours),
                    // not the live model: edits made while saving
                    // are still unsaved and must stay dirty.
                    let _ = snapshot.try_set(ours.clone());
                    let _ = pending_reload.try_set(false);
                    app.info("You did not make any changes!");
                }
                SaveOutcome::Conflict(fields) => {
                    let _ = rename_lock.try_set(false);
                    app.err(format!(
                        "This config was changed elsewhere ({}). Reload to see the current values; your edits will be discarded.",
                        fields.join(", ")
                    ));
                    if still_here {
                        let _ = pending_reload.try_set(true);
                    }
                }
                SaveOutcome::Saved { renamed } => {
                    app.refresh_bots().await;
                    if model.try_get_untracked().as_ref() == Some(&ours) {
                        let _ = snapshot.try_set(ours.clone());
                        app.ok(if renamed {
                            format!("Bot renamed to {new_name} and config saved!")
                        } else {
                            "Bot config saved!".to_string()
                        });
                        if still_here {
                            // Land on the (possibly renamed) bot,
                            // replacing the stale config route so
                            // Back cannot reopen the old name.
                            app.navigate_replace(Route::Bot(new_name.clone()));
                        }
                        let _ = rename_lock.try_set(false);
                    } else {
                        // Edited again while saving: stay open, the
                        // new edits are still unsaved.
                        let _ = snapshot.try_set(ours.clone());
                        let _ = pending_reload.try_set(false);
                        let _ = rename_lock.try_set(false);
                        app.ok("Bot config saved!");
                    }
                }
                SaveOutcome::Failed(message) => {
                    let _ = rename_lock.try_set(false);
                    app.err(message);
                }
            }
        });
    };

    let on_download = move |_| {
        if !loaded.get_untracked() {
            return;
        }
        let mut config = model.get_untracked();
        if let Some(object) = config.as_object_mut() {
            object.remove("Name");
        }
        download_config(&config, &bot_name.get_value());
    };

    let tabs = move || {
        // Untracked: tabs() runs while building the Ready branch,
        // and tracked reads here would subscribe that whole
        // branch (editor included) to schema/categories.
        let present: Vec<String> = schema
            .get_untracked()
            .iter()
            .map(|field| field.param.clone())
            .collect();
        let mut tabs: Vec<(String, String)> = categories
            .get_untracked()
            .into_iter()
            .filter(|cat| cat.fields.iter().any(|field| present.contains(field)))
            .map(|cat| (format!("bot-{}", category_slug(&cat.name)), cat.name))
            .collect();
        let categorized: Vec<String> = categories
            .get_untracked()
            .into_iter()
            .flat_map(|cat| cat.fields)
            .collect();
        if present.iter().any(|param| !categorized.contains(param)) {
            tabs.push(("bot-other".to_string(), "Other".to_string()));
        }
        tabs
    };

    view! {
        <Modal
            wide=true
            label=format!("Bot config for {name}")
            on_close=Callback::new(move |_| request_leave("close"))
        >
            <div class="modal-form">
                <div class="bot-profile">
                    <BotAvatar name=bot_name.get_value() class="bot-profile__avatar"/>
                    <div class="bot-profile__meta">
                        <h3 class="bot-profile__name">{bot_name.get_value()}</h3>
                        <p class="bot-profile__status">
                            {move || profile_status.get()}
                            {move || dirty.get().then(|| view! {
                                <span style="color:var(--accent-text);font-weight:700">
                                    " ● Unsaved changes"
                                </span>
                            })}
                        </p>
                    </div>
                </div>

                {move || match view_state.get() {
                    ConfigView::Loading => view! {
                        <p class="empty-note">{icon("spinner")}" Loading…"</p>
                    }.into_any(),
                    ConfigView::Error(message) => view! {
                        <p class="empty-note">
                            {format!("Could not load this config: {message}")}
                        </p>
                        <div style="text-align:center">
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| load_key.update(|key| *key += 1)
                            >
                                "Retry"
                            </button>
                        </div>
                    }.into_any(),
                    ConfigView::Ready => view! {
                        {move || rename_lock.get().then(|| view! {
                            <p class="empty-note" role="status">
                                {icon("spinner")}
                                " Renaming and saving… the editor is locked until this finishes."
                            </p>
                        })}
                        <fieldset
                            disabled=move || rename_lock.get()
                            aria-busy=move || rename_lock.get().to_string()
                            style="border:0;margin:0;padding:0;min-width:0"
                        >
                        {(!categories.get_untracked().is_empty()).then(|| view! {
                            <nav class="tabs" aria-label="Sections" style="margin-top:1.2em">
                                {tabs().into_iter().map(|(id, label)| {
                                    let id_click = id.clone();
                                    let id_class = id.clone();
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
                        })}
                        {move || {
                            // Remount on load/merge so field buffers
                            // never show a previous model's values.
                            let _key = editor_key.get();
                            view! {
                                <ConfigEditor
                                    model=model
                                    snapshot=snapshot
                                    pending=pending
                                    schema=schema.get_untracked()
                                    categories=categories.get_untracked()
                                    bot_name=bot_name.get_value()
                                    id_prefix="bot"
                                    on_change=None
                                />
                            }
                        }}
                        // Static at the form bottom: only Save and
                        // Copy bot float (user request 2026-12-12).
                        <div style="text-align:center;margin:1em 0 5em">
                            <button
                                type="button"
                                class="button button--ghost"
                                disabled=move || !loaded.get()
                                on:click=on_download
                            >
                                {icon("download")}" Download raw config file"
                            </button>
                        </div>
                        </fieldset>
                    }.into_any(),
                }}

                {move || pending_reload.get().then(|| view! {
                    <div
                        class="card"
                        style="position:sticky;bottom:5.5rem;z-index:210;margin-bottom:5em"
                        role="alertdialog"
                        aria-label="Reload config"
                    >
                        <p style="margin:0 0 1em">
                            "Reload the current config and discard your edits?"
                        </p>
                        <div style="display:flex;gap:.6rem;justify-content:flex-end">
                            <button
                                type="button"
                                class="button button--ghost"
                                on:click=move |_| pending_reload.set(false)
                            >
                                "Stay"
                            </button>
                            <button
                                type="button"
                                class="button button--danger"
                                on:click=confirm_reload
                            >
                                "Discard"
                            </button>
                        </div>
                    </div>
                })}

                <div class="floating-pair">
                    <button
                        type="button"
                        class="button"
                        disabled=move || saving.get() || loading.get() || !loaded.get()
                        on:pointermove=move |ev| magnetic(&ev)
                        on:pointerleave=move |ev| magnetic_reset(&ev)
                        on:click=on_save
                    >
                        {move || if saving.get() {
                            view! { <span>{icon("spinner")}</span> }.into_any()
                        } else {
                            view! { <span>"Save"</span> }.into_any()
                        }}
                    </button>
                    <button
                        type="button"
                        class="button button--ghost"
                        disabled=move || !loaded.get() || rename_lock.get()
                        on:pointermove=move |ev| magnetic(&ev)
                        on:pointerleave=move |ev| magnetic_reset(&ev)
                        on:click=move |_| request_leave("copy")
                    >
                        "Copy bot"
                    </button>
                </div>
            </div>
        </Modal>
    }
}

enum SaveOutcome {
    NoChanges,
    Conflict(Vec<String>),
    Saved { renamed: bool },
    Failed(String),
}

/// Fetch-current, three-way merge on conflict, post config, then
/// rename. `ours` is updated to the merged model when a merge
/// happens so the caller can compare against later edits.
#[allow(clippy::too_many_arguments)]
async fn save_bot(
    app: crate::state::AppState,
    name: &str,
    new_name: &str,
    ours: &mut Value,
    model: RwSignal<Value>,
    snapshot: RwSignal<Value>,
    snapshot_value: Value,
    schema: Vec<FieldSchema>,
    editor_key: RwSignal<u64>,
) -> SaveOutcome {
    let renaming = new_name != name;
    let current_response =
        match api::get_with_timeout(&format!("bot/{}", api::encode(name)), 30_000).await {
            Ok(response) => response,
            Err(err) => return SaveOutcome::Failed(err.message),
        };
    let Some(mut current) = exact_config(&current_response, name) else {
        return SaveOutcome::Failed(not_found(name));
    };
    normalize_model(&mut current, &schema);
    if let Some(object) = current.as_object_mut() {
        object.insert("Name".to_string(), json!(name));
    }

    if !renaming && models_semantically_equal(ours, &current, &schema) {
        return SaveOutcome::NoChanges;
    }

    let base = snapshot_value;
    if base != current {
        let (merged, conflicts) = merge_config_changes(&base, ours, &current, &schema);
        if !conflicts.is_empty() {
            return SaveOutcome::Conflict(conflicts);
        }
        *ours = merged;
        let _ = model.try_set(ours.clone());
        let _ = editor_key.try_update(|key| *key += 1);
        app.info("Config changed elsewhere; your edits were merged in.");
        if !renaming && models_semantically_equal(ours, &current, &schema) {
            return SaveOutcome::NoChanges;
        }
    }

    // Post the config under the old name first, then rename, so a
    // failed rename never loses the config edits.
    let mut posted = ours.clone();
    if let Some(object) = posted.as_object_mut() {
        object.remove("Name");
    }
    let mut current_posted = current.clone();
    if let Some(object) = current_posted.as_object_mut() {
        object.remove("Name");
    }
    if !models_semantically_equal(&posted, &current_posted, &schema) {
        if let Err(err) = api::post_with_timeout(
            &format!("bot/{}", api::encode(name)),
            json!({ "botConfig": strip_for_post(&posted) }),
            api::ACTION_TIMEOUT_MS,
        )
        .await
        {
            return SaveOutcome::Failed(err.message);
        }
    }

    if renaming {
        if let Err(err) = api::post_with_timeout(
            &format!("bot/{}/rename", api::encode(name)),
            json!({ "NewName": new_name }),
            api::ACTION_TIMEOUT_MS,
        )
        .await
        {
            // Config saved, rename not: keep the typed name in the
            // model and re-base the snapshot so only the rename
            // remains unsaved and can be retried.
            let mut rebased = ours.clone();
            if let Some(object) = rebased.as_object_mut() {
                object.insert("Name".to_string(), json!(name));
            }
            let _ = snapshot.try_set(rebased);
            return SaveOutcome::Failed(format!(
                "Config saved, but renaming failed: {}",
                err.message
            ));
        }
    }

    SaveOutcome::Saved { renamed: renaming }
}
