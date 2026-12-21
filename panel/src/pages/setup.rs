//! Setup (login) and Welcome pages. The IPC password lives in
//! memory only; a successful login also mints a persistent
//! backend session cookie, so reloads stay logged in until
//! logout (user decision 2026-12-22).

use crate::api::{self, AuthStatus};
use crate::state::{storage_get, storage_set, use_app, Route};
use crate::ui;
use leptos::prelude::*;
use serde_json::json;
use wasm_bindgen::JsCast;

/// Plain-language text for a non-authenticated status, mirroring
/// the previous Setup page messages.
fn status_message(status: AuthStatus) -> Option<&'static str> {
    match status {
        AuthStatus::Authenticated => None,
        AuthStatus::Unauthorized => Some("Please enter your IPC password."),
        AuthStatus::NoIpcPassword => Some(
            "No IPCPassword is set, so the panel only answers local (loopback) \
             requests. Set an IPC password in the XRF config to allow remote access.",
        ),
        AuthStatus::Forbidden => Some(
            "This request was rejected as cross-origin. Open the panel from \
             its own address, not through another site.",
        ),
        AuthStatus::RateLimited => Some("Too many requests. Please wait a while and try again."),
        AuthStatus::GatewayTimeout => {
            Some("Gateway timeout. XRFarm may be restarting; try again in a few seconds.")
        }
        AuthStatus::NetworkError => {
            Some("Lost connection to XRFarm. Check that it is running, then try again.")
        }
        AuthStatus::NotConnected => {
            Some("Unable to connect to the XRFarm IPC server. Make sure XRFarm is running!")
        }
    }
}

#[component]
pub fn SetupPage() -> impl IntoView {
    let app = use_app();
    let password = RwSignal::new(String::new());
    let show_password = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(Option::<String>::None);
    let input_ref = NodeRef::<leptos::html::Input>::new();

    Effect::new(move |_| {
        if let Some(input) = input_ref.get() {
            let _ = input.focus();
        }
    });

    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let typed = password.get_untracked();
        let typed_nonempty = !typed.is_empty();
        // The route the user actually asked for (deep link to a
        // bot / page, or the Setup/Bots landing). Captured now:
        // after login only a Setup/Bots landing runs the
        // home/Welcome logic; a deep link stays where it pointed
        // instead of being hijacked to Bots.
        let intended = app.route.get_untracked();
        busy.set(true);
        error.set(None);
        // Capture the element now: reading the NodeRef after the
        // await could touch a disposed page (popstate away).
        let input_element = input_ref.get();
        leptos::task::spawn_local(async move {
            // An empty field with a non-Unauthorized status means
            // "check again" (server was down / restarting): probe
            // without touching the stored password.
            let status =
                if typed.is_empty() && app.auth.get_untracked() != Some(AuthStatus::Unauthorized) {
                    api::probe_status().await
                } else {
                    api::set_password(Some(typed));
                    api::probe_status().await
                };
            match status {
                AuthStatus::Authenticated => {
                    // Persist this login until manual logout. Only
                    // when a password was actually typed: an empty
                    // "check again" probe that succeeds via an
                    // existing session must not mint another one.
                    if typed_nonempty {
                        api::create_session().await;
                    }
                    app.fetch_preferences().await;
                    app.refresh_xrf().await;
                    // Load bots BEFORE flipping auth: the moment
                    // auth lands, the deep-linked overlay/page
                    // renders, and an empty list would trip its
                    // missing-bot redirect to Bots.
                    let loaded = app.refresh_bots().await;
                    app.auth.set(Some(AuthStatus::Authenticated));
                    let _ = busy.try_set(false);
                    // Route changed while logging in (popstate):
                    // the user is already somewhere else on
                    // purpose; do not navigate over them.
                    if app.route.get_untracked() != intended {
                        return;
                    }
                    let has_bots = app.bots.with_untracked(|bots| !bots.is_empty());
                    if loaded && has_bots {
                        storage_set("setup-complete", &json!(true));
                    }
                    // Home logic from the previous router, only
                    // for a Setup/Bots landing: no bots and setup
                    // never completed -> Welcome (which leads to
                    // creating the first bot); otherwise Bots. A
                    // deep link (bot, config, commands, Welcome,
                    // ...) stays exactly where it pointed.
                    if matches!(intended, Route::Setup | Route::Bots) {
                        let setup_complete = storage_get("setup-complete") == Some(json!(true));
                        if loaded && !has_bots && !setup_complete {
                            app.navigate_replace(Route::Welcome);
                        } else {
                            app.navigate_replace(Route::Bots);
                        }
                    }
                }
                AuthStatus::Unauthorized => {
                    api::set_password(None);
                    let _ = busy.try_set(false);
                    let _ = password.try_set(String::new());
                    let _ = show_password.try_set(false);
                    app.auth.set(Some(AuthStatus::Unauthorized));
                    let _ = error.try_set(Some(
                        "Invalid password! Repeated failures temporarily ban this address."
                            .to_string(),
                    ));
                    if let Some(input) = &input_element {
                        if input.is_connected() {
                            let _ = input.focus();
                        }
                    }
                }
                other => {
                    // Keep the typed password for a retry, but do
                    // not leave it armed in the API client.
                    api::set_password(None);
                    let _ = busy.try_set(false);
                    app.auth.set(Some(other));
                    let _ = error.try_set(status_message(other).map(str::to_string));
                }
            }
        });
    };

    view! {
        <div class="setup">
            <div class="setup__card" style="position:relative">
                <button type="button" class="bot-action"
                    style="position:absolute;top:1rem;right:1rem"
                    aria-label="Toggle dark mode"
                    on:click=move |_| app.set_dark(!app.dark.get_untracked())>
                    {move || if app.dark.get() { ui::icon("sun") } else { ui::icon("moon") }}
                </button>
                <img class="setup__logo" src="/logo.png" alt="XinuRustyFarm"/>
                <h1 class="setup__title">"XinuRustyFarm"</h1>
                <p class="setup__subtitle">
                    {move || match app.auth.get() {
                        Some(AuthStatus::Unauthorized) | None => {
                            "Enter the panel password to continue.".to_string()
                        }
                        Some(status) => status_message(status)
                            .unwrap_or("Enter the panel password to continue.")
                            .to_string(),
                    }}
                </p>
                <div class="field">
                    <label class="field__label" for="setup-password">"Password"</label>
                    <div class="input-wrap">
                        <input id="setup-password" class="input" node_ref=input_ref
                            type=move || if show_password.get() { "text" } else { "password" }
                            autocomplete="current-password"
                            prop:value=move || password.get()
                            on:input=move |ev| {
                                if let Some(target) = ev.target() {
                                    if let Ok(input) =
                                        target.dyn_into::<web_sys::HtmlInputElement>()
                                    {
                                        password.set(input.value());
                                    }
                                }
                            }
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                if ev.key() == "Enter" {
                                    submit();
                                }
                            }/>
                        <button type="button" class="input-eye"
                            aria-label=move || if show_password.get() {
                                "Hide password"
                            } else {
                                "Show password"
                            }
                            on:click=move |_| show_password.update(|shown| *shown = !*shown)>
                            {move || if show_password.get() {
                                ui::icon("eye-off")
                            } else {
                                ui::icon("eye")
                            }}
                        </button>
                    </div>
                    {move || error.get().map(|message| view! {
                        <p class="field__error" role="alert">{message}</p>
                    })}
                </div>
                <button type="button" class="button" disabled=move || busy.get()
                    on:pointermove=move |ev| ui::magnetic(&ev)
                    on:pointerleave=move |ev| ui::magnetic_reset(&ev)
                    on:click=move |_| submit()>
                    {move || if busy.get() {
                        view! { {ui::icon("spinner")} " Checking…" }.into_any()
                    } else if password.get().is_empty()
                        && app.auth.get() != Some(AuthStatus::Unauthorized)
                    {
                        view! { "Refresh" }.into_any()
                    } else {
                        view! { "LogIn" }.into_any()
                    }}
                </button>
                <p class="setup__version">
                    {move || {
                        // Before login the authenticated xrf endpoint
                        // answers 401, so app.xrf.version is still
                        // empty; fall back to the panel's compile-time
                        // version (kept in lockstep with the backend)
                        // so the footer shows on the login page too.
                        let backend = app.xrf.get().version;
                        let backend = backend.trim().trim_start_matches('v');
                        let version = if backend.is_empty() {
                            env!("CARGO_PKG_VERSION")
                        } else {
                            backend
                        };
                        format!("XRF v{version}")
                    }}
                </p>
            </div>
        </div>
    }
}

#[component]
pub fn WelcomePage() -> impl IntoView {
    let app = use_app();
    // Visiting Welcome ends the first-time detour (previous behaviour).
    storage_set("first-time", &json!(false));

    let get_started = move || {
        if app.authenticated() {
            if app.bots.with_untracked(|bots| bots.is_empty()) {
                app.navigate(Route::BotCreate);
            } else {
                app.navigate(Route::Bots);
            }
        } else {
            app.navigate(Route::Setup);
        }
    };

    view! {
        <div class="setup">
            <div class="setup__card" style="position:relative">
                <button type="button" class="bot-action"
                    style="position:absolute;top:1rem;right:1rem"
                    aria-label="Toggle dark mode"
                    on:click=move |_| app.set_dark(!app.dark.get_untracked())>
                    {move || if app.dark.get() { ui::icon("sun") } else { ui::icon("moon") }}
                </button>
                <img class="setup__logo" src="/logo.png" alt="XinuRustyFarm"/>
                <h1 class="setup__title">"Welcome"</h1>
                <p class="setup__subtitle">
                    "Welcome to XinuRustyFarm, the web interface for your Steam bot farm."
                </p>
                <ul style="text-align:left;line-height:1.7;margin:0 0 1.6em;padding-left:1.3em">
                    <li>"Farm trading cards across all your bots at once"</li>
                    <li>"Idle games, farming queue and blacklist per bot"</li>
                    <li>"Loot, transfer and trade rules without asking every time"</li>
                    <li>"Console commands and a live log, right in the panel"</li>
                    <li>"Mass Editor: one change applied to many bots"</li>
                </ul>
                {move || (app.authenticated()
                    && app.bots.with(|bots| bots.is_empty()))
                .then(|| view! {
                    <p class="setup__subtitle">"The following things should be done:"</p>
                    <ul style="text-align:left;line-height:1.7;margin:0 0 1.6em;padding-left:1.3em">
                        <li>"Create a bot"</li>
                    </ul>
                })}
                <button type="button" class="button"
                    on:pointermove=move |ev| ui::magnetic(&ev)
                    on:pointerleave=move |ev| ui::magnetic_reset(&ev)
                    on:click=move |_| get_started()>
                    "Get started"
                </button>
            </div>
        </div>
    }
}
