//! Bot model parsed from the IPC payload. Field names and status
//! derivation mirror panel/src/models/Bot.js (the contract), written
//! fresh in Rust.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStatus {
    Disabled,
    Offline,
    Online,
    Farming,
}

impl BotStatus {
    pub fn chip(self) -> &'static str {
        match self {
            BotStatus::Disabled => "Disabled",
            BotStatus::Offline => "Offline",
            BotStatus::Online => "Online",
            BotStatus::Farming => "Farming",
        }
    }
    pub fn class(self) -> &'static str {
        match self {
            BotStatus::Disabled => "status--disabled",
            BotStatus::Offline => "status--offline",
            BotStatus::Online => "status--online",
            BotStatus::Farming => "status--farming",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Game {
    pub app_id: u64,
    pub name: String,
    pub cards_remaining: i64,
    pub header_image: Option<String>,
}

/// Fallback shown when a bot has no (valid) Steam avatar hash or the
/// avatar image fails to load. Pages should use this (or
/// [`Bot::avatar_fallback_url`]) instead of hard-coding the path.
/// The bundled logo doubles as the avatar fallback asset: it is
/// copied into dist/ by Trunk, unlike the previous panel's
/// `/images/defaultAvatar.jpg`, which this build never shipped
/// (every hash-less bot 404'd it). Pages render an initial letter
/// instead of this URL; it exists for plain `<img>` callers.
pub const DEFAULT_AVATAR_URL: &str = "/logo.png";

/// Steam avatar URL for a hash, at the `_medium` (64px) size: cards
/// render avatars at ~38-52px, so `_full` (184px) only wastes
/// bandwidth on every poll-driven grid. A missing or malformed hash
/// (anything but hex, so a hostile/buggy payload cannot inject path
/// segments) yields [`DEFAULT_AVATAR_URL`].
pub fn avatar_url_for_hash(hash: Option<&str>) -> String {
    match hash {
        Some(hash)
            if (32..=64).contains(&hash.len()) && hash.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            format!("https://avatars.akamai.steamstatic.com/{hash}_medium.jpg")
        }
        _ => DEFAULT_AVATAR_URL.to_string(),
    }
}

/// The fallback avatar URL, for `on:error` handlers and placeholders.
pub fn avatar_fallback_url() -> &'static str {
    DEFAULT_AVATAR_URL
}

#[derive(Debug, Clone)]
pub struct Bot {
    pub name: String,
    pub nickname: Option<String>,
    pub steam_id: Option<String>,
    pub avatar_hash: Option<String>,
    pub bgr_count: i64,
    /// Exact decimal text as sent by the backend (`WalletBalance`
    /// is a decimal amount like `12.34`, NOT minor units — parsing
    /// it as i64 dropped every fractional balance to 0).
    pub wallet_balance: String,
    pub wallet_currency: i64,
    pub required_input: i64,
    pub awaiting_device_confirmation: bool,
    pub guard_code_rejected: i64,
    pub keep_running: bool,
    pub config: Value,
    pub connected: bool,
    pub lifecycle: String,
    pub playing_blocked: bool,
    pub playing_blocked_app_id: u64,
    pub playing_blocked_game: String,
    pub badge_rate_limited: bool,
    pub badge_blocked_until: Option<i64>,
    pub paused: bool,
    pub games_to_farm: Vec<Game>,
    pub time_remaining: String,
    pub current_farming: Vec<Game>,
    pub current_playing: Vec<Game>,
}

/// Coarse, display-oriented equality — deliberately NOT exact.
///
/// Two bots compare equal when everything a card / modal / summary
/// can show is the same, even if volatile payload details moved:
/// `time_remaining` is bucketed to whole minutes (the UI never shows
/// seconds; zero stays distinct because it flips Farming -> Online)
/// and `config` only contributes the keys reactive readers use
/// (`Enabled`, `SteamLogin`), so per-poll config churn does not
/// re-render the grid. The store still silently refreshes the stored
/// copy when only those volatile parts changed (see
/// `AppState::refresh_bots`), so untracked readers such as Copy-bot
/// and the Mass Editor fallback always see fresh config/time. Use
/// [`Bot::exact_eq`] when every field really must match.
impl PartialEq for Bot {
    fn eq(&self, other: &Self) -> bool {
        fn remaining_bucket(bot: &Bot) -> (bool, i64) {
            let seconds = timespan_seconds(&bot.time_remaining);
            (seconds <= 0.0, (seconds / 60.0).ceil() as i64)
        }
        fn config_key<'a>(bot: &'a Bot, key: &str) -> Option<&'a Value> {
            bot.config.get(key)
        }
        self.name == other.name
            && self.nickname == other.nickname
            && self.steam_id == other.steam_id
            && self.avatar_hash == other.avatar_hash
            && self.bgr_count == other.bgr_count
            && self.wallet_balance == other.wallet_balance
            && self.wallet_currency == other.wallet_currency
            && self.required_input == other.required_input
            && self.awaiting_device_confirmation == other.awaiting_device_confirmation
            && self.guard_code_rejected == other.guard_code_rejected
            && self.keep_running == other.keep_running
            && config_key(self, "Enabled") == config_key(other, "Enabled")
            && config_key(self, "SteamLogin") == config_key(other, "SteamLogin")
            && self.connected == other.connected
            && self.lifecycle == other.lifecycle
            && self.playing_blocked == other.playing_blocked
            && self.playing_blocked_app_id == other.playing_blocked_app_id
            && self.playing_blocked_game == other.playing_blocked_game
            && self.badge_rate_limited == other.badge_rate_limited
            && self.badge_blocked_until == other.badge_blocked_until
            && self.paused == other.paused
            && self.games_to_farm == other.games_to_farm
            && remaining_bucket(self) == remaining_bucket(other)
            && self.current_farming == other.current_farming
            && self.current_playing == other.current_playing
    }
}

impl Bot {
    /// Exact field-for-field equality, including the full config and
    /// the un-bucketed `time_remaining` string.
    pub fn exact_eq(&self, other: &Self) -> bool {
        self == other && self.config == other.config && self.time_remaining == other.time_remaining
    }
}

fn s(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}
fn b(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}
fn i(value: &Value, key: &str) -> i64 {
    value.get(key).and_then(Value::as_i64).unwrap_or(0)
}

/// Clean badge-page residue from game names ("Name\t\t&nbsp;").
pub fn clean_game_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        if let Some(end) = tail.find(';').filter(|e| *e <= 10) {
            let entity = &tail[1..end];
            let decoded = match entity.to_lowercase().as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => entity
                    .strip_prefix("#x")
                    .or_else(|| entity.strip_prefix("#X"))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()))
                    .and_then(char::from_u32),
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &tail[end + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn games(value: Option<&Value>) -> Vec<Game> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|g| g.is_object())
                .map(|g| Game {
                    app_id: g.get("AppID").and_then(Value::as_u64).unwrap_or(0),
                    name: clean_game_name(g.get("GameName").and_then(Value::as_str).unwrap_or("")),
                    cards_remaining: i(g, "CardsRemaining"),
                    header_image: s(g, "HeaderImage"),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse and validate a whole `bot/xrf` payload (map of name -> bot),
/// sorted by bot name.
///
/// Strict on purpose: a non-object payload, a non-object entry, a
/// missing/blank `BotName`, a `BotName` that disagrees with its map
/// key, duplicate names (case-insensitive — they would collide in
/// routes), or structurally malformed `BotConfig` / `CardsFarmer` /
/// game lists reject the WHOLE payload. The caller keeps the last
/// good list and flags it stale instead of silently dropping a bot
/// or wiping the grid on one corrupt entry. Scalar fields keep the
/// tolerant defaults of [`Bot::from_value`].
pub fn parse_bot_map(value: &Value) -> Result<Vec<Bot>, &'static str> {
    let map = value.as_object().ok_or("bot list is not an object")?;
    let mut seen: Vec<String> = Vec::with_capacity(map.len());
    let mut bots: Vec<Bot> = Vec::with_capacity(map.len());
    for (key, entry) in map {
        if !entry.is_object() {
            return Err("bot entry is not an object");
        }
        let bot = Bot::from_value(entry).ok_or("bot entry has no BotName")?;
        if bot.name.trim().is_empty() || bot.name != *key {
            return Err("bot name does not match its key");
        }
        let folded = bot.name.to_lowercase();
        if seen.contains(&folded) {
            return Err("duplicate bot name");
        }
        seen.push(folded);
        if let Some(config) = entry.get("BotConfig") {
            if !config.is_null() && !config.is_object() {
                return Err("BotConfig is not an object");
            }
        }
        if let Some(farmer) = entry.get("CardsFarmer") {
            if !farmer.is_null() && !farmer.is_object() {
                return Err("CardsFarmer is not an object");
            }
            for field in ["GamesToFarm", "CurrentGamesFarming", "CurrentGamesPlaying"] {
                if let Some(list) = farmer.get(field) {
                    let list = list.as_array().ok_or("game list is not an array")?;
                    for game in list {
                        if !game.is_object() || game.get("AppID").and_then(Value::as_u64).is_none()
                        {
                            return Err("game entry is malformed");
                        }
                    }
                }
            }
        }
        bots.push(bot);
    }
    bots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(bots)
}

impl Bot {
    pub fn from_value(data: &Value) -> Option<Bot> {
        let name = s(data, "BotName")?;
        let farmer = data.get("CardsFarmer").cloned().unwrap_or(Value::Null);
        let connected = b(data, "IsConnectedAndLoggedOn");
        Some(Bot {
            name,
            nickname: s(data, "Nickname"),
            steam_id: s(data, "s_SteamID"),
            avatar_hash: s(data, "AvatarHash"),
            bgr_count: i(data, "GamesToRedeemInBackgroundCount"),
            wallet_balance: data
                .get("WalletBalance")
                .map(wallet_balance_text)
                .unwrap_or_else(|| "0".to_string()),
            wallet_currency: i(data, "WalletCurrency"),
            required_input: i(data, "RequiredInput"),
            awaiting_device_confirmation: b(data, "AwaitingDeviceConfirmation"),
            guard_code_rejected: i(data, "GuardCodeRejected"),
            keep_running: b(data, "KeepRunning"),
            config: data
                .get("BotConfig")
                .filter(|c| c.is_object())
                .cloned()
                .unwrap_or_else(|| Value::Object(Default::default())),
            connected,
            lifecycle: s(data, "LifecycleState")
                .unwrap_or_else(|| if connected { "running" } else { "stopped" }.to_string()),
            playing_blocked: b(data, "PlayingBlocked"),
            playing_blocked_app_id: data
                .get("PlayingBlockedAppID")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            playing_blocked_game: clean_game_name(
                data.get("PlayingBlockedGameName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ),
            badge_rate_limited: b(data, "BadgeRateLimited"),
            badge_blocked_until: data
                .get("BadgeDiscoveryBlockedUntil")
                .and_then(Value::as_i64),
            paused: b(&farmer, "Paused"),
            games_to_farm: games(farmer.get("GamesToFarm")),
            time_remaining: farmer
                .get("TimeRemaining")
                .and_then(Value::as_str)
                .unwrap_or("00:00:00")
                .to_string(),
            current_farming: games(farmer.get("CurrentGamesFarming")),
            current_playing: games(farmer.get("CurrentGamesPlaying")),
        })
    }

    pub fn transitional(&self) -> bool {
        matches!(self.lifecycle.as_str(), "queued" | "starting" | "stopping")
    }
    pub fn lifecycle_running(&self) -> bool {
        self.lifecycle == "running"
    }
    pub fn lifecycle_stopped(&self) -> bool {
        self.lifecycle == "stopped"
    }

    pub fn status(&self) -> BotStatus {
        if self.lifecycle_stopped() {
            return BotStatus::Disabled;
        }
        if matches!(self.lifecycle.as_str(), "queued" | "starting") {
            return BotStatus::Offline;
        }
        if !self.keep_running {
            return BotStatus::Disabled;
        }
        if !self.connected {
            return BotStatus::Offline;
        }
        if self.paused || self.time_remaining == "00:00:00" {
            return BotStatus::Online;
        }
        if self.current_farming.is_empty() {
            return BotStatus::Online;
        }
        BotStatus::Farming
    }

    pub fn status_text(&self) -> String {
        if self.transitional() {
            return match self.lifecycle.as_str() {
                "queued" => "Queued".into(),
                "starting" => "Starting".into(),
                _ => "Stopping".into(),
            };
        }
        if self.playing_blocked && self.connected {
            if !self.playing_blocked_game.is_empty() {
                return format!("Occupied — playing {}", self.playing_blocked_game);
            }
            if self.playing_blocked_app_id != 0 {
                return format!("Occupied — playing {}", self.playing_blocked_app_id);
            }
            return "Occupied".into();
        }
        let status = self.status();
        let games = if status == BotStatus::Farming {
            &self.current_farming
        } else {
            &self.current_playing
        };
        if matches!(status, BotStatus::Farming | BotStatus::Online) && games.len() == 1 {
            let label = if games[0].name.is_empty() {
                games[0].app_id.to_string()
            } else {
                games[0].name.clone()
            };
            return format!("On {label}");
        }
        if matches!(status, BotStatus::Farming | BotStatus::Online) && games.len() > 1 {
            return "On Game's".into();
        }
        if status == BotStatus::Online {
            return "Do Nothing".into();
        }
        if status == BotStatus::Disabled && self.required_input != 0 {
            return "Input required".into();
        }
        status.chip().to_string()
    }

    /// Avatar image URL at card size (`_medium`, 64px), or the
    /// fallback asset when there is no valid hash.
    pub fn avatar_url(&self) -> String {
        avatar_url_for_hash(self.avatar_hash.as_deref())
    }

    /// Fallback avatar URL for `on:error` handlers: swap the `<img>`
    /// src to this (once) when [`Bot::avatar_url`] fails to load, or
    /// render [`Bot::avatar_initial`] instead.
    pub fn avatar_fallback_url(&self) -> &'static str {
        avatar_fallback_url()
    }

    /// First letter of the display name, for an initial-letter
    /// avatar fallback when the image is missing or fails.
    pub fn avatar_initial(&self) -> String {
        self.nickname
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.name)
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_string())
    }

    pub fn cards_remaining(&self) -> i64 {
        self.games_to_farm.iter().map(|g| g.cards_remaining).sum()
    }

    pub fn badge_text(&self) -> Option<String> {
        if !self.badge_rate_limited {
            return None;
        }
        match self.badge_blocked_until {
            Some(until) if until > 0 => {
                let date =
                    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(until as f64 * 1000.0));
                Some(format!(
                    "Badge discovery blocked until {}",
                    date.to_locale_string("en-GB", &wasm_bindgen::JsValue::UNDEFINED)
                        .as_string()
                        .unwrap_or_default()
                ))
            }
            _ => Some("Badge discovery rate-limited (HTTP 429)".into()),
        }
    }
}

/// Parse a .NET TimeSpan "[d.]hh:mm:ss[.fffffff]" into seconds.
pub fn timespan_seconds(text: &str) -> f64 {
    let (days, rest) = match text.split_once('.') {
        Some((d, r)) if !r.contains(':') == false && d.chars().all(|c| c.is_ascii_digit()) => {
            // Ambiguous: "1.02:03:04" days vs fractional seconds in
            // "02:03:04.5" (dot after the colons). Only treat as days
            // when the dot comes before the first colon.
            if text.find('.') < text.find(':') {
                (d.parse::<f64>().unwrap_or(0.0), r)
            } else {
                (0.0, text)
            }
        }
        _ => (0.0, text),
    };
    let mut parts = rest.split(':');
    let h: f64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let m: f64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let sec: f64 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    days * 86400.0 + h * 3600.0 + m * 60.0 + sec
}

/// "1Day 2Hour 3Min" desktop / "1D 2H 3M" compact; no seconds,
/// leading zero units hidden (user choice 2026-12-20).
pub fn humanize_remaining(seconds: f64, compact: bool) -> String {
    if seconds <= 0.0 {
        return "-".to_string();
    }
    let total_minutes = (seconds / 60.0).ceil() as i64;
    let days = total_minutes / 1440;
    let hours = (total_minutes % 1440) / 60;
    let minutes = total_minutes % 60;
    let (d, h, m) = if compact {
        ("D", "H", "M")
    } else {
        ("Day", "Hour", "Min")
    };
    let mut parts = Vec::new();
    if days > 0 {
        parts.push(format!("{days}{d}"));
    }
    if hours > 0 || days > 0 {
        parts.push(format!("{hours}{h}"));
    }
    parts.push(format!("{minutes}{m}"));
    parts.join(" ")
}

pub fn humanize_uptime(ms: f64) -> String {
    if ms <= 0.0 {
        return "0s".to_string();
    }
    let secs = (ms / 1000.0) as i64;
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {seconds}s")
    } else {
        format!("{seconds}s")
    }
}

/// Normalize a `WalletBalance` JSON value to exact decimal text
/// with two fraction digits. Numbers keep their exact serde text
/// (never via f64); strings are validated digit-by-digit.
pub fn wallet_balance_text(value: &Value) -> String {
    let raw = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.trim().to_string(),
        _ => return "0.00".to_string(),
    };
    let (sign, rest) = match raw.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", raw.as_str()),
    };
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (rest, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.len() > 2
    {
        return "0.00".to_string();
    }
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    format!("{sign}{whole}.{fraction:0<2}")
}

/// True when the decimal text is a positive amount.
pub fn wallet_is_positive(text: &str) -> bool {
    !text.starts_with('-') && text.bytes().any(|b| (b'1'..=b'9').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wallet_decimal_contract() {
        assert_eq!(wallet_balance_text(&json!(12.34)), "12.34");
        assert_eq!(wallet_balance_text(&json!(12)), "12.00");
        assert_eq!(wallet_balance_text(&json!(0.5)), "0.50");
        assert_eq!(wallet_balance_text(&json!("007.5")), "7.50");
        assert_eq!(wallet_balance_text(&json!("junk")), "0.00");
        assert!(wallet_is_positive("0.01"));
        assert!(!wallet_is_positive("0.00"));
        assert!(!wallet_is_positive("-1.00"));
    }

    #[test]
    fn remaining_has_no_seconds() {
        assert_eq!(humanize_remaining(90.0, false), "2Min");
        assert_eq!(humanize_remaining(3660.0, false), "1Hour 1Min");
        assert_eq!(humanize_remaining(90000.0, true), "1D 1H 0M");
        assert_eq!(humanize_remaining(0.0, false), "-");
    }

    #[test]
    fn avatar_hash_validation() {
        assert!(
            avatar_url_for_hash(Some("0123456789abcdef0123456789abcdef")).contains("_medium.jpg")
        );
        assert_eq!(avatar_url_for_hash(Some("../etc")), DEFAULT_AVATAR_URL);
        assert_eq!(avatar_url_for_hash(None), DEFAULT_AVATAR_URL);
    }
}
