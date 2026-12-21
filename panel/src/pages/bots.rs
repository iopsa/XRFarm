//! Bots overview: farming summary, toolbar and the clean bot card
//! grid (avatar + name + status + chip only). Behaviour mirrors the
//! previous panel's Bots.vue / XRF/FarmingInfo.vue / XRF/Bots.vue /
//! Bot/Card.vue, written fresh in Leptos.

use crate::model::{humanize_remaining, timespan_seconds, Bot, BotStatus, DEFAULT_AVATAR_URL};
use crate::state::{use_app, AppState, Route};
use crate::ui;
use leptos::prelude::*;
use serde_json::json;

/// Boolean UI setting from the shared settings snapshot.
pub(crate) fn setting_bool(app: AppState, key: &str) -> bool {
    app.setting(key, json!(false)).as_bool().unwrap_or(false)
}

/// Name shown in the UI: the Steam nickname when the nicknames
/// setting is on and the bot has one, otherwise the bot name.
pub(crate) fn display_name(app: AppState, bot: &Bot) -> String {
    if setting_bool(app, "nicknames") {
        if let Some(nickname) = &bot.nickname {
            if !nickname.is_empty() {
                return nickname.clone();
            }
        }
    }
    bot.name.clone()
}

/// Chip wording: transitional lifecycle and paused win over the
/// plain status chip (Bot/Card.vue).
pub(crate) fn chip_text(bot: &Bot) -> String {
    if bot.transitional() {
        return bot.status_text();
    }
    if bot.paused && bot.lifecycle_running() {
        return "Paused".to_string();
    }
    bot.status().chip().to_string()
}

/// Round avatar with an initial-letter fallback when the image is
/// missing or fails to load (the default avatar asset may not exist
/// in this panel build, so a broken image must never show).
#[component]
pub(crate) fn BotAvatar(name: String, class: &'static str) -> impl IntoView {
    let app = use_app();
    let name_store = StoredValue::new(name);
    // Url and label memoised separately: a poll that only changes
    // e.g. time remaining (or the nickname) must not recreate the
    // <img> and reload the avatar.
    let url = Memo::new(move |_| app.bot(&name_store.get_value()).map(|bot| bot.avatar_url()));
    let label = Memo::new(move |_| {
        app.bot(&name_store.get_value())
            .map(|bot| display_name(app, &bot))
            .unwrap_or_else(|| name_store.get_value())
    });
    let failed_url = RwSignal::new(None::<String>);

    view! {
        <span class=class aria-hidden="true">
            {move || match url.get() {
                // No valid hash: initial letter directly, no
                // fallback-asset request at all.
                Some(url)
                    if url != DEFAULT_AVATAR_URL
                        && failed_url.get().as_deref() != Some(url.as_str()) =>
                {
                    let url_for_error = url.clone();
                    view! {
                        <img src=url alt="" loading="lazy" decoding="async"
                            on:error=move |_| failed_url.set(Some(url_for_error.clone()))/>
                    }.into_any()
                }
                _ => view! {
                    <span style="align-items:center;background:linear-gradient(135deg,var(--accent),#f4a261);color:#1c0d02;border-radius:50%;display:flex;height:100%;justify-content:center;width:100%">
                        {move || label.get()
                            .chars()
                            .next()
                            .map(|c| c.to_uppercase().to_string())
                            .unwrap_or_else(|| "?".to_string())}
                    </span>
                }.into_any(),
            }}
        </span>
    }
}

/// Cards that have already played their entrance animation.
/// Opening a bot modal remounts this page (route branch swap in
/// main.rs); without this every card would re-animate and every
/// avatar would reload on each modal open/close.
fn first_card_mount(name: &str) -> bool {
    thread_local! {
        static SEEN: std::cell::RefCell<std::collections::HashSet<String>> =
            std::cell::RefCell::new(std::collections::HashSet::new());
    }
    SEEN.with(|seen| seen.borrow_mut().insert(name.to_string()))
}

#[component]
fn BotCard(name: String, index: usize) -> impl IntoView {
    let app = use_app();
    let name_store = StoredValue::new(name.clone());
    // Only the fields the card shows, so unrelated poll changes do
    // not touch the card DOM.
    let info = Memo::new(move |_| {
        app.bot(&name_store.get_value()).map(|bot| {
            (
                display_name(app, &bot),
                bot.status_text(),
                chip_text(&bot),
                bot.status().class(),
            )
        })
    });
    let href = crate::state::with_preserved_query(&Route::Bot(name.clone()).path());
    // The entrance animation lives on `.bot` in style.css, so a
    // repeat mount opts out inline and only first mounts carry
    // the `bot--enter` class.
    let enter = first_card_mount(&name);
    let style = if enter {
        format!("--i:{index}")
    } else {
        format!("--i:{index};animation:none")
    };

    view! {
        <a class=move || format!(
                "bot {}{}",
                info.get().map(|i| i.3).unwrap_or("status--offline"),
                if enter { " bot--enter" } else { "" },
            )
            href=href
            style=style
            title=name.clone()
            aria-label=move || {
                let info = info.get();
                match info {
                    Some((display, status, chip, _)) => {
                        format!("{display}, {status}, {chip}")
                    }
                    None => name_store.get_value(),
                }
            }
            on:click=move |ev: web_sys::MouseEvent| {
                // Keep middle-click / ctrl-click "open in new tab".
                if ev.button() != 0
                    || ev.ctrl_key()
                    || ev.meta_key()
                    || ev.shift_key()
                    || ev.alt_key()
                {
                    return;
                }
                ev.prevent_default();
                app.navigate(Route::Bot(name_store.get_value()));
            }>
            <BotAvatar name=name.clone() class="bot__avatar"/>
            <span class="bot__status">
                <span class="bot__status-property bot__status-property--name">
                    {move || info.get().map(|i| i.0).unwrap_or_else(|| name_store.get_value())}
                </span>
                <span class="bot__status-property bot__status-property--text">
                    {move || info.get().map(|i| i.1).unwrap_or_default()}
                </span>
            </span>
            <span class="bot__chip">
                <span class="bot__chip-dot"></span>
                {move || info.get().map(|i| i.2).unwrap_or_default()}
            </span>
        </a>
    }
}

/// Natural ("numeric") name order: digit runs compare by value, so
/// bot2 sorts before bot10.
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let start_a = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let start_b = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let num_a = std::str::from_utf8(&a[start_a..i])
                .unwrap_or("")
                .trim_start_matches('0');
            let num_b = std::str::from_utf8(&b[start_b..j])
                .unwrap_or("")
                .trim_start_matches('0');
            match num_a.len().cmp(&num_b.len()).then_with(|| num_a.cmp(num_b)) {
                Ordering::Equal => continue,
                other => return other,
            }
        }
        match a[i].cmp(&b[j]) {
            Ordering::Equal => {
                i += 1;
                j += 1;
            }
            other => return other,
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn status_rank(status: BotStatus) -> u8 {
    // farming -> online -> offline -> disabled (orderDisabledBotsLast)
    match status {
        BotStatus::Farming => 0,
        BotStatus::Online => 1,
        BotStatus::Offline => 2,
        BotStatus::Disabled => 3,
    }
}

fn status_key(status: BotStatus) -> &'static str {
    match status {
        BotStatus::Farming => "farming",
        BotStatus::Online => "online",
        BotStatus::Offline => "offline",
        BotStatus::Disabled => "disabled",
    }
}

#[derive(Clone, PartialEq)]
struct CardEntry {
    index: usize,
    name: String,
}

/// Visible bot names in display order, honouring the selectedBots
/// filter and the ordering settings.
fn visible_entries(app: AppState) -> Vec<CardEntry> {
    let selected: Vec<String> = app
        .setting("selectedBots", json!([]))
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let numeric = setting_bool(app, "orderBotsNumeric");
    let disabled_last = setting_bool(app, "orderDisabledBotsLast");

    let mut bots: Vec<Bot> = app.bots.with(|bots| {
        bots.iter()
            .filter(|bot| {
                selected.is_empty() || selected.iter().any(|s| s == status_key(bot.status()))
            })
            .cloned()
            .collect()
    });
    if numeric {
        bots.sort_by(|a, b| natural_cmp(&a.name, &b.name));
    } else {
        bots.sort_by(|a, b| a.name.cmp(&b.name));
    }
    if disabled_last {
        // Stable sort keeps the name order inside each status.
        bots.sort_by_key(|bot| status_rank(bot.status()));
    }
    bots.into_iter()
        .enumerate()
        .map(|(index, bot)| CardEntry {
            index,
            name: bot.name,
        })
        .collect()
}

fn farming_totals(app: AppState) -> (usize, f64, i64) {
    app.bots.with(|bots| {
        let farming: Vec<&Bot> = bots
            .iter()
            .filter(|bot| bot.status() == BotStatus::Farming)
            .collect();
        let games = farming.iter().map(|bot| bot.games_to_farm.len()).sum();
        // Longest remaining time, not the sum (store getter parity).
        let time = farming
            .iter()
            .map(|bot| timespan_seconds(&bot.time_remaining))
            .fold(0.0f64, f64::max);
        let cards = farming.iter().map(|bot| bot.cards_remaining()).sum();
        (games, time, cards)
    })
}

fn create_bot_button(app: AppState, label: &'static str) -> impl IntoView {
    view! {
        <button type="button" class="button"
            on:pointermove=move |ev| ui::magnetic(&ev)
            on:pointerleave=move |ev| ui::magnetic_reset(&ev)
            on:click=move |_| app.navigate(Route::BotCreate)>
            {label}
        </button>
    }
}

#[component]
pub fn BotsPage() -> impl IntoView {
    let app = use_app();

    // One totals memo: count-up effects and the summary text only
    // rerun when a total actually changes, not on every poll.
    let totals = Memo::new(move |_| farming_totals(app));
    let games_shown = ui::count_up(move || totals.get().0 as f64);
    let time_shown = ui::count_up(move || totals.get().1);
    let cards_shown = ui::count_up(move || totals.get().2 as f64);

    let online = Memo::new(move |_| {
        app.bots
            .with(|bots| bots.iter().filter(|bot| bot.connected).count())
    });
    // Entry list memoised: a status-only poll leaves it equal, so
    // <For> is not even re-diffed and cards stay mounted.
    let entries = Memo::new(move |_| visible_entries(app));
    let is_empty = Memo::new(move |_| app.bots.with(|bots| bots.is_empty()));
    // Some((shown, total)) while the status filter is on.
    let filter_state = Memo::new(move |_| {
        let filter_active = app
            .setting("selectedBots", json!([]))
            .as_array()
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        filter_active.then(|| (entries.get().len(), app.bots.with(|bots| bots.len())))
    });

    // Skeleton only until the first list lands (2.5s fallback if
    // that fetch fails, same as the previous grid). `ready` is a
    // memo because refresh_bots sets bots_loaded=true on every
    // poll: subscribing the page subtree to the raw signal would
    // remount the whole grid (replaying card animations and
    // reloading avatars) every 2.5s. The memo only notifies on
    // the false -> true edge.
    let waited = RwSignal::new(false);
    set_timeout(
        move || {
            let _ = waited.try_set(true);
        },
        std::time::Duration::from_millis(2500),
    );
    let ready = Memo::new(move |_| app.bots_loaded.get() || waited.get());

    view! {
        <div class="content">
            <main class="main-container bots-overview">
                {move || {
                    if !ready.get() {
                        return view! { <ui::Skeleton/> }.into_any();
                    }
                    view! {
                        <div class="info-cards">
                            <div class="info-card">
                                <div class="info-card__body">
                                    <p class="info-card__value">
                                        {move || format!(
                                            "{}",
                                            games_shown.get().round() as i64
                                        )}
                                    </p>
                                    <p class="info-card__title">"games remaining"</p>
                                </div>
                            </div>
                            <div class="info-card">
                                <div class="info-card__body">
                                    <p class="info-card__value">
                                        <span class="time-remaining--desktop">
                                            {move || {
                                                let seconds = time_shown.get();
                                                if seconds <= 0.0 {
                                                    "0Min".to_string()
                                                } else {
                                                    humanize_remaining(seconds, false)
                                                }
                                            }}
                                        </span>
                                        <span class="time-remaining--compact">
                                            {move || {
                                                let seconds = time_shown.get();
                                                if seconds <= 0.0 {
                                                    "0M".to_string()
                                                } else {
                                                    humanize_remaining(seconds, true)
                                                }
                                            }}
                                        </span>
                                    </p>
                                    <p class="info-card__title">"time remaining"</p>
                                </div>
                            </div>
                            <div class="info-card">
                                <div class="info-card__body">
                                    <p class="info-card__value">
                                        {move || format!(
                                            "{}",
                                            cards_shown.get().round() as i64
                                        )}
                                    </p>
                                    <p class="info-card__title">"cards remaining"</p>
                                </div>
                            </div>
                        </div>

                        <div class="bots-toolbar">
                            <h1 class="bots-toolbar__title">
                                "Bots "
                                <span class="bots-toolbar__count">
                                    {move || format!("— {} online", online.get())}
                                </span>
                            </h1>
                            <div class="bots-toolbar__tools">
                                {create_bot_button(app, "Create new bot")}
                            </div>
                        </div>

                        <div class="bots">
                            <For
                                each=move || entries.get()
                                key=|entry| entry.name.clone()
                                children=move |entry: CardEntry| view! {
                                    <BotCard name=entry.name index=entry.index/>
                                }
                            />
                        </div>

                        {move || {
                            is_empty.get().then(|| view! {
                                <div class="empty-note">
                                    <p>"Welcome to XRFarm — no bots yet."</p>
                                    <p>"Create your first bot to start farming cards."</p>
                                    {create_bot_button(app, "Create new bot")}
                                </div>
                            })
                        }}

                        {move || {
                            filter_state.get().map(|(shown, total)| view! {
                                <p class="empty-note">
                                    {format!("Showing {shown} of {total} bots (status filter is on). ")}
                                    <button type="button" class="button button--ghost button--small"
                                        on:click=move |_| {
                                            app.settings.update(|settings| {
                                                settings.insert(
                                                    "selectedBots".to_string(),
                                                    json!([]),
                                                );
                                            });
                                            crate::state::storage_set(
                                                "settings:selected-bots",
                                                &json!([]),
                                            );
                                            crate::state::storage_set(
                                                "settings:updated-at",
                                                &json!(js_sys::Date::now()),
                                            );
                                            app.post_preferences();
                                        }>
                                        "Reset filter"
                                    </button>
                                </p>
                            })
                        }}
                    }.into_any()
                }}
            </main>
        </div>
    }
}

/// Required-input type names (utils/getUserInputType.js):
/// 0 None, 1 Login, 2 Password, 3 SteamGuard,
/// 4 SteamParentalCode, 5 TwoFactorAuthentication.
pub(crate) fn input_label(kind: i64) -> &'static str {
    match kind {
        1 => "Steam login name",
        2 => "Steam password",
        3 => "Steam Guard code",
        4 => "Steam Parental code",
        5 => "2FA code",
        _ => "Input",
    }
}
