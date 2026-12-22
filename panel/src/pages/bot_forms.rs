//! Bot form modals: create, copy, delete, required-input and the
//! background redeemer. Create/copy mirror the previous panel's
//! utils/botCreation.js connect-first flow: the bot must connect
//! (Steam Guard approval or code) before it counts as created, and
//! cancelling deletes the half-created bot server-side.

use crate::api;
use crate::model::Bot;
use crate::pages::bots::{display_name, input_label};
use crate::state::{use_app, AppState, Route};
use crate::ui;
use leptos::prelude::*;
use serde_json::{json, Map, Value};

// ------------------------------------------------------------------
// Shared helpers
// ------------------------------------------------------------------

/// Bot-name rules (utils/botName.js; the server enforces the same).
/// Returns a user-facing error, or None when the name is usable.
fn bot_name_error(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        return Some("You have to enter a name".to_string());
    }
    if name != name.trim() || name.chars().count() > 64 {
        return Some(invalid_name_message());
    }
    if name.eq_ignore_ascii_case("xrf") || name.eq_ignore_ascii_case("new") {
        return Some(format!(
            "You can't name your bot {name} - that name is reserved"
        ));
    }
    if name.contains('.') {
        return Some(invalid_name_message());
    }

    if name.starts_with('@') || name.starts_with('!') {
        return Some(invalid_name_message());
    }
    if name
        .chars()
        .any(|c| "/\\,:*?\"<>|#%;".contains(c) || (c as u32) < 0x20 || c as u32 == 0x7f)
    {
        return Some(invalid_name_message());
    }
    None
}

fn invalid_name_message() -> String {
    "That bot name is not allowed. Avoid slashes, commas and leading @ or !, \
     and keep it under 64 characters."
        .to_string()
}

fn validate_new_name(app: AppState, name: &str) -> Option<String> {
    if let Some(err) = bot_name_error(name) {
        return Some(err);
    }
    let exists = app
        .bots
        .with(|bots| bots.iter().any(|bot| bot.name.eq_ignore_ascii_case(name)));
    if exists {
        return Some(format!("There's already a bot named {name}"));
    }
    None
}

fn confirm_dialog(message: &str) -> bool {
    web_sys::window()
        .and_then(|window| window.confirm_with_message(message).ok())
        .unwrap_or(true)
}

/// Mirror form dirtiness into the global unsaved guard (header
/// nav / browser back / tab close), clearing it on unmount.
fn register_dirty(app: AppState, memo: Memo<bool>) {
    Effect::new(move |_| app.set_unsaved(memo.get()));
    on_cleanup(move || app.set_unsaved(false));
}

async fn sleep_ms(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

/// Close a bot modal back to Bots once a loaded list proves the bot
/// does not exist (deep link / just deleted). Replace, not push:
/// pushing left the dead overlay route in history, so Back
/// returned to it and the redirect fired again (history trap).
fn missing_bot_redirect(app: AppState, name: StoredValue<String>) {
    Effect::new(move |_| {
        if app.bots_loaded.get() && app.bot(&name.get_value()).is_none() {
            app.navigate_replace(Route::Bots);
        }
    });
}

fn field_id(label: &str) -> String {
    format!(
        "field-{}",
        label
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
    )
}

fn text_field(
    label: &'static str,
    value: RwSignal<String>,
    placeholder: &'static str,
    _autocomplete: &'static str,
    autofocus: bool,
    help: Option<&'static str>,
) -> impl IntoView {
    let id = field_id(label);
    let help_id = format!("{id}-help");
    view! {
        <div class="field">
            <label class="field__label" for=id.clone()>{label}</label>
            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=id class="input" type="text" placeholder=placeholder
                aria-describedby=help.map(|_| help_id.clone())
                autofocus=autofocus
                prop:value=move || value.get()
                on:input=move |ev| value.set(event_target_value(&ev))/>
            {help.map(|text| view! { <p class="field__help" id=help_id>{text}</p> })}
        </div>
    }
}

fn password_field(
    label: &'static str,
    value: RwSignal<String>,
    show: RwSignal<bool>,
    _autocomplete: &'static str,
) -> impl IntoView {
    let id = field_id(label);
    view! {
        <div class="field">
            <label class="field__label" for=id.clone()>{label}</label>
            <div class="input-wrap">
                <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id=id class="input"
                    type=move || if show.get() { "text" } else { "password" }
                   
                    prop:value=move || value.get()
                    on:input=move |ev| value.set(event_target_value(&ev))/>
                <button type="button" class="input-eye"
                    aria-label=move || if show.get() { "Hide password" } else { "Show password" }
                    title=move || if show.get() { "Hide password" } else { "Show password" }
                    on:click=move |_| show.update(|shown| *shown = !*shown)>
                    {move || ui::icon(if show.get() { "eye-off" } else { "eye" })}
                </button>
            </div>
        </div>
    }
}

// ------------------------------------------------------------------
// Connect-first creation (create + copy)
// ------------------------------------------------------------------

const CREATION_TIMEOUT_MS: f64 = 10.0 * 60.0 * 1000.0;
const APPEAR_TIMEOUT_MS: f64 = 60_000.0;

/// Outcome flags that must survive the component (and its
/// signals) being disposed: the creation POST can settle after
/// the user navigated away or after finish() already navigated
/// to the new bot, and those two cases need opposite handling
/// (delete the half-created bot vs. never touch the finished
/// one). Signals cannot tell them apart once disposed, so the
/// flags live in this registry keyed by creation id. An entry
/// is created by start() and removed when the POST settles;
/// setters are no-ops once it is gone.
#[derive(Clone, Copy, Default)]
struct CreationFlags {
    /// User left / cancelled / timed out: delete server-side.
    abandoned: bool,
    /// Creation completed: never delete, never hijack.
    finished: bool,
}

thread_local! {
    static CREATION_FLAGS: std::cell::RefCell<
        std::collections::HashMap<u64, CreationFlags>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    static NEXT_CREATION_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn next_creation_id() -> u64 {
    NEXT_CREATION_ID.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    })
}

fn creation_flags(id: u64) -> CreationFlags {
    CREATION_FLAGS.with(|flags| flags.borrow().get(&id).copied().unwrap_or_default())
}

fn creation_flag_set(id: u64, update: impl FnOnce(&mut CreationFlags)) {
    CREATION_FLAGS.with(|flags| {
        if let Some(entry) = flags.borrow_mut().get_mut(&id) {
            update(entry);
        }
    });
}

#[derive(Clone, Copy)]
struct CreationState {
    id: u64,
    app: AppState,
    name: StoredValue<String>,
    config: StoredValue<Value>,
    connect: bool,
    close_route: StoredValue<Route>,
    expected_route: StoredValue<Route>,
    on_back: Callback<()>,
    creating: RwSignal<bool>,
    error: RwSignal<Option<String>>,
    pending: RwSignal<Option<Bot>>,
    guard_code: RwSignal<String>,
    code_submitting: RwSignal<bool>,
    code_sent: RwSignal<bool>,
    code_rejected: RwSignal<bool>,
    rejections_at_submit: RwSignal<Option<i64>>,
    cancel_error: RwSignal<Option<String>>,
    cancelling: RwSignal<bool>,
    cancelled: RwSignal<bool>,
    finished: RwSignal<bool>,
    run_generation: RwSignal<u64>,
    poll_generation: RwSignal<u64>,
    post_resolved_at: RwSignal<Option<f64>>,
    post_error: RwSignal<Option<String>>,
    cancel_post_resolved: RwSignal<bool>,
    started_at: RwSignal<f64>,
    seen_pending: RwSignal<bool>,
}

impl CreationState {
    fn complete(bot: Option<&Bot>) -> bool {
        let Some(bot) = bot else { return false };
        if bot.connected {
            return true;
        }
        // Created disabled: there is no logon to wait for.
        !bot.keep_running && bot.required_input == 0 && !bot.awaiting_device_confirmation
    }

    fn current_bot(self) -> Option<Bot> {
        self.pending.try_get_untracked().flatten().or_else(|| {
            self.name
                .try_get_value()
                .and_then(|name| self.app.bot(&name))
        })
    }

    /// The creation form is still on screen: its signals are
    /// alive and the route is still the one this creation
    /// started on. Checked after every await before touching
    /// UI, toasting, or navigating — otherwise a late poll /
    /// cancel / finish hijacks whatever page the user moved to.
    fn still_here(self) -> bool {
        self.creating.try_get_untracked().is_some()
            && self
                .expected_route
                .try_get_value()
                .is_some_and(|expected| self.app.route.get_untracked() == expected)
    }

    /// The user left (or the component was disposed) before the
    /// bot finished connecting: mark abandoned so a late POST
    /// deletes what it created, and delete now. A bot that did
    /// finish connecting is marked finished instead and left
    /// alone — no delete, no navigation, no toast.
    async fn abandon(self, name: &str, bot: Option<&Bot>) {
        if creation_flags(self.id).finished {
            return; // finish() already claimed this creation
        }
        if Self::complete(bot) {
            creation_flag_set(self.id, |flags| flags.finished = true);
            return;
        }
        creation_flag_set(self.id, |flags| flags.abandoned = true);
        let _ = self.cancelled.try_set(true);
        let _ = api::del(&format!("bot/{}", api::encode(name))).await;
    }

    fn start(self) {
        let run = self.run_generation.try_get_untracked().unwrap_or(0) + 1;
        self.run_generation.set(run);
        CREATION_FLAGS.with(|flags| {
            flags.borrow_mut().insert(self.id, CreationFlags::default());
        });
        self.creating.set(true);
        self.error.set(None);
        self.pending.set(None);
        self.guard_code.set(String::new());
        self.code_submitting.set(false);
        self.code_sent.set(false);
        self.code_rejected.set(false);
        self.rejections_at_submit.set(None);
        self.cancel_error.set(None);
        self.cancelling.set(false);
        self.cancelled.set(false);
        self.finished.set(false);
        self.post_resolved_at.set(None);
        self.post_error.set(None);
        self.cancel_post_resolved.set(false);
        self.started_at.set(js_sys::Date::now());
        self.seen_pending.set(false);

        // Creation POST (can block while the logon waits for Guard).
        // Capture name/config now: StoredValues may be disposed
        // by the time this long request settles.
        let name = self.name.get_value();
        let config = self.config.get_value();
        leptos::task::spawn_local(async move {
            let body = json!({ "botConfig": config });
            let result = api::post_long(
                &format!("bot/{}", api::encode(&name)),
                body,
                api::CREATION_TIMEOUT_MS,
            )
            .await;
            // A newer run (Retry) superseded this POST; it owns
            // the outcome. A disposed signal is NOT superseded:
            // the user left or finish() navigated away, and the
            // flags below decide what happens to what was made.
            if let Some(current) = self.run_generation.try_get_untracked() {
                if current != run {
                    return;
                }
            }
            let flags = creation_flags(self.id);
            CREATION_FLAGS.with(|all| {
                all.borrow_mut().remove(&self.id);
            });
            match result {
                Ok(_) => {
                    let _ = self.post_resolved_at.try_set(Some(js_sys::Date::now()));
                    // Delete what the POST created when the user
                    // cancelled/abandoned, or when the form is
                    // gone without finishing (left before the
                    // poll noticed). A finished creation is
                    // never deleted, even if this POST settles
                    // after finish() navigated to the new bot.
                    let gone_unfinished =
                        self.creating.try_get_untracked().is_none() && !flags.finished;
                    if !flags.finished
                        && (flags.abandoned
                            || gone_unfinished
                            || self.cancelled.try_get_untracked().unwrap_or(true))
                    {
                        if self.cancelling.try_get_untracked().unwrap_or(false) {
                            // Cancel's delete is in flight; let it
                            // delete again after it lands.
                            let _ = self.cancel_post_resolved.try_set(true);
                        } else {
                            let _ = api::del(&format!("bot/{}", api::encode(&name))).await;
                        }
                    }
                }
                Err(err) => {
                    // Record even when cancelled: if the cancel
                    // delete then fails and polling resumes, the
                    // error view must still surface instead of
                    // spinning until the overall timeout. A
                    // successful cancel has already navigated away.
                    let _ = self.post_error.try_set(Some(err.message));
                }
            }
        });

        self.spawn_poll();
    }

    fn spawn_poll(self) {
        if !self.still_here() {
            return; // left already: no poll to resume
        }
        let poll = self.poll_generation.try_get_untracked().unwrap_or(0) + 1;
        self.poll_generation.set(poll);
        leptos::task::spawn_local(async move {
            self.poll_loop(poll).await;
        });
    }

    /// Fetch the pending bot. Returns (bot, definitively_absent).
    async fn fetch_pending(self) -> (Option<Bot>, bool) {
        let Some(name) = self.name.try_get_value() else {
            return (None, false);
        };
        match api::get_with_timeout(&format!("bot/{}", api::encode(&name)), 15_000).await {
            Ok(value) => match value.get(&name) {
                Some(entry) => match Bot::from_value(entry) {
                    Some(bot) => (Some(bot), false),
                    None => (self.current_bot(), false),
                },
                None => (None, true),
            },
            Err(err) => {
                if err.status == Some(404) || err.message.contains("Couldn't find") {
                    (None, true)
                } else {
                    (self.current_bot(), false)
                }
            }
        }
    }

    async fn poll_loop(self, poll: u64) {
        let Some(name) = self.name.try_get_value() else {
            return;
        };
        loop {
            // Superseded by a newer poll, finished, or cancelled
            // (cancel owns the delete): stop. Disposed signals
            // (None) are none of those — they mean the user left,
            // which the still_here check below abandons.
            if matches!(self.poll_generation.try_get_untracked(), Some(gen) if gen != poll)
                || self.finished.try_get_untracked() == Some(true)
                || self.cancelled.try_get_untracked() == Some(true)
            {
                return;
            }
            // Navigated away (header nav / browser back) or the
            // form was disposed while creating: abandon
            // server-side instead of leaving a Guard-waiting bot
            // behind or hijacking the route when it eventually
            // connects. Fetch fresh state first so a bot that
            // finished connecting while away is not deleted on
            // a stale pending snapshot.
            if !self.still_here() {
                let (fresh, _absent) = self.fetch_pending().await;
                let bot = fresh.or_else(|| self.current_bot());
                self.abandon(&name, bot.as_ref()).await;
                return;
            }
            // Hidden tab: poll slowly instead of every 2s; the
            // creation POST and overall timeout still run.
            let hidden = web_sys::window()
                .and_then(|window| window.document())
                .map(|document| document.hidden())
                .unwrap_or(false);
            if hidden {
                // The overall timeout still runs while hidden:
                // check it here instead of sleeping past it
                // forever in a background tab.
                if js_sys::Date::now()
                    - self
                        .started_at
                        .try_get_untracked()
                        .unwrap_or_else(js_sys::Date::now)
                    > CREATION_TIMEOUT_MS
                {
                    creation_flag_set(self.id, |flags| flags.abandoned = true);
                    let _ = self.cancelled.try_set(true);
                    let _ = api::del(&format!("bot/{}", api::encode(&name))).await;
                    if self.still_here() {
                        self.fail(
                            "The bot did not appear after creation. Check the log, \
                             then try again."
                                .to_string(),
                        );
                    }
                    return;
                }
                sleep_ms(5_000).await;
                continue;
            }

            let (pending_bot, absent) = self.fetch_pending().await;
            if matches!(self.poll_generation.try_get_untracked(), Some(gen) if gen != poll)
                || self.cancelled.try_get_untracked() == Some(true)
            {
                return;
            }
            // Left during the fetch: abandon-delete (unless it
            // finished) and never touch UI/navigate from here.
            if !self.still_here() {
                self.abandon(&name, pending_bot.as_ref()).await;
                return;
            }
            if pending_bot.is_some() {
                let _ = self.seen_pending.try_set(true);
                let changed = match (self.pending.try_get_untracked().flatten(), &pending_bot) {
                    (Some(old), Some(new)) => !old.exact_eq(new),
                    _ => true,
                };
                if changed {
                    let _ = self.pending.try_set(pending_bot.clone());
                }
            } else if absent {
                let _ = self.pending.try_set(None);
            }
            let bot = pending_bot.as_ref();

            if Self::complete(bot) {
                self.finish().await;
                return;
            }

            // A submitted code Steam rejected: the counter advanced.
            if self.code_sent.try_get_untracked().unwrap_or(false) {
                if let (Some(baseline), Some(bot)) =
                    (self.rejections_at_submit.try_get_untracked().flatten(), bot)
                {
                    if bot.guard_code_rejected > baseline {
                        let _ = self.code_sent.try_set(false);
                        let _ = self.code_rejected.try_set(true);
                        let _ = self.rejections_at_submit.try_set(None);
                    }
                }
            }

            if let Some(message) = self.post_error.try_get_untracked().flatten() {
                self.fail(message);
                return;
            }

            // Appeared, then vanished without connecting: the
            // server rolled the creation back (wrong password,
            // Guard failure).
            if self.seen_pending.try_get_untracked().unwrap_or(false)
                && bot.is_none()
                && absent
                && self
                    .post_resolved_at
                    .try_get_untracked()
                    .flatten()
                    .is_some()
            {
                self.fail(
                    "The bot could not connect (wrong password or Steam Guard \
                     failure), so it was not created. Check the login details \
                     and try again."
                        .to_string(),
                );
                return;
            }

            // POST succeeded but the bot never appeared.
            if bot.is_none() && absent {
                if let Some(resolved_at) = self.post_resolved_at.try_get_untracked().flatten() {
                    if js_sys::Date::now() - resolved_at > APPEAR_TIMEOUT_MS {
                        creation_flag_set(self.id, |flags| flags.abandoned = true);
                        let _ = self.cancelled.try_set(true);
                        let _ = api::del(&format!("bot/{}", api::encode(&name))).await;
                        if self.still_here() {
                            self.fail(
                                "The bot did not appear after creation. Check the \
                                 log, then try again."
                                    .to_string(),
                            );
                        }
                        return;
                    }
                }
            }

            // Overall bound: a Guard wait nobody completes must not
            // spin forever; cancel server-side.
            if js_sys::Date::now()
                - self
                    .started_at
                    .try_get_untracked()
                    .unwrap_or_else(js_sys::Date::now)
                > CREATION_TIMEOUT_MS
            {
                creation_flag_set(self.id, |flags| flags.abandoned = true);
                let _ = self.cancelled.try_set(true);
                let _ = api::del(&format!("bot/{}", api::encode(&name))).await;
                if self.still_here() {
                    self.fail(
                        "The bot did not appear after creation. Check the log, \
                         then try again."
                            .to_string(),
                    );
                }
                return;
            }

            sleep_ms(2000).await;
        }
    }

    async fn finish(self) {
        // finish() is only called for a completed bot (poll /
        // cancel-complete). Mark finished first, even if the
        // form was already disposed, so a late POST/abandon can
        // never delete the created bot.
        if creation_flags(self.id).finished || self.finished.try_get_untracked() == Some(true) {
            return;
        }
        creation_flag_set(self.id, |flags| flags.finished = true);
        // Left before completion was noticed: keep the bot,
        // but never toast/navigate over the user's current page.
        if !self.still_here() {
            return;
        }
        let Some(name) = self.name.try_get_value() else {
            return;
        };
        let _ = self.finished.try_set(true);
        let _ = self.creating.try_set(false);
        self.app.refresh_bots().await;
        if !self.still_here() {
            return;
        }
        self.app.ok(format!("Bot {name} created"));
        self.app.navigate_replace(Route::Bot(name));
    }

    fn fail(self, message: String) {
        if !self.still_here() {
            return;
        }
        let _ = self.creating.try_set(false);
        let _ = self.error.try_set(Some(message));
    }

    fn submit_code(self) {
        let code = self.guard_code.get_untracked().trim().to_string();
        if code.is_empty() || self.code_submitting.get_untracked() {
            return;
        }
        self.code_submitting.set(true);
        let pending = self.current_bot();
        let baseline = pending
            .as_ref()
            .map(|bot| bot.guard_code_rejected)
            .unwrap_or(0);
        let required = pending.map(|bot| bot.required_input).unwrap_or(0);
        // Preserve the kind Steam is actually waiting for,
        // including the parental (Family View) code; anything
        // else falls back to the authenticator code.
        let kind = if matches!(required, 3 | 4 | 5) {
            required
        } else {
            5
        };
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let path = format!("bot/{}/input", api::encode(&name));
            let result =
                api::post_with_timeout(&path, json!({ "type": kind, "value": code }), 30_000).await;
            let _ = self.code_submitting.try_set(false);
            match result {
                Ok(_) => {
                    let _ = self.rejections_at_submit.try_set(Some(baseline));
                    let _ = self.code_sent.try_set(true);
                    let _ = self.code_rejected.try_set(false);
                    let _ = self.guard_code.try_set(String::new());
                }
                Err(err) => {
                    if self.still_here() {
                        self.app.err(err.message);
                    }
                }
            }
        });
    }

    fn cancel(self) {
        if self.cancelling.try_get_untracked().unwrap_or(false) {
            return;
        }
        if Self::complete(self.current_bot().as_ref()) {
            leptos::task::spawn_local(async move {
                self.finish().await;
            });
            return;
        }
        creation_flag_set(self.id, |flags| flags.abandoned = true);
        self.cancelling.set(true);
        self.cancel_error.set(None);
        self.cancelled.set(true);
        let name = self.name.get_value();
        let close_route = self.close_route.get_value();
        leptos::task::spawn_local(async move {
            let mut result = api::del(&format!("bot/{}", api::encode(&name))).await;
            if result.is_ok()
                && self
                    .cancel_post_resolved
                    .try_get_untracked()
                    .unwrap_or(false)
            {
                let _ = self.cancel_post_resolved.try_set(false);
                result = api::del(&format!("bot/{}", api::encode(&name))).await;
            }
            match result {
                Ok(_) => {
                    let _ = self.cancelling.try_set(false);
                    self.app.refresh_bots().await;
                    // Navigate only if the user is still on this
                    // form; if they left during the delete, their
                    // current page is theirs.
                    if self.still_here() {
                        self.app.navigate(close_route);
                    }
                }
                Err(err) => {
                    // Still connecting on the server. If the user
                    // is still here: stay, say so, and resume
                    // polling so the Guard flow (or a second
                    // Cancel) can continue. If they left: do not
                    // resume a poll for a form nobody sees; keep
                    // cancelled/abandoned set so the POST settling
                    // deletes what it created, and retry the
                    // delete once now if the POST already settled.
                    let _ = self.cancelling.try_set(false);
                    let _ = self.cancel_post_resolved.try_set(false);
                    if self.still_here() {
                        let _ = self.cancelled.try_set(false);
                        creation_flag_set(self.id, |flags| flags.abandoned = false);
                        let _ = self.cancel_error.try_set(Some(format!(
                            "Cancelling {name} failed, so it may still be \
                             connecting. Try Cancel again. ({})",
                            err.message
                        )));
                        if self.creating.try_get_untracked().unwrap_or(false) {
                            self.spawn_poll();
                        }
                    } else if self
                        .post_resolved_at
                        .try_get_untracked()
                        .flatten()
                        .is_some()
                    {
                        let _ = api::del(&format!("bot/{}", api::encode(&name))).await;
                    }
                }
            }
        });
    }
}

#[component]
fn ConnectBot(
    title: &'static str,
    name: String,
    config: Value,
    connect: bool,
    close_route: Route,
    expected_route: Route,
    on_back: Callback<()>,
) -> impl IntoView {
    let app = use_app();
    let state = CreationState {
        id: next_creation_id(),
        app,
        name: StoredValue::new(name),
        config: StoredValue::new(config),
        connect,
        close_route: StoredValue::new(close_route),
        expected_route: StoredValue::new(expected_route),
        on_back,
        creating: RwSignal::new(true),
        error: RwSignal::new(None),
        pending: RwSignal::new(None),
        guard_code: RwSignal::new(String::new()),
        code_submitting: RwSignal::new(false),
        code_sent: RwSignal::new(false),
        code_rejected: RwSignal::new(false),
        rejections_at_submit: RwSignal::new(None),
        cancel_error: RwSignal::new(None),
        cancelling: RwSignal::new(false),
        cancelled: RwSignal::new(false),
        finished: RwSignal::new(false),
        run_generation: RwSignal::new(0),
        poll_generation: RwSignal::new(0),
        post_resolved_at: RwSignal::new(None),
        post_error: RwSignal::new(None),
        cancel_post_resolved: RwSignal::new(false),
        started_at: RwSignal::new(js_sys::Date::now()),
        seen_pending: RwSignal::new(false),
    };
    state.start();

    let close = Callback::new(move |_| {
        if state.creating.get_untracked() {
            state.cancel();
        } else {
            app.navigate(state.close_route.get_value());
        }
    });

    // Narrow memos: the pending bot is replaced on every 2s poll,
    // and subscribing the form subtree to it remounted the Guard
    // input each poll (losing focus/caret mid-code). The form DOM
    // below is static; only status/notice text react.
    // Input kind Steam is waiting for (3 Guard, 4 parental /
    // Family View, 5 authenticator). A narrow memo: label and
    // input attributes react to it in place, without remounting
    // the form (focus/caret survive a kind change mid-code).
    let input_kind = Memo::new(move |_| {
        state
            .pending
            .get()
            .map(|bot| bot.required_input)
            .unwrap_or(0)
    });
    let status = Memo::new(move |_| {
        if !state.connect {
            "Creating bot…".to_string()
        } else {
            match state.pending.get() {
                Some(bot) if bot.awaiting_device_confirmation => {
                    "Waiting for approval in the Steam app. Approve \
                     the sign-in there — or enter the code from the \
                     app below instead."
                        .to_string()
                }
                Some(bot) if bot.required_input == 4 => {
                    "Steam Family View is waiting for the parental code. \
                     Enter it below."
                        .to_string()
                }
                Some(bot) if bot.required_input == 3 || bot.required_input == 5 => {
                    "Steam Guard is waiting for a code. Enter it below.".to_string()
                }
                _ => "Connecting to Steam…".to_string(),
            }
        }
    });
    // 0 none, 1 cancel error, 2 code rejected, 3 code sent, 4 device hint
    let notice = Memo::new(move |_| {
        if state.cancel_error.get().is_some() {
            1
        } else if state.code_rejected.get() {
            2
        } else if state.code_sent.get() {
            3
        } else if state
            .pending
            .get()
            .map(|bot| bot.awaiting_device_confirmation)
            .unwrap_or(false)
        {
            4
        } else {
            0
        }
    });

    view! {
        <ui::Modal wide=false label=title on_close=close>
            <div class="modal-form">
                <h3>{title}</h3>
                {move || {
                    if state.creating.get() {
                        view! {
                            <div class="guard-wait">
                                {ui::icon("spinner")}
                                <p class="modal-form__sub" role="status" aria-live="polite">
                                    {move || status.get()}
                                </p>
                            </div>
                            {state.connect.then(|| view! {
                                <form on:submit=move |ev| {
                                    ev.prevent_default();
                                    state.submit_code();
                                }>
                                    <div class="field">
                                        <label class="field__label" for="guard-code">
                                            {move || if input_kind.get() == 4 {
                                                "Steam Parental code"
                                            } else {
                                                "Steam Guard code"
                                            }}
                                        </label>
                                        <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="guard-code" class="input"
                                            type=move || if input_kind.get() == 4 {
                                                "password"
                                            } else {
                                                "text"
                                            }
                                           
                                            autofocus=true
                                            inputmode=move || if input_kind.get() == 4 {
                                                "numeric"
                                            } else {
                                                "text"
                                            }
                                            autocapitalize=move || if input_kind.get() == 4 {
                                                "off"
                                            } else {
                                                "characters"
                                            }
                                            spellcheck="false"
                                            prop:value=move || state.guard_code.get()
                                            on:input=move |ev| {
                                                state.guard_code.set(event_target_value(&ev))
                                            }/>
                                    </div>
                                    <div class="modal-form__actions">
                                        <button type="button" class="button button--ghost"
                                            disabled=move || state.cancelling.get()
                                            on:click=move |_| state.cancel()>
                                            {move || if state.cancelling.get() {
                                                "Cancelling…"
                                            } else {
                                                "Cancel"
                                            }}
                                        </button>
                                        <button type="submit" class="button"
                                            disabled=move || {
                                                state.guard_code.get().trim().is_empty()
                                                    || state.code_submitting.get()
                                                    || state.cancelling.get()
                                            }>
                                            {move || if state.code_submitting.get() {
                                                "Submitting…"
                                            } else {
                                                "Submit code"
                                            }}
                                        </button>
                                    </div>
                                </form>
                            })}
                            {(!state.connect).then(|| view! {
                                <div class="modal-form__actions">
                                    <button type="button" class="button button--ghost"
                                        disabled=move || state.cancelling.get()
                                        on:click=move |_| state.cancel()>
                                        {move || if state.cancelling.get() {
                                            "Cancelling…"
                                        } else {
                                            "Cancel"
                                        }}
                                    </button>
                                </div>
                            })}
                            {move || match notice.get() {
                                1 => view! {
                                    <p class="field__error" role="alert">
                                        {move || state.cancel_error.get().unwrap_or_default()}
                                    </p>
                                }.into_any(),
                                2 => view! {
                                    <p class="field__error" role="alert">
                                        "That code was incorrect — Steam rejected it. \
                                         Enter the current code and try again."
                                    </p>
                                }.into_any(),
                                3 => view! {
                                    <p class="field__help">
                                        "Code submitted — waiting for Steam…"
                                    </p>
                                }.into_any(),
                                4 => view! {
                                    <p class="field__help">
                                        "Approve in the Steam app, or enter the Guard code here."
                                    </p>
                                }.into_any(),
                                _ => view! { <span></span> }.into_any(),
                            }}
                        }.into_any()
                    } else if let Some(message) = state.error.get() {
                        view! {
                            <p class="modal-form__sub">"The bot could not be created:"</p>
                            <p class="field__error" role="alert">{message}</p>
                            <div class="modal-form__actions">
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| {
                                        app.navigate(state.close_route.get_value())
                                    }>
                                    "Close"
                                </button>
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| state.on_back.run(())>
                                    "Back"
                                </button>
                                <button type="button" class="button"
                                    on:click=move |_| state.start()>
                                    "Retry"
                                </button>
                            </div>
                        }.into_any()
                    } else {
                        view! {
                            <div class="guard-wait">{ui::icon("spinner")}</div>
                        }.into_any()
                    }
                }}
            </div>
        </ui::Modal>
    }
}

#[derive(Clone, PartialEq)]
enum Phase {
    Form,
    Creating {
        name: String,
        config: Value,
        connect: bool,
    },
}

// ------------------------------------------------------------------
// Create
// ------------------------------------------------------------------

#[component]
pub fn CreateBot() -> impl IntoView {
    let app = use_app();
    let phase = RwSignal::new(Phase::Form);
    let name = RwSignal::new(String::new());
    let login = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let show_password = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    register_dirty(
        app,
        Memo::new(move |_| {
            // Only the form phase is unsaved work: during Creating,
            // Cancel/Close must not trip the guard (the half-made
            // bot is rolled back server-side instead).
            phase.get() == Phase::Form
                && (!name.get().is_empty() || !login.get().is_empty() || !password.get().is_empty())
        }),
    );

    // The global unsaved guard (register_dirty above) shows the
    // panel's own Unsaved changes dialog on navigate; no native
    // confirm here, or the user gets asked twice.
    let close = Callback::new(move |_| {
        app.navigate(Route::Bots);
    });

    view! {
        {move || match phase.get() {
            Phase::Creating { name: bot_name, config, connect } => view! {
                <ConnectBot title="Create new bot" name=bot_name config=config
                    connect=connect close_route=Route::Bots
                    expected_route=Route::BotCreate
                    on_back=Callback::new(move |_| phase.set(Phase::Form))/>
            }.into_any(),
            Phase::Form => view! {
                <ui::Modal wide=false label="Create new bot" on_close=close>
                    <div class="modal-form">
                        <h3>"Create new bot"</h3>
                        <p class="modal-form__sub">
                            "Just the essentials to get connected. Everything else \
                             can be set later in the bot config."
                        </p>
                        <form on:submit=move |ev| {
                            ev.prevent_default();
                            let bot_name = name.get_untracked();
                            let steam_login = login.get_untracked();
                            let steam_password = password.get_untracked();
                            let problem = validate_new_name(app, &bot_name)
                                .or_else(|| {
                                    steam_login.trim().is_empty().then(|| {
                                        "You have to enter a Steam login".to_string()
                                    })
                                })
                                .or_else(|| {
                                    steam_password.is_empty().then(|| {
                                        "You have to enter a Steam password".to_string()
                                    })
                                });
                            if let Some(problem) = problem {
                                // Inline only: toast + inline said it twice.
                                error.set(Some(problem));
                                return;
                            }
                            error.set(None);
                            phase.set(Phase::Creating {
                                name: bot_name,
                                config: json!({
                                    "Enabled": true,
                                    "SteamLogin": steam_login.trim(),
                                    "SteamPassword": steam_password,
                                }),
                                connect: true,
                            });
                        }>
                            {text_field(
                                "Bot name",
                                name,
                                "",
                                "off",
                                true,
                                Some("Name of the bot, used in commands and the panel."),
                            )}
                            {text_field("SteamLogin", login, "", "off", false, None)}
                            {password_field(
                                "SteamPassword",
                                password,
                                show_password,
                                "off",
                            )}
                            {move || error.get().map(|message| view! {
                                <p class="field__error" role="alert">{message}</p>
                            })}
                            <p class="field__help">
                                "Connects right away. Other settings are in bot config."
                            </p>
                            <div class="modal-form__actions">
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| close.run(())>
                                    "Cancel"
                                </button>
                                <button type="submit" class="button"
                                    on:pointermove=move |ev| ui::magnetic(&ev)
                                    on:pointerleave=move |ev| ui::magnetic_reset(&ev)>
                                    "Create bot"
                                </button>
                            </div>
                        </form>
                    </div>
                </ui::Modal>
            }.into_any(),
        }}
    }
}

// ------------------------------------------------------------------
// Copy
// ------------------------------------------------------------------

#[component]
pub fn CopyBot(name: String) -> impl IntoView {
    let app = use_app();
    let source = StoredValue::new(name.clone());
    missing_bot_redirect(app, source);
    let phase = RwSignal::new(Phase::Form);
    let new_name = RwSignal::new(String::new());
    let login = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let show_password = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    register_dirty(
        app,
        Memo::new(move |_| {
            phase.get() == Phase::Form
                && (!new_name.get().is_empty()
                    || !login.get().is_empty()
                    || !password.get().is_empty())
        }),
    );

    // Same as Create: the global unsaved guard owns the discard
    // dialog, so no native confirm here.
    let close = Callback::new(move |_| {
        app.navigate(Route::Bot(source.get_value()));
    });

    // Existing bot using the typed login, if any: two bots on one
    // Steam account fight over the login.
    let same_account = Memo::new(move |_| {
        let typed = login.get().trim().to_lowercase();
        if typed.is_empty() {
            return None;
        }
        app.bots.with(|bots| {
            bots.iter()
                .find(|bot| {
                    bot.config
                        .get("SteamLogin")
                        .and_then(Value::as_str)
                        .map(|existing| existing.trim().to_lowercase() == typed)
                        .unwrap_or(false)
                })
                .map(|bot| bot.name.clone())
        })
    });

    view! {
        {move || match phase.get() {
            Phase::Creating { name: bot_name, config, connect } => view! {
                <ConnectBot title="Copy bot" name=bot_name config=config
                    connect=connect
                    close_route=Route::Bot(source.get_value())
                    expected_route=Route::BotCopy(source.get_value())
                    on_back=Callback::new(move |_| phase.set(Phase::Form))/>
            }.into_any(),
            Phase::Form => view! {
                <ui::Modal wide=false label="Copy bot" on_close=close>
                    <div class="modal-form">
                        <h3>"Copy bot"</h3>
                        <p class="modal-form__sub">
                            {format!("Config based on bot: {}", source.get_value())}
                        </p>
                        {move || same_account.get().map(|other| view! {
                            <p class="field__error" role="alert">
                                {format!(
                                    "This copy uses the same Steam account as {other}. \
                                     Two bots on one account will fight over the \
                                     login - change SteamLogin before creating it."
                                )}
                            </p>
                        })}
                        <form on:submit=move |ev| {
                            ev.prevent_default();
                            let bot_name = new_name.get_untracked();
                            let steam_login = login.get_untracked();
                            let steam_password = password.get_untracked();
                            let has_login = !steam_login.trim().is_empty();
                            let has_password = !steam_password.is_empty();
                            let problem = validate_new_name(app, &bot_name).or_else(|| {
                                (has_login != has_password).then(|| {
                                    if has_login {
                                        "You have to enter a Steam password".to_string()
                                    } else {
                                        "You have to enter a Steam login".to_string()
                                    }
                                })
                            });
                            if let Some(problem) = problem {
                                error.set(Some(problem));
                                return;
                            }
                            let Some(source_bot) = app.bot(&source.get_value()) else {
                                error.set(Some(
                                    "The source bot no longer exists".to_string(),
                                ));
                                return;
                            };
                            if let Some(other) = same_account.get_untracked() {
                                if !confirm_dialog(&format!(
                                    "This copy still uses the same Steam account as \
                                     {other}. Create it anyway?"
                                )) {
                                    return;
                                }
                            }
                            // Clone the source config; login/password
                            // start empty (typed above) and the
                            // numeric uint64 twins never post back
                            // when the exact s_ string is present.
                            let mut config = match source_bot.config.clone() {
                                Value::Object(map) => map,
                                _ => Map::new(),
                            };
                            config.remove("Name");
                            for field in ["SteamOwnerID", "SteamMasterClanID"] {
                                if config.contains_key(&format!("s_{field}")) {
                                    config.remove(field);
                                }
                            }
                            // Masked secrets in the cloned config
                            // only restore server-side for the SAME
                            // account; for a different/no login they
                            // must be stripped, never carried over
                            // (or posted as a mask with no source).
                            let source_login = config
                                .get("SteamLogin")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .trim()
                                .to_lowercase();
                            let same_account = has_login
                                && source_login == steam_login.trim().to_lowercase();
                            if !same_account {
                                for secret in [
                                    "SteamParentalCode",
                                    "SteamTradeToken",
                                    "WebProxyPassword",
                                ] {
                                    config.remove(secret);
                                }
                            }
                            if has_login {
                                config.insert(
                                    "SteamLogin".to_string(),
                                    json!(steam_login.trim()),
                                );
                                config.insert(
                                    "SteamPassword".to_string(),
                                    json!(steam_password),
                                );
                                // The typed password is plain text,
                                // whatever format the source used.
                                config.insert("PasswordFormat".to_string(), json!(0));
                                config.insert("Enabled".to_string(), json!(true));
                            } else {
                                config.remove("SteamLogin");
                                config.remove("SteamPassword");
                                config.remove("SteamParentalCode");
                                config.remove("SteamTradeToken");
                                config.remove("WebProxyPassword");
                                config.insert("PasswordFormat".to_string(), json!(0));
                                // No login yet: created disabled, set
                                // credentials later in bot config.
                                config.insert("Enabled".to_string(), json!(false));
                            }
                            error.set(None);
                            phase.set(Phase::Creating {
                                name: bot_name,
                                config: Value::Object(config),
                                connect: has_login,
                            });
                        }>
                            {text_field("Bot name", new_name, "", "off", true, None)}
                            {text_field(
                                "SteamLogin",
                                login,
                                "",
                                "off",
                                false,
                                Some(
                                    "Leave login and password empty to create a \
                                     disabled copy and add credentials later.",
                                ),
                            )}
                            {password_field(
                                "SteamPassword",
                                password,
                                show_password,
                                "off",
                            )}
                            {move || error.get().map(|message| view! {
                                <p class="field__error" role="alert">{message}</p>
                            })}
                            <div class="modal-form__actions">
                                <button type="button" class="button button--ghost"
                                    on:click=move |_| close.run(())>
                                    "Cancel"
                                </button>
                                <button type="submit" class="button"
                                    on:pointermove=move |ev| ui::magnetic(&ev)
                                    on:pointerleave=move |ev| ui::magnetic_reset(&ev)>
                                    "Copy bot"
                                </button>
                            </div>
                        </form>
                    </div>
                </ui::Modal>
            }.into_any(),
        }}
    }
}

// ------------------------------------------------------------------
// Delete
// ------------------------------------------------------------------

#[component]
pub fn DeleteBot(name: String) -> impl IntoView {
    let app = use_app();
    let name_store = StoredValue::new(name.clone());
    missing_bot_redirect(app, name_store);
    let confirmation = RwSignal::new(String::new());
    let deleting = RwSignal::new(false);

    let close = Callback::new(move |_| {
        if !deleting.get_untracked() {
            app.navigate(Route::Bot(name_store.get_value()));
        }
    });

    view! {
        <ui::Modal wide=false label=format!("Delete bot {name}") on_close=close>
            <div class="modal-form">
                <h3>"Are you absolutely sure?"</h3>
                <p class="modal-form__sub">
                    "This action "
                    <b>"cannot"</b>
                    " be undone. The bot "
                    <b>{name.clone()}</b>
                    " will permanently be deleted together with all its files."
                </p>
                <form on:submit=move |ev| {
                    ev.prevent_default();
                    let bot_name = name_store.get_value();
                    if deleting.get_untracked()
                        || confirmation.get_untracked() != bot_name
                    {
                        return;
                    }
                    deleting.set(true);
                    leptos::task::spawn_local(async move {
                        let result =
                            api::del(&format!("bot/{}", api::encode(&bot_name))).await;
                        match result {
                            Ok(_) => {
                                // Drop it locally at once, then refresh
                                // so a stale poll cannot resurrect it
                                // in the grid behind the modal.
                                app.bots.update(|bots| {
                                    bots.retain(|bot| bot.name != bot_name)
                                });
                                app.refresh_bots().await;
                                // try_set: the missing-bot redirect
                                // may have unmounted this page while
                                // refreshing (disposed signal).
                                let _ = deleting.try_set(false);
                                app.ok(format!("Bot {bot_name} deleted"));
                                // Only navigate if the user is
                                // still on this delete page; a
                                // late completion must not hijack
                                // wherever they went meanwhile.
                                if app.route.get_untracked()
                                    == Route::BotDelete(bot_name.clone())
                                {
                                    app.navigate_replace(Route::Bots);
                                }
                            }
                            Err(err) => {
                                let _ = deleting.try_set(false);
                                app.err(err.message);
                            }
                        }
                    });
                }>
                    <div class="field">
                        <label class="field__label" for="delete-confirmation">
                            "Please type "
                            <b>{name.clone()}</b>
                            " to confirm."
                        </label>
                        <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="delete-confirmation" class="input" type="text"
                            autofocus=true
                            prop:value=move || confirmation.get()
                            on:input=move |ev| {
                                confirmation.set(event_target_value(&ev))
                            }/>
                    </div>
                    <div class="modal-form__actions">
                        <button type="button" class="button"
                            disabled=move || deleting.get()
                            on:click=move |_| close.run(())>
                            "Cancel"
                        </button>
                        <button type="submit" class="button button--danger"
                            disabled=move || {
                                deleting.get()
                                    || confirmation.get() != name_store.get_value()
                            }>
                            {move || if deleting.get() {
                                "Deleting…"
                            } else {
                                "Delete"
                            }}
                        </button>
                    </div>
                </form>
            </div>
        </ui::Modal>
    }
}

// ------------------------------------------------------------------
// Required input
// ------------------------------------------------------------------

fn input_info(kind: i64) -> &'static str {
    match kind {
        1 => "You have not set a login name for this account.",
        2 => "You have not set a password for this account.",
        3 => "This account is currently using Steam Guard.",
        4 => "This account is currently using Steam Family View.",
        5 => "This account is currently using a Steam authenticator app.",
        _ => "This bot is waiting for input.",
    }
}

fn input_no_code(kind: i64) -> String {
    format!("You have to enter a {}", input_label(kind).to_lowercase())
}

#[component]
pub fn BotInput(name: String, kind: i64) -> impl IntoView {
    let app = use_app();
    let name_store = StoredValue::new(name.clone());
    missing_bot_redirect(app, name_store);
    let code = RwSignal::new(String::new());
    let show_code = RwSignal::new(false);
    let submitting = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let close = Callback::new(move |_| {
        if !submitting.get_untracked() {
            app.navigate(Route::Bot(name_store.get_value()));
        }
    });

    // The route kind must still be what the bot is waiting for; a
    // stale link must not post a code and start the bot anyway.
    let type_matches = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| bot.required_input == kind && kind != 0)
            .unwrap_or(false)
    });
    let title = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| display_name(app, &bot))
            .unwrap_or_else(|| name_store.get_value())
    });

    view! {
        <ui::Modal wide=false label=format!("Input for {name}") on_close=close>
            <div class="modal-form">
                <h3 title=name.clone()>{move || title.get()}</h3>
                <p class="modal-form__sub">{input_info(kind)}</p>
                {move || {
                    (app.bots_loaded.get() && !type_matches.get()).then(|| view! {
                        <p class="field__error" role="alert">
                            "This bot is no longer waiting for this input."
                        </p>
                    })
                }}
                <form on:submit=move |ev| {
                    ev.prevent_default();
                    if submitting.get_untracked() {
                        return;
                    }
                    if !type_matches.get_untracked() {
                        error.set(Some(
                            "This bot is no longer waiting for this input.".to_string(),
                        ));
                        return;
                    }
                    let value = code.get_untracked();
                    if value.is_empty() {
                        error.set(Some(input_no_code(kind)));
                        return;
                    }
                    submitting.set(true);
                    error.set(None);
                    let bot_name = name_store.get_value();
                    leptos::task::spawn_local(async move {
                        let path = format!("bot/{}/input", api::encode(&bot_name));
                        let result = api::post_with_timeout(
                            &path,
                            json!({ "type": kind, "value": value }),
                            30_000,
                        )
                        .await;
                        // try_set: the modal may have closed (missing-bot
                        // redirect / navigation) while awaiting; a plain
                        // set on the disposed signal panics.
                        let _ = code.try_set(String::new());
                        match result {
                            Ok(_) => {
                                match api::bot_action(&bot_name, "start", Some(json!({})))
                                    .await
                                {
                                    Ok(message) => {
                                        app.refresh_bots().await;
                                        let _ = submitting.try_set(false);
                                        app.ok(if message.trim().is_empty() {
                                            "Input submitted".to_string()
                                        } else {
                                            message
                                        });
                                        if app.route.get_untracked()
                                            == Route::BotInput(bot_name.clone(), kind)
                                        {
                                            app.navigate(Route::Bot(bot_name));
                                        }
                                    }
                                    Err(err) => {
                                        app.refresh_bots().await;
                                        let _ = submitting.try_set(false);
                                        let _ = error.try_set(Some(err.message));
                                    }
                                }
                            }
                            Err(err) => {
                                let _ = submitting.try_set(false);
                                let _ = error.try_set(Some(err.message));
                            }
                        }
                    });
                }>
                    <div class="field">
                        <label class="field__label" for="bot-input">{input_label(kind)}</label>
                        <div class="input-wrap">
                            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="bot-input" class="input"
                                type=move || if show_code.get() { "text" } else { "password" }
                               
                                inputmode=if kind == 4 { "numeric" } else { "text" }
                                autocapitalize=if kind == 3 || kind == 5 {
                                    "characters"
                                } else {
                                    "off"
                                }
                                spellcheck="false"
                                autofocus=true
                                prop:value=move || code.get()
                                on:input=move |ev| code.set(event_target_value(&ev))/>
                            <button type="button" class="input-eye"
                                aria-label=move || if show_code.get() {
                                    "Hide input"
                                } else {
                                    "Show input"
                                }
                                on:click=move |_| {
                                    show_code.update(|shown| *shown = !*shown)
                                }>
                                {move || ui::icon(if show_code.get() {
                                    "eye-off"
                                } else {
                                    "eye"
                                })}
                            </button>
                        </div>
                    </div>
                    {move || error.get().map(|message| view! {
                        <p class="field__error" role="alert">{message}</p>
                    })}
                    <div class="modal-form__actions">
                        <button type="button" class="button button--ghost"
                            disabled=move || submitting.get()
                            on:click=move |_| close.run(())>
                            "Cancel"
                        </button>
                        <button type="submit" class="button"
                            disabled=move || {
                                submitting.get() || !type_matches.get()
                            }>
                            {move || if submitting.get() {
                                "Submitting…"
                            } else {
                                "Submit"
                            }}
                        </button>
                    </div>
                </form>
            </div>
        </ui::Modal>
    }
}

// ------------------------------------------------------------------
// Background redeemer (BGR)
// ------------------------------------------------------------------

type KeyEntries = Vec<(String, String)>;

/// Find a Steam key in a line: 3-5 groups of 4-7 alphanumerics,
/// not inside a longer alphanumeric word. Returns byte range and
/// the uppercased key (components/BGR/Input.vue keyRegex).
fn find_key(line: &str) -> Option<(usize, usize, String)> {
    let bytes = line.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        if !bytes[start].is_ascii_alphanumeric()
            || (start > 0 && bytes[start - 1].is_ascii_alphanumeric())
        {
            start += 1;
            continue;
        }
        let mut pos = start;
        let mut groups = 0;
        let mut last_good = None;
        loop {
            let group_start = pos;
            while pos < bytes.len() && bytes[pos].is_ascii_alphanumeric() {
                pos += 1;
            }
            let group_len = pos - group_start;
            if !(4..=7).contains(&group_len) {
                break;
            }
            groups += 1;
            if groups >= 3 {
                last_good = Some(pos);
            }
            if groups < 5 && pos < bytes.len() && bytes[pos] == b'-' {
                pos += 1;
                continue;
            }
            break;
        }
        if let Some(end) = last_good {
            if end >= bytes.len() || !bytes[end].is_ascii_alphanumeric() {
                return Some((start, end, line[start..end].to_uppercase()));
            }
        }
        start += 1;
    }
    None
}

fn trim_separators(text: &str) -> String {
    text.trim_matches(|c: char| c.is_whitespace() || ":;|,-".contains(c))
        .to_string()
}

/// Pasted-key parse cap; the view warns when a paste exceeds it
/// instead of silently dropping the tail.
const MAX_PASTE_BYTES: usize = 200_000;

/// Parse pasted keys, pairing each with a game name on the same or
/// the neighbouring line; a bare key names itself. First wins on
/// duplicates.

fn parse_keys(input: &str) -> KeyEntries {
    // Bound pasted input so a huge paste cannot wedge parsing.
    let mut cap = input.len().min(MAX_PASTE_BYTES);
    while cap > 0 && !input.is_char_boundary(cap) {
        cap -= 1;
    }
    let input = &input[..cap];
    let lines: Vec<&str> = input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let pairs: Vec<(Option<String>, String)> = lines
        .iter()
        .map(|line| match find_key(line) {
            Some((start, end, key)) => {
                let before = trim_separators(&line[..start]);
                let after = trim_separators(&line[end..]);
                let name = if before.is_empty() { after } else { before };
                (Some(key), name)
            }
            None => (None, line.trim().to_string()),
        })
        .collect();

    let mut keys: KeyEntries = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |key: String, name: String, keys: &mut KeyEntries| {
        if seen.insert(key.clone()) {
            keys.push((key, name));
        }
    };
    let mut i = 0;
    while i < pairs.len() {
        let (key, name) = &pairs[i];
        let next = pairs.get(i + 1);
        match (key, name.is_empty(), next) {
            (Some(key), false, _) => push(key.clone(), name.clone(), &mut keys),
            (Some(key), true, Some((None, next_name))) if !next_name.is_empty() => {
                push(key.clone(), next_name.clone(), &mut keys);
                i += 1;
            }
            (None, false, Some((Some(next_key), next_name))) if next_name.is_empty() => {
                push(next_key.clone(), name.clone(), &mut keys);
                i += 1;
            }
            (Some(key), true, _) => push(key.clone(), key.clone(), &mut keys),
            _ => {}
        }
        i += 1;
    }
    keys
}

fn entries_from_map(value: Option<&Value>) -> KeyEntries {
    let mut entries: KeyEntries = value
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(key, name)| name.as_str().map(|name| (key.clone(), name.to_string())))
                .collect()
        })
        .unwrap_or_default();
    entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    entries
}

fn mask_key(key: &str) -> String {
    // Game keys are secrets: lists show enough to recognise a
    // key, never the whole redeemable string.
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    format!(
        "{}…{}",
        chars[..5].iter().collect::<String>(),
        chars[chars.len() - 2..].iter().collect::<String>()
    )
}

fn key_list(title: String, entries: KeyEntries) -> impl IntoView {
    let total = entries.len();
    let shown: KeyEntries = entries.into_iter().take(100).collect();
    view! {
        <div class="field">
            <p class="field__label">{title}</p>
            <dl class="kv">
                {shown.into_iter().map(|(key, name)| view! {
                    <dt>{name}</dt>
                    <dd>{mask_key(&key)}</dd>
                }).collect_view()}
            </dl>
            {(total > 100).then(|| view! {
                <p class="field__help">{format!("…and {} more", total - 100)}</p>
            })}
        </div>
    }
}

#[derive(Clone, Copy)]
struct BgrState {
    app: AppState,
    name: StoredValue<String>,
    loading: RwSignal<bool>,
    load_error: RwSignal<Option<String>>,
    loaded: RwSignal<bool>,
    unused: RwSignal<KeyEntries>,
    used: RwSignal<KeyEntries>,
    input: RwSignal<String>,
    busy: RwSignal<bool>,
    confirm_clear: RwSignal<bool>,
    activated: RwSignal<KeyEntries>,
    load_generation: StoredValue<u64>,
}

impl BgrState {
    fn load(self) {
        if api::mock_mode() {
            // Representative fake keys so the lists render.
            self.unused.set(vec![
                ("AAAAA-BBBBB-CCCC0".to_string(), "Turbo Pug".to_string()),
                ("AAAAA-BBBBB-CCCC1".to_string(), String::new()),
            ]);
            self.used.set(vec![(
                "AAAAA-BBBBB-CCCC2".to_string(),
                "Bad Rats".to_string(),
            )]);
            self.loaded.set(true);
            self.loading.set(false);
            return;
        }
        let Some(generation) = self.load_generation.try_update_value(|generation| {
            *generation += 1;
            *generation
        }) else {
            return;
        };
        self.loading.set(true);
        self.load_error.set(None);
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let path = format!("bot/{}/gamesToRedeemInBackground", api::encode(&name));
            let outcome = api::get_with_timeout(&path, 30_000).await;
            if self.load_generation.try_get_value() != Some(generation) {
                return; // a newer load superseded this one
            }
            match outcome {
                Ok(value) => {
                    // { <name>: { UnusedKeys: {key: name}, UsedKeys: {...} } }
                    let entry = value.get(&name).cloned().unwrap_or(value);
                    let entry = entry.get("Result").cloned().unwrap_or(entry);
                    let _ = self
                        .unused
                        .try_set(entries_from_map(entry.get("UnusedKeys")));
                    let _ = self.used.try_set(entries_from_map(entry.get("UsedKeys")));
                    let _ = self.loaded.try_set(true);
                }
                Err(err) => {
                    let _ = self.loaded.try_set(false);
                    let _ = self.load_error.try_set(Some(err.message));
                }
            }
            let _ = self.loading.try_set(false);
        });
    }

    fn add(self) {
        if self.busy.get_untracked() || !self.loaded.get_untracked() {
            return;
        }
        let new_keys = parse_keys(&self.input.get_untracked());
        if new_keys.is_empty() {
            self.app.err("No game keys detected".to_string());
            return;
        }
        // The POST replaces the whole queue server-side, so merge
        // with the currently queued keys instead of wiping them.
        // Only keys not already queued count as added: reporting
        // every pasted key overstated duplicates as new.
        let mut merged = self.unused.get_untracked();
        let mut known: std::collections::HashSet<String> =
            merged.iter().map(|(key, _)| key.clone()).collect();
        let mut added_keys: KeyEntries = Vec::new();
        for (key, name) in &new_keys {
            if known.insert(key.clone()) {
                merged.push((key.clone(), name.clone()));
                added_keys.push((key.clone(), name.clone()));
            }
        }
        if added_keys.is_empty() {
            self.app
                .ok("Those keys are already in the background redeemer queue");
            return;
        }
        let mut map = Map::new();
        for (key, name) in &merged {
            map.insert(key.clone(), json!(name));
        }
        self.busy.set(true);
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let path = format!("bot/{}/gamesToRedeemInBackground", api::encode(&name));
            let result = api::post_with_timeout(
                &path,
                json!({ "gamesToRedeemInBackground": Value::Object(map) }),
                api::ACTION_TIMEOUT_MS,
            )
            .await;
            let _ = self.busy.try_set(false);
            match result {
                Ok(value) => {
                    // Activated keys come back as a map on some
                    // servers and as { <name>: true } here; either
                    // way the submitted keys are the result.
                    let entry = value.get(&name).cloned().unwrap_or(value);
                    let entry = entry.get("Result").cloned().unwrap_or(entry);
                    let returned = entries_from_map(Some(&entry));
                    let _ = self.activated.try_set(if returned.is_empty() {
                        added_keys.clone()
                    } else {
                        returned
                    });
                    let _ = self.input.try_set(String::new());
                    let _ = self.confirm_clear.try_set(false);
                    self.app.ok(format!(
                        "{} {} added to the background redeemer",
                        added_keys.len(),
                        if added_keys.len() == 1 { "key" } else { "keys" }
                    ));
                    self.load();
                    self.app.refresh_bots().await;
                }
                Err(err) => self.app.err(err.message),
            }
        });
    }

    fn clear(self) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let path = format!("bot/{}/gamesToRedeemInBackground", api::encode(&name));
            let result = api::del_with_timeout(&path, api::ACTION_TIMEOUT_MS).await;
            let _ = self.busy.try_set(false);
            let _ = self.confirm_clear.try_set(false);
            match result {
                Ok(_) => {
                    let _ = self.unused.try_set(Vec::new());
                    let _ = self.used.try_set(Vec::new());
                    let _ = self.activated.try_set(Vec::new());
                    self.app.ok("Background redeemer keys cleared".to_string());
                    self.load();
                    self.app.refresh_bots().await;
                }
                Err(err) => self.app.err(err.message),
            }
        });
    }
}

#[component]
pub fn BgrPage(name: String) -> impl IntoView {
    let app = use_app();
    let name_store = StoredValue::new(name.clone());
    missing_bot_redirect(app, name_store);
    let state = BgrState {
        app,
        name: name_store,
        loading: RwSignal::new(true),
        load_error: RwSignal::new(None),
        loaded: RwSignal::new(false),
        unused: RwSignal::new(Vec::new()),
        used: RwSignal::new(Vec::new()),
        input: RwSignal::new(String::new()),
        busy: RwSignal::new(false),
        confirm_clear: RwSignal::new(false),
        activated: RwSignal::new(Vec::new()),
        load_generation: StoredValue::new(0),
    };
    state.load();

    let title = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| display_name(app, &bot))
            .unwrap_or_else(|| name_store.get_value())
    });
    let queue_note = Memo::new(move |_| {
        app.bot(&name_store.get_value()).and_then(|bot| {
            (bot.bgr_count != 0).then(|| {
                let text = if bot.bgr_count == 1 {
                    "There is 1 game remaining in the background queue.".to_string()
                } else {
                    format!(
                        "There are {} games remaining in the background queue.",
                        bot.bgr_count
                    )
                };
                // `text` already ends with a period.
                text
            })
        })
    });

    // Parse once per input change, not per view closure.
    let parsed_count = Memo::new(move |_| parse_keys(&state.input.get()).len());
    // Pasted-but-not-added keys are unsaved work: register with
    // the global guard so header nav / browser back / close all
    // ask through the single Unsaved changes dialog (no native
    // confirm here, or the user gets asked twice).
    register_dirty(app, Memo::new(move |_| !state.input.get().is_empty()));
    let close = Callback::new(move |_| {
        app.navigate(Route::Bot(name_store.get_value()));
    });

    view! {
        <ui::Modal wide=false label=format!("Background redeemer for {name}") on_close=close>
            <div class="modal-form">
                <h3 title=name.clone()>{move || title.get()}</h3>
                <p class="modal-form__sub">"Background redeemer"</p>

                {move || state.loading.get().then(|| view! {
                    <div class="guard-wait">{ui::icon("spinner")}</div>
                })}
                {move || state.load_error.get().map(|message| view! {
                    <p class="field__error" role="alert">{message}</p>
                    <div class="modal-form__actions">
                        <button type="button" class="button button--ghost"
                            on:click=move |_| state.load()>
                            "Retry"
                        </button>
                    </div>
                })}
                {move || queue_note.get().map(|note| view! {
                    <p class="field__help">{note}</p>
                })}

                {move || {
                    let unused = state.unused.get();
                    (!unused.is_empty()).then(|| {
                        key_list(
                            format!("{} unused", unused.len()),
                            unused,
                        )
                    })
                }}
                {move || {
                    let used = state.used.get();
                    (!used.is_empty()).then(|| {
                        key_list(format!("{} used", used.len()), used)
                    })
                }}
                {move || {
                    let activated = state.activated.get();
                    (!activated.is_empty()).then(|| {
                        key_list(
                            format!(
                                "The following {} successfully added to BGR",
                                if activated.len() == 1 {
                                    "key was".to_string()
                                } else {
                                    format!("{} keys were", activated.len())
                                }
                            ),
                            activated,
                        )
                    })
                }}

                <div class="field">
                    <label class="field__label" for="bgr-keys">"Add keys"</label>
                    <textarea autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="bgr-keys" class="textarea" spellcheck="false" autofocus=true
                        disabled=move || state.busy.get()
                        placeholder="Insert your keys here\n\nExample:\nAAAAA-BBBBB-CCCC0\nAAAAA-BBBBB-CCCC1\n\nYou can tag the keys with game names:\nAAAAA-BBBBB-CCCC2\tTurbo Pug\nAAAAA-BBBBB-CCCC3\tBad Rats"
                        prop:value=move || state.input.get()
                        on:input=move |ev| state.input.set(event_target_value(&ev))>
                    </textarea>
                    {move || {
                        let text = state.input.get();
                        if text.trim().is_empty() {
                            None
                        } else {
                            let count = parsed_count.get();
                            Some(view! {
                                <p class="field__help">
                                    {if text.len() > MAX_PASTE_BYTES {
                                        "Paste is larger than 200 KB: only the first                                          200 KB will be read, so split it and add the                                          rest separately. "
                                            .to_string()
                                    } else {
                                        String::new()
                                    }}
                                    {if count == 0 {
                                        "No game keys detected".to_string()
                                    } else if count == 1 {
                                        "1 key detected".to_string()
                                    } else {
                                        format!("{count} keys detected")
                                    }}
                                </p>
                            })
                        }
                    }}
                </div>

                {move || state.confirm_clear.get().then(|| view! {
                    <div class="field">
                        <p class="field__label">
                            "Do you want to reset your key files? This clears \
                             used and unused keys."
                        </p>
                        <div class="modal-form__actions">
                            <button type="button" class="button"
                                disabled=move || state.busy.get()
                                on:click=move |_| state.confirm_clear.set(false)>
                                "Cancel"
                            </button>
                            <button type="button" class="button button--danger"
                                disabled=move || state.busy.get()
                                on:click=move |_| state.clear()>
                                {move || if state.busy.get() {
                                    "Resetting…"
                                } else {
                                    "Reset"
                                }}
                            </button>
                        </div>
                    </div>
                })}

                <div class="modal-form__actions">
                    <button type="button" class="button button--ghost"
                        disabled=move || {
                            state.busy.get()
                                || state.loading.get()
                                || (state.unused.get().is_empty()
                                    && state.used.get().is_empty())
                        }
                        on:click=move |_| state.confirm_clear.set(true)>
                        "Reset keys"
                    </button>
                    <button type="button" class="button button--ghost"
                        disabled=move || state.busy.get()
                        on:click=move |_| close.run(())>
                        "Back"
                    </button>
                    <button type="button" class="button"
                        disabled=move || {
                            state.busy.get()
                                || state.loading.get()
                                || !state.loaded.get()
                                || parsed_count.get() == 0
                        }
                        on:click=move |_| state.add()>
                        {move || if state.busy.get() {
                            "Adding…"
                        } else {
                            "Add keys"
                        }}
                    </button>
                </div>
            </div>
        </ui::Modal>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_parse_and_mask() {
        let keys = parse_keys("AAAAA-BBBBB-CCCC0 Turbo Pug\nAAAAA-BBBBB-CCCC0\n");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].1, "Turbo Pug");
        assert_eq!(mask_key("AAAAA-BBBBB-CCCC0"), "AAAAA…C0");
        assert!(!mask_key("AAAAA-BBBBB-CCCC0").contains("BBBBB"));
    }

    #[test]
    fn bot_name_rules() {
        assert!(bot_name_error("Friday").is_none());
        assert!(bot_name_error("xrf").is_some());
        assert!(bot_name_error("a/b").is_some());
        assert!(bot_name_error("").is_some());
    }
}
