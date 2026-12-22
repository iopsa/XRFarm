//! ASF IPC: the HTTP API the panel and external tools talk to
//! (`ArchiSteamFarm/IPC/` in ASF, ASP.NET Core + Kestrel there, `axum` here).
//!
//! Compatibility contract (docs/architecture.md): routes, JSON field names and the
//! `{ Success, Message, Result }` envelope stay ASF's, and `/swagger/ASF/
//! swagger.json` must keep the metadata the panel reads from it.
//!
//! Behaviour notes, checked against ASF's controllers
//! (`IPC/Controllers/Api/*.cs`, `IPC/Integration/ApiAuthenticationMiddleware.cs`):
//! - ASF answers API-level failures with the same envelope and
//!   `Success: false` (e.g. bot-not-found is
//!   `"Couldn't find any bot named {botNames}!"`); this implementation
//!   returns those with HTTP 200, and reserves 404 for unknown routes
//!   (no route matched at all).
//! - ASF's POST `/Api/Bot/{botNames}` updates bot config and its DELETE
//!   deletes bot files; this crate exposes the same surface through
//!   [`BotApi`] — config upsert with gated creation on POST, bot
//!   deletion on DELETE — alongside the wider route set in [`routes`].
//! - IPC password: ASF compares the `Authentication` header against the
//!   configured IPC password and answers 401 on mismatch. When no password
//!   is configured the API is loopback-only: the embedding app binds
//!   127.0.0.1 in that mode (see [`ipc_bind_addr`]) and the auth
//!   middleware additionally refuses non-loopback peers and requests
//!   carrying `X-Forwarded-For` (i.e. arriving through a reverse
//!   proxy), so removing the password at runtime can never silently
//!   expose an unauthenticated panel. Set an IPC password (and
//!   restart) to reach the panel from other machines. Open mode
//!   additionally requires a loopback `Host` header and, when an
//!   `Origin` header is present, a loopback origin: loopback-only
//!   binding alone does not stop DNS rebinding (an attacker domain
//!   resolving to 127.0.0.1) or CSRF from a page the owner visits
//!   while the panel runs. The SSH-tunnel beginner flow
//!   (`http://localhost:1242`) is exactly the allowed shape. In
//!   password mode a present `Origin` must match the effective
//!   `Host` (same-origin panel, reverse proxy included); non-browser
//!   API clients send no `Origin` and are unaffected.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use xrf_config::{MutexExt, RwLockExt};

/// ASF's standard IPC response envelope.
#[derive(Debug, Serialize, PartialEq)]
pub struct ApiResponse<T: Serialize> {
    #[serde(rename = "Success")]
    pub success: bool,
    #[serde(rename = "Message")]
    pub message: String,
    #[serde(rename = "Result")]
    pub result: Option<T>,
}

impl<T: Serialize> ApiResponse<T> {
    pub fn ok(result: T) -> Self {
        Self {
            success: true,
            message: "OK".into(),
            result: Some(result),
        }
    }
    pub fn fail(message: impl Into<String>) -> Self {
        Self {
            success: false,
            message: message.into(),
            result: None,
        }
    }
}

/// (method, route) pairs for the surface `router()` registers
/// (each in both casings; "*" = the path serves several methods).
/// Mirrors ASF's Api controllers, minus the features XinuRustyFarm
/// removed (Plugins, Releases).
pub fn routes() -> Vec<(&'static str, &'static str)> {
    vec![
        ("GET", "/Api/XRF"),
        ("POST", "/Api/XRF"),
        ("POST", "/Api/XRF/Encrypt"),
        ("POST", "/Api/XRF/Hash"),
        ("POST", "/Api/XRF/Exit"),
        ("POST", "/Api/XRF/Restart"),
        ("POST", "/Api/XRF/Update"),
        ("GET", "/Api/Bot/{botNames}"),
        ("POST", "/Api/Bot/{botNames}"),
        ("DELETE", "/Api/Bot/{botNames}"),
        ("POST", "/Api/Bot/{botNames}/Start"),
        ("POST", "/Api/Bot/{botNames}/Stop"),
        ("POST", "/Api/Bot/{botNames}/Pause"),
        ("POST", "/Api/Bot/{botNames}/Resume"),
        ("POST", "/Api/Bot/{botNames}/Input"),
        ("POST", "/Api/Bot/{bot_name}/Rename"),
        ("GET", "/Api/Bot/{botNames}/Inventory"),
        ("GET", "/Api/Bot/{botNames}/GamesSearch"),
        ("*", "/Api/Bot/{botNames}/GamesToRedeemInBackground"),
        ("*", "/Api/Bot/{botNames}/TwoFactorAuthentication"),
        ("*", "/Api/Bot/{botNames}/TwoFactorAuthentication/Token"),
        (
            "*",
            "/Api/Bot/{botNames}/TwoFactorAuthentication/Confirmations",
        ),
        ("*", "/Api/Bot/{botNames}/Redeem"),
        ("*", "/Api/Bot/{botNames}/AddLicense"),
        ("POST", "/Api/Command"),
        ("GET", "/Api/NLog"),
        ("GET", "/Api/NLog/File"),
        ("*", "/Api/Storage/{key}"),
        ("*", "/Api/IPC/Bans"),
        ("*", "/Api/IPC/Bans/{ip}"),
        ("GET", "/Api/Type/{type_name}"),
        ("GET", "/Api/Structure/{structure_name}"),
        ("GET", "/Api/WWW/GitHub/Release/{version}"),
        ("GET", "/Api/WWW/GitHub/Wiki/Page/{page}"),
        ("GET", "/Api/WWW/GitHub/Wiki/History/{page}"),
        ("GET", "/HealthCheck"),
        ("GET", "/swagger/XRF/swagger.json"),
    ]
}

// ---------------------------------------------------------------------------
// Bot surface
// ---------------------------------------------------------------------------

/// Status of one bot, as returned inside the envelope's `Result`
/// (a map of bot name → status, like ASF's `BotGet`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BotStatus {
    #[serde(rename = "BotName")]
    pub bot_name: String,
    /// Whether the bot is started (ASF's `Bot.IsConnectedAndLoggedOn` is the
    /// finer-grained live state; `Running` is this crate's start/stop state).
    #[serde(rename = "Running")]
    pub running: bool,
}

impl BotStatus {
    pub fn new(bot_name: impl Into<String>, running: bool) -> Self {
        Self {
            bot_name: bot_name.into(),
            running,
        }
    }
}

/// The bot operations the IPC layer needs. The embedding app (asf-core)
/// implements this over its real bots; tests implement it over a fake.
/// All methods take `&self` — implementations use interior mutability.
pub trait BotApi: Send + Sync {
    /// Names of all known bots, in display order.
    fn bot_names(&self) -> Vec<String>;
    /// Status of one bot, or `None` when no bot has that name.
    fn bot_status(&self, name: &str) -> Option<BotStatus>;
    /// Start one bot. `Err(message)` is an ASF-style failure message.
    fn start_bot(&self, name: &str) -> Result<bool, String>;
    /// Stop one bot. `Err(message)` is an ASF-style failure message.
    fn stop_bot(&self, name: &str) -> Result<bool, String>;
    /// Execute an ASF command (without any leading command prefix) and
    /// return its reply text, as ASF's `/Api/Command` does.
    fn execute_command(&self, command: &str) -> Result<String, String>;
    /// Full ASF `Bot` object for GET /Api/Bot/{botNames} (the panel builds its
    /// dashboard from these fields). `None` = fall back to the minimal
    /// `{ BotName, Running }` status object.
    fn bot_details(&self, _name: &str) -> Option<serde_json::Value> {
        None
    }
    /// Pause one bot (ASF's POST /Api/Bot/{botNames}/Pause with a
    /// BotPauseRequest body: `permanent`, plus `resume_in_seconds > 0`
    /// for a timed pause that resumes on its own).
    fn pause_bot(
        &self,
        _name: &str,
        _permanent: bool,
        _resume_in_seconds: u32,
    ) -> Result<bool, String> {
        Err("Pause is not available for this bot.".into())
    }
    /// Resume one bot (ASF's POST /Api/Bot/{botNames}/Resume).
    fn resume_bot(&self, _name: &str) -> Result<bool, String> {
        Err("Resume is not available for this bot.".into())
    }
    /// Create or replace a bot from a posted BotConfig JSON (ASF's
    /// POST /Api/Bot/{botNames} with a `{ botConfig }` body, used by
    /// the panel's create/edit dialogs). The bot starts if enabled.
    fn upsert_bot(&self, _name: &str, _config: serde_json::Value) -> Result<bool, String> {
        Err("Bot creation is not supported by this IPC handler.".into())
    }

    /// Delete a bot: stop it and remove its config (ASF's
    /// DELETE /Api/Bot/{botNames}, used by the panel's delete dialog).
    fn delete_bot(&self, _name: &str) -> Result<bool, String> {
        Err("Bot deletion is not supported by this IPC handler.".into())
    }

    /// Current 2FA token for one bot (ASF's
    /// GET /Api/Bot/{botNames}/TwoFactorAuthentication/Token).
    fn two_factor_token(&self, _name: &str) -> Result<String, String> {
        Err("Two-factor authentication is not available for this bot.".into())
    }
    /// Pending mobile confirmations of one bot, as ASF `Confirmation`
    /// JSON objects (GET .../TwoFactorAuthentication/Confirmations).
    fn two_factor_confirmations(&self, _name: &str) -> Result<Vec<serde_json::Value>, String> {
        Err("Two-factor authentication is not available for this bot.".into())
    }
    /// Accept/decline pending confirmations of one bot (POST
    /// .../TwoFactorAuthentication/Confirmations); returns the handled
    /// confirmations in ASF's shape.
    fn two_factor_handle_confirmations(
        &self,
        _name: &str,
        _accept: bool,
        _creator_ids: Option<Vec<u64>>,
        _accepted_type: Option<i32>,
    ) -> Result<Vec<serde_json::Value>, String> {
        Err("Two-factor authentication is not available for this bot.".into())
    }
    /// Import a mobile authenticator (POST .../TwoFactorAuthentication).
    fn two_factor_import(
        &self,
        _name: &str,
        _authenticator: serde_json::Value,
    ) -> Result<bool, String> {
        Err("Two-factor authentication is not available for this bot.".into())
    }
    /// Remove the bot's mobile authenticator (DELETE
    /// .../TwoFactorAuthentication); the Ok text is ASF's message.
    fn two_factor_remove(&self, _name: &str) -> Result<String, String> {
        Err("Two-factor authentication is not available for this bot.".into())
    }

    /// Save a new global config (ASF's POST /Api/ASF).
    fn update_global_config(&self, _config: serde_json::Value) -> Result<bool, String> {
        Err("Updating the global config is not supported by this IPC handler.".into())
    }
    /// The IPC password as stored after a successful global-config
    /// save (post-hashing form + IPCPasswordFormat), so the auth
    /// layer can hot-swap it without a restart. Outer `None` means
    /// this handler does not manage the password (leave the live one
    /// unchanged); `Some((None, _))` means the saved config clears
    /// it (open mode), exactly as a restart would load it.
    fn stored_ipc_password(&self) -> Option<(Option<String>, u8)> {
        None
    }
    /// Process-level ASF actions: "exit", "restart", "update"
    /// (ASF's POST /Api/ASF/Exit|Restart|Update).
    fn xrf_action(&self, _action: &str) -> Result<String, String> {
        Err("This XRF action is not supported by this IPC handler.".into())
    }
    /// ASF's POST /Api/Bot/{botNames}/AddLicense.
    fn add_license(&self, _name: &str, _apps: Vec<u32>) -> Result<bool, String> {
        Err("AddLicense is not available for this bot.".into())
    }
    /// ASF's POST /Api/Bot/{botNames}/Redeem.
    fn redeem_keys(&self, _name: &str, _keys: Vec<String>) -> Result<bool, String> {
        Err("Redeem is not available for this bot.".into())
    }
    /// ASF's POST /Api/Bot/{botNames}/Input (EInputType + value).
    fn bot_input(&self, _name: &str, _input_type: i32, _value: String) -> Result<bool, String> {
        Err("Input is not available for this bot.".into())
    }
    /// ASF's POST /Api/Bot/{botName}/Rename.
    fn rename_bot(&self, _name: &str, _new_name: &str) -> Result<bool, String> {
        Err("Rename is not supported by this IPC handler.".into())
    }
    /// ASF's GET /Api/Bot/{botNames}/Inventory (optionally per app/context).
    fn bot_inventory(&self, _name: &str) -> Result<serde_json::Value, String> {
        Err("Inventory is not available for this bot.".into())
    }
    /// Search the games the the panel GamesPlayedWhileIdle picker may
    /// offer for one bot: owned matches plus any other Steam app
    /// that is actually playable (addable iff playable, ownership
    /// not required). Returns (AppID, name) pairs, at most 10, with
    /// `exclude` (already selected) AppIDs left out.
    fn picker_game_search(
        &self,
        _name: &str,
        _query: &str,
        _exclude: &[u32],
    ) -> Result<Vec<(u32, String)>, String> {
        Err("Game search is not available for this bot.".into())
    }
    /// ASF's GET /Api/Bot/{botNames}/GamesToRedeemInBackground:
    /// the key → name map from the bot database.
    fn games_to_redeem(&self, _name: &str) -> Result<serde_json::Value, String> {
        Err("GamesToRedeemInBackground is not available for this bot.".into())
    }
    /// ASF's POST /Api/Bot/{botNames}/GamesToRedeemInBackground.
    fn set_games_to_redeem(
        &self,
        _name: &str,
        _games: Vec<(String, String)>,
    ) -> Result<bool, String> {
        Err("GamesToRedeemInBackground is not available for this bot.".into())
    }
    /// ASF's DELETE /Api/Bot/{botNames}/GamesToRedeemInBackground.
    fn clear_games_to_redeem(&self, _name: &str) -> Result<bool, String> {
        Err("GamesToRedeemInBackground is not available for this bot.".into())
    }
    /// Recent log entries as (absolute sequence, epoch seconds, line),
    /// oldest first (ASF's NLog file source). The sequence grows
    /// monotonically for the whole process run, so pagination indices
    /// stay stable even though the backing ring buffer evicts old
    /// lines, and the epoch lets each line be dated correctly.
    fn log_entries(&self) -> Vec<(u64, u64, String)> {
        Vec::new()
    }
    /// At most `limit` entries with seq > `seq` (audit-6: the WS
    /// loop clones only the batch it will send, not the whole
    /// ring slice behind it).
    fn log_entries_since(&self, seq: u64, limit: usize) -> Vec<(u64, u64, String)> {
        self.log_entries()
            .into_iter()
            .filter(|e| e.0 > seq)
            .take(limit)
            .collect()
    }
    /// (total seq, page of at most `count` entries ending at
    /// `last_at` or the newest when 0/out of range).
    fn log_entries_page(&self, count: usize, last_at: u64) -> (u64, Vec<(u64, u64, String)>) {
        let entries = self.log_entries();
        let total = entries.last().map(|e| e.0).unwrap_or(0);
        let end = if last_at == 0 || last_at > total {
            total
        } else {
            last_at
        };
        let mut picked: Vec<(u64, u64, String)> = entries
            .into_iter()
            .filter(|e| e.0 <= end)
            .rev()
            .take(count.max(1))
            .collect();
        picked.reverse();
        (total, picked)
    }

    /// The global config object ASF embeds in GET /Api/ASF responses.
    fn global_config(&self) -> Option<serde_json::Value> {
        None
    }
    /// Process start time (RFC 3339) for GET /Api/ASF.
    fn process_start_time(&self) -> Option<String> {
        None
    }
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

/// The stored IPC password and the EHashingMethod it uses (ASF's
/// IPCPassword + IPCPasswordFormat; format 0 = PlainText). Held
/// behind a lock in [`AppState`] so a global-config save can swap
/// it live instead of waiting for a restart.
#[derive(Clone, Default)]
pub struct IpcPassword {
    /// `None` (or empty) = open mode, no `Authentication` header required.
    pub password: Option<String>,
    pub format: u8,
}

/// Everything the HTTP handlers need: the known bot names, the bot
/// implementation behind them, and the optional IPC password.
#[derive(Clone)]
pub struct AppState {
    pub bot_names: Vec<String>,
    pub handler: Arc<dyn BotApi>,
    /// Live IPC password; swapped in place on global-config saves.
    pub ipc_password: Arc<RwLock<IpcPassword>>,
    /// Version string reported by GET /Api/ASF.
    pub version: String,
    /// ASF Storage endpoint backing map (the panel keeps its settings here).
    pub storage:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>>,
    /// Where the storage map persists across restarts (panel
    /// settings). `None` keeps it process-local (tests).
    pub storage_path: std::sync::Arc<std::sync::Mutex<Option<std::path::PathBuf>>>,
    /// Serializes storage snapshot+write: concurrent persists
    /// used to snapshot under the map lock but write outside
    /// it, so an older snapshot could rename over a newer one
    /// and silently lose the later update on restart.
    pub storage_persist_lock: std::sync::Arc<std::sync::Mutex<()>>,
    /// Failed-authentication counters per client IP (ASF's
    /// ApiAuthenticationMiddleware: 5 failures = banned, counters
    /// cleared hourly).
    pub failed_auth: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, (u8, std::time::Instant)>>,
    >,
    /// Serializes a global-config save with the live-password
    /// hot-swap that follows it, so concurrent saves cannot leave
    /// the file, the handler cache and the live password from
    /// different saves.
    pub global_config_update_lock: std::sync::Arc<std::sync::Mutex<()>>,
    /// #9 hashed-password verification memo: keyed digest -> expiry.
    pub auth_memo:
        std::sync::Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], std::time::Instant>>>,
    /// Per-process memo key; `None` when the OS RNG failed, in
    /// which case the memo is disabled entirely — the old
    /// all-zero fallback key made digests predictable.
    pub auth_memo_key: Option<std::sync::Arc<[u8; 32]>>,
    /// Pending first-message WS auth connections (cap 32).
    pub pending_ws_auth: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Established + pending log WS streams (audit-5 cap): pending
    /// auth was capped, but authenticated streams were not, so one
    /// client could open unbounded sockets each polling the log
    /// ring every second.
    pub active_ws_streams: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Bounds concurrent EXPENSIVE hashed-password verifications
    /// (PBKDF2/SCrypt): without it, a parallel guessing flood runs
    /// one KDF per connection on the blocking pool — CPU
    /// amplification — and every guess is verified before the
    /// failed-auth ban can accumulate. Memo hits and the plain
    /// format never take a permit.
    pub auth_verify_semaphore: std::sync::Arc<tokio::sync::Semaphore>,
    /// Bumped on every real IPC password change (audit-7): log
    /// websocket streams capture the epoch they authenticated
    /// under and disconnect when it moves, so rotating (or
    /// removing) the password actually evicts streams that
    /// authenticated with the old one instead of letting them
    /// read the log forever.
    pub auth_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Persistent panel sessions ("stay logged in until logout"):
    /// keyed digest of the random session token -> (auth epoch,
    /// creation order). The raw token only ever lives in the
    /// browser's HttpOnly cookie; the server stores no usable
    /// credential. Sessions die on logout, on IPC password
    /// change (epoch bump + clear), and on process restart.
    pub sessions: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], (u64, u64)>>>,
    pub session_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Boot readiness: the IPC server binds before `load_bots`
    /// registers the boot handles, and a mutation in that window
    /// could duplicate a bot, miss a delete, or race registration.
    /// Mutating API calls answer 503 until the app marks ready.
    /// Defaults ready (tests/library use); the app clears it
    /// before serving and sets it after boot loading.
    pub ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Bounds concurrent expensive blocking operations (bot
    /// actions, commands, confirmations): each parks a blocking
    /// thread for potentially minutes, so an authenticated flood
    /// must shed instead of piling up unbounded threads.
    pub expensive_semaphore: std::sync::Arc<tokio::sync::Semaphore>,
}

/// Failed-auth counters kept at most (see note_failed_auth).
const MAX_FAILED_AUTH_ENTRIES: usize = 10_000;

/// Drop failed-auth entries whose one-hour window has expired.
/// Called on every read/write of the map, so expired entries never
/// accumulate for the process lifetime; entries inside their window
/// (banned or counting) are untouched.
fn prune_failed_auth(
    map: &mut std::collections::HashMap<String, (u8, std::time::Instant)>,
    now: std::time::Instant,
) {
    map.retain(|_, (_, since)| now.duration_since(*since) < std::time::Duration::from_secs(3600));
}

/// Canonical ban-map key: an IPv4-mapped IPv6 address
/// (`::ffff:203.0.113.7`) is the same client as its IPv4 form;
/// keying them separately let one client hold two failure
/// counters and dodge the ban by alternating spellings.
fn normalize_ip(ip: std::net::IpAddr) -> String {
    match ip {
        std::net::IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => v6.to_string(),
        },
        std::net::IpAddr::V4(v4) => v4.to_string(),
    }
}

/// Memo key from OS randomness: only a full-length, non-zero
/// draw counts. Anything else disables the memo (`None`)
/// instead of keying digests with a predictable fallback.
fn auth_memo_key_from_rng(bytes: Option<Vec<u8>>) -> Option<std::sync::Arc<[u8; 32]>> {
    let bytes = bytes?;
    let key: [u8; 32] = bytes.try_into().ok()?;
    if key.iter().all(|b| *b == 0) {
        return None;
    }
    Some(std::sync::Arc::new(key))
}

impl AppState {
    pub fn new(handler: Arc<dyn BotApi>) -> Self {
        let bot_names = handler.bot_names();
        Self {
            bot_names,
            handler,
            ipc_password: Arc::new(RwLock::new(IpcPassword::default())),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            storage: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            storage_path: std::sync::Arc::new(std::sync::Mutex::new(None)),
            storage_persist_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            failed_auth: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            global_config_update_lock: std::sync::Arc::new(std::sync::Mutex::new(())),
            auth_memo: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            auth_memo_key: auth_memo_key_from_rng(xrf_config::crypto::os_random_bytes(32)),
            pending_ws_auth: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            active_ws_streams: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            // Two concurrent KDF verifications: enough for the
            // panel's own first login (later polls hit the memo),
            // small enough that a guessing flood cannot saturate
            // the host. Excess attempts queue briefly, then shed.
            auth_verify_semaphore: std::sync::Arc::new(tokio::sync::Semaphore::new(2)),
            auth_epoch: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            sessions: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            session_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            ready: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            expensive_semaphore: std::sync::Arc::new(tokio::sync::Semaphore::new(16)),
        }
    }

    /// Persist the storage map at `path`: load what a previous
    /// run saved (a corrupt/oversized file is left untouched and
    /// storage starts empty rather than overwriting evidence),
    /// and write through atomically on every change.
    pub fn with_storage_path(self, path: std::path::PathBuf) -> Self {
        if let Ok(text) = xrf_config::read_capped(&path, 8 * 1024 * 1024)
            .and_then(|bytes| String::from_utf8(bytes).map_err(std::io::Error::other))
        {
            if let Ok(serde_json::Value::Object(map)) =
                serde_json::from_str::<serde_json::Value>(&text)
            {
                let mut store = self.storage.lock_recover();
                let mut total = 0usize;
                for (key, value) in map.into_iter().take(MAX_STORAGE_ENTRIES) {
                    let value_bytes = serde_json::to_string(&value)
                        .map(|v| v.len())
                        .unwrap_or(usize::MAX);
                    if key.len() <= MAX_STORAGE_KEY_BYTES
                        && value_bytes <= MAX_STORAGE_VALUE_BYTES
                        && total.saturating_add(key.len() + value_bytes) <= MAX_STORAGE_TOTAL_BYTES
                    {
                        total += key.len() + value_bytes;
                        store.insert(key, value);
                    }
                }
            }
        }
        *self.storage_path.lock_recover() = Some(path);
        self
    }

    /// Persist the storage map; false when the write failed so
    /// callers can roll back and answer honestly instead of
    /// reporting a save that a restart would lose.
    fn persist_storage(&self) -> bool {
        // Hold across snapshot AND write (see the field doc):
        // the last persist to run snapshots the newest map.
        let _persist_guard = self.storage_persist_lock.lock_recover();
        let Some(path) = self.storage_path.lock_recover().clone() else {
            return true;
        };
        let snapshot = {
            let store = self.storage.lock_recover();
            serde_json::Value::Object(store.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        };
        match serde_json::to_string(&snapshot) {
            Ok(text) => xrf_config::atomic_write(&path, &text).is_ok(),
            Err(_) => false,
        }
    }

    pub fn with_ipc_password(self, password: Option<String>) -> Self {
        self.ipc_password.write_recover().password = password.filter(|p| !p.is_empty());
        self
    }

    /// The stored IPC password is hashed with the given EHashingMethod
    /// (ASF's IPCPasswordFormat); presented passwords are verified
    /// against it with ASF's ArchiCryptoHelper.VerifyHash.
    pub fn with_ipc_password_format(self, format: u8) -> Self {
        self.ipc_password.write_recover().format = format;
        self
    }

    fn ipc_password_snapshot(&self) -> IpcPassword {
        self.ipc_password.read_recover().clone()
    }

    /// Hot-swap the live IPC password after a successful
    /// global-config save, so the change applies immediately
    /// instead of at the next restart. Returns true when the stored
    /// password or format actually changed; an unchanged save is a
    /// no-op. On a real change the failed-auth counters are
    /// cleared: the save authenticated under the old password, so
    /// the owner proved knowledge of it, and stale failures (e.g.
    /// the panel still polling with the old password) must not lock
    /// them out under the new one.
    pub fn set_ipc_password(&self, password: Option<String>, format: u8) -> bool {
        // Same normalization as boot (with_ipc_password): an empty
        // stored password means open mode.
        let password = password.filter(|p| !p.is_empty());
        {
            let mut current = self.ipc_password.write_recover();
            if current.password == password && current.format == format {
                return false;
            }
            *current = IpcPassword { password, format };
        }
        self.clear_bans();
        self.auth_memo.lock_recover().clear();
        // Persistent sessions authenticated under the old password
        // must not survive rotation.
        self.sessions.lock_recover().clear();
        // Evict log streams authenticated under the old password
        // (they poll this epoch and close themselves).
        self.auth_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    }

    fn auth_epoch(&self) -> u64 {
        self.auth_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Mark boot loading finished (or not): while not ready,
    /// mutating API calls answer 503 (see the `ready` field).
    pub fn set_ready(&self, ready: bool) {
        self.ready.store(ready, std::sync::atomic::Ordering::SeqCst);
    }

    /// Client IP for ban bookkeeping: the LAST X-Forwarded-For entry
    /// when the direct peer is the local reverse proxy (loopback);
    /// otherwise the connection's remote address. Trusting the header
    /// from arbitrary peers would let a direct client rotate forged
    /// addresses to dodge the failed-auth ban, or frame another IP.
    /// The last entry is the one the trusted proxy itself appended
    /// (the peer it actually saw); earlier entries are whatever the
    /// client claimed, so keying the ban on the first entry let a
    /// proxied attacker rotate a forged first hop per attempt and
    /// never accumulate failures.
    fn client_ip(headers: &HeaderMap, remote: Option<std::net::SocketAddr>) -> String {
        let from_proxy = remote.map(|a| a.ip().is_loopback()).unwrap_or(false);
        if from_proxy {
            if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
                if let Some(last) = xff.rsplit(',').next() {
                    // Audit-5: only a real IP may key the ban map.
                    // A proxy that forwards (not appends) XFF, or a
                    // malformed header, otherwise mints unbounded
                    // distinct non-IP ban keys / dodges the ban.
                    if let Ok(ip) = last.trim().parse::<std::net::IpAddr>() {
                        return normalize_ip(ip);
                    }
                }
            }
        }
        remote
            .map(|a| normalize_ip(a.ip()))
            .unwrap_or_else(|| "unknown".into())
    }

    /// ASF bans an IP at 5 failed authorization attempts; the counters
    /// are cleared hourly, so a ban (and the count leading to it) only
    /// lives inside a one-hour window from the first failure.
    fn is_banned(&self, ip: &str) -> bool {
        {
            let mut map = self.failed_auth.lock_recover();
            prune_failed_auth(&mut map, std::time::Instant::now());
            map.get(ip).map(|(count, _)| *count >= 5).unwrap_or(false)
        }
    }

    fn note_failed_auth(&self, ip: &str) {
        {
            let mut map = self.failed_auth.lock_recover();
            let now = std::time::Instant::now();
            prune_failed_auth(&mut map, now);
            if !map.contains_key(ip) && map.len() >= MAX_FAILED_AUTH_ENTRIES {
                // Bound the map under an address-rotating flood:
                // evict the oldest non-banned counter to make room.
                // Banned entries are never evicted early — the ban
                // semantics (5 failures inside the hour) hold.
                let oldest = map
                    .iter()
                    .filter(|(_, (count, _))| *count < 5)
                    .min_by_key(|(_, (_, since))| *since)
                    .map(|(ip, _)| ip.clone());
                match oldest {
                    Some(oldest) => {
                        map.remove(&oldest);
                    }
                    None => return,
                }
            }
            let entry = map.entry(ip.to_owned()).or_insert((0, now));
            entry.0 = entry.0.saturating_add(1);
        }
    }

    /// A successful authorization clears the IP's failure counter.
    fn clear_failed_auth(&self, ip: &str) {
        {
            let mut map = self.failed_auth.lock_recover();
            map.remove(ip);
        }
    }

    /// Currently banned IPs (ASF's IPCBans GET).
    pub fn banned_ips(&self) -> Vec<String> {
        {
            let mut map = self.failed_auth.lock_recover();
            prune_failed_auth(&mut map, std::time::Instant::now());
            map.iter()
                .filter(|(_, (count, _))| *count >= 5)
                .map(|(ip, _)| ip.clone())
                .collect()
        }
    }

    /// ASF's IPCBans DELETE /{ip}: true when the IP was banned.
    pub fn unban_ip(&self, ip: &str) -> bool {
        // The ban map keys normalized addresses; accept the
        // mapped/expanded spellings of the same address too.
        let key = ip
            .trim()
            .parse::<std::net::IpAddr>()
            .map(normalize_ip)
            .unwrap_or_else(|_| ip.to_owned());
        let was_banned = self.is_banned(&key);
        {
            let mut map = self.failed_auth.lock_recover();
            map.remove(&key);
        }
        was_banned
    }

    /// ASF's IPCBans DELETE: clear all bans/counters.
    pub fn clear_bans(&self) {
        {
            let mut map = self.failed_auth.lock_recover();
            map.clear();
        }
    }

    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Resolve an ASF `botNames` path segment: `"ASF"` means all bots,
    /// otherwise a comma-separated list of names. Returns the ASF-style
    /// error message when any requested bot is unknown.
    fn resolve_bots(&self, bot_names: &str) -> Result<Vec<String>, String> {
        let known = self.handler.bot_names();
        let mut resolved: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for name in bot_names
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            if name.eq_ignore_ascii_case("XRF") {
                for actual in &known {
                    if seen.insert(actual.to_ascii_lowercase()) {
                        resolved.push(actual.clone());
                    }
                }
            } else if let Some(actual) = known.iter().find(|b| b.eq_ignore_ascii_case(name)) {
                if seen.insert(actual.to_ascii_lowercase()) {
                    resolved.push(actual.clone());
                }
            } else {
                return Err(format!("Couldn't find any bot named {bot_names}!"));
            }
        }
        if resolved.is_empty() {
            return Err(format!("Couldn't find any bot named {bot_names}!"));
        }
        Ok(resolved)
    }
}

// ---------------------------------------------------------------------------
// HTTP layer
// ---------------------------------------------------------------------------

type Envelope = (StatusCode, Json<serde_json::Value>);

fn envelope<T: Serialize>(response: ApiResponse<T>) -> Envelope {
    let status = StatusCode::OK;
    let value = serde_json::to_value(response).unwrap_or(serde_json::Value::Null);
    (status, Json(value))
}

fn ok<T: Serialize>(result: T) -> Envelope {
    envelope(ApiResponse::ok(result))
}

fn fail(message: impl Into<String>) -> Envelope {
    envelope(ApiResponse::<serde_json::Value>::fail(message))
}

/// Audit-5 multi-bot partial apply: when some bots applied and
/// others failed, the envelope must say both. The old shape
/// returned a bare failure on the first error, discarding the
/// already-applied bots' results, so callers believed nothing
/// happened while earlier bots had in fact changed state.
fn partial_fail(message: String, result: serde_json::Value) -> Envelope {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "Success": false,
            "Message": message,
            "Result": result,
        })),
    )
}

/// Info object for GET /Api/ASF, mirroring ASF's `ASFResponse`
/// (version / variant / can-update / memory usage).
#[derive(Debug, Serialize)]
pub struct XrfInfo {
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "BuildVariant")]
    pub build_variant: String,
    #[serde(rename = "CanUpdate")]
    pub can_update: bool,
    #[serde(rename = "MemoryUsage")]
    pub memory_usage: u64,
}

/// Process resident memory in kibibytes (ASF's MemoryUsage unit: the
/// panel divides by 1024 and shows MB). Linux reads /proc/self/statm
/// (resident pages x 4 KB on 4K-page platforms); elsewhere 0.
fn memory_usage_kb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            let resident_pages: u64 = statm
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            return resident_pages.saturating_mul(4);
        }
    }
    0
}

async fn xrf_get(State(state): State<AppState>) -> Envelope {
    ok(serde_json::json!({
        "BuildVariant": "Generic",
        "CanUpdate": false,
        "GlobalConfig": state.handler.global_config(),
        "MemoryUsage": memory_usage_kb(),
        "ProcessStartTime": state.handler.process_start_time(),
        "Service": false,
        "Version": state.version,
    }))
}

async fn bot_get(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    // Bot details read the bot mutex, which a running logon holds for
    // its whole duration: on a runtime worker, status polls would park
    // workers until the panel stalls. The blocking pool absorbs it.
    tokio::task::spawn_blocking(move || bot_get_sync(&state, &bot_names))
        .await
        .unwrap_or_else(|_| fail("IPC bot query task failed".to_owned()))
}

fn bot_get_sync(state: &AppState, bot_names: &str) -> Envelope {
    match state.resolve_bots(bot_names) {
        Ok(names) => {
            let mut result = BTreeMap::new();
            for name in names {
                if let Some(details) = state.handler.bot_details(&name) {
                    result.insert(name, details);
                    continue;
                }
                match state.handler.bot_status(&name) {
                    Some(status) => {
                        result.insert(
                            name,
                            serde_json::to_value(status).unwrap_or(serde_json::Value::Null),
                        );
                    }
                    None => return fail(format!("Couldn't find any bot named {bot_names}!")),
                }
            }
            ok(result)
        }
        Err(message) => fail(message),
    }
}

async fn bot_start(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    bot_action_blocking(&state, &bot_names, |handler, name| handler.start_bot(name)).await
}

async fn bot_stop(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    bot_action_blocking(&state, &bot_names, |handler, name| handler.stop_bot(name)).await
}

/// Mask placeholder the panel round-trips for "keep this bot's
/// own secret" (mirrors the app layer's MASKED_SECRET).
const MASKED_SECRET_PLACEHOLDER: &str = "__XRF_MASKED_SECRET__";

/// The first field of a multi-bot config body that must never be
/// stamped onto several bots at once, if any. One body applied
/// to many bots carrying a real secret (or an empty/null clear)
/// would overwrite every bot's own credential with the same
/// value — or erase them all — and the duplicate-login guard
/// only ever covered SteamLogin. Masked secrets are safe (each
/// bot restores its own), a null SteamPassword preserves each
/// bot's own, and a WebProxy without userinfo (or with masked
/// userinfo) is a legitimate mass edit.
fn multi_bot_config_forbidden_field(config: &serde_json::Value) -> Option<&'static str> {
    let obj = config.as_object()?;
    let get = |field: &str| {
        obj.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(field))
            .map(|(_, v)| v)
    };
    // SteamLogin: any non-null value (empty clears every login).
    if let Some(login) = get("SteamLogin") {
        if !login.is_null() {
            return Some("SteamLogin");
        }
    }
    for field in [
        "SteamPassword",
        "SteamParentalCode",
        "SteamTradeToken",
        "WebProxyPassword",
        "WebProxyUsername",
    ] {
        if let Some(value) = get(field) {
            let masked = value.as_str() == Some(MASKED_SECRET_PLACEHOLDER);
            // A null SteamPassword preserves each bot's own
            // (app-layer semantics); every other present secret
            // field — real, empty or null — would stamp or
            // clear the same value on all of them.
            let preserves = field == "SteamPassword" && value.is_null();
            if !masked && !preserves {
                return Some(field);
            }
        }
    }
    // WebProxy with real embedded credentials stamps them too.
    if let Some(proxy) = get("WebProxy").and_then(|v| v.as_str()) {
        if let Some(authority) = proxy.split("://").nth(1) {
            let authority = authority.split(['/', '?', '#']).next().unwrap_or("");
            if let Some((userinfo, _)) = authority.rsplit_once('@') {
                if !userinfo.is_empty() && userinfo != MASKED_SECRET_PLACEHOLDER {
                    return Some("WebProxy");
                }
            }
        }
    }
    None
}

/// POST /Api/Bot/{botNames}: with a `{ botConfig }` body this is ASF's
/// create/update-bot call (the panel's create & config dialogs); with no
/// config body it starts the bot(s), as ASF does. A MALFORMED body —
/// invalid JSON, a non-object document, or a `botConfig` that is
/// present but not an object — is rejected before any side effect:
/// it used to fall through to the start path, so a broken config
/// save silently started the bot instead of reporting the error.
async fn bot_post(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    body: axum::body::Bytes,
) -> Envelope {
    let config = if body.iter().all(|b| b.is_ascii_whitespace()) {
        None
    } else {
        let value: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(e) => return fail(format!("Invalid bot request body: {e}")),
        };
        let Some(obj) = value.as_object() else {
            return fail("Invalid bot request body: expected a JSON object.".to_owned());
        };
        match obj
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("botConfig"))
            .map(|(_, v)| v)
        {
            None | Some(serde_json::Value::Null) => None,
            Some(config) if config.is_object() => Some(config.clone()),
            Some(_) => {
                return fail("Invalid bot request body: botConfig must be an object.".to_owned());
            }
        }
    };
    match config {
        Some(config) => {
            // The creation gate waits for a first logon (up to 150 s):
            // that wait belongs on the blocking pool, not a runtime
            // worker, or a single Guard-protected creation can stall
            // the whole panel.
            let state2 = state.clone();
            let names = bot_names.clone();
            tokio::task::spawn_blocking(move || {
                let mut results = serde_json::Map::new();
                let mut expanded: Vec<String> = Vec::new();
                let mut seen_names = std::collections::HashSet::new();
                for name in names.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    if name.eq_ignore_ascii_case("XRF") {
                        let known = state2.handler.bot_names();
                        if known.is_empty() {
                            if seen_names.insert("xrf".to_owned()) {
                                expanded.push(name.to_owned());
                            }
                        }
                        for actual in known {
                            if seen_names.insert(actual.to_ascii_lowercase()) {
                                expanded.push(actual);
                            }
                        }
                    } else if seen_names.insert(name.to_ascii_lowercase()) {
                        expanded.push(name.to_owned());
                    }
                }
                // Audit-5 XRF login guard, extended to every
                // secret: one config body applied to several
                // bots (the XRF aggregate above all) must never
                // carry a SteamLogin or a real/clearing secret —
                // it would stamp one account/credential onto
                // every bot (or erase them all), and per-bot
                // guards would only stop it midway, after the
                // first bots had already been overwritten.
                // Refuse before anything is applied.
                if expanded.len() > 1 {
                    if let Some(field) = multi_bot_config_forbidden_field(&config) {
                        return fail(format!(
                            "{field} cannot be applied to multiple bots at once; save each bot separately."
                        ));
                    }
                }
                let mut errors: Vec<String> = Vec::new();
                for name in &expanded {
                    let name = name.as_str();
                    match state2.handler.upsert_bot(name, config.clone()) {
                        Ok(done) => {
                            results.insert(name.to_owned(), serde_json::Value::Bool(done));
                        }
                        Err(e) => errors.push(format!("{name}: {e}")),
                    }
                }
                if !errors.is_empty() {
                    if results.is_empty() {
                        return fail(errors.join("; "));
                    }
                    return partial_fail(
                        format!(
                            "Applied to {} bot(s); failed for: {}",
                            results.len(),
                            errors.join("; ")
                        ),
                        serde_json::Value::Object(results),
                    );
                }
                if results.is_empty() {
                    return fail(format!("Couldn't find any bot named {names}!"));
                }
                ok(serde_json::Value::Object(results))
            })
            .await
            .unwrap_or_else(|_| fail("IPC upsert task failed".to_owned()))
        }
        None => {
            bot_action_blocking(&state, &bot_names, |handler, name| handler.start_bot(name)).await
        }
    }
}

/// DELETE /Api/Bot/{botNames}: ASF deletes the bot (config included).
async fn bot_delete(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    bot_action_blocking(&state, &bot_names, |handler, name| handler.delete_bot(name)).await
}

async fn bot_pause(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    body: axum::body::Bytes,
) -> Envelope {
    // ASF's BotPauseRequest; the panel posts camelCase keys, ASF's own
    // clients PascalCase — accept both. An EMPTY body is a plain
    // pause, but a malformed one is an error (audit-4): the old
    // Option<Json<_>> extractor turned unparseable JSON, non-object
    // bodies and wrong-typed fields into a silent plain pause, so a
    // client asking for a permanent/timed pause got a different
    // pause than it asked for, with a success envelope.
    let (permanent, resume_in_seconds) = if body.iter().all(|b| b.is_ascii_whitespace()) {
        (false, 0)
    } else {
        let value: serde_json::Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => return fail("Invalid pause request body!"),
        };
        let Some(obj) = value.as_object() else {
            return fail("Invalid pause request body!");
        };
        let permanent = match obj.get("Permanent").or_else(|| obj.get("permanent")) {
            None => false,
            Some(x) => match x.as_bool() {
                Some(flag) => flag,
                None => return fail("\"Permanent\" is invalid!"),
            },
        };
        let resume_in_seconds = match obj
            .get("ResumeInSeconds")
            .or_else(|| obj.get("resumeInSeconds"))
        {
            None => 0,
            // Out-of-range values are an error, never a silent wrap
            // to a different pause duration.
            Some(x) => match x.as_u64().and_then(|n| u32::try_from(n).ok()) {
                Some(secs) => secs,
                None => return fail("\"ResumeInSeconds\" is invalid!"),
            },
        };
        (permanent, resume_in_seconds)
    };
    bot_action_blocking(&state, &bot_names, move |handler, name| {
        handler.pause_bot(name, permanent, resume_in_seconds)
    })
    .await
}

async fn bot_resume(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    bot_action_blocking(&state, &bot_names, |handler, name| handler.resume_bot(name)).await
}

fn bot_action(
    state: &AppState,
    bot_names: &str,
    action: impl Fn(&dyn BotApi, &str) -> Result<bool, String>,
) -> Envelope {
    match state.resolve_bots(bot_names) {
        Ok(names) => {
            let mut result = BTreeMap::new();
            let mut errors: Vec<String> = Vec::new();
            for name in names {
                match action(state.handler.as_ref(), &name) {
                    Ok(done) => {
                        result.insert(name, done);
                    }
                    // Audit-5: keep going and report every bot;
                    // stopping at the first error hid the bots
                    // already applied (and skipped the rest).
                    Err(message) => errors.push(format!("{name}: {message}")),
                }
            }
            if errors.is_empty() {
                ok(result)
            } else if result.is_empty() {
                fail(errors.join("; "))
            } else {
                partial_fail(
                    format!(
                        "Applied to {} bot(s); failed for: {}",
                        result.len(),
                        errors.join("; ")
                    ),
                    serde_json::to_value(result).unwrap_or(serde_json::Value::Null),
                )
            }
        }
        Err(message) => fail(message),
    }
}

/// bot_action on the blocking pool: bot operations can wait a long time
/// (a Start that runs into a Steam Guard round-trip holds the bot for
/// minutes). On a runtime worker that wait would park the worker, and
/// enough parked workers stall the whole panel — observed live when a
/// Guard-waiting bot made every page time out.
async fn bot_action_blocking(
    state: &AppState,
    bot_names: &str,
    action: impl Fn(&dyn BotApi, &str) -> Result<bool, String> + Send + Sync + 'static,
) -> Envelope {
    let Ok(_permit) = state.expensive_semaphore.clone().try_acquire_owned() else {
        return fail("Too many operations in progress; retry shortly.".to_owned());
    };
    let state = state.clone();
    let bot_names = bot_names.to_owned();
    tokio::task::spawn_blocking(move || bot_action(&state, &bot_names, action))
        .await
        .unwrap_or_else(|_| fail("IPC action task failed".to_owned()))
}

/// Body of ASF's POST /Api/Command: `{ "Command": "..." }`.
#[derive(Debug, Deserialize)]
pub struct CommandRequest {
    #[serde(rename = "Command", default)]
    pub command: Option<String>,
}

async fn command_post(
    State(state): State<AppState>,
    Json(request): Json<CommandRequest>,
) -> Envelope {
    let command = request.command.unwrap_or_default();
    if command.trim().is_empty() {
        // ASF: Strings.FormatErrorIsEmpty(nameof(Command))
        return fail("\"Command\" is empty!");
    }
    let Ok(_permit) = state.expensive_semaphore.clone().try_acquire_owned() else {
        return fail("Too many operations in progress; retry shortly.".to_owned());
    };
    let state2 = state.clone();
    tokio::task::spawn_blocking(move || match state2.handler.execute_command(&command) {
        Ok(reply) => ok(reply),
        Err(message) => fail(message),
    })
    .await
    .unwrap_or_else(|_| fail("IPC command task failed".to_owned()))
}

/// GET Api/WWW/GitHub/Release — the panel compares our version against the
/// latest release to decide which wiki revision to read. Reporting our
/// own version (truthful: this build is not ASF) makes the UI use the
/// current wiki page, which is what we serve below.
async fn github_release_get(State(state): State<AppState>) -> Envelope {
    ok(serde_json::json!({
        "ChangelogHTML": "",
        "ChangelogPlainText": "",
        "ReleasedAt": state.handler.process_start_time().unwrap_or_default(),
        "Stable": true,
        "Version": state.version,
    }))
}

/// Wiki pages cached with a TTL and hard caps: the page name comes
/// from the URL, so an unbounded cache is an unbounded memory sink
/// for anyone who can call the route.
const WIKI_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(3600);
const MAX_WIKI_CACHE_ENTRIES: usize = 32;
const MAX_WIKI_CACHE_BYTES: usize = 8 * 1024 * 1024;

/// A wiki page name is a single path segment of plain name
/// characters. Anything else (`..`, `/`, URL escapes) could walk
/// the github.com URL into a different path.
fn valid_wiki_page(page: &str) -> bool {
    !page.is_empty()
        && page.len() <= 128
        && !page.contains("..")
        && page
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Insert into the wiki cache, expiring stale entries and evicting
/// oldest-first until both caps hold. A page larger than the whole
/// byte budget is served but not cached.
fn wiki_cache_insert(
    cache: &mut std::collections::HashMap<String, (std::time::Instant, String)>,
    page: String,
    text: String,
    now: std::time::Instant,
) {
    cache.retain(|_, (at, _)| now.duration_since(*at) < WIKI_CACHE_TTL);
    if text.len() > MAX_WIKI_CACHE_BYTES {
        return;
    }
    cache.insert(page, (now, text));
    loop {
        let bytes: usize = cache
            .values()
            .fold(0usize, |acc, (_, t)| acc.saturating_add(t.len()));
        if cache.len() <= MAX_WIKI_CACHE_ENTRIES && bytes <= MAX_WIKI_CACHE_BYTES {
            break;
        }
        let oldest = cache
            .iter()
            .min_by_key(|(_, (at, _))| *at)
            .map(|(page, _)| page.clone());
        match oldest {
            Some(oldest) => {
                cache.remove(&oldest);
            }
            None => break,
        }
    }
}

/// Fetch a GitHub wiki/release document with hard timeouts. The
/// bare `ureq::get` default agent has no global timeout: a hung
/// connection parked a blocking-pool thread (and the panel request
/// behind it) indefinitely, and a few such requests could exhaust
/// the pool for every other IPC call. 15 s global / 5 s connect is
/// generous for a wiki page and bounds the damage.
const GITHUB_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const GITHUB_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

fn fetch_text(url: &str) -> Result<String, String> {
    use std::sync::OnceLock;
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(GITHUB_FETCH_TIMEOUT))
            .timeout_connect(Some(GITHUB_CONNECT_TIMEOUT))
            .build()
            .into()
    });
    let mut response = agent
        .get(url)
        .header("User-Agent", "XinuRustyFarm")
        .call()
        .map_err(|e| e.to_string())?;
    let body = response
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024 + 1)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    if body.len() > 4 * 1024 * 1024 {
        return Err("Response too large.".into());
    }
    Ok(body)
}

/// GET Api/WWW/GitHub/Wiki/Page/{page} — ASF proxies the project's wiki
/// page (the `markdown-body` fragment) for the panel's parameter
/// descriptions. We fetch it live the same way and cache it in memory.
async fn github_wiki_page_get(Path(page): Path<String>) -> Envelope {
    if !valid_wiki_page(&page) {
        return fail("Invalid wiki page!");
    }
    use std::sync::OnceLock;
    static CACHE: OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, (std::time::Instant, String)>>,
    > = OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    {
        let mut c = cache.lock_recover();
        let now = std::time::Instant::now();
        c.retain(|_, (at, _)| now.duration_since(*at) < WIKI_CACHE_TTL);
        if let Some((_, html)) = c.get(&page) {
            return ok(html.clone());
        }
    }
    let url = format!("https://github.com/JustArchiNET/ArchiSteamFarm/wiki/{page}");
    // Blocking HTTP on a worker thread: this handler is async.
    let fetched = tokio::task::spawn_blocking(move || fetch_text(&url)).await;
    match fetched {
        Ok(Ok(html)) => {
            // Fail closed when the fragment is absent (audit-7):
            // serving the whole GitHub document into the panel
            // DOM would inject its scripts/handlers into the
            // panel origin; a missing markdown-body means the
            // markup drifted and an honest error beats that.
            let Some(mut fragment) = extract_markdown_body(&html) else {
                return fail("Couldn't fetch the wiki page.");
            };
            // XinuRustyFarm has no remote-communication feature (no ASF group
            // auto-join, no public listing), and the user asked for it to
            // disappear from the bot menu entirely: strip the parameter's
            // section from the Configuration page the panel builds the
            // config editor from.
            if page.eq_ignore_ascii_case("Configuration") {
                fragment = strip_remote_communication(&fragment);
                fragment = strip_wiki_parameter(&fragment, "SteamMasterClanID");
                fragment = strip_wiki_parameter(&fragment, "UserInterfaceMode");
            }
            let fragment = sanitize_wiki_html(&fragment);
            {
                let mut c = cache.lock_recover();
                wiki_cache_insert(&mut c, page, fragment.clone(), std::time::Instant::now());
            }
            ok(fragment)
        }
        _ => fail("Couldn't fetch the wiki page."),
    }
}

/// Backend sanitizer for proxied wiki HTML. The fragment is
/// third-party markup (GitHub's rendering of a wiki anyone with
/// repo access can edit) that the panel inserts into its own DOM
/// in the panel origin, where the IPC password lives in page
/// state: a `<script>`, an `onerror=` handler or a
/// `javascript:` link in the fragment would run with panel
/// privileges. GitHub sanitizes its own rendering today, but
/// the backend must not depend on that (the history view's
/// `<main>` region is page chrome, not sanitized markdown at
/// all). Allowlist tags/attributes, drop dangerous containers
/// with their content, and scheme-check every URL attribute.
fn sanitize_wiki_html(html: &str) -> String {
    const ALLOWED_TAGS: &[&str] = &[
        "a",
        "abbr",
        "b",
        "blockquote",
        "br",
        "caption",
        "cite",
        "code",
        "dd",
        "del",
        "details",
        "dfn",
        "div",
        "dl",
        "dt",
        "em",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "hr",
        "i",
        "img",
        "ins",
        "kbd",
        "li",
        "mark",
        "ol",
        "p",
        "pre",
        "q",
        "s",
        "samp",
        "small",
        "span",
        "strong",
        "sub",
        "summary",
        "sup",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "u",
        "ul",
        "var",
    ];
    // Containers whose CONTENT is active or non-textual: drop the
    // whole subtree, not just the tag.
    const DROP_CONTENT_TAGS: &[&str] = &[
        "applet", "audio", "button", "canvas", "embed", "form", "frame", "frameset", "iframe",
        "math", "noscript", "object", "script", "select", "style", "svg", "template", "textarea",
        "title", "video",
    ];
    const ALLOWED_ATTRS: &[&str] = &[
        "align",
        "alt",
        "aria-hidden",
        "aria-label",
        "checked",
        "class",
        "colspan",
        "dir",
        "disabled",
        "height",
        "href",
        "id",
        "lang",
        "open",
        "rel",
        "rowspan",
        "src",
        "start",
        "title",
        "type",
        "width",
    ];
    fn url_is_safe(value: &str) -> bool {
        // Decode numeric character references and strip ASCII
        // whitespace/control before the scheme check, so
        // `java&#x09;script:` cannot slip past.
        let mut decoded = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(at) = rest.find("&#") {
            decoded.push_str(&rest[..at]);
            let tail = &rest[at + 2..];
            let (digits, radix, consumed) = if let Some(hex) = tail.strip_prefix(['x', 'X']) {
                let n = hex.chars().take_while(|c| c.is_ascii_hexdigit()).count();
                (&hex[..n], 16, 1 + n)
            } else {
                let n = tail.chars().take_while(|c| c.is_ascii_digit()).count();
                (&tail[..n], 10, n)
            };
            match u32::from_str_radix(digits, radix)
                .ok()
                .and_then(char::from_u32)
            {
                Some(c) => decoded.push(c),
                None => decoded.push_str("&#"),
            }
            rest = &tail[consumed..];
            rest = rest.strip_prefix(';').unwrap_or(rest);
        }
        decoded.push_str(rest);
        let compact: String = decoded
            .chars()
            .filter(|c| !c.is_ascii_whitespace() && !c.is_ascii_control())
            .collect();
        let lower = compact.to_ascii_lowercase();
        // Relative references (path, fragment, query) carry no scheme.
        let Some(colon) = lower.find(':') else {
            return true;
        };
        let scheme = &lower[..colon];
        if scheme.contains(['/', '?', '#']) {
            return true; // colon sits in the path/query, not a scheme
        }
        matches!(scheme, "http" | "https" | "mailto")
    }
    fn escape_attr(value: &str) -> String {
        value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    // Name of a drop-content container we are inside, with depth.
    let mut dropping: Option<(&str, usize)> = None;
    while let Some(at) = rest.find('<') {
        if dropping.is_none() {
            out.push_str(&rest[..at]);
        }
        let tail = &rest[at..];
        // Comments and declarations never survive.
        if let Some(end) = tail.strip_prefix("<!--").and_then(|t| t.find("-->")) {
            rest = &tail[4 + end + 3..];
            continue;
        }
        // Find the tag end, respecting quoted attribute values.
        let mut quote: Option<u8> = None;
        let mut tag_end = None;
        for (i, b) in tail.bytes().enumerate().skip(1) {
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => {
                    tag_end = Some(i);
                    break;
                }
                None => {}
            }
        }
        let Some(tag_end) = tag_end else {
            if dropping.is_none() {
                out.push_str("&lt;");
                out.push_str(&tail[1..]);
            }
            break;
        };
        let inner = &tail[1..tag_end];
        rest = &tail[tag_end + 1..];
        let inner = inner.trim();
        if inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        let (closing, inner) = match inner.strip_prefix('/') {
            Some(stripped) => (true, stripped.trim_start()),
            None => (false, inner),
        };
        let name_end = inner
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(inner.len());
        let name = inner[..name_end].to_ascii_lowercase();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            if dropping.is_none() {
                out.push_str("&lt;");
                out.push_str(&tail[1..=tag_end]);
            }
            continue;
        }
        if let Some((drop_name, depth)) = dropping {
            if name == drop_name {
                if closing {
                    dropping = if depth <= 1 {
                        None
                    } else {
                        Some((drop_name, depth - 1))
                    };
                } else if !inner.ends_with('/') {
                    dropping = Some((drop_name, depth + 1));
                }
            }
            continue;
        }
        if DROP_CONTENT_TAGS.contains(&name.as_str()) {
            if !closing && !inner.ends_with('/') {
                // Leak the name to a 'static slice from the table.
                let static_name = DROP_CONTENT_TAGS
                    .iter()
                    .find(|t| **t == name)
                    .copied()
                    .unwrap_or("script");
                dropping = Some((static_name, 1));
            }
            continue;
        }
        if !ALLOWED_TAGS.contains(&name.as_str()) {
            continue; // strip the tag, keep its text content
        }
        if closing {
            out.push_str(&format!("</{name}>"));
            continue;
        }
        // Parse and filter attributes.
        let mut attrs = String::new();
        let mut attr_rest = inner[name_end..].trim();
        if let Some(stripped) = attr_rest.strip_suffix('/') {
            attr_rest = stripped.trim_end();
        }
        while !attr_rest.is_empty() {
            let attr_end = attr_rest
                .find(|c: char| c.is_ascii_whitespace() || c == '=')
                .unwrap_or(attr_rest.len());
            let attr_name = attr_rest[..attr_end].to_ascii_lowercase();
            let mut remainder = attr_rest[attr_end..].trim_start();
            let mut value: Option<String> = None;
            if let Some(after_eq) = remainder.strip_prefix('=') {
                let after_eq = after_eq.trim_start();
                if let Some(quoted) = after_eq.strip_prefix(['"', '\'']) {
                    let quote_char = after_eq.chars().next().unwrap_or('"');
                    let end = quoted.find(quote_char).unwrap_or(quoted.len());
                    value = Some(quoted[..end].to_owned());
                    remainder = quoted[end..].strip_prefix(quote_char).unwrap_or("");
                } else {
                    let end = after_eq
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(after_eq.len());
                    value = Some(after_eq[..end].to_owned());
                    remainder = &after_eq[end..];
                }
            }
            attr_rest = remainder.trim_start();
            if !ALLOWED_ATTRS.contains(&attr_name.as_str()) {
                continue;
            }
            match value {
                Some(value) => {
                    if (attr_name == "href" || attr_name == "src") && !url_is_safe(&value) {
                        continue;
                    }
                    attrs.push_str(&format!(" {attr_name}=\"{}\"", escape_attr(&value)));
                }
                None => attrs.push_str(&format!(" {attr_name}")),
            }
        }
        out.push_str(&format!("<{name}{attrs}>"));
    }
    if dropping.is_none() {
        out.push_str(rest);
    }
    out
}

/// Remove the `RemoteCommunication` parameter from a rendered wiki
/// Configuration fragment: its whole section (from the preceding <hr>
/// to the next one) plus its lines in the example configs. the panel builds
/// the config editor's fields from these sections, so a stripped
/// parameter simply does not appear in the menu.
fn strip_remote_communication(fragment: &str) -> String {
    let mut out = fragment.to_owned();
    // The parameter section.
    if let Some(heading) = out.find("<code>RemoteCommunication</code>") {
        let section_start = out[..heading].rfind("<hr>").unwrap_or(heading);
        let section_end = out[heading..]
            .find("<hr>")
            .map(|i| i + heading)
            .unwrap_or(out.len());
        out.replace_range(section_start..section_end, "");
    }
    // Its lines in the example configs (plain and syntax-highlighted).
    for needle in [
        "&quot;RemoteCommunication&quot;: 3,",
        ">\"RemoteCommunication\"</span>: <span class=\"pl-c1\">3</span>,",
    ] {
        if let Some(pos) = out.find(needle) {
            let line_start = out[..pos].rfind('\n').map(|i| i + 1).unwrap_or(pos);
            let line_end = out[pos..]
                .find('\n')
                .map(|i| i + pos + 1)
                .unwrap_or(out.len());
            out.replace_range(line_start..line_end, "");
        }
    }
    out
}

/// Remove one parameter from a rendered wiki Configuration fragment:
/// its whole section (from the preceding <hr> to the next one) plus
/// every example-config line mentioning it (plain `&quot;Name&quot;`
/// and syntax-highlighted forms). Generic counterpart of
/// `strip_remote_communication` for the M1-hidden parameters.
fn strip_wiki_parameter(fragment: &str, name: &str) -> String {
    let mut out = fragment.to_owned();
    let heading_marker = format!("<code>{name}</code>");
    if let Some(heading) = out.find(&heading_marker) {
        let section_start = out[..heading].rfind("<hr>").unwrap_or(heading);
        let section_end = out[heading..]
            .find("<hr>")
            .map(|i| i + heading)
            .unwrap_or(out.len());
        out.replace_range(section_start..section_end, "");
    }
    for needle in [format!("&quot;{name}&quot;"), format!(">\"{name}\"</span>")] {
        while let Some(pos) = out.find(&needle) {
            let line_start = out[..pos].rfind('\n').map(|i| i + 1).unwrap_or(pos);
            let line_end = out[pos..]
                .find('\n')
                .map(|i| i + pos + 1)
                .unwrap_or(out.len());
            out.replace_range(line_start..line_end, "");
        }
    }
    out
}

/// Slice out the inner HTML of GitHub's `markdown-body` div by balancing
/// nested <div> tags (good enough for GitHub's rendered wiki pages).
fn extract_markdown_body(html: &str) -> Option<String> {
    let marker = html.find("markdown-body")?;
    let open_end = html[marker..].find('>')? + marker + 1;
    let mut depth = 1usize;
    let mut pos = open_end;
    while depth > 0 {
        let next_open = html[pos..].find("<div").map(|i| i + pos);
        let next_close = html[pos..].find("</div>").map(|i| i + pos);
        match (next_open, next_close) {
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                pos = o + 4;
            }
            (_, Some(c)) => {
                depth -= 1;
                if depth == 0 {
                    return Some(html[open_end..c].to_owned());
                }
                pos = c + 6;
            }
            _ => return None,
        }
    }
    None
}

/// The `<main>...</main>` region of a page, when present in that
/// order. Audit-7 panic: the old inline slice searched `<main`
/// and `</main>` independently, so a document whose closing tag
/// preceded the opening one (drifted/hostile markup) sliced
/// `html[start..end + 7]` with start > end and panicked the
/// request task.
fn extract_main_content(html: &str) -> Option<String> {
    let start = html.find("<main")?;
    let end = html[start..].find("</main>")? + start + "</main>".len();
    Some(html[start..end].to_owned())
}

/// GET Api/NLog/File?count=N&lastAt=M — ASF's log history endpoint with
/// ASF's pagination semantics (lastAt 0 = from the end).
async fn nlog_file_get(
    State(state): State<AppState>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Envelope {
    // Cap the page: the ring holds 500 lines, and an unbounded
    // count only made the handler clone/format work for nothing.
    let count: usize = params
        .get("count")
        .and_then(|v| v.parse().ok())
        .unwrap_or(100)
        .min(500);
    let last_at: u64 = params
        .get("lastAt")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let (total, picked) = state.handler.log_entries_page(count, last_at);
    if total == 0 {
        return fail("Log is empty.");
    }
    ok(serde_json::json!({
        "Content": picked
            .iter()
            .map(|e| format_nlog_line(e.1, &e.2))
            .collect::<Vec<String>>(),
        "TotalLines": total,
    }))
}

async fn storage_get(State(state): State<AppState>, Path(key): Path<String>) -> Envelope {
    match state.storage.lock_some().and_then(|s| s.get(&key).cloned()) {
        Some(value) => ok(value),
        None => fail(format!("Couldn't find a storage entry named {key}!")),
    }
}

/// Authenticated storage bounds: the panel keeps small settings here;
/// without caps an authenticated client could grow the map (and
/// the process) without limit. Updating an existing key always
/// works; only new keys past the cap are refused.
const MAX_STORAGE_ENTRIES: usize = 256;
const MAX_STORAGE_KEY_BYTES: usize = 256;
const MAX_STORAGE_VALUE_BYTES: usize = 256 * 1024;
/// Whole-map cap, well under the 8 MiB load cap: per-entry caps
/// alone allowed 64 MiB of storage that the next boot would
/// refuse to load, silently emptying every panel setting.
const MAX_STORAGE_TOTAL_BYTES: usize = 4 * 1024 * 1024;

async fn storage_post(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(value): Json<serde_json::Value>,
) -> Envelope {
    if key.len() > MAX_STORAGE_KEY_BYTES {
        return fail("Storage key is too long!");
    }
    if serde_json::to_string(&value)
        .map(|s| s.len())
        .unwrap_or(usize::MAX)
        > MAX_STORAGE_VALUE_BYTES
    {
        return fail("Storage value is too large!");
    }
    let previous = {
        let mut store = state.storage.lock_recover();
        if !store.contains_key(&key) && store.len() >= MAX_STORAGE_ENTRIES {
            return fail("Storage is full!");
        }
        // Whole-map bound (see MAX_STORAGE_TOTAL_BYTES).
        let total: usize = store
            .iter()
            .filter(|(k, _)| **k != key)
            .map(|(k, v)| k.len() + serde_json::to_string(v).map(|s| s.len()).unwrap_or(0))
            .sum();
        let value_bytes = serde_json::to_string(&value)
            .map(|s| s.len())
            .unwrap_or(usize::MAX);
        if total.saturating_add(key.len() + value_bytes) > MAX_STORAGE_TOTAL_BYTES {
            return fail("Storage is full!");
        }
        store.insert(key.clone(), value)
    };
    if !state.persist_storage() {
        let mut store = state.storage.lock_recover();
        match previous {
            Some(old) => {
                store.insert(key, old);
            }
            None => {
                store.remove(&key);
            }
        }
        return fail("Couldn't save the storage entry; try again.");
    }
    ok(true)
}

async fn storage_delete(State(state): State<AppState>, Path(key): Path<String>) -> Envelope {
    let removed_value = state.storage.lock_some().and_then(|mut s| s.remove(&key));
    if let Some(value) = removed_value {
        if !state.persist_storage() {
            state.storage.lock_recover().insert(key, value);
            return fail("Couldn't delete the storage entry; try again.");
        }
        return ok(true);
    }
    ok(false)
}

/// ASF's nested per-bot GenericResponse shape used by the
/// TwoFactorAuthentication controller: Result maps each bot name to its
/// own { Success, Message, Result } envelope.
fn nested_envelope(
    state: &AppState,
    bot_names: &str,
    action: impl Fn(&dyn BotApi, &str) -> Result<serde_json::Value, String>,
) -> Envelope {
    match state.resolve_bots(bot_names) {
        Ok(names) => {
            let mut result = serde_json::Map::new();
            for name in names {
                let entry = match action(state.handler.as_ref(), &name) {
                    Ok(value) => serde_json::json!({
                        "Success": true, "Message": "OK", "Result": value
                    }),
                    Err(message) => serde_json::json!({
                        "Success": false, "Message": message, "Result": null
                    }),
                };
                result.insert(name, entry);
            }
            ok(serde_json::Value::Object(result))
        }
        Err(message) => fail(message),
    }
}

/// Like `nested_envelope`, but the success Message carries the number
/// of handled confirmations, as ASF's
/// `FormatBotHandledConfirmations(count)` does — the panel extracts that
/// count from the message text.
fn nested_envelope_counted(
    state: &AppState,
    bot_names: &str,
    action: impl Fn(&dyn BotApi, &str) -> Result<serde_json::Value, String>,
) -> Envelope {
    match state.resolve_bots(bot_names) {
        Ok(names) => {
            let mut result = serde_json::Map::new();
            for name in names {
                let entry = match action(state.handler.as_ref(), &name) {
                    Ok(value) => {
                        let handled = value.as_array().map(|a| a.len()).unwrap_or(0);
                        serde_json::json!({
                            "Success": true,
                            "Message": format!("Handled {handled} confirmations!"),
                            "Result": value
                        })
                    }
                    Err(message) => serde_json::json!({
                        "Success": false, "Message": message, "Result": null
                    }),
                };
                result.insert(name, entry);
            }
            ok(serde_json::Value::Object(result))
        }
        Err(message) => fail(message),
    }
}

/// `nested_envelope` on the blocking pool: the confirmation and
/// authenticator operations perform live Steam web requests, which
/// must not park Tokio runtime workers (see `bot_action_blocking`).
async fn nested_envelope_blocking(
    state: &AppState,
    bot_names: &str,
    counted: bool,
    action: impl Fn(&dyn BotApi, &str) -> Result<serde_json::Value, String> + Send + Sync + 'static,
) -> Envelope {
    let Ok(_permit) = state.expensive_semaphore.clone().try_acquire_owned() else {
        return fail("Too many operations in progress; retry shortly.".to_owned());
    };
    let state = state.clone();
    let bot_names = bot_names.to_owned();
    tokio::task::spawn_blocking(move || {
        if counted {
            nested_envelope_counted(&state, &bot_names, action)
        } else {
            nested_envelope(&state, &bot_names, action)
        }
    })
    .await
    .unwrap_or_else(|_| fail("IPC action task failed".to_owned()))
}

async fn two_factor_token_get(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
) -> Envelope {
    // Audit-5 async blocking: token generation reads the maFile
    // through the handler; keep it off the runtime workers like
    // the other TwoFactorAuthentication operations.
    nested_envelope_blocking(&state, &bot_names, false, |handler, name| {
        handler
            .two_factor_token(name)
            .map(serde_json::Value::String)
    })
    .await
}

async fn two_factor_confirmations_get(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
) -> Envelope {
    nested_envelope_blocking(&state, &bot_names, false, |handler, name| {
        handler
            .two_factor_confirmations(name)
            .map(serde_json::Value::Array)
    })
    .await
}

/// Body of ASF's Confirmations POST
/// (TwoFactorAuthenticationConfirmationsRequest).
#[derive(Debug, Deserialize)]
pub struct ConfirmationsRequest {
    // ASF's ASP.NET binding is case-insensitive and the panel posts
    // camelCase keys ({ accept: true }); serde must accept both.
    // `accept` is REQUIRED (no default): a body that omits it is
    // malformed, and defaulting it to false would turn a broken
    // request into "decline every pending confirmation".
    #[serde(rename = "Accept", alias = "accept")]
    pub accept: bool,
    #[serde(rename = "AcceptedCreatorIDs", alias = "acceptedCreatorIDs", default)]
    pub accepted_creator_ids: Option<Vec<serde_json::Value>>,
    #[serde(rename = "AcceptedType", alias = "acceptedType", default)]
    pub accepted_type: Option<i32>,
}

async fn two_factor_confirmations_post(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(request): Json<ConfirmationsRequest>,
) -> Envelope {
    // Fail closed on a malformed creator list: dropping unparseable
    // entries used to widen the request — an all-malformed list
    // became an empty filter, which the handler treated as "all
    // confirmations". Any entry that is not a creator ID rejects
    // the whole request and nothing is handled.
    let creator_ids: Option<Vec<u64>> = match request.accepted_creator_ids {
        None => None,
        Some(ids) => {
            let mut parsed = Vec::with_capacity(ids.len());
            for value in &ids {
                match value
                    .as_u64()
                    .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
                {
                    Some(id) => parsed.push(id),
                    None => {
                        return fail(
                            "Invalid AcceptedCreatorIDs: every entry must be a creator ID."
                                .to_owned(),
                        );
                    }
                }
            }
            Some(parsed)
        }
    };
    let accept = request.accept;
    let accepted_type = request.accepted_type;
    nested_envelope_blocking(&state, &bot_names, true, move |handler, name| {
        handler
            .two_factor_handle_confirmations(name, accept, creator_ids.clone(), accepted_type)
            .map(serde_json::Value::Array)
    })
    .await
}

async fn two_factor_post(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(authenticator): Json<serde_json::Value>,
) -> Envelope {
    let authenticator = authenticator.clone();
    nested_envelope_blocking(&state, &bot_names, false, move |handler, name| {
        handler
            .two_factor_import(name, authenticator.clone())
            .map(|done| serde_json::Value::Bool(done))
    })
    .await
}

async fn two_factor_delete(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
) -> Envelope {
    nested_envelope_blocking(&state, &bot_names, false, |handler, name| {
        handler
            .two_factor_remove(name)
            .map(serde_json::Value::String)
    })
    .await
}

/// POST /Api/ASF — ASF's global-config update (body: { GlobalConfig }).
async fn xrf_post(State(state): State<AppState>, Json(body): Json<serde_json::Value>) -> Envelope {
    let config = body
        .get("GlobalConfig")
        .or_else(|| body.get("globalConfig"))
        .cloned();
    // Audit-5 async blocking: the save writes the config file and
    // takes a std mutex a concurrent save may hold across its own
    // file write — both park a runtime worker if run inline.
    tokio::task::spawn_blocking(move || {
        // Hold across save + stored-password read + live swap:
        // concurrent saves serialize as whole units.
        let _update_guard = state.global_config_update_lock.lock_recover();
        match config {
            Some(config) => match state.handler.update_global_config(config) {
                Ok(done) => {
                    // The save authenticated under the old password;
                    // every request after it uses the saved one, no
                    // restart needed. A failed save changes nothing.
                    if done {
                        if let Some((password, format)) = state.handler.stored_ipc_password() {
                            state.set_ipc_password(password, format);
                        }
                    }
                    ok(done)
                }
                Err(message) => fail(message),
            },
            None => fail("\"GlobalConfig\" is empty!"),
        }
    })
    .await
    .unwrap_or_else(|_| fail("IPC global config task failed".to_owned()))
}

/// An ASF enum field given as a number or a friendly name.
fn enum_value(value: Option<&serde_json::Value>, names: &[&str]) -> Option<u8> {
    match value {
        // A number outside the enum's own range is invalid, not a
        // truncated alias of a valid method (256 must not become
        // PlainText).
        Some(serde_json::Value::Number(n)) => n
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|v| *v < names.len())
            .and_then(|v| u8::try_from(v).ok()),
        Some(serde_json::Value::String(s)) => names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s))
            .and_then(|i| u8::try_from(i).ok()),
        _ => None,
    }
}

/// POST /Api/ASF/Encrypt — ASF's ArchiCryptoHelper.Encrypt over IPC.
async fn xrf_encrypt(Json(body): Json<serde_json::Value>) -> Envelope {
    let method = enum_value(
        body.get("CryptoMethod"),
        &[
            "PlainText",
            "AES",
            "ProtectedDataForCurrentUser",
            "EnvironmentVariable",
            "File",
        ],
    );
    let text = body
        .get("StringToEncrypt")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    match method {
        // Audit-5 async blocking: AES/KDF work off the workers.
        Some(method) => {
            tokio::task::spawn_blocking(move || match xrf_config::crypto::encrypt(method, &text) {
                Some(out) => ok(out),
                None => fail("Encryption failed for the given method."),
            })
            .await
            .unwrap_or_else(|_| fail("IPC encrypt task failed".to_owned()))
        }
        None => fail("\"CryptoMethod\" is invalid!"),
    }
}

/// POST /Api/ASF/Hash — ASF's ArchiCryptoHelper.Hash over IPC.
async fn xrf_hash(Json(body): Json<serde_json::Value>) -> Envelope {
    let method = enum_value(
        body.get("HashingMethod"),
        &["PlainText", "SCrypt", "Pbkdf2"],
    );
    let text = body
        .get("StringToHash")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    match method {
        // Audit-5 async blocking: SCrypt/PBKDF2 are deliberately
        // expensive; a few parallel Hash calls parked every worker.
        Some(method) => {
            tokio::task::spawn_blocking(move || ok(xrf_config::crypto::hash(method, &text)))
                .await
                .unwrap_or_else(|_| fail("IPC hash task failed".to_owned()))
        }
        None => fail("\"HashingMethod\" is invalid!"),
    }
}

async fn xrf_exit(State(state): State<AppState>) -> Envelope {
    match state.handler.xrf_action("exit") {
        Ok(message) => ok(message),
        Err(message) => fail(message),
    }
}

async fn xrf_restart(State(state): State<AppState>) -> Envelope {
    match state.handler.xrf_action("restart") {
        Ok(message) => ok(message),
        Err(message) => fail(message),
    }
}

async fn xrf_update(State(state): State<AppState>) -> Envelope {
    match state.handler.xrf_action("update") {
        Ok(message) => ok(message),
        Err(message) => fail(message),
    }
}

/// One ID list from an AddLicense body field, range-checked: an
/// out-of-range or malformed entry invalidates the request instead
/// of being truncated or silently dropped.
fn ids_from_body(body: &serde_json::Value, key: &str) -> Result<Vec<u32>, String> {
    let mut ids = Vec::new();
    let Some(list) = body.get(key) else {
        return Ok(ids);
    };
    let Some(list) = list.as_array() else {
        return Err(format!("\"{key}\" is invalid!"));
    };
    for item in list {
        let id = match item {
            serde_json::Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
            serde_json::Value::String(s) => s.trim().parse::<u32>().ok(),
            _ => None,
        };
        match id {
            Some(id) if id != 0 => ids.push(id),
            _ => return Err(format!("\"{key}\" contains an invalid ID!")),
        }
    }
    Ok(ids)
}

async fn bot_add_license(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Envelope {
    // AppIDs and package (sub) IDs are different namespaces and are
    // never merged: package IDs used to be silently treated as
    // AppIDs, granting (or failing on) an unrelated app. XRFarm
    // claims free licenses by AppID only (the s/<subID> form is
    // deliberately not implemented), so a Packages list is an
    // explicit error and nothing is granted.
    let packages = match ids_from_body(&body, "Packages") {
        Ok(packages) => packages,
        Err(message) => return fail(message),
    };
    if !packages.is_empty() {
        return fail(
            "Package IDs are not supported by AddLicense; pass the AppID of the game instead.",
        );
    }
    let apps = match ids_from_body(&body, "Apps") {
        Ok(apps) => apps,
        Err(message) => return fail(message),
    };
    if apps.is_empty() {
        return fail("\"Apps\" is empty!");
    }
    let mut seen_apps = std::collections::HashSet::new();
    let apps: Vec<u32> = apps
        .into_iter()
        .filter(|id| seen_apps.insert(*id))
        .collect();
    if apps.len() > 1000 {
        return fail("Too many apps: at most 1000 per AddLicense.");
    }
    bot_action_blocking(&state, &bot_names, move |handler, name| {
        handler.add_license(name, apps.clone())
    })
    .await
}

async fn bot_redeem(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Envelope {
    // Strict validation (#11): KeysToRedeem must be an array of
    // non-empty strings, at most 100 after dedup; anything else is
    // an error with nothing redeemed.
    let Some(list) = body.get("KeysToRedeem").and_then(|v| v.as_array()) else {
        return fail("\"KeysToRedeem\" is invalid!");
    };
    let mut keys: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in list {
        let Some(key) = item.as_str().map(str::trim).filter(|k| !k.is_empty()) else {
            return fail("\"KeysToRedeem\" contains an invalid key!");
        };
        if seen.insert(key.to_owned()) {
            keys.push(key.to_owned());
        }
    }
    if keys.is_empty() {
        return fail("\"KeysToRedeem\" is empty!");
    }
    if keys.len() > 100 {
        return fail("Too many keys: at most 100 per Redeem.");
    }
    bot_action_blocking(&state, &bot_names, move |handler, name| {
        handler.redeem_keys(name, keys.clone())
    })
    .await
}

async fn bot_input(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Envelope {
    // the panel posts { type, value } in camelCase; ASF's binding accepts
    // any casing, so read both — PascalCase-only reads made every
    // panel-typed Guard code arrive as type 0 with an empty value.
    let input_type = match body.get("Type").or_else(|| body.get("type")) {
        None => 0,
        Some(v) => match v.as_i64().and_then(|n| i32::try_from(n).ok()) {
            Some(n) => n,
            None => return fail("\"Type\" is invalid!"),
        },
    };
    let value = body
        .get("Value")
        .or_else(|| body.get("value"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    bot_action_blocking(&state, &bot_names, move |handler, name| {
        handler.bot_input(name, input_type, value.clone())
    })
    .await
}

async fn bot_rename(
    State(state): State<AppState>,
    Path(bot_name): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Envelope {
    let new_name = body
        .get("NewName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    if new_name.is_empty() {
        return fail("\"NewName\" is empty!");
    }
    // ASF's rename applies to exactly one bot.
    let names = match state.resolve_bots(&bot_name) {
        Ok(names) if names.len() == 1 => names,
        _ => return fail(format!("Couldn't find any bot named {bot_name}!")),
    };
    // Rename quiesces the bot (waits out an in-flight start, stops
    // the session, moves files): blocking work that must not park
    // an async worker and stall every other panel request behind
    // it. A bot parked at a Steam Guard wait is refused up front by
    // the handler instead of being waited out (see rename_bot).
    let name = names[0].clone();
    let state2 = state.clone();
    tokio::task::spawn_blocking(move || match state2.handler.rename_bot(&name, &new_name) {
        Ok(done) => {
            let mut result = BTreeMap::new();
            result.insert(name, done);
            ok(result)
        }
        Err(message) => fail(message),
    })
    .await
    .unwrap_or_else(|_| fail("IPC rename task failed".to_owned()))
}

async fn bot_inventory_get(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
) -> Envelope {
    // The inventory is a live Steam Community fetch per bot; keep it
    // off the async workers (see bot_action_blocking).
    let state2 = state.clone();
    tokio::task::spawn_blocking(move || match state2.resolve_bots(&bot_names) {
        Ok(names) => {
            let mut result = BTreeMap::new();
            let mut errors: Vec<String> = Vec::new();
            for name in names {
                match state2.handler.bot_inventory(&name) {
                    Ok(items) => {
                        result.insert(name, items);
                    }
                    Err(message) => errors.push(format!("{name}: {message}")),
                }
            }
            if errors.is_empty() {
                ok(result)
            } else if result.is_empty() {
                fail(errors.join("; "))
            } else {
                partial_fail(
                    format!("Inventory failed for: {}", errors.join("; ")),
                    serde_json::to_value(result).unwrap_or(serde_json::Value::Null),
                )
            }
        }
        Err(message) => fail(message),
    })
    .await
    .unwrap_or_else(|_| fail("IPC action task failed".to_owned()))
}

async fn bot_games_search_get(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Envelope {
    let query = params.get("q").cloned().unwrap_or_default();
    let exclude: Vec<u32> = params
        .get("exclude")
        .map(|raw| {
            raw.split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect()
        })
        .unwrap_or_default();
    // The search can wait on PICS/store round trips; keep it off the
    // async workers (see bot_action_blocking).
    let state2 = state.clone();
    tokio::task::spawn_blocking(move || match state2.resolve_bots(&bot_names) {
        Ok(names) => {
            let mut result = BTreeMap::new();
            // The picker search is a single-bot tool (audit #6, m2):
            // the XRF aggregate and multi-bot targets would fan the
            // full per-bot search (PICS/store round trips) out over
            // every bot, so they get an empty result per bot without
            // the search machinery running at all. (Name resolution
            // above still applies, so unknown names fail as usual.)
            let single = names.len() == 1;
            for name in names {
                if !single {
                    result.insert(name, Vec::new());
                    continue;
                }
                match state2.handler.picker_game_search(&name, &query, &exclude) {
                    Ok(games) => {
                        let items: Vec<serde_json::Value> = games
                            .iter()
                            .map(|(id, game_name)| {
                                serde_json::json!({ "AppID": id, "Name": game_name })
                            })
                            .collect();
                        result.insert(name, items);
                    }
                    Err(message) => return fail(message),
                }
            }
            ok(result)
        }
        Err(message) => fail(message),
    })
    .await
    .unwrap_or_else(|_| fail("IPC game search task failed".to_owned()))
}

async fn bot_bgr_get(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    // Audit-5 async blocking: the queue lives in the bot database
    // file; reading it must not park a runtime worker.
    let state2 = state.clone();
    tokio::task::spawn_blocking(move || match state2.resolve_bots(&bot_names) {
        Ok(names) => {
            let mut result = BTreeMap::new();
            let mut errors: Vec<String> = Vec::new();
            for name in names {
                match state2.handler.games_to_redeem(&name) {
                    Ok(games) => {
                        result.insert(name, games);
                    }
                    Err(message) => errors.push(format!("{name}: {message}")),
                }
            }
            if errors.is_empty() {
                ok(result)
            } else if result.is_empty() {
                fail(errors.join("; "))
            } else {
                partial_fail(
                    format!("Failed for: {}", errors.join("; ")),
                    serde_json::to_value(result).unwrap_or(serde_json::Value::Null),
                )
            }
        }
        Err(message) => fail(message),
    })
    .await
    .unwrap_or_else(|_| fail("IPC action task failed".to_owned()))
}

async fn bot_bgr_post(
    State(state): State<AppState>,
    Path(bot_names): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Envelope {
    // Validate before replacing the queue: a malformed body used to
    // parse as an empty map and WIPE the queued keys. The shape is
    // ASF's { GamesToRedeemInBackground: { key: gameName, ... } };
    // anything else is an error and the stored queue is untouched.
    // An explicit empty object still clears the queue, as ASF does.
    let Some(map) = body
        .get("GamesToRedeemInBackground")
        .or_else(|| body.get("gamesToRedeemInBackground"))
        .and_then(|v| v.as_object())
    else {
        return fail(
            "Invalid GamesToRedeemInBackground request: expected an object of key to game name."
                .to_owned(),
        );
    };
    let mut games: Vec<(String, String)> = Vec::with_capacity(map.len());
    for (key, value) in map {
        match value.as_str() {
            Some(name) if !key.trim().is_empty() => {
                games.push((key.clone(), name.to_owned()));
            }
            _ => {
                return fail(
                    "Invalid GamesToRedeemInBackground request: every key must be a product key with a game name."
                        .to_owned(),
                );
            }
        }
    }
    bot_action_blocking(&state, &bot_names, move |handler, name| {
        handler.set_games_to_redeem(name, games.clone())
    })
    .await
}

async fn bot_bgr_delete(State(state): State<AppState>, Path(bot_names): Path<String>) -> Envelope {
    bot_action_blocking(&state, &bot_names, |handler, name| {
        handler.clear_games_to_redeem(name)
    })
    .await
}

async fn bot_inventory_ctx_get(
    State(state): State<AppState>,
    Path((bot_names, app_id, context_id)): Path<(String, u32, u64)>,
) -> Envelope {
    // Our inventory source is the community (753/6) endpoint.
    // Answering a different app/context with 753/6 data would
    // silently hand back the wrong inventory, so refuse honestly.
    if (app_id, context_id) != (753, 6) {
        return fail(format!(
            "Inventory for app {app_id} context {context_id} is not supported; only the community inventory (753/6) is available."
        ));
    }
    bot_inventory_get(State(state), Path(bot_names)).await
}

/// GET /Api/Type/{type} — ASF's type decomposition (enums and the two
/// config classes, from this implementation's own definitions).
async fn type_get(Path(type_name): Path<String>) -> Envelope {
    match type_response(&type_name) {
        Some(response) => ok(response),
        None => fail(format!("Couldn't find a type named {type_name}!")),
    }
}

/// GET /Api/Structure/{structure} — same decomposition for structures.
async fn structure_get(Path(name): Path<String>) -> Envelope {
    match type_response(&name) {
        Some(response) => ok(response),
        None => fail(format!("Couldn't find a structure named {name}!")),
    }
}

fn enum_type_response(pairs: &[(&str, i64)]) -> serde_json::Value {
    let body: serde_json::Map<String, serde_json::Value> = pairs
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                serde_json::Value::String(value.to_string()),
            )
        })
        .collect();
    let properties: serde_json::Map<String, serde_json::Value> = pairs
        .iter()
        .map(|(name, _)| {
            (
                name.to_string(),
                serde_json::json!({ "Type": "System.Int32", "IsEnum": true }),
            )
        })
        .collect();
    serde_json::json!({ "Body": body, "Properties": properties })
}

fn class_type_response(defaults: serde_json::Value) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    let mut properties = serde_json::Map::new();
    if let Some(obj) = defaults.as_object() {
        for (field, value) in obj {
            body.insert(field.clone(), serde_json::Value::String(value.to_string()));
            let dotnet_type = match value {
                serde_json::Value::Bool(_) => "System.Boolean",
                serde_json::Value::Number(n) => {
                    if n.is_f64() {
                        "System.Double"
                    } else if matches!(field.as_str(), "SteamOwnerID" | "SteamMasterClanID")
                        || n.as_u64().map(|v| v > u64::from(u32::MAX)).unwrap_or(false)
                    {
                        "System.UInt64"
                    } else if n.as_i64().map(|v| v < 0).unwrap_or(false) {
                        "System.Int64"
                    } else {
                        "System.UInt32"
                    }
                }
                serde_json::Value::String(_) => "System.String",
                serde_json::Value::Array(_) => "System.Collections.Generic.HashSet",
                serde_json::Value::Object(_) => "System.Collections.Generic.Dictionary",
                serde_json::Value::Null => "System.String",
            };
            properties.insert(
                field.clone(),
                serde_json::json!({ "Type": dotnet_type, "IsEnum": false }),
            );
        }
    }
    serde_json::json!({ "Body": body, "Properties": properties })
}

fn type_response(name: &str) -> Option<serde_json::Value> {
    let simple = name.rsplit('.').next().unwrap_or(name);
    Some(match simple {
        "ECryptoMethod" => enum_type_response(&[
            ("PlainText", 0),
            ("AES", 1),
            ("ProtectedDataForCurrentUser", 2),
            ("EnvironmentVariable", 3),
            ("File", 4),
        ]),
        "EHashingMethod" => enum_type_response(&[("PlainText", 0), ("SCrypt", 1), ("Pbkdf2", 2)]),
        "EFarmingOrder" => enum_type_response(&[
            ("Unordered", 0),
            ("AppIDsAscending", 1),
            ("AppIDsDescending", 2),
            ("CardDropsAscending", 3),
            ("CardDropsDescending", 4),
            ("HoursAscending", 5),
            ("HoursDescending", 6),
            ("NamesAscending", 7),
            ("NamesDescending", 8),
            ("Random", 9),
            ("BadgeLevelsAscending", 10),
            ("BadgeLevelsDescending", 11),
            ("RedeemDateTimesAscending", 12),
            ("RedeemDateTimesDescending", 13),
            ("MarketableAscending", 14),
            ("MarketableDescending", 15),
        ]),
        "EAssetType" => enum_type_response(&[
            ("Unknown", 0),
            ("BoosterPack", 1),
            ("Emoticon", 2),
            ("FoilTradingCard", 3),
            ("ProfileBackground", 4),
            ("TradingCard", 5),
            ("SteamGems", 6),
            ("SaleItem", 7),
            ("Consumable", 8),
            ("ProfileModifier", 9),
            ("Sticker", 10),
            ("ChatEffect", 11),
            ("MiniProfileBackground", 12),
            ("AvatarProfileFrame", 13),
            ("AnimatedAvatar", 14),
            ("KeyboardSkin", 15),
            ("StartupVideo", 16),
        ]),
        "BotConfig" => {
            class_type_response(serde_json::to_value(xrf_config::BotConfig::default()).ok()?)
        }
        "GlobalConfig" => {
            class_type_response(serde_json::to_value(xrf_config::GlobalConfig::default()).ok()?)
        }
        "Game" => class_type_response(serde_json::json!({
            "AppID": 0, "GameName": "", "CardsRemaining": 0,
            "HoursPlayed": 0.0, "BadgeLevel": 0
        })),
        _ => return None,
    })
}

/// GET /HealthCheck — ASF's health endpoint (unauthenticated, at root).
async fn health_check() -> Envelope {
    ok(serde_json::json!({ "Status": 2, "StatusText": "Healthy" }))
}

/// GET /Api/IPC/Bans — currently banned IPs.
async fn bans_list(State(state): State<AppState>) -> Envelope {
    ok(state.banned_ips())
}

async fn bans_delete_all(State(state): State<AppState>) -> Envelope {
    state.clear_bans();
    ok(true)
}

async fn bans_delete_one(State(state): State<AppState>, Path(ip): Path<String>) -> Envelope {
    ok(state.unban_ip(&ip))
}

/// GET /Api/WWW/GitHub/Release/{version} — ASF's release info for a
/// specific version, fetched from the ASF GitHub repository.
/// A release version path segment: ASF tags look like
/// "7.0.0.11" / "v7.0.0.11" / prerelease suffixes. Anything else
/// (audit-6: `..%2f..` walks into other api.github.com paths —
/// an SSRF-shaped fetch with the server's network position) is
/// refused before any URL is built, exactly like wiki pages.
fn valid_release_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && !version.contains("..")
        && version
            .chars()
            .next()
            .map(|c| c.is_ascii_alphanumeric())
            .unwrap_or(false)
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

async fn github_release_version_get(
    State(state): State<AppState>,
    Path(version): Path<String>,
) -> Envelope {
    if !valid_release_version(&version) {
        return fail("Invalid version!");
    }
    if version == state.version {
        return github_release_get(State(state)).await;
    }
    if version.eq_ignore_ascii_case("latest") {
        return github_release_get(State(state)).await;
    }
    // ASF tags carry no "v" prefix (e.g. "7.0.0.11"); accept both.
    let url =
        format!("https://api.github.com/repos/JustArchiNET/ArchiSteamFarm/releases/tags/{version}");
    let alt_url = if version.starts_with('v') {
        url.clone()
    } else {
        format!("https://api.github.com/repos/JustArchiNET/ArchiSteamFarm/releases/tags/v{version}")
    };
    let fetched =
        tokio::task::spawn_blocking(move || fetch_text(&url).or_else(|_| fetch_text(&alt_url)))
            .await;
    match fetched {
        Ok(Ok(text)) => {
            let value: serde_json::Value =
                serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
            ok(serde_json::json!({
                "ChangelogHTML": "",
                "ChangelogPlainText": value.get("body").and_then(|v| v.as_str()).unwrap_or(""),
                "ReleasedAt": value.get("published_at").and_then(|v| v.as_str()).unwrap_or(""),
                "Stable": !value.get("prerelease").and_then(|v| v.as_bool()).unwrap_or(false),
                "Version": version,
            }))
        }
        _ => fail(format!("Couldn't fetch release {version}.")),
    }
}

/// GET /Api/WWW/GitHub/Wiki/History/{page} — like the wiki page proxy,
/// against the page's _history view.
async fn github_wiki_history_get(Path(page): Path<String>) -> Envelope {
    if !valid_wiki_page(&page) {
        return fail("Invalid wiki page!");
    }
    let url = format!("https://github.com/JustArchiNET/ArchiSteamFarm/wiki/{page}/_history");
    let fetched = tokio::task::spawn_blocking(move || fetch_text(&url)).await;
    match fetched {
        Ok(Ok(html)) => {
            // The _history view has no markdown-body; ASF serves
            // the page's main content region instead. Fail closed
            // like the page proxy when neither fragment exists —
            // never serve the whole GitHub document.
            let fragment = extract_markdown_body(&html).or_else(|| extract_main_content(&html));
            match fragment {
                Some(fragment) => ok(sanitize_wiki_html(&fragment)),
                None => fail("Couldn't fetch the wiki history page."),
            }
        }
        _ => fail("Couldn't fetch the wiki history page."),
    }
}

/// Format a stored log line ("HH:MM:SS message", UTC) the way ASF's
/// NLog layout streams it: "yyyy-MM-dd HH:MM:SS|process|level|logger|text".
/// Lines that do not start with a time pass through unchanged (the panel's
/// parser tolerates them as plain text).
fn format_nlog_line(epoch_secs: u64, line: &str) -> String {
    let bytes = line.as_bytes();
    let looks_like_time = bytes.len() > 9
        && bytes[2] == b':'
        && bytes[5] == b':'
        && bytes[8] == b' '
        && bytes[..8].iter().all(|b| b.is_ascii_digit() || *b == b':');
    if !looks_like_time {
        return line.to_owned();
    }
    let (time, message) = line.split_at(8);
    let message = message.trim_start();
    // Stored lines carry an explicit level ("HH:MM:SS LEVEL text");
    // legacy lines without one stay Info with the text untouched.
    let (level, message) = match message.split_once(' ') {
        Some(("INFO", rest)) => ("Info", rest),
        Some(("WARN", rest)) => ("Warn", rest),
        Some(("ERROR", rest)) => ("Error", rest),
        Some(("DEBUG", rest)) => ("Debug", rest),
        _ => ("Info", message),
    };
    // UTC calendar date of the moment the line was logged
    // (civil-from-days, no chrono dependency).
    let days = (epoch_secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02} {time}|XRFarm|{level}|XRFarm|{message}")
}

/// RAII release of one pending-WS-auth slot (see the auth
/// middleware, which increments the counter before deferring an
/// unauthenticated log upgrade to first-message auth).
struct PendingWsGuard(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Drop for PendingWsGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Response-extension marker: the handler took ownership of the
/// pending slot via [`PendingWsGuard`], so the middleware must not
/// release it. Without the marker (the upgrade extractor rejected
/// the request before the handler ever ran — a malformed upgrade),
/// the middleware releases the slot itself; that path used to leak
/// the counter, and 32 malformed unauthenticated upgrades wedged
/// the log stream at 503 forever.
#[derive(Clone)]
struct PendingWsGuardOwns;

/// Close a log stream as unauthorized (4401), best effort with
/// the same send deadline as log frames.
async fn close_log_ws_unauthorized(socket: &mut axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message;
    let _ = tokio::time::timeout(
        WS_SEND_TIMEOUT,
        socket.send(Message::Close(Some(axum::extract::ws::CloseFrame {
            code: 4401,
            reason: "Unauthorized".into(),
        }))),
    )
    .await;
}

/// GET /Api/NLog (websocket) — ASF's live log stream: backlog first,
/// then every new line as it is logged.
async fn nlog_ws(
    State(state): State<AppState>,
    pending: Option<axum::Extension<PendingWsAuth>>,
    session_auth: Option<axum::Extension<WsSessionAuth>>,
    ws: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    // Audit-5 stream cap: pending auth was capped at 32, but
    // established streams were unbounded — each one polls the log
    // ring every second for its whole lifetime.
    use std::sync::atomic::Ordering;
    if state.active_ws_streams.fetch_add(1, Ordering::SeqCst) >= MAX_WS_STREAMS {
        state.active_ws_streams.fetch_sub(1, Ordering::SeqCst);
        let body = ApiResponse::<serde_json::Value>::fail("Too many log connections.");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
        )
            .into_response();
    }
    let stream_guard = PendingWsGuard(state.active_ws_streams.clone());
    // Create the guard HERE, before on_upgrade: if the upgrade
    // never completes, the closure (and the guard inside it) is
    // dropped and the slot released, instead of leaking.
    let guard = pending
        .as_ref()
        .map(|_| PendingWsGuard(state.pending_ws_auth.clone()));
    // Audit-5 message/frame caps: axum/tungstenite defaults allow
    // 64 MiB messages / 16 MiB frames, so 32 unauthenticated
    // pending connections could each buffer tens of MiB before
    // the first-message auth ever ran (and an authenticated
    // client could do the same with ping frames). Auth and ping
    // frames are tiny; cap both directions' buffering hard.
    // tungstenite panics in the upgrade task when
    // max_write_buffer_size <= write_buffer_size, and its default
    // write_buffer_size is 128 KiB: capping only the max at 64 KiB
    // (audit-5) made every log-WS upgrade panic after the 101 and
    // drop the socket with no close frame (panel cycled
    // Disconnected/Connecting forever). Lower both, keeping the
    // max strictly above the flush threshold.
    let ws = ws
        .max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .write_buffer_size(16 * 1024)
        .max_write_buffer_size(64 * 1024);
    let mut response = ws.on_upgrade(move |mut socket| async move {
        use axum::extract::ws::Message;
        let _stream_guard = stream_guard;
        let mut guard = guard;
        // Audit-7 revalidation identity: header/open-mode streams
        // carry the middleware's pair; first-message streams set
        // theirs below, at the moment they authenticate.
        let mut session_auth = session_auth.map(|axum::Extension(auth)| auth);
        // First-message password auth for deferred upgrades: 5 s to
        // authenticate, failures count toward the ban, close 4401.
        if let Some(axum::Extension(pending)) = pending {
            let first =
                tokio::time::timeout(std::time::Duration::from_secs(5), socket.recv()).await;
            // A frame the client actually sent is a presented auth
            // attempt even when it does not parse to a non-empty
            // password (empty/malformed JSON, binary): counting only
            // parseable wrong passwords left a Missing-shaped oracle
            // shape that never accrued toward the ban. No frame at
            // all (timeout/close) is still Missing, not a guess.
            let (candidate, presented_frame) = match first {
                Ok(Some(Ok(Message::Text(text)))) => (parse_ws_auth_message(&text), true),
                Ok(Some(Ok(Message::Binary(_)))) => (None, true),
                _ => (None, false),
            };
            // Epoch BEFORE the password snapshot: a rotation
            // racing this auth then disconnects the stream at
            // its first revalidation instead of letting an
            // old-password stream survive under the new epoch.
            let epoch = state.auth_epoch();
            let stored = state.ipc_password_snapshot();
            let outcome = match candidate {
                Some(candidate)
                    if !candidate.is_empty()
                        && stored
                            .password
                            .as_deref()
                            .filter(|p| !p.is_empty())
                            .is_some() =>
                {
                    verify_ipc_password(&state, &stored, &candidate, &pending.ip).await
                }
                _ if presented_frame
                    && stored
                        .password
                        .as_deref()
                        .filter(|p| !p.is_empty())
                        .is_some() =>
                {
                    AuthOutcome::Invalid
                }
                _ => AuthOutcome::Missing,
            };
            if outcome != AuthOutcome::Valid {
                // A shed attempt was never checked: close without
                // counting it toward the ban.
                if outcome == AuthOutcome::Invalid {
                    state.note_failed_auth(&pending.ip);
                }
                close_log_ws_unauthorized(&mut socket).await;
                return;
            }
            state.clear_failed_auth(&pending.ip);
            session_auth = Some(WsSessionAuth {
                ip: pending.ip,
                epoch,
            });
        }
        // Fallback only if the handler was reached without the
        // auth middleware (never in the served router): current
        // epoch, no ban identity.
        let session_auth = session_auth.unwrap_or_else(|| WsSessionAuth {
            ip: "unknown".into(),
            epoch: state.auth_epoch(),
        });
        // Authenticated (or never pending): the slot counts only
        // unauthenticated waits, not established log streams.
        drop(guard.take());
        let mut last_seq = state.handler.log_entries_page(1, 0).0;
        let mut ping_tick = tokio::time::interval(std::time::Duration::from_secs(30));
        ping_tick.tick().await;
        loop {
            // Audit-7: revalidate before every batch — password
            // rotation/removal or an IP ban accrued since connect
            // disconnects this stream (the panel reconnects with
            // the current password if it still has it).
            if !ws_stream_still_authorized(&state, &session_auth.ip, session_auth.epoch) {
                close_log_ws_unauthorized(&mut socket).await;
                return;
            }
            // Bounded batch per pass (audit-5 slow consumer): a
            // client that stops reading used to park this task in
            // send() forever holding the whole pending vec; now
            // every send has a deadline and a slow consumer is
            // disconnected instead of buffered.
            let pending_entries: Vec<_> = state
                .handler
                .log_entries_since(last_seq, MAX_WS_BATCH_ENTRIES);
            let batch_full = pending_entries.len() >= MAX_WS_BATCH_ENTRIES;
            for entry in &pending_entries {
                // A slow batch must not keep delivering after a
                // rotation/ban lands mid-batch.
                if !ws_stream_still_authorized(&state, &session_auth.ip, session_auth.epoch) {
                    close_log_ws_unauthorized(&mut socket).await;
                    return;
                }
                let frame = serde_json::json!({
                    "Result": format_nlog_line(entry.1, &entry.2)
                });
                match tokio::time::timeout(
                    WS_SEND_TIMEOUT,
                    socket.send(Message::Text(frame.to_string().into())),
                )
                .await
                {
                    Ok(Ok(())) => last_seq = entry.0,
                    _ => return,
                }
            }
            if batch_full {
                continue;
            }
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                _ = ping_tick.tick() => {
                    match tokio::time::timeout(
                        WS_SEND_TIMEOUT,
                        socket.send(Message::Ping(Vec::new().into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {}
                        _ => return,
                    }
                }
                incoming = socket.recv() => {
                    match incoming {
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                        Some(Ok(Message::Text(text))) => {
                            let trimmed = text.trim();
                            let is_ping = trimmed.eq_ignore_ascii_case("ping")
                                || serde_json::from_str::<serde_json::Value>(trimmed)
                                    .ok()
                                    .and_then(|v| {
                                        v.get("type")
                                            .and_then(|t| t.as_str())
                                            .map(|t| t.eq_ignore_ascii_case("ping"))
                                    })
                                    .unwrap_or(false);
                            if is_ping {
                                match tokio::time::timeout(
                                    WS_SEND_TIMEOUT,
                                    socket.send(Message::Text("pong".into())),
                                )
                                .await
                                {
                                    Ok(Ok(())) => {}
                                    _ => return,
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });
    response.extensions_mut().insert(PendingWsGuardOwns);
    response
}

/// Audit-5 log-WS bounds (see `nlog_ws`).
const MAX_WS_STREAMS: usize = 64;
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024;
const MAX_WS_BATCH_ENTRIES: usize = 200;
const WS_SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn swagger_get(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    connect_info: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
) -> Json<serde_json::Value> {
    let mut document = swagger_document();
    document["info"]["version"] = serde_json::Value::String(state.version.clone());
    // The served document is ASF's spec (the panel reads its paths/schemas),
    // but the product presenting it is XinuRustyFarm.
    document["info"]["title"] = serde_json::Value::String("XinuRustyFarm".into());
    // ASF generates the spec per request with the address the client
    // actually used; the panel takes its API base URL from `servers`, so a
    // baked-in 127.0.0.1 would send every browser to its own localhost.
    // Audit-5: X-Forwarded-* is only trusted from the loopback
    // reverse proxy (the same rule as client_ip / origin checks),
    // and only in validated form — the old code reflected any
    // caller's forwarded proto/host verbatim into `servers`, so a
    // direct caller could mint a spec pointing the panel at an
    // arbitrary origin (or break out of the URL entirely).
    let remote = connect_info.map(|c| c.0 .0);
    let from_proxy = remote.map(|a| a.ip().is_loopback()).unwrap_or(false);
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let proto = if from_proxy {
        header("x-forwarded-proto")
            .and_then(|v| {
                v.rsplit(',')
                    .next()
                    .map(str::trim)
                    .map(str::to_ascii_lowercase)
            })
            .filter(|v| v == "http" || v == "https")
            .unwrap_or_else(|| "http".into())
    } else {
        "http".into()
    };
    let forwarded_host = if from_proxy {
        header("x-forwarded-host")
            .and_then(|v| v.rsplit(',').next().map(str::trim).map(str::to_owned))
    } else {
        None
    };
    let host = forwarded_host
        .filter(|h| parse_authority(h).is_some())
        .or_else(|| header("host").filter(|h| parse_authority(h).is_some()))
        .unwrap_or_else(|| "127.0.0.1:1242".into());
    document["servers"] = serde_json::json!([{ "url": format!("{proto}://{host}") }]);
    Json(document)
}

/// Recursively remove `name` from every `properties` map in a JSON
/// document (used to hide removed config properties from the panel).
fn strip_schema_property(value: &mut serde_json::Value, name: &str) {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Object(properties)) = map.get_mut("properties") {
                properties.remove(name);
            }
            // The BotRequest schema also embeds a full default config
            // object; the hidden property must not survive there either.
            if let Some(serde_json::Value::Object(default)) = map.get_mut("default") {
                default.remove(name);
            }
            for child in map.values_mut() {
                strip_schema_property(child, name);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                strip_schema_property(item, name);
            }
        }
        _ => {}
    }
}

/// ASF's OpenAPI document (from ASF's own IPC, Apache-2.0), embedded so
/// the panel — which builds its entire API client from this spec — can drive
/// XinuRustyFarm exactly like ASF. Paths XinuRustyFarm has not implemented yet simply
/// answer 404 until they land.
pub fn swagger_document() -> serde_json::Value {
    // Template cache (minor): parse + strip hidden properties once.
    static TEMPLATE: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();
    TEMPLATE
        .get_or_init(|| {
            static RAW: &str = include_str!("../assets/swagger.json");
            let mut document: serde_json::Value =
                serde_json::from_str(RAW).unwrap_or_else(|_| serde_json::json!({}));
            strip_schema_property(&mut document, "RemoteCommunication");
            strip_schema_property(&mut document, "SteamMasterClanID");
            strip_schema_property(&mut document, "UserInterfaceMode");
            if let Some(paths) = document["paths"].as_object_mut() {
                paths.remove("/Api/Plugins");
                paths.remove("/Api/Plugins/Update");
                paths.retain(|key, _| {
                    !key.starts_with("/Api/Bot/{botNames}/RemoveLicense")
                        && !key.starts_with("/Api/Bot/{botNames}/RedeemPoints")
                });
            }
            document
        })
        .clone()
}

#[allow(dead_code)]
fn minimal_swagger_document() -> serde_json::Value {
    let envelope_response = serde_json::json!({
        "description": "XRF envelope: { Success, Message, Result }",
        "content": {
            "application/json": {
                "schema": {
                    "type": "object",
                    "properties": {
                        "Success": { "type": "boolean" },
                        "Message": { "type": "string" },
                        "Result": {}
                    },
                    "required": ["Success", "Message", "Result"]
                }
            }
        }
    });
    let bot_names_param = serde_json::json!({
        "name": "botNames",
        "in": "path",
        "required": true,
        "description": "Comma-separated bot names, or XRF for all bots",
        "schema": { "type": "string" }
    });
    serde_json::json!({
        "openapi": "3.0.1",
        "info": { "title": "XRF", "version": "1.0" },
        "paths": {
            "/Api/XRF": {
                "get": {
                    "summary": "Fetches common info related to XRF as a whole",
                    "responses": { "200": envelope_response }
                }
            },
            "/Api/Bot/{botNames}": {
                "get": {
                    "summary": "Fetches common info related to given bots",
                    "parameters": [bot_names_param],
                    "responses": { "200": envelope_response }
                },
                "post": {
                    "summary": "Starts given bots",
                    "parameters": [bot_names_param],
                    "responses": { "200": envelope_response }
                },
                "delete": {
                    "summary": "Stops given bots",
                    "parameters": [bot_names_param],
                    "responses": { "200": envelope_response }
                }
            },
            "/Api/Command": {
                "post": {
                    "summary": "Executes a command",
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": { "Command": { "type": "string" } },
                                    "required": ["Command"]
                                }
                            }
                        }
                    },
                    "responses": { "200": envelope_response }
                }
            }
        }
    })
}

/// The address the IPC server binds for the given password state:
/// all interfaces only when an IPC password protects the panel,
/// loopback otherwise. A fresh install (no XRF.json, no password)
/// therefore never exposes an unauthenticated panel to the network;
/// the owner reaches it locally or through an SSH tunnel, sets a
/// password, and restarts to expose it deliberately.
pub fn ipc_bind_addr(has_password: bool) -> &'static str {
    if has_password {
        "0.0.0.0:1242"
    } else {
        "127.0.0.1:1242"
    }
}

/// Resolve the IPC bind address with an operator override
/// (`XRF_IPC_BIND_ADDR`, audit-7 firewall redundancy): the
/// default binds all interfaces once a password is set, relying
/// on the host firewall to keep 1242 off the public internet
/// when a reverse proxy fronts the panel. An operator whose
/// panel is proxy-only can pin the bind to loopback
/// (`127.0.0.1:1242`) and stop depending on that firewall rule.
/// The override can never widen exposure past the password
/// rule: a non-loopback override without an IPC password is
/// refused, and a malformed override is an error rather than a
/// silent fallback to the default.
pub fn resolve_ipc_bind_addr(
    has_password: bool,
    override_addr: Option<&str>,
) -> Result<String, String> {
    let Some(override_addr) = override_addr.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(ipc_bind_addr(has_password).to_owned());
    };
    let addr: std::net::SocketAddr = override_addr.parse().map_err(|_| {
        format!(
            "invalid XRF_IPC_BIND_ADDR {override_addr:?}: expected an IP:port address like 127.0.0.1:1242"
        )
    })?;
    if !has_password && !addr.ip().is_loopback() {
        return Err(format!(
            "refusing XRF_IPC_BIND_ADDR {addr}: no IPC password is set, so the panel must stay on loopback"
        ));
    }
    Ok(addr.to_string())
}

/// Parse a `Host`-style authority (`host`, `host:port`, `[::1]:port`)
/// into (lowercased host without brackets/trailing dot, port).
/// Anything with userinfo, a path, whitespace or a bad port is
/// rejected (`None`) — header values are attacker-controlled in the
/// rebinding/CSRF scenarios this guards.
fn parse_authority(value: &str) -> Option<(String, Option<u16>)> {
    let value = value.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '@' | '/' | '?' | '#'))
    {
        return None;
    }
    let (host, port) = if let Some(rest) = value.strip_prefix('[') {
        let (host, rest) = rest.split_once(']')?;
        let port = match rest {
            "" => None,
            _ => Some(rest.strip_prefix(':')?.parse::<u16>().ok()?),
        };
        (host, port)
    } else if let Some((host, port)) = value.rsplit_once(':') {
        // A bare IPv6 literal without brackets is not a valid Host.
        if host.contains(':') {
            return None;
        }
        (host, Some(port.parse::<u16>().ok()?))
    } else {
        (value, None)
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    Some((host, port))
}

/// Whether a parsed host names this machine: `localhost` (and its
/// subdomains, which browsers resolve to loopback), any 127.0.0.0/8
/// address, or `::1`.
fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Parse an `Origin` header value into its authority. Only
/// `http://`/`https://` origins with no path (the serialized form
/// browsers send) parse; `null`, file origins and anything malformed
/// are `None` and fail the checks below.
fn parse_origin_scheme(value: &str) -> Option<(&'static str, String, Option<u16>)> {
    let (scheme, rest) = if let Some(rest) = value.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = value.strip_prefix("http://") {
        ("http", rest)
    } else {
        return None;
    };
    if rest.contains('/') {
        return None;
    }
    let (host, port) = parse_authority(rest)?;
    Some((scheme, host, port))
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Whether an unauthenticated (open-mode) request may proceed: a
/// direct loopback peer, no proxy-relay headers, a loopback `Host`,
/// and — when the browser sent one — a loopback `Origin`.
///
/// Loopback peer + loopback bind alone is NOT enough: DNS rebinding
/// makes the victim's browser connect to 127.0.0.1 while believing
/// it talks to the attacker's domain (the `Host`/`Origin` still
/// name that domain), and plain CSRF from any visited page reaches
/// localhost with the attacker's `Origin`. The legitimate open-mode
/// flows — local browser, SSH tunnel to `localhost:1242` — always
/// present a loopback Host and a loopback (or absent, for curl/API
/// tools) Origin. A missing peer address or `Host` fails closed.
fn open_mode_allowed(headers: &HeaderMap, remote: Option<std::net::SocketAddr>) -> bool {
    if !remote.map(|a| a.ip().is_loopback()).unwrap_or(false) {
        return false;
    }
    // Relayed through a reverse proxy: the real origin is not this
    // machine even though the peer is.
    if headers.contains_key("x-forwarded-for") || headers.contains_key("x-forwarded-host") {
        return false;
    }
    let Some((host, host_port)) = header_str(headers, "host").and_then(parse_authority) else {
        return false;
    };
    if !is_loopback_host(&host) {
        return false;
    }
    match header_str(headers, "origin") {
        None => !headers.contains_key("origin"),
        // The Origin must be this very origin: plain http (this
        // server speaks nothing else directly) on the same
        // effective port as Host. A page served from another
        // loopback port is a different origin and must not CSRF
        // the open-mode panel.
        Some(origin) => parse_origin_scheme(origin)
            .map(|(scheme, origin_host, origin_port)| {
                scheme == "http"
                    && is_loopback_host(&origin_host)
                    && origin_port.unwrap_or(80) == host_port.unwrap_or(80)
            })
            .unwrap_or(false),
    }
}

/// Password-mode CSRF defense-in-depth: when an `Origin` header is
/// present it must name the same host the request was addressed to
/// (the effective Host: `X-Forwarded-Host`'s last entry when the
/// direct peer is the trusted loopback reverse proxy, else `Host`).
/// The same-origin panel satisfies this behind the public reverse
/// proxy (`Origin: https://panel.example` vs `Host: panel.example`)
/// and through an SSH tunnel alike; a cross-site page cannot forge
/// either header. Ports are compared only when both sides state one
/// explicitly (TLS termination makes the public 443 implicit while
/// the internal Host may carry the backend port). No `Origin`
/// (curl, API tools) passes — the password check still applies.
fn origin_matches_host(headers: &HeaderMap, remote: Option<std::net::SocketAddr>) -> bool {
    let Some(origin) = header_str(headers, "origin") else {
        return !headers.contains_key("origin");
    };
    let Some((origin_scheme, origin_host, origin_port)) = parse_origin_scheme(origin) else {
        return false;
    };
    let from_proxy = remote.map(|a| a.ip().is_loopback()).unwrap_or(false);
    // Scheme must match how the request actually arrived: this
    // server speaks plain HTTP, so a direct https Origin cannot
    // be the same-origin panel; behind the trusted proxy the
    // forwarded proto decides. An http Origin on the https panel
    // (or vice versa) is a different origin, not a match.
    let expected_scheme = if from_proxy {
        header_str(headers, "x-forwarded-proto")
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|v| v.eq_ignore_ascii_case("http") || v.eq_ignore_ascii_case("https"))
            .map(|v| {
                if v.eq_ignore_ascii_case("https") {
                    "https"
                } else {
                    "http"
                }
            })
    } else {
        Some("http")
    };
    if expected_scheme.is_some_and(|scheme| scheme != origin_scheme) {
        return false;
    }
    let effective = if from_proxy {
        header_str(headers, "x-forwarded-host")
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| header_str(headers, "host"))
    } else {
        header_str(headers, "host")
    };
    let Some((host, host_port)) = effective.and_then(parse_authority) else {
        return false;
    };
    origin_host == host
        && match (origin_port, host_port) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
}

/// ASF's `ApiAuthenticationMiddleware`, reduced to the password check:
/// when an IPC password is configured, `/Api/*` requires the
/// `Authentication` header to match it, otherwise 401 + envelope.
/// With no password configured the API answers loopback callers only
/// (see [`open_mode_allowed`]): the bind address already enforces
/// that at startup, and this guard covers the password being removed
/// at runtime while the server still listens on all interfaces.
/// Auth epoch captured when the middleware verified the
/// request: session creation must bind to the epoch the
/// password was verified under, not whatever epoch is current
/// when the handler runs (a rotation in between would otherwise
/// mint a new-epoch session from an old-password login).
#[derive(Clone, Copy)]
struct VerifiedEpoch(u64);

#[derive(Clone)]
struct PendingWsAuth {
    ip: String,
}

/// Who a log websocket authenticated as, captured by the auth
/// middleware at verification time (audit-7): the client IP (for
/// ban revalidation) and the password epoch (for rotation
/// revalidation). First-message-auth streams build the same pair
/// in the handler instead.
#[derive(Clone)]
struct WsSessionAuth {
    ip: String,
    epoch: u64,
}

/// Whether an established log stream may keep reading: the
/// password has not rotated since it authenticated, and its IP
/// has not been banned since (a ban accrued through other
/// requests must evict the stream too, not just new logins).
fn ws_stream_still_authorized(state: &AppState, ip: &str, epoch: u64) -> bool {
    state.auth_epoch() == epoch && !state.is_banned(ip)
}

/// Outcome of one IPC password verification. `Shed` is load
/// shedding, not a wrong password: the attempt was never checked,
/// so it must not count toward the failed-auth ban (a correct
/// password shed during an attacker's flood would otherwise ban
/// the owner), and the caller answers 429 so clients retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthOutcome {
    Valid,
    Invalid,
    Shed,
    /// No password was presented at all (missing/empty header or
    /// WS frame). Audit-8: this is not a guess and must not count
    /// toward the ban — five bare probes used to ban the owner,
    /// who then stayed banned even with the correct password.
    Missing,
}

/// Verify a presented IPC password (#9): plain format constant-time;
/// hashed formats memoized by keyed digest for 15 min (cap 64,
/// failures never memoized), verification on the blocking pool.
/// The expensive KDF runs under a small semaphore (audit-4): a
/// parallel guessing flood used to run one PBKDF2/SCrypt per
/// connection — CPU amplification — with every guess verified
/// before the 5-failure ban could accumulate. Now at most two
/// KDFs run at once, queued attempts re-check the ban before
/// spending CPU (so a banned IP's queued guesses never verify),
/// and attempts that cannot get a permit promptly are shed.
async fn verify_ipc_password(
    state: &AppState,
    stored: &IpcPassword,
    candidate: &str,
    ip: &str,
) -> AuthOutcome {
    let Some(password) = stored.password.as_deref().filter(|p| !p.is_empty()) else {
        return AuthOutcome::Invalid;
    };
    // ASF: a banned IP stays banned even with the right password —
    // enforced here too, not only in the middleware, so a WS
    // first-message attempt deferred before the ban accrued (or a
    // memo hit) cannot slip past it.
    if state.is_banned(ip) {
        return AuthOutcome::Invalid;
    }
    if stored.format == 0 {
        return if xrf_config::crypto::constant_time_eq(candidate.as_bytes(), password.as_bytes()) {
            AuthOutcome::Valid
        } else {
            AuthOutcome::Invalid
        };
    }
    let domain = format!("ipc-auth:{}:{}", stored.format, password);
    // No RNG key = no memo: every verification runs the KDF.
    let digest = state
        .auth_memo_key
        .as_ref()
        .map(|key| xrf_config::crypto::keyed_digest(&**key, &domain, candidate));
    if let Some(digest) = &digest {
        let mut memo = state.auth_memo.lock_recover();
        let now = std::time::Instant::now();
        memo.retain(|_, expiry| *expiry > now);
        if memo.contains_key(digest) {
            return AuthOutcome::Valid;
        }
    }
    // Bound the KDF concurrency BEFORE spending CPU. The queue wait
    // is short: the panel's legitimate first login queues behind at
    // most a couple of verifications, while a flood's tail is shed
    // instead of piling up unbounded blocking-pool work.
    let _permit = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        state.auth_verify_semaphore.acquire(),
    )
    .await
    {
        Ok(Ok(permit)) => permit,
        _ => return AuthOutcome::Shed,
    };
    // Ban accounting under parallelism: failures recorded while
    // this attempt queued may have banned the IP already. A banned
    // IP gets no KDF work at all, however many guesses it queued.
    if state.is_banned(ip) {
        return AuthOutcome::Invalid;
    }
    // A twin attempt may have verified (and memoized) this exact
    // candidate while we queued.
    if let Some(digest) = &digest {
        let memo = state.auth_memo.lock_recover();
        if memo
            .get(digest)
            .is_some_and(|expiry| *expiry > std::time::Instant::now())
        {
            return AuthOutcome::Valid;
        }
    }
    let format = stored.format;
    let candidate = candidate.to_owned();
    let stored_password = password.to_owned();
    let valid = tokio::task::spawn_blocking(move || {
        xrf_config::crypto::verify_hash(format, &candidate, &stored_password)
    })
    .await
    .unwrap_or(false);
    if valid {
        if let Some(digest) = digest {
            let mut memo = state.auth_memo.lock_recover();
            let now = std::time::Instant::now();
            memo.retain(|_, expiry| *expiry > now);
            while memo.len() >= 64 {
                if let Some(oldest) = memo.iter().min_by_key(|(_, e)| **e).map(|(k, _)| *k) {
                    memo.remove(&oldest);
                } else {
                    break;
                }
            }
            memo.insert(digest, now + std::time::Duration::from_secs(15 * 60));
        }
        AuthOutcome::Valid
    } else {
        AuthOutcome::Invalid
    }
}

/// Parse a first-message WS auth frame: raw password text, or JSON
/// with a password/Authentication/auth field (panel 570a047).
fn parse_ws_auth_message(text: &str) -> Option<String> {
    // Defense in depth behind the WS message cap: a password
    // frame is small; anything huge is not an auth attempt.
    if text.len() > MAX_WS_MESSAGE_BYTES {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(obj) = value.as_object() {
            for field in [
                "password",
                "Password",
                "Authentication",
                "authentication",
                "auth",
                "Auth",
            ] {
                if let Some(candidate) = obj.get(field).and_then(|v| v.as_str()) {
                    return Some(candidate.to_owned());
                }
            }
            return None;
        }
        if let Some(candidate) = value.as_str() {
            return Some(candidate.to_owned());
        }
        return None;
    }
    Some(trimmed.to_owned())
}

/// An absolute-form request URI carries its own authority, which
/// must not smuggle a foreign host past the Host checks: loopback
/// in open mode, equal to the `Host` header in password mode.
fn uri_authority_ok(uri: &axum::http::Uri, headers: &HeaderMap, has_password: bool) -> bool {
    match uri.authority() {
        None => true,
        Some(authority) => parse_authority(authority.as_str())
            .map(|(host, _)| {
                if !has_password {
                    is_loopback_host(&host)
                } else {
                    header_str(headers, "host")
                        .and_then(parse_authority)
                        .map(|(host_header, _)| host_header == host)
                        .unwrap_or(false)
                }
            })
            .unwrap_or(false),
    }
}

/// Persistent panel session cookie ("stay logged in until
/// logout"). The token is 32 OS-random bytes, hex encoded; only
/// its keyed digest is stored server-side, bound to the auth
/// epoch so a password change revokes every session at once.
const SESSION_COOKIE: &str = "xrf_session";
const MAX_SESSIONS: usize = 64;

fn session_digest(token: &str) -> [u8; 32] {
    xrf_config::crypto::keyed_digest(b"xrf-session-v1", "panel-session", token)
}

fn session_cookie_value(headers: &HeaderMap) -> Option<String> {
    let cookie = header_str(headers, "cookie")?;
    for part in cookie.split(';') {
        let part = part.trim();
        if let Some(value) = part.strip_prefix(&format!("{SESSION_COOKIE}=")) {
            let value = value.trim();
            if !value.is_empty() && value.len() <= 128 {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn session_valid(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(token) = session_cookie_value(headers) else {
        return false;
    };
    let digest = session_digest(&token);
    let sessions = state.sessions.lock_recover();
    sessions
        .get(&digest)
        .is_some_and(|(epoch, _)| *epoch == state.auth_epoch())
}

fn session_cookie_header(
    value: &str,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> String {
    // Secure only when the request actually arrived over HTTPS
    // (trusted loopback proxy reporting the public scheme); a
    // Secure cookie on a plain-HTTP LAN/tunnel address would be
    // dropped by the browser and login would never persist.
    let from_proxy = remote.map(|a| a.ip().is_loopback()).unwrap_or(false);
    let https = from_proxy
        && header_str(headers, "x-forwarded-proto")
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .is_some_and(|v| v.eq_ignore_ascii_case("https"));
    let secure = if https { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE}={value}; Path=/; Max-Age=315360000; HttpOnly; SameSite=Strict{secure}"
    )
}

/// POST /api/session: mint a persistent session. The auth
/// middleware has already verified the presented password (or an
/// existing session), so reaching here means authenticated.
async fn session_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    let remote = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    let stored = state.ipc_password_snapshot();
    if stored
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .is_none()
    {
        // Open mode: nothing to persist, loopback already gates.
        return ok(serde_json::json!({ "persistent": false })).into_response();
    }
    let Some(bytes) = xrf_config::crypto::os_random_bytes(32) else {
        return fail("Could not create a session; try again.").into_response();
    };
    if bytes.len() != 32 || bytes.iter().all(|b| *b == 0) {
        return fail("Could not create a session; try again.").into_response();
    }
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    {
        let mut sessions = state.sessions.lock_recover();
        while sessions.len() >= MAX_SESSIONS {
            let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, (_, seq))| *seq)
                .map(|(k, _)| *k)
            else {
                break;
            };
            sessions.remove(&oldest);
        }
        let seq = state
            .session_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let epoch = request
            .extensions()
            .get::<VerifiedEpoch>()
            .map(|e| e.0)
            .unwrap_or_else(|| state.auth_epoch());
        sessions.insert(session_digest(&token), (epoch, seq));
    }
    let cookie = session_cookie_header(&token, &headers, remote);
    let mut response = ok(serde_json::json!({ "persistent": true })).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert("set-cookie", value);
    }
    response
}

/// DELETE /api/session: logout. Revokes the presented session
/// server-side and clears the cookie, so a refresh afterwards
/// lands on the login page.
async fn session_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
) -> Response {
    let remote = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    if let Some(token) = session_cookie_value(&headers) {
        state
            .sessions
            .lock_recover()
            .remove(&session_digest(&token));
    }
    let mut cookie = session_cookie_header("", &headers, remote);
    cookie = cookie.replace("Max-Age=315360000", "Max-Age=0");
    let mut response = ok(serde_json::json!({ "persistent": false })).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(&cookie) {
        response.headers_mut().insert("set-cookie", value);
    }
    response
}

async fn require_authentication(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut request: axum::extract::Request,
    next: Next,
) -> Response {
    // Epoch BEFORE the password snapshot (audit-7): a log stream
    // authenticated here captures this epoch, so a rotation
    // racing the verification disconnects it at first
    // revalidation instead of adopting it under the new epoch.
    let epoch_at_start = state.auth_epoch();
    let stored = state.ipc_password_snapshot();
    let remote = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    let has_password = stored
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .is_some();
    let uri_authority_ok = uri_authority_ok(request.uri(), &headers, has_password);
    let is_log_ws = request.uri().path().eq_ignore_ascii_case("/api/nlog")
        && headers
            .get("upgrade")
            .and_then(|v| v.to_str().ok())
            .map(|v| v.eq_ignore_ascii_case("websocket"))
            .unwrap_or(false);
    if stored
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .is_none()
        && (!open_mode_allowed(&headers, remote) || !uri_authority_ok)
    {
        let body = ApiResponse::<serde_json::Value>::fail(
            "Unauthorized: no IPC password is set, so the panel only answers local (loopback) requests. Set an IPC password to allow remote access.",
        );
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
        )
            .into_response();
    }
    if stored
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .is_some()
    {
        if !origin_matches_host(&headers, remote) || !uri_authority_ok {
            let body =
                ApiResponse::<serde_json::Value>::fail("Forbidden: cross-origin request rejected.");
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
            )
                .into_response();
        }
        let ip = AppState::client_ip(&headers, remote);
        // ASF: a banned IP stays banned even with the right password.
        if state.is_banned(&ip) {
            let body = ApiResponse::<serde_json::Value>::fail("Unauthorized");
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
            )
                .into_response();
        }
        let provided = headers
            .get("Authentication")
            .and_then(|v| v.to_str().ok())
            .filter(|candidate| !candidate.is_empty());
        // A valid persistent session cookie authenticates on its
        // own (refresh / browser restart). Checked first so a
        // stale in-memory password header can neither shadow it
        // nor accrue failed-auth bans against the owner.
        let outcome = if session_valid(&state, &headers) {
            AuthOutcome::Valid
        } else {
            match provided {
                Some(candidate) => verify_ipc_password(&state, &stored, candidate, &ip).await,
                None => AuthOutcome::Missing,
            }
        };
        if outcome != AuthOutcome::Valid {
            // Log WS: defer unauthenticated upgrades to first-message
            // auth (origin + ban already checked above; query-password
            // removed). Pending cap 32.
            // A presented-and-wrong Authentication header is a guess
            // and counts NOW: deferring it uncounted let an attacker
            // test passwords in the header forever (101 = wrong,
            // stream = right) and disconnect before the first
            // message, never accruing toward the ban. Missing (the
            // panel's first-message flow) and Shed still defer
            // uncounted; a correct first message clears the count.
            if is_log_ws && outcome == AuthOutcome::Invalid {
                state.note_failed_auth(&ip);
                if state.is_banned(&ip) {
                    let body = ApiResponse::<serde_json::Value>::fail("Unauthorized");
                    return (
                        StatusCode::UNAUTHORIZED,
                        Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
                    )
                        .into_response();
                }
            }
            if is_log_ws {
                use std::sync::atomic::Ordering;
                if state.pending_ws_auth.fetch_add(1, Ordering::SeqCst) >= 32 {
                    state.pending_ws_auth.fetch_sub(1, Ordering::SeqCst);
                    let body =
                        ApiResponse::<serde_json::Value>::fail("Too many pending log connections.");
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
                    )
                        .into_response();
                }
                request.extensions_mut().insert(PendingWsAuth { ip });
                let response = next.run(request).await;
                // Malformed upgrade (missing/invalid Sec-WebSocket-*
                // headers): the extractor rejected it before the
                // handler could take the guard, so release the slot
                // here. The handler marks its response when its
                // guard owns the release (audit-4 leak: 32 malformed
                // upgrades used to wedge the counter at the cap).
                if response.status() != StatusCode::SWITCHING_PROTOCOLS
                    && response.extensions().get::<PendingWsGuardOwns>().is_none()
                {
                    state
                        .pending_ws_auth
                        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                }
                return response;
            }
            if outcome == AuthOutcome::Shed {
                // Never checked, so not a failure: no ban accounting,
                // and a retryable status instead of a misleading 401.
                let body = ApiResponse::<serde_json::Value>::fail(
                    "Too many authentication attempts in progress; retry shortly.",
                );
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
                )
                    .into_response();
            }
            // Only a presented-and-wrong password counts toward
            // the ban (audit-8); Missing/Shed never do.
            if outcome == AuthOutcome::Invalid {
                state.note_failed_auth(&ip);
            }
            let body = ApiResponse::<serde_json::Value>::fail("Unauthorized");
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
            )
                .into_response();
        }
        state.clear_failed_auth(&ip);
    }
    request
        .extensions_mut()
        .insert(VerifiedEpoch(epoch_at_start));
    // Boot readiness gate: mutations wait for load_bots to finish
    // registering handles. Reads, auth probes and session
    // create/delete (login/logout) stay available.
    if !state.ready.load(std::sync::atomic::Ordering::SeqCst)
        && matches!(
            *request.method(),
            axum::http::Method::POST
                | axum::http::Method::PUT
                | axum::http::Method::PATCH
                | axum::http::Method::DELETE
        )
        && !request.uri().path().eq_ignore_ascii_case("/api/session")
    {
        let body = ApiResponse::<serde_json::Value>::fail(
            "Service unavailable: XRFarm is still starting; retry shortly.",
        );
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(axum::http::header::RETRY_AFTER, "1")],
            Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
        )
            .into_response();
    }
    if is_log_ws {
        // Header-authenticated (or open-mode) log stream: hand
        // the handler the identity it must revalidate against
        // password rotation and IP bans for its whole lifetime.
        request.extensions_mut().insert(WsSessionAuth {
            ip: AppState::client_ip(&headers, remote),
            epoch: epoch_at_start,
        });
    }
    next.run(request).await
}

/// Guard for the swagger document (audit-7). The document stays
/// reachable without the IPC password in password mode — the
/// panel fetches it with a bare request (no Authentication
/// header) to build its API client, so requiring auth would
/// break panel bootstrap — but it no longer bypasses the other
/// boundaries: in open mode it answers loopback callers only
/// (exactly like /Api/*; before, removing the password at
/// runtime while bound to all interfaces left the full schema
/// world-readable, and DNS-rebinding/relay shapes reached it
/// too), and a banned IP gets nothing. /HealthCheck stays fully
/// public by decision: it reveals only "Healthy", and external
/// health monitors must not need credentials.
async fn guard_swagger(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    let stored = state.ipc_password_snapshot();
    let remote = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    let has_password = stored
        .password
        .as_deref()
        .filter(|p| !p.is_empty())
        .is_some();
    let allowed = if has_password {
        !state.is_banned(&AppState::client_ip(&headers, remote))
    } else {
        open_mode_allowed(&headers, remote) && uri_authority_ok(request.uri(), &headers, false)
    };
    if !allowed {
        let body = ApiResponse::<serde_json::Value>::fail("Unauthorized");
        return (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::to_value(body).unwrap_or(serde_json::Value::Null)),
        )
            .into_response();
    }
    next.run(request).await
}

/// Build the IPC router for `state`.
pub fn router(state: AppState) -> Router {
    // ASF's Kestrel routing is case-insensitive, and the panel calls the API
    // in lowercase (`/api/asf`, `/api/bot/{name}/pause`, ...). Axum is
    // case-sensitive, so every route is registered in both casings.
    let api = Router::new()
        .route("/Api/XRF", get(xrf_get).post(xrf_post))
        .route("/api/xrf", get(xrf_get).post(xrf_post))
        .route("/Api/Session", post(session_create).delete(session_delete))
        .route("/api/session", post(session_create).delete(session_delete))
        .route("/Api/XRF/Encrypt", post(xrf_encrypt))
        .route("/api/xrf/encrypt", post(xrf_encrypt))
        .route("/Api/XRF/Hash", post(xrf_hash))
        .route("/api/xrf/hash", post(xrf_hash))
        .route("/Api/XRF/Exit", post(xrf_exit))
        .route("/api/xrf/exit", post(xrf_exit))
        .route("/Api/XRF/Restart", post(xrf_restart))
        .route("/api/xrf/restart", post(xrf_restart))
        .route("/Api/XRF/Update", post(xrf_update))
        .route("/api/xrf/update", post(xrf_update))
        .route("/Api/Type/{type_name}", get(type_get))
        .route("/api/type/{type_name}", get(type_get))
        .route("/Api/Structure/{structure_name}", get(structure_get))
        .route("/api/structure/{structure_name}", get(structure_get))
        .route(
            "/Api/Bot/{botNames}",
            get(bot_get).post(bot_post).delete(bot_delete),
        )
        .route(
            "/api/bot/{botNames}",
            get(bot_get).post(bot_post).delete(bot_delete),
        )
        .route("/Api/Command", post(command_post))
        .route("/api/command", post(command_post))
        .route("/Api/Bot/{botNames}/Start", post(bot_start))
        .route("/Api/Bot/{botNames}/Stop", post(bot_stop))
        .route("/Api/Bot/{botNames}/Pause", post(bot_pause))
        .route("/Api/Bot/{botNames}/Resume", post(bot_resume))
        .route("/api/bot/{botNames}/start", post(bot_start))
        .route("/api/bot/{botNames}/stop", post(bot_stop))
        .route("/api/bot/{botNames}/pause", post(bot_pause))
        .route("/api/bot/{botNames}/resume", post(bot_resume))
        .route("/api/www/github/release", get(github_release_get))
        .route("/Api/WWW/GitHub/Release", get(github_release_get))
        .route("/api/www/github/release/", get(github_release_get))
        .route("/Api/WWW/GitHub/Release/", get(github_release_get))
        .route(
            "/Api/WWW/GitHub/Release/{version}",
            get(github_release_version_get),
        )
        .route(
            "/api/www/github/release/{version}",
            get(github_release_version_get),
        )
        .route(
            "/api/www/github/wiki/page/{page}",
            get(github_wiki_page_get),
        )
        .route(
            "/Api/WWW/GitHub/Wiki/Page/{page}",
            get(github_wiki_page_get),
        )
        .route(
            "/Api/WWW/GitHub/Wiki/History/{page}",
            get(github_wiki_history_get),
        )
        .route(
            "/api/www/github/wiki/history/{page}",
            get(github_wiki_history_get),
        )
        .route(
            "/Api/Bot/{botNames}/TwoFactorAuthentication/Token",
            get(two_factor_token_get),
        )
        .route(
            "/api/bot/{botNames}/twofactorauthentication/token",
            get(two_factor_token_get),
        )
        .route(
            "/api/bot/{botNames}/twoFactorAuthentication/token",
            get(two_factor_token_get),
        )
        .route(
            "/Api/Bot/{botNames}/twoFactorAuthentication/token",
            get(two_factor_token_get),
        )
        .route(
            "/Api/Bot/{botNames}/TwoFactorAuthentication/Confirmations",
            get(two_factor_confirmations_get).post(two_factor_confirmations_post),
        )
        .route(
            "/api/bot/{botNames}/twofactorauthentication/confirmations",
            get(two_factor_confirmations_get).post(two_factor_confirmations_post),
        )
        .route(
            "/api/bot/{botNames}/twoFactorAuthentication/confirmations",
            get(two_factor_confirmations_get).post(two_factor_confirmations_post),
        )
        .route(
            "/Api/Bot/{botNames}/twoFactorAuthentication/confirmations",
            get(two_factor_confirmations_get).post(two_factor_confirmations_post),
        )
        .route(
            "/Api/Bot/{botNames}/TwoFactorAuthentication",
            post(two_factor_post).delete(two_factor_delete),
        )
        .route(
            "/api/bot/{botNames}/twofactorauthentication",
            post(two_factor_post).delete(two_factor_delete),
        )
        .route(
            "/api/bot/{botNames}/twoFactorAuthentication",
            post(two_factor_post).delete(two_factor_delete),
        )
        .route(
            "/Api/Bot/{botNames}/twoFactorAuthentication",
            post(two_factor_post).delete(two_factor_delete),
        )
        .route("/Api/NLog/File", get(nlog_file_get))
        .route("/api/nlog/file", get(nlog_file_get))
        .route("/Api/NLog", get(nlog_ws))
        .route("/api/nlog", get(nlog_ws))
        .route("/Api/Bot/{botNames}/AddLicense", post(bot_add_license))
        .route("/api/bot/{botNames}/addlicense", post(bot_add_license))
        .route("/Api/Bot/{botNames}/Redeem", post(bot_redeem))
        .route("/api/bot/{botNames}/redeem", post(bot_redeem))
        .route("/Api/Bot/{botNames}/Input", post(bot_input))
        .route("/api/bot/{botNames}/input", post(bot_input))
        .route("/Api/Bot/{bot_name}/Rename", post(bot_rename))
        .route("/api/bot/{bot_name}/rename", post(bot_rename))
        .route("/Api/Bot/{botNames}/Inventory", get(bot_inventory_get))
        .route("/api/bot/{botNames}/inventory", get(bot_inventory_get))
        .route("/Api/Bot/{botNames}/GamesSearch", get(bot_games_search_get))
        .route("/api/bot/{botNames}/GamesSearch", get(bot_games_search_get))
        .route("/api/bot/{botNames}/gamessearch", get(bot_games_search_get))
        .route(
            "/Api/Bot/{botNames}/Inventory/{app_id}/{context_id}",
            get(bot_inventory_ctx_get),
        )
        .route(
            "/api/bot/{botNames}/inventory/{app_id}/{context_id}",
            get(bot_inventory_ctx_get),
        )
        .route(
            "/Api/Bot/{botNames}/GamesToRedeemInBackground",
            get(bot_bgr_get).post(bot_bgr_post).delete(bot_bgr_delete),
        )
        .route(
            "/api/bot/{botNames}/gamestoredeeminbackground",
            get(bot_bgr_get).post(bot_bgr_post).delete(bot_bgr_delete),
        )
        .route(
            "/api/bot/{botNames}/gamesToRedeemInBackground",
            get(bot_bgr_get).post(bot_bgr_post).delete(bot_bgr_delete),
        )
        .route(
            "/Api/Bot/{botNames}/gamesToRedeemInBackground",
            get(bot_bgr_get).post(bot_bgr_post).delete(bot_bgr_delete),
        )
        .route("/api/ipc/bans", get(bans_list).delete(bans_delete_all))
        .route("/Api/IPC/Bans", get(bans_list).delete(bans_delete_all))
        .route("/api/ipc/bans/{ip}", delete(bans_delete_one))
        .route("/Api/IPC/Bans/{ip}", delete(bans_delete_one))
        .route(
            "/api/storage/{key}",
            get(storage_get).post(storage_post).delete(storage_delete),
        )
        .route(
            "/Api/Storage/{key}",
            get(storage_get).post(storage_post).delete(storage_delete),
        )
        .layer(axum::extract::DefaultBodyLimit::max(4 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_authentication,
        ));

    Router::new()
        .route("/HealthCheck", get(health_check))
        .route("/healthcheck", get(health_check))
        .merge(api)
        .merge(
            Router::new()
                .route("/swagger/XRF/swagger.json", get(swagger_get))
                .layer(middleware::from_fn_with_state(state.clone(), guard_swagger)),
        )
        .fallback(static_fallback)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// Security headers on every response (audit-6): API, static panel,
/// swagger and errors alike. HSTS is set only when the request
/// provably arrived over HTTPS at a non-loopback host (trusted
/// loopback proxy reporting `X-Forwarded-Proto: https`, audit-7):
/// unconditional HSTS would poison plain `http://localhost:1242`
/// tunnel use, while the public https panel host gets the
/// downgrade protection. The panel shell carries
/// an inline `<script>` and inline styles, so script/style keep
/// `'unsafe-inline'` (external loads, framing, plugins and base-uri
/// hijack stay blocked); `'wasm-unsafe-eval'` additionally allows
/// compiling the web panel (`panel/`) — Chrome refuses
/// `WebAssembly.compile` under a bare `script-src 'self'`, and this
/// token permits WASM compilation only, it does not enable JS
/// `eval()` (that would be `'unsafe-eval'`, which stays absent);
/// game header art and avatars come from the
/// two Steam CDN hosts the panel hard-codes. `connect-src 'self'`
/// covers the same-origin NLog websocket. API/swagger/health and
/// the SPA shell are `no-store` so a proxy/browser never caches
/// authenticated data or a stale shell; hashed static assets keep
/// the cache policy `static_fallback` set.
async fn security_headers(request: axum::extract::Request, next: Next) -> axum::response::Response {
    let path = request.uri().path().to_ascii_lowercase();
    let last_segment = path.rsplit('/').next().unwrap_or_default();
    let no_store = path.starts_with("/api/")
        || path.starts_with("/swagger/")
        || path == "/healthcheck"
        || path == "/"
        || last_segment == "index.html"
        || !last_segment.contains('.');
    // HSTS decision from the request as received (see above):
    // only the loopback reverse proxy may vouch for the scheme,
    // and loopback hosts never get HSTS.
    let remote = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);
    let from_proxy = remote.map(|a| a.ip().is_loopback()).unwrap_or(false);
    let forwarded_https = from_proxy
        && header_str(request.headers(), "x-forwarded-proto")
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .is_some_and(|v| v.eq_ignore_ascii_case("https"));
    let effective_host = if from_proxy {
        header_str(request.headers(), "x-forwarded-host")
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .or_else(|| header_str(request.headers(), "host"))
    } else {
        header_str(request.headers(), "host")
    };
    let hsts = forwarded_https
        && effective_host
            .and_then(parse_authority)
            .is_some_and(|(host, _)| !is_loopback_host(&host));
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        "nosniff".parse().unwrap(),
    );
    headers.insert(axum::http::header::X_FRAME_OPTIONS, "DENY".parse().unwrap());
    headers.insert(
        axum::http::header::REFERRER_POLICY,
        "no-referrer".parse().unwrap(),
    );
    // img-src must cover every host the panel renders artwork
    // from: bot avatars (avatars.*), the templated header fallback
    // (steamcdn-a.*), and the store header_image URLs the server
    // resolves into HeaderImage (shared/cdn/fastly steamstatic).
    // Missing shared.akamai.* blocked farming-game thumbnails
    // while the fallback-shaped idle tiles still showed.
    headers.insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; \
         style-src 'self' 'unsafe-inline'; \
         img-src 'self' data: https://steamcdn-a.akamaihd.net \
         https://avatars.akamai.steamstatic.com \
         https://shared.akamai.steamstatic.com \
         https://cdn.akamai.steamstatic.com \
         https://shared.fastly.steamstatic.com \
         https://cdn.fastly.steamstatic.com; \
         font-src 'self' data:; connect-src 'self'; \
         frame-ancestors 'none'; base-uri 'none'; \
         form-action 'self'; object-src 'none'"
            .parse()
            .unwrap(),
    );
    if no_store {
        headers.insert(
            axum::http::header::CACHE_CONTROL,
            "no-store".parse().unwrap(),
        );
    }
    if hsts {
        headers.insert(
            axum::http::header::STRICT_TRANSPORT_SECURITY,
            "max-age=31536000".parse().unwrap(),
        );
    }
    response
}

/// Directory holding the the panel static files, mirroring ASF serving its
/// bundled `www` folder at the IPC root (the UI itself prompts for the IPC
/// password when the API answers 401, so static files are public by design).
/// Resolution: `$XRF_WWW_DIR`, else `www` next to the executable, else `./www`.
fn www_dir() -> Option<std::path::PathBuf> {
    // Re-resolve when nothing was found (or the found panel was
    // removed): a panel installed after startup must be served
    // without a restart. A still-valid cached dir is reused.
    static DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);
    let mut cached = DIR.lock_recover();
    if let Some(dir) = cached.as_ref() {
        if dir.join("index.html").is_file() {
            return Some(dir.clone());
        }
        *cached = None;
    }
    let candidates = [
        std::env::var_os("XRF_WWW_DIR").map(std::path::PathBuf::from),
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("www"))),
        Some(std::path::PathBuf::from("www")),
    ];
    let found = candidates
        .into_iter()
        .flatten()
        .find(|d| d.join("index.html").is_file());
    *cached = found.clone();
    found
}

fn not_found() -> Envelope {
    (
        StatusCode::NOT_FOUND,
        Json(
            serde_json::to_value(ApiResponse::<serde_json::Value>::fail("Not found"))
                .unwrap_or(serde_json::Value::Null),
        ),
    )
}

/// Percent-decode a query-string value: `%XX` hex escapes decode to
/// bytes and `+` means space (the panel builds the NLog websocket URL
/// with `encodeURIComponent`, so an IPC password containing `@`, `#`,
/// `%`, `&`, `=` or a space arrives fully escaped and must be decoded
/// before comparison — replacing only `%20` made such passwords
/// permanently unable to open the live log). Invalid escapes pass
/// through literally.
#[cfg(test)]
fn percent_decode(value: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push(hi * 16 + lo);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Validate a static-file request path into a relative path that
/// cannot escape the www directory on ANY platform (audit-4). The
/// old check split on '/' and rejected ".." only: on Windows,
/// `..\config\Bot.json`, `C:\...`, drive-relative `C:Bot.json`,
/// UNC `\\host\share`, alternate-data-stream `file:stream`, and
/// trailing-dot/space segments (`.. `, which Windows strips to
/// `..`) all walked straight out of www, and percent-encoded
/// forms (`%2e%2e%5c`) were never decoded before the check. Panel
/// assets never need a backslash, a colon, or a dot-segment, so
/// all of those are rejected outright rather than normalized.
fn safe_static_relative(raw: &str) -> Option<std::path::PathBuf> {
    // Percent-decode first so encoded separators/dots are judged
    // in their decoded form (`+` stays a literal plus in a path).
    let bytes = raw.as_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                decoded.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(decoded).ok()?;
    if decoded.contains('\\') || decoded.contains('\0') {
        return None;
    }
    let mut relative = std::path::PathBuf::new();
    for segment in decoded.split('/') {
        if segment.is_empty() {
            continue;
        }
        // Drive letters, drive-relative paths and ADS colons.
        if segment.contains(':') {
            return None;
        }
        // ".." itself, plus the forms Windows collapses into it by
        // stripping trailing dots/spaces (".. ", "...", ". .").
        let stripped = segment.trim_end_matches(['.', ' ']);
        if segment == ".." || (stripped.is_empty() && segment != ".") {
            return None;
        }
        if segment == "." {
            continue;
        }
        // Dotfiles/dot-directories are never panel assets
        // (.git, .env, editor droppings in www stay unserved).
        if segment.starts_with('.') {
            return None;
        }
        relative.push(segment);
    }
    if relative.as_os_str().is_empty() {
        relative.push("index.html");
    }
    Some(relative)
}

/// Literal route segments (lowercase canonical form). ASF
/// routing is case-insensitive; only the two common casings are
/// registered, so any other casing (`/API/BOT/x/START`) used to
/// 404. The fallback normalizes literal segments position-aware
/// — bot names, type names, storage keys, IPs and wiki pages keep
/// their case — and redispatches once.
const ROUTE_LITERALS: &[&str] = &[
    "api",
    "bot",
    "xrf",
    "command",
    "type",
    "structure",
    "www",
    "github",
    "release",
    "wiki",
    "page",
    "history",
    "nlog",
    "file",
    "storage",
    "ipc",
    "bans",
    "healthcheck",
    "swagger",
    "start",
    "stop",
    "pause",
    "resume",
    "rename",
    "inventory",
    "gamessearch",
    "addlicense",
    "redeem",
    "input",
    "encrypt",
    "hash",
    "exit",
    "restart",
    "update",
    "plugins",
    "twofactorauthentication",
    "confirmations",
    "token",
    "gamestoredeeminbackground",
];

fn normalize_route_path(path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    let mut out: Vec<String> = Vec::with_capacity(segments.len());
    let mut preserve_next = false;
    let mut changed = false;
    for segment in segments {
        if segment.is_empty() {
            out.push(String::new());
            continue;
        }
        let lower = segment.to_ascii_lowercase();
        if preserve_next {
            // Bot/type/storage/IP/page parameter: keep as sent.
            out.push(segment.to_owned());
            preserve_next = false;
            continue;
        }
        if ROUTE_LITERALS.contains(&lower.as_str()) {
            if lower != segment {
                changed = true;
            }
            preserve_next = matches!(
                lower.as_str(),
                "bot" | "type" | "structure" | "storage" | "bans" | "page" | "history" | "release"
            ) && !(lower == "release"
                && out.last().is_some_and(|prev| prev == "github"));
            // `release` is followed by a version (preserve), but
            // the segment after `github` is the literal itself.
            out.push(lower);
        } else {
            out.push(segment.to_owned());
        }
    }
    changed.then(|| out.join("/"))
}

/// Bounds concurrent static-file reads so a flood of panel asset
/// requests cannot park unbounded blocking threads.
static STATIC_READ_SEMAPHORE: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::OnceLock::new();

fn static_read_semaphore() -> std::sync::Arc<tokio::sync::Semaphore> {
    STATIC_READ_SEMAPHORE
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

/// Parse a single `Range: bytes=...` against `len`.
/// Ok(Some((start,end))) inclusive, Ok(None) = no/ignored range,
/// Err(()) = unsatisfiable/malformed single range.
fn parse_single_range(header: Option<&str>, len: usize) -> Result<Option<(usize, usize)>, ()> {
    let Some(header) = header else {
        return Ok(None);
    };
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return Ok(None);
    };
    if spec.contains(',') {
        // Multi-range: not served; full body is a legal answer.
        return Ok(None);
    }
    let (start, end) = spec.split_once('-').ok_or(())?;
    if len == 0 {
        return Err(());
    }
    if start.trim().is_empty() {
        let suffix: usize = end.trim().parse().map_err(|_| ())?;
        if suffix == 0 {
            return Err(());
        }
        let start = len.saturating_sub(suffix);
        return Ok(Some((start, len - 1)));
    }
    let start: usize = start.trim().parse().map_err(|_| ())?;
    if start >= len {
        return Err(());
    }
    let end = if end.trim().is_empty() {
        len - 1
    } else {
        end.trim().parse::<usize>().map_err(|_| ())?.min(len - 1)
    };
    if end < start {
        return Err(());
    }
    Ok(Some((start, end)))
}

fn static_etag(bytes: &[u8]) -> String {
    // FNV-1a over content + length: a validator, not security.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("\"{:x}-{hash:016x}\"", bytes.len())
}

/// Serve the panel (SPA): real files when they exist, `index.html` for
/// client-side routes, ASF's JSON 404 envelope when no UI is installed.
async fn static_fallback(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // Case-insensitive routing redispatch (once).
    if !request.headers().contains_key("x-xrf-route-normalized") {
        if let Some(normalized) = normalize_route_path(request.uri().path()) {
            let mut parts = request.uri().clone().into_parts();
            let query = parts
                .path_and_query
                .as_ref()
                .and_then(|pq| pq.query())
                .map(|q| format!("?{q}"))
                .unwrap_or_default();
            if let Ok(pq) = format!("{normalized}{query}").parse() {
                parts.path_and_query = Some(pq);
                if let Ok(uri) = axum::http::Uri::from_parts(parts) {
                    let (mut head, body) = request.into_parts();
                    head.uri = uri;
                    head.headers
                        .insert("x-xrf-route-normalized", "1".parse().unwrap());
                    let request = axum::extract::Request::from_parts(head, body);
                    use tower::ServiceExt as _;
                    let response = router(state)
                        .oneshot(request)
                        .await
                        .unwrap_or_else(|never| match never {});
                    return response;
                }
            }
        }
    }
    let uri = request.uri().clone();
    let headers = request.headers().clone();
    let Some(dir) = www_dir() else {
        return not_found().into_response();
    };
    let raw = uri.path().trim_start_matches('/');
    // Never serve anything outside the www directory.
    let Some(relative) = safe_static_relative(raw) else {
        return not_found().into_response();
    };
    // Unknown API routes are a JSON 404, never the SPA: the fallback
    // below exists for client-side panel routes only. (A mistyped or
    // unimplemented /Api/* path answering 200 text/html breaks JSON
    // clients and contradicts the 404 contract in the crate docs.)
    if relative
        .components()
        .next()
        .is_some_and(|part| part.as_os_str().eq_ignore_ascii_case("api"))
    {
        return not_found().into_response();
    }
    let mut file = dir.join(&relative);
    if !file.is_file() {
        // SPA fallback: extensionless paths are client-side routes.
        if relative.extension().is_none() {
            file = dir.join("index.html");
        } else {
            return not_found().into_response();
        }
    }
    // Belt and braces: a symlink inside www must not serve files
    // outside it either.
    if let (Ok(canonical_dir), Ok(canonical_file)) = (dir.canonicalize(), file.canonicalize()) {
        if !canonical_file.starts_with(&canonical_dir) {
            return not_found().into_response();
        }
    }
    let Ok(_permit) = static_read_semaphore().try_acquire_owned() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(axum::http::header::RETRY_AFTER, "1")],
            "Too many concurrent static requests",
        )
            .into_response();
    };
    // Audit-5 async blocking: panel assets are read from disk;
    // a slow filesystem must not park a runtime worker.
    let content_type = content_type_for(&file);
    let cache_control = cache_control_for(&relative, content_type);
    let bytes =
        match tokio::task::spawn_blocking(move || xrf_config::read_capped(&file, 32 * 1024 * 1024))
            .await
        {
            Ok(Ok(bytes)) => bytes,
            _ => return not_found().into_response(),
        };
    let etag = static_etag(&bytes);
    if header_str(&headers, "if-none-match").is_some_and(|v| v.trim() == etag || v.trim() == "*") {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (axum::http::header::ETAG, etag),
                (axum::http::header::CACHE_CONTROL, cache_control.to_owned()),
            ],
        )
            .into_response();
    }
    match parse_single_range(header_str(&headers, "range"), bytes.len()) {
        Ok(Some((start, end))) => (
            StatusCode::PARTIAL_CONTENT,
            [
                (axum::http::header::CONTENT_TYPE, content_type.to_owned()),
                (axum::http::header::CACHE_CONTROL, cache_control.to_owned()),
                (axum::http::header::ETAG, etag),
                (axum::http::header::ACCEPT_RANGES, "bytes".to_owned()),
                (
                    axum::http::header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{}", bytes.len()),
                ),
            ],
            bytes[start..=end].to_vec(),
        )
            .into_response(),
        Ok(None) => (
            [
                (axum::http::header::CONTENT_TYPE, content_type.to_owned()),
                (axum::http::header::CACHE_CONTROL, cache_control.to_owned()),
                (axum::http::header::ETAG, etag),
                (axum::http::header::ACCEPT_RANGES, "bytes".to_owned()),
            ],
            bytes,
        )
            .into_response(),
        Err(()) => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(
                axum::http::header::CONTENT_RANGE,
                format!("bytes */{}", bytes.len()),
            )],
        )
            .into_response(),
    }
}

/// Cache policy for panel assets (audit-6): Vite-style hashed
/// bundle files under assets/ are immutable for a year (their
/// URL changes with content); index.html must always revalidate
/// so a panel update is picked up on reload instead of serving
/// a stale shell pointing at deleted bundles; everything else
/// (icons, logos) caches briefly.
///
/// The web panel (`panel/`, built by Trunk) puts its
/// hashed bundles at the dist root instead of under assets/:
/// `xrfarm-panel-<hash>.js`, `xrfarm-panel-<hash>_bg.wasm`
/// and `style-<hash>.css`. Those get the same immutable policy,
/// but only on a strict Trunk shape — a `-<hex>` hash segment
/// (8+ hex chars, optional `_bg` tail) on a .js/.css/.wasm file —
/// so an unhashed root file like `logo.png` or a long plain name
/// like `my-longfilename.js` still caches briefly.
fn cache_control_for(relative: &std::path::Path, content_type: &str) -> &'static str {
    if content_type.starts_with("text/html") {
        return "no-cache";
    }
    let in_assets = relative
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("assets"));
    let hashed = relative
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit('-').next())
        .map(|suffix| {
            suffix.len() >= 8
                && suffix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
        .unwrap_or(false);
    let trunk_hashed = matches!(
        relative.extension().and_then(|e| e.to_str()),
        Some("js" | "css" | "wasm")
    ) && relative
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.rsplit('-').next())
        .map(|suffix| {
            let hash = suffix.strip_suffix("_bg").unwrap_or(suffix);
            hash.len() >= 8 && hash.chars().all(|c| c.is_ascii_hexdigit())
        })
        .unwrap_or(false);
    if (in_assets && hashed) || trunk_hashed {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    }
}

fn content_type_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        // Browsers refuse to compile a WASM module served as
        // application/octet-stream (streaming compilation checks
        // the MIME type); the panel needs application/wasm.
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("map") => "application/json",
        _ => "application/octet-stream",
    }
}

/// Bind the IPC listener (audit-6): split from [`serve_listener`]
/// so the app can bind BEFORE starting bots and exit nonzero on
/// failure — the old shape spawned serve() into a task, logged
/// the bind error, and ran panel-less forever (systemd saw a
/// healthy process). Retries briefly: an ASF-Restart re-exec
/// overlaps the old process for a moment, and the new one must
/// not lose its IPC.
pub async fn bind_ipc(addr: &str) -> std::io::Result<tokio::net::TcpListener> {
    let mut last_error = None;
    for _ in 0..30 {
        match tokio::net::TcpListener::bind(addr).await {
            Ok(bound) => return Ok(bound),
            Err(e) => {
                last_error = Some(e);
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
    Err(last_error.expect("bind error"))
}

/// Serve the IPC API on an already-bound listener until the
/// process is stopped.
pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: AppState,
) -> std::io::Result<()> {
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
}

/// Serve the IPC API on `addr` (e.g. `"127.0.0.1:1242"`, ASF's default
/// IPC address) until the process is stopped.
pub async fn serve(addr: &str, state: AppState) -> std::io::Result<()> {
    serve_listener(bind_ipc(addr).await?, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use std::sync::Mutex;
    use tower::ServiceExt;

    #[test]
    fn envelope_matches_xrf_shape() {
        let json = serde_json::to_value(ApiResponse::ok(1u8)).unwrap();
        assert_eq!(json["Success"], true);
        assert_eq!(json["Message"], "OK");
        assert_eq!(json["Result"], 1);
    }

    #[tokio::test]
    async fn security_headers_on_api_health_and_shell() {
        let app = router(test_state());
        for uri in ["/HealthCheck", "/Api/XRF", "/"] {
            let request = Request::builder()
                .method("GET")
                .uri(uri)
                .header("host", "localhost:1242")
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let h = response.headers();
            assert_eq!(h["x-content-type-options"], "nosniff", "{uri}");
            assert_eq!(h["x-frame-options"], "DENY", "{uri}");
            assert_eq!(h["referrer-policy"], "no-referrer", "{uri}");
            let csp = h["content-security-policy"].to_str().unwrap();
            assert!(csp.contains("frame-ancestors 'none'"), "{uri}: {csp}");
            // The web panel cannot compile under a bare
            // script-src 'self' in Chrome; 'wasm-unsafe-eval'
            // permits WASM compilation without enabling JS eval.
            assert!(
                csp.contains("script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'"),
                "{uri}: {csp}"
            );
            assert!(csp.contains("steamcdn-a.akamaihd.net"), "{uri}: {csp}");
            // Store header_image artwork host (farming thumbnails).
            assert!(
                csp.contains("shared.akamai.steamstatic.com"),
                "{uri}: {csp}"
            );
            // Audit-7: store header_image also resolves onto the
            // fastly CDN host; missing it blocked thumbnails.
            assert!(csp.contains("cdn.fastly.steamstatic.com"), "{uri}: {csp}");
            assert_eq!(h["cache-control"], "no-store", "{uri}");
            assert!(!h.contains_key("strict-transport-security"), "{uri}");
        }
    }

    #[test]
    fn confirmations_request_accepts_asf_and_panel_casing() {
        // the panel posts { accept: true }; with PascalCase-only serde
        // renames that silently parsed as accept = false, turning an
        // Accept click into a decline of every pending confirmation.
        let panel: ConfirmationsRequest =
            serde_json::from_value(serde_json::json!({"accept": true})).unwrap();
        assert!(panel.accept);
        let asf: ConfirmationsRequest =
            serde_json::from_value(serde_json::json!({"Accept": false})).unwrap();
        assert!(!asf.accept);
        let full: ConfirmationsRequest = serde_json::from_value(serde_json::json!({
            "accept": true, "acceptedCreatorIDs": ["42"], "acceptedType": 2
        }))
        .unwrap();
        assert!(full.accept);
        assert_eq!(full.accepted_type, Some(2));
        assert_eq!(full.accepted_creator_ids.unwrap().len(), 1);
    }

    #[test]
    fn nlog_line_is_dated_by_its_own_epoch() {
        // 2026-01-01T00:00:00Z: a line logged then must render with
        // that date even when it is formatted days later.
        let line = format_nlog_line(1_767_225_600, "00:00:05 hello");
        assert!(line.starts_with("2026-01-01 00:00:05|"), "{line}");
    }

    #[test]
    fn nlog_line_carries_each_stored_level() {
        for (stored, rendered) in [
            ("INFO", "Info"),
            ("WARN", "Warn"),
            ("ERROR", "Error"),
            ("DEBUG", "Debug"),
        ] {
            let line = format_nlog_line(
                1_767_225_600,
                &format!("00:00:05 {stored} Sunday: Trade offer check failed."),
            );
            assert_eq!(
                line,
                format!(
                    "2026-01-01 00:00:05|XRFarm|{rendered}|XRFarm|Sunday: Trade offer check failed."
                ),
                "{stored}"
            );
        }
    }

    #[test]
    fn nlog_legacy_line_without_level_stays_info() {
        // Lines stored before levels existed: level Info,
        // text untouched.
        let line = format_nlog_line(1_767_225_600, "00:00:05 Sunday: Started.");
        assert_eq!(
            line,
            "2026-01-01 00:00:05|XRFarm|Info|XRFarm|Sunday: Started."
        );
        let line = format_nlog_line(1_767_225_600, "plain legacy line");
        assert_eq!(line, "plain legacy line");
    }

    #[test]
    fn successful_auth_clears_the_failure_counter() {
        let state = AppState::new(Arc::new(FakeApi::default()));
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.7");
        }
        assert!(state.is_banned("203.0.113.7"));
        state.clear_failed_auth("203.0.113.7");
        assert!(!state.is_banned("203.0.113.7"));
    }

    #[test]
    fn forwarded_for_only_counts_from_a_loopback_proxy() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "198.51.100.9".parse().unwrap());
        let direct: Option<std::net::SocketAddr> = Some("203.0.113.7:5000".parse().unwrap());
        assert_eq!(AppState::client_ip(&headers, direct), "203.0.113.7");
        let proxied: Option<std::net::SocketAddr> = Some("127.0.0.1:8080".parse().unwrap());
        assert_eq!(AppState::client_ip(&headers, proxied), "198.51.100.9");
        // A client-supplied first hop is forgeable: the ban keys on
        // the LAST entry, the one the trusted proxy appended, so
        // rotating a forged first entry cannot dodge the ban.
        headers.insert("x-forwarded-for", "10.0.0.1, 198.51.100.9".parse().unwrap());
        assert_eq!(AppState::client_ip(&headers, proxied), "198.51.100.9");
        headers.insert("x-forwarded-for", "10.0.0.2, 198.51.100.9".parse().unwrap());
        assert_eq!(AppState::client_ip(&headers, proxied), "198.51.100.9");
    }

    #[test]
    fn no_password_binds_loopback_and_open_mode_is_loopback_only() {
        assert_eq!(ipc_bind_addr(false), "127.0.0.1:1242");
        assert_eq!(ipc_bind_addr(true), "0.0.0.0:1242");
        let loopback: Option<std::net::SocketAddr> = Some("127.0.0.1:5000".parse().unwrap());
        let remote: Option<std::net::SocketAddr> = Some("203.0.113.7:5000".parse().unwrap());
        let headers = |pairs: &[(&str, &str)]| {
            let mut h = axum::http::HeaderMap::new();
            for (k, v) in pairs {
                h.insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    v.parse().unwrap(),
                );
            }
            h
        };
        // The beginner SSH-tunnel shape, with and without Origin.
        assert!(open_mode_allowed(
            &headers(&[("host", "localhost:1242")]),
            loopback
        ));
        assert!(open_mode_allowed(
            &headers(&[
                ("host", "127.0.0.1:1242"),
                ("origin", "http://127.0.0.1:1242")
            ]),
            loopback
        ));
        assert!(open_mode_allowed(
            &headers(&[("host", "[::1]:1242")]),
            loopback
        ));
        assert!(open_mode_allowed(
            &headers(&[("host", "panel.localhost:1242")]),
            loopback
        ));
        // Non-loopback peer / missing peer / missing Host fail closed.
        assert!(!open_mode_allowed(
            &headers(&[("host", "localhost:1242")]),
            remote
        ));
        assert!(!open_mode_allowed(
            &headers(&[("host", "localhost:1242")]),
            None
        ));
        assert!(!open_mode_allowed(&headers(&[]), loopback));
        // Relayed through a reverse proxy: peer is loopback but the
        // real origin is not this machine.
        assert!(!open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("x-forwarded-for", "198.51.100.9")
            ]),
            loopback
        ));
        assert!(!open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("x-forwarded-host", "panel.example")
            ]),
            loopback
        ));
        // DNS rebinding: the browser thinks it talks to the attacker
        // domain, so Host (and Origin) name it, not localhost.
        assert!(!open_mode_allowed(
            &headers(&[("host", "evil.example:1242")]),
            loopback
        ));
        assert!(!open_mode_allowed(
            &headers(&[("host", "evil.example"), ("origin", "http://evil.example")]),
            loopback
        ));
        // CSRF: a visited page fetches localhost; Host is loopback
        // but Origin names the attacker site.
        assert!(!open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "https://evil.example")
            ]),
            loopback
        ));
        assert!(!open_mode_allowed(
            &headers(&[("host", "localhost:1242"), ("origin", "null")]),
            loopback
        ));
        // A page on another loopback port is a different origin:
        // it must not CSRF the open-mode panel. Same for https.
        assert!(!open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "http://localhost:9999")
            ]),
            loopback
        ));
        assert!(!open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "https://localhost:1242")
            ]),
            loopback
        ));
        assert!(open_mode_allowed(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "http://localhost:1242")
            ]),
            loopback
        ));
        // Malformed authorities never parse as loopback.
        for host in [
            "localhost@evil.example",
            "localhost:99999",
            "localhost/path",
            "",
        ] {
            assert!(
                !open_mode_allowed(&headers(&[("host", host)]), loopback),
                "{host}"
            );
        }
    }

    #[test]
    fn password_mode_origin_must_match_effective_host() {
        let loopback: Option<std::net::SocketAddr> = Some("127.0.0.1:5000".parse().unwrap());
        let remote: Option<std::net::SocketAddr> = Some("203.0.113.7:5000".parse().unwrap());
        let headers = |pairs: &[(&str, &str)]| {
            let mut h = axum::http::HeaderMap::new();
            for (k, v) in pairs {
                h.insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    v.parse().unwrap(),
                );
            }
            h
        };
        // Reverse-proxied panel: public Origin, public Host (the
        // proxy preserves it) — unaffected.
        assert!(origin_matches_host(
            &headers(&[
                ("host", "panel.example"),
                ("origin", "https://panel.example")
            ]),
            loopback
        ));
        // Proxy rewrites Host to the backend but forwards the public
        // host: X-Forwarded-Host from the loopback peer counts.
        assert!(origin_matches_host(
            &headers(&[
                ("host", "127.0.0.1:1242"),
                ("x-forwarded-host", "panel.example"),
                ("origin", "https://panel.example"),
            ]),
            loopback
        ));
        // A forged first X-Forwarded-Host entry does not count; the
        // last (proxy-appended) entry does.
        assert!(!origin_matches_host(
            &headers(&[
                ("host", "127.0.0.1:1242"),
                ("x-forwarded-host", "evil.example, panel.example"),
                ("origin", "https://evil.example"),
            ]),
            loopback
        ));
        // Direct remote caller cannot use X-Forwarded-Host at all.
        assert!(!origin_matches_host(
            &headers(&[
                ("host", "192.168.1.5:1242"),
                ("x-forwarded-host", "evil.example"),
                ("origin", "https://evil.example"),
            ]),
            remote
        ));
        // SSH tunnel and LAN access, same-origin.
        assert!(origin_matches_host(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "http://localhost:1242")
            ]),
            loopback
        ));
        // Cross-site page with a stolen/guessed password header shape.
        assert!(!origin_matches_host(
            &headers(&[
                ("host", "panel.example"),
                ("origin", "https://evil.example")
            ]),
            loopback
        ));
        // Port mismatch when both sides state one.
        assert!(!origin_matches_host(
            &headers(&[
                ("host", "localhost:1242"),
                ("origin", "http://localhost:9999")
            ]),
            loopback
        ));
        // No Origin (curl / API tools) passes to the password check.
        assert!(origin_matches_host(
            &headers(&[("host", "panel.example")]),
            remote
        ));
        // Origin without a Host to match fails closed.
        assert!(!origin_matches_host(
            &headers(&[("origin", "https://panel.example")]),
            remote
        ));
    }

    #[tokio::test]
    async fn open_mode_rejects_rebinding_and_csrf_shapes() {
        let app = router(test_state());
        for (host, origin) in [
            ("evil.example:1242", None),
            ("localhost:1242", Some("https://evil.example")),
        ] {
            let mut builder = Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", host);
            if let Some(origin) = origin {
                builder = builder.header("origin", origin);
            }
            let (status, json) = call(app.clone(), builder.body(Body::empty()).unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{host} {origin:?}");
            assert_eq!(json["Success"], false);
        }
        // The tunnel shape still works.
        let request = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("host", "localhost:1242")
            .header("origin", "http://localhost:1242")
            .body(Body::empty())
            .unwrap();
        let (status, json) = call(app, request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[tokio::test]
    async fn password_mode_rejects_cross_origin_even_with_password() {
        let state = test_state().with_ipc_password(Some("s3cret".into()));
        let app = router(state);
        let cross = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("host", "panel.example")
            .header("origin", "https://evil.example")
            .header("Authentication", "s3cret")
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(app.clone(), cross).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // Same-origin behind the reverse proxy passes.
        let same = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("host", "panel.example")
            .header("origin", "https://panel.example")
            .header("Authentication", "s3cret")
            .body(Body::empty())
            .unwrap();
        let (status, json) = call(app, same).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[test]
    fn failed_auth_entries_expire_and_ban_semantics_hold() {
        let state = AppState::new(Arc::new(FakeApi::default()));
        state.failed_auth.lock_recover().insert(
            "192.0.2.1".into(),
            (
                5,
                std::time::Instant::now() - std::time::Duration::from_secs(3601),
            ),
        );
        assert!(!state.is_banned("192.0.2.1"));
        assert!(state.failed_auth.lock_recover().is_empty());
        for _ in 0..4 {
            state.note_failed_auth("192.0.2.2");
        }
        assert!(!state.is_banned("192.0.2.2"));
        state.note_failed_auth("192.0.2.2");
        assert!(state.is_banned("192.0.2.2"));
        assert_eq!(state.banned_ips(), vec!["192.0.2.2".to_string()]);
    }

    #[tokio::test]
    async fn persistent_session_survives_refresh_until_logout_or_rotation() {
        use tower::ServiceExt;
        let state = test_state().with_ipc_password(Some("s3cret".into()));
        let app = router(state.clone());
        let send = |app: Router, request: Request<Body>| async move {
            let mut request = request;
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                "127.0.0.1:5000".parse::<std::net::SocketAddr>().unwrap(),
            ));
            app.oneshot(request).await.unwrap()
        };
        // Login mints the cookie.
        let response = send(
            app.clone(),
            Request::builder()
                .method("POST")
                .uri("/api/session")
                .header("host", "panel.example")
                .header("Authentication", "s3cret")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .expect("session cookie")
            .to_owned();
        assert!(cookie.contains("HttpOnly"), "{cookie}");
        assert!(cookie.contains("SameSite=Strict"), "{cookie}");
        let pair = cookie.split(';').next().unwrap().to_owned();
        // Refresh shape: cookie only, no password header.
        let response = send(
            app.clone(),
            Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("cookie", &pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        // A forged cookie does not authenticate and does not ban.
        let response = send(
            app.clone(),
            Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("cookie", "xrf_session=deadbeef")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        // Logout revokes server-side; the same cookie is dead.
        let response = send(
            app.clone(),
            Request::builder()
                .method("DELETE")
                .uri("/api/session")
                .header("host", "panel.example")
                .header("cookie", &pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = send(
            app.clone(),
            Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("cookie", &pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        // Password rotation revokes sessions minted under the old one.
        let response = send(
            app.clone(),
            Request::builder()
                .method("POST")
                .uri("/api/session")
                .header("host", "panel.example")
                .header("Authentication", "s3cret")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        let cookie = response
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_owned();
        let pair = cookie.split(';').next().unwrap().to_owned();
        state.set_ipc_password(Some("rotated".into()), 0);
        let response = send(
            app,
            Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("cookie", &pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn audit8_no_password_requests_do_not_count_toward_ban() {
        let state = test_state().with_ipc_password(Some("s3cret".into()));
        let app = router(state.clone());
        // Bare and empty-header probes: 401, never a ban.
        for _ in 0..6 {
            let request = Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(app.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            let request = Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("Authentication", "")
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(app.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        assert!(!state.is_banned("127.0.0.1"));
        // The owner with the correct password still gets in.
        let request = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("host", "panel.example")
            .header("Authentication", "s3cret")
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        // Presented-and-wrong passwords still ban at five.
        for _ in 0..5 {
            let request = Request::builder()
                .method("GET")
                .uri("/Api/XRF")
                .header("host", "panel.example")
                .header("Authentication", "wrong")
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(app.clone(), request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
        assert!(state.is_banned("127.0.0.1"));
    }

    #[tokio::test]
    async fn log_ws_header_guesses_count_toward_ban() {
        // Regression: a wrong Authentication header on the log WS
        // used to defer to first-message auth uncounted, so header
        // guessing was an unlimited oracle (disconnect before the
        // first message and nothing accrued).
        let state = test_state().with_ipc_password(Some("s3cret".into()));
        let app = router(state.clone());
        for attempt in 0..5 {
            let request = Request::builder()
                .method("GET")
                .uri("/Api/NLog")
                .header("host", "panel.example")
                .header("upgrade", "websocket")
                .header("connection", "Upgrade")
                .header("Authentication", format!("guess{attempt}"))
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(app.clone(), request).await;
            if attempt < 4 {
                assert_ne!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
            } else {
                assert_eq!(status, StatusCode::UNAUTHORIZED, "fifth guess bans");
            }
        }
        assert!(state.is_banned("127.0.0.1"));
        // Even the correct password is refused while banned.
        let request = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("host", "panel.example")
            .header("Authentication", "s3cret")
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn enum_value_rejects_out_of_range_numbers() {
        let names = ["PlainText", "AES", "ProtectedDataForCurrentUser"];
        assert_eq!(enum_value(Some(&serde_json::json!(1)), &names), Some(1));
        assert_eq!(enum_value(Some(&serde_json::json!("aes")), &names), Some(1));
        assert_eq!(enum_value(Some(&serde_json::json!(256)), &names), None);
        assert_eq!(enum_value(Some(&serde_json::json!(3)), &names), None);
        assert_eq!(enum_value(Some(&serde_json::json!(-1)), &names), None);
    }

    #[test]
    fn add_license_ids_are_range_checked() {
        let body = serde_json::json!({"Apps": [730, "570"]});
        assert_eq!(ids_from_body(&body, "Apps").unwrap(), vec![730, 570]);
        for bad in [
            serde_json::json!({"Apps": [4294967296u64]}),
            serde_json::json!({"Apps": [0]}),
            serde_json::json!({"Apps": [-1]}),
            serde_json::json!({"Apps": ["s/1929633"]}),
            serde_json::json!({"Apps": "730"}),
        ] {
            assert!(ids_from_body(&bad, "Apps").is_err(), "{bad}");
        }
        assert!(ids_from_body(&serde_json::json!({}), "Apps")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn wiki_page_names_cannot_traverse() {
        assert!(valid_wiki_page("Configuration"));
        assert!(valid_wiki_page("Commands-2_x"));
        for bad in ["", "..", "../secret", "a/b", "a%2fb", "a b", "a?x=1"] {
            assert!(!valid_wiki_page(bad), "{bad}");
        }
    }

    #[test]
    fn wiki_html_is_sanitized_on_the_backend() {
        let dirty = concat!(
            "<h2 id=\"x\">Title</h2>",
            "<script>alert(1)</script>",
            "<p onclick=\"alert(1)\" style=\"color:red\">Text ",
            "<a href=\"javascript:alert(1)\">bad</a> ",
            "<a href=\"java&#x09;script:alert(1)\">bad2</a> ",
            "<a href=\"https://github.com/x\" title=\"ok\">good</a> ",
            "<a href=\"/wiki/Commands\">relative</a></p>",
            "<img src=\"x\" onerror=\"alert(1)\">",
            "<iframe src=\"https://evil.example\"></iframe>",
            "<form action=\"https://evil.example\"><input value=\"v\"></form>",
            "<svg><a xlink:href=\"javascript:alert(1)\"><text>x</text></a></svg>",
            "<!-- comment --><code>SteamLogin</code><hr>"
        );
        let clean = sanitize_wiki_html(dirty);
        for banned in [
            "<script",
            "alert(1)",
            "onclick",
            "onerror",
            "javascript:",
            "<iframe",
            "<form",
            "<input",
            "<svg",
            "style=",
            "<!--",
        ] {
            assert!(!clean.contains(banned), "{banned} survived: {clean}");
        }
        // Ordinary wiki markup survives intact.
        assert!(clean.contains("<h2 id=\"x\">Title</h2>"), "{clean}");
        assert!(clean.contains("href=\"https://github.com/x\""), "{clean}");
        assert!(clean.contains("href=\"/wiki/Commands\""), "{clean}");
        assert!(clean.contains("<code>SteamLogin</code><hr>"), "{clean}");
        assert!(clean.contains("<img src=\"x\">"), "{clean}");
    }

    #[test]
    fn auth_memo_key_requires_real_rng_output() {
        // RNG failure / short / all-zero draws disable the memo
        // instead of keying it with a predictable fallback.
        assert!(auth_memo_key_from_rng(None).is_none());
        assert!(auth_memo_key_from_rng(Some(vec![1u8; 16])).is_none());
        assert!(auth_memo_key_from_rng(Some(vec![0u8; 32])).is_none());
        let key = auth_memo_key_from_rng(Some(vec![7u8; 32])).unwrap();
        assert_eq!(*key, [7u8; 32]);
    }

    #[test]
    fn concurrent_storage_persists_do_not_lose_updates() {
        let dir =
            std::env::temp_dir().join(format!("xrf-ipc-storage-race-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("storage.json");
        let state = test_state().with_storage_path(path.clone());
        let mut threads = Vec::new();
        for i in 0..16 {
            let state = state.clone();
            threads.push(std::thread::spawn(move || {
                state
                    .storage
                    .lock_recover()
                    .insert(format!("key{i}"), serde_json::json!(i));
                state.persist_storage();
            }));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        // One final persist after all mutations: the file must
        // carry every key, never an older snapshot.
        state.persist_storage();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for i in 0..16 {
            assert_eq!(saved[format!("key{i}")], serde_json::json!(i));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit6_release_version_cannot_traverse_the_github_api() {
        for good in ["7.0.0.11", "v7.0.0.11", "0.2.3", "1.0.0-beta.1", "latest"] {
            assert!(valid_release_version(good), "{good}");
        }
        for bad in [
            "",
            "..",
            "../..",
            "..%2f..%2frepos",
            "a/b",
            "a?x=1",
            "a#frag",
            "-leading",
            ".hidden",
            "a b",
        ] {
            assert!(!valid_release_version(bad), "{bad}");
        }
        assert!(!valid_release_version(&"1".repeat(65)));
    }

    #[test]
    fn audit6_static_cache_control_by_asset_kind() {
        use std::path::Path;
        assert_eq!(
            cache_control_for(Path::new("index.html"), "text/html; charset=utf-8"),
            "no-cache"
        );
        assert_eq!(
            cache_control_for(
                Path::new("assets/index-a1b2c3d4.js"),
                "text/javascript; charset=utf-8"
            ),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            cache_control_for(Path::new("favicon.ico"), "image/x-icon"),
            "public, max-age=3600"
        );
        // Unhashed file under assets/ is not immutable.
        assert_eq!(
            cache_control_for(Path::new("assets/logo.png"), "image/png"),
            "public, max-age=3600"
        );
    }

    #[test]
    fn wasm_panel_static_serving() {
        use std::path::Path;
        // Browsers require application/wasm for streaming
        // compilation; octet-stream would break the panel.
        assert_eq!(
            content_type_for(Path::new("xrfarm-panel-27fd98da9640dacc_bg.wasm")),
            "application/wasm"
        );
        // Trunk puts hashed bundles at the dist root, not under
        // assets/: wasm/js/css all cache immutable for a year.
        for hashed in [
            "xrfarm-panel-27fd98da9640dacc_bg.wasm",
            "xrfarm-panel-27fd98da9640dacc.js",
            "style-bd3038b58749785.css",
        ] {
            assert_eq!(
                cache_control_for(Path::new(hashed), content_type_for(Path::new(hashed))),
                "public, max-age=31536000, immutable",
                "{hashed}"
            );
        }
        // The shell always revalidates (a stale index.html would
        // point at deleted hashed bundles after a panel update),
        // and unhashed root files cache only briefly — including
        // a long non-hex name that merely looks suffix-y.
        assert_eq!(
            cache_control_for(Path::new("index.html"), "text/html; charset=utf-8"),
            "no-cache"
        );
        for unhashed in ["logo.png", "my-longfilename.js", "app_bg.wasm"] {
            assert_eq!(
                cache_control_for(Path::new(unhashed), content_type_for(Path::new(unhashed))),
                "public, max-age=3600",
                "{unhashed}"
            );
        }
    }

    #[test]
    fn wiki_cache_is_capped_and_expires() {
        let mut cache = std::collections::HashMap::new();
        let now = std::time::Instant::now();
        for i in 0..(MAX_WIKI_CACHE_ENTRIES + 5) {
            wiki_cache_insert(
                &mut cache,
                format!("page{i}"),
                "x".into(),
                now + std::time::Duration::from_millis(i as u64),
            );
        }
        assert_eq!(cache.len(), MAX_WIKI_CACHE_ENTRIES);
        assert!(!cache.contains_key("page0"));
        wiki_cache_insert(
            &mut cache,
            "fresh".into(),
            "y".into(),
            now + WIKI_CACHE_TTL + std::time::Duration::from_secs(60),
        );
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key("fresh"));
    }

    #[tokio::test]
    async fn storage_post_enforces_caps_but_allows_updates() {
        let state = test_state();
        let post = |key: &str, value: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri(format!("/Api/Storage/{key}"))
                .header("content-type", "application/json")
                .body(Body::from(value.to_string()))
                .unwrap()
        };
        let (_, json) = call(
            router(state.clone()),
            post("theme", serde_json::json!("dark")),
        )
        .await;
        assert_eq!(json["Success"], true);
        let big = serde_json::json!("x".repeat(MAX_STORAGE_VALUE_BYTES + 1));
        let (_, json) = call(router(state.clone()), post("big", big)).await;
        assert_eq!(json["Success"], false);
        {
            let mut store = state.storage.lock_recover();
            for i in 0..MAX_STORAGE_ENTRIES {
                store.insert(format!("k{i}"), serde_json::json!(i));
            }
        }
        let (_, json) = call(router(state.clone()), post("new-key", serde_json::json!(1))).await;
        assert_eq!(json["Success"], false);
        let (_, json) = call(router(state.clone()), post("k0", serde_json::json!(99))).await;
        assert_eq!(json["Success"], true);
    }

    #[tokio::test]
    async fn add_license_rejects_packages_and_overflow() {
        let post = |body: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri("/Api/Bot/bot1/AddLicense")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let (_, json) = call(
            router(test_state()),
            post(serde_json::json!({"Apps": [730], "Packages": [1929633]})),
        )
        .await;
        assert_eq!(json["Success"], false);
        assert!(
            json["Message"]
                .as_str()
                .unwrap()
                .contains("Package IDs are not supported"),
            "{json}"
        );
        let (_, json) = call(
            router(test_state()),
            post(serde_json::json!({"Apps": [4294967296u64]})),
        )
        .await;
        assert_eq!(json["Success"], false);
    }

    #[test]
    fn command_route_exists() {
        assert!(routes().iter().any(|&(_, r)| r == "/Api/Command"));
    }

    #[test]
    fn hidden_parameters_stripped_from_swagger_schema() {
        // The three menu-hidden properties must vanish from every
        // schema in the served document while real properties stay.
        let mut document = swagger_document();
        for name in [
            "RemoteCommunication",
            "SteamMasterClanID",
            "UserInterfaceMode",
        ] {
            strip_schema_property(&mut document, name);
        }
        let text = document.to_string();
        for name in [
            "RemoteCommunication",
            "SteamMasterClanID",
            "UserInterfaceMode",
        ] {
            assert!(!text.contains(&format!("\"{name}\"")), "{name} leaked");
        }
        assert!(text.contains("\"SteamLogin\""));
        assert!(text.contains("\"GamesPlayedWhileIdle\""));
    }

    #[test]
    fn wiki_parameter_strip_removes_section_and_examples() {
        let fragment = "intro<hr><h2><code>SteamMasterClanID</code></h2><p>docs</p>\n&quot;SteamMasterClanID&quot;: 123,\n<hr><h2><code>Enabled</code></h2>keep";
        let out = strip_wiki_parameter(fragment, "SteamMasterClanID");
        assert!(!out.contains("SteamMasterClanID"));
        assert!(out.contains("Enabled"));
        assert!(out.contains("keep"));
    }

    // -- Fake BotApi --------------------------------------------------------

    #[derive(Default)]
    struct FakeApi {
        running: Mutex<BTreeMap<String, bool>>,
        searches: Mutex<Vec<String>>,
        bgr: Mutex<Vec<(String, String)>>,
        /// Stored IPC password after a global-config save, in the
        /// same post-hashing form the real handler reports.
        global_password: Mutex<Option<(Option<String>, u8)>>,
        save_global_fails: Mutex<bool>,
        pauses: Mutex<Vec<(String, bool, u32)>>,
    }

    impl FakeApi {
        fn with_bots(names: &[&str]) -> Self {
            Self {
                running: Mutex::new(names.iter().map(|n| (n.to_string(), false)).collect()),
                searches: Mutex::new(Vec::new()),
                bgr: Mutex::new(Vec::new()),
                global_password: Mutex::new(None),
                save_global_fails: Mutex::new(false),
                pauses: Mutex::new(Vec::new()),
            }
        }
    }

    impl BotApi for FakeApi {
        fn bot_names(&self) -> Vec<String> {
            self.running.lock_recover().keys().cloned().collect()
        }
        fn bot_status(&self, name: &str) -> Option<BotStatus> {
            self.running
                .lock_recover()
                .get(name)
                .map(|&r| BotStatus::new(name, r))
        }
        fn start_bot(&self, name: &str) -> Result<bool, String> {
            let mut running = self.running.lock_recover();
            match running.get_mut(name) {
                Some(r) => {
                    *r = true;
                    Ok(true)
                }
                None => Err(format!("Couldn't find any bot named {name}!")),
            }
        }
        fn stop_bot(&self, name: &str) -> Result<bool, String> {
            let mut running = self.running.lock_recover();
            match running.get_mut(name) {
                Some(r) => {
                    *r = false;
                    Ok(true)
                }
                None => Err(format!("Couldn't find any bot named {name}!")),
            }
        }
        fn execute_command(&self, command: &str) -> Result<String, String> {
            Ok(format!("executed: {command}"))
        }
        fn pause_bot(
            &self,
            name: &str,
            permanent: bool,
            resume_in_seconds: u32,
        ) -> Result<bool, String> {
            self.pauses
                .lock_recover()
                .push((name.to_owned(), permanent, resume_in_seconds));
            Ok(true)
        }
        fn upsert_bot(&self, name: &str, _config: serde_json::Value) -> Result<bool, String> {
            self.running.lock_recover().insert(name.to_owned(), true);
            Ok(true)
        }
        fn delete_bot(&self, name: &str) -> Result<bool, String> {
            match self.running.lock_recover().remove(name) {
                Some(_) => Ok(true),
                None => Err(format!("Couldn't find any bot named {name}!")),
            }
        }
        fn games_to_redeem(&self, _name: &str) -> Result<serde_json::Value, String> {
            let map: serde_json::Map<String, serde_json::Value> = self
                .bgr
                .lock_recover()
                .iter()
                .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
                .collect();
            Ok(serde_json::json!({ "UnusedKeys": map, "UsedKeys": {} }))
        }
        fn set_games_to_redeem(
            &self,
            _name: &str,
            games: Vec<(String, String)>,
        ) -> Result<bool, String> {
            *self.bgr.lock_recover() = games;
            Ok(true)
        }
        fn clear_games_to_redeem(&self, _name: &str) -> Result<bool, String> {
            self.bgr.lock_recover().clear();
            Ok(true)
        }
        fn update_global_config(&self, config: serde_json::Value) -> Result<bool, String> {
            if *self.save_global_fails.lock_recover() {
                return Err("save failed".into());
            }
            let password = config
                .get("IPCPassword")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let format = config
                .get("IPCPasswordFormat")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u8;
            *self.global_password.lock_recover() = Some((password, format));
            Ok(true)
        }
        fn stored_ipc_password(&self) -> Option<(Option<String>, u8)> {
            self.global_password.lock_recover().clone()
        }
        fn picker_game_search(
            &self,
            name: &str,
            _query: &str,
            _exclude: &[u32],
        ) -> Result<Vec<(u32, String)>, String> {
            self.searches.lock_recover().push(name.to_owned());
            Ok(vec![(2676230, "FiveM".to_owned())])
        }
    }

    fn test_state() -> AppState {
        AppState::new(Arc::new(FakeApi::with_bots(&["bot1", "bot2"]))).with_version("9.9.9-test")
    }

    async fn call(app: Router, mut request: Request<Body>) -> (StatusCode, serde_json::Value) {
        // Production serve() always supplies ConnectInfo; the tests
        // simulate a direct loopback caller (the open-mode panel)
        // unless a test set its own peer address.
        if request
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .is_none()
        {
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                "127.0.0.1:5000".parse::<std::net::SocketAddr>().unwrap(),
            ));
        }
        // A real HTTP/1.1 request always carries Host; the open-mode
        // guard requires a loopback one (the SSH-tunnel shape).
        if !request.headers().contains_key("host") {
            request
                .headers_mut()
                .insert("host", "localhost:1242".parse().unwrap());
        }
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    fn get(uri: &str) -> Request<Body> {
        Request::builder()
            .method("GET")
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn mutations_503_until_ready_but_reads_and_session_pass() {
        let state = test_state();
        state.set_ready(false);
        let app = router(state.clone());
        let post = Request::builder()
            .method("POST")
            .uri("/Api/Storage/k")
            .header("content-type", "application/json")
            .body(Body::from("1"))
            .unwrap();
        let (status, _) = call(app.clone(), post).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let (status, _) = call(app.clone(), get("/Api/XRF")).await;
        assert_eq!(status, StatusCode::OK);
        let session = Request::builder()
            .method("POST")
            .uri("/Api/Session")
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(app.clone(), session).await;
        assert_eq!(status, StatusCode::OK);
        state.set_ready(true);
        let post = Request::builder()
            .method("POST")
            .uri("/Api/Storage/k")
            .header("content-type", "application/json")
            .body(Body::from("1"))
            .unwrap();
        let (status, json) = call(app, post).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[test]
    fn safe_static_relative_rejects_dotfiles() {
        for bad in [".git/config", ".env", "assets/.hidden.js", "%2egit/config"] {
            assert!(safe_static_relative(bad).is_none(), "{bad}");
        }
        assert!(safe_static_relative("assets/app.js").is_some());
    }

    #[test]
    fn safe_static_relative_rejects_windows_traversal() {
        // Audit-4: the old '/'-only ".." check let every Windows
        // separator/drive form walk out of www.
        for bad in [
            "../config/bot1.json",
            "..\\config\\bot1.json",
            "assets\\..\\..\\config\\bot1.json",
            "%2e%2e%5cconfig%5cbot1.json",
            "%2e%2e/config/bot1.json",
            "C:/config/bot1.json",
            "C:\\config\\bot1.json",
            "C:bot1.json",
            "\\\\host\\share\\bot1.json",
            "index.html:stream",
            ".. /config/bot1.json",
            ".../config/bot1.json",
            "assets/%2e%2e%2fbot1.json",
        ] {
            assert!(safe_static_relative(bad).is_none(), "{bad}");
        }
        assert_eq!(
            safe_static_relative("assets/app.js").unwrap(),
            std::path::PathBuf::from("assets/app.js")
        );
        assert_eq!(
            safe_static_relative("").unwrap(),
            std::path::PathBuf::from("index.html")
        );
        assert_eq!(
            safe_static_relative("./assets/./app.js").unwrap(),
            std::path::PathBuf::from("assets/app.js")
        );
    }

    #[test]
    fn route_casing_normalization_preserves_parameters() {
        assert_eq!(
            normalize_route_path("/API/BOT/Bot1/START").as_deref(),
            Some("/api/bot/Bot1/start")
        );
        assert_eq!(
            normalize_route_path("/Api/Storage/MyKey").as_deref(),
            Some("/api/storage/MyKey")
        );
        assert_eq!(normalize_route_path("/api/bot/bot1/start"), None);
        assert_eq!(normalize_route_path("/some/panel/route"), None);
    }

    #[test]
    fn single_range_parsing() {
        assert_eq!(parse_single_range(Some("bytes=2-5"), 10), Ok(Some((2, 5))));
        assert_eq!(parse_single_range(Some("bytes=8-"), 10), Ok(Some((8, 9))));
        assert_eq!(parse_single_range(Some("bytes=-3"), 10), Ok(Some((7, 9))));
        assert_eq!(parse_single_range(Some("bytes=10-"), 10), Err(()));
        assert_eq!(parse_single_range(Some("bytes=0-1,3-4"), 10), Ok(None));
        assert_eq!(parse_single_range(None, 10), Ok(None));
    }

    #[test]
    fn mapped_ipv6_normalizes_to_ipv4() {
        assert_eq!(
            normalize_ip("::ffff:203.0.113.7".parse().unwrap()),
            "203.0.113.7"
        );
        assert_eq!(normalize_ip("203.0.113.7".parse().unwrap()), "203.0.113.7");
    }

    #[tokio::test]
    async fn storage_persists_across_states_and_casing_works() {
        let dir = std::env::temp_dir().join(format!("xrf-ipc-storage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("storage.json");
        let app = router(test_state().with_storage_path(path.clone()));
        let (status, json) = call(
            app,
            Request::builder()
                .method("POST")
                .uri("/API/STORAGE/MyKey")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"theme":"dark"}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert!(path.is_file());
        // A fresh state (restart) reads it back, key case intact.
        let app = router(test_state().with_storage_path(path));
        let (status, json) = call(app, get("/api/storage/MyKey")).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["Result"]["theme"], "dark");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn inventory_other_context_is_refused_honestly() {
        let app = router(test_state());
        let (status, json) = call(app, get("/api/bot/bot1/inventory/730/2")).await;
        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["Success"], false, "{json}");
        assert!(
            json["Message"]
                .as_str()
                .unwrap_or_default()
                .contains("753/6"),
            "{json}"
        );
    }

    #[test]
    fn origin_scheme_must_match_arrival() {
        let remote: std::net::SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "panel.example".parse().unwrap());
        headers.insert("x-forwarded-host", "panel.example".parse().unwrap());
        headers.insert("x-forwarded-proto", "https".parse().unwrap());
        headers.insert("origin", "http://panel.example".parse().unwrap());
        assert!(!origin_matches_host(&headers, Some(remote)));
        headers.insert("origin", "https://panel.example".parse().unwrap());
        assert!(origin_matches_host(&headers, Some(remote)));
    }

    #[tokio::test]
    async fn pause_malformed_body_is_an_error_not_a_plain_pause() {
        let api = Arc::new(FakeApi::with_bots(&["bot1"]));
        let app = router(AppState::new(api.clone()));
        for body in [
            "{oops",
            "[]",
            "\"permanent\"",
            "{\"Permanent\":\"yes\"}",
            "{\"ResumeInSeconds\":-5}",
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/Api/Bot/bot1/Pause")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let (_, json) = call(app.clone(), request).await;
            assert_eq!(json["Success"], false, "{body}");
        }
        assert!(api.pauses.lock_recover().is_empty());
        // Empty body stays a plain pause; a well-formed body is honored.
        let request = Request::builder()
            .method("POST")
            .uri("/Api/Bot/bot1/Pause")
            .body(Body::empty())
            .unwrap();
        let (_, json) = call(app.clone(), request).await;
        assert_eq!(json["Success"], true);
        let request = Request::builder()
            .method("POST")
            .uri("/Api/Bot/bot1/Pause")
            .header("content-type", "application/json")
            .body(Body::from("{\"permanent\":true,\"resumeInSeconds\":60}"))
            .unwrap();
        let (_, json) = call(app.clone(), request).await;
        assert_eq!(json["Success"], true);
        assert_eq!(
            *api.pauses.lock_recover(),
            vec![("bot1".to_owned(), false, 0), ("bot1".to_owned(), true, 60)]
        );
    }

    #[tokio::test]
    async fn malformed_ws_upgrades_do_not_leak_pending_slots() {
        // Audit-4: 32 malformed unauthenticated upgrades (no
        // Sec-WebSocket-Key/Version, so the extractor rejects them
        // before the handler runs) wedged pending_ws_auth at the
        // cap and the log stream answered 503 forever.
        let state = test_state().with_ipc_password(Some("secret".into()));
        let pending = state.pending_ws_auth.clone();
        let app = router(state);
        for attempt in 0..40 {
            let request = Request::builder()
                .method("GET")
                .uri("/Api/NLog")
                .header("host", "localhost:1242")
                .header("upgrade", "websocket")
                .header("connection", "Upgrade")
                .body(Body::empty())
                .unwrap();
            let (status, _) = call(app.clone(), request).await;
            assert_ne!(status, StatusCode::SERVICE_UNAVAILABLE, "attempt {attempt}");
            assert_eq!(
                pending.load(std::sync::atomic::Ordering::SeqCst),
                0,
                "attempt {attempt} leaked a pending slot"
            );
        }
    }

    #[tokio::test]
    async fn log_ws_upgrade_auth_and_ping_round_trip() {
        // Regression (audit-5 caps): max_write_buffer_size(64 KiB)
        // alone is below tungstenite's default write_buffer_size
        // (128 KiB), so the upgrade task panicked after the 101
        // and dropped the socket with no close frame — the panel
        // log cycled Disconnected/Connecting forever while every
        // malformed-upgrade test still passed. This drives a real
        // upgrade + first-message auth + ping/pong over TCP.
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let state = test_state().with_ipc_password(Some("secret".into()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_listener(listener, state));
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                b"GET /api/nlog HTTP/1.1\r\nHost: localhost:1242\r\n\
                  Upgrade: websocket\r\nConnection: Upgrade\r\n\
                  Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                  Sec-WebSocket-Version: 13\r\n\r\n",
            )
            .await
            .unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                    .await
                    .expect("handshake timed out")
                    .unwrap();
            assert!(n > 0, "socket closed during handshake: {buf:?}");
            buf.extend_from_slice(&chunk[..n]);
        }
        let head = String::from_utf8_lossy(&buf);
        assert!(head.contains("101"), "expected 101 upgrade, got: {head}");
        // Client text frames must be masked. Send auth, then ping;
        // the server answers the ping with a text "pong" only once
        // authenticated and streaming.
        for payload in [
            br#"{"type":"auth","password":"secret"}"#.as_slice(),
            br#"{"type":"ping"}"#.as_slice(),
        ] {
            let mask = [1u8, 2, 3, 4];
            let mut frame = vec![0x81, 0x80 | payload.len() as u8];
            frame.extend_from_slice(&mask);
            frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            stream.write_all(&frame).await.unwrap();
        }
        let mut received = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !received.windows(4).any(|w| w == b"pong") {
            assert!(
                std::time::Instant::now() < deadline,
                "no pong within 5s; received: {received:?}"
            );
            let n =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                    .await
                    .expect("pong read timed out")
                    .unwrap();
            assert!(n > 0, "socket closed before pong; received: {received:?}");
            received.extend_from_slice(&chunk[..n]);
        }
        server.abort();
    }

    #[tokio::test]
    async fn hashed_verify_sheds_under_load_and_banned_ips_get_no_kdf() {
        let hashed =
            xrf_config::crypto::hash(xrf_config::e_hashing_method::PBKDF2, "correct horse");
        let state = test_state()
            .with_ipc_password(Some(hashed))
            .with_ipc_password_format(xrf_config::e_hashing_method::PBKDF2);
        let stored = state.ipc_password_snapshot();
        // Banned IP: refused before any KDF, even with the password.
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.9");
        }
        assert_eq!(
            verify_ipc_password(&state, &stored, "correct horse", "203.0.113.9").await,
            AuthOutcome::Invalid
        );
        // Both KDF permits held: a further guess is shed (not
        // verified, not a ban-counting failure).
        let _permits = state.auth_verify_semaphore.acquire_many(2).await.unwrap();
        assert_eq!(
            verify_ipc_password(&state, &stored, "guess", "198.51.100.4").await,
            AuthOutcome::Shed
        );
        assert!(!state.is_banned("198.51.100.4"));
    }

    // -- Endpoint tests -----------------------------------------------------

    #[tokio::test]
    async fn xrf_get_returns_version_in_envelope() {
        let (status, json) = call(router(test_state()), get("/Api/XRF")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
        assert_eq!(json["Message"], "OK");
        assert_eq!(json["Result"]["Version"], "9.9.9-test");
    }

    #[tokio::test]
    async fn bot_get_single_all_and_unknown() {
        let app = router(test_state());

        let (status, json) = call(app.clone(), get("/Api/Bot/bot1")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
        assert_eq!(json["Result"]["bot1"]["BotName"], "bot1");
        assert_eq!(json["Result"]["bot1"]["Running"], false);

        let (_, json) = call(app.clone(), get("/Api/Bot/XRF")).await;
        assert_eq!(json["Success"], true);
        assert!(json["Result"].get("bot1").is_some());
        assert!(json["Result"].get("bot2").is_some());

        let (_, json) = call(app.clone(), get("/Api/Bot/bot1,bot2")).await;
        assert_eq!(json["Success"], true);
        assert!(json["Result"].get("bot2").is_some());

        // Unknown bot: ASF-style message in a Success=false envelope, HTTP 200.
        let (status, json) = call(app, get("/Api/Bot/nope")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], false);
        assert_eq!(json["Message"], "Couldn't find any bot named nope!");
        assert!(json["Result"].is_null());
    }

    #[tokio::test]
    async fn bot_post_starts_and_delete_deletes() {
        let app = router(test_state());

        let post = Request::builder()
            .method("POST")
            .uri("/Api/Bot/bot1")
            .body(Body::empty())
            .unwrap();
        let (status, json) = call(app.clone(), post).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Result"]["bot1"], true);

        let (_, json) = call(app.clone(), get("/Api/Bot/bot1")).await;
        assert_eq!(json["Result"]["bot1"]["Running"], true);

        // ASF semantics: DELETE removes the bot entirely.
        let delete_req = Request::builder()
            .method("DELETE")
            .uri("/Api/Bot/bot1")
            .body(Body::empty())
            .unwrap();
        let (_, json) = call(app.clone(), delete_req).await;
        assert_eq!(json["Result"]["bot1"], true);

        let (_, json) = call(app.clone(), get("/Api/Bot/bot1")).await;
        assert_eq!(json["Success"], false);

        // ASF semantics: POST with a { botConfig } body creates the bot.
        let body = serde_json::json!({ "botConfig": { "Enabled": true } }).to_string();
        let create_req = Request::builder()
            .method("POST")
            .uri("/Api/Bot/bot3")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let (_, json) = call(app.clone(), create_req).await;
        assert_eq!(json["Result"]["bot3"], true);

        let (_, json) = call(app, get("/Api/Bot/bot3")).await;
        assert_eq!(json["Result"]["bot3"]["Running"], true);
    }

    #[tokio::test]
    async fn malformed_bot_post_does_not_start_the_bot() {
        let app = router(test_state());
        for body in [
            "{not json",
            "[1,2]",
            "{\"botConfig\": \"nope\"}",
            "{\"botConfig\": 42}",
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/Api/Bot/bot1")
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let (_, json) = call(app.clone(), request).await;
            assert_eq!(json["Success"], false, "{body}");
            let (_, json) = call(app.clone(), get("/Api/Bot/bot1")).await;
            assert_eq!(json["Result"]["bot1"]["Running"], false, "{body}");
        }
    }

    #[tokio::test]
    async fn malformed_bgr_post_does_not_wipe_the_queue() {
        let app = router(test_state());
        let post = |body: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri("/Api/Bot/bot1/GamesToRedeemInBackground")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let (_, json) = call(
            app.clone(),
            post(serde_json::json!({
                "gamesToRedeemInBackground": { "AAAAA-BBBBB-CCCCC": "Game" }
            })),
        )
        .await;
        assert_eq!(json["Success"], true, "{json}");
        for body in [
            serde_json::json!({}),
            serde_json::json!({ "gamesToRedeemInBackground": "nope" }),
            serde_json::json!({ "gamesToRedeemInBackground": { "KEY": 42 } }),
            serde_json::json!({ "gamesToRedeemInBackground": { "": "Game" } }),
        ] {
            let (_, json) = call(app.clone(), post(body.clone())).await;
            assert_eq!(json["Success"], false, "{body}");
            let (_, json) = call(app.clone(), get("/Api/Bot/bot1/GamesToRedeemInBackground")).await;
            assert_eq!(
                json["Result"]["bot1"]["UnusedKeys"]["AAAAA-BBBBB-CCCCC"], "Game",
                "queue wiped by {body}"
            );
        }
    }

    #[tokio::test]
    async fn malformed_confirmations_request_handles_nothing() {
        let app = router(test_state());
        let post = |body: serde_json::Value| {
            Request::builder()
                .method("POST")
                .uri("/Api/Bot/bot1/TwoFactorAuthentication/Confirmations")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        // Unparseable creator IDs reject the whole request instead
        // of widening to every confirmation.
        let (_, json) = call(
            app.clone(),
            post(serde_json::json!({ "accept": true, "acceptedCreatorIDs": ["bogus"] })),
        )
        .await;
        assert_eq!(json["Success"], false, "{json}");
        // Missing accept is malformed, not "decline all".
        let (status, _) = call(app.clone(), post(serde_json::json!({}))).await;
        assert_ne!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn open_mode_refuses_remote_and_proxied_callers() {
        let app = router(test_state());
        let mut remote = get("/Api/XRF");
        remote.extensions_mut().insert(axum::extract::ConnectInfo(
            "203.0.113.7:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let (status, _) = call(app.clone(), remote).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let proxied = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("x-forwarded-for", "198.51.100.9")
            .body(Body::empty())
            .unwrap();
        let (status, _) = call(app.clone(), proxied).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Direct loopback still works (SSH tunnel / local panel).
        let (status, json) = call(app, get("/Api/XRF")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[tokio::test]
    async fn command_post_executes_and_rejects_empty() {
        let app = router(test_state());

        let body = serde_json::json!({ "Command": "status XRF" }).to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/Api/Command")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let (status, json) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
        assert_eq!(json["Result"], "executed: status XRF");

        let body = serde_json::json!({ "Command": "" }).to_string();
        let request = Request::builder()
            .method("POST")
            .uri("/Api/Command")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap();
        let (_, json) = call(app, request).await;
        assert_eq!(json["Success"], false);
    }

    #[tokio::test]
    async fn games_search_aggregate_and_multi_answer_empty_without_searching() {
        let api = Arc::new(FakeApi::with_bots(&["bot1", "bot2"]));
        let app = router(AppState::new(api.clone()).with_version("9.9.9-test"));

        // The XRF aggregate: an empty result per bot, and the
        // per-bot search never runs (audit #6, m2).
        let (status, json) = call(app.clone(), get("/Api/Bot/XRF/GamesSearch?q=FiveM")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
        assert_eq!(json["Result"]["bot1"], serde_json::json!([]));
        assert_eq!(json["Result"]["bot2"], serde_json::json!([]));

        // A multi-bot list behaves the same.
        let (_, json) = call(app.clone(), get("/Api/Bot/bot1,bot2/GamesSearch?q=FiveM")).await;
        assert_eq!(json["Result"]["bot1"], serde_json::json!([]));
        assert_eq!(json["Result"]["bot2"], serde_json::json!([]));
        assert!(api.searches.lock_recover().is_empty());

        // A single bot searches normally.
        let (_, json) = call(app, get("/Api/Bot/bot1/GamesSearch?q=FiveM")).await;
        assert_eq!(json["Result"]["bot1"][0]["AppID"], 2676230);
        assert_eq!(json["Result"]["bot1"][0]["Name"], "FiveM");
        assert_eq!(api.searches.lock_recover().as_slice(), ["bot1"]);
    }

    #[tokio::test]
    async fn swagger_document_is_valid_openapi() {
        let (status, json) = call(router(test_state()), get("/swagger/XRF/swagger.json")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(json["openapi"].as_str().unwrap().starts_with("3."));
        for path in [
            "/Api/XRF",
            "/Api/Bot/{botNames}",
            "/Api/Bot/{botNames}/GamesSearch",
            "/Api/Command",
        ] {
            assert!(json["paths"].get(path).is_some(), "missing path {path}");
        }
    }

    #[tokio::test]
    async fn unknown_route_is_404() {
        let (status, _) = call(router(test_state()), get("/Api/Nope")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // -- Authentication tests ----------------------------------------------

    #[tokio::test]
    async fn open_mode_needs_no_header() {
        let (status, json) = call(router(test_state()), get("/Api/XRF")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[tokio::test]
    async fn protected_mode_rejects_wrong_and_missing_password() {
        let state = test_state().with_ipc_password(Some("s3cret".into()));
        let app = router(state);

        // No header at all.
        let (status, json) = call(app.clone(), get("/Api/XRF")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(json["Success"], false);

        // Wrong password.
        let request = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("Authentication", "wrong")
            .body(Body::empty())
            .unwrap();
        let (status, json) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(json["Success"], false);

        // Correct password passes.
        let request = Request::builder()
            .method("GET")
            .uri("/Api/XRF")
            .header("Authentication", "s3cret")
            .body(Body::empty())
            .unwrap();
        let (status, json) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);

        // Swagger stays reachable without a password, as in ASF.
        let (status, _) = call(app, get("/swagger/XRF/swagger.json")).await;
        assert_eq!(status, StatusCode::OK);
    }
    // -- IPC password hot-swap tests ---------------------------------------

    fn get_with_auth(uri: &str, password: Option<&str>) -> Request<Body> {
        let mut builder = Request::builder().method("GET").uri(uri);
        if let Some(password) = password {
            builder = builder.header("Authentication", password);
        }
        builder.body(Body::empty()).unwrap()
    }

    fn save_global_config(password: Option<&str>, format: u8, auth: Option<&str>) -> Request<Body> {
        let body = serde_json::json!({
            "GlobalConfig": { "IPCPassword": password, "IPCPasswordFormat": format }
        })
        .to_string();
        let mut builder = Request::builder()
            .method("POST")
            .uri("/Api/XRF")
            .header("content-type", "application/json");
        if let Some(auth) = auth {
            builder = builder.header("Authentication", auth);
        }
        builder.body(Body::from(body)).unwrap()
    }

    #[tokio::test]
    async fn ipc_password_change_applies_without_restart() {
        let state = test_state().with_ipc_password(Some("old-pass".into()));
        let app = router(state);

        // The save itself authenticates under the OLD password: the
        // new one does not work yet.
        let (status, _) = call(
            app.clone(),
            save_global_config(Some("new-pass"), 0, Some("new-pass")),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, json) = call(
            app.clone(),
            save_global_config(Some("new-pass"), 0, Some("old-pass")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);

        // Immediately after the save, old is rejected and new works.
        let (status, _) = call(app.clone(), get_with_auth("/Api/XRF", Some("old-pass"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, json) = call(app, get_with_auth("/Api/XRF", Some("new-pass"))).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Success"], true);
    }

    #[tokio::test]
    async fn unchanged_password_save_is_noop_and_keeps_bans() {
        let state = test_state().with_ipc_password(Some("same-pass".into()));
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.7");
        }
        assert!(state.is_banned("203.0.113.7"));
        let app = router(state.clone());

        let (status, _) = call(
            app.clone(),
            save_global_config(Some("same-pass"), 0, Some("same-pass")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // No change: bans survive, password keeps working.
        assert!(state.is_banned("203.0.113.7"));
        let (status, _) = call(app, get_with_auth("/Api/XRF", Some("same-pass"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn password_change_clears_failed_auth_bans() {
        let state = test_state().with_ipc_password(Some("old-pass".into()));
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.7");
        }
        assert!(state.is_banned("203.0.113.7"));
        let app = router(state.clone());

        let (status, _) = call(
            app,
            save_global_config(Some("new-pass"), 0, Some("old-pass")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(!state.is_banned("203.0.113.7"));
    }

    #[tokio::test]
    async fn clearing_and_setting_password_hot_applies() {
        // Start protected, clear to open mode.
        let state = test_state().with_ipc_password(Some("old-pass".into()));
        let app = router(state);
        let (status, _) = call(app.clone(), save_global_config(None, 0, Some("old-pass"))).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(app.clone(), get_with_auth("/Api/XRF", None)).await;
        assert_eq!(status, StatusCode::OK);

        // Set a password from open mode; it applies at once.
        let (status, _) = call(app.clone(), save_global_config(Some("set-pass"), 0, None)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(app.clone(), get_with_auth("/Api/XRF", None)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(app, get_with_auth("/Api/XRF", Some("set-pass"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn failed_global_save_keeps_live_password() {
        let api = Arc::new(FakeApi::with_bots(&["bot1"]));
        *api.save_global_fails.lock_recover() = true;
        let state = AppState::new(api)
            .with_version("9.9.9-test")
            .with_ipc_password(Some("old-pass".into()));
        let app = router(state);

        let (_, json) = call(
            app.clone(),
            save_global_config(Some("new-pass"), 0, Some("old-pass")),
        )
        .await;
        assert_eq!(json["Success"], false);
        let (status, _) = call(app.clone(), get_with_auth("/Api/XRF", Some("new-pass"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(app, get_with_auth("/Api/XRF", Some("old-pass"))).await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn hashed_format_password_hot_applies() {
        // Stored form is the PBKDF2 hash (format 2), as the real
        // handler reports it after hashing the panel-submitted plain
        // value; auth verifies the presented plain password.
        let stored = xrf_config::crypto::hash(2, "new-pass");
        let state = test_state().with_ipc_password(Some("old-pass".into()));
        let app = router(state);

        let (status, _) = call(
            app.clone(),
            save_global_config(Some(&stored), 2, Some("old-pass")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(app.clone(), get_with_auth("/Api/XRF", Some("old-pass"))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _) = call(app, get_with_auth("/Api/XRF", Some("new-pass"))).await;
        assert_eq!(status, StatusCode::OK);
    }
    #[test]
    fn audit5_xff_must_be_a_real_ip() {
        let mut headers = axum::http::HeaderMap::new();
        let proxied: Option<std::net::SocketAddr> = Some("127.0.0.1:8080".parse().unwrap());
        for bad in ["not-an-ip", "198.51.100.9:5000", "evil.example", ""] {
            headers.insert("x-forwarded-for", bad.parse().unwrap());
            assert_eq!(AppState::client_ip(&headers, proxied), "127.0.0.1", "{bad}");
        }
        headers.insert("x-forwarded-for", "2001:db8::1".parse().unwrap());
        assert_eq!(AppState::client_ip(&headers, proxied), "2001:db8::1");
    }

    #[test]
    fn audit5_ws_auth_message_is_capped() {
        let huge = "x".repeat(MAX_WS_MESSAGE_BYTES + 1);
        assert_eq!(parse_ws_auth_message(&huge), None);
    }

    #[test]
    fn audit5_multi_bot_partial_apply_reports_both_halves() {
        let state = test_state();
        let envelope = bot_action(&state, "bot1,bot2", |_, name| {
            if name == "bot1" {
                Ok(true)
            } else {
                Err("boom".to_owned())
            }
        });
        let json = envelope.1 .0;
        assert_eq!(json["Success"], false);
        assert_eq!(json["Result"]["bot1"], true);
        assert!(json["Message"].as_str().unwrap().contains("bot2: boom"));
    }

    #[tokio::test]
    async fn audit5_xrf_aggregate_config_cannot_carry_steam_login() {
        // One config body for all bots must not stamp one
        // SteamLogin onto every bot (partial-apply hijack).
        let app = router(test_state());
        let request = Request::builder()
            .method("POST")
            .uri("/Api/Bot/XRF")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"botConfig": {"SteamLogin": "victim", "Enabled": true}})
                    .to_string(),
            ))
            .unwrap();
        let (_, json) = call(app, request).await;
        assert_eq!(json["Success"], false);
        assert!(json["Message"].as_str().unwrap().contains("multiple bots"));
    }

    #[test]
    fn multi_bot_config_guard_covers_secrets_beyond_steam_login() {
        // Real, empty and null secret values would stamp or
        // clear the same credential on every bot.
        for (config, field) in [
            (serde_json::json!({"SteamPassword": "pw"}), "SteamPassword"),
            (serde_json::json!({"SteamPassword": ""}), "SteamPassword"),
            (
                serde_json::json!({"SteamParentalCode": "1234"}),
                "SteamParentalCode",
            ),
            (
                serde_json::json!({"SteamTradeToken": null}),
                "SteamTradeToken",
            ),
            (
                serde_json::json!({"WebProxyPassword": "pw"}),
                "WebProxyPassword",
            ),
            (
                serde_json::json!({"WebProxyUsername": "user"}),
                "WebProxyUsername",
            ),
            (
                serde_json::json!({"WebProxy": "http://user:pass@proxy.example:8080"}),
                "WebProxy",
            ),
            (serde_json::json!({"SteamLogin": ""}), "SteamLogin"),
            (serde_json::json!({"steamlogin": "victim"}), "SteamLogin"),
        ] {
            assert_eq!(
                multi_bot_config_forbidden_field(&config),
                Some(field),
                "{config}"
            );
        }
        // Masked secrets, a preserving null password, a bare or
        // masked-userinfo proxy and ordinary fields mass-edit fine.
        for config in [
            serde_json::json!({"SteamPassword": MASKED_SECRET_PLACEHOLDER}),
            serde_json::json!({"SteamPassword": null, "SteamLogin": null}),
            serde_json::json!({"SteamTradeToken": MASKED_SECRET_PLACEHOLDER}),
            serde_json::json!({"WebProxy": "http://proxy.example:8080"}),
            serde_json::json!({
                "WebProxy": format!("http://{MASKED_SECRET_PLACEHOLDER}@proxy.example:8080")
            }),
            serde_json::json!({"Enabled": true, "GamesPlayedWhileIdle": [730]}),
        ] {
            assert_eq!(multi_bot_config_forbidden_field(&config), None, "{config}");
        }
    }

    #[tokio::test]
    async fn audit5_swagger_forwarded_headers_only_from_loopback_proxy() {
        // Direct remote caller: forwarded proto/host are ignored.
        // (Password mode: the proxied-panel shape. In open mode
        // the swagger guard refuses relayed/remote callers
        // entirely — see audit7_swagger_guard.)
        let app = router(test_state().with_ipc_password(Some("secret".into())));
        let mut request = get("/swagger/XRF/swagger.json");
        request
            .headers_mut()
            .insert("x-forwarded-host", "evil.example".parse().unwrap());
        request
            .headers_mut()
            .insert("x-forwarded-proto", "https".parse().unwrap());
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            "203.0.113.7:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let (_, json) = call(app.clone(), request).await;
        assert_eq!(json["servers"][0]["url"], "http://localhost:1242");
        // Loopback proxy: validated forwarded values count.
        let mut request = get("/swagger/XRF/swagger.json");
        request
            .headers_mut()
            .insert("x-forwarded-host", "panel.example".parse().unwrap());
        request
            .headers_mut()
            .insert("x-forwarded-proto", "https".parse().unwrap());
        let (_, json) = call(app, request).await;
        assert_eq!(json["servers"][0]["url"], "https://panel.example");
    }

    #[tokio::test]
    async fn audit7_swagger_guard_open_mode_and_bans() {
        // Open mode: loopback panel shape still bootstraps...
        let app = router(test_state());
        let (status, _) = call(app.clone(), get("/swagger/XRF/swagger.json")).await;
        assert_eq!(status, StatusCode::OK);
        // ...but a remote peer (password removed at runtime while
        // bound wide, or a relay) no longer reads the schema.
        let mut request = get("/swagger/XRF/swagger.json");
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            "203.0.113.7:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let (status, _) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Relayed through a proxy in open mode: refused like /Api/*.
        let mut request = get("/swagger/XRF/swagger.json");
        request
            .headers_mut()
            .insert("x-forwarded-for", "203.0.113.7".parse().unwrap());
        let (status, _) = call(app, request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Password mode: panel bootstrap stays unauthenticated,
        // but a banned IP gets nothing. HealthCheck stays public
        // even for the banned IP (decision: monitors need it, it
        // reveals only "Healthy").
        let state = test_state().with_ipc_password(Some("secret".into()));
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.7");
        }
        let app = router(state);
        let (status, _) = call(app.clone(), get("/swagger/XRF/swagger.json")).await;
        assert_eq!(status, StatusCode::OK, "loopback bootstrap unaffected");
        let mut request = get("/swagger/XRF/swagger.json");
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            "203.0.113.7:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let (status, _) = call(app.clone(), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "banned IP refused");
        let mut request = get("/HealthCheck");
        request.extensions_mut().insert(axum::extract::ConnectInfo(
            "203.0.113.7:5000".parse::<std::net::SocketAddr>().unwrap(),
        ));
        let (status, json) = call(app, request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json["Result"]["StatusText"], "Healthy");
    }

    #[tokio::test]
    async fn audit7_hsts_only_for_proxied_https_non_loopback() {
        let app = router(test_state());
        let probe = |pairs: &[(&str, &str)], peer: &str| {
            let mut request = Request::builder()
                .method("GET")
                .uri("/HealthCheck")
                .body(Body::empty())
                .unwrap();
            for (k, v) in pairs {
                request.headers_mut().insert(
                    axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                    v.parse().unwrap(),
                );
            }
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                peer.parse::<std::net::SocketAddr>().unwrap(),
            ));
            request
        };
        // Public https panel via the loopback proxy: HSTS.
        let response = app
            .clone()
            .oneshot(probe(
                &[
                    ("host", "panel.example"),
                    ("x-forwarded-proto", "https"),
                    ("x-forwarded-host", "panel.example"),
                ],
                "127.0.0.1:8080",
            ))
            .await
            .unwrap();
        assert_eq!(
            response.headers()["strict-transport-security"],
            "max-age=31536000"
        );
        // Plain http tunnel shape: no HSTS (would poison localhost).
        let response = app
            .clone()
            .oneshot(probe(&[("host", "localhost:1242")], "127.0.0.1:5000"))
            .await
            .unwrap();
        assert!(!response.headers().contains_key("strict-transport-security"));
        // https to a loopback host: still no HSTS.
        let response = app
            .clone()
            .oneshot(probe(
                &[
                    ("host", "localhost:1242"),
                    ("x-forwarded-proto", "https"),
                    ("x-forwarded-host", "localhost:1242"),
                ],
                "127.0.0.1:8080",
            ))
            .await
            .unwrap();
        assert!(!response.headers().contains_key("strict-transport-security"));
        // A direct remote caller cannot vouch for its own scheme.
        let response = app
            .oneshot(probe(
                &[
                    ("host", "panel.example"),
                    ("x-forwarded-proto", "https"),
                    ("x-forwarded-host", "panel.example"),
                ],
                "203.0.113.7:5000",
            ))
            .await
            .unwrap();
        assert!(!response.headers().contains_key("strict-transport-security"));
    }

    #[test]
    fn audit7_bind_override_never_widens_exposure() {
        // Defaults unchanged.
        assert_eq!(resolve_ipc_bind_addr(true, None).unwrap(), "0.0.0.0:1242");
        assert_eq!(
            resolve_ipc_bind_addr(false, None).unwrap(),
            "127.0.0.1:1242"
        );
        assert_eq!(
            resolve_ipc_bind_addr(true, Some("  ")).unwrap(),
            "0.0.0.0:1242"
        );
        // Proxy-only deployment: pin loopback even with a password.
        assert_eq!(
            resolve_ipc_bind_addr(true, Some("127.0.0.1:1242")).unwrap(),
            "127.0.0.1:1242"
        );
        assert_eq!(
            resolve_ipc_bind_addr(false, Some("[::1]:1242")).unwrap(),
            "[::1]:1242"
        );
        // Never wider than the password rule; never silent.
        assert!(resolve_ipc_bind_addr(false, Some("0.0.0.0:1242")).is_err());
        assert!(resolve_ipc_bind_addr(false, Some("192.168.1.5:1242")).is_err());
        assert!(resolve_ipc_bind_addr(true, Some("panel.example:1242")).is_err());
        assert!(resolve_ipc_bind_addr(true, Some("127.0.0.1")).is_err());
    }

    #[test]
    fn audit7_wiki_main_extraction_cannot_panic() {
        // Closing tag before the opening one used to slice
        // start..end+7 with start > end and panic the task.
        assert_eq!(extract_main_content("</main><main>late"), None);
        assert_eq!(extract_main_content("<p>no main</p>"), None);
        assert_eq!(
            extract_main_content("pre<main class=\"x\">body</main>post").as_deref(),
            Some("<main class=\"x\">body</main>")
        );
        // A stray earlier close does not hide a later real pair.
        assert_eq!(
            extract_main_content("</main><main>real</main>").as_deref(),
            Some("<main>real</main>")
        );
    }

    #[test]
    fn audit7_ws_authorization_tracks_rotation_and_ban() {
        let state = test_state().with_ipc_password(Some("old".into()));
        let epoch = state.auth_epoch();
        assert!(ws_stream_still_authorized(&state, "203.0.113.7", epoch));
        // Unchanged save: no eviction.
        assert!(!state.set_ipc_password(Some("old".into()), 0));
        assert!(ws_stream_still_authorized(&state, "203.0.113.7", epoch));
        // Rotation evicts streams from the old epoch...
        assert!(state.set_ipc_password(Some("new".into()), 0));
        assert!(!ws_stream_still_authorized(&state, "203.0.113.7", epoch));
        // ...and so does removing the password entirely.
        let epoch = state.auth_epoch();
        assert!(state.set_ipc_password(None, 0));
        assert!(!ws_stream_still_authorized(&state, "203.0.113.7", epoch));
        // A ban accrued after connect evicts too.
        let epoch = state.auth_epoch();
        for _ in 0..5 {
            state.note_failed_auth("203.0.113.7");
        }
        assert!(!ws_stream_still_authorized(&state, "203.0.113.7", epoch));
        assert!(ws_stream_still_authorized(&state, "198.51.100.9", epoch));
    }

    /// Drive a real log-WS upgrade + first-message auth + ping,
    /// returning the connected stream and server task.
    async fn connect_authenticated_log_ws(
        state: AppState,
    ) -> (
        tokio::net::TcpStream,
        tokio::task::JoinHandle<std::io::Result<()>>,
    ) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_listener(listener, state));
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(
                b"GET /api/nlog HTTP/1.1\r\nHost: localhost:1242\r\n\
                  Upgrade: websocket\r\nConnection: Upgrade\r\n\
                  Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
                  Sec-WebSocket-Version: 13\r\n\r\n",
            )
            .await
            .unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
            let n =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                    .await
                    .expect("handshake timed out")
                    .unwrap();
            assert!(n > 0, "socket closed during handshake: {buf:?}");
            buf.extend_from_slice(&chunk[..n]);
        }
        assert!(
            String::from_utf8_lossy(&buf).contains("101"),
            "expected 101 upgrade"
        );
        for payload in [
            br#"{"type":"auth","password":"secret"}"#.as_slice(),
            br#"{"type":"ping"}"#.as_slice(),
        ] {
            let mask = [1u8, 2, 3, 4];
            let mut frame = vec![0x81, 0x80 | payload.len() as u8];
            frame.extend_from_slice(&mask);
            frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            stream.write_all(&frame).await.unwrap();
        }
        let mut received = Vec::new();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !received.windows(4).any(|w| w == b"pong") {
            assert!(
                std::time::Instant::now() < deadline,
                "no pong within 5s; received: {received:?}"
            );
            let n =
                tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                    .await
                    .expect("pong read timed out")
                    .unwrap();
            assert!(n > 0, "socket closed before pong; received: {received:?}");
            received.extend_from_slice(&chunk[..n]);
        }
        (stream, server)
    }

    /// Assert the server closes the stream (close frame or EOF)
    /// within a few revalidation ticks.
    async fn assert_log_ws_closed(stream: &mut tokio::net::TcpStream) {
        use tokio::io::AsyncReadExt;
        let mut chunk = [0u8; 4096];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "log stream still open 5s after eviction trigger"
            );
            match tokio::time::timeout(std::time::Duration::from_secs(5), stream.read(&mut chunk))
                .await
            {
                Ok(Ok(0)) => return, // EOF
                Ok(Ok(n)) => {
                    // Server close frame: FIN + opcode 0x8.
                    if chunk[..n].iter().any(|b| *b == 0x88) {
                        return;
                    }
                }
                Ok(Err(_)) => return,
                Err(_) => panic!("log stream still open 5s after eviction trigger"),
            }
        }
    }

    #[tokio::test]
    async fn audit7_log_ws_disconnects_on_password_rotation() {
        let state = test_state().with_ipc_password(Some("secret".into()));
        let (mut stream, server) = connect_authenticated_log_ws(state.clone()).await;
        // Rotate: the stream authenticated with "secret" must be
        // evicted even though it never re-authenticates.
        assert!(state.set_ipc_password(Some("rotated".into()), 0));
        assert_log_ws_closed(&mut stream).await;
        server.abort();
    }

    #[tokio::test]
    async fn audit7_log_ws_disconnects_on_ip_ban() {
        let state = test_state().with_ipc_password(Some("secret".into()));
        let (mut stream, server) = connect_authenticated_log_ws(state.clone()).await;
        // The stream's IP (127.0.0.1) accrues a ban through
        // other requests: the established stream is evicted too.
        for _ in 0..5 {
            state.note_failed_auth("127.0.0.1");
        }
        assert_log_ws_closed(&mut stream).await;
        server.abort();
    }
}

#[cfg(test)]
mod percent_decode_tests {
    use super::percent_decode;

    #[test]
    fn decodes_panel_escaped_passwords() {
        // encodeURIComponent output for passwords with special chars.
        assert_eq!(percent_decode("p%40ss%23word"), "p@ss#word");
        assert_eq!(percent_decode("a%26b%3Dc"), "a&b=c");
        assert_eq!(percent_decode("with%20space"), "with space");
        assert_eq!(percent_decode("plus+sign"), "plus sign");
        assert_eq!(percent_decode("100%25"), "100%");
        assert_eq!(percent_decode("%2B"), "+");
    }

    #[test]
    fn invalid_escapes_pass_through() {
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("trail%"), "trail%");
        assert_eq!(percent_decode("short%4"), "short%4");
        assert_eq!(percent_decode("plain"), "plain");
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    #[test]
    fn ws_auth_message_shapes() {
        assert_eq!(parse_ws_auth_message("secret").as_deref(), Some("secret"));
        assert_eq!(
            parse_ws_auth_message(r#"{"password":"secret"}"#).as_deref(),
            Some("secret")
        );
        assert_eq!(
            parse_ws_auth_message(r#"{"type":"auth","Authentication":"secret"}"#).as_deref(),
            Some("secret")
        );
        assert_eq!(parse_ws_auth_message(r#"{"type":"ping"}"#), None);
        assert_eq!(parse_ws_auth_message("  "), None);
    }
}
