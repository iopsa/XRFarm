//! Bot detail modal: profile, action circles (config / 2FA token /
//! pause-resume / start-stop / delete), copy + background redeemer
//! entry points, farming pills and game tiles. Behaviour mirrors
//! the previous panel's modals/Bot.vue + Bot/Games.vue, with the 2FA
//! token and copy/BGR rows the panel adds here.

use crate::api;
use crate::model::{humanize_remaining, timespan_seconds, wallet_is_positive, BotStatus, Game};
use crate::pages::bots::{display_name, input_label, setting_bool, BotAvatar};
use crate::state::{use_app, AppState, Route};
use crate::ui;
use leptos::prelude::*;
use serde_json::json;

#[derive(Clone, Copy)]
struct ModalState {
    app: AppState,
    name: StoredValue<String>,
    busy: RwSignal<bool>,
    token_busy: RwSignal<bool>,
    /// Lifecycle state a start/stop click is waiting to reach; the
    /// spinner stays up until the server reports it (or a fallback
    /// timeout), so a stale poll cannot flash the old icon.
    pending_target: RwSignal<Option<&'static str>>,
    token: RwSignal<Option<String>>,
    token_expires_ms: RwSignal<f64>,
}

impl ModalState {
    fn run_action(self, action: &'static str) {
        if self.busy.get_untracked() {
            return;
        }
        let target = match action {
            "start" => Some("running"),
            "stop" => Some("stopped"),
            _ => None,
        };
        if target.is_some() && self.pending_target.get_untracked().is_some() {
            return;
        }
        self.busy.set(true);
        if let Some(target) = target {
            self.pending_target.set(Some(target));
            // Absolute fallback so a hung request cannot lock the
            // button forever.
            let pending = self.pending_target;
            set_timeout(
                move || {
                    if pending.try_get_untracked() == Some(Some(target)) {
                        let _ = pending.try_set(None);
                    }
                },
                std::time::Duration::from_millis(120_000),
            );
        }
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let body = if action == "pause" {
                json!({ "permanent": true })
            } else {
                json!({})
            };
            let result = api::bot_action(&name, action, Some(body)).await;
            self.app.refresh_bots().await;
            // try_set: modal may have closed during the request.
            let _ = self.busy.try_set(false);
            match result {
                Ok(message) => {
                    let text = if message.trim().is_empty() {
                        match action {
                            "start" => format!("Starting {name}…"),
                            "stop" => format!("Stopping {name}…"),
                            "pause" => format!("{name} paused"),
                            "resume" => format!("{name} resumed"),
                            _ => format!("{name}: done"),
                        }
                    } else {
                        message
                    };
                    self.app.ok(text);
                    if let Some(target) = target {
                        // Request finished but the store may not
                        // confirm the target yet: keep the spinner
                        // for one poll cycle (the effect clears it
                        // as soon as the target state lands).
                        let pending = self.pending_target;
                        set_timeout(
                            move || {
                                if pending.try_get_untracked() == Some(Some(target)) {
                                    let _ = pending.try_set(None);
                                }
                            },
                            std::time::Duration::from_millis(4000),
                        );
                    }
                }
                Err(err) => {
                    let _ = self.pending_target.try_set(None);
                    self.app.err(err.message);
                }
            }
        });
    }

    fn fetch_token(self) {
        if self.token_busy.get_untracked() {
            return;
        }
        self.token_busy.set(true);
        // A fresh fetch replaces (and re-arms expiry for) any
        // code already on screen.
        self.token.set(None);
        let name = self.name.get_value();
        leptos::task::spawn_local(async move {
            let path = format!("bot/{}/twoFactorAuthentication/token", api::encode(&name));
            let result = api::get_with_timeout(&path, 15_000).await;
            if self.token_busy.try_get_untracked().is_none() {
                return; // modal closed meanwhile: no stale toast/code
            }
            let _ = self.token_busy.try_set(false);
            match result {
                Ok(value) => {
                    // Nested per-bot envelope:
                    // { <name>: { Success, Message, Result: "ABC12" } }
                    // (fall back to a bare string / Result string).
                    let entry = value.get(&name).cloned();
                    if let Some(entry) = &entry {
                        if entry.get("Success").and_then(|v| v.as_bool()) == Some(false) {
                            let message = entry
                                .get("Message")
                                .and_then(|v| v.as_str())
                                .filter(|m| !m.is_empty())
                                .unwrap_or("No 2FA token available for this bot")
                                .to_string();
                            self.app.err(message);
                            return;
                        }
                    }
                    let code = entry
                        .as_ref()
                        .and_then(|e| e.get("Result"))
                        .and_then(|v| v.as_str())
                        .or_else(|| value.as_str())
                        .or_else(|| value.get("Result").and_then(|v| v.as_str()))
                        .map(str::to_string);
                    match code {
                        Some(code) if !code.is_empty() => {
                            // Steam codes roll every 30s; the exact
                            // phase is unknown here, so show the code
                            // for at most 25s and then clear it
                            // instead of leaving a stale code up.
                            let expires = js_sys::Date::now() + 25_000.0;
                            self.token_expires_ms.set(expires);
                            self.token.set(Some(code));
                            let token = self.token;
                            let expires_signal = self.token_expires_ms;
                            set_timeout(
                                move || {
                                    if expires_signal.try_get_untracked() == Some(expires) {
                                        let _ = token.try_set(None);
                                    }
                                },
                                std::time::Duration::from_millis(25_000),
                            );
                        }
                        _ => self
                            .app
                            .err("No 2FA token available for this bot".to_string()),
                    }
                }
                Err(err) => self.app.err(err.message),
            }
        });
    }
}

fn wallet_text(balance: &str, currency: i64) -> Option<String> {
    // WalletBalance is an exact decimal amount (12.34), not
    // minor units; display it as sent, never via f64 division.
    if !wallet_is_positive(balance) {
        return None;
    }
    // Steam ECurrencyCode for the common cases; the foundation has
    // no currency-code table from the xrf payload yet, so unknown
    // codes show the bare amount.
    let code = match currency {
        1 => Some("USD"),
        2 => Some("GBP"),
        3 => Some("EUR"),
        5 => Some("RUB"),
        7 => Some("BRL"),
        8 => Some("JPY"),
        10 => Some("IDR"),
        11 => Some("MYR"),
        12 => Some("PHP"),
        13 => Some("SGD"),
        14 => Some("THB"),
        15 => Some("VND"),
        16 => Some("KRW"),
        20 => Some("CAD"),
        21 => Some("AUD"),
        22 => Some("NZD"),
        23 => Some("CNY"),
        24 => Some("INR"),
        29 => Some("HKD"),
        30 => Some("TWD"),
        _ => None,
    };
    Some(match code {
        Some(code) => format!("Wallet: {balance} {code}"),
        None => format!("Wallet: {balance}"),
    })
}

#[component]
fn GameTile(game: Game) -> impl IntoView {
    let failed = RwSignal::new(false);
    let label = if game.name.is_empty() {
        game.app_id.to_string()
    } else {
        game.name.clone()
    };
    let title = if game.cards_remaining > 0 {
        format!("{label} — {} cards remaining", game.cards_remaining)
    } else {
        label.clone()
    };
    // Mock mode is fully offline: no Steam CDN header images.
    let header = if api::mock_mode() {
        None
    } else {
        game.header_image.clone()
    };
    let tile = view! {
        <div class="bot-game__background">
            {match header {
                Some(url) => view! {
                    {move || if failed.get() {
                        view! {
                            <div style="background:linear-gradient(135deg,var(--accent),var(--color-input));height:100%;min-height:3.2em;width:100%"></div>
                        }.into_any()
                    } else {
                        let url = url.clone();
                        view! {
                            <img src=url alt="" loading="lazy" decoding="async"
                                on:error=move |_| failed.set(true)/>
                        }.into_any()
                    }}
                }.into_any(),
                None => view! {
                    <div style="background:linear-gradient(135deg,var(--accent),var(--color-input));height:100%;min-height:3.2em;width:100%"></div>
                }.into_any(),
            }}
        </div>
        <div class="bot-game__info">
            <span class="bot-game__name">{label}</span>
        </div>
    };
    if game.app_id != 0 && !api::mock_mode() {
        view! {
            <div class="bot-game" title=title>
                <a href=format!("https://store.steampowered.com/app/{}/", game.app_id)
                    target="_blank" rel="noreferrer noopener">
                    {tile}
                </a>
            </div>
        }
        .into_any()
    } else {
        view! { <div class="bot-game" title=title>{tile}</div> }.into_any()
    }
}

#[component]
pub fn BotModal(name: String) -> impl IntoView {
    let app = use_app();
    let state = ModalState {
        app,
        name: StoredValue::new(name.clone()),
        busy: RwSignal::new(false),
        token_busy: RwSignal::new(false),
        pending_target: RwSignal::new(None),
        token: RwSignal::new(None),
        token_expires_ms: RwSignal::new(0.0),
    };
    let name_store = state.name;

    // A loaded list without this bot means it is gone: close.
    // Replace, not push, or Back returns to the dead overlay and
    // this redirect fires again (history trap).
    Effect::new(move |_| {
        if app.bots_loaded.get() && app.bot(&name_store.get_value()).is_none() {
            app.navigate_replace(Route::Bots);
        }
    });
    // Clear the start/stop spinner when the target state lands.
    Effect::new(move |_| {
        if let Some(target) = state.pending_target.get() {
            if let Some(bot) = app.bot(&name_store.get_value()) {
                if bot.lifecycle == target {
                    state.pending_target.set(None);
                }
            }
        }
    });

    // Narrow memos so a poll that only moves time remaining does
    // not recreate the profile/actions/games DOM.
    let profile = Memo::new(move |_| {
        app.bot(&name_store.get_value()).map(|bot| {
            (
                display_name(app, &bot),
                bot.status_text(),
                wallet_text(&bot.wallet_balance, bot.wallet_currency),
                bot.badge_text(),
                bot.status().class(),
            )
        })
    });
    let steam_id = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .and_then(|bot| bot.steam_id)
            .filter(|id| id != "0")
    });
    // Per-field memos for the action rows: each button attribute
    // subscribes to exactly the field it shows, and the row DOM
    // below is static, so a poll (or a busy/pending flip) never
    // remounts a focused button and drops focus to <body>.
    let present = Memo::new(move |_| app.bot(&name_store.get_value()).is_some());
    let lifecycle = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| bot.lifecycle)
            .unwrap_or_default()
    });
    let paused = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| bot.paused)
            .unwrap_or(false)
    });
    let required_input = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| bot.required_input)
            .unwrap_or(0)
    });
    let bgr_count = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| bot.bgr_count)
            .unwrap_or(0)
    });
    // (is_farming, games_to_farm, time_seconds, cards)
    let farming = Memo::new(move |_| {
        app.bot(&name_store.get_value()).map(|bot| {
            (
                bot.status() == BotStatus::Farming,
                bot.games_to_farm.len(),
                timespan_seconds(&bot.time_remaining),
                bot.cards_remaining(),
            )
        })
    });
    let transitional =
        Memo::new(move |_| matches!(lifecycle.get().as_str(), "queued" | "starting" | "stopping"));
    let running = Memo::new(move |_| lifecycle.get() == "running");
    let stopped = Memo::new(move |_| lifecycle.get() == "stopped");
    // Start/stop button is in its spinner ("Working") state.
    let working = Memo::new(move |_| {
        transitional.get()
            || state.pending_target.get().is_some()
            || (!running.get() && !stopped.get())
    });
    let pause_visible = Memo::new(move |_| {
        running.get() && !transitional.get() && state.pending_target.get().is_none()
    });
    let games = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| {
                if !bot.current_farming.is_empty() {
                    bot.current_farming.clone()
                } else if !bot.current_playing.is_empty() {
                    bot.current_playing.clone()
                } else {
                    bot.games_to_farm.clone()
                }
            })
            .unwrap_or_default()
    });
    let games_empty = Memo::new(move |_| games.get().is_empty());
    let limit = RwSignal::new(48usize);

    let close = Callback::new(move |_| app.navigate(Route::Bots));

    view! {
        <ui::Modal wide=false label=format!("Bot {name}") on_close=close>
            <div class="modal-form">
                <div class=move || format!(
                        "bot-profile {}",
                        profile.get().map(|p| p.4).unwrap_or("status--offline"),
                    )>
                    {move || match steam_id.get() {
                        Some(id) if !api::mock_mode() => view! {
                            <a href=format!("https://steamcommunity.com/profiles/{id}")
                                target="_blank" rel="noreferrer noopener"
                                aria-label="Steam profile">
                                <BotAvatar name=name_store.get_value() class="bot-profile__avatar"/>
                            </a>
                        }.into_any(),
                        _ => view! {
                            <BotAvatar name=name_store.get_value() class="bot-profile__avatar"/>
                        }.into_any(),
                    }}
                    <div class="bot-profile__meta">
                        <h3 class="bot-profile__name" title=name.clone()>
                            {move || profile.get()
                                .map(|p| p.0)
                                .unwrap_or_else(|| name_store.get_value())}
                        </h3>
                        <p class="bot-profile__status">
                            {move || profile.get().map(|p| p.1).unwrap_or_default()}
                        </p>
                        {move || profile.get().and_then(|p| p.2).map(|wallet| view! {
                            <p class="field__help">{wallet}</p>
                        })}
                        {move || profile.get().and_then(|p| p.3).map(|badge| view! {
                            <p class="field__help">{badge}</p>
                        })}
                    </div>
                </div>

                {move || (!present.get()).then(|| {
                    if app.bots_stale.get() && !app.bots_loaded.get() {
                        view! {
                            <p class="field__error" role="alert">
                                "Could not load this bot — check the connection and reopen."
                            </p>
                        }.into_any()
                    } else {
                        view! {
                            <div class="guard-wait">{ui::icon("spinner")}</div>
                        }.into_any()
                    }
                })}

                // Static action row: buttons never remount. State
                // changes only flip reactive attributes/icons, and
                // busy/working use aria-disabled (not disabled) so
                // a focused button keeps focus; click dispatch
                // reads the current state and ignores clicks that
                // are not valid right now.
                <div class="bot-profile__actions"
                    style=move || if present.get() { "" } else { "display:none" }>
                    <button type="button" class="bot-action" title="Bot config"
                        aria-label="Bot config"
                        on:click=move |_| {
                            app.navigate(Route::BotConfig(name_store.get_value()))
                        }>
                        {ui::icon("wrench")}
                    </button>
                    <button type="button" class="bot-action" title="2FA token"
                        aria-label="2FA token"
                        aria-disabled=move || state.token_busy.get().to_string()
                        aria-busy=move || state.token_busy.get().to_string()
                        on:click=move |_| state.fetch_token()>
                        {move || ui::icon(if state.token_busy.get() {
                            "spinner"
                        } else {
                            "key"
                        })}
                    </button>
                    <button type="button" class="bot-action"
                        style=move || if pause_visible.get() {
                            ""
                        } else {
                            "display:none"
                        }
                        title=move || if paused.get() { "Resume" } else { "Pause" }
                        aria-label=move || if paused.get() { "Resume" } else { "Pause" }
                        aria-disabled=move || state.busy.get().to_string()
                        aria-busy=move || state.busy.get().to_string()
                        on:click=move |_| {
                            if pause_visible.get_untracked() && !state.busy.get_untracked() {
                                state.run_action(if paused.get_untracked() {
                                    "resume"
                                } else {
                                    "pause"
                                });
                            }
                        }>
                        {move || ui::icon(if paused.get() { "play" } else { "pause" })}
                    </button>
                    <button type="button" class="bot-action"
                        title=move || if working.get() {
                            "Working…"
                        } else if stopped.get() {
                            "Start"
                        } else {
                            "Stop"
                        }
                        aria-label=move || if working.get() {
                            "Working"
                        } else if stopped.get() {
                            "Start"
                        } else {
                            "Stop"
                        }
                        aria-disabled=move || {
                            (working.get() || state.busy.get()).to_string()
                        }
                        aria-busy=move || {
                            (working.get() || state.busy.get()).to_string()
                        }
                        on:click=move |_| {
                            if state.busy.get_untracked() || working.get_untracked() {
                                return;
                            }
                            if stopped.get_untracked() {
                                state.run_action("start");
                            } else if running.get_untracked() {
                                state.run_action("stop");
                            }
                        }>
                        {move || ui::icon(if working.get() {
                            "spinner"
                        } else if stopped.get() {
                            "rocket"
                        } else {
                            "hand"
                        })}
                    </button>
                    <button type="button" class="bot-action bot-profile__delete"
                        title="Delete bot" aria-label="Delete bot"
                        on:click=move |_| {
                            app.navigate(Route::BotDelete(name_store.get_value()))
                        }>
                        {ui::icon("trash")}
                    </button>
                </div>

                // Second row, static too: the required-input
                // button hides via style instead of unmounting,
                // and its dispatch reads the current kind.
                <div class="bot-farming-info"
                    style=move || if present.get() { "" } else { "display:none" }>
                    <button type="button" class="button button--ghost button--small"
                        on:click=move |_| {
                            app.navigate(Route::BotCopy(name_store.get_value()))
                        }>
                        {ui::icon("copy")} "Copy bot"
                    </button>
                    <button type="button" class="button button--ghost button--small"
                        on:click=move |_| {
                            app.navigate(Route::BotBgr(name_store.get_value()))
                        }>
                        {ui::icon("key")}
                        {move || {
                            let bgr = bgr_count.get();
                            if bgr > 0 {
                                format!(" Background redeemer ({bgr})")
                            } else {
                                " Background redeemer".to_string()
                            }
                        }}
                    </button>
                    <button type="button" class="button button--small"
                        style=move || if required_input.get() != 0 {
                            ""
                        } else {
                            "display:none"
                        }
                        on:click=move |_| {
                            let required = required_input.get_untracked();
                            if required != 0 {
                                app.navigate(Route::BotInput(
                                    name_store.get_value(),
                                    required,
                                ));
                            }
                        }>
                        {move || format!("Enter {}", input_label(required_input.get()))}
                    </button>
                </div>

                {move || state.token.get().map(|code| { let code_copy = code.clone(); view! {
                    <div class="bot-farming-info">
                        <span class="chip" role="status" aria-label="Steam Guard code">
                            "2FA code: "
                            <b style="font-family:ui-monospace,Menlo,Consolas,monospace;letter-spacing:.12em">
                                {code}
                            </b>
                        </span>
                        <span class="field__help">
                            {move || {
                                let left = ((state.token_expires_ms.get()
                                    - app.now_ms.get())
                                    / 1000.0)
                                    .ceil()
                                    .max(0.0) as i64;
                                format!(
                                    "Hidden again in {left}s so a stale code is not left on screen — Steam codes roll every 30s, fetch a fresh one if you need it."
                                )
                            }}
                        </span>
                        <button type="button" class="button button--ghost button--small"
                            on:click={
                                let code = code_copy.clone();
                                move |_| {
                                    let Some(window) = web_sys::window() else {
                                        return;
                                    };
                                    let clipboard = window.navigator().clipboard();
                                    if wasm_bindgen::JsValue::from(clipboard.clone())
                                        .is_undefined()
                                    {
                                        app.err("Copy was blocked — type the code manually.");
                                        return;
                                    }
                                    let code = code.clone();
                                    leptos::task::spawn_local(async move {
                                        match wasm_bindgen_futures::JsFuture::from(
                                            clipboard.write_text(&code),
                                        )
                                        .await
                                        {
                                            Ok(_) => app.ok("2FA code copied."),
                                            Err(_) => app.err(
                                                "Copy was blocked — type the code manually.",
                                            ),
                                        }
                                    });
                                }
                            }>
                            "Copy"
                        </button>
                        <button type="button" class="button button--ghost button--small"
                            on:click=move |_| state.token.set(None)>
                            "Hide"
                        </button>
                    </div>
                } })}

                {move || farming.get().map(|(is_farming, games_count, seconds, cards)| {
                    let (games_text, time_text, time_compact, cards_text) = if is_farming {
                        (
                            games_count.to_string(),
                            humanize_remaining(seconds, false),
                            humanize_remaining(seconds, true),
                            cards.to_string(),
                        )
                    } else {
                        (
                            "-".to_string(),
                            "-".to_string(),
                            "-".to_string(),
                            "-".to_string(),
                        )
                    };
                    view! {
                        <div class="bot-farming-info">
                            <span class="farming-info" title="games remaining">
                                <span class="farming-info__icon">{ui::icon("gamepad")}</span>
                                <p class="farming-info__value">{games_text}</p>
                            </span>
                            <span class="farming-info" title="time remaining">
                                <span class="farming-info__icon">{ui::icon("clock")}</span>
                                <p class="farming-info__value">
                                    <span class="time-remaining--desktop">{time_text}</span>
                                    <span class="time-remaining--compact">{time_compact}</span>
                                </p>
                            </span>
                            <span class="farming-info" title="cards remaining">
                                <span class="farming-info__icon">{ui::icon("clone")}</span>
                                <p class="farming-info__value">{cards_text}</p>
                            </span>
                        </div>
                    }
                })}

                {move || {
                    if games_empty.get() {
                        return view! { <span></span> }.into_any();
                    }
                    if setting_bool(app, "gameName") {
                        let list = games.get();
                        return view! {
                            <div class="chips" style="margin-top:1em">
                                {list.into_iter().map(|game| {
                                    let label = if game.name.is_empty() {
                                        game.app_id.to_string()
                                    } else {
                                        game.name.clone()
                                    };
                                    if game.app_id != 0 && !api::mock_mode() {
                                        view! {
                                            <a class="chip" target="_blank" rel="noreferrer noopener"
                                                href=format!(
                                                    "https://store.steampowered.com/app/{}/",
                                                    game.app_id,
                                                )>
                                                {label}
                                            </a>
                                        }.into_any()
                                    } else {
                                        view! { <span class="chip">{label}</span> }.into_any()
                                    }
                                }).collect_view()}
                            </div>
                        }.into_any();
                    }
                    view! {
                        <div>
                            <div class="bot-games">
                                <For
                                    each=move || {
                                        games.get().into_iter().take(limit.get()).collect::<Vec<_>>()
                                    }
                                    key=|game| (game.app_id, game.name.clone())
                                    children=move |game: Game| view! { <GameTile game=game/> }
                                />
                            </div>
                            {move || {
                                let total = games.get().len();
                                let shown = limit.get();
                                (total > shown).then(|| view! {
                                    <button type="button"
                                        class="button button--ghost button--small"
                                        style="margin-top:.6em"
                                        on:click=move |_| limit.set(total)>
                                        {format!("Show {} more", total - shown)}
                                    </button>
                                })
                            }}
                        </div>
                    }.into_any()
                }}
            </div>
        </ui::Modal>
    }
}
