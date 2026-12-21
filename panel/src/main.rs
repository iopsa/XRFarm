//! XRFarm panel, rewritten in Rust (Leptos CSR -> WebAssembly).
//! Same IPC contract and design as the previous panel in ../panel,
//! original implementation (MIT-clean).

mod api;
mod model;
mod pages;
mod state;
mod ui;

use api::AuthStatus;
use leptos::prelude::*;
use state::{AppState, Route};
use wasm_bindgen::prelude::*;

fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    search.trim_start_matches('?').split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| api::decode(v))
    })
}

/// `?mock=1` seeds fake data for screenshots/design work without a
/// backend. Never active unless explicitly requested in the URL.
fn seed_mock(app: AppState) {
    let payload = serde_json::json!({
        "Friday": {
            "BotName": "Friday", "KeepRunning": true, "IsConnectedAndLoggedOn": true,
            "LifecycleState": "running", "RequiredInput": 0,
            "BotConfig": { "Enabled": true, "SteamLogin": "friday" },
            "CardsFarmer": {
                "Paused": false, "TimeRemaining": "01:24:00",
                "GamesToFarm": [
                    { "AppID": 1172380, "GameName": "Banishers: Ghosts of New Eden", "CardsRemaining": 2 },
                    { "AppID": 3061810, "GameName": "Yakuza Kiwami 3", "CardsRemaining": 1 }
                ],
                "CurrentGamesFarming": [
                    { "AppID": 1172380, "GameName": "Banishers: Ghosts of New Eden", "CardsRemaining": 2 }
                ],
                "CurrentGamesPlaying": []
            }
        },
        "Main": {
            "BotName": "Main", "KeepRunning": true, "IsConnectedAndLoggedOn": true,
            "LifecycleState": "running", "RequiredInput": 0,
            "PlayingBlocked": true, "PlayingBlockedAppID": 2050650,
            "PlayingBlockedGameName": "Enlisted",
            "BotConfig": { "Enabled": true, "SteamLogin": "main" },
            "CardsFarmer": { "Paused": false, "TimeRemaining": "00:00:00",
                "GamesToFarm": [], "CurrentGamesFarming": [], "CurrentGamesPlaying": [] }
        },
        "Monday": {
            "BotName": "Monday", "KeepRunning": true, "IsConnectedAndLoggedOn": true,
            "LifecycleState": "running", "RequiredInput": 0,
            "BotConfig": { "Enabled": true, "SteamLogin": "monday" },
            "CardsFarmer": { "Paused": false, "TimeRemaining": "00:00:00",
                "GamesToFarm": [], "CurrentGamesFarming": [],
                "CurrentGamesPlaying": [{ "AppID": 730, "GameName": "Counter-Strike 2", "CardsRemaining": 0 }] }
        },
        "Sunday": {
            "BotName": "Sunday", "KeepRunning": true, "IsConnectedAndLoggedOn": true,
            "LifecycleState": "running", "RequiredInput": 0,
            "BotConfig": { "Enabled": true, "SteamLogin": "sunday" },
            "CardsFarmer": { "Paused": false, "TimeRemaining": "00:00:00",
                "GamesToFarm": [], "CurrentGamesFarming": [], "CurrentGamesPlaying": [] }
        },
        "Tuesday": {
            "BotName": "Tuesday", "KeepRunning": true, "IsConnectedAndLoggedOn": true,
            "LifecycleState": "running", "RequiredInput": 0,
            "BotConfig": { "Enabled": true, "SteamLogin": "tuesday" },
            "CardsFarmer": {
                "Paused": false, "TimeRemaining": "00:46:00",
                "GamesToFarm": [{ "AppID": 3061810, "GameName": "Yakuza Kiwami 3", "CardsRemaining": 2 }],
                "CurrentGamesFarming": [{ "AppID": 3061810, "GameName": "Yakuza Kiwami 3", "CardsRemaining": 2 }],
                "CurrentGamesPlaying": []
            }
        }
    });
    let mut bots: Vec<model::Bot> = payload
        .as_object()
        .map(|map| map.values().filter_map(model::Bot::from_value).collect())
        .unwrap_or_default();
    bots.sort_by(|a, b| a.name.cmp(&b.name));
    app.bots.set(bots);
    app.bots_loaded.set(true);
    app.xrf.set(state::XrfInfo {
        version: "0.3.0".into(),
        build_variant: "Generic".into(),
        memory_kb: 62 * 1024,
        start_ms: js_sys::Date::now() - 3.0 * 86400_000.0,
        global_config: serde_json::json!({}),
    });
    app.auth.set(Some(AuthStatus::Authenticated));
}

#[component]
fn App() -> impl IntoView {
    let app = AppState::new();
    provide_context(app);
    ui::use_dot_tracking();

    let mock = query_param("mock").is_some();
    if let Some(theme) = query_param("theme") {
        app.dark.set(theme != "light");
    }

    // Initial auth probe: reload requires login again because the
    // password lives in memory only (same as the previous panel).
    {
        let app = app;
        leptos::task::spawn_local(async move {
            if mock {
                seed_mock(app);
                return;
            }
            let status = api::probe_status().await;
            app.auth.set(Some(status));
            if status == AuthStatus::Authenticated {
                app.fetch_preferences().await;
                app.refresh_xrf().await;
                app.refresh_bots().await;
            }
        });
    }

    // Polling: bots 2.5s (1s while transitional, 30s hidden),
    // xrf info 60s, clock 1s. Mirrors the previous store intervals.
    Effect::new(move |_| {
        let Some(window) = web_sys::window() else { return };
        let tick = Closure::wrap(Box::new(move || {
            app.now_ms.set(js_sys::Date::now());
        }) as Box<dyn FnMut()>);
        let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(
            tick.as_ref().unchecked_ref(),
            1000,
        );
        tick.forget();
    });
    if !mock {
        Effect::new(move |_| {
            fn schedule(app: AppState, delay_ms: i32) {
                set_timeout(
                    move || {
                        leptos::task::spawn_local(async move {
                            let mut delay = 2500;
                            if app.authenticated() {
                                app.refresh_bots().await;
                                let transitional = app.bots.with_untracked(|bots| {
                                    bots.iter().any(|b| b.transitional())
                                });
                                if transitional {
                                    delay = 1000;
                                }
                            }
                            let hidden = web_sys::window()
                                .and_then(|w| w.document())
                                .map(|d| d.hidden())
                                .unwrap_or(false);
                            if hidden {
                                delay = 30000;
                            }
                            schedule(app, delay);
                        });
                    },
                    std::time::Duration::from_millis(delay_ms as u64),
                );
            }
            schedule(app, 2500);

            fn schedule_xrf(app: AppState) {
                set_timeout(
                    move || {
                        leptos::task::spawn_local(async move {
                            if app.authenticated() {
                                app.refresh_xrf().await;
                            }
                            schedule_xrf(app);
                        });
                    },
                    std::time::Duration::from_millis(60000),
                );
            }
            schedule_xrf(app);
        });
    }

    // Back/forward buttons.
    Effect::new(move |_| {
        let Some(window) = web_sys::window() else { return };
        let on_pop = Closure::wrap(Box::new(move |_: web_sys::Event| {
            if let Some(path) = web_sys::window().and_then(|w| w.location().pathname().ok()) {
                app.route.set(Route::parse(&path));
            }
        }) as Box<dyn FnMut(web_sys::Event)>);
        let _ = window
            .add_event_listener_with_callback("popstate", on_pop.as_ref().unchecked_ref());
        on_pop.forget();
    });

    let page = move || {
        let route = app.route.get();
        let auth = app.auth.get();
        match auth {
            None => view! { <div class="content"><main class="main-container"><ui::Skeleton/></main></div> }.into_any(),
            Some(AuthStatus::Authenticated) => match route {
                Route::Bots => view! { <pages::bots::BotsPage/> }.into_any(),
                Route::Bot(name) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_modal::BotModal name=name/>
                }.into_any(),
                Route::BotConfig(name) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_config::BotConfigPage name=name/>
                }.into_any(),
                Route::BotCreate => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_forms::CreateBot/>
                }.into_any(),
                Route::BotCopy(name) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_forms::CopyBot name=name/>
                }.into_any(),
                Route::BotDelete(name) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_forms::DeleteBot name=name/>
                }.into_any(),
                Route::BotInput(name, kind) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_forms::BotInput name=name kind=kind/>
                }.into_any(),
                Route::BotBgr(name) => view! {
                    <pages::bots::BotsPage/>
                    <pages::bot_forms::BgrPage name=name/>
                }.into_any(),
                Route::Commands => view! { <pages::commands::CommandsPage/> }.into_any(),
                Route::Log => view! { <pages::log::LogPage/> }.into_any(),
                Route::Config => view! { <pages::config_page::ConfigPage/> }.into_any(),
                Route::MassEditor => view! { <pages::mass::MassPage/> }.into_any(),
                Route::Welcome => view! { <pages::setup::WelcomePage/> }.into_any(),
                Route::Setup => view! { <pages::bots::BotsPage/> }.into_any(),
            },
            Some(_) => match route {
                Route::Welcome => view! { <pages::setup::WelcomePage/> }.into_any(),
                _ => view! { <pages::setup::SetupPage/> }.into_any(),
            },
        }
    };

    view! {
        <div class=move || if app.dark.get() { "app app--dark-mode" } else { "app" }
            style=move || {
                let (r, g, b) = state::accent_rgb(&app.accent.get());
                format!("--accent:{};--accent-rgb:{r},{g},{b}", app.accent.get())
            }>
            <div class="dot-halo"></div>
            <div class="dot-glow"></div>
            <div class="edge-blur edge-blur--top"></div>
            <div class="edge-blur edge-blur--bottom"></div>
            {move || app.authenticated().then(|| view! { <ui::Header/> })}
            {page}
            {move || app.authenticated().then(|| view! { <ui::Footer/> })}
            <ui::Toasts/>
        </div>
    }
}

fn main() {
    console_error_panic_hook::set_once();
    mount_to_body(App);
}
