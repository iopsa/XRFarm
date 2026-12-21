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

#[derive(Debug, Clone, PartialEq)]
pub struct Bot {
    pub name: String,
    pub nickname: Option<String>,
    pub steam_id: Option<String>,
    pub avatar_hash: Option<String>,
    pub bgr_count: i64,
    pub wallet_balance: i64,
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
                    .or_else(|| {
                        entity
                            .strip_prefix('#')
                            .and_then(|d| d.parse::<u32>().ok())
                    })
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
                    name: clean_game_name(
                        g.get("GameName").and_then(Value::as_str).unwrap_or(""),
                    ),
                    cards_remaining: i(g, "CardsRemaining"),
                    header_image: s(g, "HeaderImage"),
                })
                .collect()
        })
        .unwrap_or_default()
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
            wallet_balance: i(data, "WalletBalance"),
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
            lifecycle: s(data, "LifecycleState").unwrap_or_else(|| {
                if connected { "running" } else { "stopped" }.to_string()
            }),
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

    pub fn avatar_url(&self) -> String {
        match &self.avatar_hash {
            Some(hash) => {
                format!("https://avatars.akamai.steamstatic.com/{hash}_full.jpg")
            }
            None => "/images/defaultAvatar.jpg".to_string(),
        }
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
                let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(
                    until as f64 * 1000.0,
                ));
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
