//! Configuration and databases.
//!
//! Contract (see docs/architecture.md): the JSON shapes are the
//! established config format, field for field. Unknown fields are
//! preserved in `extra` so a config written by another version
//! survives a round-trip through this crate, and every known field
//! is optional with its established default, so old configs keep
//! loading.
//!
//! Representation choices, mirroring how System.Text.Json sees the
//! original types:
//! - Enums serialize as numbers, so enum-typed fields are plain
//!   integer aliases here (see the `e_*` constant modules for the
//!   named values). This also means a value written by a newer
//!   version never fails to parse.
//! - `Guid` and `DateTime` fields are carried as their JSON string
//!   forms (the `Guid` converter writes a plain string; STJ writes
//!   DateTime as ISO 8601), so no extra dependencies are needed.
//! - Sets serialize as JSON arrays → `BTreeSet`; dictionaries with
//!   integer keys serialize with string keys → `BTreeMap`
//!   (serde_json maps integer keys to/from strings exactly like
//!   STJ).
//! - Fields equal to their default may be omitted when *saving*
//!   elsewhere (the `ShouldSerialize*` methods); this crate always
//!   writes the full shape. Missing and default-valued fields read
//!   identically, so files stay interchangeable in both directions.
//!
//! Deliberately not modelled (see the crate report / module docs):
//! the computed `WebProxy` object (the JSON field `WebProxy` is the
//! proxy *text*, modelled as `web_proxy_text`) and the internal
//! `Is*Set`/`Saving` bookkeeping flags, which never appear in JSON.

pub mod crypto;
pub mod database;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Poison-recovering lock helpers (audit batch 3 #14): a panic while
/// holding a lock must not wedge every later user of that lock for the
/// process lifetime. Payloads here are plain data (maps, configs,
/// session state) whose invariants survive a panicking writer well
/// enough that recovering beats permanent failure.
pub trait MutexExt<T> {
    fn lock_recover(&self) -> std::sync::MutexGuard<'_, T>;
    /// `Some(lock_recover())`: drop-in for `.lock().ok()` chains.
    fn lock_some(&self) -> Option<std::sync::MutexGuard<'_, T>> {
        Some(self.lock_recover())
    }
}
impl<T> MutexExt<T> for std::sync::Mutex<T> {
    fn lock_recover(&self) -> std::sync::MutexGuard<'_, T> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}
pub trait RwLockExt<T> {
    fn read_recover(&self) -> std::sync::RwLockReadGuard<'_, T>;
    fn write_recover(&self) -> std::sync::RwLockWriteGuard<'_, T>;
}
impl<T> RwLockExt<T> for std::sync::RwLock<T> {
    fn read_recover(&self) -> std::sync::RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(|e| e.into_inner())
    }
    fn write_recover(&self) -> std::sync::RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(|e| e.into_inner())
    }
}

/// Read a whole file with a hard size cap (audit batch 3 #5): config,
/// database, token and maFile reads must never allocate unboundedly on
/// a corrupt/hostile file. Oversize is `InvalidData`, distinct from
/// `NotFound` so callers keep their missing-file semantics.
pub fn read_capped(path: &std::path::Path, cap: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(cap + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > cap {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file {} exceeds {cap} byte cap", path.display()),
        ));
    }
    Ok(buf)
}

pub fn read_string_capped(path: &std::path::Path, cap: u64) -> std::io::Result<String> {
    let bytes = read_capped(path, cap)?;
    String::from_utf8(bytes).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Cap for bot/global config and database JSON documents.
pub const MAX_CONFIG_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// Cap for token / maFile JSON documents.
pub const MAX_SECRET_FILE_BYTES: u64 = 1024 * 1024;

pub type ExtraFields = BTreeMap<String, serde_json::Value>;

/// Atomically replace `path` with `contents`: write a uniquely named
/// temp file in the same directory, fsync it, rename over the target,
/// then fsync the directory. A crash or power loss therefore leaves
/// either the whole old file or the whole new one — never a torn
/// config/database that the next load would have to discard (which,
/// for XRF.json, would silently drop the IPC password). The temp
/// name is unique per writer (pid + process counter + timestamp), so
/// concurrent saves of the same file cannot tear each other either;
/// the last rename wins with a complete document.
pub fn atomic_write(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".to_owned());
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Unpredictable suffix: pid+counter+timestamp alone let a
    // local attacker pre-create/symlink the expected temp name
    // (create_new already refuses to follow it, but the save
    // then fails — a cheap local DoS on config writes).
    let random_suffix = crate::crypto::os_random_bytes(8)
        .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())
        .unwrap_or_else(|| format!("{nanos:x}"));
    let tmp_name = format!(
        ".{file_name}.tmp.{}.{seq}.{random_suffix}",
        std::process::id()
    );
    let tmp = match dir {
        Some(dir) => dir.join(&tmp_name),
        None => std::path::PathBuf::from(&tmp_name),
    };
    let result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // New config/database files hold secrets: private by
            // default instead of umask-default world-readable.
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        // Config/database files hold secrets (passwords, refresh
        // tokens, maFile data): the result is always owner-only.
        // An existing target mode is preserved only within that
        // bound — a config created world-readable by an older
        // version or another tool tightens to 0600 on its next
        // save instead of staying exposed forever.
        #[cfg(unix)]
        if let Ok(metadata) = std::fs::metadata(path) {
            use std::os::unix::fs::PermissionsExt;
            let mode = metadata.permissions().mode() & 0o600;
            let mode = if mode == 0 { 0o600 } else { mode };
            let _ = file.set_permissions(std::fs::Permissions::from_mode(mode));
        }
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        // Persist the rename itself (best effort on non-Unix).
        #[cfg(unix)]
        if let Some(dir) = dir {
            if let Ok(dir_file) = std::fs::File::open(dir) {
                let _ = dir_file.sync_all();
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Whether a config-directory file name holds secrets and must be
/// owner-only: bot/global configs (`*.json`), databases (`*.db`),
/// session tokens (`*.tokens.json`, covered by `*.json`) and mobile
/// authenticators (`*.maFile`), plus backup copies of any of those
/// (`Friday.json.bak`, `Friday.db.old`, `Friday.maFile~`) and atomic
/// -write temp files. `AppID.json` is the shared public app-name
/// cache and is deliberately left alone.
fn is_secret_config_file(name: &str) -> bool {
    if name.eq_ignore_ascii_case("AppID.json") {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    // Atomic-write temp files carry the full secret document.
    if lower.starts_with('.') && lower.contains(".tmp.") {
        return true;
    }
    let mut base = lower.as_str();
    for suffix in [".bak", ".backup", ".old", "~"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            base = stripped;
            break;
        }
    }
    base.ends_with(".json") || base.ends_with(".db") || base.ends_with(".mafile")
}

/// Remove crash-stranded atomic-write/rename temp files from
/// `dir` (and its `panel` subdir): they carry full secret
/// documents and otherwise sit there forever. Only regular files
/// (never symlinks) older than `max_age` are removed, so a
/// concurrently running instance's in-flight save is untouched.
/// Returns how many were removed.
pub fn cleanup_stale_atomic_temps(dir: &std::path::Path, max_age: std::time::Duration) -> usize {
    fn sweep(dir: &std::path::Path, max_age: std::time::Duration) -> usize {
        let mut removed = 0;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return 0;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !(lower.starts_with('.') && lower.contains(".tmp.")) {
                continue;
            }
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            let stale = metadata
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age >= max_age);
            if stale && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
    sweep(dir, max_age) + sweep(&dir.join("panel"), max_age)
}

/// Outcome of [`tighten_config_permissions`]: how many files were
/// tightened, and the paths that could not be (for the caller to log
/// — paths only, never contents).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TightenReport {
    pub tightened: usize,
    pub failed: Vec<std::path::PathBuf>,
}

/// Startup enforcement of owner-only permissions (0600) on every
/// secret-bearing file in the config directory. Saves already write
/// 0600 (see [`atomic_write`]), but files created by an older
/// version, copied in by hand, restored from a backup or dropped in
/// as a `.maFile` could sit world-readable indefinitely — and a
/// bot that never saves would never tighten them. Group/other bits
/// are stripped; owner bits are preserved within 0600 (a read-only
/// 0400 config stays read-only). Symlinks are never followed: a
/// link planted in the config dir must not chmod its target.
/// No-op on non-Unix platforms.
pub fn tighten_config_permissions(dir: &std::path::Path) -> TightenReport {
    let mut report = TightenReport::default();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(entries) = std::fs::read_dir(dir) else {
            return report;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !is_secret_config_file(name) {
                continue;
            }
            // symlink_metadata: inspect the link itself, not its target.
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            let mode = metadata.permissions().mode() & 0o777;
            if mode & 0o077 == 0 {
                continue;
            }
            let tightened_mode = {
                let owner = mode & 0o600;
                if owner == 0 {
                    0o600
                } else {
                    owner
                }
            };
            match std::fs::set_permissions(&path, std::fs::Permissions::from_mode(tightened_mode)) {
                Ok(()) => report.tightened += 1,
                Err(_) => report.failed.push(path),
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    report
}

// ---------------------------------------------------------------------------
// Enum value tables (enums serialize as numbers). The SteamKit2 ones
// (ProtocolTypes, EPersonaState, EPersonaStateFlag, EGamingDeviceType,
// EUIMode) were read off the SteamKit2 4.0.0-beta.2 assembly.
// ---------------------------------------------------------------------------

/// `EHashingMethod : byte` — `GlobalConfig.IPCPasswordFormat`.
pub type EHashingMethod = u8;
pub mod e_hashing_method {
    pub const PLAIN_TEXT: super::EHashingMethod = 0;
    pub const S_CRYPT: super::EHashingMethod = 1;
    pub const PBKDF2: super::EHashingMethod = 2;
}

/// `ECryptoMethod : byte` — `BotConfig.PasswordFormat`.
pub type ECryptoMethod = u8;
pub mod e_crypto_method {
    pub const PLAIN_TEXT: super::ECryptoMethod = 0;
    pub const AES: super::ECryptoMethod = 1;
    pub const PROTECTED_DATA_FOR_CURRENT_USER: super::ECryptoMethod = 2;
    pub const ENVIRONMENT_VARIABLE: super::ECryptoMethod = 3;
    pub const FILE: super::ECryptoMethod = 4;
}

/// `EOptimizationMode : byte` — `GlobalConfig.OptimizationMode`.
pub type EOptimizationMode = u8;
pub mod e_optimization_mode {
    pub const MAX_PERFORMANCE: super::EOptimizationMode = 0;
    pub const MIN_MEMORY_USAGE: super::EOptimizationMode = 1;
}

/// `EPluginsUpdateMode : byte` — `GlobalConfig.PluginsUpdateMode`.
pub type EPluginsUpdateMode = u8;
pub mod e_plugins_update_mode {
    pub const WHITELIST: super::EPluginsUpdateMode = 0;
    pub const BLACKLIST: super::EPluginsUpdateMode = 1;
}

/// `EUpdateChannel : byte` — `GlobalConfig.UpdateChannel`.
pub type EUpdateChannel = u8;
pub mod e_update_channel {
    pub const NONE: super::EUpdateChannel = 0;
    pub const STABLE: super::EUpdateChannel = 1;
    pub const PRE_RELEASE: super::EUpdateChannel = 2;
}

/// SteamKit2 `ProtocolTypes : int` (flags) — `GlobalConfig.SteamProtocols`.
pub type ProtocolTypes = i32;
pub mod protocol_types {
    pub const TCP: super::ProtocolTypes = 1;
    pub const UDP: super::ProtocolTypes = 2;
    pub const WEB_SOCKET: super::ProtocolTypes = 4;
    pub const ALL: super::ProtocolTypes = 7;
}

/// `EAssetType : byte` — the `*Types` sets in `BotConfig`.
pub type EAssetType = u8;
pub mod e_asset_type {
    pub const UNKNOWN: super::EAssetType = 0;
    pub const BOOSTER_PACK: super::EAssetType = 1;
    pub const EMOTICON: super::EAssetType = 2;
    pub const FOIL_TRADING_CARD: super::EAssetType = 3;
    pub const PROFILE_BACKGROUND: super::EAssetType = 4;
    pub const TRADING_CARD: super::EAssetType = 5;
    pub const STEAM_GEMS: super::EAssetType = 6;
    pub const SALE_ITEM: super::EAssetType = 7;
    pub const CONSUMABLE: super::EAssetType = 8;
    pub const PROFILE_MODIFIER: super::EAssetType = 9;
    pub const STICKER: super::EAssetType = 10;
    pub const CHAT_EFFECT: super::EAssetType = 11;
    pub const MINI_PROFILE_BACKGROUND: super::EAssetType = 12;
    pub const AVATAR_PROFILE_FRAME: super::EAssetType = 13;
    pub const ANIMATED_AVATAR: super::EAssetType = 14;
    pub const KEYBOARD_SKIN: super::EAssetType = 15;
    pub const STARTUP_VIDEO: super::EAssetType = 16;
}

/// `EBotAccess : byte` — values of `BotConfig.SteamUserPermissions`.
pub type EBotAccess = u8;
pub mod e_bot_access {
    pub const NONE: super::EBotAccess = 0;
    pub const FAMILY_SHARING: super::EBotAccess = 1;
    pub const OPERATOR: super::EBotAccess = 2;
    pub const MASTER: super::EBotAccess = 3;
}

/// `EBotUserAccess : byte` — the *effective* access ladder
/// `Bot.GetAccess` returns (note the spaced values; Owner sits above
/// the Master a config can grant).
pub type EBotUserAccess = u8;
pub mod e_bot_user_access {
    pub const NONE: super::EBotUserAccess = 0;
    pub const FAMILY_SHARING: super::EBotUserAccess = 10;
    pub const OPERATOR: super::EBotUserAccess = 50;
    pub const MASTER: super::EBotUserAccess = 100;
    pub const OWNER: super::EBotUserAccess = 255;
}

/// `EBotBehaviour : byte` (flags) — `BotConfig.BotBehaviour`.
pub type EBotBehaviour = u8;
pub mod e_bot_behaviour {
    pub const NONE: super::EBotBehaviour = 0;
    pub const REJECT_INVALID_FRIEND_INVITES: super::EBotBehaviour = 1;
    pub const REJECT_INVALID_TRADES: super::EBotBehaviour = 2;
    pub const REJECT_INVALID_GROUP_INVITES: super::EBotBehaviour = 4;
    pub const DISMISS_INVENTORY_NOTIFICATIONS: super::EBotBehaviour = 8;
    pub const MARK_RECEIVED_MESSAGES_AS_READ: super::EBotBehaviour = 16;
    pub const MARK_BOT_MESSAGES_AS_READ: super::EBotBehaviour = 32;
    pub const DISABLE_INCOMING_TRADES_PARSING: super::EBotBehaviour = 64;
    pub const ALL: super::EBotBehaviour = 127;
}

/// `EFarmingOrder : byte` — items of `BotConfig.FarmingOrders`.
pub type EFarmingOrder = u8;
pub mod e_farming_order {
    pub const UNORDERED: super::EFarmingOrder = 0;
    pub const APP_IDS_ASCENDING: super::EFarmingOrder = 1;
    pub const APP_IDS_DESCENDING: super::EFarmingOrder = 2;
    pub const CARD_DROPS_ASCENDING: super::EFarmingOrder = 3;
    pub const CARD_DROPS_DESCENDING: super::EFarmingOrder = 4;
    pub const HOURS_ASCENDING: super::EFarmingOrder = 5;
    pub const HOURS_DESCENDING: super::EFarmingOrder = 6;
    pub const NAMES_ASCENDING: super::EFarmingOrder = 7;
    pub const NAMES_DESCENDING: super::EFarmingOrder = 8;
    pub const RANDOM: super::EFarmingOrder = 9;
    pub const BADGE_LEVELS_ASCENDING: super::EFarmingOrder = 10;
    pub const BADGE_LEVELS_DESCENDING: super::EFarmingOrder = 11;
    pub const REDEEM_DATE_TIMES_ASCENDING: super::EFarmingOrder = 12;
    pub const REDEEM_DATE_TIMES_DESCENDING: super::EFarmingOrder = 13;
    pub const MARKETABLE_ASCENDING: super::EFarmingOrder = 14;
    pub const MARKETABLE_DESCENDING: super::EFarmingOrder = 15;
}

/// `EFarmingPreferences : ushort` (flags) — `BotConfig.FarmingPreferences`.
pub type EFarmingPreferences = u16;
pub mod e_farming_preferences {
    pub const NONE: super::EFarmingPreferences = 0;
    pub const FARMING_PAUSED_BY_DEFAULT: super::EFarmingPreferences = 1;
    pub const SHUTDOWN_ON_FARMING_FINISHED: super::EFarmingPreferences = 2;
    pub const SEND_ON_FARMING_FINISHED: super::EFarmingPreferences = 4;
    pub const FARM_PRIORITY_QUEUE_ONLY: super::EFarmingPreferences = 8;
    pub const SKIP_REFUNDABLE_GAMES: super::EFarmingPreferences = 16;
    pub const SKIP_UNPLAYED_GAMES: super::EFarmingPreferences = 32;
    pub const ENABLE_RISKY_CARDS_DISCOVERY: super::EFarmingPreferences = 64;
    pub const AUTO_UNPACK_BOOSTER_PACKS: super::EFarmingPreferences = 256;
}

/// SteamKit2 `EGamingDeviceType : int` — `BotConfig.GamingDeviceType`.
/// (Only the values referenceable by name are listed.)
pub type EGamingDeviceType = i32;
pub mod e_gaming_device_type {
    pub const UNKNOWN: super::EGamingDeviceType = 0;
    pub const STANDARD_PC: super::EGamingDeviceType = 1;
}

/// SteamKit2 `EPersonaState : int` — `BotConfig.OnlineStatus`.
pub type EPersonaState = i32;
pub mod e_persona_state {
    pub const OFFLINE: super::EPersonaState = 0;
    pub const ONLINE: super::EPersonaState = 1;
    pub const BUSY: super::EPersonaState = 2;
    pub const AWAY: super::EPersonaState = 3;
    pub const SNOOZE: super::EPersonaState = 4;
    pub const LOOKING_TO_TRADE: super::EPersonaState = 5;
    pub const LOOKING_TO_PLAY: super::EPersonaState = 6;
    pub const INVISIBLE: super::EPersonaState = 7;
}

/// SteamKit2 `EPersonaStateFlag : int` (flags) — `BotConfig.OnlineFlags`.
pub type EPersonaStateFlag = i32;
pub mod e_persona_state_flag {
    pub const HAS_RICH_PRESENCE: super::EPersonaStateFlag = 1;
    pub const IN_JOINABLE_GAME: super::EPersonaStateFlag = 2;
    pub const GOLDEN: super::EPersonaStateFlag = 4;
    pub const REMOTE_PLAY_TOGETHER: super::EPersonaStateFlag = 8;
    pub const CLIENT_TYPE_WEB: super::EPersonaStateFlag = 256;
    pub const CLIENT_TYPE_MOBILE: super::EPersonaStateFlag = 512;
    pub const CLIENT_TYPE_TENFOOT: super::EPersonaStateFlag = 1024;
    pub const CLIENT_TYPE_VR: super::EPersonaStateFlag = 2048;
    pub const LAUNCH_TYPE_GAMEPAD: super::EPersonaStateFlag = 4096;
    pub const LAUNCH_TYPE_COMPAT_TOOL: super::EPersonaStateFlag = 8192;
}

/// `ERedeemingPreferences : byte` (flags) — `BotConfig.RedeemingPreferences`.
pub type ERedeemingPreferences = u8;
pub mod e_redeeming_preferences {
    pub const NONE: super::ERedeemingPreferences = 0;
    pub const FORWARDING: super::ERedeemingPreferences = 1;
    pub const DISTRIBUTING: super::ERedeemingPreferences = 2;
    pub const KEEP_MISSING_GAMES: super::ERedeemingPreferences = 4;
    pub const ASSUME_WALLET_KEY_ON_BAD_ACTIVATION_CODE: super::ERedeemingPreferences = 8;
    pub const ALL: super::ERedeemingPreferences = 15;
}

/// `ERemoteCommunication : byte` (flags) — `BotConfig.RemoteCommunication`.
pub type ERemoteCommunication = u8;
pub mod e_remote_communication {
    pub const NONE: super::ERemoteCommunication = 0;
    pub const STEAM_GROUP: super::ERemoteCommunication = 1;
    pub const PUBLIC_LISTING: super::ERemoteCommunication = 2;
    pub const ALL: super::ERemoteCommunication = 3;
}

/// `ETradingPreferences : byte` (flags) — `BotConfig.TradingPreferences`.
pub type ETradingPreferences = u8;
pub mod e_trading_preferences {
    pub const NONE: super::ETradingPreferences = 0;
    pub const ACCEPT_DONATIONS: super::ETradingPreferences = 1;
    pub const STEAM_TRADE_MATCHER: super::ETradingPreferences = 2;
    pub const MATCH_EVERYTHING: super::ETradingPreferences = 4;
    pub const DONT_ACCEPT_BOT_TRADES: super::ETradingPreferences = 8;
    pub const MATCH_ACTIVELY: super::ETradingPreferences = 16;
    pub const ALL: super::ETradingPreferences = 31;
}

/// SteamKit2 `EUIMode : int` — `BotConfig.UserInterfaceMode`.
pub type EUIMode = i32;
pub mod e_ui_mode {
    pub const VGUI: super::EUIMode = 0;
    pub const TENFOOT: super::EUIMode = 1;
    pub const MOBILE: super::EUIMode = 2;
    pub const WEB: super::EUIMode = 3;
    pub const GAMEPAD_UI: super::EUIMode = 4;
    pub const MOBILE_CHAT: super::EUIMode = 5;
    pub const EMBEDDED_CLIENT: super::EUIMode = 6;
    pub const DESKTOP_UI: super::EUIMode = 7;
    pub const UNKNOWN: super::EUIMode = -1;
}

// ---------------------------------------------------------------------------
// GlobalConfig — `config/XRF.json`.
// ---------------------------------------------------------------------------

/// The global config. Field order and defaults follow the
/// established format; `Default` is the default config, not
/// Rust's zero value.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GlobalConfig {
    #[serde(rename = "AutoRestart")]
    pub auto_restart: bool,
    #[serde(rename = "Blacklist")]
    pub blacklist: BTreeSet<u32>,
    #[serde(rename = "CommandPrefix")]
    pub command_prefix: Option<String>,
    #[serde(rename = "ConfirmationsLimiterDelay")]
    pub confirmations_limiter_delay: u8,
    #[serde(rename = "ConnectionTimeout")]
    pub connection_timeout: u8,
    #[serde(rename = "CurrentCulture")]
    pub current_culture: Option<String>,
    #[serde(rename = "Debug")]
    pub debug: bool,
    #[serde(rename = "DefaultBot")]
    pub default_bot: Option<String>,
    #[serde(rename = "FarmingDelay")]
    pub farming_delay: u8,
    #[serde(rename = "FilterBadBots")]
    pub filter_bad_bots: bool,
    #[serde(rename = "GiftsLimiterDelay")]
    pub gifts_limiter_delay: u8,
    #[serde(rename = "Headless")]
    pub headless: bool,
    #[serde(rename = "IPC")]
    pub ipc: bool,
    #[serde(rename = "IPCPassword")]
    pub ipc_password: Option<String>,
    #[serde(rename = "IPCPasswordFormat")]
    pub ipc_password_format: EHashingMethod,
    #[serde(rename = "IdleFarmingPeriod")]
    pub idle_farming_period: u8,
    #[serde(rename = "InventoryLimiterDelay")]
    pub inventory_limiter_delay: u8,
    /// `Guid?` — kept as its JSON string form (see module docs).
    #[serde(rename = "LicenseID")]
    pub license_id: Option<String>,
    #[serde(rename = "LoginLimiterDelay")]
    pub login_limiter_delay: u8,
    #[serde(rename = "MaxFarmingTime")]
    pub max_farming_time: u8,
    #[serde(rename = "MaxTradeHoldDuration")]
    pub max_trade_hold_duration: u8,
    #[serde(rename = "MinFarmingDelayAfterBlock")]
    pub min_farming_delay_after_block: u8,
    #[serde(rename = "OptimizationMode")]
    pub optimization_mode: EOptimizationMode,
    #[serde(rename = "PluginsUpdateList")]
    pub plugins_update_list: BTreeSet<String>,
    #[serde(rename = "PluginsUpdateMode")]
    pub plugins_update_mode: EPluginsUpdateMode,
    #[serde(rename = "ShutdownIfPossible")]
    pub shutdown_if_possible: bool,
    #[serde(rename = "SteamMessagePrefix")]
    pub steam_message_prefix: Option<String>,
    #[serde(rename = "SteamOwnerID")]
    pub steam_owner_id: u64,
    #[serde(rename = "SteamProtocols")]
    pub steam_protocols: ProtocolTypes,
    #[serde(rename = "UpdateChannel")]
    pub update_channel: EUpdateChannel,
    #[serde(rename = "UpdatePeriod")]
    pub update_period: u8,
    #[serde(rename = "WebLimiterDelay")]
    pub web_limiter_delay: u16,
    /// The proxy text is serialized under the JSON name `WebProxy`.
    #[serde(rename = "WebProxy")]
    pub web_proxy_text: Option<String>,
    #[serde(rename = "WebProxyUsername")]
    pub web_proxy_username: Option<String>,
    #[serde(rename = "WebProxyPassword")]
    pub web_proxy_password: Option<String>,
    /// The private `s_SteamOwnerID` compatibility string: parsed on
    /// load (it sets `SteamOwnerID`) but never written by this crate,
    /// exactly as it is never written when saving elsewhere.
    #[serde(rename = "s_SteamOwnerID", default, skip_serializing)]
    pub s_steam_owner_id: Option<String>,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

impl Default for GlobalConfig {
    fn default() -> Self {
        Self {
            auto_restart: true,
            blacklist: BTreeSet::new(),
            command_prefix: Some("!".to_owned()),
            confirmations_limiter_delay: 10,
            connection_timeout: 90,
            current_culture: None,
            debug: false,
            default_bot: None,
            farming_delay: 15,
            filter_bad_bots: true,
            gifts_limiter_delay: 1,
            headless: false,
            ipc: true,
            ipc_password: None,
            ipc_password_format: e_hashing_method::PLAIN_TEXT,
            idle_farming_period: 8,
            inventory_limiter_delay: 4,
            license_id: None,
            login_limiter_delay: 10,
            max_farming_time: 10,
            max_trade_hold_duration: 15, // Trading.MaxTradeHoldDuration
            min_farming_delay_after_block: 60,
            optimization_mode: e_optimization_mode::MAX_PERFORMANCE,
            plugins_update_list: BTreeSet::new(),
            plugins_update_mode: e_plugins_update_mode::WHITELIST,
            shutdown_if_possible: false,
            steam_message_prefix: Some("/me ".to_owned()),
            steam_owner_id: 0,
            steam_protocols: protocol_types::ALL,
            update_channel: e_update_channel::STABLE,
            update_period: 24,
            web_limiter_delay: 300,
            web_proxy_text: None,
            web_proxy_username: None,
            web_proxy_password: None,
            s_steam_owner_id: None,
            extra: ExtraFields::new(),
        }
    }
}

impl GlobalConfig {
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut config: Self = serde_json::from_str(text)?;
        // Fail closed on an unknown IPCPasswordFormat: the hashing
        // helper used to fall back to plaintext for values above
        // PBKDF2, so a corrupt or mistyped format silently turned
        // the stored IPC password into a plaintext comparison.
        if config.ipc_password_format > e_hashing_method::PBKDF2 {
            return Err(serde::de::Error::custom(format!(
                "invalid IPCPasswordFormat {}: expected 0 (PlainText), 1 (SCrypt) or 2 (PBKDF2)",
                config.ipc_password_format
            )));
        }
        // The `s_SteamOwnerID` setter assigns SteamOwnerID when present.
        if let Some(text) = config.s_steam_owner_id.take() {
            if let Ok(value) = text.parse::<u64>() {
                config.steam_owner_id = value;
            }
        }
        Ok(config)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Load from `path`; `Ok(None)` when the file does not exist.
    pub fn load(path: &std::path::Path) -> std::io::Result<Option<Self>> {
        match read_string_capped(path, MAX_CONFIG_FILE_BYTES) {
            Ok(text) => Self::from_json(&text)
                .map(Some)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let text = self
            .to_json()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(path, &text)
    }
}

// ---------------------------------------------------------------------------
// BotConfig — `config/<bot>.json`.
// ---------------------------------------------------------------------------

/// A bot config. Secrets (passwords, tokens) are carried as opaque
/// strings here; at rest they must go through the established
/// obfuscation / file-permission rules — see docs/architecture.md.
/// Never log them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BotConfig {
    #[serde(rename = "AcceptGifts")]
    pub accept_gifts: bool,
    #[serde(rename = "BotBehaviour")]
    pub bot_behaviour: EBotBehaviour,
    #[serde(rename = "CompleteTypesToSend")]
    pub complete_types_to_send: BTreeSet<EAssetType>,
    #[serde(rename = "Enabled")]
    pub enabled: bool,
    #[serde(rename = "FarmingOrders")]
    pub farming_orders: Vec<EFarmingOrder>,
    #[serde(rename = "FarmingPreferences")]
    pub farming_preferences: EFarmingPreferences,
    #[serde(rename = "GamesPlayedWhileIdle")]
    pub games_played_while_idle: Vec<u32>,
    #[serde(rename = "GamingDeviceType")]
    pub gaming_device_type: EGamingDeviceType,
    #[serde(rename = "HoursUntilCardDrops")]
    pub hours_until_card_drops: u8,
    #[serde(rename = "LootableTypes")]
    pub lootable_types: BTreeSet<EAssetType>,
    #[serde(rename = "MachineName")]
    pub machine_name: Option<String>,
    #[serde(rename = "MatchableTypes")]
    pub matchable_types: BTreeSet<EAssetType>,
    #[serde(rename = "OnlineFlags")]
    pub online_flags: EPersonaStateFlag,
    #[serde(rename = "OnlineStatus")]
    pub online_status: EPersonaState,
    #[serde(rename = "PasswordFormat")]
    pub password_format: ECryptoMethod,
    #[serde(rename = "RedeemingPreferences")]
    pub redeeming_preferences: ERedeemingPreferences,
    #[serde(rename = "RemoteCommunication")]
    pub remote_communication: ERemoteCommunication,
    #[serde(rename = "SendTradePeriod")]
    pub send_trade_period: u8,
    #[serde(rename = "SteamLogin")]
    pub steam_login: Option<String>,
    #[serde(rename = "SteamMasterClanID")]
    pub steam_master_clan_id: u64,
    #[serde(rename = "SteamParentalCode")]
    pub steam_parental_code: Option<String>,
    #[serde(rename = "SteamPassword")]
    pub steam_password: Option<String>,
    #[serde(rename = "SteamTradeToken")]
    pub steam_trade_token: Option<String>,
    /// `Dictionary<ulong, EBotAccess>` — JSON object keys are the
    /// SteamIDs as strings, values the numeric access level.
    #[serde(rename = "SteamUserPermissions")]
    pub steam_user_permissions: BTreeMap<u64, EBotAccess>,
    #[serde(rename = "TradeCheckPeriod")]
    pub trade_check_period: u8,
    #[serde(rename = "TradingPreferences")]
    pub trading_preferences: ETradingPreferences,
    #[serde(rename = "TransferableTypes")]
    pub transferable_types: BTreeSet<EAssetType>,
    #[serde(rename = "UseLoginKeys")]
    pub use_login_keys: bool,
    #[serde(rename = "UserInterfaceMode")]
    pub user_interface_mode: EUIMode,
    /// The proxy text is serialized under the JSON name `WebProxy`.
    #[serde(rename = "WebProxy")]
    pub web_proxy_text: Option<String>,
    #[serde(rename = "WebProxyUsername")]
    pub web_proxy_username: Option<String>,
    #[serde(rename = "WebProxyPassword")]
    pub web_proxy_password: Option<String>,
    /// The private `s_SteamMasterClanID` compatibility string: parsed on
    /// load, never written (same treatment as `GlobalConfig.s_steam_owner_id`).
    #[serde(rename = "s_SteamMasterClanID", default, skip_serializing)]
    pub s_steam_master_clan_id: Option<String>,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            accept_gifts: false,
            bot_behaviour: e_bot_behaviour::NONE,
            complete_types_to_send: BTreeSet::new(),
            enabled: false,
            farming_orders: Vec::new(),
            farming_preferences: e_farming_preferences::NONE,
            games_played_while_idle: Vec::new(),
            gaming_device_type: e_gaming_device_type::STANDARD_PC,
            hours_until_card_drops: 3,
            lootable_types: BTreeSet::from([
                e_asset_type::BOOSTER_PACK,
                e_asset_type::FOIL_TRADING_CARD,
                e_asset_type::TRADING_CARD,
            ]),
            machine_name: None,
            matchable_types: BTreeSet::from([e_asset_type::TRADING_CARD]),
            online_flags: 0,
            online_status: e_persona_state::ONLINE,
            password_format: e_crypto_method::PLAIN_TEXT,
            redeeming_preferences: e_redeeming_preferences::NONE,
            remote_communication: e_remote_communication::ALL,
            send_trade_period: 0,
            steam_login: None,
            steam_master_clan_id: 0,
            steam_parental_code: None,
            steam_password: None,
            steam_trade_token: None,
            steam_user_permissions: BTreeMap::new(),
            trade_check_period: 60,
            trading_preferences: e_trading_preferences::NONE,
            transferable_types: BTreeSet::from([
                e_asset_type::BOOSTER_PACK,
                e_asset_type::FOIL_TRADING_CARD,
                e_asset_type::TRADING_CARD,
            ]),
            use_login_keys: true,
            user_interface_mode: e_ui_mode::VGUI,
            web_proxy_text: None,
            web_proxy_username: None,
            web_proxy_password: None,
            s_steam_master_clan_id: None,
            extra: ExtraFields::new(),
        }
    }
}

impl BotConfig {
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut config: Self = serde_json::from_str(text)?;
        // Fail closed on an unknown PasswordFormat, like the global
        // IPCPasswordFormat: encrypt/decrypt have no meaning for it,
        // and silently treating it as plaintext would store or use
        // the Steam password in a form nobody chose.
        if config.password_format > e_crypto_method::FILE {
            return Err(serde::de::Error::custom(format!(
                "invalid PasswordFormat {}: expected 0 (PlainText), 1 (AES), 2 (ProtectedDataForCurrentUser), 3 (EnvironmentVariable) or 4 (File)",
                config.password_format
            )));
        }
        // The `s_SteamMasterClanID` setter assigns SteamMasterClanID.
        if let Some(text) = config.s_steam_master_clan_id.take() {
            if let Ok(value) = text.parse::<u64>() {
                config.steam_master_clan_id = value;
            }
        }
        Ok(config)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Load from `path`; `Ok(None)` when the file does not exist.
    pub fn load(path: &std::path::Path) -> std::io::Result<Option<Self>> {
        match read_string_capped(path, MAX_CONFIG_FILE_BYTES) {
            Ok(text) => Self::from_json(&text)
                .map(Some)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Save to `path`. A `SteamPassword` still encrypted under the
    /// legacy default key (see [`crypto`]) is re-encrypted under
    /// the current key in the written file; the in-memory config
    /// is unchanged, and an already-migrated value is written
    /// byte-for-byte as-is, so repeated saves are idempotent. If
    /// re-encryption is unavailable the stored value is written
    /// unchanged — it still decrypts through the legacy fallback.
    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        let migrated = self
            .steam_password
            .as_deref()
            .and_then(|stored| crypto::migrate_encrypted(self.password_format, stored))
            .map(|replacement| {
                let mut config = self.clone();
                config.steam_password = Some(replacement);
                config
            });
        let text = migrated
            .as_ref()
            .unwrap_or(self)
            .to_json()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(path, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn atomic_write_is_owner_only_and_tightens_existing_files() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("xrf-config-perms-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bot.json");
        atomic_write(&path, "{}").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // A pre-existing world-readable secret file tightens on save.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        atomic_write(&path, "{\"a\":1}").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn startup_tightening_covers_secret_files_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("xrf-config-tighten-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mode = |name: &str| {
            std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        for name in [
            "Friday.json",
            "XRF.json",
            "Friday.db",
            "XRF.db",
            "Friday.tokens.json",
            "Friday.maFile",
            "Friday.json.bak",
            ".Friday.json.tmp.1.2.3",
        ] {
            std::fs::write(dir.join(name), "{}").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        // The public app-name cache and unrelated files stay as-is.
        for name in ["AppID.json", "notes.txt"] {
            std::fs::write(dir.join(name), "{}").unwrap();
            std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        // Owner read-only stays read-only (group/other stripped only).
        std::fs::write(dir.join("ReadOnly.json"), "{}").unwrap();
        std::fs::set_permissions(
            dir.join("ReadOnly.json"),
            std::fs::Permissions::from_mode(0o444),
        )
        .unwrap();
        // A symlink is never followed to its target.
        let outside = dir.join("outside.txt");
        std::fs::write(&outside, "x").unwrap();
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("Linked.json")).unwrap();

        let report = tighten_config_permissions(&dir);
        assert_eq!(report.tightened, 9, "{report:?}");
        assert!(report.failed.is_empty(), "{report:?}");
        for name in [
            "Friday.json",
            "XRF.json",
            "Friday.db",
            "XRF.db",
            "Friday.tokens.json",
            "Friday.maFile",
            "Friday.json.bak",
            ".Friday.json.tmp.1.2.3",
        ] {
            assert_eq!(mode(name), 0o600, "{name}");
        }
        assert_eq!(mode("ReadOnly.json"), 0o400);
        assert_eq!(mode("AppID.json"), 0o644);
        assert_eq!(mode("notes.txt"), 0o644);
        assert_eq!(mode("outside.txt"), 0o644);
        // Idempotent: a second sweep has nothing to do.
        assert_eq!(tighten_config_permissions(&dir).tightened, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_real_xrf_bot_config_shape() {
        // Shape taken from the documented bot config (placeholder values).
        let json = r#"{
            "Enabled": true,
            "SteamLogin": "example_bot",
            "SteamPassword": "placeholder",
            "GamesPlayedWhileIdle": [730, 570],
            "AcceptGifts": true,
            "SomeFutureXrfField": 42
        }"#;
        let cfg = BotConfig::from_json(json).unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.steam_login.as_deref(), Some("example_bot"));
        assert_eq!(cfg.games_played_while_idle, vec![730, 570]);
        // Forward compatibility: unknown fields are kept, not dropped.
        assert_eq!(cfg.extra.get("SomeFutureXrfField").unwrap(), 42);
        let back = cfg.to_json().unwrap();
        assert!(back.contains("SomeFutureXrfField"));
    }

    #[test]
    fn empty_config_uses_xrf_defaults() {
        let cfg = BotConfig::from_json("{}").unwrap();
        assert!(!cfg.enabled); // default: a bot is disabled until enabled
    }

    #[test]
    fn bot_config_defaults_match_established_format() {
        let cfg = BotConfig::default();
        assert_eq!(cfg.hours_until_card_drops, 3);
        assert_eq!(cfg.trade_check_period, 60);
        assert!(cfg.use_login_keys);
        assert_eq!(cfg.remote_communication, e_remote_communication::ALL);
        assert_eq!(cfg.online_status, e_persona_state::ONLINE);
        assert_eq!(cfg.gaming_device_type, e_gaming_device_type::STANDARD_PC);
        assert_eq!(cfg.user_interface_mode, e_ui_mode::VGUI);
        // Non-empty set defaults: Lootable/Transferable = BoosterPack,
        // FoilTradingCard, TradingCard; Matchable = TradingCard only.
        assert_eq!(cfg.lootable_types, BTreeSet::from([1, 3, 5]),);
        assert_eq!(cfg.transferable_types, cfg.lootable_types);
        assert_eq!(cfg.matchable_types, BTreeSet::from([5]));
        assert!(cfg.complete_types_to_send.is_empty());
        assert!(cfg.farming_orders.is_empty());
        assert!(cfg.steam_user_permissions.is_empty());
    }

    #[test]
    fn global_config_defaults_match_established_format() {
        let cfg = GlobalConfig::default();
        assert!(cfg.auto_restart);
        assert!(cfg.ipc); // IPC defaults on
        assert!(!cfg.headless);
        assert!(cfg.filter_bad_bots);
        assert_eq!(cfg.command_prefix.as_deref(), Some("!"));
        assert_eq!(cfg.steam_message_prefix.as_deref(), Some("/me "));
        assert_eq!(cfg.connection_timeout, 90);
        assert_eq!(cfg.farming_delay, 15);
        assert_eq!(cfg.max_trade_hold_duration, 15);
        assert_eq!(cfg.min_farming_delay_after_block, 60);
        assert_eq!(cfg.update_channel, e_update_channel::STABLE);
        assert_eq!(cfg.update_period, 24);
        assert_eq!(cfg.web_limiter_delay, 300);
        assert_eq!(cfg.steam_protocols, protocol_types::ALL);
        assert_eq!(cfg.ipc_password_format, e_hashing_method::PLAIN_TEXT);
    }

    /// A full bot config in the established shape (placeholder secrets only).
    const FULL_BOT_JSON: &str = r#"{
        "AcceptGifts": true,
        "BotBehaviour": 7,
        "CompleteTypesToSend": [3, 5],
        "Enabled": true,
        "FarmingOrders": [1, 5],
        "FarmingPreferences": 68,
        "GamesPlayedWhileIdle": [730],
        "GamingDeviceType": 544,
        "HoursUntilCardDrops": 2,
        "LootableTypes": [1, 3, 5],
        "MatchableTypes": [5],
        "OnlineStatus": 3,
        "PasswordFormat": 1,
        "RedeemingPreferences": 3,
        "RemoteCommunication": 1,
        "SendTradePeriod": 12,
        "SteamLogin": "example_bot",
        "SteamMasterClanID": 103582791429521412,
        "SteamParentalCode": "0000",
        "SteamPassword": "placeholder-password",
        "SteamTradeToken": "abcd1234",
        "SteamUserPermissions": {
            "76561197960265728": 3,
            "76561197960265729": 1
        },
        "TradeCheckPeriod": 30,
        "TradingPreferences": 19,
        "TransferableTypes": [1, 3, 5],
        "UseLoginKeys": false,
        "UserInterfaceMode": 4
    }"#;

    #[test]
    fn full_bot_config_round_trip() {
        let cfg = BotConfig::from_json(FULL_BOT_JSON).unwrap();
        assert_eq!(cfg.bot_behaviour, 7);
        assert_eq!(cfg.complete_types_to_send, BTreeSet::from([3, 5]));
        assert_eq!(cfg.farming_orders, vec![1, 5]);
        assert_eq!(cfg.farming_preferences, 68);
        assert_eq!(cfg.gaming_device_type, 544); // SteamDeck
        assert_eq!(
            cfg.steam_user_permissions.get(&76561197960265728),
            Some(&e_bot_access::MASTER)
        );
        // Round-trip: parse → serialize → parse must be a fixed point, and
        // the serialized form must carry the exact JSON names.
        let text = cfg.to_json().unwrap();
        for name in [
            "\"SteamUserPermissions\"",
            "\"76561197960265728\": 3",
            "\"GamingDeviceType\": 544",
            "\"UseLoginKeys\": false",
            "\"WebProxy\": null",
        ] {
            assert!(text.contains(name), "missing {name} in:\n{text}");
        }
        let cfg2 = BotConfig::from_json(&text).unwrap();
        assert_eq!(cfg, cfg2);
    }

    #[test]
    fn s_prefixed_ulong_compatibility_fields_are_accepted() {
        // The `s_SteamOwnerID`/`s_SteamMasterClanID` string twins appear in
        // its non-saving serialization; loading them must set the numbers.
        let global =
            GlobalConfig::from_json(r#"{ "s_SteamOwnerID": "76561197960265728" }"#).unwrap();
        assert_eq!(global.steam_owner_id, 76561197960265728);
        let bot =
            BotConfig::from_json(r#"{ "s_SteamMasterClanID": "103582791429521412" }"#).unwrap();
        assert_eq!(bot.steam_master_clan_id, 103582791429521412);
        // ... and the twin is not written back out.
        assert!(!global.to_json().unwrap().contains("s_SteamOwnerID"));
    }

    /// A global config in the established shape (placeholder values only).
    const FULL_GLOBAL_JSON: &str = r#"{
        "AutoRestart": false,
        "Blacklist": [730, 570],
        "CommandPrefix": "?",
        "ConnectionTimeout": 60,
        "CurrentCulture": "en-US",
        "DefaultBot": "example_bot",
        "Headless": true,
        "IPC": false,
        "IPCPassword": "placeholder-ipc-password",
        "IPCPasswordFormat": 2,
        "LicenseID": "12345678-1234-1234-1234-123456789abc",
        "OptimizationMode": 1,
        "PluginsUpdateList": ["ExamplePlugin"],
        "PluginsUpdateMode": 1,
        "SteamOwnerID": 76561197960265728,
        "SteamProtocols": 5,
        "UpdateChannel": 2,
        "WebProxy": "http://127.0.0.1:8080",
        "WebProxyUsername": "proxy-user",
        "WebProxyPassword": "placeholder-proxy-password"
    }"#;

    #[test]
    fn full_global_config_round_trip() {
        let cfg = GlobalConfig::from_json(FULL_GLOBAL_JSON).unwrap();
        assert!(!cfg.auto_restart);
        assert_eq!(cfg.blacklist, BTreeSet::from([570, 730]));
        assert_eq!(cfg.ipc_password_format, e_hashing_method::PBKDF2);
        assert_eq!(
            cfg.license_id.as_deref(),
            Some("12345678-1234-1234-1234-123456789abc")
        );
        assert_eq!(
            cfg.steam_protocols,
            protocol_types::TCP | protocol_types::WEB_SOCKET
        );
        assert_eq!(cfg.update_channel, e_update_channel::PRE_RELEASE);
        assert_eq!(cfg.web_proxy_text.as_deref(), Some("http://127.0.0.1:8080"));
        let text = cfg.to_json().unwrap();
        let cfg2 = GlobalConfig::from_json(&text).unwrap();
        assert_eq!(cfg, cfg2);
    }

    #[test]
    fn empty_global_config_uses_xrf_defaults() {
        let cfg = GlobalConfig::from_json("{}").unwrap();
        assert_eq!(cfg, GlobalConfig::default());
    }

    #[test]
    fn config_load_save_to_disk() {
        let dir = std::env::temp_dir().join(format!("xrf-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("example_bot.json");

        // Missing file → None.
        assert!(BotConfig::load(&path).unwrap().is_none());

        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".to_owned());
        cfg.save(&path).unwrap();

        let loaded = BotConfig::load(&path).unwrap().unwrap();
        assert_eq!(loaded, cfg);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bot_config_save_migrates_legacy_encrypted_password() {
        // A bot config written before the default-key rename: the
        // SteamPassword is AES ciphertext under the legacy key
        // (fixed-IV vector for the test password, see crypto tests).
        const LEGACY_CIPHERTEXT: &str = "ee92dkQz+BjfUfPPHMXqrzLZeW9V0ClffMlqoYU/wNzG7B3vNfbGOujI9J8n5jWOdRp0+GmgdN9ZXhKthgY2NMNOUu1MjUOYXMolrRD+MtSIOt2DMRD6UhOMLnY3cwun";
        const PLAIN: &str = "a2o41PuPdZNDLw9AT6dZt5pLVC23MN9O7NfKI4a0MWJgWWIAVGt3naYiIA0BhPel";
        let dir = std::env::temp_dir().join(format!(
            "xrf-config-migrate-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("legacy_bot.json");
        std::fs::write(
            &path,
            format!(
                r#"{{ "Enabled": true, "PasswordFormat": 1, "SteamLogin": "legacy_bot", "SteamPassword": "{LEGACY_CIPHERTEXT}" }}"#
            ),
        )
        .unwrap();

        // Load keeps the stored form; it decrypts through the
        // legacy fallback.
        let cfg = BotConfig::load(&path).unwrap().unwrap();
        assert_eq!(cfg.steam_password.as_deref(), Some(LEGACY_CIPHERTEXT));
        assert_eq!(
            crypto::decrypt(cfg.password_format, LEGACY_CIPHERTEXT).as_deref(),
            Some(PLAIN)
        );

        // Save migrates the written file to the new key without
        // changing the in-memory config or the plaintext.
        cfg.save(&path).unwrap();
        assert_eq!(cfg.steam_password.as_deref(), Some(LEGACY_CIPHERTEXT));
        let migrated = BotConfig::load(&path).unwrap().unwrap();
        let stored = migrated.steam_password.as_deref().unwrap();
        assert_ne!(stored, LEGACY_CIPHERTEXT);
        assert_eq!(
            crypto::decrypt(migrated.password_format, stored).as_deref(),
            Some(PLAIN)
        );
        assert_eq!(
            crypto::migrate_encrypted(migrated.password_format, stored),
            None
        );

        // Idempotent: saving the migrated config again writes the
        // exact same bytes (no re-encryption churn).
        let first = std::fs::read(&path).unwrap();
        migrated.save(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn invalid_ipc_password_format_is_rejected() {
        // Format > 2 used to fall back to a plaintext comparison.
        assert!(GlobalConfig::from_json(r#"{ "IPCPasswordFormat": 3 }"#).is_err());
        assert!(GlobalConfig::from_json(r#"{ "IPCPasswordFormat": 255 }"#).is_err());
        for ok in [0, 1, 2] {
            assert!(
                GlobalConfig::from_json(&format!(r#"{{ "IPCPasswordFormat": {ok} }}"#)).is_ok()
            );
        }
    }

    #[test]
    fn cleanup_stale_atomic_temps_removes_only_old_temps() {
        let dir = std::env::temp_dir().join(format!(
            "xrf-temp-cleanup-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("panel")).unwrap();
        std::fs::write(dir.join(".Friday.json.tmp.1.2.abc"), "secret").unwrap();
        std::fs::write(dir.join("panel/.storage.json.tmp.1.2.abc"), "secret").unwrap();
        std::fs::write(dir.join("Friday.json"), "{}").unwrap();
        // Fresh temps survive a 1h threshold (in-flight save).
        assert_eq!(
            cleanup_stale_atomic_temps(&dir, std::time::Duration::from_secs(3600)),
            0
        );
        // Zero threshold: both temps go, the real config stays.
        assert_eq!(
            cleanup_stale_atomic_temps(&dir, std::time::Duration::ZERO),
            2
        );
        assert!(dir.join("Friday.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp_files() {
        let dir =
            std::env::temp_dir().join(format!("xrf-config-atomic-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("XRF.json");
        atomic_write(&path, "{\"v\":1}").unwrap();
        atomic_write(&path, "{\"v\":2}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"v\":2}");
        // Concurrent writers of the same file: unique temp names mean
        // every rename lands a complete document, never a torn mix.
        let writers: Vec<_> = (0..8)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        atomic_write(&path, &format!("writer-{i}")).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let final_text = std::fs::read_to_string(&path).unwrap();
        assert!(
            (0..8).any(|i| final_text == format!("writer-{i}")),
            "torn final document: {final_text:?}"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn corrupt_existing_config_load_is_an_error_not_defaults() {
        let dir =
            std::env::temp_dir().join(format!("xrf-config-corrupt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Genuinely absent: Ok(None), the first-run setup path.
        assert!(GlobalConfig::load(&dir.join("XRF.json")).unwrap().is_none());
        assert!(BotConfig::load(&dir.join("bot.json")).unwrap().is_none());
        // Present but corrupt: an error the caller must fail closed
        // on, never silently-defaulted credentials/password.
        std::fs::write(dir.join("XRF.json"), "{ not json").unwrap();
        assert!(GlobalConfig::load(&dir.join("XRF.json")).is_err());
        std::fs::write(dir.join("bot.json"), "{ not json").unwrap();
        assert!(BotConfig::load(&dir.join("bot.json")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
