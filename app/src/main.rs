//! XRFarm entry point.
//!
//! Modes:
//!   xrfarm --config <dir>           load the config, start enabled bots, serve IPC, run until Ctrl-C
//!   xrfarm --config <dir> --dry-run same, but bots use the fake Steam client (no network)
//!   xrfarm --config <dir> --once    start bots, print status, exit (smoke test / scripting)
//!
//! Live Steam logon uses the real steamkit-rs client and needs the `steamkit`
//! cargo feature plus `--live`; without `--live` the fake client is used, so
//! the default run can never touch a real Steam account by accident.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use xrf_commands::{BotApi as CmdBotApi, BotResolver, GlobalApi};
use xrf_config::MutexExt;
use xrf_core::{Bot, BotState};
use xrf_ipc::{AppState, BotApi as IpcBotApi, BotStatus};
use xrf_steam::FakeSteamClient;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------------------------------------------------------------------------
// Bot handle: one bot, shared between the command system and IPC.
// ---------------------------------------------------------------------------

/// One inventory asset with the description data the reference's trading and
/// loot logic needs.
struct InvItem {
    asset_id: String,
    amount: u32,
    market_fee_app: Option<u32>,
    tradable: bool,
    marketable: bool,
    type_name: String,
}

impl InvItem {
    /// The reference's EAssetType for this item, from Steam's description `type`.
    fn asset_type(&self) -> xrf_config::EAssetType {
        use xrf_config::e_asset_type as t;
        let name = self.type_name.as_str();
        if name.contains("Booster Pack") {
            t::BOOSTER_PACK
        } else if name.contains("Foil") && name.contains("Trading Card") {
            t::FOIL_TRADING_CARD
        } else if name.contains("Trading Card") {
            t::TRADING_CARD
        } else if name.contains("Emoticon") {
            t::EMOTICON
        } else if name.contains("Profile Background") {
            t::PROFILE_BACKGROUND
        } else if name.contains("Gems") {
            t::STEAM_GEMS
        } else if name.contains("Sticker") {
            t::STICKER
        } else if name.contains("Consumable") {
            t::CONSUMABLE
        } else {
            t::UNKNOWN
        }
    }
}

enum Inner {
    Fake(Mutex<Bot<FakeSteamClient>>),
    #[cfg(feature = "steamkit")]
    Live(Mutex<Bot<xrf_steam::SteamKitClient>>),
}

/// Truthful per-bot lifecycle for the panel Start/Stop button: the
/// button must reflect the bot process itself, not the last click.
/// `Queued` is the sequential-startup wait, `Starting` covers every
/// logon path (boot, manual Start, reconnect, config-save restart,
/// Steam Guard waits), and `Stopping` covers an in-flight stop.
/// Settled states are only `Stopped` and `Running`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleState {
    Stopped,
    Queued,
    Starting,
    Running,
    Stopping,
}

impl LifecycleState {
    fn as_str(self) -> &'static str {
        match self {
            LifecycleState::Stopped => "stopped",
            LifecycleState::Queued => "queued",
            LifecycleState::Starting => "starting",
            LifecycleState::Running => "running",
            LifecycleState::Stopping => "stopping",
        }
    }
}

/// Deterministic per-bot offset, in seconds, inside the FarmingDelay
/// window: an FNV-1a hash of the bot name spread over the whole
/// window, so the same bot always lands on the same phase and
/// different bots land minutes apart instead of scraping badges in
/// the same minute. (A process-wide scrape lock in xrf-core
/// additionally guarantees scrapes never overlap at all.)
fn discovery_offset_secs(name: &str, window_minutes: u8) -> u64 {
    let window_secs = u64::from(window_minutes.max(1)) * 60;
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash % window_secs
}

/// Periodic badge-discovery schedule for one bot loop. The first
/// periodic discovery after the loop arms waits the current interval
/// (FarmingDelay, MinFarmingDelayAfterBlock when the logon-time
/// discovery was rate-limited, or the sooner transient-failure
/// retry) PLUS the bot phase offset, so bots that started seconds
/// apart do not stay phase-aligned; later cycles wait exactly the
/// interval the last discovery outcome dictates, preserving the
/// phase the offset established. The offset contribution is taken
/// modulo the interval: the offset is spread over the whole
/// FarmingDelay window, and adding it whole to a shorter interval
/// (the transient retry, a latch about to expire) would delay the
/// retry past the cadence the outcome dictated.
#[derive(Clone, Copy)]
struct DiscoverySchedule {
    offset_secs: u64,
    next_in_secs: u64,
}

impl DiscoverySchedule {
    fn new(name: &str, window_minutes: u8, first_interval_minutes: u64) -> Self {
        let offset_secs = discovery_offset_secs(name, window_minutes);
        let interval_secs = first_interval_minutes.max(1) * 60;
        Self {
            offset_secs,
            next_in_secs: interval_secs + offset_secs % interval_secs,
        }
    }

    /// Advance the countdown by real elapsed seconds; true when a
    /// discovery is due now.
    fn tick(&mut self, elapsed_secs: u64) -> bool {
        if elapsed_secs >= self.next_in_secs {
            self.next_in_secs = 0;
            true
        } else {
            self.next_in_secs -= elapsed_secs;
            false
        }
    }

    /// Record a completed discovery: the next one waits
    /// `interval_minutes` (the block delay while rate-limited, the
    /// sooner retry after a transient ordinary failure, the normal
    /// cadence otherwise). Returns the interval for logging.
    fn note_result(&mut self, interval_minutes: u64) -> u64 {
        let interval_minutes = interval_minutes.max(1);
        self.next_in_secs = interval_minutes * 60;
        interval_minutes
    }

    /// Restart the countdown from a fresh logon discovery: the
    /// logon just scraped, so the next periodic scrape waits the
    /// full interval the outcome dictates (the block delay after a
    /// 429, the sooner retry after a transient failure) plus the
    /// phase offset within that interval. Without this, a manual
    /// Stop/Start left a nearly-due schedule in place and the
    /// periodic scrape fired minutes after the logon scrape,
    /// bypassing the block delay.
    fn reset(&mut self, interval_minutes: u64) {
        let interval_secs = interval_minutes.max(1) * 60;
        self.next_in_secs = interval_secs + self.offset_secs % interval_secs;
    }
}

/// Creation-rollback identity claim (audit-6): a gated creation
/// and a manual Start/Stop/config-save takeover race on the same
/// handle. Exactly one side wins this claim — rollback may only
/// delete files while it holds `RollbackClaimed`, and a manual
/// takeover that wins first makes rollback keep the bot (and its
/// files) untouched. A manual Start after rollback claimed is
/// refused before it can touch any file.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CreationClaim {
    Open,
    TakenOver,
    RollbackClaimed,
}

/// See BotHandle::trade_security_snapshot (audit-8).
#[derive(PartialEq, Clone)]
struct TradeSecuritySnapshot {
    bot_behaviour: u8,
    trading_preferences: u8,
    matchable_types: std::collections::BTreeSet<u8>,
    owner: u64,
    all_bots: std::collections::BTreeSet<u64>,
    trading_blacklist: std::collections::BTreeSet<u64>,
    max_trade_hold_duration: u8,
    partner_access: u8,
}

/// Whether the policy an accepted trade was decided under
/// still holds for its pending mobile confirmation. Compares
/// only the inputs that bear on THIS partner: the full
/// snapshot's bot-ID registry and blacklist churn for unrelated
/// accounts must not strand a confirmation, but a partner
/// blacklist/access change, a preference/behaviour edit, an
/// owner change or a hold-limit change defers it (the offer
/// stays pending for manual confirmation under the new rules).
fn confirmation_policy_still_valid(
    accepted: &TradeSecuritySnapshot,
    current: &TradeSecuritySnapshot,
    other_id: u64,
) -> bool {
    accepted.bot_behaviour == current.bot_behaviour
        && accepted.trading_preferences == current.trading_preferences
        && accepted.matchable_types == current.matchable_types
        && accepted.owner == current.owner
        && accepted.max_trade_hold_duration == current.max_trade_hold_duration
        && accepted.partner_access == current.partner_access
        && accepted.trading_blacklist.contains(&other_id)
            == current.trading_blacklist.contains(&other_id)
        && accepted.all_bots.contains(&other_id) == current.all_bots.contains(&other_id)
}

/// Audit-8 op lock with a bounded wait: start/stop serialization
/// used a plain Mutex, so an explicit Stop queued behind a
/// Guard-parked logon (up to 30 minutes) or a long discovery and
/// the IPC call hung with it. This condvar lock keeps the same
/// blocking semantics for internal paths and adds a timeout for
/// the user Stop path.
struct OpLock {
    held: Mutex<bool>,
    released: std::sync::Condvar,
}

struct OpGuard<'a> {
    lock: &'a OpLock,
}

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        *self.lock.held.lock_recover() = false;
        self.lock.released.notify_all();
    }
}

impl OpLock {
    fn new() -> Self {
        Self {
            held: Mutex::new(false),
            released: std::sync::Condvar::new(),
        }
    }

    fn lock(&self) -> OpGuard<'_> {
        let mut held = self.held.lock_recover();
        while *held {
            held = self.released.wait(held).unwrap_or_else(|e| e.into_inner());
        }
        *held = true;
        OpGuard { lock: self }
    }

    fn lock_timeout(&self, timeout: std::time::Duration) -> Option<OpGuard<'_>> {
        let deadline = std::time::Instant::now() + timeout;
        let mut held = self.held.lock_recover();
        while *held {
            let remaining = deadline.checked_duration_since(std::time::Instant::now())?;
            let (guard, timed_out) = self
                .released
                .wait_timeout(held, remaining)
                .unwrap_or_else(|e| e.into_inner());
            held = guard;
            if timed_out.timed_out() && *held {
                return None;
            }
        }
        *held = true;
        Some(OpGuard { lock: self })
    }
}

/// Whether a maFile shared secret can mint a code right now
/// (audit-8 arm-time validation; never logs the secret).
fn mafile_secret_valid(secret: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    !secret.trim().is_empty()
        && now != 0
        && xrf_core::ma::generate_token_for_time(secret, now).is_some()
}

struct BotHandle {
    name: String,
    inner: Inner,
    creation_claim: Mutex<CreationClaim>,
    paused: Mutex<bool>,
    /// Set when this handle was rolled back or deleted while a start
    /// may still be in flight: a retired handle persists nothing and
    /// arms no farming loop.
    retired: std::sync::atomic::AtomicBool,
    /// Bumped on every explicit pause/resume, so a timed-pause timer
    /// can tell its own pause apart from a later, unrelated one.
    pause_gen: std::sync::atomic::AtomicU64,
    ma: Mutex<Option<MaData>>,
    /// Serializes authenticator import/remove against each other
    /// (and the file write/delete they perform): two racing IPC
    /// calls used to interleave write/delete/activate so the file
    /// and the in-memory authenticator disagreed.
    ma_lock: Mutex<()>,
    tokens_path: Option<PathBuf>,
    config_dir: PathBuf,
    global_blacklist: Mutex<std::collections::BTreeSet<u32>>,
    farming_loop_started: std::sync::atomic::AtomicBool,
    /// Weak self-reference for spawning threads that need the
    /// handle (farming loop, timed pause). A strong self-reference
    /// here was a reference cycle: every handle ever created leaked
    /// for the process lifetime, peer pruning never fired, and a
    /// replaced handle could still win the SteamID peer lookup.
    weak_self: std::sync::Weak<BotHandle>,
    /// Serializes start/stop operations on this handle: a stop
    /// waits for an in-flight start (and vice versa) instead of
    /// racing it on the bot mutex alone, and quiescing a handle
    /// before rename/replacement is acquiring this lock after
    /// retiring it.
    op_lock: OpLock,
    /// Lock-free cancellation for an in-flight start (audit-8):
    /// the core bot flag (discovery) and the live client flag
    /// (Guard/auth waits), settable without the bot mutex.
    core_cancel: Arc<std::sync::atomic::AtomicBool>,
    client_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Bumped by every explicit user Stop (and by retire): a
    /// background start spawned before the bump must not override
    /// the stop when its thread finally runs.
    start_epoch: std::sync::atomic::AtomicU64,
    /// Set when a stop (or an aborted/failed start) has fully
    /// settled: a recreated bot under the same name waits for its
    /// retired predecessor to reach this state before logging on,
    /// so delete-then-recreate can never run two logons.
    op_stopped: std::sync::atomic::AtomicBool,
    /// Periodic badge-discovery schedule, owned by the handle (not
    /// the loop thread) so a manual Stop/Start can reset it.
    discovery_schedule: Mutex<Option<DiscoverySchedule>>,
    /// A corrupt bot database is logged once, not on every load.
    db_corrupt_logged: std::sync::atomic::AtomicBool,
    /// The bot database currently fails to load. Persistent-stop
    /// reads fail CLOSED while this is set: the marker may be
    /// true inside the corrupt file, and defaulting it to false
    /// auto-started a bot the user had stopped.
    db_corrupt: std::sync::atomic::AtomicBool,
    /// In-memory stopped-by-user marker used only when the marker
    /// cannot be persisted (corrupt/unwritable database): an
    /// explicit Start/Stop still governs this process even though
    /// the file cannot record it.
    stopped_by_user_memory: Mutex<Option<bool>>,
    /// Last full details answer, served (with live lifecycle /
    /// input fields merged in) while the bot mutex is busy
    /// instead of the empty skeleton that made games/status
    /// flicker on every long operation.
    last_details: Mutex<Option<serde_json::Value>>,
    /// Offers Steam accepted but whose mobile confirmation has
    /// not succeeded yet: later rounds retry ONLY the
    /// confirmation, never the accept.
    /// Offer ID -> the trade-security snapshot the accept was
    /// decided under. The confirmation retry rechecks it: a
    /// blacklist/access/preference change after the accept must
    /// not let the confirmation complete under revoked rules.
    pending_trade_confirmations: Mutex<std::collections::BTreeMap<u64, TradeSecuritySnapshot>>,
    /// Serializes mobile-confirmation handling for this bot:
    /// the trade round, a loot/transfer confirm and a manual
    /// 2FAOK could otherwise list and submit the same
    /// confirmations concurrently.
    confirmation_lock: Mutex<()>,
    /// The reference's `Trading.HandledTradeOfferIDs`: offers already decided
    /// in this process run (retryable outcomes remove themselves).
    handled_trades: Mutex<std::collections::BTreeMap<u64, std::time::Instant>>,
    /// The reference's `Actions.HandledGifts`: guest passes already redeemed.
    handled_gifts: Mutex<std::collections::BTreeSet<u64>>,
    /// Guest passes whose redemption failed: `take_guest_passes`
    /// drains the client's list, so failures are kept here and merged
    /// back into the next round (otherwise they could never retry).
    guest_pass_retries: Mutex<std::collections::BTreeSet<u64>>,
    /// Per-pass failure backoff for guest-pass redemption: a pass
    /// Steam keeps refusing is retried after 15 minutes, then
    /// hourly, instead of on every one-minute loop tick.
    guest_pass_backoff: Mutex<xrf_core::ItemRetryBackoff<u64>>,
    /// Latched when Steam rejects the password (InvalidPassword):
    /// automatic reconnect retries stop until the config changes or
    /// the bot is started manually — retrying bad credentials every
    /// 30 minutes forever only risks an account lockout.
    auth_terminal: std::sync::atomic::AtomicBool,
    /// Serializes load-modify-save sequences against `<bot>.db`.
    db_lock: Mutex<()>,
    /// A background-redeemer pass is in flight for this handle:
    /// logon, the periodic loop tick and a panel queue save can all
    /// trigger one, and two passes must never redeem the same key
    /// twice.
    bgr_processing: std::sync::atomic::AtomicBool,
    /// Cleared when this handle is replaced or deleted: its farming
    /// loop thread holds the handle alive and must stop acting.
    loop_alive: std::sync::atomic::AtomicBool,
    /// Lock-free Guard wait probe (live bots only): lets the creation
    /// gate poll the logon wait state without touching the bot mutex.
    awaiting_probe: Mutex<Option<Arc<std::sync::atomic::AtomicU8>>>,
    /// Lock-free counter of Guard codes Steam rejected for this
    /// bot (live bots only): the panel watches it to report a wrong
    /// code instead of leaving the user staring at a spinner.
    guard_rejections_probe: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Lock-free submitted-code slot of the live client (see
    /// SteamKitClient::manual_code_slot); None for fake handles.
    manual_code: Option<Arc<Mutex<Option<String>>>>,
    /// Last state a full details call observed (connected, SteamID,
    /// avatar): the skeleton answer for a busy bot reports these
    /// instead of a hard offline, which made healthy bots flicker
    /// Offline in the panel whenever they were momentarily busy.
    last_known: Mutex<(bool, Option<u64>, Option<String>, Option<(i64, i32)>, bool)>,
    /// Cached GamesToRedeemInBackgroundCount keyed by the .db
    /// file stamp (mtime + length): details polling used to read
    /// and parse the whole bot database on every poll just for
    /// this count. Invalidated on every save_db.
    bgr_count_cache: Mutex<Option<(std::time::SystemTime, u64, usize)>>,
    /// Lifecycle state plus an operation generation: a start or stop
    /// that finishes after a newer operation began must not overwrite
    /// the newer operation state.
    lifecycle: Mutex<(LifecycleState, u64)>,
    /// (refresh, access) token pair last persisted to disk, so a
    /// remint during the session is detected and persisted
    /// (audit-5) without rewriting the database on every check.
    persisted_tokens: Mutex<Option<(String, String)>>,
}

/// Weak registry of every live handle, so a bot can find a peer bot
/// by SteamID: the loot paths need the RECIPIENT's trade token, which
/// lives in the recipient bot's own config.
static PEER_HANDLES: Mutex<Vec<std::sync::Weak<BotHandle>>> = Mutex::new(Vec::new());

fn register_peer(handle: &Arc<BotHandle>) {
    let mut peers = PEER_HANDLES.lock_recover();
    peers.retain(|w| w.strong_count() > 0);
    if !peers
        .iter()
        .any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(handle)))
    {
        peers.push(Arc::downgrade(handle));
    }
}

fn peer_handle(steam_id: u64) -> Option<Arc<BotHandle>> {
    // Prune dead entries, skip retired (replaced/renamed/deleted)
    // handles, and search newest-first so the CURRENT handle for an
    // account wins over any predecessor still finishing its stop.
    let candidates: Vec<Arc<BotHandle>> = {
        let mut peers = PEER_HANDLES.lock_recover();
        peers.retain(|w| w.strong_count() > 0);
        peers
            .iter()
            .rev()
            .filter_map(|w| w.upgrade())
            .filter(|h| !h.is_retired())
            .collect()
    };
    candidates
        .into_iter()
        .find(|h| h.steam_id() == Some(steam_id))
}

/// Retired handles (replaced, renamed away, deleted, rolled back)
/// whose stop may still be in flight. A new handle under the same
/// name waits for its predecessor here before logging on.
static RETIRED_HANDLES: Mutex<Vec<std::sync::Weak<BotHandle>>> = Mutex::new(Vec::new());

fn register_retired(handle: &Arc<BotHandle>) {
    let mut retired = RETIRED_HANDLES.lock_recover();
    retired.retain(|w| w.strong_count() > 0);
    if !retired
        .iter()
        .any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(handle)))
    {
        retired.push(Arc::downgrade(handle));
    }
}

/// The trade token an offer to `steam_id` must carry: the recipient's
/// own token when the recipient is one of our bots. (the reference fetches a
/// foreign account's token from Steam; what must never happen is
/// sending the SENDER's token, which the old loot paths did — Steam
/// validates the token against the recipient.)
fn peer_trade_token(steam_id: u64) -> Option<String> {
    let token = peer_handle(steam_id)?.config_snapshot().steam_trade_token?;
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// The `json_tradeoffer` document for one chunk of a loot/transfer/
/// completed-sets offer. Steam's schema is from the SENDER's point
/// of view: `me.assets` are the items the sender gives (the ones
/// selected from the sender's own inventory) and `them.assets` are
/// items requested FROM the recipient. Putting the sender's items
/// under `them` (the audit-4 severe) asked the recipient to hand
/// over assets it does not own, so every such offer was refused —
/// or, for asset IDs that happened to exist on the other side,
/// would have requested the wrong items entirely. These paths only
/// ever give, never request, so `them.assets` stays empty.
fn build_trade_offer(chunk: &[(u64, u32)]) -> serde_json::Value {
    let assets: Vec<serde_json::Value> = chunk
        .iter()
        .map(|(asset_id, amount)| {
            serde_json::json!({
                "appid": 753, "contextid": "6", "amount": amount,
                "assetid": asset_id
            })
        })
        .collect();
    serde_json::json!({
        "newversion": true, "version": 4,
        "me": { "assets": assets, "currency": [], "ready": false },
        "them": { "assets": [], "currency": [], "ready": false }
    })
}

/// The Referer a browser submitting the new-offer form would send:
/// the offer page for this partner, addressed by account ID (the
/// SteamID64 minus the individual-account base), carrying the trade
/// token when the offer does.
/// The reference's `WalletBalance` (a decimal amount) and `WalletCurrency`
/// from the client's (cents, currency code) wallet report. Unknown
/// wallet reports 0/0, as the reference does before Steam reports one. The
/// amount is built as an exact decimal string, never via f64.
fn wallet_json(wallet: Option<(i64, i32)>) -> (serde_json::Value, serde_json::Value) {
    match wallet {
        Some((cents, currency)) => {
            let sign = if cents < 0 { "-" } else { "" };
            let abs = cents.unsigned_abs();
            let text = format!("{sign}{}.{:02}", abs / 100, abs % 100);
            let balance = text
                .parse::<serde_json::Number>()
                .map(serde_json::Value::Number)
                .unwrap_or_else(|_| serde_json::json!(0));
            (balance, serde_json::json!(currency))
        }
        None => (serde_json::json!(0), serde_json::json!(0)),
    }
}

fn trade_offer_referer(dest_id: u64, dest_token: Option<&str>) -> String {
    const INDIVIDUAL_BASE: u64 = 76_561_197_960_265_728;
    match dest_id.checked_sub(INDIVIDUAL_BASE) {
        Some(account_id) if account_id > 0 && account_id <= u64::from(u32::MAX) => {
            let mut url =
                format!("https://steamcommunity.com/tradeoffer/new/?partner={account_id}");
            if let Some(token) = dest_token.filter(|t| !t.is_empty()) {
                url.push_str("&token=");
                url.push_str(token);
            }
            url
        }
        _ => "https://steamcommunity.com/tradeoffer/new/".to_owned(),
    }
}

impl BotHandle {
    fn fake_in(
        name: String,
        config: xrf_config::BotConfig,
        ma: Option<MaData>,
        config_dir: PathBuf,
    ) -> Arc<Self> {
        let bot = Bot::new(name.clone(), config, FakeSteamClient::default());
        let core_cancel = bot.cancel_flag();
        Arc::new_cyclic(|weak| Self {
            name: name.clone(),
            inner: Inner::Fake(Mutex::new(bot)),
            core_cancel,
            client_cancel: None,
            creation_claim: Mutex::new(CreationClaim::Open),
            paused: Mutex::new(false),
            retired: std::sync::atomic::AtomicBool::new(false),
            pause_gen: std::sync::atomic::AtomicU64::new(0),
            ma: Mutex::new(ma),
            ma_lock: Mutex::new(()),
            tokens_path: None,
            awaiting_probe: Mutex::new(None),
            guard_rejections_probe: None,
            manual_code: None,
            last_known: Mutex::new((false, None, None, None, false)),
            last_details: Mutex::new(None),
            pending_trade_confirmations: Mutex::new(std::collections::BTreeMap::new()),
            confirmation_lock: Mutex::new(()),
            bgr_count_cache: Mutex::new(None),
            lifecycle: Mutex::new((LifecycleState::Stopped, 0)),
            persisted_tokens: Mutex::new(None),
            config_dir,
            global_blacklist: Mutex::new(std::collections::BTreeSet::new()),
            farming_loop_started: std::sync::atomic::AtomicBool::new(false),
            guest_pass_retries: Mutex::new(std::collections::BTreeSet::new()),
            guest_pass_backoff: Mutex::new(xrf_core::ItemRetryBackoff::new()),
            auth_terminal: std::sync::atomic::AtomicBool::new(false),
            db_lock: Mutex::new(()),
            bgr_processing: std::sync::atomic::AtomicBool::new(false),
            loop_alive: std::sync::atomic::AtomicBool::new(true),
            weak_self: weak.clone(),
            op_lock: OpLock::new(),
            start_epoch: std::sync::atomic::AtomicU64::new(0),
            op_stopped: std::sync::atomic::AtomicBool::new(true),
            discovery_schedule: Mutex::new(None),
            db_corrupt_logged: std::sync::atomic::AtomicBool::new(false),
            db_corrupt: std::sync::atomic::AtomicBool::new(false),
            stopped_by_user_memory: Mutex::new(None),
            handled_trades: Mutex::new(std::collections::BTreeMap::new()),
            handled_gifts: Mutex::new(std::collections::BTreeSet::new()),
        })
    }

    #[cfg(feature = "steamkit")]
    fn live(
        name: String,
        config: xrf_config::BotConfig,
        ma: Option<MaData>,
        tokens_path: PathBuf,
        config_dir: PathBuf,
    ) -> Arc<Self> {
        let client = xrf_steam::SteamKitClient::new().expect("steamkit client init");
        let awaiting_probe = client.awaiting_probe();
        let manual_code = client.manual_code_slot();
        let guard_rejections_probe = client.guard_rejections_probe();
        let client_cancel = {
            use xrf_steam::SteamClient as _;
            client.cancel_flag()
        };
        let bot = Bot::new(name.clone(), config, client);
        let core_cancel = bot.cancel_flag();
        Arc::new_cyclic(|weak| Self {
            name: name.clone(),
            inner: Inner::Live(Mutex::new(bot)),
            core_cancel,
            client_cancel,
            creation_claim: Mutex::new(CreationClaim::Open),
            paused: Mutex::new(false),
            retired: std::sync::atomic::AtomicBool::new(false),
            pause_gen: std::sync::atomic::AtomicU64::new(0),
            ma: Mutex::new(ma),
            ma_lock: Mutex::new(()),
            tokens_path: Some(tokens_path),
            awaiting_probe: Mutex::new(Some(awaiting_probe)),
            guard_rejections_probe: Some(guard_rejections_probe),
            manual_code: Some(manual_code),
            last_known: Mutex::new((false, None, None, None, false)),
            last_details: Mutex::new(None),
            pending_trade_confirmations: Mutex::new(std::collections::BTreeMap::new()),
            confirmation_lock: Mutex::new(()),
            bgr_count_cache: Mutex::new(None),
            lifecycle: Mutex::new((LifecycleState::Stopped, 0)),
            persisted_tokens: Mutex::new(None),
            config_dir,
            global_blacklist: Mutex::new(std::collections::BTreeSet::new()),
            farming_loop_started: std::sync::atomic::AtomicBool::new(false),
            guest_pass_retries: Mutex::new(std::collections::BTreeSet::new()),
            guest_pass_backoff: Mutex::new(xrf_core::ItemRetryBackoff::new()),
            auth_terminal: std::sync::atomic::AtomicBool::new(false),
            db_lock: Mutex::new(()),
            bgr_processing: std::sync::atomic::AtomicBool::new(false),
            loop_alive: std::sync::atomic::AtomicBool::new(true),
            weak_self: weak.clone(),
            op_lock: OpLock::new(),
            start_epoch: std::sync::atomic::AtomicU64::new(0),
            op_stopped: std::sync::atomic::AtomicBool::new(true),
            discovery_schedule: Mutex::new(None),
            db_corrupt_logged: std::sync::atomic::AtomicBool::new(false),
            db_corrupt: std::sync::atomic::AtomicBool::new(false),
            stopped_by_user_memory: Mutex::new(None),
            handled_trades: Mutex::new(std::collections::BTreeMap::new()),
            handled_gifts: Mutex::new(std::collections::BTreeSet::new()),
        })
    }

    /// Load the bot's farming state sources (execution-plan items 2+10):
    /// priority queue + farming blacklist from `<bot>.db`, the global
    /// idling blacklist, and the global farming limits.
    fn configure_farming(
        &self,
        global_blacklist: &std::collections::BTreeSet<u32>,
        max_farming_time_hours: u8,
        farming_delay_minutes: u8,
        min_farming_delay_after_block_minutes: u8,
    ) {
        let _ = self.configure_farming_inner(
            global_blacklist,
            max_farming_time_hours,
            farming_delay_minutes,
            min_farming_delay_after_block_minutes,
            false,
        );
    }

    fn set_connection_options(&self, protocols: i32, timeout_secs: u8) {
        match &self.inner {
            Inner::Fake(bot) => bot
                .lock_recover()
                .set_connection_options(protocols, timeout_secs),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot
                .lock_recover()
                .set_connection_options(protocols, timeout_secs),
        }
    }

    /// Non-blocking configure_farming for live global-config
    /// apply (audit-8): false when the bot mutex is busy (a logon
    /// in flight) so the caller can retry in the background
    /// instead of stalling the save behind it.
    fn configure_farming_try(
        &self,
        global_blacklist: &std::collections::BTreeSet<u32>,
        max_farming_time_hours: u8,
        farming_delay_minutes: u8,
        min_farming_delay_after_block_minutes: u8,
    ) -> bool {
        self.configure_farming_inner(
            global_blacklist,
            max_farming_time_hours,
            farming_delay_minutes,
            min_farming_delay_after_block_minutes,
            true,
        )
    }

    fn configure_farming_inner(
        &self,
        global_blacklist: &std::collections::BTreeSet<u32>,
        max_farming_time_hours: u8,
        farming_delay_minutes: u8,
        min_farming_delay_after_block_minutes: u8,
        try_only: bool,
    ) -> bool {
        *self.global_blacklist.lock_recover() = global_blacklist.clone();
        // load_db (not a silent unwrap_or_default): a corrupt
        // database must fail closed and be logged, not silently
        // clear the farming blacklist/priority it held.
        let db = self.load_db();
        let db_corrupt = self.db_corrupt.load(std::sync::atomic::Ordering::SeqCst);
        let mut blacklist = global_blacklist.clone();
        blacklist.extend(db.farming_blacklist_app_ids.iter().copied());
        macro_rules! apply {
            ($bot:expr) => {{
                if try_only {
                    match $bot.try_lock() {
                        Ok(mut b) => {
                            if !db_corrupt {
                                b.set_farming_priority(db.farming_priority_queue_app_ids.clone());
                                b.set_idling_blacklist(blacklist);
                            }
                            b.set_farming_limits(
                                max_farming_time_hours,
                                farming_delay_minutes,
                                min_farming_delay_after_block_minutes,
                            );
                            true
                        }
                        Err(_) => false,
                    }
                } else {
                    let mut b = $bot.lock_recover();
                    if !db_corrupt {
                        b.set_farming_priority(db.farming_priority_queue_app_ids.clone());
                        b.set_idling_blacklist(blacklist);
                    }
                    b.set_farming_limits(
                        max_farming_time_hours,
                        farming_delay_minutes,
                        min_farming_delay_after_block_minutes,
                    );
                    true
                }
            }};
        }
        match &self.inner {
            Inner::Fake(bot) => apply!(bot),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => apply!(bot),
        }
    }

    fn set_lifecycle(&self, state: LifecycleState) -> u64 {
        let mut lifecycle = self.lifecycle.lock_recover();
        lifecycle.0 = state;
        lifecycle.1 += 1;
        lifecycle.1
    }

    fn begin_lifecycle(&self, state: LifecycleState) -> u64 {
        self.set_lifecycle(state)
    }

    fn lifecycle_generation(&self) -> u64 {
        self.lifecycle.lock_recover().1
    }

    fn finish_lifecycle(&self, generation: u64, state: LifecycleState) {
        let mut lifecycle = self.lifecycle.lock_recover();
        if lifecycle.1 == generation {
            lifecycle.0 = state;
        }
    }

    fn mark_queued(&self) {
        // Queued is only the wait before a start begins: marking a
        // bot that is already Starting/Running/Stopping as queued
        // overwrote the truthful state (and bumped the generation,
        // so the real operation could no longer settle it).
        let mut lifecycle = self.lifecycle.lock_recover();
        if matches!(
            lifecycle.0,
            LifecycleState::Stopped | LifecycleState::Queued
        ) {
            lifecycle.0 = LifecycleState::Queued;
            lifecycle.1 += 1;
        }
    }

    /// The lifecycle the panel should render. Stored transitional
    /// states win; settled states are cross-checked against the bot
    /// itself so a lost connection (reconnect pending) reads as
    /// starting and an unexpectedly online bot reads as running.
    fn lifecycle_state(&self) -> LifecycleState {
        let stored = self.lifecycle.lock_recover().0;
        match stored {
            LifecycleState::Queued | LifecycleState::Stopping => return stored,
            LifecycleState::Starting => return stored,
            LifecycleState::Stopped | LifecycleState::Running => {}
        }
        if self.awaiting_input_probe() != 0 {
            return LifecycleState::Starting;
        }
        let (online, enabled) = match &self.inner {
            Inner::Fake(bot) => match bot.try_lock() {
                Ok(b) => (
                    matches!(b.state, BotState::Online | BotState::Farming),
                    b.config.enabled,
                ),
                Err(_) => return stored,
            },
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => match bot.try_lock() {
                Ok(b) => (
                    matches!(b.state, BotState::Online | BotState::Farming),
                    b.config.enabled,
                ),
                Err(_) => return stored,
            },
        };
        if online {
            LifecycleState::Running
        } else if stored == LifecycleState::Running
            && enabled
            && !self.is_stopped_by_user()
            && !self.auth_terminal()
        {
            // Was running, now down, and the farming loop will
            // reconnect it automatically: that is a start in process,
            // not a settled stop the user should restart manually.
            LifecycleState::Starting
        } else {
            LifecycleState::Stopped
        }
    }

    fn connection_lost(&self) -> bool {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().connection_lost(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().connection_lost(),
        }
    }

    fn farming_tick(&self, elapsed: std::time::Duration) {
        // Catch token rotations from paths that never build a web
        // session (audit-5); cheap when unchanged.
        self.persist_session_tokens_if_changed();
        // The reference's OnFriendsList invite handling rides the same loop
        // (the reference reacts in the CM callback; we poll once a minute).
        let owner = *STEAM_OWNER_ID.lock_recover();
        match &self.inner {
            Inner::Fake(bot) => {
                let mut bot = bot.lock_recover();
                bot.farming_tick(elapsed);
                bot.process_friend_invites(owner);
            }
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => {
                let mut bot = bot.lock_recover();
                bot.farming_tick(elapsed);
                bot.process_friend_invites(owner);
            }
        }
    }

    /// Badge discovery without holding the bot mutex across the
    /// network walk (#2): begin (lock) -> scrape (lock-free,
    /// turnstile-serialized) -> finish (lock, stale discarded).
    fn refresh_farming(&self) -> bool {
        let job = match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().begin_discovery(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().begin_discovery(),
        };
        let outcome = self.scrape_discovery(&job);
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().finish_discovery(outcome),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().finish_discovery(outcome),
        }
    }

    /// The lock-free, panic-guarded badge scrape for a job snapshot.
    fn scrape_discovery(&self, job: &xrf_core::DiscoveryJob) -> xrf_core::DiscoveryOutcome {
        match &self.inner {
            Inner::Fake(_) => xrf_core::Bot::<FakeSteamClient>::scrape_discovery_guarded(job),
            #[cfg(feature = "steamkit")]
            Inner::Live(_) => {
                xrf_core::Bot::<xrf_steam::SteamKitClient>::scrape_discovery_guarded(job)
            }
        }
    }

    /// Start the core bot with the initial badge discovery scraped
    /// WITHOUT the bot mutex (audit-4), like the periodic path:
    /// begin_start (lock, logon) -> scrape (lock-free) ->
    /// finish_start_discovery (lock). The start still completes
    /// only after discovery, so callers see the same outcome; the
    /// panel just stays responsive during the badge walk.
    fn start_core(&self) -> Result<(), String> {
        let job = match &self.inner {
            Inner::Fake(bot) => bot
                .lock_recover()
                .begin_start()
                .map_err(|e| format!("{e:?}"))?,
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot
                .lock_recover()
                .begin_start()
                .map_err(|e| format!("{e:?}"))?,
        };
        if let Some(job) = job {
            let outcome = self.scrape_discovery(&job);
            match &self.inner {
                Inner::Fake(bot) => {
                    bot.lock_recover().finish_start_discovery(outcome);
                }
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => {
                    bot.lock_recover().finish_start_discovery(outcome);
                }
            }
        }
        Ok(())
    }

    /// RESET with the badge walk outside the bot mutex (audit-4).
    fn reset_core(&self) {
        let job = match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().begin_reset(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().begin_reset(),
        };
        let outcome = self.scrape_discovery(&job);
        match &self.inner {
            Inner::Fake(bot) => {
                bot.lock_recover().finish_reset_discovery(outcome);
            }
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => {
                bot.lock_recover().finish_reset_discovery(outcome);
            }
        }
    }

    fn with_config<T>(&self, read: impl FnOnce(&xrf_config::BotConfig) -> T) -> T {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().with_config(read),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().with_config(read),
        }
    }

    fn min_farming_delay_after_block_minutes(&self) -> u8 {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().min_farming_delay_after_block_minutes(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().min_farming_delay_after_block_minutes(),
        }
    }

    /// The reference's `Bot.GetAccess` for the trading engine.
    fn get_access(&self, steam_id: u64, owner_id: u64) -> u8 {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().get_access(steam_id, owner_id),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().get_access(steam_id, owner_id),
        }
    }

    /// The reference's `Actions.GetFirstSteamMasterID`: the smallest SteamID
    /// holding an explicit Master permission (never the bot itself),
    /// falling back to the global SteamOwnerID.
    fn first_master_id(&self) -> u64 {
        let cfg = self.config_snapshot();
        let self_id = self.steam_id().unwrap_or(0);
        cfg.steam_user_permissions
            .iter()
            .filter(|(id, access)| {
                **id > 0 && **id != self_id && **access == xrf_config::e_bot_access::MASTER
            })
            .map(|(id, _)| *id)
            .min()
            .unwrap_or_else(|| {
                let owner = *STEAM_OWNER_ID.lock_recover();
                if owner > 0 && owner != self_id {
                    owner
                } else {
                    0
                }
            })
    }

    /// Post a trade offer with the given (asset_id, amount) items to a
    /// SteamID, the reference's `WebHandler.SendTradeOffer` core as already
    /// proven by LOOT/TRANSFER: chunked at the reference's MaxItemsPerTrade,
    /// mobile-confirmed when needed, inventory notifications dismissed
    /// when configured.
    fn send_items_to_id(
        &self,
        dest_id: u64,
        dest_token: Option<String>,
        items: &[(u64, u32)],
    ) -> Result<String, String> {
        if items.is_empty() {
            return Ok("There is nothing to send.".into());
        }
        let session = self
            .web_session()
            .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
        let mut offer_ids: Vec<String> = Vec::new();
        let mut total: u64 = 0;
        for chunk in items.chunks(xrf_core::trading::MAX_ITEMS_PER_TRADE as usize) {
            total = total.saturating_add(chunk.iter().fold(0u64, |acc, (_, amount)| {
                acc.saturating_add(u64::from(*amount))
            }));
            let offer = build_trade_offer(chunk);
            let mut params = vec![
                ("sessionid".to_owned(), session.session_id().to_owned()),
                ("serverid".to_owned(), "1".to_owned()),
                ("partner".to_owned(), dest_id.to_string()),
                ("tradeoffermessage".to_owned(), String::new()),
                ("json_tradeoffer".to_owned(), offer.to_string()),
                ("captcha".to_owned(), String::new()),
            ];
            if let Some(token) = &dest_token {
                params.push((
                    "trade_offer_create_params".to_owned(),
                    serde_json::json!({ "trade_offer_access_token": token }).to_string(),
                ));
            }
            // Steam Community rejects trade-offer creation POSTs
            // without a Referer naming the new-offer page (the same
            // page a browser would have submitted from), like the
            // accept endpoint already handled in web.rs.
            let referer = trade_offer_referer(dest_id, dest_token.as_deref());
            let (status, body) = session.post_form_with_referer(
                "https://steamcommunity.com/tradeoffer/new/send",
                &params,
                &referer,
            )?;
            if status != 200 {
                return Err(format!("Trade offer failed with HTTP {status}."));
            }
            let value: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("Invalid trade response: {e}"))?;
            match value.get("strError") {
                None | Some(serde_json::Value::Null) => {}
                Some(serde_json::Value::String(error)) if error.trim().is_empty() => {}
                Some(serde_json::Value::String(error)) => {
                    return Err(format!("Steam refused the trade offer: {error}"));
                }
                Some(_) => {
                    return Err("Invalid trade response: malformed strError.".into());
                }
            }
            // A created offer must carry a usable numeric ID;
            // "?" used to be reported as a sent offer.
            let offer_id = match value.get("tradeofferid") {
                Some(serde_json::Value::String(id))
                    if id.parse::<u64>().is_ok_and(|id| id != 0) =>
                {
                    id.clone()
                }
                Some(serde_json::Value::Number(id)) if id.as_u64().is_some_and(|id| id != 0) => {
                    id.to_string()
                }
                _ => {
                    return Err(
                        "Invalid trade response: Steam returned no usable trade offer ID.".into(),
                    );
                }
            };
            let needs_confirmation = match value.get("needs_mobile_confirmation") {
                None | Some(serde_json::Value::Null) => false,
                Some(serde_json::Value::Bool(flag)) => *flag,
                Some(_) => {
                    return Err(format!(
                        "Trade offer {offer_id} was created but Steam's confirmation flag was malformed; check it in the Steam app."
                    ));
                }
            };
            if needs_confirmation {
                // Audit-5 mobile confirmation honest: an offer
                // Steam holds for mobile confirmation is NOT sent
                // until confirmed. The old code ignored the
                // confirmation result and reported "Sent" while
                // the offer sat unconfirmed (no maFile, Steam
                // refusal, confirmation not yet listed).
                let confirmed = match offer_id.parse::<u64>() {
                    Ok(offer_num) => {
                        self.handle_confirmations(true, Some(vec![offer_num]), Some(2))
                    }
                    Err(_) => Err("Steam returned no usable trade offer ID.".to_owned()),
                };
                if let Err(e) = confirmed {
                    return Err(format!(
                        "Trade offer {offer_id} was created but NOT mobile-confirmed ({e}); it will not complete until confirmed in the Steam app.{}",
                        if offer_ids.is_empty() {
                            String::new()
                        } else {
                            format!(
                                " Earlier {} {} {} sent.",
                                plural(offer_ids.len() as u64, "offer", "offers"),
                                offer_ids.join(", "),
                                plural(offer_ids.len() as u64, "was", "were")
                            )
                        }
                    ));
                }
            }
            offer_ids.push(offer_id);
        }
        if self.config_snapshot().bot_behaviour
            & xrf_config::e_bot_behaviour::DISMISS_INVENTORY_NOTIFICATIONS
            != 0
        {
            session.mark_inventory();
        }
        Ok(format!(
            "Sent {} {} with {total} {} to {dest_id}.",
            plural(offer_ids.len() as u64, "trade offer", "trade offers"),
            offer_ids.join(", "),
            plural(total, "item", "items")
        ))
    }

    /// The reference's `Actions.SendInventory` (loot form): every tradable item
    /// of the given types goes to the first master, carrying the
    /// MASTER's trade token (Steam validates it against the
    /// recipient).
    fn send_loot(
        &self,
        types: &std::collections::BTreeSet<xrf_config::EAssetType>,
    ) -> Result<String, String> {
        let master = self.first_master_id();
        if master == 0 {
            return Err("No master is defined for looting.".into());
        }
        if master == self.steam_id().unwrap_or(0) {
            return Err("Refusing to send a trade offer to itself.".into());
        }
        let items = self.inventory_items()?;
        let selected: Vec<(u64, u32)> = items
            .iter()
            .filter(|i| i.tradable && types.contains(&i.asset_type()))
            .filter_map(|i| i.asset_id.parse::<u64>().ok().map(|id| (id, i.amount)))
            .filter(|(id, _)| *id != 0)
            .collect();
        if selected.is_empty() {
            return Ok("There is nothing to send.".into());
        }
        let token = peer_trade_token(master);
        self.send_items_to_id(master, token, &selected)
    }

    /// The reference's `OnSendItemsTimer`: the SendTradePeriod timer exists only
    /// when the period is set, LootableTypes is non-empty, and some
    /// user holds Master access; it loots LootableTypes to the master.
    fn send_loot_scheduled(&self) {
        let cfg = self.config_snapshot();
        if cfg.send_trade_period == 0 || cfg.lootable_types.is_empty() {
            return;
        }
        // The reference's timer gate is "a master exists"; first_master_id
        // (which send_loot uses) also falls back to the global
        // SteamOwnerID, so gating only on SteamUserPermissions made
        // the timer never fire for owner-only setups.
        if self.first_master_id() == 0 {
            return;
        }
        match self.send_loot(&cfg.lootable_types) {
            Ok(msg) if msg == "There is nothing to send." => elog(
                xrf_steam::LogLevel::Debug,
                &format!("{}: Scheduled loot: nothing to send.", self.name),
            ),
            Ok(msg) => elog(
                xrf_steam::LogLevel::Info,
                &format!("{}: Scheduled loot sent. {msg}", self.name),
            ),
            Err(e) => elog(
                xrf_steam::LogLevel::Error,
                &format!("{}: Scheduled loot failed: {e}", self.name),
            ),
        }
    }

    /// The reference's `Bot.SendCompletedSets` for `CompleteTypesToSend`: items
    /// forming complete badge sets (of the configured types, in games
    /// Steam shows as craftable) go to the first master. The reference triggers
    /// this from the inventory-changed CM notification, which
    /// steamkit-rs does not expose; our trigger is the trade-check
    /// round (and it runs only when types are configured).
    fn send_completed_sets(&self) {
        use xrf_core::trading::{complete_set_items, Asset, AssetType};
        let complete_types = self.with_config(|c| c.complete_types_to_send.clone());
        if complete_types.is_empty() {
            return;
        }
        let master = self.first_master_id();
        if master == 0 || master == self.steam_id().unwrap_or(0) {
            return;
        }
        let Some(session) = self.web_session() else {
            return;
        };
        // Badge rescrape serialized with farming discovery (#1).
        let craftable = {
            let _turn = xrf_steam::web::badge_scrape_turnstile();
            session.badge_craftable_app_ids_paced(self.min_farming_delay_after_block_minutes())
        };
        let Some(craftable) = craftable else { return };
        if craftable.is_empty() {
            return;
        }
        let Ok(items) = session.inventory_trade_items() else {
            return;
        };
        let assets: Vec<Asset> = items.iter().map(Asset::from_trade_item).collect();
        let gdb_path = self.config_dir.join("XRF.db");
        // Load under the global DB lock, release it for all network
        // work, merge-save by reloading (#1): the lock never spans
        // HTTP and concurrent writers' counts are preserved.
        let mut counts = {
            let _gdb_guard = GLOBAL_DB_LOCK.lock_recover();
            match xrf_config::database::GlobalDatabase::load(&gdb_path) {
                Ok(gdb) => gdb.card_counts_per_game,
                Err(e) => {
                    elog(xrf_steam::LogLevel::Error, &format!(
                        "{}: Global database {} is corrupt or unreadable ({e}); completed-sets round skipped.",
                        self.name,
                        gdb_path.display()
                    ));
                    return;
                }
            }
        };
        let relevant: std::collections::BTreeSet<u32> = assets
            .iter()
            .map(|a| a.real_app_id)
            .filter(|app| craftable.contains(app))
            .collect();
        let missing: Vec<u32> = relevant
            .iter()
            .copied()
            .filter(|app| !counts.contains_key(app))
            .collect();
        let mut fetched: std::collections::BTreeMap<u32, u8> = Default::default();
        let mut fetch_failed = false;
        if !missing.is_empty() {
            let _turn = xrf_steam::web::badge_scrape_turnstile();
            for (index, app) in missing.iter().enumerate() {
                if index > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
                let count = session.card_count_for_game(*app);
                if count == 0 {
                    fetch_failed = true;
                    break;
                }
                fetched.insert(*app, count);
            }
        }
        if !fetched.is_empty() {
            let _gdb_guard = GLOBAL_DB_LOCK.lock_recover();
            match xrf_config::database::GlobalDatabase::load(&gdb_path) {
                Ok(mut gdb) => {
                    for (app, count) in &fetched {
                        gdb.card_counts_per_game.entry(*app).or_insert(*count);
                    }
                    counts = gdb.card_counts_per_game.clone();
                    let _ = gdb.save(&gdb_path);
                }
                Err(e) => {
                    elog(xrf_steam::LogLevel::Error, &format!(
                        "{}: Global database {} is corrupt or unreadable ({e}); completed-sets round skipped.",
                        self.name,
                        gdb_path.display()
                    ));
                    return;
                }
            }
        }
        if fetch_failed {
            return; // The reference aborts the round on a failed fetch.
        }
        let types: std::collections::BTreeSet<AssetType> = complete_types
            .iter()
            .map(|t| AssetType::from_u8(*t))
            .collect();
        let selected = complete_set_items(&assets, &craftable, &counts, &types);
        if selected.is_empty() {
            return;
        }
        let send_items: Vec<(u64, u32)> = selected.iter().map(|a| (a.asset_id, a.amount)).collect();
        match self.send_items_to_id(master, peer_trade_token(master), &send_items) {
            Ok(msg) if msg == "There is nothing to send." => elog(
                xrf_steam::LogLevel::Debug,
                &format!("{}: Completed sets: nothing to send.", self.name),
            ),
            Ok(msg) => elog(
                xrf_steam::LogLevel::Info,
                &format!("{}: Completed sets sent. {msg}", self.name),
            ),
            Err(e) => elog(
                xrf_steam::LogLevel::Error,
                &format!("{}: Completed sets send failed: {e}", self.name),
            ),
        }
    }

    /// The reference's `OnGuestPassList` + `Actions.AcceptGuestPasses`: with
    /// `AcceptGifts` enabled, redeem every guest pass Steam lists for
    /// redemption, once each (HandledGifts dedupe). A pass whose
    /// redemption keeps failing backs off per item (15 minutes, then
    /// hourly) instead of being retried on every loop tick.
    fn accept_guest_passes(&self) {
        if !self.config_snapshot().accept_gifts {
            return;
        }
        // Snapshot, not drain: until Steam has listed passes this
        // session there is nothing to act on, and a pass missing
        // from the latest list has disappeared (redeemed elsewhere,
        // expired, revoked) so its handled/retry/backoff state is
        // evicted instead of lingering for the process lifetime.
        let Some(passes) = (match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().guest_passes_snapshot(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().guest_passes_snapshot(),
        }) else {
            return;
        };
        let listed: std::collections::BTreeSet<u64> = passes.into_iter().collect();
        self.handled_gifts
            .lock_recover()
            .retain(|gid| listed.contains(gid));
        self.guest_pass_retries
            .lock_recover()
            .retain(|gid| listed.contains(gid));
        self.guest_pass_backoff.lock_recover().retain_keys(&listed);
        let now = std::time::Instant::now();
        for gid in listed {
            if self.handled_gifts.lock_recover().contains(&gid) {
                continue;
            }
            if !self.guest_pass_backoff.lock_recover().due(&gid, now) {
                continue;
            }
            self.handled_gifts.lock_recover().insert(gid);
            let ok = match &self.inner {
                Inner::Fake(bot) => bot.lock_recover().redeem_guest_pass(gid),
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => bot.lock_recover().redeem_guest_pass(gid),
            };
            if ok {
                elog(
                    xrf_steam::LogLevel::Info,
                    &format!("{}: Guest pass {gid} accepted.", self.name),
                );
                self.guest_pass_retries.lock_recover().remove(&gid);
                self.guest_pass_backoff.lock_recover().note_success(&gid);
            } else {
                let failures = self
                    .guest_pass_backoff
                    .lock_recover()
                    .note_failure(gid, now);
                if failures >= xrf_core::MAX_ITEM_ATTEMPTS {
                    // Terminal: Steam refused this pass on every
                    // attempt across the full escalating schedule.
                    // Keep it handled (no more retries) until it
                    // disappears from Steam list, which evicts it.
                    elog(xrf_steam::LogLevel::Error, &format!(
                        "{}: Guest pass {gid} refused {failures} {}; giving up until it disappears from the guest pass list.",
                        self.name,
                        plural(u64::from(failures), "time", "times")
                    ));
                    self.guest_pass_retries.lock_recover().remove(&gid);
                } else {
                    elog(
                        xrf_steam::LogLevel::Warn,
                        &format!(
                            "{}: Guest pass {gid} could not be accepted; will retry.",
                            self.name
                        ),
                    );
                    self.handled_gifts.lock_recover().remove(&gid);
                    self.guest_pass_retries.lock_recover().insert(gid);
                }
            }
        }
    }

    /// Audit-8 trade security snapshot: every input a trade
    /// decision depends on, rebuilt per offer and rechecked
    /// before acting. A round can take minutes (inventory, hold
    /// lookup, accept, confirmation); the old round-start
    /// snapshot let later offers accept under Master access /
    /// blacklist / preferences the user had already revoked.
    fn trade_security_snapshot(
        &self,
        other_id: u64,
    ) -> (TradeSecuritySnapshot, xrf_core::trading::TradeContext) {
        let cfg = self.config_snapshot();
        let owner = *STEAM_OWNER_ID.lock_recover();
        let snapshot = TradeSecuritySnapshot {
            bot_behaviour: cfg.bot_behaviour,
            trading_preferences: cfg.trading_preferences,
            matchable_types: cfg.matchable_types.clone(),
            owner,
            all_bots: live_bot_ids(),
            trading_blacklist: self.load_db().trading_blacklist_steam_ids,
            max_trade_hold_duration: *MAX_TRADE_HOLD_DURATION.lock_recover(),
            partner_access: self.get_access(other_id, owner),
        };
        let context = xrf_core::trading::TradeContext {
            partner_access: snapshot.partner_access,
            partner_blacklisted: snapshot.trading_blacklist.contains(&other_id),
            partner_is_bot: snapshot.all_bots.contains(&other_id),
            trading_preferences: snapshot.trading_preferences,
            matchable_types: snapshot
                .matchable_types
                .iter()
                .map(|t| xrf_core::trading::AssetType::from_u8(*t))
                .collect(),
            max_trade_hold_duration: snapshot.max_trade_hold_duration,
        };
        (snapshot, context)
    }

    /// The reference's `Trading.ParseTrades` round: fetch the active received
    /// offers over the web API, decide each with the ported
    /// `ShouldAcceptTrade`, and act (accept + mobile-confirm, or
    /// decline for blacklisted partners and — with RejectInvalidTrades
    /// — rejected ones). Driven by the TradeCheckPeriod timer in the
    /// bot loop; the reference's additional trigger (the CM trading
    /// notification) has no steamkit-rs equivalent.
    fn process_trades(&self) {
        use xrf_core::trading::{
            should_accept_trade, trade_needs_hold_duration, Asset, TradeOfferView, TradeResult,
        };
        let cfg = self.config_snapshot();
        if cfg.bot_behaviour & xrf_config::e_bot_behaviour::DISABLE_INCOMING_TRADES_PARSING != 0 {
            return;
        }
        let Some(session) = self.web_session() else {
            return;
        };
        let offers = match session.get_trade_offers() {
            Ok(offers) => offers,
            Err(e) => {
                elog(
                    xrf_steam::LogLevel::Error,
                    &format!("{}: Trade offer check failed.", self.name),
                );
                elog(
                    xrf_steam::LogLevel::Debug,
                    &format!("{}: Trade offer check failed: {e}", self.name),
                );
                return;
            }
        };
        let active: Vec<_> = offers
            .into_iter()
            .filter(|offer| offer.state == 2 && !offer.is_our_offer)
            .collect();
        // "New" for the log line: active, not decided in an
        // earlier round, and not an accepted offer still waiting
        // on its mobile confirmation.
        let new_offers = {
            let handled = self.handled_trades.lock_recover();
            let pending = self.pending_trade_confirmations.lock_recover();
            active
                .iter()
                .filter(|offer| {
                    !handled.contains_key(&offer.id) && !pending.contains_key(&offer.id)
                })
                .count()
        };
        elog(
            xrf_steam::LogLevel::Info,
            &match new_offers {
                0 => format!("{}: No new trade offers.", self.name),
                1 => format!("{}: 1 new trade offer received.", self.name),
                n => format!("{}: {n} new trade offers received.", self.name),
            },
        );
        // Evict handled-trade records for offers Steam no longer
        // lists as active (accepted, declined, cancelled, expired),
        // plus a 7-day catch-all: an ignored/rejected-not-declined
        // outcome is re-decided at most weekly instead of pinning
        // the ID for the process lifetime.
        {
            let active_ids: std::collections::BTreeSet<u64> =
                active.iter().map(|offer| offer.id).collect();
            let now = std::time::Instant::now();
            self.handled_trades.lock_recover().retain(|id, at| {
                active_ids.contains(id)
                    && now.duration_since(*at) < std::time::Duration::from_secs(7 * 24 * 3600)
            });
            self.pending_trade_confirmations
                .lock_recover()
                .retain(|id, _| active_ids.contains(id));
        }
        if active.is_empty() {
            return;
        }
        let mut handled_sets: std::collections::BTreeSet<xrf_core::trading::SetKey> =
            std::collections::BTreeSet::new();
        let mut inventory: Option<Vec<Asset>> = None;
        for offer_data in active {
            if offer_data.malformed {
                // Never decide a half-parsed offer: a dropped
                // items_to_give entry once made an exchange look
                // like a donation. Leave it for a later round
                // (Steam may answer cleanly then) / manual handling.
                elog(
                    xrf_steam::LogLevel::Warn,
                    &format!(
                        "{}: Trade offer {} skipped because Steam's response was malformed.",
                        self.name, offer_data.id
                    ),
                );
                continue;
            }
            let pending_snapshot = self
                .pending_trade_confirmations
                .lock_recover()
                .get(&offer_data.id)
                .cloned();
            if let Some(accepted_snapshot) = pending_snapshot {
                // Already accepted; only the mobile confirmation
                // is outstanding. Retry that alone — re-accepting
                // an accepted offer repeats the accept call. But
                // recheck the policy first: blacklisting the
                // partner, revoking access or changing trading
                // preferences after the accept must not let the
                // confirmation complete under the old rules.
                let (current_snapshot, _) = self.trade_security_snapshot(offer_data.other_id);
                if !crate::confirmation_policy_still_valid(
                    &accepted_snapshot,
                    &current_snapshot,
                    offer_data.other_id,
                ) {
                    elog(xrf_steam::LogLevel::Warn, &format!(
                        "{}: Trade offer {} mobile confirmation deferred: trading security settings changed since the accept; confirm it manually if it should still complete.",
                        self.name, offer_data.id
                    ));
                    continue;
                }
                match self.handle_confirmations(true, Some(vec![offer_data.id]), Some(2)) {
                    Ok(_) => {
                        self.pending_trade_confirmations
                            .lock_recover()
                            .remove(&offer_data.id);
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!(
                                "{}: Trade offer {} mobile-confirmed.",
                                self.name, offer_data.id
                            ),
                        );
                    }
                    Err(e) => elog(
                        xrf_steam::LogLevel::Warn,
                        &format!(
                            "{}: Trade offer {} mobile confirmation failed ({e}); will retry.",
                            self.name, offer_data.id
                        ),
                    ),
                }
                continue;
            }
            {
                let mut handled = self.handled_trades.lock_recover();
                if handled.contains_key(&offer_data.id) {
                    continue; // Already decided in an earlier round.
                }
                handled.insert(offer_data.id, std::time::Instant::now());
            }
            let view = TradeOfferView {
                id: offer_data.id,
                other_id: offer_data.other_id,
                items_to_give: offer_data
                    .items_to_give
                    .iter()
                    .map(Asset::from_trade_item)
                    .collect(),
                items_to_receive: offer_data
                    .items_to_receive
                    .iter()
                    .map(Asset::from_trade_item)
                    .collect(),
            };
            // Fresh security snapshot for THIS offer (audit-8).
            let (snapshot, context) = self.trade_security_snapshot(view.other_id);
            if snapshot.bot_behaviour & xrf_config::e_bot_behaviour::DISABLE_INCOMING_TRADES_PARSING
                != 0
            {
                self.handled_trades.lock_recover().remove(&view.id);
                return;
            }
            let cfg_trading_preferences = snapshot.trading_preferences;
            let cfg_bot_behaviour = snapshot.bot_behaviour;
            let hold_duration = if trade_needs_hold_duration(&view, &context) {
                session
                    .get_trade_offer(view.id)
                    .ok()
                    .flatten()
                    .filter(|offer| !offer.malformed)
                    .map(|offer| escrow_hold_days(offer.escrow_end_date))
            } else {
                None
            };
            // The reference fetches the inventory only on the neutrality path;
            // mirror that: fetch once per round, only when an offer
            // can actually reach the check, filtered to its sets.
            let needs_inventory = !view.items_to_give.is_empty()
                && cfg_trading_preferences & xrf_config::e_trading_preferences::STEAM_TRADE_MATCHER
                    != 0
                && cfg_trading_preferences & xrf_config::e_trading_preferences::MATCH_EVERYTHING
                    == 0;
            let offer_inventory: Vec<Asset> = if needs_inventory {
                if inventory.is_none() {
                    inventory = session
                        .inventory_trade_items()
                        .map(|items| items.iter().map(Asset::from_trade_item).collect())
                        .ok();
                }
                let wanted: std::collections::BTreeSet<xrf_core::trading::SetKey> =
                    view.items_to_give.iter().map(|item| item.key()).collect();
                inventory
                    .as_ref()
                    .map(|items| {
                        items
                            .iter()
                            .filter(|item| wanted.contains(&item.key()))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let result = should_accept_trade(
                &view,
                &context,
                &offer_inventory,
                hold_duration,
                &mut handled_sets,
            );
            elog(
                xrf_steam::LogLevel::Debug,
                &format!(
                    "{}: Trade offer {} from {}: {result:?}.",
                    self.name, view.id, view.other_id
                ),
            );
            // Audit-8: recheck the security snapshot immediately
            // before acting on a consequential decision. If
            // access/blacklist/preferences changed while this
            // offer was being evaluated, defer it to the next
            // round under the new rules instead of acting on the
            // stale decision.
            if matches!(
                result,
                TradeResult::Accepted | TradeResult::Blacklisted | TradeResult::Rejected
            ) {
                let (now_snapshot, _) = self.trade_security_snapshot(view.other_id);
                if now_snapshot != snapshot {
                    elog(xrf_steam::LogLevel::Warn, &format!(
                        "{}: Trade offer {} deferred: trading security settings changed mid-round; it will be re-decided next round.",
                        self.name, view.id
                    ));
                    self.handled_trades.lock_recover().remove(&view.id);
                    continue;
                }
            }
            match result {
                TradeResult::Accepted => match session.accept_trade_offer(view.id) {
                    Ok(needs_confirmation) => {
                        // Keep the handled record: Steam may keep
                        // listing the offer as active briefly, and
                        // removing it re-decided and re-accepted it
                        // next round. Eviction happens when it
                        // leaves the active list.
                        if needs_confirmation {
                            // Audit-5: never report an accepted
                            // trade as done while its mobile
                            // confirmation failed — log it plainly;
                            // the offer stays active and a later
                            // round retries. The policy recheck
                            // runs again here: the accept itself
                            // took time, and a settings change
                            // during it defers the confirmation
                            // to the pending path instead.
                            let (current_snapshot, _) = self.trade_security_snapshot(view.other_id);
                            if !crate::confirmation_policy_still_valid(
                                &snapshot,
                                &current_snapshot,
                                view.other_id,
                            ) {
                                self.pending_trade_confirmations
                                    .lock_recover()
                                    .insert(view.id, snapshot.clone());
                                elog(xrf_steam::LogLevel::Warn, &format!(
                                    "{}: Trade offer {} accepted but mobile confirmation deferred: trading security settings changed during the accept.",
                                    self.name, view.id
                                ));
                            } else {
                                match self.handle_confirmations(true, Some(vec![view.id]), Some(2))
                                {
                                    Ok(_) => elog(
                                        xrf_steam::LogLevel::Info,
                                        &format!(
                                            "{}: Trade offer {} accepted and mobile-confirmed.",
                                            self.name, view.id
                                        ),
                                    ),
                                    Err(e) => {
                                        self.pending_trade_confirmations
                                            .lock_recover()
                                            .insert(view.id, snapshot.clone());
                                        elog(xrf_steam::LogLevel::Warn, &format!(
                                            "{}: Trade offer {} accepted but mobile confirmation failed ({e}); confirmation will be retried, the accept will not be repeated.",
                                            self.name, view.id
                                        ));
                                    }
                                }
                            }
                        }
                        if !needs_confirmation {
                            elog(
                                xrf_steam::LogLevel::Info,
                                &format!("{}: Trade offer {} accepted.", self.name, view.id),
                            );
                        }
                        if cfg_bot_behaviour
                            & xrf_config::e_bot_behaviour::DISMISS_INVENTORY_NOTIFICATIONS
                            != 0
                        {
                            session.mark_inventory();
                        }
                    }
                    Err(e) => {
                        self.handled_trades.lock_recover().remove(&view.id);
                        elog(
                            xrf_steam::LogLevel::Error,
                            &format!(
                                "{}: Accepting trade offer {} failed: {e}",
                                self.name, view.id
                            ),
                        );
                    }
                },
                TradeResult::Blacklisted => {
                    // A failed decline retries next round; a
                    // successful one keeps its handled record so a
                    // lagging active listing is not declined again.
                    if !session.decline_trade_offer(view.id) {
                        elog(
                            xrf_steam::LogLevel::Warn,
                            &format!(
                                "{}: Declining trade offer {} failed; will retry.",
                                self.name, view.id
                            ),
                        );
                        self.handled_trades.lock_recover().remove(&view.id);
                    }
                }
                TradeResult::Rejected
                    if cfg_bot_behaviour & xrf_config::e_bot_behaviour::REJECT_INVALID_TRADES
                        != 0 =>
                {
                    // Same handling as the Blacklisted arm.
                    if !session.decline_trade_offer(view.id) {
                        elog(
                            xrf_steam::LogLevel::Warn,
                            &format!(
                                "{}: Declining trade offer {} failed; will retry.",
                                self.name, view.id
                            ),
                        );
                        self.handled_trades.lock_recover().remove(&view.id);
                    }
                }
                TradeResult::TryAgain | TradeResult::RetryAfterOthers => {
                    self.handled_trades.lock_recover().remove(&view.id);
                }
                _ => {}
            }
        }
    }

    fn farming_delay_minutes(&self) -> u8 {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().farming_delay_minutes(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().farming_delay_minutes(),
        }
    }

    /// The latest badge discovery was rate-limited (HTTP 429) and
    /// none has succeeded since.
    fn badge_rate_limited(&self) -> bool {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().badge_rate_limited(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().badge_rate_limited(),
        }
    }

    /// Minutes until the next periodic badge discovery: the
    /// MinFarmingDelayAfterBlock wait while rate-limited, the sooner
    /// retry after a transient ordinary failure, the normal
    /// FarmingDelay cadence otherwise.
    fn next_discovery_delay_minutes(&self) -> u64 {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().next_discovery_delay_minutes(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().next_discovery_delay_minutes(),
        }
    }

    /// The handle-owned discovery schedule, created on first use
    /// with the interval the logon-time discovery outcome dictates.
    /// Returns (offset_secs, next_in_secs) for logging.
    fn ensure_discovery_schedule(&self) -> (u64, u64) {
        let delay = self.farming_delay_minutes();
        let interval = self.next_discovery_delay_minutes();
        let mut schedule = self.discovery_schedule.lock_recover();
        let schedule =
            schedule.get_or_insert_with(|| DiscoverySchedule::new(&self.name, delay, interval));
        (schedule.offset_secs, schedule.next_in_secs)
    }

    /// Reset the discovery countdown after a fresh logon discovery
    /// (manual Stop/Start included): the next periodic scrape waits
    /// the full outcome interval plus the phase offset instead of
    /// firing on a nearly-due pre-stop schedule.
    fn reset_discovery_schedule(&self) {
        let delay = self.farming_delay_minutes();
        let interval = self.next_discovery_delay_minutes();
        let mut schedule = self.discovery_schedule.lock_recover();
        match schedule.as_mut() {
            Some(schedule) => schedule.reset(interval),
            None => {
                *schedule = Some(DiscoverySchedule::new(&self.name, delay, interval));
            }
        }
    }

    fn discovery_due(&self, elapsed_secs: u64) -> bool {
        self.ensure_discovery_schedule();
        self.discovery_schedule
            .lock_recover()
            .as_mut()
            .map(|schedule| schedule.tick(elapsed_secs))
            .unwrap_or(false)
    }

    fn discovery_note_result(&self) -> u64 {
        let interval = self.next_discovery_delay_minutes();
        self.ensure_discovery_schedule();
        self.discovery_schedule
            .lock_recover()
            .as_mut()
            .map(|schedule| schedule.note_result(interval))
            .unwrap_or(interval)
    }

    /// The background farming engine: every minute the bot accrues played
    /// time (solo/batch re-evaluation, MaxFarmingTime), and every
    /// FarmingDelay minutes the badge data is re-scraped (the reference's farming
    /// loop cadence). Started once per handle, on first successful start.
    fn ensure_farming_loop(&self) {
        use std::sync::atomic::Ordering;
        if self.is_retired() {
            return;
        }
        if self.farming_loop_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(handle) = self.weak_self.upgrade() else {
            return;
        };
        std::thread::spawn(move || {
            // Defense in depth: a panic in any loop work (discovery
            // parsing, trading, invites) restarts the loop instead
            // of killing it for the process lifetime. The discovery
            // schedule lives on the handle, so it survives.
            loop {
                let run_handle = handle.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    run_farming_loop(&run_handle);
                }));
                if outcome.is_ok() || !handle.loop_alive.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                elog(
                    xrf_steam::LogLevel::Error,
                    &format!(
                        "{}: Farming loop panicked; restarting it in 1 minute.",
                        handle.name
                    ),
                );
                std::thread::sleep(std::time::Duration::from_secs(60));
                if !handle.loop_alive.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
            }
        });
    }
}

/// One farming-loop lifetime for a handle (see ensure_farming_loop).
fn run_farming_loop(handle: &Arc<BotHandle>) {
    let handle = handle.clone();
    {
        let mut minutes: u32 = 0;
        let mut reconnect_failures: u32 = 0;
        let mut next_reconnect_at: u32 = 0;
        let mut trade_acc_secs: u64 = 0;
        let mut send_acc_secs: u64 = 0;
        let mut bgr_acc_secs: u64 = 0;
        // Periodic badge discovery on a per-bot phase (see
        // DiscoverySchedule): the first wait already honors the
        // block delay when the logon-time discovery was
        // rate-limited, plus this bot offset in the window.
        let (discovery_offset, discovery_next) = handle.ensure_discovery_schedule();
        elog(xrf_steam::LogLevel::Debug, &format!(
            "{}: Badge discovery offset {discovery_offset} {} within a {}-minute window; next discovery in {discovery_next} {}.",
            handle.name,
            plural(discovery_offset, "second", "seconds"),
            handle.farming_delay_minutes().max(1),
            plural(discovery_next, "second", "seconds")
        ));
        if handle.badge_rate_limited() {
            log_badge_rate_limited(&handle.name, handle.next_discovery_delay_minutes());
        }
        let mut last_tick = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            // The handle was replaced (config save, rename) or the
            // bot was deleted: this loop belongs to a dead handle
            // and must stop acting for it.
            if !handle.loop_alive.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            // Credit real elapsed time: a trade round or a badge
            // refresh can take minutes of HTTP work, and crediting
            // a flat 60 s per iteration made every period timer
            // (and the played-hours accrual) drift behind the
            // wall clock.
            let elapsed = last_tick.elapsed();
            last_tick = std::time::Instant::now();
            let elapsed_secs = elapsed.as_secs().max(1);
            minutes += (elapsed_secs / 60) as u32;
            // Auto-reconnect (execution-plan item 3): an unexpected
            // CM disconnect is healed by logging on again with the
            // stored refresh token, with exponential backoff
            // (1, 2, 5, 15, 30, ... minutes between attempts). The
            // attempt also runs when the bot is DOWN after a failed
            // (re)start: gating it on is_running() made one
            // transient failure permanent, because the failed start
            // left the bot Stopped and the retry branch sat below
            // the gate. Bots the user stopped (persistent marker)
            // or disabled are always left alone.
            let down = !handle.is_running();
            let lost = handle.connection_lost();
            if (lost || down)
                && minutes >= next_reconnect_at
                && handle.with_config(|c| c.enabled)
                && !handle.is_stopped_by_user()
                && !handle.auth_terminal()
            {
                elog(
                    xrf_steam::LogLevel::Warn,
                    &format!(
                        "{}: {}; reconnect attempt {}.",
                        handle.name,
                        if lost {
                            "Connection lost"
                        } else {
                            "Bot is down"
                        },
                        reconnect_failures + 1
                    ),
                );
                let _ = handle.stop_inner();
                match handle.start_inner() {
                    Ok(_) => {
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!("{}: Reconnected.", handle.name),
                        );
                        reconnect_failures = 0;
                        next_reconnect_at = 0;
                        // The reconnect logon already ran a
                        // discovery: schedule the next one from
                        // its outcome (block delay if it 429ed).
                        let interval = handle.discovery_note_result();
                        if handle.badge_rate_limited() {
                            log_badge_rate_limited(&handle.name, interval);
                        }
                    }
                    Err(e) => {
                        reconnect_failures += 1;
                        let backoff = [1u32, 2, 5, 15, 30]
                            .get((reconnect_failures - 1) as usize)
                            .copied()
                            .unwrap_or(30);
                        elog(
                            xrf_steam::LogLevel::Warn,
                            &format!(
                                "{}: Reconnect failed: {e}. Retrying in {backoff} {}.",
                                handle.name,
                                plural(u64::from(backoff), "minute", "minutes")
                            ),
                        );
                        next_reconnect_at = minutes + backoff;
                    }
                }
                continue;
            }
            if down {
                continue;
            }
            // Played time only accrues on a live connection.
            if !lost {
                handle.farming_tick(elapsed.min(std::time::Duration::from_secs(300)));
            }
            // Register our SteamID for other bots' trading checks.
            if let Some(id) = handle.steam_id() {
                register_bot_id(id, &handle.name);
            }
            // The reference's TradeCheckTimer (TradeCheckPeriod minutes),
            // driven by accumulated real time, not tick counts.
            trade_acc_secs += elapsed_secs;
            let trade_period = u64::from(handle.with_config(|c| c.trade_check_period));
            if trade_period > 0 && trade_acc_secs >= trade_period * 60 {
                trade_acc_secs = 0;
                handle.process_trades();
                handle.send_completed_sets();
            }
            // The reference's SendItemsTimer (SendTradePeriod hours).
            send_acc_secs += elapsed_secs;
            let send_period = u64::from(handle.with_config(|c| c.send_trade_period));
            if send_period > 0 && send_acc_secs >= send_period * 3600 {
                send_acc_secs = 0;
                handle.send_loot_scheduled();
            }
            handle.accept_guest_passes();
            // Background redeemer retry cadence: a pass that
            // stopped on a rate limit/transport failure retries
            // every 15 minutes while the bot stays logged on.
            bgr_acc_secs += elapsed_secs;
            if bgr_acc_secs >= 15 * 60 {
                bgr_acc_secs = 0;
                handle.process_background_redeemer();
            }
            if handle.discovery_due(elapsed_secs) {
                handle.refresh_farming();
                let interval = handle.discovery_note_result();
                if handle.badge_rate_limited() {
                    log_badge_rate_limited(&handle.name, interval);
                }
            }
        }
    }
}

/// Record a store-artwork miss, bounded: entries older than a day
/// expire (the store may describe the app by then) and the map is
/// capped oldest-first, so details polling cannot grow it forever.
/// Claim artwork fetches for this call (audit-6 dedup):
/// concurrent details polls for several bots used to fetch the
/// same uncached app in parallel. Claimed ids are skipped by
/// other calls (their artwork fills in on a later poll, from
/// the cache) and released when this call's batch finishes.
fn claim_image_fetches(
    inflight: &mut std::collections::HashSet<u32>,
    ids: impl IntoIterator<Item = u32>,
    limit: usize,
) -> Vec<u32> {
    // Global cap across concurrent details calls, not just per
    // call: many bots polling at once each claimed a full batch
    // of distinct ids and spawned unbounded store fetches.
    const MAX_IMAGE_FETCHES_GLOBAL: usize = 16;
    let limit = limit.min(MAX_IMAGE_FETCHES_GLOBAL.saturating_sub(inflight.len()));
    let mut claimed = Vec::new();
    for id in ids {
        if claimed.len() >= limit {
            break;
        }
        if inflight.insert(id) {
            claimed.push(id);
        }
    }
    claimed
}

fn note_image_miss(misses: &mut std::collections::HashMap<u32, std::time::Instant>, app_id: u32) {
    const MAX_IMAGE_MISSES: usize = 4096;
    let now = std::time::Instant::now();
    misses.retain(|_, at| now.duration_since(*at) < std::time::Duration::from_secs(24 * 3600));
    misses.insert(app_id, now);
    while misses.len() > MAX_IMAGE_MISSES {
        let oldest = misses.iter().min_by_key(|(_, at)| *at).map(|(id, _)| *id);
        match oldest {
            Some(oldest) => {
                misses.remove(&oldest);
            }
            None => break,
        }
    }
}

/// Merge a busy-bot skeleton over the last full details answer:
/// games/online/wallet come from the cache (they only change
/// under the bot mutex that is currently busy), while lifecycle,
/// required-input, pause, config and counters come from the
/// skeleton (lock-free / file-backed, so they are current). A
/// settled-stopped lifecycle always wins outright — a cached
/// "running" must never resurrect a stopped bot in the panel.
fn merge_busy_details(
    mut cached: serde_json::Value,
    skeleton: serde_json::Value,
) -> serde_json::Value {
    let lifecycle = skeleton
        .get("LifecycleState")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if matches!(lifecycle, "stopped" | "stopping") {
        return skeleton;
    }
    for key in [
        "BotConfig",
        "KeepRunning",
        "LifecycleState",
        "RequiredInput",
        "AwaitingDeviceConfirmation",
        "GuardCodeRejected",
        "HasMobileAuthenticator",
        "GamesToRedeemInBackgroundCount",
        "BadgeRateLimited",
        "BadgeDiscoveryBlockedUntil",
    ] {
        if let Some(value) = skeleton.get(key) {
            cached[key] = value.clone();
        }
    }
    if let (Some(cached_farmer), Some(skeleton_farmer)) = (
        cached
            .get_mut("CardsFarmer")
            .and_then(|v| v.as_object_mut()),
        skeleton.get("CardsFarmer").and_then(|v| v.as_object()),
    ) {
        if let Some(paused) = skeleton_farmer.get("Paused") {
            cached_farmer.insert("Paused".into(), paused.clone());
        }
    }
    cached
}

impl BotHandle {
    /// The reference's full `Bot` object for the IPC (the panel's dashboard data).
    fn details(&self) -> serde_json::Value {
        // One try_lock snapshot (#2): a busy bot (logon/discovery
        // finish) answers with the skeleton instead of blocking,
        // and there is no check-then-relock race.
        type Snapshot = (
            xrf_core::BotState,
            Option<u64>,
            Vec<u32>,
            Vec<xrf_core::FarmGame>,
            bool,
            serde_json::Value,
            Option<String>,
            u8,
            bool,
            u32,
            Option<(i64, i32)>,
            bool,
        );
        let snapshot: Option<Snapshot> = match &self.inner {
            Inner::Fake(bot) => bot.try_lock().ok().map(|mut b| {
                b.refresh_playing_blocked();
                (
                    b.state,
                    b.steam_id(),
                    b.played_games().to_vec(),
                    b.farming_games(),
                    b.is_paused(),
                    serde_json::to_value(&b.config).unwrap_or(serde_json::Value::Null),
                    b.avatar_hash(),
                    b.awaiting_input(),
                    b.playing_blocked(),
                    b.playing_blocked_app_id(),
                    b.wallet(),
                    b.badge_rate_limited(),
                )
            }),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.try_lock().ok().map(|mut b| {
                b.refresh_playing_blocked();
                (
                    b.state,
                    b.steam_id(),
                    b.played_games().to_vec(),
                    b.farming_games(),
                    b.is_paused(),
                    serde_json::to_value(&b.config).unwrap_or(serde_json::Value::Null),
                    b.avatar_hash(),
                    b.awaiting_input(),
                    b.playing_blocked(),
                    b.playing_blocked_app_id(),
                    b.wallet(),
                    b.badge_rate_limited(),
                )
            }),
        };
        let busy = snapshot.is_none();
        let mut value = match snapshot {
            Some(snapshot) => self.details_full(snapshot),
            None => self.details_skeleton(),
        };
        if let Some(config) = value.get_mut("BotConfig") {
            mask_secret_fields(config, BOT_SECRET_FIELDS);
        }
        if busy {
            // Serve the last full answer with the skeleton's live
            // fields merged over it, instead of empty games and a
            // zeroed clock flickering in for one poll.
            if let Some(cached) = self.last_details.lock_some().and_then(|c| c.clone()) {
                return merge_busy_details(cached, value);
            }
            return value;
        }
        *self.last_details.lock_recover() = Some(value.clone());
        value
    }

    /// Everything the panel needs to show what a mid-logon bot is
    /// waiting for: the Guard probe is lock-free and the config comes
    /// from the bot's own file.
    fn details_skeleton(&self) -> serde_json::Value {
        let required_input = self.awaiting_input_probe();
        let (online, steam_id, avatar_hash, wallet, badge_rate_limited) = self
            .last_known
            .lock_some()
            .map(|lk| lk.clone())
            .unwrap_or((false, None, None, None, false));
        let (wallet_balance, wallet_currency) = wallet_json(wallet);
        let config_json = xrf_config::read_string_capped(
            &self.config_dir.join(format!("{}.json", self.name)),
            xrf_config::MAX_CONFIG_FILE_BYTES,
        )
        .ok()
        .and_then(|text| xrf_config::BotConfig::from_json(&text).ok())
        .and_then(|cfg| serde_json::to_value(&cfg).ok())
        .unwrap_or(serde_json::Value::Null);
        serde_json::json!({
            "BotName": self.name,
            "CardsFarmer": {
                "CurrentGamesFarming": Vec::<serde_json::Value>::new(),
                "CurrentGamesPlaying": Vec::<serde_json::Value>::new(),
                "GamesToFarm": Vec::<serde_json::Value>::new(),
                "Paused": *self.paused.lock_recover(),
                "TimeRemaining": "00:00:00"
            },
            "GamesToRedeemInBackgroundCount": self.bgr_count(),
            "HasMobileAuthenticator": self.ma.lock_recover().is_some(),
            "IsConnectedAndLoggedOn": online,
            "IsPlayingPossible": true,
            "PlayingBlocked": false,
            "PlayingBlockedAppID": 0,
            "PlayingBlockedGameName": "",
            "BadgeRateLimited": badge_rate_limited,
            "BadgeDiscoveryBlockedUntil": self.badge_blocked_until(badge_rate_limited),
            "PublicIP": null,
            "s_SteamID": steam_id.map(|id| id.to_string()),
            "AccountFlags": 0,
            "AvatarHash": avatar_hash,
            "RequiredInput": if required_input == 6 { 0 } else { required_input },
            "AwaitingDeviceConfirmation": required_input == 6,
            "GuardCodeRejected": self.guard_rejections_count(),
            "BotConfig": config_json,
            "KeepRunning": config_json.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(false),
            "LifecycleState": self.lifecycle_state().as_str(),
            "Nickname": null,
            "QrChallengeURL": null,
            "SteamID": steam_id.unwrap_or(0),
            "WalletBalance": wallet_balance,
            // No delayed-balance source exists in the client; the reference
            // reports the pending part separately, we honestly
            // report none rather than inventing a split.
            "WalletBalanceDelayed": 0,
            "WalletCurrency": wallet_currency
        })
    }

    fn details_full(
        &self,
        snapshot: (
            xrf_core::BotState,
            Option<u64>,
            Vec<u32>,
            Vec<xrf_core::FarmGame>,
            bool,
            serde_json::Value,
            Option<String>,
            u8,
            bool,
            u32,
            Option<(i64, i32)>,
            bool,
        ),
    ) -> serde_json::Value {
        let (
            state,
            steam_id,
            played,
            games,
            paused,
            config_json,
            avatar_hash,
            required_input,
            playing_blocked,
            playing_blocked_app_id,
            wallet,
            badge_rate_limited,
        ) = snapshot;
        let (wallet_balance, wallet_currency) = wallet_json(wallet);
        // Games the bot is playing right now (its idle/manual
        // selection when not farming): the panel displays farming games
        // from CurrentGamesFarming, but an idling bot otherwise
        // leaves its page blank even though Steam shows it in-game.
        // Names come from the persistent AppID cache; an app the
        // cache has never seen keeps an empty name and the panel
        // falls back to the AppID.
        let now = xrf_steam::app_id_cache::now_secs();
        // Artwork for every game this page displays (playing +
        // farming): newer store assets live under a hashed CDN path
        // that cannot be templated from the AppID, so the real
        // header_image URL is resolved once per app from the public
        // appdetails endpoint and kept in the AppID cache. Apps the
        // store cannot describe are remembered for this process, so
        // a details poll never turns into a fetch loop.
        static IMAGE_MISSES: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashMap<u32, std::time::Instant>>,
        > = std::sync::OnceLock::new();
        let image_misses =
            IMAGE_MISSES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut images: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
        // Two phases, and the shared cache lock is never held across
        // the network: phase one (locked, in-memory only) splits the
        // ids into cached artwork and misses; phase two fetches the
        // misses with the lock released and stores the results under
        // a fresh lock. Holding that lock across an HTTP request once
        // wedged every details call and every bot creation behind one
        // stalled store request (2026-12-08).
        let mut miss_ids: Vec<u32> = Vec::new();
        {
            let cache = xrf_steam::app_id_cache::shared().lock_some();
            let mut ids: Vec<u32> = played.iter().copied().filter(|id| *id != 0).collect();
            ids.extend(games.iter().map(|g| g.app_id));
            ids.sort_unstable();
            ids.dedup();
            for id in ids {
                let cached = cache
                    .as_ref()
                    .and_then(|c| c.fresh(id, now))
                    .map(|e| e.image.clone());
                if let Some(url) = cached {
                    if !url.is_empty() {
                        images.insert(id, url);
                        continue;
                    }
                }
                if image_misses
                    .lock_some()
                    .map(|s| {
                        s.get(&id)
                            .map(|at| at.elapsed() < std::time::Duration::from_secs(24 * 3600))
                            .unwrap_or(false)
                    })
                    .unwrap_or(false)
                {
                    continue;
                }
                miss_ids.push(id);
            }
        }
        if !miss_ids.is_empty() {
            // Bound the work a single details call may do: at most a
            // handful of misses are fetched per call (the panel polls
            // every few seconds, so artwork fills in progressively —
            // a bot with hundreds of uncached farming games otherwise
            // serializes minutes of store fetches into its first
            // details calls after every restart), and the batch runs
            // in parallel so one slow app cannot serialize the rest.
            static IMAGE_INFLIGHT: std::sync::OnceLock<
                std::sync::Mutex<std::collections::HashSet<u32>>,
            > = std::sync::OnceLock::new();
            let inflight = IMAGE_INFLIGHT
                .get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
            let batch: Vec<u32> = {
                let mut set = inflight.lock_recover();
                claim_image_fetches(&mut set, miss_ids, 8)
            };
            let results: Vec<(u32, Option<(String, String, String)>)> =
                std::thread::scope(|scope| {
                    let handles: Vec<_> = batch
                        .iter()
                        .map(|&id| {
                            scope.spawn(move || (id, xrf_steam::app_id_cache::fetch_store_info(id)))
                        })
                        .collect();
                    handles.into_iter().filter_map(|h| h.join().ok()).collect()
                });
            let mut fetched_any = false;
            for (id, info) in results {
                match info {
                    Some((name, app_type, image)) => {
                        {
                            let mut c = xrf_steam::app_id_cache::shared().lock_recover();
                            c.put_store_info(id, name, app_type, image.clone(), now);
                            fetched_any = true;
                        }
                        if image.is_empty() {
                            {
                                let mut s = image_misses.lock_recover();
                                note_image_miss(&mut s, id);
                            }
                        } else {
                            images.insert(id, image);
                        }
                    }
                    None => {
                        let mut s = image_misses.lock_recover();
                        note_image_miss(&mut s, id);
                    }
                }
            }
            if fetched_any {
                xrf_steam::app_id_cache::schedule_shared_save();
            }
            {
                let mut set = inflight.lock_recover();
                for id in &batch {
                    set.remove(id);
                }
            }
        }
        // The farming-game shape again, now with artwork (the plain
        // closure above predates the `images` map).
        let game = |g: &xrf_core::FarmGame| {
            serde_json::json!({
                "AppID": g.app_id, "GameName": g.name, "CardsRemaining": g.cards_remaining,
                "HoursPlayed": g.hours_played,
                "HeaderImage": images.get(&g.app_id).cloned().unwrap_or_default()
            })
        };
        let playing: Vec<serde_json::Value> = {
            let cache = xrf_steam::app_id_cache::shared().lock_some();
            played
                .iter()
                .filter(|id| **id != 0)
                .map(|id| {
                    let name = cache
                        .as_ref()
                        .and_then(|c| c.fresh(*id, now).map(|e| e.name.clone()))
                        .unwrap_or_default();
                    serde_json::json!({
                        "AppID": id, "GameName": name, "CardsRemaining": 0, "HoursPlayed": 0.0,
                        "HeaderImage": images.get(id).cloned().unwrap_or_default()
                    })
                })
                .collect()
        };
        let farming = state == xrf_core::BotState::Farming;
        let online = matches!(
            state,
            xrf_core::BotState::Online | xrf_core::BotState::Farming
        );
        // Name of the game the user is playing on another device
        // while this bot is occupied, from the AppID cache when it
        // knows the app; empty otherwise (panel falls back to the
        // AppID). No network fetch here: a details poll must stay
        // cheap, and the cache learns the name through ordinary
        // picker/owns traffic.
        let playing_blocked_game_name = if playing_blocked && playing_blocked_app_id != 0 {
            xrf_steam::app_id_cache::shared()
                .lock_some()
                .and_then(|c| c.fresh(playing_blocked_app_id, now).map(|e| e.name.clone()))
                .unwrap_or_default()
        } else {
            String::new()
        };
        {
            let mut lk = self.last_known.lock_recover();
            *lk = (
                online,
                steam_id,
                avatar_hash.clone(),
                wallet,
                badge_rate_limited,
            );
        }
        let current: Vec<&xrf_core::FarmGame> = games
            .iter()
            .filter(|g| played.contains(&g.app_id))
            .collect();
        // reference-style estimate: batch-boost deficit is shared across the
        // batch; afterwards each remaining card drops roughly every
        // 30 minutes of solo play.
        let threshold = config_json
            .get("HoursUntilCardDrops")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let boost = games
            .iter()
            .map(|g| (threshold - f64::from(g.hours_played)).max(0.0))
            .fold(0.0f64, f64::max);
        let solo: f64 = games
            .iter()
            .map(|g| f64::from(g.cards_remaining) * 0.5)
            .sum();
        let total_secs = if (boost + solo).is_finite() {
            ((boost + solo) * 3600.0).min(86_400.0 * 365.0) as u64
        } else {
            0
        };
        let time_remaining = format!(
            "{:02}:{:02}:{:02}",
            total_secs / 3600,
            (total_secs % 3600) / 60,
            total_secs % 60
        );
        serde_json::json!({
            "BotName": self.name,
            "CardsFarmer": {
                "CurrentGamesFarming": if farming { current.iter().map(|g| game(g)).collect::<Vec<_>>() } else { Vec::new() },
                "CurrentGamesPlaying": playing,
                "GamesToFarm": games.iter().map(game).collect::<Vec<_>>(),
                "Paused": paused,
                "TimeRemaining": time_remaining
            },
            "GamesToRedeemInBackgroundCount": self.bgr_count(),
            "HasMobileAuthenticator": self.ma.lock_recover().is_some(),
            "IsConnectedAndLoggedOn": online,
            // The reference's IsPlayingPossible: false while the user plays
            // on another client and this bot is occupied.
            "IsPlayingPossible": !playing_blocked,
            "PlayingBlocked": playing_blocked,
            "PlayingBlockedAppID": playing_blocked_app_id,
            "PlayingBlockedGameName": playing_blocked_game_name,
            // Honest 429 posture: Steam throttled badge discovery
            // and the next attempt is adaptively delayed (see
            // xrf-core discovery_delay_minutes); the panel can
            // show "rate-limited until ..." instead of a bot that
            // silently idles. Epoch seconds, null when not blocked.
            "BadgeRateLimited": badge_rate_limited,
            "BadgeDiscoveryBlockedUntil": self.badge_blocked_until(badge_rate_limited),
            "PublicIP": null,
            "s_SteamID": steam_id.map(|id| id.to_string()),
            "AccountFlags": 0,
            "AvatarHash": avatar_hash,
            // Internal wait value 6 means "approve in the Steam app":
            // The reference's EUserInputType has no such value, so it is reported
            // as its own flag and RequiredInput stays 0 for it.
            "RequiredInput": if required_input == 6 { 0 } else { required_input },
            "AwaitingDeviceConfirmation": required_input == 6,
            "GuardCodeRejected": self.guard_rejections_count(),
            "BotConfig": config_json,
            // The reference's KeepRunning means the bot instance is active (enabled
            // and registered), not "currently connected": the panel renders
            // !KeepRunning as "Disabled" and KeepRunning + !connected as
            // "Offline", which is the distinction that matters there.
            "KeepRunning": config_json.get("Enabled").and_then(|v| v.as_bool()).unwrap_or(false),
            "LifecycleState": self.lifecycle_state().as_str(),
            "Nickname": null,
            "QrChallengeURL": null,
            "SteamID": steam_id.unwrap_or(0),
            // The real balance Steam reported (audit-4: this was
            // hardcoded 0, so the panel always showed an empty
            // wallet). Delayed stays 0: no source reports a
            // pending split.
            "WalletBalance": wallet_balance,
            "WalletBalanceDelayed": 0,
            "WalletCurrency": wallet_currency
        })
    }

    fn set_paused_bot(&self, paused: bool) {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().set_paused(paused),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().set_paused(paused),
        }
    }

    fn state_text(&self) -> String {
        let base = match &self.inner {
            Inner::Fake(bot) => format!("{:?}", bot.lock_recover().state),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => format!("{:?}", bot.lock_recover().state),
        };
        if *self.paused.lock_recover() && base == "Farming" {
            format!("{base} (paused)")
        } else {
            base
        }
    }

    fn is_running(&self) -> bool {
        matches!(
            self.state_text().as_str(),
            "Online" | "Farming" | "Farming (paused)"
        )
    }

    /// Reference behaviour: with a mobile authenticator (.maFile) attached, the bot
    /// generates its own 2FA code at logon time — no phone needed.
    fn arm_mafile_code(&self) {
        let secret = self
            .ma
            .lock_recover()
            .as_ref()
            .map(|ma| ma.shared_secret.clone());
        // Audit-4: install a fresh-code SOURCE, not a precomputed
        // code. The old arm generated the TOTP here, before CM
        // connect and auth-session setup; a slow logon handed Steam
        // a code whose 30-second window had already passed. The
        // authenticator now generates at the moment Steam asks
        // (and regenerates after a rejection). No maFile clears
        // any previously armed source.
        // Audit-8: validate the secret at arm time. An invalid
        // maFile used to install a source that returns None at
        // logon, which declined Steam app approval and then could
        // not produce a code either. Now it is not installed (and
        // logged, without the secret), so app approval stays open.
        let secret = secret.filter(|secret| {
            let valid = mafile_secret_valid(secret);
            if !valid {
                elog(xrf_steam::LogLevel::Warn, &format!(
                    "{}: Stored maFile cannot generate a code and will be ignored for logon; Steam app approval remains available.",
                    self.name
                ));
            }
            valid
        });
        let source: Option<xrf_steam::TwoFactorCodeSource> = secret.map(|secret| {
            let source: xrf_steam::TwoFactorCodeSource = Arc::new(move || {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if now == 0 {
                    return None;
                }
                xrf_core::ma::generate_token_for_time(&secret, now)
            });
            source
        });
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().set_two_factor_code_source(source),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().set_two_factor_code_source(source),
        }
    }

    fn steam_id(&self) -> Option<u64> {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().steam_id(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().steam_id(),
        }
    }

    fn config_snapshot(&self) -> xrf_config::BotConfig {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().config.clone(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().config.clone(),
        }
    }

    /// Apply a new config to this bot WITHOUT ending its session (see
    /// Bot::apply_config): used by config saves that changed nothing
    /// the logon depends on.
    fn apply_config(&self, cfg: xrf_config::BotConfig) {
        // An in-place config save during a creation gate is a
        // manual takeover: rollback must not delete the edited
        // bot afterwards (audit-6).
        let _ = self.claim_manual_takeover();
        // Only a credential-relevant change is a way out of the
        // InvalidPassword terminal state (the other is a manual
        // Start): an unrelated in-place save (idle games, persona)
        // used to clear the latch and resume automatic retries
        // against the same rejected password.
        let old = self.config_snapshot();
        if credential_config_changed(&old, &cfg) {
            self.clear_auth_terminal();
        }
        let farming_changed = old.farming_preferences != cfg.farming_preferences
            || old.farming_orders != cfg.farming_orders
            || old.hours_until_card_drops != cfg.hours_until_card_drops;
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().apply_config(cfg),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().apply_config(cfg),
        }
        if farming_changed && !self.badge_rate_limited() {
            // Farming preference/order/threshold edits used to
            // wait out the whole FarmingDelay before discovery
            // re-evaluated the queue. Bring the next discovery
            // to the next loop tick — unless rate-limited, where
            // the block delay must still be honored.
            if let Some(schedule) = self.discovery_schedule.lock_recover().as_mut() {
                schedule.next_in_secs = schedule.next_in_secs.min(60);
            }
        }
    }

    /// Serialize load-modify-save sequences against the bot database:
    /// token persistence, the stopped-by-user marker, list edits and
    /// the background-redeemer queue used to race each other and
    /// silently overwrite concurrent updates (a lost refresh token
    /// forced a fresh Guard logon; a lost stop marker resurrected a
    /// stopped bot after a restart).
    fn db_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.db_lock.lock_recover()
    }

    /// Epoch seconds when the next badge discovery is due while
    /// rate-limited (from the handle discovery countdown), or
    /// null. Approximate to the farming loop's one-minute tick.
    fn badge_blocked_until(&self, rate_limited: bool) -> Option<u64> {
        if !rate_limited {
            return None;
        }
        let next_in = self
            .discovery_schedule
            .lock_some()
            .and_then(|schedule| schedule.as_ref().map(|s| s.next_in_secs))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Some(now + next_in)
    }

    /// GamesToRedeemInBackgroundCount without re-reading the bot
    /// database on every details poll: the count is cached
    /// against the .db file stamp and re-read only when the file
    /// changes (save_db also invalidates explicitly, covering
    /// same-mtime rewrites).
    fn bgr_count(&self) -> usize {
        let path = self.config_dir.join(format!("{}.db", self.name));
        let stamp = std::fs::metadata(&path)
            .ok()
            .and_then(|meta| meta.modified().ok().map(|mtime| (mtime, meta.len())));
        if let Some((mtime, len)) = stamp {
            if let Some((cached_mtime, cached_len, count)) = *self.bgr_count_cache.lock_recover() {
                if cached_mtime == mtime && cached_len == len {
                    return count;
                }
            }
        }
        let count = self.load_db().games_to_redeem_in_background.len();
        if let Some((mtime, len)) = stamp {
            *self.bgr_count_cache.lock_recover() = Some((mtime, len, count));
        }
        count
    }

    fn load_db(&self) -> xrf_config::database::BotDatabase {
        let path = self.config_dir.join(format!("{}.db", self.name));
        match xrf_config::database::BotDatabase::load(&path) {
            Ok(db) => {
                self.db_corrupt
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                db
            }
            Err(e) => {
                self.db_corrupt
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                // Fail closed, loudly, once: the in-memory default
                // is only a read fallback — save_db refuses to
                // overwrite the corrupt file, so the stored token
                // and stopped-by-user marker survive for manual
                // repair instead of being silently discarded.
                if !self
                    .db_corrupt_logged
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    elog(xrf_steam::LogLevel::Error, &format!(
                        "{}: Database {} is corrupt or unreadable ({e}); it will not be overwritten. Fix or remove the file manually.",
                        self.name,
                        path.display()
                    ));
                }
                xrf_config::database::BotDatabase::default()
            }
        }
    }

    fn save_db(&self, db: &xrf_config::database::BotDatabase) -> Result<(), String> {
        if self.is_retired() {
            // A replaced/renamed/deleted handle must never recreate
            // or overwrite files under its old name: after a
            // delete-then-recreate those files belong to the new bot.
            return Err(format!(
                "Bot {} was replaced or deleted; refusing to save its database.",
                self.name
            ));
        }
        let path = self.config_dir.join(format!("{}.db", self.name));
        if path.exists() {
            if let Err(e) = xrf_config::database::BotDatabase::load(&path) {
                return Err(format!(
                    "Bot {} database is corrupt or unreadable ({e}); refusing to overwrite it.",
                    self.name
                ));
            }
        }
        let saved = db
            .save(&path)
            .map_err(|e| format!("Couldn't save the bot database: {e}"));
        if saved.is_ok() {
            *self.bgr_count_cache.lock_recover() = None;
        }
        saved
    }

    /// The bot's Steam Community inventory (app 753, context 6),
    /// fully paginated: the old single count=5000 fetch silently
    /// truncated inventories past 5000 items, so loot and the panel
    /// never saw the rest.
    fn inventory_items(&self) -> Result<Vec<InvItem>, String> {
        let session = self
            .web_session()
            .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
        Ok(session
            .inventory_detailed_items()?
            .into_iter()
            .map(|item| InvItem {
                asset_id: item.asset_id,
                amount: item.amount,
                market_fee_app: item.market_fee_app,
                tradable: item.tradable,
                marketable: item.marketable,
                type_name: item.type_name,
            })
            .collect())
    }

    fn ma_data(&self) -> Result<MaData, String> {
        self.ma
            .lock_recover()
            .clone()
            .ok_or_else(|| "Mobile authenticator is not enabled on this bot.".to_string())
    }

    /// The reference's device ID resolution: the maFile's `device_id` when present,
    /// otherwise one derived from the SteamID (the reference generates it the same
    /// way when a maFile lacks one).
    fn device_id(&self, ma: &MaData, steam_id: u64) -> String {
        if let Some(id) = &ma.device_id {
            return id.clone();
        }
        use sha1::Digest;
        let digest = sha1::Sha1::digest(steam_id.to_string().as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "android:{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        )
    }

    fn confirmations_session(
        &self,
    ) -> Result<(MaData, xrf_steam::web::WebSession, String), String> {
        let ma = self.ma_data()?;
        let identity = ma
            .identity_secret
            .clone()
            .ok_or_else(|| "Mobile authenticator has no identity secret.".to_string())?;
        let session = self
            .web_session()
            .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
        Ok((ma.clone(), session, identity))
    }

    /// Pending mobile confirmations (mobileconf getlist), in the IPC shape.
    fn confirmations(&self) -> Result<Vec<xrf_core::mobileconf::Confirmation>, String> {
        let (ma, session, identity) = self.confirmations_session()?;
        let steam_id = session.steam_id();
        let time = epoch_secs_now()?;
        let hash = xrf_core::ma::generate_confirmation_hash(&identity, time, Some("conf"))
            .ok_or_else(|| "Could not generate a confirmation hash.".to_string())?;
        let device = self.device_id(&ma, steam_id);
        let url = xrf_core::mobileconf::getlist_url(&device, steam_id, &hash, time);
        let (status, body) = session.get(&url)?;
        if status != 200 {
            return Err(format!("Confirmations request failed with HTTP {status}."));
        }
        xrf_core::mobileconf::parse_getlist(&body)
    }

    /// Accept/decline pending confirmations (mobileconf multiajaxop).
    /// With no creator filter (`None`), all pending confirmations are
    /// handled — the reference's behaviour for 2FAOK/2FANO without arguments.
    /// An explicitly EMPTY filter handles none: it must never widen
    /// to "all" (a malformed request that lost its creator IDs used
    /// to accept/decline everything).
    fn handle_confirmations(
        &self,
        accept: bool,
        creator_ids: Option<Vec<u64>>,
        accepted_type: Option<i32>,
    ) -> Result<Vec<xrf_core::mobileconf::Confirmation>, String> {
        // Serialize confirmation handling per bot (trade round,
        // loot/transfer confirm, manual 2FAOK/2FANO): concurrent
        // handlers listed and submitted the same confirmations.
        let _confirmation_guard = self.confirmation_lock.lock_recover();
        if self.is_retired() {
            return Err(format!("Bot {} was replaced or deleted.", self.name));
        }
        let (ma, session, identity) = self.confirmations_session()?;
        // Audit-5: with an explicit creator filter, "none of the
        // requested confirmations are listed" is not success.
        // The confirmation can lag the trade accept by a few
        // seconds, so retry the listing briefly; still absent is
        // an honest error (the old code returned Ok(empty) and
        // callers reported the trade confirmed).
        let mut selected: Vec<xrf_core::mobileconf::Confirmation> = Vec::new();
        for attempt in 0..4 {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            let pending = self.confirmations()?;
            selected = pending
                .into_iter()
                .filter(|c| {
                    creator_ids
                        .as_ref()
                        .map(|ids| ids.contains(&c.creator_id))
                        .unwrap_or(true)
                        && accepted_type.map(|ty| ty == c.conf_type).unwrap_or(true)
                })
                .collect();
            // Wait for ALL requested creators, not just the
            // first: a subset used to be submitted and reported
            // as full success, stranding the rest.
            let complete = creator_ids
                .as_ref()
                .map(|ids| xrf_core::mobileconf::missing_creator_ids(ids, &selected).is_empty())
                .unwrap_or(true);
            if complete {
                break;
            }
        }
        if let Some(ids) = &creator_ids {
            let missing = xrf_core::mobileconf::missing_creator_ids(ids, &selected);
            if !missing.is_empty() {
                // All-or-nothing: submit none of the subset, so
                // a retry after Steam lists the rest can still
                // complete the whole request exactly once.
                return Err(format!(
                    "No pending mobile confirmation for {} {} — Steam has not listed it (or it was already handled); no confirmations were handled.",
                    plural(missing.len() as u64, "creator", "creators"),
                    missing
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        if selected.is_empty() {
            return Ok(selected);
        }
        let steam_id = session.steam_id();
        let time = epoch_secs_now()?;
        let hash = xrf_core::ma::generate_confirmation_hash(&identity, time, Some("conf"))
            .ok_or_else(|| "Could not generate a confirmation hash.".to_string())?;
        let device = self.device_id(&ma, steam_id);
        let params = xrf_core::mobileconf::multiajaxop_params(
            &device, steam_id, &hash, time, accept, &selected,
        );
        let (status, body) = session.post_form(xrf_core::mobileconf::MULTIAJAXOP_URL, &params)?;
        if status != 200 {
            return Err(format!("Confirmation handling failed with HTTP {status}."));
        }
        xrf_core::mobileconf::parse_multiajaxop(&body)?;
        Ok(selected)
    }

    /// Import a mobile authenticator (the reference's IPC POST
    /// TwoFactorAuthentication): validates the maFile JSON, stores it as
    /// `<bot>.maFile` and activates it for this handle.
    fn import_authenticator(&self, value: &serde_json::Value) -> Result<bool, String> {
        let _ma_guard = self.ma_lock.lock_recover();
        let ma = ma_data_from_json(value)
            .ok_or_else(|| "Invalid mobile authenticator (missing shared_secret).".to_string())?;
        // Account binding (audit-4): a maFile naming a different
        // account than this bot's login/SteamID is refused before
        // anything is stored or activated.
        let login = self.config_snapshot().steam_login;
        if let Some(error) = ma_binding_error(&ma, login.as_deref(), self.steam_id()) {
            return Err(error);
        }
        if self.is_retired() {
            return Err(format!("Bot {} was replaced or deleted.", self.name));
        }
        let path = self.config_dir.join(format!("{}.maFile", self.name));
        let text = serde_json::to_string_pretty(&ma.raw).map_err(|e| e.to_string())?;
        xrf_config::atomic_write(&path, &text)
            .map_err(|e| format!("Couldn't save the authenticator: {e}"))?;
        if self.is_retired() {
            // Deleted/replaced while writing: do not leave a
            // maFile behind for a bot that no longer exists (or
            // for its same-name successor).
            let _ = std::fs::remove_file(&path);
            return Err(format!("Bot {} was replaced or deleted.", self.name));
        }
        *self.ma.lock_recover() = Some(ma);
        self.arm_mafile_code();
        Ok(true)
    }

    /// Remove the mobile authenticator (the reference's IPC DELETE
    /// TwoFactorAuthentication): drops the maFile and deactivates it.
    fn remove_authenticator(&self) -> Result<String, String> {
        let _ma_guard = self.ma_lock.lock_recover();
        let path = self.config_dir.join(format!("{}.maFile", self.name));
        let had_ma = self.ma.lock_recover().is_some();
        if !had_ma && !path.exists() {
            return Err("Mobile authenticator is not enabled on this bot.".into());
        }
        // Delete first and report failure honestly: the old code
        // dropped the in-memory copy, ignored the delete result,
        // and reported success while the maFile (and its secrets)
        // stayed on disk to resurrect at the next start.
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "Couldn't remove the authenticator file {}: {e}",
                    path.display()
                ));
            }
        }
        *self.ma.lock_recover() = None;
        // Disarm the fresh-code source too: a removed maFile must
        // not keep minting codes for the next logon.
        self.arm_mafile_code();
        Ok(format!(
            "Mobile authenticator removed from bot {}.",
            self.name
        ))
    }

    /// Steam web session for this bot (execution-plan item 1).
    /// Audit-5: snapshot under the bot mutex, build outside it —
    /// the build can remint a token (network), brute-force the
    /// parental PIN (KDF) and unlock parental (HTTP), none of
    /// which may stall the panel behind the bot mutex.
    fn web_session(&self) -> Option<xrf_steam::web::WebSession> {
        let job = match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().web_session_job(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().web_session_job(),
        };
        let session = job.build();
        if session.is_some() {
            // A remint during the build rotated the tokens:
            // persist them now (audit-5), not only at start.
            self.persist_session_tokens_if_changed();
        }
        // The reference persists a parental code it validated/recovered itself
        // into the bot config (SetUserInput in OnLoggedOn); mirror that
        // so the code survives restarts in the config file.
        if session.is_some() {
            if let Some(code) = self.parental_code() {
                if self.config_snapshot().steam_parental_code.as_deref() != Some(code.as_str()) {
                    let _ = self.input_property("SteamParentalCode", &code);
                }
            }
        }
        session
    }

    /// The bot's resolved parental code, when family view is active and
    /// a code was determined (the reference's `ValidateSteamParental` outcome).
    fn parental_code(&self) -> Option<String> {
        // Snapshot the handle under the mutex; resolve outside.
        let handle = match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().parental_handle(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().parental_handle(),
        };
        handle.resolution().code
    }

    /// Audit-8 token persist decision, pure for tests: write only
    /// when the snapshot is still the bot's current pair and not
    /// already persisted. The old re-check compared only against
    /// `persisted`, so a stale snapshot that lost the race wrote
    /// over the newer pair and reset `persisted` backwards.
    fn token_persist_decision(
        snapshot: &(String, String),
        persisted: Option<&(String, String)>,
        current: Option<&(String, String)>,
    ) -> bool {
        current == Some(snapshot) && persisted != Some(snapshot)
    }

    /// Persist session tokens when they changed since the last
    /// persist (audit-5 remint persist): a mid-session remint
    /// rotates the refresh token, and the copy on disk — written
    /// at start — may be invalidated by that rotation. A restart
    /// then presented a dead token and forced a fresh Guard
    /// logon. Cheap when unchanged (one try-lock + compare);
    /// skipped while the bot mutex is busy.
    fn persist_session_tokens_if_changed(&self) {
        // (decision helper below: token_persist_decision)
        #[cfg(feature = "steamkit")]
        {
            if self.is_retired() {
                return;
            }
            let Inner::Live(bot) = &self.inner else {
                return;
            };
            let (tokens, account, steam_id) = match bot.try_lock() {
                Ok(bot) => (bot.session_tokens(), bot.account_name(), bot.steam_id()),
                Err(_) => return,
            };
            let Some(tokens) = tokens else { return };
            if tokens.refresh_token.is_empty() {
                return;
            }
            let pair = (tokens.refresh_token.clone(), tokens.access_token.clone());
            {
                let persisted = self.persisted_tokens.lock_recover();
                if persisted.as_ref() == Some(&pair) {
                    return;
                }
            }
            let _db_guard = self.db_guard();
            if self.is_retired() {
                return;
            }
            // Re-check under the db lock against the bot's
            // CURRENT pair (audit-8): if a remint rotated the
            // tokens after our snapshot, abort — the newer pair's
            // own persist (or the next tick) writes it. A busy bot
            // mutex also aborts rather than risk a stale write.
            let current_pair = match bot.try_lock() {
                Ok(bot) => bot
                    .session_tokens()
                    .map(|t| (t.refresh_token, t.access_token)),
                Err(_) => return,
            };
            {
                let persisted = self.persisted_tokens.lock_recover();
                if !Self::token_persist_decision(&pair, persisted.as_ref(), current_pair.as_ref()) {
                    return;
                }
            }
            let mut db = self.load_db();
            if db.refresh_token.as_deref() == Some(pair.0.as_str())
                && db.access_token.as_deref() == Some(pair.1.as_str())
            {
                *self.persisted_tokens.lock_recover() = Some(pair);
                return;
            }
            if let Some(path) = &self.tokens_path {
                let json = serde_json::json!({
                    "refresh_token": tokens.refresh_token,
                    "access_token": tokens.access_token,
                    "new_guard_data": tokens.new_guard_data,
                    "account": account,
                    "steam_id": steam_id,
                });
                let _ = xrf_config::atomic_write(path, &json.to_string());
            }
            db.refresh_token = Some(tokens.refresh_token.clone());
            db.access_token = Some(tokens.access_token.clone());
            if let Some(account) = &account {
                db.refresh_token_account = Some(account.clone());
            }
            if steam_id.is_some() {
                db.refresh_token_steam_id = steam_id;
            }
            if self.save_db(&db).is_ok() {
                *self.persisted_tokens.lock_recover() = Some(pair);
                elog(
                    xrf_steam::LogLevel::Debug,
                    &format!("{}: Session tokens rotated and saved.", self.name),
                );
            }
        }
    }

    /// Drop the bot's cached parental resolution (a fresh
    /// SteamParentalCode arrived through INPUT and must re-validate).
    fn reset_parental_cache(&self) {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().reset_parental_cache(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().reset_parental_cache(),
        }
    }

    fn set_guard_code(&self, code: Option<String>) {
        // An empty or whitespace-only submission is ignored: it must
        // never overwrite or clear a code that is already waiting
        // (audit #4 finding 1). The caller still reports success.
        if code.as_deref().is_some_and(|c| c.trim().is_empty()) {
            return;
        }
        // The in-flight logon first: its authenticator polls this slot,
        // and the bot mutex is held for the whole logon, so the slot is
        // the only way a code reaches a waiting bot. The preset write
        // (for later attempts) is best-effort for the same reason.
        if let Some(slot) = &self.manual_code {
            {
                let mut s = slot.lock_recover();
                *s = code.clone();
            }
        }
        match &self.inner {
            Inner::Fake(_) => {}
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => {
                if let Ok(mut b) = bot.try_lock() {
                    b.set_auth_code(code);
                }
            }
        }
    }

    /// The reference's INPUT TwoFactorAuthentication: a one-time 2FA code to use
    /// at the next logon.
    fn set_two_factor_code(&self, code: Option<String>) {
        // Same empty-submission guard as set_guard_code (audit #4
        // finding 1): an empty value never clears a waiting code.
        if code.as_deref().is_some_and(|c| c.trim().is_empty()) {
            return;
        }
        if let Some(slot) = &self.manual_code {
            {
                let mut s = slot.lock_recover();
                *s = code.clone();
            }
        }
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().set_two_factor_code(code),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => {
                if let Ok(mut b) = bot.try_lock() {
                    b.set_two_factor_code(code);
                }
            }
        }
    }

    fn refresh_token_rejected(&self) -> bool {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().refresh_token_rejected(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().refresh_token_rejected(),
        }
    }

    /// Clear a rejected refresh token from persistent storage (bot
    /// database + tokens file) so no later start presents the dead
    /// token again. Skipped when retired: after a
    /// delete-then-recreate the files under this name belong to the
    /// new bot, not to this handle.
    fn clear_stored_refresh_token(&self) {
        let _db_guard = self.db_guard();
        if self.is_retired() {
            return;
        }
        let mut db = self.load_db();
        if db.refresh_token.is_some()
            || db.access_token.is_some()
            || db.refresh_token_steam_id.is_some()
        {
            db.refresh_token = None;
            db.access_token = None;
            db.refresh_token_account = None;
            db.refresh_token_steam_id = None;
            if let Err(e) = self.save_db(&db) {
                elog(
                    xrf_steam::LogLevel::Warn,
                    &format!(
                        "{}: Could not clear the rejected refresh token: {e}",
                        self.name
                    ),
                );
            }
        }
        if let Some(path) = &self.tokens_path {
            let _ = std::fs::remove_file(path);
        }
        *self.persisted_tokens.lock_recover() = None;
    }

    /// Wait for a retired predecessor under the same name (deleted
    /// or rolled back while its start/stop was still in flight) to
    /// fully settle before this handle logs on: delete-then-recreate
    /// must never run two logons for one account. Aborts promptly
    /// if this handle is itself retired or superseded meanwhile.
    fn wait_for_retired_peers(&self, expected_epoch: Option<u64>) -> Result<(), String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20 * 60);
        loop {
            let blockers: Vec<Arc<BotHandle>> = {
                let mut retired = RETIRED_HANDLES.lock_recover();
                retired.retain(|w| w.strong_count() > 0);
                retired
                    .iter()
                    .filter_map(|w| w.upgrade())
                    .filter(|h| {
                        !std::ptr::eq(h.as_ref(), self)
                            && h.name.eq_ignore_ascii_case(&self.name)
                            && !h.op_stopped.load(std::sync::atomic::Ordering::SeqCst)
                    })
                    .collect()
            };
            if blockers.is_empty() {
                return Ok(());
            }
            if self.is_retired() {
                return Err(format!(
                    "Bot {} was replaced or deleted before it started.",
                    self.name
                ));
            }
            if expected_epoch.is_some_and(|epoch| {
                epoch != self.start_epoch.load(std::sync::atomic::Ordering::SeqCst)
            }) {
                return Err(format!(
                    "Bot {} background start superseded by an explicit Stop.",
                    self.name
                ));
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!(
                    "Bot {} start timed out waiting for its predecessor to stop.",
                    self.name
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    fn start_inner(&self) -> Result<String, String> {
        self.start_inner_checked(None)
    }

    /// Spawn a background start bound to the current start epoch:
    /// an explicit Stop after the spawn bumps the epoch (and sets
    /// the persistent marker), so the spawned thread rechecks both
    /// inside the start and cannot override the stop.
    fn spawn_background_start(self: &Arc<Self>) {
        let epoch = self.start_epoch.load(std::sync::atomic::Ordering::SeqCst);
        self.spawn_background_start_with_epoch(epoch);
    }

    fn spawn_background_start_with_epoch(self: &Arc<Self>, epoch: u64) {
        let handle = self.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle.start_inner_checked(Some(epoch)) {
                log_start_failure(&handle.name, &e);
            }
        });
    }

    fn start_inner_checked(&self, expected_epoch: Option<u64>) -> Result<String, String> {
        use std::sync::atomic::Ordering;
        // Generation at entry: an abort settles the lifecycle
        // only if no newer operation began meanwhile — the old
        // unconditional set overwrote a newer Stopping/Starting
        // and stranded that operation's finish.
        let entry_generation = self.lifecycle_generation();
        if let Err(e) = self.wait_for_retired_peers(expected_epoch) {
            self.finish_lifecycle(entry_generation, LifecycleState::Stopped);
            self.op_stopped.store(true, Ordering::SeqCst);
            return Err(e);
        }
        // Serialize against stops and other starts on this handle.
        // A pending start that loses the race rechecks every
        // validity condition below once it holds the lock.
        let _op_guard = self.op_lock.lock();
        let abort = |handle: &Self, reason: String| -> Result<String, String> {
            handle.finish_lifecycle(entry_generation, LifecycleState::Stopped);
            handle.op_stopped.store(true, Ordering::SeqCst);
            Err(reason)
        };
        if self.is_retired() {
            return abort(
                self,
                format!(
                    "Bot {} was replaced or deleted before it started.",
                    self.name
                ),
            );
        }
        if expected_epoch.is_some_and(|epoch| epoch != self.start_epoch.load(Ordering::SeqCst)) {
            return abort(
                self,
                format!(
                    "Bot {} background start superseded by an explicit Stop.",
                    self.name
                ),
            );
        }
        if self.is_stopped_by_user() {
            return abort(
                self,
                format!(
                    "Bot {} was stopped by the user and stays stopped until Start.",
                    self.name
                ),
            );
        }
        if self.auth_terminal() {
            return abort(
                self,
                format!(
                    "Bot {} automatic start is latched off after an InvalidPassword rejection; fix the credentials or start it manually.",
                    self.name
                ),
            );
        }
        let epoch_at_start = self.start_epoch.load(Ordering::SeqCst);
        // Clear stale stop-cancellation HERE, under the op lock
        // and after the validity checks above, then recheck:
        // a Stop that signalled cancel while this start was
        // queued bumped the epoch / set the marker, so the
        // recheck aborts instead of erasing its signal and
        // parking at a Guard wait. A Stop after the recheck
        // sets the flags again and this attempt observes them
        // (core/client no longer clear them at logon begin).
        self.clear_cancel_flags();
        if self.start_epoch.load(Ordering::SeqCst) != epoch_at_start
            || self.is_stopped_by_user()
            || self.is_retired()
        {
            return abort(
                self,
                format!("Bot {} start superseded by an explicit Stop.", self.name),
            );
        }
        let was_running = self.is_running();
        let lifecycle_generation = self.begin_lifecycle(LifecycleState::Starting);
        self.op_stopped.store(false, Ordering::SeqCst);
        // Re-arm the maFile code for THIS start: log_on clears the
        // stored presets when it ends (audit #3 finding 4), so a bot
        // with a mobile authenticator regenerates its own code here
        // instead of relying on a preset armed at handle creation
        // (whose 30-second TOTP window has long passed by the time of
        // a later reconnect anyway). No-op without a .maFile.
        self.arm_mafile_code();
        // Reuse a stored refresh token when one exists (the reference behaviour: no
        // password prompt, no new Steam Guard e-mail on later runs) —
        // but only when it is bound to the account the config still
        // names. Editing SteamLogin used to leave the old account
        // token in place, and the bot kept farming as the old
        // account; a mismatched token is discarded and the logon
        // falls back to the configured credentials. Tokens stored
        // before the binding existed carry no account: they are
        // presented once and bound on success (see the persist step
        // below).
        #[cfg(feature = "steamkit")]
        if let Inner::Live(bot) = &self.inner {
            // The reference stores session tokens in the bot database
            // (BackingRefreshToken); the .tokens.json file is our
            // fallback for databases written before this wiring.
            let login = self.config_snapshot().steam_login;
            let db = self.load_db();
            if let Some(token) = db.refresh_token.clone() {
                if refresh_token_bound_to(db.refresh_token_account.as_deref(), login.as_deref())
                    && refresh_token_steam_id_ok(db.refresh_token_steam_id, &token)
                {
                    bot.lock_recover().set_refresh_token(Some(token));
                } else {
                    elog(xrf_steam::LogLevel::Warn, &format!(
                        "{}: Stored refresh token belongs to a different account than the configured SteamLogin; discarding it.",
                        self.name
                    ));
                    self.clear_stored_refresh_token();
                }
            } else if let Some(path) = &self.tokens_path {
                if let Ok(text) =
                    xrf_config::read_string_capped(path, xrf_config::MAX_SECRET_FILE_BYTES)
                {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                        if let Some(token) = v.get("refresh_token").and_then(|x| x.as_str()) {
                            let bound = v.get("account").and_then(|x| x.as_str());
                            let bound_id = v.get("steam_id").and_then(|x| x.as_u64());
                            if refresh_token_bound_to(bound, login.as_deref())
                                && refresh_token_steam_id_ok(bound_id, token)
                            {
                                bot.lock_recover().set_refresh_token(Some(token.to_owned()));
                            } else {
                                elog(xrf_steam::LogLevel::Warn, &format!(
                                    "{}: Stored refresh token belongs to a different account than the configured SteamLogin; discarding it.",
                                    self.name
                                ));
                                self.clear_stored_refresh_token();
                            }
                        }
                    }
                }
            }
        }
        // A panic in the logon path must settle the lifecycle, not
        // leave the panel showing Starting forever.
        let start_outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.start_core()));
        let mut result: Result<(), String> = match start_outcome {
            Ok(result) => result,
            Err(_) => Err("the start attempt panicked".to_owned()),
        };
        // Audit-8: a user Stop that landed during this start
        // (epoch bumped + marker set) wins over the start's
        // success: settle stopped instead of leaving the bot
        // running/farming behind the stop's back.
        if result.is_ok()
            && self.start_epoch.load(Ordering::SeqCst) != epoch_at_start
            && self.is_stopped_by_user()
        {
            match &self.inner {
                Inner::Fake(bot) => bot.lock_recover().stop(),
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => bot.lock_recover().stop(),
            }
            result = Err(format!(
                "Bot {} start was cancelled by an explicit Stop.",
                self.name
            ));
        }
        match &result {
            Ok(()) => self.clear_auth_terminal(),
            Err(e) if e.contains("InvalidPassword") => {
                // Terminal for automatic retries: Steam rejected the
                // credentials themselves, so the farming loop must
                // not keep presenting them every backoff cycle.
                // Logged once, on the transition into the state. A
                // rejected refresh token never reaches here as
                // InvalidPassword: the core falls back to one
                // credentials logon first, and only that rejection
                // latches.
                if !self.auth_terminal.swap(true, Ordering::SeqCst) {
                    elog(xrf_steam::LogLevel::Error, &format!(
                        "{}: Steam rejected the password (InvalidPassword); automatic reconnect retries are stopped until the config is fixed or the bot is started manually.",
                        self.name
                    ));
                }
            }
            Err(_) => {}
        }
        if self.refresh_token_rejected() {
            // The stored token was dead: clear it from disk before
            // persisting any fresh tokens from the fallback logon.
            elog(
                xrf_steam::LogLevel::Warn,
                &format!("{}: Rejected refresh token discarded.", self.name),
            );
            self.clear_stored_refresh_token();
        }
        if result.is_ok() && !self.is_retired() {
            #[cfg(feature = "steamkit")]
            if let Inner::Live(bot) = &self.inner {
                // Hold the db lock across both session writes and
                // re-check retirement inside it: rollback and
                // deletion take the same lock while removing the
                // files, so a start that finishes after its bot
                // was rolled back persists nothing. Audit-8: the
                // token snapshot is taken INSIDE the db lock, so a
                // remint racing the start cannot be overwritten by
                // the start's older snapshot.
                let _db_guard = self.db_guard();
                let (tokens, account, steam_id) = {
                    let bot = bot.lock_recover();
                    (bot.session_tokens(), bot.account_name(), bot.steam_id())
                };
                if !self.is_retired() {
                    let mut db = self.load_db();
                    if let Some(tokens) = &tokens {
                        if let Some(path) = &self.tokens_path {
                            let json = serde_json::json!({
                                "refresh_token": tokens.refresh_token,
                                "access_token": tokens.access_token,
                                "new_guard_data": tokens.new_guard_data,
                                "account": account,
                                "steam_id": steam_id,
                            });
                            let _ = xrf_config::atomic_write(path, &json.to_string());
                        }
                        // The reference's canonical store is the bot database.
                        db.refresh_token = Some(tokens.refresh_token.clone());
                        db.access_token = Some(tokens.access_token.clone());
                    }
                    // Bind the stored token to the account Steam
                    // just confirmed — including a legacy unbound
                    // token presented for this logon, which produced
                    // no fresh tokens to persist above.
                    if db.refresh_token.is_some() {
                        if let Some(account) = &account {
                            db.refresh_token_account = Some(account.clone());
                        }
                        if steam_id.is_some() {
                            db.refresh_token_steam_id = steam_id;
                        }
                    }
                    if self.save_db(&db).is_ok() {
                        if let Some(tokens) = &tokens {
                            *self.persisted_tokens.lock_recover() =
                                Some((tokens.refresh_token.clone(), tokens.access_token.clone()));
                        }
                    }
                }
            }
        }
        if result.is_ok() && !was_running && !self.is_retired() {
            // The logon just ran badge discovery: restart the
            // periodic countdown from its outcome (block delay
            // after a 429) instead of keeping a pre-stop schedule.
            self.reset_discovery_schedule();
        }
        if result.is_ok() && !self.is_retired() {
            self.ensure_farming_loop();
            // The reference runs the background redeemer on logon: keys queued
            // while offline redeem now that the bot is connected.
            self.spawn_background_redeemer();
        } else if result.is_err()
            && !self.is_retired()
            && self.config_snapshot().enabled
            && !self.is_stopped_by_user()
        {
            // A failed start (Steam unreachable at boot, a transient
            // logon error) still arms the loop: its reconnect branch
            // retries with backoff instead of leaving the bot dead
            // until a manual Start or a process restart. (A rolled-back
            // creation kills the loop again in rollback_new_bot.)
            self.ensure_farming_loop();
        }
        let settled = if result.is_ok() && self.is_running() {
            LifecycleState::Running
        } else {
            LifecycleState::Stopped
        };
        if result.is_err() {
            self.op_stopped.store(true, Ordering::SeqCst);
        }
        self.finish_lifecycle(lifecycle_generation, settled);
        result.map(|()| format!("Bot {} started, state: {}", self.name, self.state_text()))
    }

    /// Signal an in-flight start to abort (audit-8): discovery
    /// and Guard/auth waits observe these flags without needing
    /// the bot mutex the start holds.
    fn request_cancel(&self) {
        self.core_cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(flag) = &self.client_cancel {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// Clear stale cancellation before a fresh start attempt.
    /// Only called under the op lock with an epoch/marker
    /// recheck immediately after (see start_inner_checked).
    fn clear_cancel_flags(&self) {
        self.core_cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(flag) = &self.client_cancel {
            flag.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }

    fn stop_inner(&self) -> Result<String, String> {
        self.request_cancel();
        let lifecycle_generation = self.begin_lifecycle(LifecycleState::Stopping);
        let _op_guard = self.op_lock.lock();
        self.stop_locked(lifecycle_generation)
    }

    /// Epoch-guarded stop (background completion of a user Stop):
    /// if a newer explicit Start/Stop bumped the epoch at any
    /// point — before this ran, or while it waited for the op
    /// lock behind the newer start — this stop is superseded and
    /// must not cancel or stop the newer operation. The old
    /// check-then-stop_inner shape raced exactly there.
    fn stop_inner_epoch(&self, expected_epoch: u64) -> Result<String, String> {
        use std::sync::atomic::Ordering;
        if self.start_epoch.load(Ordering::SeqCst) != expected_epoch {
            return Ok(format!(
                "Bot {} stop superseded by a newer Start/Stop.",
                self.name
            ));
        }
        self.request_cancel();
        let lifecycle_generation = self.begin_lifecycle(LifecycleState::Stopping);
        let _op_guard = self.op_lock.lock();
        if self.start_epoch.load(Ordering::SeqCst) != expected_epoch {
            // Settle OUR Stopping generation: returning without
            // finishing left the panel stuck on Stopping when
            // the newer operation had not (yet) begun its own
            // lifecycle. finish is generation-guarded, so a
            // newer operation's state is never overwritten;
            // lifecycle_state cross-checks Stopped vs online.
            self.finish_lifecycle(lifecycle_generation, LifecycleState::Stopped);
            return Ok(format!(
                "Bot {} stop superseded by a newer Start/Stop.",
                self.name
            ));
        }
        self.stop_locked(lifecycle_generation)
    }

    /// Stop with a bounded op-lock wait; `None` when an in-flight
    /// start did not conclude within `timeout` (the caller then
    /// completes the stop in the background).
    fn stop_inner_timeout(&self, timeout: std::time::Duration) -> Option<Result<String, String>> {
        self.stop_inner_timeout_epoch(timeout, None)
    }

    fn stop_inner_timeout_epoch(
        &self,
        timeout: std::time::Duration,
        expected_epoch: Option<u64>,
    ) -> Option<Result<String, String>> {
        use std::sync::atomic::Ordering;
        if expected_epoch.is_some_and(|epoch| epoch != self.start_epoch.load(Ordering::SeqCst)) {
            return Some(Ok(format!(
                "Bot {} stop superseded by a newer Start/Stop.",
                self.name
            )));
        }
        self.request_cancel();
        let lifecycle_generation = self.begin_lifecycle(LifecycleState::Stopping);
        let _op_guard = self.op_lock.lock_timeout(timeout)?;
        if expected_epoch.is_some_and(|epoch| epoch != self.start_epoch.load(Ordering::SeqCst)) {
            self.finish_lifecycle(lifecycle_generation, LifecycleState::Stopped);
            return Some(Ok(format!(
                "Bot {} stop superseded by a newer Start/Stop.",
                self.name
            )));
        }
        Some(self.stop_locked(lifecycle_generation))
    }

    fn stop_locked(&self, lifecycle_generation: u64) -> Result<String, String> {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &self.inner {
                Inner::Fake(bot) => bot.lock_recover().stop(),
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => bot.lock_recover().stop(),
            }));
        self.op_stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.finish_lifecycle(lifecycle_generation, LifecycleState::Stopped);
        match outcome {
            Ok(()) => Ok(format!("Bot {} stopped.", self.name)),
            Err(_) => Err(format!("Bot {} stop panicked.", self.name)),
        }
    }

    /// Quiesce this handle before rename/replacement: retire it
    /// first (a pending start then aborts instead of logging on),
    /// then wait for any in-flight start/stop to conclude. The
    /// caller stops the bot afterwards; no new logon for the old
    /// identity can begin once this returns.
    fn retire_and_quiesce(&self) {
        self.retire();
        self.request_cancel();
        let _op_guard = self.op_lock.lock();
    }

    /// The persistent "stopped by user" marker (user decision,
    /// 2026-12-06): a deliberate deviation from the reference behavior, where Stop is a
    /// runtime-only state and every enabled bot restarts with the
    /// process. Here an explicit Stop is recorded in the bot database
    /// and survives process restarts; only an explicit Start clears
    /// it. Internal stops (shutdown, config replacement, delete,
    /// reconnect) go through `stop_inner` and never touch the marker.
    /// Guard wait state of the current logon (0 = not waiting), read
    /// without locking the bot: safe to poll while a start is running.
    fn awaiting_input_probe(&self) -> u8 {
        // Brief lock on the probe slot only (never the bot mutex):
        // the probe itself stays lock-free for the logon thread.
        let probe = self.awaiting_probe.lock_recover().clone();
        probe
            .map(|a| a.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// How many Guard codes Steam has rejected for this bot so
    /// far, read without locking the bot (same constraint as the
    /// awaiting probe).
    fn guard_rejections_count(&self) -> u64 {
        self.guard_rejections_probe
            .as_ref()
            .map(|c| c.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap_or(0)
    }

    /// End this handle's farming loop: the handle was replaced
    /// (config save, rename) or the bot was deleted, and the loop
    /// thread holds the handle alive — without this it kept waking
    /// every minute against a dead bot for the process lifetime.
    fn kill_loop(&self) {
        self.loop_alive
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_stopped_by_user(&self) -> bool {
        if let Some(marker) = *self.stopped_by_user_memory.lock_recover() {
            return marker;
        }
        let db = self.load_db();
        // Fail closed on a corrupt database: the marker inside it
        // is unreadable and may be set, so automatic starts stay
        // off until the file is repaired or the user explicitly
        // starts the bot (which records the in-memory marker).
        db.stopped_by_user || self.db_corrupt.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Steam rejected this bot password and automatic reconnect
    /// retries are latched off (see the `auth_terminal` field).
    fn auth_terminal(&self) -> bool {
        self.auth_terminal.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn clear_auth_terminal(&self) {
        self.auth_terminal
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Mark this handle retired (creation rollback or deletion while
    /// a start may still be in flight). Checked by the start path
    /// before it persists session files or arms the farming loop.
    fn retire(&self) {
        if !self.retired.swap(true, std::sync::atomic::Ordering::SeqCst) {
            // Invalidate any background start already spawned for
            // this handle, and register for the same-name
            // predecessor wait in start_inner_checked.
            self.start_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(handle) = self.weak_self.upgrade() {
                register_retired(&handle);
            }
        }
    }

    /// Undo a retire when the operation that required it failed
    /// before changing anything (a rename whose file move failed):
    /// the handle is current again and startable.
    fn unretire(&self) {
        self.retired
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.start_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn is_retired(&self) -> bool {
        self.retired.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Claim this handle for a manual takeover (Start/Stop/
    /// in-place config save). False when a creation rollback
    /// already claimed it: the caller must not touch its files.
    fn claim_manual_takeover(&self) -> bool {
        let mut claim = self.creation_claim.lock_recover();
        match *claim {
            CreationClaim::RollbackClaimed => false,
            _ => {
                *claim = CreationClaim::TakenOver;
                true
            }
        }
    }

    /// Claim this handle for creation rollback. False when a
    /// manual takeover (or an earlier rollback) already owns it.
    fn claim_rollback(&self) -> bool {
        let mut claim = self.creation_claim.lock_recover();
        match *claim {
            CreationClaim::Open => {
                *claim = CreationClaim::RollbackClaimed;
                true
            }
            _ => false,
        }
    }

    /// Undo a rollback claim because the bot turned out to be
    /// logged on: it is kept, as a manual takeover would keep it.
    fn keep_after_rollback_claim(&self) {
        *self.creation_claim.lock_recover() = CreationClaim::TakenOver;
    }

    fn set_stopped_by_user(&self, stopped: bool) {
        // A retired handle (deleted/replaced while a fan-out
        // command snapshot still held it) must never recreate
        // its database file by writing the marker.
        if self.is_retired() {
            *self.stopped_by_user_memory.lock_recover() = Some(stopped);
            return;
        }
        let _db_guard = self.db_guard();
        let mut db = self.load_db();
        let corrupt = self.db_corrupt.load(std::sync::atomic::Ordering::SeqCst);
        if corrupt {
            // The file cannot record the marker (save_db refuses
            // to overwrite it); govern this process in memory.
            *self.stopped_by_user_memory.lock_recover() = Some(stopped);
            return;
        }
        if db.stopped_by_user != stopped {
            db.stopped_by_user = stopped;
            if let Err(e) = self.save_db(&db) {
                *self.stopped_by_user_memory.lock_recover() = Some(stopped);
                elog(xrf_steam::LogLevel::Warn, &format!(
                    "{}: Could not save the stopped-by-user marker: {e}. It applies until the process restarts.",
                    self.name
                ));
                return;
            }
        }
        *self.stopped_by_user_memory.lock_recover() = None;
    }

    /// Explicit user Start (IPC/the panel Start, or the START command):
    /// clears the marker, then starts like any other start.
    fn start_by_user(&self) -> Result<String, String> {
        // Fan-out snapshot staleness: a bot deleted/replaced
        // after the command resolved its targets must not be
        // started (or have its files recreated) by the old
        // handle when its turn in the fan-out arrives.
        if self.is_retired() {
            return Err(format!(
                "Bot {} was replaced or deleted before the command reached it.",
                self.name
            ));
        }
        // Audit-6: win the creation claim before touching any
        // file, or a creation rollback in flight could delete a
        // bot this Start just logged on.
        if !self.claim_manual_takeover() {
            return Err(format!(
                "Bot {} creation is being rolled back because it could not connect; create it again to retry.",
                self.name
            ));
        }
        self.set_stopped_by_user(false);
        // A manual Start is an explicit retry request: it also
        // clears the InvalidPassword terminal latch. Bumping the
        // epoch supersedes any background start still pending.
        self.clear_auth_terminal();
        self.start_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.start_inner()
    }

    /// Explicit user Stop (IPC/the panel Stop, or the STOP command):
    /// stops the bot, then records the marker so the bot stays down
    /// across process restarts until it is started again.
    fn stop_by_user(&self) -> Result<String, String> {
        if self.is_retired() {
            return Err(format!(
                "Bot {} was replaced or deleted before the command reached it.",
                self.name
            ));
        }
        // A manual Stop is a takeover too (the watcher already
        // treated it as one; the gate path now agrees). When a
        // rollback already claimed the bot, still stop it, but
        // do not write the marker into files being deleted.
        let taken_over = self.claim_manual_takeover();
        // Record the intent FIRST (marker + epoch bump): a
        // background start spawned just before this Stop rechecks
        // both inside the start and must not override it, and the
        // farming loop must not reconnect while the stop waits for
        // an in-flight Guard-parked logon to conclude.
        let stop_epoch = self
            .start_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if taken_over {
            self.set_stopped_by_user(true);
        }
        // Audit-8: cancellation is signalled first (Guard and
        // discovery waits observe it), then the op lock is awaited
        // only for a bounded grace period. A start that still has
        // not concluded completes its stop in the background; the
        // IPC caller returns promptly instead of hanging behind
        // a 30-minute Guard wait. The background completion
        // rechecks the epoch/marker, so a later explicit Start
        // always wins over it.
        match self.stop_inner_timeout_epoch(std::time::Duration::from_secs(20), Some(stop_epoch)) {
            Some(result) => result,
            None => {
                if let Some(handle) = self.weak_self.upgrade() {
                    std::thread::spawn(move || {
                        if handle.is_stopped_by_user() {
                            let _ = handle.stop_inner_epoch(stop_epoch);
                        }
                    });
                }
                Ok(format!(
                    "Bot {} is stopping; the in-flight start was cancelled and the stop will complete in the background.",
                    self.name
                ))
            }
        }
    }

    /// Automatic/background start (process startup, the post-upsert
    /// and post-rename background starts): honors the marker. `None`
    /// means the bot stays stopped by the user's earlier explicit
    /// Stop and was left alone.
    fn start_background(&self) -> Option<Result<String, String>> {
        if self.is_stopped_by_user() {
            self.set_lifecycle(LifecycleState::Stopped);
            None
        } else {
            Some(self.start_inner())
        }
    }
}

/// The sequential startup driver wait cap (audit #6, M1): real
/// logons conclude or park within seconds, so ten minutes only
/// ever fires on a start thread that is truly stuck; the driver
/// then leaves it running in the background instead of freezing
/// the remaining queue for the rest of the process lifetime.
const START_WAIT_CAP: std::time::Duration = std::time::Duration::from_secs(600);

/// Whether a sequential-start wait has hit the cap.
fn start_wait_expired(started: std::time::Instant, cap: std::time::Duration) -> bool {
    started.elapsed() >= cap
}

/// Process-start bulk start, strictly sequential (user decision,
/// 2026-12-09): the bots used to all start in the same second, so
/// five logons, badge scrapes and PICS expansions piled onto Steam
/// at once — and an unlucky bot's first badge reading failed into
/// the farming fallback for its whole session. Now the next bot
/// starts only after the previous bot's start has concluded.
///
/// A start concludes when the logon succeeds, when it fails, or
/// when the bot parks at a Steam Guard wait (the awaiting probe is
/// non-zero: an e-mail/device code is being waited for, or a device
/// confirmation is pending). A parked bot counts as started: its
/// start thread keeps waiting in the background, and it must not
/// hold the remaining bots hostage until the user acts on the
/// prompt. The wait sequences on the actual start outcome — thread
/// completion or the Guard probe — never on a fixed delay. One
/// safety valve (audit #6, M1): a start that neither concludes nor
/// parks within the wait cap is left to continue in the background,
/// so a truly stuck start thread cannot silently freeze every
/// later bot for the rest of the process lifetime. Manual
/// Start/Stop, config-save starts and creation flows are single-bot
/// already and do not pass through here.
fn start_bots_sequentially(starters: Vec<(String, Arc<BotHandle>)>) {
    start_bots_sequentially_with_cap(starters, START_WAIT_CAP);
}

fn start_bots_sequentially_with_cap(
    starters: Vec<(String, Arc<BotHandle>)>,
    wait_cap: std::time::Duration,
) {
    // Every bot waiting its turn reads as queued in the panel from
    // the outset; a stopped-by-user bot is settled-stopped, never
    // queued (its turn will skip it without starting).
    for (_, handle) in &starters {
        if handle.is_stopped_by_user() {
            handle.set_lifecycle(LifecycleState::Stopped);
        } else {
            handle.mark_queued();
        }
    }
    for (name, handle) in starters {
        let start_handle = handle.clone();
        let start_name = name.clone();
        let thread = std::thread::spawn(move || match start_handle.start_background() {
            Some(Ok(_msg)) => elog(
                xrf_steam::LogLevel::Info,
                &format!("{start_name}: Started."),
            ),
            Some(Err(e)) => log_start_failure(&start_name, &e),
            None => elog(
                xrf_steam::LogLevel::Info,
                &format!("{start_name}: Stopped by the user; not starting until Start."),
            ),
        });
        let wait_started = std::time::Instant::now();
        loop {
            if thread.is_finished() {
                let _ = thread.join();
                break;
            }
            if handle.awaiting_input_probe() != 0 {
                elog(
                    xrf_steam::LogLevel::Info,
                    &format!(
                        "{name}: Waiting for Steam Guard input; the next bot will start meanwhile."
                    ),
                );
                // Dropping the JoinHandle detaches the start thread.
                break;
            }
            if start_wait_expired(wait_started, wait_cap) {
                elog(xrf_steam::LogLevel::Warn, &format!(
                    "{name}: Start has not finished after {} {}; it will continue in the background while the next bot starts.",
                    wait_cap.as_secs(),
                    plural(wait_cap.as_secs(), "second", "seconds")
                ));
                // Dropping the JoinHandle detaches the start thread;
                // it is deliberately NOT killed.
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

fn format_list<T: std::fmt::Display>(
    label: &str,
    values: &std::collections::BTreeSet<T>,
) -> String {
    if values.is_empty() {
        format!("{label} is empty.")
    } else {
        format!(
            "{label}: {}",
            values
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Process start instant, for the STATS command (set in main).
static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Global SteamOwnerID from XRF.json, for the LOOT command (set in main).
static STEAM_OWNER_ID: Mutex<u64> = Mutex::new(0);

/// GlobalConfig.MaxTradeHoldDuration from XRF.json (reference default 15).
static MAX_TRADE_HOLD_DURATION: Mutex<u8> = Mutex::new(15);

/// SteamIDs of all bots in this process (self-registered by each bot's
/// loop), for the trading engine's "is this partner one of our bots".
/// Serializes load-modify-save sequences against the global XRF.db:
/// per-bot db files have their own per-handle lock, but the global
/// database is written by every bot's completed-sets round as well as
/// by process startup.
static GLOBAL_DB_LOCK: Mutex<()> = Mutex::new(());

static ALL_BOT_IDS: Mutex<std::collections::BTreeMap<u64, (String, std::time::Instant)>> =
    Mutex::new(std::collections::BTreeMap::new());

/// Refresh one bot entry in the ID registry (called every loop
/// tick by the bot itself).
fn register_bot_id(steam_id: u64, name: &str) {
    ALL_BOT_IDS
        .lock_recover()
        .insert(steam_id, (name.to_owned(), std::time::Instant::now()));
}

/// The SteamIDs that are bots right now. Entries prune when the
/// owning bot stops refreshing (deleted, replaced, account changed
/// so the old ID is never refreshed again) or when no live peer
/// handle carries that name any more.
fn live_bot_ids() -> std::collections::BTreeSet<u64> {
    let now = std::time::Instant::now();
    let mut registry = ALL_BOT_IDS.lock_recover();
    registry.retain(|_, (name, at)| {
        now.duration_since(*at) < std::time::Duration::from_secs(600) && peer_name_alive(name)
    });
    registry.keys().copied().collect()
}

fn peer_name_alive(name: &str) -> bool {
    let peers = PEER_HANDLES.lock_recover();
    peers.iter().any(|w| {
        w.upgrade()
            .map(|h| !h.is_retired() && h.name == name)
            .unwrap_or(false)
    })
}

/// The reference's effective redeem switches (Commands.cs `ResponseRedeem`):
/// each behavior is on when its `R^` Skip flag is absent AND (its Force
/// flag is present OR the bot's `RedeemingPreferences` config sets it).
/// `assume_wallet`/`validate`/`skip_initial` are consumed by the
/// single-bot path; `forward`/`distribute` by the multi-bot
/// orchestration in `run_redeem_family` (forward to the master
/// bot, distribute across bots on already-owned). `keep_missing`
/// is not consumed (the background redeemer processes the queue
/// as stored).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RedeemSwitches {
    forward: bool,
    distribute: bool,
    keep_missing: bool,
    assume_wallet: bool,
    validate: bool,
    skip_initial: bool,
}

/// Whether a key has Steam product/wallet-key shape
/// (5-character alphanumeric groups). This is the whole of
/// validate-only mode: Steam has no non-consuming validation
/// endpoint we can call, so V checks format locally and never
/// redeems, queues or contacts Steam.
fn product_key_format_valid(key: &str) -> bool {
    let key = key.trim();
    let groups: Vec<&str> = key.split('-').collect();
    (3..=5).contains(&groups.len())
        && groups
            .iter()
            .all(|g| g.len() == 5 && g.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn redeem_switches(
    flags: &[String],
    preferences: xrf_config::ERedeemingPreferences,
) -> RedeemSwitches {
    use xrf_config::e_redeeming_preferences as p;
    let has = |names: &[&str]| {
        flags
            .iter()
            .any(|f| names.contains(&f.to_ascii_uppercase().as_str()))
    };
    let effective = |skip: &[&str], force: &[&str], pref: u8| {
        !has(skip) && (has(force) || preferences & pref != 0)
    };
    RedeemSwitches {
        forward: effective(
            &["SF", "SKIPFORWARDING"],
            &["FF", "FORCEFORWARDING"],
            p::FORWARDING,
        ),
        distribute: effective(
            &["SD", "SKIPDISTRIBUTING"],
            &["FD", "FORCEDISTRIBUTING"],
            p::DISTRIBUTING,
        ),
        keep_missing: effective(
            &["SKMG", "SKIPKEEPMISSINGGAMES"],
            &["FKMG", "FORCEKEEPMISSINGGAMES"],
            p::KEEP_MISSING_GAMES,
        ),
        assume_wallet: effective(
            &["SAWK", "SKIPASSUMEWALLETKEY"],
            &["FAWK", "FORCEASSUMEWALLETKEY"],
            p::ASSUME_WALLET_KEY_ON_BAD_ACTIVATION_CODE,
        ),
        validate: has(&["V", "VALIDATE"]),
        skip_initial: has(&["SI", "SKIPINITIAL"]),
    }
}

/// The reference's trade-hold duration in days for an offer, from its escrow
/// end date (0 when the offer is not held).
fn escrow_hold_days(escrow_end_date: u64) -> u8 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if escrow_end_date <= now {
        return 0;
    }
    ((escrow_end_date - now).div_ceil(86_400)).min(255) as u8
}

/// Outcome of trying a key as a Steam wallet code. The background
/// redeemer needs the distinction: a redeemed wallet key must leave
/// the queue (its product-key result, 50, is not a terminal BGR
/// outcome, so it used to stay queued and be retried forever), a
/// definite "not a wallet key" is terminal for an invalid product
/// key, and a transport/HTTP failure is transient — the key may
/// still be a wallet key and must not be dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WalletOutcome {
    Redeemed,
    NotWalletKey,
    Failed,
}

/// The reference's `WebHandler.RedeemWalletKey`: try the code as a Steam
/// wallet code; success requires EResult OK *and* detail NoDetail
/// (the reference does not trust the result alone), and yields the new balance.
fn redeem_wallet_key(session: &xrf_steam::web::WebSession, key: &str) -> (WalletOutcome, String) {
    let params = vec![
        ("wallet_code".to_owned(), key.to_owned()),
        ("sessionid".to_owned(), session.session_id().to_owned()),
    ];
    let outcome = session
        .post_form(
            "https://store.steampowered.com/account/ajaxredeemwalletcode/",
            &params,
        )
        .and_then(|(status, body)| {
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            let value: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("Invalid response: {e}"))?;
            let result = value.get("success").and_then(|v| v.as_i64()).unwrap_or(-1);
            let detail = value.get("detail").and_then(|v| v.as_i64()).unwrap_or(-1);
            if result == 1 && detail == 0 {
                let balance = value
                    .get("formattednewwalletbalance")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                Ok((
                    WalletOutcome::Redeemed,
                    format!("redeemed as wallet key, new balance: {balance}"),
                ))
            } else {
                Ok((
                    WalletOutcome::NotWalletKey,
                    format!("not a wallet key (result {result}, detail {detail})"),
                ))
            }
        });
    outcome.unwrap_or_else(|e| (WalletOutcome::Failed, format!("wallet attempt failed: {e}")))
}

/// Redeem one product key through the store's ajaxregisterkey
/// endpoint. Returns Steam's purchase_result_details (None on a
/// transport/HTTP failure), the human-readable outcome, and the
/// wallet outcome when a wallet attempt was made. The reference: a code the
/// client cannot redeem (50), or a bad activation code (14) when
/// the wallet-key assumption is in effect, is retried as a wallet
/// code and the wallet result becomes primary.
fn redeem_one_key(
    session: &xrf_steam::web::WebSession,
    key: &str,
    assume_wallet: bool,
) -> (Option<i64>, String, Option<WalletOutcome>) {
    let params = vec![
        ("product_key".to_owned(), key.to_owned()),
        ("sessionid".to_owned(), session.session_id().to_owned()),
    ];
    let outcome = session
        .post_form(
            "https://store.steampowered.com/account/ajaxregisterkey/",
            &params,
        )
        .and_then(|(status, body)| {
            if status != 200 {
                return Err(format!("HTTP {status}"));
            }
            let value: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("Invalid response: {e}"))?;
            let details = value
                .get("purchase_result_details")
                .and_then(|v| v.as_i64())
                .unwrap_or(-1);
            let text = match details {
                0 => {
                    let names: Vec<String> = value
                        .get("purchase_receipt_info")
                        .and_then(|r| r.get("line_items"))
                        .and_then(|l| l.as_array())
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|i| {
                                    i.get("line_item_description")
                                        .and_then(|v| v.as_str())
                                        .map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if names.is_empty() {
                        "activated".to_owned()
                    } else {
                        format!("activated: {}", names.join(", "))
                    }
                }
                9 => "already owned".to_owned(),
                13 => "restricted country".to_owned(),
                15 => "duplicate key".to_owned(),
                14 => "invalid key".to_owned(),
                53 => "rate limited, try again later".to_owned(),
                other => format!("failed (result {other})"),
            };
            Ok((details, text))
        });
    match outcome {
        Ok((details, text)) => {
            if details == 50 || (details == 14 && assume_wallet) {
                let (wallet, text) = redeem_wallet_key(session, key);
                (Some(details), text, Some(wallet))
            } else {
                (Some(details), text, None)
            }
        }
        Err(e) => (None, format!("failed: {e}"), None),
    }
}

/// What the background redeemer does with a queued key after an
/// attempt: terminal outcomes leave the queue for good; anything
/// else (rate limit, transport failure, an unrecognized result)
/// keeps the key queued and stops the batch, so a throttled or
/// unreachable Steam is not hammered key after key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BgrOutcome {
    Remove,
    KeepAndStop,
}

fn bgr_outcome(details: Option<i64>, wallet: Option<WalletOutcome>) -> BgrOutcome {
    // A redeemed wallet key leaves the queue whatever the
    // product-key result was: result 50 (cannot redeem as a game)
    // is not terminal on its own, so a wallet key queued in the
    // background used to be retried on every pass forever.
    if wallet == Some(WalletOutcome::Redeemed) {
        return BgrOutcome::Remove;
    }
    match details {
        // Activated, already owned, restricted country, duplicate
        // key: retrying can never change the answer.
        Some(0 | 9 | 13 | 15) => BgrOutcome::Remove,
        // Invalid key: terminal — unless a wallet attempt was made
        // and failed transiently, in which case the key may still
        // be a wallet key and stays queued for the next pass.
        Some(14) if wallet != Some(WalletOutcome::Failed) => BgrOutcome::Remove,
        _ => BgrOutcome::KeepAndStop,
    }
}

/// Mask a product key for display (audit-4): redeem responses are
/// logged and streamed to the panel log, so the full key must not
/// be echoed back even to the authenticated caller who supplied
/// it. The first group stays visible so the user can tell which
/// key a line refers to; the rest is hidden.
fn mask_product_key(key: &str) -> String {
    let key = key.trim();
    if key.chars().count() <= 8 {
        return "****".to_owned();
    }
    match key.split_once('-') {
        Some((first, rest)) if !first.is_empty() => {
            let groups = rest.matches('-').count() + 1;
            format!("{first}{}", "-*****".repeat(groups))
        }
        _ => {
            let head: String = key.chars().take(4).collect();
            format!("{head}****")
        }
    }
}

/// Dedup preserving first-occurrence order (#11/#13).
fn dedup_order<T: Clone + Eq + std::hash::Hash>(items: &[T]) -> Vec<T> {
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter(|i| seen.insert((*i).clone()))
        .cloned()
        .collect()
}

/// Remove one occurrence of each redeemed key from the queue,
/// preserving order and any keys queued meanwhile.
fn bgr_remove_redeemed(queue: &mut Vec<(String, String)>, redeemed: &[String]) {
    // HashSet O(n) (#11), one occurrence per redeemed key.
    let mut pending: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for key in redeemed {
        *pending.entry(key.as_str()).or_default() += 1;
    }
    queue.retain(|(key, _)| match pending.get_mut(key.as_str()) {
        Some(count) if *count > 0 => {
            *count -= 1;
            false
        }
        _ => true,
    });
}

impl BotHandle {
    /// The reference's REDEEM: activate product keys through the store's
    /// ajaxregisterkey endpoint. Offline bots queue keys into the
    /// background redeemer (BotDatabase) instead, exactly like the reference;
    /// R^ (foreground) refuses to queue. R^ flags are validated against
    /// The reference's ERedeemFlags set; the distribution flags affect only
    /// multi-bot key distribution and are no-ops for a single bot.
    fn redeem(
        &self,
        keys: &[String],
        flags: &[String],
        foreground: bool,
    ) -> Result<String, String> {
        const KNOWN_FLAGS: &[&str] = &[
            "FAWK",
            "FORCEASSUMEWALLETKEY",
            "FD",
            "FORCEDISTRIBUTING",
            "FF",
            "FORCEFORWARDING",
            "FKMG",
            "FORCEKEEPMISSINGGAMES",
            "SAWK",
            "SKIPASSUMEWALLETKEY",
            "SD",
            "SKIPDISTRIBUTING",
            "SF",
            "SKIPFORWARDING",
            "SI",
            "SKIPINITIAL",
            "SKMG",
            "SKIPKEEPMISSINGGAMES",
            "V",
            "VALIDATE",
        ];
        for flag in flags {
            if !KNOWN_FLAGS.contains(&flag.to_ascii_uppercase().as_str()) {
                return Err(format!("Invalid flag: {flag}"));
            }
        }
        // The reference's effective redeem switches (Commands.cs): each is
        // !Skip && (Force || config RedeemingPreferences).
        let switches = redeem_switches(flags, self.config_snapshot().redeeming_preferences);
        let keys = dedup_order(keys);
        if keys.is_empty() {
            return Err("No keys given.".into());
        }
        if keys.len() > 100 {
            return Err(format!(
                "Too many keys: {} given, at most 100 per redeem.",
                keys.len()
            ));
        }
        if switches.validate {
            // V must never redeem: format-check only, no queue,
            // no Steam contact, whatever the bot state.
            return Ok(keys
                .iter()
                .map(|key| {
                    format!(
                        "{} | {} (validate only, not redeemed)",
                        mask_product_key(key),
                        if product_key_format_valid(key) {
                            "valid key format"
                        } else {
                            "invalid key format"
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"));
        }
        if switches.skip_initial {
            // SI means "not this bot": the multi-bot orchestration
            // strips the flag before calling a candidate. Reaching
            // here means there was no other bot to skip to.
            return Err(
                "SkipInitial: no other bot to redeem on; the initial bot was skipped and nothing was redeemed."
                    .into(),
            );
        }
        let keys = &keys[..];
        if !self.is_running() {
            if foreground {
                return Err("Bot is not connected.".into());
            }
            let _db_guard = self.db_guard();
            let mut db = self.load_db();
            for key in keys {
                if key.len() > MAX_BGR_KEY_BYTES {
                    return Err("Invalid key: too long.".into());
                }
                if db.games_to_redeem_in_background.len() >= MAX_BGR_QUEUE {
                    return Err(format!(
                        "Background redeemer queue is full ({MAX_BGR_QUEUE} keys); clear it before queueing more."
                    ));
                }
                if !db
                    .games_to_redeem_in_background
                    .iter()
                    .any(|(k, _)| k == key)
                {
                    db.games_to_redeem_in_background
                        .push((key.clone(), "Unknown".to_owned()));
                }
            }
            self.save_db(&db)?;
            return Ok(format!(
                "Bot is offline; {} {} queued for background redemption.",
                keys.len(),
                plural(keys.len() as u64, "key", "keys")
            ));
        }
        let session = self
            .web_session()
            .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
        let mut lines = Vec::new();
        for (index, key) in keys.iter().enumerate() {
            if index > 0 {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let (details, text, _) = redeem_one_key(&session, key, switches.assume_wallet);
            // Masked: this reply is logged/streamed, the full key
            // must not ride along (audit-4).
            lines.push(format!("{} | {text}", mask_product_key(key)));
            if details == Some(53) {
                let unattempted = &keys[index + 1..];
                if !unattempted.is_empty() {
                    lines.push(format!(
                        "Stopped after rate limit (result 53); {} {} not attempted: {}",
                        unattempted.len(),
                        plural(unattempted.len() as u64, "key", "keys"),
                        unattempted
                            .iter()
                            .map(|k| mask_product_key(k))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                break;
            }
        }
        Ok(lines.join("\n"))
    }

    /// Redeem (or queue) exactly one key on this bot, returning
    /// Steam's purchase_result_details when one was obtained.
    /// The multi-bot orchestration drives candidates with this so
    /// an already-owned result can move the key to the next bot.
    fn redeem_single(
        &self,
        key: &str,
        flags: &[String],
        foreground: bool,
    ) -> Result<(Option<i64>, String), String> {
        // Reuse the full path's validation/queueing for one key,
        // but recover the details code from a direct attempt when
        // online: redeem() alone returns only text.
        let switches = redeem_switches(flags, self.config_snapshot().redeeming_preferences);
        if switches.validate || switches.skip_initial || !self.is_running() {
            let text = self.redeem(&[key.to_owned()], flags, foreground)?;
            return Ok((None, text));
        }
        let session = self
            .web_session()
            .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
        let (details, text, _) = redeem_one_key(&session, key, switches.assume_wallet);
        Ok((details, format!("{} | {text}", mask_product_key(key))))
    }

    /// The reference's BackgroundGamesRedeemer pass: redeem the queued keys
    /// (GamesToRedeemInBackground) while the bot is logged on.
    /// Terminal outcomes leave the queue; a rate limit, transport
    /// failure or unrecognized result keeps the key and stops the
    /// batch for a later pass. Triggered after logon, periodically
    /// from the farming loop, and when the panel saves the queue —
    /// the queue used to be storage-only and never processed.
    fn process_background_redeemer(&self) {
        use std::sync::atomic::Ordering;
        if self.is_retired() || !self.is_running() {
            return;
        }
        if self.bgr_processing.swap(true, Ordering::SeqCst) {
            return;
        }
        // Always release the gate, even on an early return below.
        struct Gate<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Gate<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _gate = Gate(&self.bgr_processing);
        let queue = self.load_db().games_to_redeem_in_background;
        if queue.is_empty() {
            return;
        }
        let Some(session) = self.web_session() else {
            return;
        };
        let assume_wallet =
            redeem_switches(&[], self.config_snapshot().redeeming_preferences).assume_wallet;
        elog(
            xrf_steam::LogLevel::Info,
            &format!(
                "{}: Background redeemer processing {} queued {}.",
                self.name,
                queue.len(),
                plural(queue.len() as u64, "key", "keys")
            ),
        );
        let mut redeemed: Vec<String> = Vec::new();
        let mut seen_keys = std::collections::HashSet::new();
        let batch: Vec<&(String, String)> = queue
            .iter()
            .filter(|(key, _)| seen_keys.insert(key.clone()))
            .take(25)
            .collect();
        for (index, (key, _game_name)) in batch.iter().enumerate() {
            if self.is_retired() || !self.is_running() {
                break;
            }
            if index > 0 {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let (details, text, wallet) = redeem_one_key(&session, key, assume_wallet);
            // Never log the key itself. Activated is a result;
            // a kept key (rate limit/transport) and a terminal
            // refusal (already owned, duplicate, invalid) warn.
            elog(
                if details == Some(0) {
                    xrf_steam::LogLevel::Info
                } else {
                    xrf_steam::LogLevel::Warn
                },
                &format!("{}: Background key {text}.", self.name),
            );
            match bgr_outcome(details, wallet) {
                BgrOutcome::Remove => redeemed.push(key.clone()),
                BgrOutcome::KeepAndStop => break,
            }
        }
        if redeemed.is_empty() {
            return;
        }
        let _db_guard = self.db_guard();
        if self.is_retired() {
            return;
        }
        // Reload under the lock so keys queued (or cleared) during
        // the pass are preserved; only the redeemed ones leave.
        let mut db = self.load_db();
        bgr_remove_redeemed(&mut db.games_to_redeem_in_background, &redeemed);
        if let Err(e) = self.save_db(&db) {
            elog(
                xrf_steam::LogLevel::Error,
                &format!(
                    "{}: Could not save the background redeemer queue: {e}",
                    self.name
                ),
            );
        }
    }

    /// Run a background-redeemer pass on a detached thread (the
    /// triggers — logon completion, panel queue save — must not
    /// wait on store requests).
    fn spawn_background_redeemer(&self) {
        if let Some(handle) = self.weak_self.upgrade() {
            std::thread::spawn(move || handle.process_background_redeemer());
        }
    }

    /// Send this bot's items (filtered by asset type, the reference's
    /// LootableTypes/TransferableTypes) to another bot as a trade offer
    /// through the web session; mobile-confirms the offer when Steam
    /// asks and this bot has an authenticator (the reference's LOOT/TRANSFER).
    fn transfer_items_to(
        &self,
        destination: &BotHandle,
        types: &std::collections::BTreeSet<xrf_config::EAssetType>,
        app_filter: Option<(&[u32], bool)>,
    ) -> Result<String, String> {
        let dest_id = destination
            .steam_id()
            .ok_or_else(|| "Destination bot is not logged on.".to_string())?;
        if dest_id == self.steam_id().unwrap_or(0) {
            return Err("Refusing to send a trade offer to itself.".into());
        }
        let dest_token = destination.config_snapshot().steam_trade_token;
        let items = self.inventory_items()?;
        let selected: Vec<&InvItem> = items
            .iter()
            .filter(|i| i.tradable && types.contains(&i.asset_type()))
            .filter(|i| match app_filter {
                // Include form (loot^/loot@/transfer^/transfer@):
                // only items of the given games; an item with no
                // known game is not one of them.
                Some((apps, false)) => i.market_fee_app.map(|a| apps.contains(&a)).unwrap_or(false),
                // Exclude form (loot%/transfer%): everything except
                // the given games, unknown-game items included.
                Some((apps, true)) => i.market_fee_app.map(|a| !apps.contains(&a)).unwrap_or(true),
                None => true,
            })
            .collect();
        if selected.is_empty() {
            return Ok("There is nothing to send.".into());
        }
        let items: Vec<(u64, u32)> = selected
            .iter()
            .filter_map(|i| i.asset_id.parse::<u64>().ok().map(|id| (id, i.amount)))
            .filter(|(id, _)| *id != 0)
            .collect();
        // send_items_to_id chunks to the reference's MaxItemsPerTrade and
        // mobile-confirms each offer; building one oversized offer
        // here made Steam reject any transfer of more than 255 items.
        self.send_items_to_id(dest_id, dest_token, &items)
    }

    /// FB/FQ/MAB/TB list edits (…ADD/…RM), persisted to `<bot>.db`
    /// (the reference keeps these lists in BotDatabase) and applied live for the
    /// farming lists.
    fn edit_list(
        &self,
        list: xrf_commands::ListKind,
        add: bool,
        values: &[String],
    ) -> Result<String, String> {
        use xrf_commands::ListKind;
        let _db_guard = self.db_guard();
        let mut db = self.load_db();
        let parse_u32 = |v: &String| v.parse::<u32>().ok();
        let parse_u64 = |v: &String| v.parse::<u64>().ok();
        let label = match list {
            ListKind::FarmingBlacklist => {
                for v in values.iter().filter_map(parse_u32) {
                    if add {
                        db.farming_blacklist_app_ids.insert(v);
                    } else {
                        db.farming_blacklist_app_ids.remove(&v);
                    }
                }
                "Farming blacklist"
            }
            ListKind::FarmingQueue => {
                for v in values.iter().filter_map(parse_u32) {
                    if add {
                        db.farming_priority_queue_app_ids.insert(v);
                    } else {
                        db.farming_priority_queue_app_ids.remove(&v);
                    }
                }
                "Farming priority queue"
            }
            ListKind::MatchActivelyBlacklist => {
                for v in values.iter().filter_map(parse_u32) {
                    if add {
                        db.match_actively_blacklist_app_ids.insert(v);
                    } else {
                        db.match_actively_blacklist_app_ids.remove(&v);
                    }
                }
                "Match-actively blacklist"
            }
            ListKind::TradingBlacklist => {
                for v in values.iter().filter_map(parse_u64) {
                    if add {
                        db.trading_blacklist_steam_ids.insert(v);
                    } else {
                        db.trading_blacklist_steam_ids.remove(&v);
                    }
                }
                "Trading blacklist"
            }
        };
        self.save_db(&db)?;
        // Apply the farming lists to the live bot.
        let mut blacklist = self.global_blacklist.lock_recover().clone();
        blacklist.extend(db.farming_blacklist_app_ids.iter().copied());
        match &self.inner {
            Inner::Fake(bot) => {
                let mut b = bot.lock_recover();
                b.set_farming_priority(db.farming_priority_queue_app_ids.clone());
                b.set_idling_blacklist(blacklist);
            }
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => {
                let mut b = bot.lock_recover();
                b.set_farming_priority(db.farming_priority_queue_app_ids.clone());
                b.set_idling_blacklist(blacklist);
            }
        }
        Ok(format!(
            "{label} {}: now {} entr(ies).",
            if add {
                "updated (added)"
            } else {
                "updated (removed)"
            },
            match list {
                ListKind::FarmingBlacklist => db.farming_blacklist_app_ids.len(),
                ListKind::FarmingQueue => db.farming_priority_queue_app_ids.len(),
                ListKind::MatchActivelyBlacklist => db.match_actively_blacklist_app_ids.len(),
                ListKind::TradingBlacklist => db.trading_blacklist_steam_ids.len(),
            }
        ))
    }

    /// The reference's INPUT command: set one bot config property and persist it.
    /// Values are never logged (they are usually passwords).
    fn input_property(&self, property: &str, value: &str) -> Result<String, String> {
        // #12: serialize with upsert/rename/delete for this bot,
        // build a candidate first, and only touch memory after the
        // file write succeeds. Encryption failure keeps the old
        // file and old memory, with an honest error.
        let name_lock = bot_name_lock(&self.name);
        let _name_guard = name_lock.lock_recover();
        // Duplicate SteamLogin guard (audit-4) for the INPUT path
        // too, held across the file write below like upsert.
        let _claim_guard = if property.eq_ignore_ascii_case("steamlogin")
            && self.config_snapshot().enabled
        {
            let guard = STEAM_LOGIN_CLAIM_LOCK.lock_recover();
            if let Some(owner) = duplicate_steam_login_owner(&self.config_dir, &self.name, value) {
                return Err(format!(
                    "SteamLogin {value} is already used by bot {owner}; two bots cannot share one Steam account."
                ));
            }
            Some(guard)
        } else {
            None
        };
        // Env/File PasswordFormat: INPUT SteamPassword carries
        // a reference, validated to resolve; memory gets the
        // resolved secret, the file keeps the reference.
        let snapshot = self.config_snapshot();
        let password_reference = if property.eq_ignore_ascii_case("steampassword")
            && !value.is_empty()
            && matches!(
                snapshot.password_format,
                xrf_config::e_crypto_method::ENVIRONMENT_VARIABLE
                    | xrf_config::e_crypto_method::FILE
            ) {
            validate_password_reference(snapshot.password_format, value)?;
            Some(value.to_owned())
        } else {
            None
        };
        let effective_value = match &password_reference {
            Some(reference) => {
                xrf_config::crypto::decrypt(snapshot.password_format, reference).unwrap_or_default()
            }
            None => value.to_owned(),
        };
        let apply = |cfg: &mut xrf_config::BotConfig| -> Result<(), String> {
            match property.to_ascii_lowercase().as_str() {
                "steampassword" => {
                    cfg.steam_password.replace(effective_value.clone());
                    Ok(())
                }
                "steamlogin" => {
                    cfg.steam_login = Some(value.to_owned());
                    Ok(())
                }
                "steamparentalcode" => {
                    cfg.steam_parental_code = Some(value.to_owned());
                    Ok(())
                }
                _ => Err(format!("Property {property} can not be set with INPUT.")),
            }
        };
        let mut candidate = snapshot;
        let old_plain = candidate.steam_password.clone();
        apply(&mut candidate)?;
        let mut file_cfg = candidate.clone();
        if let Some(reference) = &password_reference {
            file_cfg.steam_password = Some(reference.clone());
        } else if file_cfg.password_format != xrf_config::e_crypto_method::PLAIN_TEXT {
            if let Some(plain) = file_cfg.steam_password.take() {
                let unchanged = old_plain.as_deref() == Some(plain.as_str());
                let preserved = if unchanged {
                    // Preserve the stored encrypted value, migrated
                    // to the current default key when it still uses
                    // the legacy one (see migrated_preserved_password).
                    let path = self.config_dir.join(format!("{}.json", self.name));
                    xrf_config::read_string_capped(&path, xrf_config::MAX_CONFIG_FILE_BYTES)
                        .ok()
                        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                        .and_then(|v| {
                            v.get("SteamPassword")
                                .and_then(|p| p.as_str())
                                .map(str::to_owned)
                        })
                } else {
                    None
                };
                file_cfg.steam_password = Some(match preserved {
                    Some(stored) => {
                        migrated_preserved_password(file_cfg.password_format, stored)
                    }
                    None => xrf_config::crypto::encrypt(file_cfg.password_format, &plain)
                        .ok_or_else(|| {
                            "Couldn't encrypt the password with the configured PasswordFormat; config unchanged."
                                .to_string()
                        })?,
                });
            }
        }
        if self.is_retired() {
            return Err(format!("Bot {} was replaced or deleted.", self.name));
        }
        let text = serde_json::to_string_pretty(&file_cfg).map_err(|e| e.to_string())?;
        xrf_config::atomic_write(&self.config_dir.join(format!("{}.json", self.name)), &text)
            .map_err(|e| format!("Couldn't save the config: {e}"))?;
        // File is durable; now apply to memory.
        match &self.inner {
            Inner::Fake(bot) => apply(&mut bot.lock_recover().config)?,
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => apply(&mut bot.lock_recover().config)?,
        }
        if matches!(
            property.to_ascii_lowercase().as_str(),
            "steamlogin" | "steampassword"
        ) {
            self.clear_auth_terminal();
        }
        Ok(format!("Property {property} has been updated."))
    }
}

impl BotHandle {
    /// The client lock-free picker network context (audit #6,
    /// m3), when it offers one: a brief lock to snapshot the shared
    /// state, after which every network wait runs outside the mutex.
    fn picker_net(&self) -> Option<xrf_steam::PickerNet> {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().picker_net(),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().picker_net(),
        }
    }

    /// One app (name, PICS type) through the bot client (AppID
    /// cache / PICS), for the picker playability check.
    fn picker_app_info(&self, app_id: u32) -> Option<(String, String)> {
        match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().app_info(app_id),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().app_info(app_id),
        }
    }

    /// The GamesPlayedWhileIdle picker search (the user rule: an
    /// AppID is addable iff it is playable — ownership is not
    /// required). Owned matches come first, in the picker traditional
    /// name order; catalog candidates follow: an exact AppID query
    /// resolves that app directly, a text query goes through the
    /// store search endpoint. Every candidate type is resolved through
    /// the AppID cache / PICS (the store appdetails document is the
    /// fallback) and only playable types (game / application / demo)
    /// are offered. Catalog failures degrade to owned-only results
    /// rather than an error.
    fn picker_game_search(&self, query: &str, exclude: &[u32]) -> Vec<(u32, String)> {
        use xrf_steam::app_id_cache as cache;
        let query = query.trim();
        if query.is_empty() {
            return Vec::new();
        }
        // Audit #6, m3: when the client offers a lock-free picker
        // net (the live client does), the owned-games snapshot and
        // the per-app resolutions below run through it, so their
        // PICS network waits never hold this bot mutex. The fake
        // client offers none and keeps the locked calls; it never
        // touches the network, so the results are identical.
        let net = self.picker_net();
        let owned = match &net {
            Some(net) => net.owned_games(),
            None => match &self.inner {
                Inner::Fake(bot) => bot.lock_recover().owned_games(),
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => bot.lock_recover().owned_games(),
            },
        };
        let owned_hits = cache::owned_matches(&owned, query);
        let candidates: Vec<(u32, String)> = match query.parse::<u32>() {
            Ok(id) => vec![(id, String::new())],
            Err(_) => {
                // Cache name matches first (the store search index
                // omits non-purchasable apps such as FiveM), then
                // the store search results, deduplicated.
                let mut all = cache::cached_name_matches(query, 10);
                let mut seen_c: std::collections::HashSet<u32> =
                    all.iter().map(|(id, _)| *id).collect();
                for item in cache::search_store(query) {
                    if seen_c.insert(item.0) {
                        all.push(item);
                    }
                }
                all
            }
        };
        let mut seen: std::collections::HashSet<u32> =
            owned_hits.iter().map(|(id, _)| *id).collect();
        let filtered: Vec<(u32, String)> = candidates
            .into_iter()
            .take(15)
            .filter(|(id, _)| seen.insert(*id) && !exclude.contains(id))
            .collect();
        // #7 bounded parallel x4 candidate resolution (order and
        // max-10/playable rules unchanged); fake client sequential.
        let resolve = |net: &Option<xrf_steam::PickerNet>, id: u32| -> Option<(String, String)> {
            (match net {
                Some(net) => net.app_info(id),
                None => self.picker_app_info(id),
            })
            .or_else(|| {
                let (name, app_type, image) = cache::fetch_store_info(id)?;
                {
                    let mut c = cache::shared().lock_recover();
                    c.put_store_info(id, name.clone(), app_type.clone(), image, cache::now_secs());
                }
                cache::schedule_shared_save();
                Some((name, app_type))
            })
        };
        let mut resolved: Vec<Option<(String, String)>> = Vec::with_capacity(filtered.len());
        if net.is_some() {
            for chunk in filtered.chunks(4) {
                let chunk_results: Vec<Option<(String, String)>> = std::thread::scope(|scope| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|(id, _)| {
                            let net = net.clone();
                            scope.spawn(move || resolve(&net, *id))
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| h.join().unwrap_or_default())
                        .collect()
                });
                resolved.extend(chunk_results);
                if resolved
                    .iter()
                    .filter(|r| {
                        r.as_ref()
                            .map(|(_, ty)| cache::is_playable_type(ty))
                            .unwrap_or(false)
                    })
                    .count()
                    >= 10
                {
                    break;
                }
            }
        } else {
            for (id, _) in &filtered {
                resolved.push(resolve(&net, *id));
            }
        }
        let mut catalog: Vec<(u32, String)> = Vec::new();
        for ((id, search_name), resolved) in filtered.into_iter().zip(resolved) {
            if catalog.len() >= 10 {
                break;
            }
            if let Some((name, app_type)) = resolved {
                if cache::is_playable_type(&app_type) {
                    catalog.push((id, if name.is_empty() { search_name } else { name }));
                }
            }
        }
        cache::merge_picker_results(owned_hits, catalog, exclude, 10)
    }
}

impl CmdBotApi for BotHandle {
    fn status(&self) -> Result<String, String> {
        Ok(format!("Bot {} is {}.", self.name, self.state_text()))
    }
    fn start(&self) -> Result<String, String> {
        self.start_by_user()
    }
    fn stop(&self) -> Result<String, String> {
        self.stop_by_user()
    }
    fn pause(&self, permanent: bool) -> Result<String, String> {
        if self.is_retired() {
            return Err(format!(
                "Bot {} was replaced or deleted before the command reached it.",
                self.name
            ));
        }
        *self.paused.lock_recover() = true;
        self.set_paused_bot(true);
        self.pause_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(format!(
            "Bot {} paused{}.",
            self.name,
            if permanent { " permanently" } else { "" }
        ))
    }
    fn resume(&self) -> Result<String, String> {
        if self.is_retired() {
            return Err(format!(
                "Bot {} was replaced or deleted before the command reached it.",
                self.name
            ));
        }
        *self.paused.lock_recover() = false;
        self.set_paused_bot(false);
        self.pause_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(format!("Bot {} resumed.", self.name))
    }
    fn pause_timed(&self, resume_secs: Option<u64>) -> Result<String, String> {
        CmdBotApi::pause(self, false)?;
        // The timer may only ever resume THIS pause: any later pause
        // or resume is a newer user intent and bumps the generation,
        // turning the pending timer into a no-op.
        let gen = self.pause_gen.load(std::sync::atomic::Ordering::SeqCst);
        if let Some(secs) = resume_secs.filter(|s| *s > 0) {
            if let Some(handle) = self.weak_self.upgrade() {
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                    if *handle.paused.lock_recover()
                        && handle.pause_gen.load(std::sync::atomic::Ordering::SeqCst) == gen
                    {
                        let _ = CmdBotApi::resume(handle.as_ref());
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!(
                                "{}: Pause ended; automatically resumed after {secs} {}.",
                                handle.name,
                                plural(secs, "second", "seconds")
                            ),
                        );
                    }
                });
            }
            return Ok(format!(
                "Bot {} paused, will resume in {secs} {}.",
                self.name,
                plural(secs, "second", "seconds")
            ));
        }
        Ok(format!("Bot {} paused.", self.name))
    }
    fn two_factor_auth(&self) -> Result<String, String> {
        if self.is_retired() {
            return Err(format!(
                "Bot {} was replaced or deleted before the command reached it.",
                self.name
            ));
        }
        let secret = self
            .ma
            .lock_recover()
            .as_ref()
            .map(|ma| ma.shared_secret.clone());
        let secret =
            secret.ok_or_else(|| "Mobile authenticator is not enabled on this bot.".to_string())?;
        let now = epoch_secs_now()?;
        xrf_core::ma::generate_token_for_time(&secret, now)
            .ok_or_else(|| "Could not generate a token (invalid shared secret).".to_string())
    }
    fn handle(&self, cmd: &xrf_commands::Command) -> Result<String, String> {
        match cmd {
            xrf_commands::Command::Owns { query, .. } => {
                // Audit-4: owned_games() can run the full PICS
                // license expansion (network waits); it used to do
                // so under the bot mutex, stalling the panel for
                // this bot. The picker net snapshots the shared
                // client state under a brief lock and expands
                // lock-free, exactly like the games picker.
                let games = match self.picker_net() {
                    Some(net) => net.owned_games(),
                    None => match &self.inner {
                        Inner::Fake(bot) => bot.lock_recover().owned_games(),
                        #[cfg(feature = "steamkit")]
                        Inner::Live(bot) => bot.lock_recover().owned_games(),
                    },
                };
                if games.is_empty() {
                    return Ok(format!(
                        "Bot {} owns no apps (or is not online).",
                        self.name
                    ));
                }
                let line = |id: &u32, name: &str| {
                    if name.is_empty() {
                        format!("Owned already: app/{id}")
                    } else {
                        format!("Owned already: app/{id} | {name}")
                    }
                };
                let q = query.as_deref().map(str::trim).unwrap_or("");
                if q.is_empty() || q.starts_with("regex/") {
                    // the panel's games picker asks for `owns <bot> regex/.` and
                    // parses one "Owned already: app/<id> | <name>" line per
                    // game; a bare `owns` lists everything the same way.
                    return Ok(games
                        .iter()
                        .map(|(id, name)| line(id, name))
                        .collect::<Vec<_>>()
                        .join("\n"));
                }
                if let Ok(want) = q.parse::<u32>() {
                    return Ok(match games.iter().find(|(id, _)| *id == want) {
                        Some((id, name)) => line(id, name),
                        None => format!("Not owned yet: app/{want}"),
                    });
                }
                let needle = q.to_lowercase();
                let hits: Vec<String> = games
                    .iter()
                    .filter(|(_, name)| name.to_lowercase().contains(&needle))
                    .map(|(id, name)| line(id, name))
                    .collect();
                if hits.is_empty() {
                    Ok(format!("Not owned yet: {q}"))
                } else {
                    Ok(hits.join("\n"))
                }
            }
            xrf_commands::Command::Balance { .. } => {
                let wallet = match &self.inner {
                    Inner::Fake(bot) => bot.lock_recover().wallet(),
                    #[cfg(feature = "steamkit")]
                    Inner::Live(bot) => bot.lock_recover().wallet(),
                };
                match wallet {
                    Some((cents, currency)) => Ok(format!(
                        "Wallet balance: {:.2} (currency {})",
                        cents as f64 / 100.0,
                        currency
                    )),
                    None => Err("Wallet info is not available yet.".into()),
                }
            }
            xrf_commands::Command::Level { .. } => {
                let session = self
                    .web_session()
                    .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
                let url = format!(
                    "https://steamcommunity.com/profiles/{}/badges/?l=english&p=1",
                    session.steam_id()
                );
                let (_, body) = session.get(&url)?;
                let from_marker = |marker: &str| -> Option<u32> {
                    let i = body.find(marker)?;
                    let rest = &body[i + marker.len()..];
                    let start = rest.find(|c: char| c.is_ascii_digit())?;
                    let num: String = rest[start..]
                        .chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect();
                    num.parse().ok()
                };
                // The badges page carries the level in its meta
                // description ("Steam Level: 3.") and in the level circle.
                let level = from_marker("Steam Level:")
                    .or_else(|| from_marker("friend_player_level_num"))
                    .ok_or_else(|| "Couldn't read the Steam level.".to_string())?;
                Ok(format!("Steam level: {level}"))
            }
            xrf_commands::Command::Inventory { .. } => {
                let items = self.inventory_items()?;
                let tradable = items.iter().filter(|i| i.tradable).count();
                let marketable = items.iter().filter(|i| i.marketable).count();
                let mut by_type: std::collections::BTreeMap<String, usize> =
                    std::collections::BTreeMap::new();
                for item in &items {
                    *by_type.entry(item.type_name.clone()).or_default() += 1;
                }
                let mut lines = vec![format!(
                    "{} items in the Steam Community inventory ({} tradable, {} marketable):",
                    items.len(),
                    tradable,
                    marketable
                )];
                for (name, count) in by_type {
                    if !name.is_empty() {
                        lines.push(format!("{name}: {count}"));
                    }
                }
                Ok(lines.join("\n"))
            }
            xrf_commands::Command::Farm { .. } => {
                if !self.refresh_farming() {
                    return Err("Farming discovery failed (no web session).".into());
                }
                let games = match &self.inner {
                    Inner::Fake(bot) => bot.lock_recover().farming_games(),
                    #[cfg(feature = "steamkit")]
                    Inner::Live(bot) => bot.lock_recover().farming_games(),
                };
                let cards: u32 = games.iter().map(|g| u32::from(g.cards_remaining)).sum();
                Ok(format!(
                    "Farming queue: {} {}, {} {} remaining. State: {}.",
                    games.len(),
                    plural(games.len() as u64, "game", "games"),
                    cards,
                    plural(u64::from(cards), "card", "cards"),
                    self.state_text()
                ))
            }
            xrf_commands::Command::Reset { .. } => {
                self.reset_core();
                Ok(format!("Bot {} farming state has been reset.", self.name))
            }
            xrf_commands::Command::Stats { .. } => {
                let uptime = PROCESS_START
                    .get()
                    .map(|t| t.elapsed().as_secs())
                    .unwrap_or(0);
                let memory_kb = std::fs::read_to_string("/proc/self/statm")
                    .ok()
                    .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
                    .map(|pages| pages * 4)
                    .unwrap_or(0);
                Ok(format!(
                    "XinuRustyFarm {VERSION} uptime {:02}:{:02}:{:02}, memory ~{} MB. Bot {} is {}.",
                    uptime / 3600,
                    (uptime % 3600) / 60,
                    uptime % 60,
                    memory_kb / 1024,
                    self.name,
                    self.state_text()
                ))
            }
            xrf_commands::Command::Unpack { .. } => {
                let session = self
                    .web_session()
                    .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
                let items = self.inventory_items()?;
                let mut unpacked = 0usize;
                let mut failed = 0usize;
                for item in items
                    .iter()
                    .filter(|i| i.asset_type() == xrf_config::e_asset_type::BOOSTER_PACK)
                {
                    let Some(app) = item.market_fee_app else {
                        continue;
                    };
                    let params = vec![
                        ("sessionid".to_owned(), session.session_id().to_owned()),
                        ("appid".to_owned(), app.to_string()),
                        ("assetid".to_owned(), item.asset_id.clone()),
                    ];
                    match session
                        .post_form("https://steamcommunity.com/my/ajaxunpackbooster/", &params)
                    {
                        Ok((200, body))
                            if body.contains("\"success\":1")
                                || body.contains("\"success\": 1") =>
                        {
                            unpacked += 1;
                        }
                        _ => failed += 1,
                    }
                }
                Ok(format!(
                    "Unpacked {unpacked} booster {}, {failed} failed.",
                    plural(unpacked as u64, "pack", "packs")
                ))
            }
            xrf_commands::Command::Play { app_ids, .. } => {
                if app_ids.is_empty() {
                    return Err("No games given.".into());
                }
                match &self.inner {
                    Inner::Fake(bot) => bot.lock_recover().play_custom(app_ids.clone()),
                    #[cfg(feature = "steamkit")]
                    Inner::Live(bot) => bot.lock_recover().play_custom(app_ids.clone()),
                }
                Ok(format!(
                    "Bot {} is now playing: {}.",
                    self.name,
                    app_ids
                        .iter()
                        .map(|a| a.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
            xrf_commands::Command::Nickname { nickname, .. } => {
                let Some(name) = nickname else {
                    return Err("No nickname given.".into());
                };
                let done = match &self.inner {
                    Inner::Fake(bot) => bot.lock_recover().set_nickname(name),
                    #[cfg(feature = "steamkit")]
                    Inner::Live(bot) => bot.lock_recover().set_nickname(name),
                };
                if done {
                    Ok(format!("Nickname changed to {name}."))
                } else {
                    Err("Couldn't change the nickname (bot offline?).".into())
                }
            }
            xrf_commands::Command::Privacy { settings, .. } => {
                let session = self
                    .web_session()
                    .ok_or_else(|| "Bot is not logged on (no web session).".to_string())?;
                // The reference's argument order: Profile, OwnedGames, Playtime,
                // FriendsList, Inventory, InventoryGifts, Comments.
                // ECommunityPrivacy: Private=1, FriendsOnly=2, Public=3;
                // unspecified settings default to Private, as in the reference.
                let parse_setting = |s: &str| -> Option<i32> {
                    match s.to_ascii_lowercase().as_str() {
                        "private" => Some(1),
                        "friendsonly" | "friends only" => Some(2),
                        "public" => Some(3),
                        _ => s.parse().ok().filter(|v| (1..=3).contains(v)),
                    }
                };
                let fields = [
                    "PrivacyProfile",
                    "PrivacyOwnedGames",
                    "PrivacyPlaytime",
                    "PrivacyFriendsList",
                    "PrivacyInventory",
                    "PrivacyInventoryGifts",
                ];
                let mut params = vec![("sessionid".to_owned(), session.session_id().to_owned())];
                for (i, field) in fields.iter().enumerate() {
                    let value = match settings.get(i) {
                        Some(raw) => parse_setting(raw)
                            .ok_or_else(|| format!("Invalid privacy setting: {raw}"))?,
                        None => 1,
                    };
                    params.push((field.to_string(), value.to_string()));
                }
                if let Some(raw) = settings.get(6) {
                    let value = parse_setting(raw)
                        .ok_or_else(|| format!("Invalid privacy setting: {raw}"))?;
                    params.push(("eCommentPermission".to_owned(), value.to_string()));
                }
                let url = format!(
                    "https://steamcommunity.com/profiles/{}/ajaxsetprivacy/",
                    session.steam_id()
                );
                let (status, body) = session.post_form(&url, &params)?;
                if status == 200
                    && (body.contains("\"success\":1") || body.contains("\"success\": 1"))
                {
                    Ok("Privacy settings updated.".into())
                } else {
                    Err(format!("Steam refused the privacy change (HTTP {status})."))
                }
            }
            xrf_commands::Command::Input {
                property, value, ..
            } => self.input_property(property, value),
            xrf_commands::Command::FarmingBlacklist { .. } => {
                let db = self.load_db();
                Ok(format_list(
                    "Farming blacklist",
                    &db.farming_blacklist_app_ids,
                ))
            }
            xrf_commands::Command::FarmingQueue { .. } => {
                let db = self.load_db();
                Ok(format_list(
                    "Farming priority queue",
                    &db.farming_priority_queue_app_ids,
                ))
            }
            xrf_commands::Command::MatchActivelyBlacklist { .. } => {
                let db = self.load_db();
                Ok(format_list(
                    "Match-actively blacklist",
                    &db.match_actively_blacklist_app_ids,
                ))
            }
            xrf_commands::Command::TradingBlacklist { .. } => {
                let db = self.load_db();
                Ok(format_list(
                    "Trading blacklist",
                    &db.trading_blacklist_steam_ids,
                ))
            }
            xrf_commands::Command::ListEdit {
                list, add, values, ..
            } => self.edit_list(*list, *add, values),
            xrf_commands::Command::BackgroundGamesRedeemer { .. } => {
                let db = self.load_db();
                if db.games_to_redeem_in_background.is_empty() {
                    Ok("No games are waiting to be redeemed in the background.".into())
                } else {
                    // Names only: CD keys are credentials and stay out of
                    // replies/logs (the reference prints them; we deliberately don't).
                    let names: Vec<&str> = db
                        .games_to_redeem_in_background
                        .iter()
                        .map(|(_, name)| name.as_str())
                        .collect();
                    Ok(format!(
                        "{} {} to redeem in background: {}",
                        names.len(),
                        plural(names.len() as u64, "game", "games"),
                        names.join(", ")
                    ))
                }
            }
            xrf_commands::Command::BackgroundGamesRedeemerClear { .. } => {
                let _db_guard = self.db_guard();
                let mut db = self.load_db();
                let count = db.games_to_redeem_in_background.len();
                db.games_to_redeem_in_background.clear();
                self.save_db(&db)?;
                Ok(format!(
                    "Cleared {count} {} from the background redeemer.",
                    plural(count as u64, "game", "games")
                ))
            }
            xrf_commands::Command::Redeem {
                keys,
                flags,
                foreground,
                ..
            } => self.redeem(keys, flags, *foreground),
            other => Err(format!(
                "Command {} is not available on this bot.",
                other.name()
            )),
        }
    }
    fn two_factor_auth_confirm(&self, accept: bool) -> Result<String, String> {
        let handled = self.handle_confirmations(accept, None, None)?;
        Ok(format!(
            "{} {} {}.",
            if accept { "Accepted" } else { "Declined" },
            handled.len(),
            plural(handled.len() as u64, "confirmation", "confirmations")
        ))
    }
    fn add_license(&self, app_ids: &[u32]) -> Result<String, String> {
        let deduped = dedup_order(app_ids);
        if deduped.is_empty() {
            return Err("No games given.".into());
        }
        if deduped.len() > 1000 {
            return Err(format!(
                "Too many games: {} given, at most 1000 per addlicense.",
                deduped.len()
            ));
        }
        let app_ids = &deduped[..];
        let mut granted = match &self.inner {
            Inner::Fake(bot) => bot.lock_recover().request_free_license(app_ids),
            #[cfg(feature = "steamkit")]
            Inner::Live(bot) => bot.lock_recover().request_free_license(app_ids),
        };
        // The CM RequestFreeLicense only grants apps whose own
        // package is free (F2P, true free packages). Discounted-to-
        // free offers — 100%-off games and promotional DLC packs —
        // exist only as store packages: fall back to the reference's web route
        // (resolve the app's free package, claim it by subID) for
        // whatever the CM request did not grant.
        let granted_set: std::collections::HashSet<u32> = granted.iter().copied().collect();
        let missing: Vec<u32> = app_ids
            .iter()
            .copied()
            .filter(|id| !granted_set.contains(id))
            .collect();
        if !missing.is_empty() {
            if let Some(session) = self.web_session() {
                for (index, app) in missing.into_iter().enumerate() {
                    if index > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                    }
                    if let Some(package_id) = session.free_package_for_app(app) {
                        if session.add_free_license_package(package_id) {
                            granted.push(app);
                        }
                    }
                }
            }
        }
        if !granted.is_empty() {
            // #3: a web-route grant can leave the owned snapshot
            // stale; drop it so the next query re-expands.
            match &self.inner {
                Inner::Fake(bot) => bot.lock_recover().invalidate_owned_games(),
                #[cfg(feature = "steamkit")]
                Inner::Live(bot) => bot.lock_recover().invalidate_owned_games(),
            }
        }
        let granted_set: std::collections::HashSet<u32> = granted.iter().copied().collect();
        let lines: Vec<String> = app_ids
            .iter()
            .map(|id| {
                if granted_set.contains(id) {
                    format!("app/{id} | license granted")
                } else {
                    format!("app/{id} | not granted (already owned or not free)")
                }
            })
            .collect();
        Ok(lines.join("\n"))
    }
}

// ---------------------------------------------------------------------------
// Command resolution across all bots + the global (XRF) target.
// ---------------------------------------------------------------------------

struct Global;
impl GlobalApi for Global {
    fn version(&self) -> Result<String, String> {
        Ok(format!("XinuRustyFarm {VERSION}"))
    }
    fn help(&self) -> Result<String, String> {
        Ok("Commands: status [bot], sa, start/stop/pause/resume/restart <bot>, farm, balance, level, inventory, owns <bot> <query>, oa <query>, play <bot> <appIDs>, addlicense <bot> <appIDs>, ala <appIDs>, redeem <bot> <keys>, r^ <bot> <flags> <keys> (V validate, SI skip initial, FF forward, FD distribute), loot/transfer <bot> [destination], 2fa/2faok/2fano, input <bot> <property> <value>, nickname, privacy, fb/fq/mab/tb lists, bgr/bgrclear, encrypt/hash, version, help, exit, update".into())
    }
    fn exit(&self) -> Result<String, String> {
        Err("Exit is only available from the console.".into())
    }
    fn update(&self) -> Result<String, String> {
        Err("Self-update is disabled in XinuRustyFarm.".into())
    }
    /// ENCRYPT/HASH (owner-only, deliberately absent from the panel
    /// commands help): the crypto itself is the reference's CryptoHelper
    /// port, the same code the IPC Encrypt/Hash endpoints use. An
    /// unknown method is an error, never a plaintext fallback.
    fn handle(&self, cmd: &xrf_commands::Command) -> Result<String, String> {
        use xrf_commands::Command;
        match cmd {
            Command::Encrypt { method, text } => {
                let parsed = parse_crypto_method(method).ok_or_else(|| {
                    format!(
                        "Unknown encryption method: {method}. Use PlainText, AES, ProtectedDataForCurrentUser, EnvironmentVariable or File (or 0-4)."
                    )
                })?;
                xrf_config::crypto::encrypt(parsed, text).ok_or_else(|| {
                    format!("Encryption method {method} is not available on this platform.")
                })
            }
            Command::Hash { method, text } => {
                let parsed = parse_hashing_method(method).ok_or_else(|| {
                    format!(
                        "Unknown hashing method: {method}. Use PlainText, SCrypt or Pbkdf2 (or 0-2)."
                    )
                })?;
                Ok(xrf_config::crypto::hash(parsed, text))
            }
            _ => Err(format!("Command {} is not available.", cmd.name())),
        }
    }
}

fn parse_crypto_method(method: &str) -> Option<u8> {
    match method.to_ascii_lowercase().as_str() {
        "plaintext" | "0" => Some(xrf_config::e_crypto_method::PLAIN_TEXT),
        "aes" | "1" => Some(xrf_config::e_crypto_method::AES),
        "protecteddataforcurrentuser" | "2" => {
            Some(xrf_config::e_crypto_method::PROTECTED_DATA_FOR_CURRENT_USER)
        }
        "environmentvariable" | "3" => Some(xrf_config::e_crypto_method::ENVIRONMENT_VARIABLE),
        "file" | "4" => Some(xrf_config::e_crypto_method::FILE),
        _ => None,
    }
}

fn parse_hashing_method(method: &str) -> Option<u8> {
    match method.to_ascii_lowercase().as_str() {
        "plaintext" | "0" => Some(xrf_config::e_hashing_method::PLAIN_TEXT),
        "scrypt" | "1" => Some(xrf_config::e_hashing_method::S_CRYPT),
        "pbkdf2" | "2" => Some(xrf_config::e_hashing_method::PBKDF2),
        _ => None,
    }
}

struct Resolver<'a> {
    handles: &'a [Arc<BotHandle>],
    current: usize,
    global: Global,
}

impl BotResolver for Resolver<'_> {
    fn current(&self) -> (&str, &dyn CmdBotApi) {
        let h = &self.handles[self.current];
        (&h.name, h.as_ref())
    }
    fn bot(&self, name: &str) -> Option<&dyn CmdBotApi> {
        self.handles
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.as_ref() as &dyn CmdBotApi)
    }
    fn bot_with_name(&self, name: &str) -> Option<(String, &dyn CmdBotApi)> {
        self.handles
            .iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
            .map(|h| (h.name.clone(), h.as_ref() as &dyn CmdBotApi))
    }
    fn all_bots(&self) -> Vec<(String, &dyn CmdBotApi)> {
        self.handles
            .iter()
            .map(|h| (h.name.clone(), h.as_ref() as &dyn CmdBotApi))
            .collect()
    }
    fn global(&self) -> &dyn GlobalApi {
        &self.global
    }
}

/// LOOT/TRANSFER need two bots at once (sender + destination), which
/// the per-bot command dispatch cannot express; they are intercepted
/// here, where all handles are visible.
/// The AppID list of a loot/transfer suffix variant: comma-separated
/// AppIDs, every entry range-checked. A malformed entry is an
/// error, never silently dropped (dropping it would loot or
/// transfer a different set than asked).
fn parse_app_id_args(arg: Option<&String>) -> Result<Vec<u32>, String> {
    let Some(arg) = arg else {
        return Ok(Vec::new());
    };
    let mut apps = Vec::new();
    for part in arg.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.parse::<u32>() {
            Ok(id) if id != 0 => apps.push(id),
            _ => return Err(format!("Invalid AppID: {part}")),
        }
    }
    Ok(apps)
}

/// Redeem orchestration for the switches the per-bot dispatcher
/// cannot express: V (validate only), SI (skip the initial bot),
/// forwarding (to the master bot) and distributing (move to the
/// next bot on already-owned). Plain redeem without any of these
/// switches falls through to the dispatcher unchanged. Each
/// candidate is access-gated like a transfer source.
fn run_redeem_family(
    handles: &[Arc<BotHandle>],
    receiving_name: &str,
    cmd: &xrf_commands::Command,
    receiving_access: u8,
    access_of: &dyn Fn(&str) -> u8,
) -> Option<String> {
    use xrf_commands::Command;
    let Command::Redeem {
        target,
        keys,
        flags,
        foreground,
    } = cmd
    else {
        return None;
    };
    if receiving_access < xrf_commands::access::FAMILY_SHARING {
        return Some(String::new());
    }
    let find = |name: &str| handles.iter().find(|h| h.name.eq_ignore_ascii_case(name));
    // Resolve the targeted bots (comma list / XRF), deduped.
    let mut targets: Vec<Arc<BotHandle>> = Vec::new();
    for part in target.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        if part.eq_ignore_ascii_case("XRF") {
            for h in handles {
                if !targets.iter().any(|t| t.name.eq_ignore_ascii_case(&h.name)) {
                    targets.push(h.clone());
                }
            }
        } else if let Some(h) = find(part) {
            if !targets.iter().any(|t| t.name.eq_ignore_ascii_case(&h.name)) {
                targets.push(h.clone());
            }
        } else {
            return Some(format!("<XRF> Couldn't find any bot named {part}!"));
        }
    }
    let Some(initial) = targets.first().cloned() else {
        return Some(format!("<XRF> Couldn't find any bot named {target}!"));
    };
    let switches = redeem_switches(flags, initial.config_snapshot().redeeming_preferences);
    if !switches.validate && !switches.skip_initial && !switches.forward && !switches.distribute {
        return None;
    }
    let allowed = |h: &BotHandle| {
        let effective = if h.name.eq_ignore_ascii_case(receiving_name) {
            receiving_access
        } else {
            xrf_commands::proxy_access(receiving_access, access_of(&h.name))
        };
        effective >= xrf_commands::min_access(cmd)
    };
    if switches.validate {
        if !allowed(&initial) {
            return Some(format!("<{}> Access denied!", initial.name));
        }
        let text = initial
            .redeem(keys, flags, *foreground)
            .unwrap_or_else(|e| e);
        return Some(format!("<{}> {text}", initial.name));
    }
    // Candidate sequence.
    let mut candidates: Vec<Arc<BotHandle>> = Vec::new();
    let push = |h: &Arc<BotHandle>, candidates: &mut Vec<Arc<BotHandle>>| {
        if !candidates
            .iter()
            .any(|c| c.name.eq_ignore_ascii_case(&h.name))
        {
            candidates.push(h.clone());
        }
    };
    if switches.forward {
        let master_id = initial.first_master_id();
        match handles
            .iter()
            .find(|h| master_id != 0 && h.steam_id() == Some(master_id))
        {
            Some(master) if !master.name.eq_ignore_ascii_case(&initial.name) => {
                push(master, &mut candidates);
            }
            _ => {
                return Some(format!(
                    "<{}> Forwarding requested but no master bot is available; nothing was redeemed.",
                    initial.name
                ));
            }
        }
    } else {
        if !switches.skip_initial {
            push(&initial, &mut candidates);
        }
        // Distributing / skipping considers every other bot, the
        // targeted ones first.
        for h in targets.iter().chain(handles.iter()) {
            if !h.name.eq_ignore_ascii_case(&initial.name) {
                push(h, &mut candidates);
            }
        }
        if !switches.distribute && !switches.skip_initial {
            candidates.truncate(1);
        }
    }
    if candidates.is_empty() {
        return Some(format!(
            "<{}> SkipInitial: no other bot to redeem on; nothing was redeemed.",
            initial.name
        ));
    }
    // Strip orchestration flags before handing a key to a bot so
    // its own preferences cannot re-forward/re-skip it.
    let inner_flags: Vec<String> = flags
        .iter()
        .filter(|f| {
            !matches!(
                f.to_ascii_uppercase().as_str(),
                "V" | "VALIDATE"
                    | "SI"
                    | "SKIPINITIAL"
                    | "FF"
                    | "FORCEFORWARDING"
                    | "FD"
                    | "FORCEDISTRIBUTING"
            )
        })
        .cloned()
        .collect();
    // Same dedup + cap as the single-bot redeem path: duplicate
    // keys must not redeem across several candidate bots, and a
    // family redeem is bounded like any other.
    let keys = dedup_order(keys);
    if keys.is_empty() {
        return Some(format!("<{}> No keys given.", initial.name));
    }
    if keys.len() > 100 {
        return Some(format!(
            "<{}> Too many keys: {} given, at most 100 per redeem.",
            initial.name,
            keys.len()
        ));
    }
    let mut lines: Vec<String> = Vec::new();
    for key in &keys {
        let mut settled = false;
        for candidate in &candidates {
            if !allowed(candidate) {
                lines.push(format!("<{}> Access denied!", candidate.name));
                continue;
            }
            match candidate.redeem_single(key, &inner_flags, *foreground) {
                Ok((details, text)) => {
                    lines.push(format!("<{}> {text}", candidate.name));
                    // Already-owned (9) is the one outcome that
                    // moves a distributing/skipping key onward;
                    // activation, queueing, duplicate/invalid and
                    // transport outcomes settle it here.
                    if details == Some(9)
                        && (switches.distribute || switches.skip_initial)
                        && !switches.forward
                    {
                        continue;
                    }
                    settled = true;
                    break;
                }
                Err(error) => {
                    lines.push(format!("<{}> {error}", candidate.name));
                    settled = true;
                    break;
                }
            }
        }
        if !settled {
            lines.push(format!(
                "<{}> {} | already owned on every candidate bot",
                initial.name,
                mask_product_key(key)
            ));
        }
    }
    Some(lines.join("\n"))
}

/// The loot/transfer intercept, with the caller's access threaded
/// through exactly as [`xrf_commands::execute_with_access`] receives
/// it: `receiving_name`/`receiving_access` describe the bot that
/// received the command, and `access_of` resolves the caller's access
/// on any other bot for the reference's proxy rule. Every source bot is gated
/// per bot (Master, per `min_access`) before anything is sent from
/// it, so a future chat ingress through `run_command_with_access`
/// cannot loot or transfer from a bot the caller does not master.
/// IPC and the local CLI call as Owner, so production is unchanged.
fn run_transfer_family(
    handles: &[Arc<BotHandle>],
    receiving_name: &str,
    cmd: &xrf_commands::Command,
    receiving_access: u8,
    access_of: &dyn Fn(&str) -> u8,
) -> Option<String> {
    use xrf_commands::Command;
    // Only the forms this intercept actually runs are handled here;
    // a bare `transfer <Bots>` with no destination still falls
    // through to the dispatcher, as before.
    let handled = matches!(
        cmd,
        Command::Loot { .. }
            | Command::TransferAdvanced { .. }
            | Command::Transfer {
                destination: Some(_),
                ..
            }
    );
    if !handled {
        return None;
    }
    // The feedback rule, same as the dispatcher: a caller below
    // FamilySharing on the receiving bot gets total silence.
    if receiving_access < xrf_commands::access::FAMILY_SHARING {
        return Some(String::new());
    }
    let find = |name: &str| handles.iter().find(|h| h.name.eq_ignore_ascii_case(name));
    // Comma-separated source lists (fan-out): each name
    // resolves independently — XRF means every bot except the
    // destination, a known bot runs (gated per bot in `run`), and
    // an unknown name answers bot-not-found in place instead of
    // the whole command silently doing nothing (the old single
    // lookup of "bot1,bot2" matched no bot and replied empty).
    // Repeated names run once.
    let sources = |target: &str, dest: &Arc<BotHandle>| -> Vec<Result<Arc<BotHandle>, String>> {
        let mut out: Vec<Result<Arc<BotHandle>, String>> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for part in target.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            if part.eq_ignore_ascii_case("XRF") {
                for h in handles
                    .iter()
                    .filter(|h| !h.name.eq_ignore_ascii_case(&dest.name))
                {
                    if !seen.iter().any(|n| n.eq_ignore_ascii_case(&h.name)) {
                        seen.push(h.name.clone());
                        out.push(Ok(h.clone()));
                    }
                }
            } else if seen.iter().any(|n| n.eq_ignore_ascii_case(part)) {
                continue;
            } else {
                seen.push(part.to_owned());
                match find(part) {
                    Some(h) => out.push(Ok(h.clone())),
                    None => out.push(Err(format!("<XRF> Couldn't find any bot named {part}!"))),
                }
            }
        }
        if out.is_empty() {
            out.push(Err(format!("<XRF> Couldn't find any bot named {target}!")));
        }
        out
    };
    let run = |source: &BotHandle,
               dest: &BotHandle,
               types: &std::collections::BTreeSet<xrf_config::EAssetType>,
               apps: Option<(&[u32], bool)>| {
        // Per-source-bot gate, mirroring the dispatcher's fan-out:
        // the receiving bot itself uses the receiving access, any
        // other source goes through the reference's proxy rule (Owner on the
        // receiving bot carries over; below that the caller's access
        // on the source bot itself governs). A source the caller
        // does not master is denied in place and sends nothing,
        // while mastered sources in the same fan-out still run.
        let effective = if source.name.eq_ignore_ascii_case(receiving_name) {
            receiving_access
        } else {
            xrf_commands::proxy_access(receiving_access, access_of(&source.name))
        };
        if effective < xrf_commands::min_access(cmd) {
            return format!("<{}> Access denied!", source.name);
        }
        let result = source.transfer_items_to(dest, types, apps);
        let text = result.unwrap_or_else(|e| e);
        format!("<{}> {text}", source.name)
    };
    match cmd {
        Command::Transfer {
            target,
            destination,
        } => {
            let dest_name = destination.as_deref()?;
            let Some(dest) = find(dest_name) else {
                return Some(format!("<XRF> Couldn't find any bot named {dest_name}!"));
            };
            let lines: Vec<String> = sources(target, dest)
                .iter()
                .map(|s| match s {
                    Ok(s) => {
                        let types = s.config_snapshot().transferable_types;
                        run(s, dest, &types, None)
                    }
                    Err(message) => message.clone(),
                })
                .collect();
            Some(lines.join("\n"))
        }
        Command::TransferAdvanced {
            target,
            args,
            variant,
        } => {
            if *variant == '&' {
                return Some(
                    "<XRF> transfer& (rarity-based transfer) is not supported by XinuRustyFarm."
                        .into(),
                );
            }
            let dest_name = args.first()?;
            let Some(dest) = find(dest_name) else {
                return Some(format!("<XRF> Couldn't find any bot named {dest_name}!"));
            };
            let apps = match parse_app_id_args(args.get(1)) {
                Ok(apps) => apps,
                Err(message) => return Some(format!("<XRF> {message}")),
            };
            if apps.is_empty() {
                return Some(format!(
                    "<XRF> transfer{variant} needs at least one AppID: transfer{variant} <Bots> <DestinationBot> <AppIDs>."
                ));
            }
            let exclude = *variant == '%';
            let lines: Vec<String> = sources(target, dest)
                .iter()
                .map(|s| match s {
                    Ok(s) => {
                        let types = s.config_snapshot().transferable_types;
                        run(s, dest, &types, Some((&apps, exclude)))
                    }
                    Err(message) => message.clone(),
                })
                .collect();
            Some(lines.join("\n"))
        }
        Command::Loot {
            target,
            args,
            variant,
        } => {
            if *variant == '&' {
                return Some(
                    "<XRF> loot& (rarity-based loot) is not supported by XinuRustyFarm.".into(),
                );
            }
            // The reference loots to the master account's bot: the bot whose
            // SteamID is the configured SteamOwnerID.
            let owner = *STEAM_OWNER_ID.lock_recover();
            let dest = handles.iter().find(|h| h.steam_id() == Some(owner));
            let Some(dest) = dest else {
                return Some(
                    "<XRF> Couldn't find the master bot (SteamOwnerID) to loot to!".into(),
                );
            };
            let filter = if *variant == '\0' {
                None
            } else {
                let apps = match parse_app_id_args(args.first()) {
                    Ok(apps) => apps,
                    Err(message) => return Some(format!("<XRF> {message}")),
                };
                if apps.is_empty() {
                    return Some(format!(
                        "<XRF> loot{variant} needs at least one AppID: loot{variant} <Bots> <AppIDs>."
                    ));
                }
                Some((apps, *variant == '%'))
            };
            let lines: Vec<String> = sources(target, dest)
                .iter()
                .map(|s| match s {
                    Ok(s) => {
                        let types = s.config_snapshot().lootable_types;
                        run(
                            s,
                            dest,
                            &types,
                            filter
                                .as_ref()
                                .map(|(apps, exclude)| (apps.as_slice(), *exclude)),
                        )
                    }
                    Err(message) => message.clone(),
                })
                .collect();
            Some(lines.join("\n"))
        }
        _ => None,
    }
}

/// Run a command as the IPC panel and the local CLI do: as Owner,
/// exactly like the reference's IPC controllers. Production callers use this;
/// it is a thin wrapper over [`run_command_with_access`].
fn run_command(handles: &[Arc<BotHandle>], text: &str) -> Result<String, String> {
    run_command_with_access(handles, 0, text, xrf_commands::access::OWNER, &|_| {
        xrf_commands::access::OWNER
    })
}

/// Run a command for a caller with limited access (the shape a
/// future Steam chat ingress must use): `current` is the index of
/// the bot that received the command, `receiving_access` is the
/// caller's effective access on that bot, and `access_of` resolves
/// the caller's access on any other bot. Loot/transfer and every
/// other command go through the same access rules; there is no
/// ungated path around the dispatcher.
fn run_command_with_access(
    handles: &[Arc<BotHandle>],
    current: usize,
    text: &str,
    receiving_access: u8,
    access_of: &dyn Fn(&str) -> u8,
) -> Result<String, String> {
    let prefixed = if text.trim_start().starts_with('!') {
        text.trim().to_owned()
    } else {
        format!("!{}", text.trim())
    };
    let cmd = match xrf_commands::parse(&prefixed) {
        Some(cmd) => cmd,
        None => {
            return Err(format!("Couldn't parse command: {text}"));
        }
    };
    if handles.is_empty() {
        return Ok(format!(
            "<XRF> {}",
            xrf_commands::tr(xrf_commands::Msg::NoBotsConfigured)
        ));
    }
    let current = current.min(handles.len() - 1);
    if let Some(reply) = run_redeem_family(
        handles,
        &handles[current].name,
        &cmd,
        receiving_access,
        access_of,
    ) {
        return Ok(reply);
    }
    if let Some(reply) = run_transfer_family(
        handles,
        &handles[current].name,
        &cmd,
        receiving_access,
        access_of,
    ) {
        return Ok(reply);
    }
    let resolver = Resolver {
        handles,
        current,
        global: Global,
    };
    Ok(xrf_commands::execute_with_access(
        &cmd,
        &resolver,
        receiving_access,
        access_of,
    ))
}

// ---------------------------------------------------------------------------
// IPC surface over the same handles.
// ---------------------------------------------------------------------------

/// In-memory log ring buffer backing the IPC log endpoint. Lines are
/// also printed to stdout, exactly like before.
static LOG_BUFFER: Mutex<std::collections::VecDeque<(u64, u64, String)>> =
    Mutex::new(std::collections::VecDeque::new());
static LOG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Current epoch seconds for Steam Guard/confirmation signing.
/// A clock before the epoch is an honest error (audit-7): the
/// old `unwrap_or(0)` fed time=0 into the maFile crypto, which
/// panicked mirroring the reference's throw.
fn epoch_secs_now() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .ok()
        .filter(|secs| *secs > 0)
        .ok_or_else(|| "System clock is set before the Unix epoch.".to_string())
}

/// Correct singular/plural noun for a counted log message
/// ("1 minute", "3 minutes") instead of "minute(s)".
fn plural(count: u64, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 {
        singular
    } else {
        plural
    }
}

/// One wording/level for every badge-discovery 429 notice
/// (loop start, reconnect, periodic discovery).
fn log_badge_rate_limited(name: &str, minutes: u64) {
    elog(
        xrf_steam::LogLevel::Warn,
        &format!(
            "{name}: Badge discovery rate-limited; next discovery in {minutes} {}.",
            plural(minutes, "minute", "minutes")
        ),
    );
}

/// Classify a failed (background/sequential) start for the log:
/// a user Stop or a replaced handle is not a failure, an
/// InvalidPassword rejection already logged its own ERROR line
/// at the latch transition (detail only here, no duplicate),
/// anything else is a start failure.
fn log_start_failure(name: &str, error: &str) {
    if error.contains("InvalidPassword") {
        elog(
            xrf_steam::LogLevel::Debug,
            &format!("{name}: Start failed: {error}"),
        );
    } else if error.contains("stopped by the user")
        || error.contains("superseded by an explicit Stop")
        || error.contains("cancelled by an explicit Stop")
    {
        elog(
            xrf_steam::LogLevel::Info,
            &format!("{name}: Stopped by the user; not starting until Start."),
        );
    } else if error.contains("replaced or deleted") {
        elog(
            xrf_steam::LogLevel::Debug,
            &format!("{name}: Start skipped; the bot was replaced or deleted."),
        );
    } else {
        elog(
            xrf_steam::LogLevel::Error,
            &format!("{name}: Start failed: {error}"),
        );
    }
}

fn elog(level: xrf_steam::LogLevel, message: &str) {
    // writeln! not println!: a closed stdout (broken pipe under
    // a supervisor) must not panic the logging path. Journal and
    // panel ring carry the identical "HH:MM:SS LEVEL message"
    // line (UTC; the panel converts for display).
    use std::io::Write as _;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let tod = secs % 86_400;
    let line = format!(
        "{:02}:{:02}:{:02} {} {message}",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60,
        level.label()
    );
    // Cap line length BEFORE stdout too: log messages can embed
    // unbounded input (command replies, Steam errors); the
    // journal, the ring and every WS frame must stay bounded.
    let line = if line.len() > 8192 {
        let mut end = 8192;
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…[truncated]", &line[..end])
    } else {
        line
    };
    let _ = writeln!(std::io::stdout().lock(), "{line}");
    // Assign the sequence INSIDE the buffer lock: assigning
    // before it let concurrent elog calls insert out of order,
    // so `log_entries_since(seq)` could skip a line whose seq
    // was taken earlier but inserted after a later seq was
    // already served, and the page total (back seq) could go
    // backwards.
    let mut buffer = LOG_BUFFER.lock_recover();
    let seq = LOG_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    buffer.push_back((seq, secs, line));
    while buffer.len() > 500 {
        buffer.pop_front();
    }
}

/// Process-level action requested over IPC (the reference's Exit/Restart):
/// 0 = none, 1 = exit, 2 = restart (re-exec self, then exit),
/// 3 = IPC server failure (clean shutdown, exit nonzero).
static PROCESS_ACTION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn request_process_action(action: u8) {
    PROCESS_ACTION.store(action, std::sync::atomic::Ordering::SeqCst);
}

/// Per-bot-name registry locks: config upsert, rename, delete and
/// creation rollback for the SAME bot serialize against each other
/// (file writes, handle swap, quiesce), while other bots and the
/// global handles list stay unblocked. Weak values prune names
/// that are no longer in use.
static BOT_NAME_LOCKS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<String, std::sync::Weak<Mutex<()>>>>,
> = std::sync::LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Config-dir JSON stems that are app files, never bots: the
/// global config, the app-name cache, and the legacy panel
/// settings file (storage.json — BotConfig is all-defaults serde,
/// so it otherwise loads as a phantom disabled "storage" bot).
fn is_reserved_config_stem(stem: &str) -> bool {
    stem.eq_ignore_ascii_case("XRF")
        || stem.eq_ignore_ascii_case("AppID")
        || stem.eq_ignore_ascii_case("storage")
}

/// Bot names become a panel route segment (/bot/:bot), a
/// comma-joined API path segment, a command target and a config
/// file name (<name>.json). Reserve anything that breaks one of
/// those: "new" is the panel create route (a bot named new could
/// never be opened), XRF is the all-bots target, @... are command
/// groups, and path/separator characters would escape the config
/// folder or split the target list. `#`, `%` and `;` break the
/// route segment itself (fragment, percent-escape, path-parameter
/// separator), so they are rejected server-side too — the panel
/// validation alone never stopped an API caller. Existing bots
/// whose names predate a rule are grandfathered: they keep loading
/// and saving (see upsert_bot), and a case-only rename of such a
/// bot stays allowed (`allow_route_chars`).
fn valid_bot_name(name: &str) -> bool {
    valid_bot_name_inner(name, false)
}

fn valid_bot_name_inner(name: &str, allow_route_chars: bool) -> bool {
    if name.is_empty() || name.len() > 64 || name.trim() != name {
        return false;
    }
    if is_reserved_config_stem(name) || name.eq_ignore_ascii_case("new") {
        return false;
    }
    // Windows-reserved device names (minor): <name>.json for a bot
    // named CON is still CON on Windows. Existing bots grandfathered
    // via upsert/rename paths.
    {
        let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem[3..].chars().all(|c| ('1'..='9').contains(&c)))
        {
            return false;
        }
    }
    // Any dot: `foo.tokens` would write foo.tokens.json, the token
    // file of bot `foo`; a leading dot hides the config file.
    // Grandfathered names keep working via the existing-handle
    // upsert path and case-only rename (allow_route_chars).
    if name.contains('.') && !allow_route_chars {
        return false;
    }

    if name.starts_with('@') || name.starts_with('!') {
        return false;
    }
    !name.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '/' | '\\' | ',' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
            || (!allow_route_chars && matches!(c, '#' | '%' | ';'))
    })
}

/// Rename one bot file, case-only renames included. On a
/// case-insensitive filesystem (Windows) `Friday.json` ->
/// `friday.json` is a rename onto itself and can fail or no-op, so
/// case-only moves go through a temp name in the same directory
/// (named like an atomic-write temp, so the startup permission
/// sweep covers it if a crash strands it).
fn rename_bot_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if from == to {
        return Ok(());
    }
    let case_only = from
        .to_string_lossy()
        .eq_ignore_ascii_case(&to.to_string_lossy());
    if !case_only {
        return std::fs::rename(from, to);
    }
    let file_name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "bot".to_owned());
    let tmp = to.with_file_name(format!(".{file_name}.tmp.rename-{}", std::process::id()));
    if tmp.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("temporary rename target {} already exists", tmp.display()),
        ));
    }
    std::fs::rename(from, &tmp)?;
    if let Err(e) = std::fs::rename(&tmp, to) {
        let _ = std::fs::rename(&tmp, from);
        return Err(e);
    }
    Ok(())
}

fn bot_name_lock(name: &str) -> Arc<Mutex<()>> {
    let key = name.to_ascii_lowercase();
    let mut locks = BOT_NAME_LOCKS.lock_recover();
    locks.retain(|_, weak| weak.strong_count() > 0);
    if let Some(lock) = locks.get(&key).and_then(|weak| weak.upgrade()) {
        return lock;
    }
    let lock = Arc::new(Mutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

/// Serializes the duplicate-SteamLogin check with the config file
/// write that claims the login (audit-4): two concurrent saves
/// under different bot names must not both pass the check before
/// either file lands. Held only across check+write, never across
/// a logon or creation gate.
static STEAM_LOGIN_CLAIM_LOCK: Mutex<()> = Mutex::new(());

/// The other ENABLED bot already using `login` (case-insensitive),
/// by stored config, when one exists. Two enabled bots on one
/// Steam account fight over the single playing session and log
/// each other off (LoggedInElsewhere), so enabling a duplicate
/// SteamLogin is refused at save time instead of discovered at
/// runtime. A disabled duplicate stays allowed: the panel copy
/// flow parks a copy under a new name before its login is edited,
/// and only enabling it (login still duplicated) is harmful.
fn duplicate_steam_login_owner(config_dir: &Path, self_name: &str, login: &str) -> Option<String> {
    let login = login.trim();
    if login.is_empty() {
        return None;
    }
    let entries = std::fs::read_dir(config_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.eq_ignore_ascii_case(self_name)
            || is_reserved_config_stem(stem)
            || stem.ends_with(".tokens")
        {
            continue;
        }
        if let Some(cfg) = stored_bot_config(config_dir, stem) {
            if cfg.enabled
                && cfg
                    .steam_login
                    .as_deref()
                    .map(|l| l.trim().eq_ignore_ascii_case(login))
                    .unwrap_or(false)
            {
                return Some(stem.to_owned());
            }
        }
    }
    None
}

/// Placeholder returned in place of secret config values in API
/// responses. The panel config editor round-trips the whole model,
/// so on save this exact value means "keep the existing secret";
/// a genuinely new value replaces it and an empty value clears it
/// (the prior semantics). A literal password equal to the
/// placeholder therefore cannot be set through the panel.
const MASKED_SECRET: &str = "__XRF_MASKED_SECRET__";
const BOT_SECRET_FIELDS: &[&str] = &[
    "SteamPassword",
    "SteamParentalCode",
    "SteamTradeToken",
    "WebProxyPassword",
];
const GLOBAL_SECRET_FIELDS: &[&str] = &["IPCPassword", "WebProxyPassword"];

/// Replace non-empty secret string fields with the mask, in place.
fn mask_secret_fields(value: &mut serde_json::Value, fields: &[&str]) {
    if let Some(obj) = value.as_object_mut() {
        // Any casing: a hand-written `steampassword` extra field
        // holds the same secret and must not echo back unmasked.
        for (key, slot) in obj.iter_mut() {
            if fields.iter().any(|f| key.eq_ignore_ascii_case(f)) {
                if slot.as_str().map(|s| !s.is_empty()).unwrap_or(false) {
                    *slot = serde_json::Value::String(MASKED_SECRET.to_owned());
                }
            } else if key.eq_ignore_ascii_case("WebProxy") {
                // Audit-6: WebProxy itself can embed credentials
                // (http://user:pass@host:port) — mask the userinfo
                // too, keeping scheme/host/port visible.
                if let Some(url) = slot.as_str() {
                    let masked = mask_proxy_userinfo(url);
                    if masked != url {
                        *slot = serde_json::Value::String(masked);
                    }
                }
            }
        }
    }
}

/// Reject case-variant secret keys in a posted config: serde
/// would park `steampassword` in the extra-fields map, persist
/// it verbatim and echo it unmasked, bypassing every mask/
/// preserve rule the exact field gets. Names the field only,
/// never the value.
fn reject_secret_casing_variants(
    config: &serde_json::Value,
    fields: &[&str],
) -> Result<(), String> {
    if let Some(obj) = config.as_object() {
        for key in obj.keys() {
            let sensitive = fields.iter().any(|f| key.eq_ignore_ascii_case(f))
                || key.eq_ignore_ascii_case("WebProxy");
            let exact = fields.contains(&key.as_str()) || key == "WebProxy";
            if sensitive && !exact {
                return Err(format!(
                    "Field {key} has the wrong casing; use the exact field name."
                ));
            }
        }
    }
    Ok(())
}

/// Byte range of the userinfo (`user[:pass]@`) in a proxy URL,
/// when present. The authority ends at the first `/`, `?` or
/// `#`; userinfo is everything before its last `@`.
fn proxy_userinfo_range(url: &str) -> Option<(usize, usize)> {
    let authority_start = url.find("://").map(|i| i + 3).unwrap_or(0);
    let authority_end = url[authority_start..]
        .find(['/', '?', '#'])
        .map(|i| authority_start + i)
        .unwrap_or(url.len());
    let authority = &url[authority_start..authority_end];
    let at = authority.rfind('@')?;
    if at == 0 {
        return None;
    }
    Some((authority_start, authority_start + at))
}

fn mask_proxy_userinfo(url: &str) -> String {
    match proxy_userinfo_range(url) {
        Some((start, end)) => format!("{}{}{}", &url[..start], MASKED_SECRET, &url[end..]),
        None => url.to_owned(),
    }
}

/// True when a posted WebProxy carries the masked-userinfo
/// placeholder (a config-editor round-trip).
fn proxy_userinfo_masked(url: &str) -> bool {
    proxy_userinfo_range(url)
        .map(|(start, end)| &url[start..end] == MASKED_SECRET)
        .unwrap_or(false)
}

/// Substitute the stored userinfo back into a posted WebProxy
/// whose userinfo is the mask. `None` when the stored value has
/// no userinfo to restore (the placeholder must never be saved
/// as a real credential).
fn restore_proxy_userinfo(posted: &str, stored: Option<&str>) -> Option<String> {
    let (start, end) = proxy_userinfo_range(posted)?;
    let stored = stored?;
    let (s_start, s_end) = proxy_userinfo_range(stored)?;
    Some(format!(
        "{}{}{}",
        &posted[..start],
        &stored[s_start..s_end],
        &posted[end..]
    ))
}

fn is_masked(value: Option<&serde_json::Value>) -> bool {
    value.and_then(|v| v.as_str()) == Some(MASKED_SECRET)
}

/// The value to write back for a preserved (unchanged) stored
/// SteamPassword: re-encrypted under the current default key when
/// the stored AES ciphertext still uses the legacy default key
/// (see `xrf_config::crypto::migrate_encrypted`). Idempotent — an
/// already-migrated value comes back byte-for-byte — and when no
/// migration applies (non-AES format, custom cryptkey, value
/// decrypts under neither key, re-encryption unavailable) the
/// stored value is written exactly as it was, so a failed
/// migration never loses or alters the password.
fn migrated_preserved_password(format: u8, stored: String) -> String {
    xrf_config::crypto::migrate_encrypted(format, &stored).unwrap_or(stored)
}

/// The bot config stored in `<name>.json`, with SteamPassword
/// decrypted to plain form (the form the panel contract posts).
/// Read from the file, not the live handle, so a save never blocks
/// behind a Guard-parked bot mutex.
fn stored_bot_config(config_dir: &Path, name: &str) -> Option<xrf_config::BotConfig> {
    let mut cfg = xrf_config::BotConfig::load(&config_dir.join(format!("{name}.json"))).ok()??;
    if cfg.password_format != xrf_config::e_crypto_method::PLAIN_TEXT {
        if let Some(stored) = cfg.steam_password.take() {
            cfg.steam_password = xrf_config::crypto::decrypt(cfg.password_format, &stored);
        }
    }
    Some(cfg)
}

/// Find a stored bot config with the same SteamLogin: the panel
/// copy path posts the source bot masked config under a new name,
/// and the secrets must follow the account, not leak or vanish.
fn stored_bot_config_by_login(config_dir: &Path, login: &str) -> Option<xrf_config::BotConfig> {
    let entries = std::fs::read_dir(config_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if is_reserved_config_stem(stem) || stem.ends_with(".tokens") {
            continue;
        }
        if let Some(cfg) = stored_bot_config(config_dir, stem) {
            if cfg
                .steam_login
                .as_deref()
                .map(|l| l.eq_ignore_ascii_case(login))
                .unwrap_or(false)
            {
                return Some(cfg);
            }
        }
    }
    None
}

/// Whether the stored bot file carries a non-empty SteamPassword
/// that cannot be decrypted under its stored PasswordFormat
/// (missing env var/file, wrong cryptkey, DPAPI off Windows).
/// A masked/absent save must error then, never silently clear
/// the secret it could not read.
fn stored_bot_password_undecryptable(config_dir: &Path, name: &str) -> bool {
    let Some(raw) = xrf_config::BotConfig::load(&config_dir.join(format!("{name}.json")))
        .ok()
        .flatten()
    else {
        return false;
    };
    match raw.steam_password.as_deref().filter(|p| !p.is_empty()) {
        Some(stored) => {
            raw.password_format != xrf_config::e_crypto_method::PLAIN_TEXT
                && xrf_config::crypto::decrypt(raw.password_format, stored)
                    .map(|plain| plain.is_empty())
                    .unwrap_or(true)
        }
        None => false,
    }
}

/// Validate an EnvironmentVariable/File PasswordFormat value:
/// the stored value is a REFERENCE (variable name / file path),
/// not the password itself, and it must resolve to a non-empty
/// secret right now. Without this, changing PasswordFormat to
/// Env/File with a masked (real) password stored the password
/// itself as the reference — the bot could never log on, and
/// the plain password sat in the config as a "variable name".
fn validate_password_reference(format: u8, value: &str) -> Result<(), String> {
    use xrf_config::e_crypto_method as m;
    match format {
        m::ENVIRONMENT_VARIABLE => {
            let valid_name = !value.is_empty()
                && value
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_alphabetic() || c == '_')
                    .unwrap_or(false)
                && value.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !valid_name {
                return Err(
                    "PasswordFormat is EnvironmentVariable: SteamPassword must be the name of an environment variable holding the password, not the password itself."
                        .into(),
                );
            }
        }
        m::FILE => {
            if value.trim().is_empty() || value.contains('\0') {
                return Err(
                    "PasswordFormat is File: SteamPassword must be the path of a file holding the password, not the password itself."
                        .into(),
                );
            }
        }
        _ => return Ok(()),
    }
    match xrf_config::crypto::decrypt(format, value) {
        Some(secret) if !secret.is_empty() => Ok(()),
        _ if format == m::ENVIRONMENT_VARIABLE => Err(format!(
            "Environment variable {value} is not set (or is empty) on this host; the bot could not log on. Config unchanged."
        )),
        _ => Err(
            "The password file does not exist, cannot be read, or is empty; the bot could not log on. Config unchanged."
                .into(),
        ),
    }
}

/// Real-secret validation for a bot config save's
/// PasswordFormat, before anything is written:
/// - Env/File formats need an explicitly posted reference that
///   resolves (a masked/preserved real password is not one),
///   unless format+password are unchanged and the stored
///   reference is preserved byte-for-byte.
/// - Plain/AES/DPAPI need an encrypt/decrypt round-trip, so an
///   unsupported format on this host fails at save, not logon.
/// - Changing the format while the secret is absent/masked
///   with nothing real behind it is refused; an explicit empty
///   string is the only clear.
#[allow(clippy::too_many_arguments)]
fn validate_bot_password_format(
    config_dir: &Path,
    name: &str,
    cfg: &xrf_config::BotConfig,
    password_was_masked_or_preserved: bool,
    password_explicit_clear: bool,
) -> Result<(), String> {
    use xrf_config::e_crypto_method as m;
    let stored = stored_bot_config(config_dir, name);
    let stored_format = stored.as_ref().map(|c| c.password_format);
    let format_changed = stored_format.is_some_and(|f| f != cfg.password_format);
    let password = cfg.steam_password.as_deref().filter(|p| !p.is_empty());
    match password {
        Some(plain) => {
            if matches!(cfg.password_format, m::ENVIRONMENT_VARIABLE | m::FILE) {
                let preserved_reference = password_was_masked_or_preserved
                    && stored_format == Some(cfg.password_format)
                    && stored.as_ref().and_then(|c| c.steam_password.as_deref()) == Some(plain);
                if password_was_masked_or_preserved && !preserved_reference {
                    return Err(
                        "Enter the environment variable name or password file path explicitly to use this PasswordFormat; a masked password cannot be converted into a reference. Config unchanged."
                            .into(),
                    );
                }
                if !preserved_reference {
                    validate_password_reference(cfg.password_format, plain)?;
                }
                Ok(())
            } else {
                // Round-trip proof the format works on this host
                // with the real secret (DPAPI off Windows fails
                // here, at save time, with nothing written).
                match xrf_config::crypto::encrypt(cfg.password_format, plain) {
                    Some(stored_form)
                        if xrf_config::crypto::decrypt(cfg.password_format, &stored_form)
                            .as_deref()
                            == Some(plain) =>
                    {
                        Ok(())
                    }
                    _ => Err(
                        "Couldn't encrypt the password with the configured PasswordFormat on this host; config unchanged."
                            .into(),
                    ),
                }
            }
        }
        None => {
            if password_explicit_clear {
                return Ok(());
            }
            if stored_bot_password_undecryptable(config_dir, name) {
                return Err(
                    "The stored SteamPassword cannot be decrypted under its PasswordFormat; enter the actual password to save. Config unchanged."
                        .into(),
                );
            }
            if format_changed
                && stored
                    .as_ref()
                    .and_then(|c| c.steam_password.as_deref())
                    .map(|p| !p.is_empty())
                    .unwrap_or(false)
            {
                return Err(
                    "Enter the actual Steam password to change PasswordFormat; a masked or absent password cannot be re-encrypted. Config unchanged."
                        .into(),
                );
            }
            Ok(())
        }
    }
}

/// Background-redeemer queue bounds (audit-6): the panel save
/// accepted an unbounded queue of unbounded strings into the
/// bot database. Product keys and game names are short; the
/// caps are generous for any real queue.
const MAX_BGR_QUEUE: usize = 10_000;
const MAX_BGR_KEY_BYTES: usize = 128;
const MAX_BGR_NAME_BYTES: usize = 512;

fn validate_bgr_queue(games: &[(String, String)]) -> Result<(), String> {
    if games.len() > MAX_BGR_QUEUE {
        return Err(format!(
            "Too many queued keys: {} given, at most {MAX_BGR_QUEUE} in the background redeemer queue.",
            games.len()
        ));
    }
    for (key, name) in games {
        if key.is_empty() || key.len() > MAX_BGR_KEY_BYTES {
            return Err("Invalid queued key: empty or too long.".into());
        }
        if name.len() > MAX_BGR_NAME_BYTES {
            return Err("Invalid queued game name: too long.".into());
        }
    }
    Ok(())
}

/// Release version, for the IPC version field (crate version).
struct IpcBots {
    handles: Arc<Mutex<Vec<Arc<BotHandle>>>>,
    config_dir: PathBuf,
    live: bool,
    guard_code: Option<String>,
    global_config: Mutex<serde_json::Value>,
    /// Serializes global-config saves across file, cache and the
    /// live-password hot-swap source: concurrent saves used to
    /// interleave so the file, the cache and the live password
    /// could each end up from a different save.
    global_config_lock: Mutex<()>,
    process_start_time: String,
    /// Global farming settings, live-updated on global config
    /// save (audit-8) for future handles; existing handles are
    /// reconfigured in the same save.
    farming_settings: Mutex<GlobalFarmingSettings>,
}

#[derive(Clone)]
struct GlobalFarmingSettings {
    global_blacklist: std::collections::BTreeSet<u32>,
    max_farming_time: u8,
    farming_delay: u8,
    min_farming_delay_after_block: u8,
    steam_protocols: i32,
    connection_timeout: u8,
}

impl IpcBots {
    fn snapshot(&self) -> Vec<Arc<BotHandle>> {
        self.handles.lock_recover().clone()
    }
    fn find(&self, name: &str) -> Option<Arc<BotHandle>> {
        self.snapshot()
            .into_iter()
            .find(|h| h.name.eq_ignore_ascii_case(name))
    }
    /// The canonical spelling of an existing bot name: the live
    /// handle's name, else the stored `<name>.json` stem. A
    /// case-variant upsert (`friday` for `Friday`) must write the
    /// same file and replace the same handle, not fork a second
    /// config under the posted casing.
    fn canonical_bot_name(&self, name: &str) -> String {
        if let Some(handle) = self.find(name) {
            return handle.name.clone();
        }
        if let Ok(entries) = std::fs::read_dir(&self.config_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if stem.eq_ignore_ascii_case(name)
                        && !is_reserved_config_stem(stem)
                        && !stem.ends_with(".tokens")
                    {
                        return stem.to_owned();
                    }
                }
            }
        }
        name.to_owned()
    }
    fn make_handle(&self, name: &str, cfg: xrf_config::BotConfig) -> Arc<BotHandle> {
        // Contract: cfg.steam_password is PLAIN here. The panel posts
        // plain (save encrypts the on-disk copy per PasswordFormat);
        // stored-form configs (boot, rename) are decrypted by their
        // loader before reaching this point. Decrypting again here
        // turned a posted plain password into None whenever
        // PasswordFormat was not PlainText.
        let ma = load_ma_data(&self.config_dir, name).filter(|ma| {
            match ma_binding_error(ma, cfg.steam_login.as_deref(), None) {
                Some(error) => {
                    elog(
                        xrf_steam::LogLevel::Warn,
                        &format!("{name}: Stored maFile ignored: {error}"),
                    );
                    false
                }
                None => true,
            }
        });
        let _tokens_path = self.config_dir.join(format!("{name}.tokens.json"));
        let handle = if self.live {
            #[cfg(feature = "steamkit")]
            {
                BotHandle::live(
                    name.to_owned(),
                    cfg,
                    ma,
                    _tokens_path,
                    self.config_dir.clone(),
                )
            }
            #[cfg(not(feature = "steamkit"))]
            {
                BotHandle::fake_in(name.to_owned(), cfg, ma, self.config_dir.clone())
            }
        } else {
            BotHandle::fake_in(name.to_owned(), cfg, ma, self.config_dir.clone())
        };
        register_peer(&handle);
        {
            let settings = self.farming_settings.lock_recover().clone();
            handle.configure_farming(
                &settings.global_blacklist,
                settings.max_farming_time,
                settings.farming_delay,
                settings.min_farming_delay_after_block,
            );
            handle.set_connection_options(settings.steam_protocols, settings.connection_timeout);
        }
        handle.set_guard_code(self.guard_code.clone());
        handle.arm_mafile_code();
        handle
    }
}

/// Minimal RFC 3339 (UTC) formatting without a date library.
fn rfc3339_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil-from-days algorithm (Howard Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Whether a stored refresh token may be presented for `login`:
/// a token bound to an account only ever logs that account on; an
/// unbound token (stored before the binding existed) is presented
/// once and bound on success.
#[cfg(any(feature = "steamkit", test))]
/// Whether a stored token may be presented given its bound
/// SteamID: with a known binding the token's JWT subject must
/// match it exactly (unparseable = discard); without one, the
/// account-name binding decides and this logon binds it.
#[cfg(any(feature = "steamkit", test))]
fn refresh_token_steam_id_ok(bound_steam_id: Option<u64>, token: &str) -> bool {
    match bound_steam_id {
        None => true,
        Some(bound) => xrf_steam::web::jwt_subject(token) == Some(bound),
    }
}

fn refresh_token_bound_to(bound_account: Option<&str>, login: Option<&str>) -> bool {
    match bound_account {
        None => true,
        Some(bound) => login
            .map(|login| login.eq_ignore_ascii_case(bound))
            .unwrap_or(false),
    }
}

/// What a creation rollback did (audit-6): callers must not
/// report "not added" for a bot that was kept.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RollbackOutcome {
    /// Files removed (or a newer bot owns the name): not added.
    RolledBack,
    /// A manual Start/Stop/save took over, or the bot is logged
    /// on: kept untouched, files included.
    Kept,
    /// Already retired by delete/replace/rename: that operation
    /// owns the files; rollback touched nothing.
    Superseded,
}

/// Whether any bot file already exists for `name` (audit-8):
/// a corrupt/unloaded config has no registered handle, so
/// handle-absence alone used to classify the save as a brand-new
/// creation — and the creation gate's rollback then deleted the
/// pre-existing tokens/db/maFile. Truly new means no handle AND
/// no files.
fn bot_files_preexist(config_dir: &std::path::Path, name: &str) -> bool {
    let suffixes = ["json", "tokens.json", "db", "maFile"];
    if suffixes
        .iter()
        .any(|suffix| config_dir.join(format!("{name}.{suffix}")).exists())
    {
        return true;
    }
    // Case-variant file names (a config created as `bot.json`
    // saved again as `Bot`) count too.
    if let Ok(entries) = std::fs::read_dir(config_dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let file_name = file_name.to_string_lossy();
            if suffixes
                .iter()
                .any(|suffix| file_name.eq_ignore_ascii_case(&format!("{name}.{suffix}")))
            {
                return true;
            }
        }
    }
    false
}

/// Undo a gated bot creation that never connected: stop the bot,
/// unregister it and delete its config/token/database files, so the
/// bot list and the config directory look like it was never added.
/// Identity/generation guard (audit-6): never delete a bot a
/// manual Start restarted or that is already logged on — the
/// creation claim decides the race atomically.
fn rollback_new_bot(
    handles: &std::sync::Mutex<Vec<std::sync::Arc<BotHandle>>>,
    config_dir: &std::path::Path,
    name: &str,
    handle: &BotHandle,
) -> RollbackOutcome {
    // Serialize against a recreate/upsert/delete of the same name
    // so file removal cannot race the new bot files.
    let name_lock = bot_name_lock(name);
    let _name_guard = name_lock.lock_recover();
    if handle.is_retired() {
        return RollbackOutcome::Superseded;
    }
    if !handle.claim_rollback() {
        elog(xrf_steam::LogLevel::Info, &format!(
            "{name}: Creation rollback skipped because the bot was started, stopped or edited manually meanwhile; it is kept."
        ));
        return RollbackOutcome::Kept;
    }
    if handle.is_running() {
        // The gate start (or a manual one) connected after all:
        // a logged-on bot's files are never rollback fodder.
        handle.keep_after_rollback_claim();
        elog(
            xrf_steam::LogLevel::Info,
            &format!(
            "{name}: Creation rollback skipped because the bot connected meanwhile; it is kept."
        ),
        );
        return RollbackOutcome::Kept;
    }
    // Retire first: a start still in flight for this bot must not
    // persist session files or arm its loop once it finishes (the
    // start path checks the flag, under the db lock taken below).
    handle.retire();
    // The stop runs on a detached thread: unwinding a Guard-waiting
    // logon can take minutes, and neither the rollback nor the error
    // response it feeds may wait for that.
    {
        if let Some(stop_handle) = handle.weak_self.upgrade() {
            std::thread::spawn(move || {
                let _ = stop_handle.stop_inner();
                stop_handle.kill_loop();
            });
        }
    }
    {
        let mut hs = handles.lock_recover();
        // Remove only THIS handle: after a panel Cancel the user may
        // already have re-created a bot under the same name, and that
        // new bot's registration and files are not ours to roll back.
        if let Some(pos) = hs.iter().position(|h| std::ptr::eq(h.as_ref(), handle)) {
            hs.remove(pos);
        }
        if hs.iter().any(|h| h.name.eq_ignore_ascii_case(name)) {
            elog(xrf_steam::LogLevel::Warn, &format!(
                "{name}: Creation rolled back, but a new bot already owns the name; its files were left untouched."
            ));
            return RollbackOutcome::RolledBack;
        }
    }
    let _db_guard = handle.db_guard();
    let mut removal_failed = false;
    for suffix in ["json", "tokens.json", "db", "maFile"] {
        let path = config_dir.join(format!("{name}.{suffix}"));
        if path.exists() {
            if let Err(e) = std::fs::remove_file(&path) {
                removal_failed = true;
                elog(
                    xrf_steam::LogLevel::Error,
                    &format!(
                        "{name}: Creation rollback could not remove {}: {e}",
                        path.display()
                    ),
                );
            }
        }
    }
    if removal_failed {
        // Files remain, so the bot can reappear on restart: the
        // caller must not claim it was not added.
        elog(
            xrf_steam::LogLevel::Error,
            &format!(
                "{name}: Creation rollback incomplete; leftover files remain and the bot may reappear on restart."
            ),
        );
        return RollbackOutcome::Kept;
    }
    elog(
        xrf_steam::LogLevel::Warn,
        &format!(
            "{name}: Creation rolled back because it could not connect; the bot was not added."
        ),
    );
    RollbackOutcome::RolledBack
}

/// The BotConfig fields a Steam logon itself is built from: the
/// credentials, the parental code, the logon presentation and the
/// connection route. Changing any of these can only take effect
/// through a fresh logon, so a config save that touches one keeps
/// The reference's full bot restart; every other field applies live instead
/// (Bot::apply_config).
/// The credential fields themselves: only a change to one of these
/// (or a manual Start) may clear the InvalidPassword latch.
fn credential_config_changed(old: &xrf_config::BotConfig, new: &xrf_config::BotConfig) -> bool {
    old.steam_login != new.steam_login
        || old.steam_password != new.steam_password
        || old.password_format != new.password_format
}

fn session_config_changed(old: &xrf_config::BotConfig, new: &xrf_config::BotConfig) -> bool {
    old.steam_login != new.steam_login
        || old.steam_password != new.steam_password
        || old.password_format != new.password_format
        || old.steam_parental_code != new.steam_parental_code
        || old.gaming_device_type != new.gaming_device_type
        || old.machine_name != new.machine_name
        || old.use_login_keys != new.use_login_keys
        || old.web_proxy_text != new.web_proxy_text
        || old.web_proxy_username != new.web_proxy_username
        || old.web_proxy_password != new.web_proxy_password
}

impl IpcBots {
    /// Upsert preprocessing + write/apply/replacement, run under
    /// the per-name lock (see upsert_bot): masked/absent secret
    /// restoration and every stored-config read must observe the
    /// same generation the write replaces, or a concurrent save/
    /// delete/rename makes the preprocessing stale and a newer
    /// secret gets overwritten (or a deleted bot resurrected).
    fn upsert_bot_locked(
        &self,
        name: &str,
        config: serde_json::Value,
    ) -> Result<UpsertOutcome, String> {
        // XinuRustyFarm has no remote-communication feature (removed at the
        // user's request): a config that does not mention
        // RemoteCommunication must not fall back to the reference's default (All),
        // absence here means None (0).
        let mut config = config;
        if config.get("RemoteCommunication").is_none() {
            if let Some(obj) = config.as_object_mut() {
                obj.insert("RemoteCommunication".into(), serde_json::json!(0));
            }
        }
        // M1 (Program 2): SteamMasterClanID is hidden from the menu and
        // never implemented — XinuRustyFarm bots must never join a Steam
        // group. Force 0 when a posted config omits it so the reference's
        // default can never sneak a clan in.
        if config.get("SteamMasterClanID").is_none() {
            if let Some(obj) = config.as_object_mut() {
                obj.insert("SteamMasterClanID".into(), serde_json::json!(0));
            }
        }
        // Secret provenance for PasswordFormat validation:
        // masked/absent/null secrets are preserved values, an
        // explicit empty string is a clear, anything else is a
        // real posted secret (or Env/File reference).
        let password_was_masked = is_masked(config.get("SteamPassword"));
        let password_explicit_clear = config
            .get("SteamPassword")
            .and_then(|v| v.as_str())
            .map(|v| v.is_empty())
            .unwrap_or(false);
        let mut password_was_preserved = false;
        // Masked secrets (see MASKED_SECRET): a posted mask keeps
        // the existing secret. Source is this bot stored file, or
        // for a panel copy under a new name, the stored bot with
        // the same SteamLogin. A mask with no source is an error:
        // the placeholder itself must never be saved as a secret.
        if BOT_SECRET_FIELDS.iter().any(|f| is_masked(config.get(f)))
            || config
                .get("WebProxy")
                .and_then(|v| v.as_str())
                .map(proxy_userinfo_masked)
                .unwrap_or(false)
        {
            let login = config
                .get("SteamLogin")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let source = stored_bot_config(&self.config_dir, name).or_else(|| {
                if login.is_empty() {
                    None
                } else {
                    stored_bot_config_by_login(&self.config_dir, &login)
                }
            });
            let Some(source) = source else {
                return Err(
                    "Masked secret fields were posted but no existing bot config holds the real values; enter the actual secrets."
                        .into(),
                );
            };
            let secrets: [(&str, &Option<String>); 4] = [
                ("SteamPassword", &source.steam_password),
                ("SteamParentalCode", &source.steam_parental_code),
                ("SteamTradeToken", &source.steam_trade_token),
                ("WebProxyPassword", &source.web_proxy_password),
            ];
            // Masked WebProxy userinfo restores from the source
            // bot's stored proxy URL (audit-6).
            if let Some(posted) = config
                .get("WebProxy")
                .and_then(|v| v.as_str())
                .filter(|url| proxy_userinfo_masked(url))
                .map(str::to_owned)
            {
                match restore_proxy_userinfo(&posted, source.web_proxy_text.as_deref()) {
                    Some(restored) => {
                        if let Some(obj) = config.as_object_mut() {
                            obj.insert("WebProxy".into(), serde_json::Value::String(restored));
                        }
                    }
                    None => {
                        return Err(
                            "Masked WebProxy credentials were posted but no existing bot config holds the real values; enter the actual proxy URL."
                                .into(),
                        );
                    }
                }
            }
            if let Some(obj) = config.as_object_mut() {
                for (field, value) in secrets {
                    if is_masked(obj.get(field)) {
                        match value {
                            Some(value) => {
                                obj.insert(
                                    field.to_owned(),
                                    serde_json::Value::String(value.clone()),
                                );
                            }
                            None => {
                                obj.insert(field.to_owned(), serde_json::Value::Null);
                            }
                        }
                    }
                }
            }
        }
        // Clear semantics: an absent or null secret field
        // PRESERVES this bot's stored secret (like the mask);
        // only an explicit empty string clears it. The old
        // absent-clears shape meant a partial/mass config save
        // that simply did not mention secrets erased every
        // bot's password/token. Empty strings normalize to
        // null so a cleared password is never "encrypted".
        {
            let stored = stored_bot_config(&self.config_dir, name);
            if let Some(obj) = config.as_object_mut() {
                let stored_secrets: [(&str, Option<String>); 4] = [
                    (
                        "SteamPassword",
                        stored.as_ref().and_then(|c| c.steam_password.clone()),
                    ),
                    (
                        "SteamParentalCode",
                        stored.as_ref().and_then(|c| c.steam_parental_code.clone()),
                    ),
                    (
                        "SteamTradeToken",
                        stored.as_ref().and_then(|c| c.steam_trade_token.clone()),
                    ),
                    (
                        "WebProxyPassword",
                        stored.as_ref().and_then(|c| c.web_proxy_password.clone()),
                    ),
                ];
                for (field, stored_value) in stored_secrets {
                    match obj.get(field) {
                        None => {
                            if let Some(value) = stored_value {
                                if field == "SteamPassword" {
                                    password_was_preserved = true;
                                }
                                obj.insert(field.to_owned(), serde_json::Value::String(value));
                            }
                        }
                        Some(value) if value.is_null() => {
                            if let Some(value) = stored_value {
                                if field == "SteamPassword" {
                                    password_was_preserved = true;
                                }
                                obj.insert(field.to_owned(), serde_json::Value::String(value));
                            }
                        }
                        Some(value) if value.as_str().map(|v| v.is_empty()).unwrap_or(false) => {
                            obj.insert(field.to_owned(), serde_json::Value::Null);
                        }
                        _ => {}
                    }
                }
            }
        }
        let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())?;
        let cfg = xrf_config::BotConfig::from_json(&text)
            .map_err(|e| format!("Invalid bot config: {e}"))?;
        // PasswordFormat changes need a real secret behind
        // them (see validate_bot_password_format): reject
        // before anything is written.
        validate_bot_password_format(
            &self.config_dir,
            name,
            &cfg,
            password_was_masked || password_was_preserved,
            password_explicit_clear,
        )?;
        // Env/File: the posted value is a reference. The file
        // keeps the reference; the live handle gets the
        // resolved plain secret (the make_handle contract) —
        // it used to get the variable name/path as its
        // "password" and could never log on after a save.
        let mut cfg = cfg;
        let explicit_password_reference = if matches!(
            cfg.password_format,
            xrf_config::e_crypto_method::ENVIRONMENT_VARIABLE | xrf_config::e_crypto_method::FILE
        ) && !password_was_masked
            && !password_was_preserved
        {
            cfg.steam_password.clone()
        } else {
            None
        };
        if let Some(reference) = &explicit_password_reference {
            cfg.steam_password = xrf_config::crypto::decrypt(cfg.password_format, reference);
        }
        // An invalid WebProxy is a visible save error, never a
        // silent direct connection at runtime (the reference falls back to
        // no proxy, leaking the real IP the proxy was meant to
        // hide). Reject before anything is written.
        if let Some(text) = cfg
            .web_proxy_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            let proxy = xrf_steam::web::ProxyConfig {
                url: text.to_owned(),
                username: cfg.web_proxy_username.clone().filter(|v| !v.is_empty()),
                password: cfg.web_proxy_password.clone().filter(|v| !v.is_empty()),
            };
            xrf_steam::web::validate_proxy(&proxy)?;
        }
        let enabled = cfg.enabled;
        // The reference stores SteamPassword per PasswordFormat; encrypt the
        // on-disk copy when the format asks for it.
        let save_text = if cfg.password_format != xrf_config::e_crypto_method::PLAIN_TEXT {
            let mut save_cfg = cfg.clone();
            if let Some(reference) = &explicit_password_reference {
                save_cfg.steam_password = Some(reference.clone());
            } else if let Some(plain) = save_cfg.steam_password.take() {
                // #12: unchanged password + format preserves the
                // stored encrypted value (migrated to the current
                // default key when it still uses the legacy one, see
                // migrated_preserved_password); encryption failure
                // is an honest error before any write, never a null
                // password in the saved file.
                let stored = stored_bot_config(&self.config_dir, name);
                let preserved = match &stored {
                    Some(stored)
                        if stored.password_format == cfg.password_format
                            && stored.steam_password.as_deref() == Some(plain.as_str()) =>
                    {
                        let path = self.config_dir.join(format!("{name}.json"));
                        xrf_config::read_string_capped(&path, xrf_config::MAX_CONFIG_FILE_BYTES)
                            .ok()
                            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                            .and_then(|v| {
                                v.get("SteamPassword")
                                    .and_then(|p| p.as_str())
                                    .map(str::to_owned)
                            })
                    }
                    _ => None,
                };
                save_cfg.steam_password = Some(match preserved {
                    Some(stored) => {
                        migrated_preserved_password(save_cfg.password_format, stored)
                    }
                    None => xrf_config::crypto::encrypt(save_cfg.password_format, &plain)
                        .ok_or_else(|| {
                            "Couldn't encrypt the password with the configured PasswordFormat; config unchanged."
                                .to_string()
                        })?,
                });
            }
            serde_json::to_string_pretty(&save_cfg).map_err(|e| e.to_string())?
        } else {
            text.clone()
        };
        // Serialize same-name registry work (file write, in-place
        // apply, replacement quiesce + swap) under the per-name
        // lock, never under the global handles lock: stopping a
        // Guard-parked bot during a replacement used to block every
        // other bot operation behind the handles lock. The creation
        // gate and background start run after the lock is released,
        // so delete/rename/cancel during the gate still work.
        let outcome = {
            // Audit-8: decide newness BEFORE writing, from handle
            // AND files. Pre-existing files with no handle (a
            // corrupt config that never loaded) take the
            // existing-bot background path, never the creation
            // gate whose rollback deletes files.
            let existing = self.find(name);
            let is_new = existing.is_none() && !bot_files_preexist(&self.config_dir, name);
            // Duplicate SteamLogin guard (audit-4), checked under
            // the claim lock together with the write that claims
            // the login, so concurrent saves cannot both pass.
            // Nothing is written on refusal.
            {
                let _claim_guard = STEAM_LOGIN_CLAIM_LOCK.lock_recover();
                if let Some(login) = cfg.steam_login.as_deref().filter(|_| cfg.enabled) {
                    if let Some(owner) = duplicate_steam_login_owner(&self.config_dir, name, login)
                    {
                        return Err(format!(
                            "SteamLogin {login} is already used by bot {owner}; two bots cannot share one Steam account."
                        ));
                    }
                }
                xrf_config::atomic_write(&self.config_dir.join(format!("{name}.json")), &save_text)
                    .map_err(|e| format!("Couldn't save the config for {name}: {e}"))?;
            }
            // A brand-new bot (no handle, no pre-existing files)
            // is gated on its first logon, per the user's
            // request: the create call must not report success
            // for a bot that never connects.
            let mut in_place_outcome: Option<UpsertOutcome> = None;
            if let Some(existing) = &existing {
                // XinuRustyFarm deviation from the reference behavior (user request, 2026-12-08):
                // The reference restarts a bot on EVERY config save, so a light edit
                // (GamesPlayedWhileIdle above all) tore the session down and
                // the bot vanished from the panel for minutes while it logged
                // on again and rescanned its library. When nothing the logon
                // itself depends on changed, apply the new config to the live
                // bot in place instead: session, farming loop and pause state
                // all carry on untouched.
                let old_cfg = existing.config_snapshot();
                if !session_config_changed(&old_cfg, &cfg) {
                    let was_enabled = old_cfg.enabled;
                    existing.apply_config(cfg.clone());
                    if was_enabled && !enabled {
                        // Enabled switched off: an internal stop (not the
                        // persistent user stop); the bot stays registered.
                        let _ = existing.stop_inner();
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!("{name}: Config saved; bot disabled and stopped."),
                        );
                        in_place_outcome = Some(UpsertOutcome::Done);
                    } else if !was_enabled && enabled && !existing.is_stopped_by_user() {
                        existing.mark_queued();
                        let epoch = existing
                            .start_epoch
                            .load(std::sync::atomic::Ordering::SeqCst);
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!("{name}: Config saved; bot enabled and starting."),
                        );
                        in_place_outcome = Some(UpsertOutcome::Background(existing.clone(), epoch));
                    } else {
                        elog(xrf_steam::LogLevel::Info, &format!("{name}: Config saved."));
                        in_place_outcome = Some(UpsertOutcome::Done);
                    }
                }
            }
            if let Some(outcome) = in_place_outcome {
                outcome
            } else {
                // Replacement (or creation): quiesce the old handle
                // BEFORE the new one can log on, outside the global
                // handles lock. Retiring first makes a pending old
                // start abort; quiescing waits an in-flight one out.
                let mut carry_pause = false;
                let mut carry_auth_terminal = false;
                if let Some(old) = &existing {
                    carry_pause = *old.paused.lock_recover();
                    // The InvalidPassword latch carries over unless
                    // the credentials themselves changed: a proxy or
                    // presentation edit must not resume automatic
                    // retries against the same rejected password.
                    carry_auth_terminal = old.auth_terminal()
                        && !credential_config_changed(&old.config_snapshot(), &cfg);
                    old.retire_and_quiesce();
                    let _ = old.stop_inner();
                    old.kill_loop();
                }
                let handle = self.make_handle(name, cfg);
                if carry_auth_terminal {
                    handle
                        .auth_terminal
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                if enabled && !handle.is_stopped_by_user() {
                    // Visible as queued/starting from the moment it registers,
                    // covering the gap before its start thread runs (creation
                    // gate, config-save restart and background start alike).
                    handle.mark_queued();
                }
                {
                    let mut handles = self.handles.lock_recover();
                    // Identity-checked swap: replace the exact old
                    // handle we quiesced, not whatever a racing
                    // operation may have registered since.
                    let pos = existing.as_ref().and_then(|old| {
                        handles
                            .iter()
                            .position(|h| std::ptr::eq(h.as_ref(), old.as_ref()))
                    });
                    match pos {
                        Some(pos) => handles[pos] = handle.clone(),
                        None => handles.push(handle.clone()),
                    }
                }
                if carry_pause {
                    // A config save replaces the handle; the reference keeps a paused
                    // bot paused, so the pause carries over to the new handle
                    // instead of silently resuming the bot.
                    let _ = CmdBotApi::pause(handle.as_ref(), false);
                }
                elog(
                    xrf_steam::LogLevel::Info,
                    &format!(
                        "{name}: Config {}.",
                        if is_new { "created" } else { "saved" }
                    ),
                );
                if enabled && is_new && !handle.is_stopped_by_user() {
                    UpsertOutcome::Gate(handle)
                } else if enabled && !handle.is_stopped_by_user() {
                    let epoch = handle.start_epoch.load(std::sync::atomic::Ordering::SeqCst);
                    UpsertOutcome::Background(handle, epoch)
                } else {
                    if enabled {
                        elog(
                            xrf_steam::LogLevel::Info,
                            &format!("{name}: Stopped by the user; not starting until Start."),
                        );
                    }
                    UpsertOutcome::Done
                }
            }
        };
        Ok(outcome)
    }
}

enum UpsertOutcome {
    Done,
    Gate(Arc<BotHandle>),
    Background(Arc<BotHandle>, u64),
}

impl IpcBotApi for IpcBots {
    fn bot_names(&self) -> Vec<String> {
        self.snapshot().iter().map(|h| h.name.clone()).collect()
    }
    fn bot_status(&self, name: &str) -> Option<BotStatus> {
        self.find(name)
            .map(|h| BotStatus::new(h.name.clone(), h.is_running()))
    }
    fn start_bot(&self, name: &str) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        // Explicit Start: also clears the persistent stopped-by-user
        // marker (see BotHandle::start_by_user).
        let result = h.start_by_user().map(|_| true);
        if result.is_ok() {
            elog(xrf_steam::LogLevel::Info, &format!("{}: Started.", h.name));
        }
        result
    }
    fn stop_bot(&self, name: &str) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        // Explicit Stop: persistent — the bot stays stopped across
        // process restarts until an explicit Start.
        let result = h.stop_by_user().map(|_| true);
        if result.is_ok() {
            elog(xrf_steam::LogLevel::Info, &format!("{}: Stopped.", h.name));
        }
        result
    }
    fn execute_command(&self, command: &str) -> Result<String, String> {
        run_command(&self.snapshot(), command)
    }
    fn bot_details(&self, name: &str) -> Option<serde_json::Value> {
        self.find(name).map(|h| h.details())
    }
    fn picker_game_search(
        &self,
        name: &str,
        query: &str,
        exclude: &[u32],
    ) -> Result<Vec<(u32, String)>, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        Ok(h.picker_game_search(query, exclude))
    }
    fn pause_bot(
        &self,
        name: &str,
        permanent: bool,
        resume_in_seconds: u32,
    ) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        if resume_in_seconds > 0 {
            CmdBotApi::pause_timed(h.as_ref(), Some(u64::from(resume_in_seconds))).map(|_| true)
        } else {
            CmdBotApi::pause(h.as_ref(), permanent).map(|_| true)
        }
    }
    fn resume_bot(&self, name: &str) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        CmdBotApi::resume(h.as_ref()).map(|_| true)
    }
    fn upsert_bot(&self, name: &str, config: serde_json::Value) -> Result<bool, String> {
        // Canonicalize case-variants to the existing bot's
        // spelling before anything reads or writes files.
        let canonical = self.canonical_bot_name(name);
        let name = canonical.as_str();
        // Existing bots keep saving even if their name predates the
        // reserved-name rules; only creation is gated.
        if !valid_bot_name(name) && self.find(name).is_none() {
            return Err(format!("Invalid bot name: {name}"));
        }
        reject_secret_casing_variants(&config, BOT_SECRET_FIELDS)?;
        // Serialize preprocessing with the write/apply/replacement
        // under the per-name lock; the creation gate and
        // background start run after release, so delete/rename/
        // cancel during the gate still work.
        let outcome = {
            let name_lock = bot_name_lock(name);
            let _name_guard = name_lock.lock_recover();
            self.upsert_bot_locked(name, config)?
        };
        match outcome {
            UpsertOutcome::Gate(handle) => {
                // Wait for the first logon outcome (the the panel create dialog
                // shows its spinner for exactly this wait). On failure or
                // timeout the creation is rolled back: a bot that could not
                // connect is not added.
                let (tx, rx) = std::sync::mpsc::channel();
                let start_handle = handle.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(start_handle.start_inner());
                });
                // The wait also ends early, as a success, when the logon
                // reaches the Steam Guard step: reaching it proves the
                // credentials are right, and the code itself can only be
                // entered once the bot exists (the panel input prompt, the
                // IPC input endpoint, or the headless code file) — the
                // start thread keeps running in the background meanwhile.
                // The 150-second budget only burns while the logon is NOT
                // parked at a Steam Guard step: waiting for the user (an app
                // approval above all) can legitimately take minutes, so the
                // clock pauses during a device-confirmation wait; a
                // 2-hour absolute ceiling (not the 10-minute hard
                // deadline) bounds the whole gate, so an abandoned Guard
                // wait still ends eventually (audit #3 finding 2).
                let gate_start = std::time::Instant::now();
                let hard_deadline = gate_start + std::time::Duration::from_secs(600);
                // The hard deadline above bounds the non-Guard phases; a
                // logon parked at a Steam Guard step is bounded only by
                // this ceiling (finding 2).
                let absolute_ceiling = gate_start + std::time::Duration::from_secs(7200);
                let mut last_wait = gate_start;
                let mut gate_outcome: Option<Result<String, String>> = None;
                let mut gate_removed = false;
                let mut gate_replaced = false;
                // The gate passed at a Guard-code wait, not at a
                // completed logon: the start thread is still running
                // and a watcher (below) owns its outcome.
                let mut gate_via_guard_wait = false;
                while gate_outcome.is_none() {
                    match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                        Ok(result) => gate_outcome = Some(result),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            // Audit #3 finding 3: if the bot was deleted
                            // while the gate was waiting, end the gate now
                            // with an accurate log line instead of idling
                            // to a deadline and then reporting a rollback
                            // that never happened. No rollback action is
                            // taken: the removal already handled the
                            // files. Audit #4 finding 2: a handle that
                            // was REPLACED by a newer config save (same
                            // name, new handle, not retired) is a
                            // different case with its own log line; it
                            // also ends the gate without a rollback,
                            // because the replacement save runs its own
                            // start.
                            let (removed, replaced) = {
                                let handles = self.handles.lock_recover();
                                let ours_present = handles
                                    .iter()
                                    .any(|h| std::ptr::eq(h.as_ref(), handle.as_ref()));
                                if ours_present {
                                    (false, false)
                                } else if handle.is_retired()
                                    || !handles.iter().any(|h| h.name.eq_ignore_ascii_case(name))
                                {
                                    (true, false)
                                } else {
                                    (false, true)
                                }
                            };
                            if removed {
                                gate_removed = true;
                                gate_outcome = Some(Ok(String::new()));
                                continue;
                            }
                            if replaced {
                                gate_replaced = true;
                                gate_outcome = Some(Ok(String::new()));
                                continue;
                            }
                            let probe = handle.awaiting_input_probe();
                            let now = std::time::Instant::now();
                            if probe == 3 || probe == 5 {
                                elog(xrf_steam::LogLevel::Info, &format!(
                                "{name}: Waiting for Steam Guard input; credentials accepted and creation approved."
                            ));
                                gate_via_guard_wait = true;
                                gate_outcome = Some(Ok(String::new()));
                            } else if probe == 6 {
                                // Waiting for the user to approve the logon
                                // in the Steam app: keep waiting without
                                // burning the failure budget, and without
                                // the 10-minute hard deadline firing either
                                // (finding 2) — only the 2-hour absolute
                                // ceiling bounds a Guard wait.
                                last_wait = now;
                                if now >= absolute_ceiling {
                                    gate_outcome = Some(Err(String::from("timeout")));
                                }
                            } else if now >= hard_deadline
                                || now.duration_since(last_wait)
                                    >= std::time::Duration::from_secs(150)
                            {
                                gate_outcome = Some(Err(String::from("timeout")));
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            gate_outcome =
                                Some(Err(String::from("The start attempt ended unexpectedly.")));
                        }
                    }
                }
                if gate_removed {
                    elog(xrf_steam::LogLevel::Info, &format!(
                    "{name}: Creation check ended because the bot was removed while its first logon was still being awaited."
                ));
                }
                if gate_replaced {
                    elog(xrf_steam::LogLevel::Info, &format!(
                    "{name}: Creation check ended because the bot was replaced by a newer config save."
                ));
                }
                match gate_outcome.unwrap() {
                    Ok(_) => {
                        if gate_via_guard_wait {
                            // The user rule is failure = no bot, no
                            // file — and that includes a logon that
                            // fails AFTER the Guard wait let creation
                            // through (wrong code, Steam refusal,
                            // abandonment). A watcher owns the start
                            // thread outcome: success ends it; failure
                            // rolls the creation back exactly like a
                            // gate failure. A deliberate user Stop or a
                            // delete/replace meanwhile is the user
                            // taking over, never a rollback trigger.
                            let handles = self.handles.clone();
                            let config_dir = self.config_dir.clone();
                            let name = name.to_owned();
                            let handle = handle.clone();
                            std::thread::spawn(move || {
                                let deadline = std::time::Instant::now()
                                    + std::time::Duration::from_secs(7200);
                                loop {
                                    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                                        Ok(Ok(_)) => return,
                                        Ok(Err(reason)) => {
                                            if handle.is_retired() || handle.is_stopped_by_user() {
                                                return;
                                            }
                                            elog(xrf_steam::LogLevel::Error, &format!(
                                            "{name}: First logon failed after the Steam Guard wait ({reason}); rolling the creation back."
                                        ));
                                            let _ = rollback_new_bot(
                                                &handles,
                                                &config_dir,
                                                &name,
                                                &handle,
                                            );
                                            return;
                                        }
                                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                            if !handle.is_retired()
                                                && !handle.is_stopped_by_user()
                                                && !handle.is_running()
                                            {
                                                let _ = rollback_new_bot(
                                                    &handles,
                                                    &config_dir,
                                                    &name,
                                                    &handle,
                                                );
                                            }
                                            return;
                                        }
                                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                            if handle.is_retired()
                                                || handle.is_stopped_by_user()
                                                || handle.is_running()
                                            {
                                                return;
                                            }
                                            if std::time::Instant::now() >= deadline {
                                                elog(xrf_steam::LogLevel::Warn, &format!(
                                                "{name}: Steam Guard wait abandoned; rolling the creation back."
                                            ));
                                                let _ = rollback_new_bot(
                                                    &handles,
                                                    &config_dir,
                                                    &name,
                                                    &handle,
                                                );
                                                return;
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        Ok(true)
                    }
                    Err(reason) if reason == "timeout" => {
                        // Kept = manual takeover / connected
                        // meanwhile: the bot exists, so the create
                        // call must not claim it was not added.
                        if rollback_new_bot(&self.handles, &self.config_dir, name, &handle)
                            == RollbackOutcome::Kept
                        {
                            Ok(true)
                        } else {
                            Err(format!(
                                "Timed out waiting for bot {name} to connect (Steam Guard not completed in time). The bot was not added."
                            ))
                        }
                    }
                    Err(reason) => {
                        if rollback_new_bot(&self.handles, &self.config_dir, name, &handle)
                            == RollbackOutcome::Kept
                        {
                            Ok(true)
                        } else {
                            Err(reason)
                        }
                    }
                }
            }
            UpsertOutcome::Background(handle, epoch) => {
                // The reference connects a freshly saved bot in the background; the
                // logon (with a possible Steam Guard round-trip) must not
                // block the IPC response. The spawned start rechecks the
                // stopped-by-user marker, the auth latch and the start
                // epoch inside, so an immediate user Stop wins.
                handle.spawn_background_start_with_epoch(epoch);
                Ok(true)
            }
            UpsertOutcome::Done => Ok(true),
        }
    }
    fn delete_bot(&self, name: &str) -> Result<bool, String> {
        let name_lock = bot_name_lock(name);
        let _name_guard = name_lock.lock_recover();
        let removed = {
            let mut handles = self.handles.lock_recover();
            handles
                .iter()
                .position(|h| h.name.eq_ignore_ascii_case(name))
                .map(|pos| handles.remove(pos))
        };
        let handle = removed.ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        elog(
            xrf_steam::LogLevel::Info,
            &format!("{}: Deleted.", handle.name),
        );
        handle.retire();
        // The files go FIRST: they are what a restart would resurrect,
        // and stopping a bot that is parked at a Steam Guard wait can
        // take minutes to unwind (its logon holds the bot mutex), so
        // the stop runs on a detached thread and never delays the
        // deletion itself.
        let mut undeleted: Vec<String> = Vec::new();
        {
            let _db_guard = handle.db_guard();
            for suffix in ["json", "tokens.json", "db", "maFile"] {
                let path = self.config_dir.join(format!("{}.{suffix}", handle.name));
                if path.exists() {
                    if let Err(e) = std::fs::remove_file(&path) {
                        undeleted.push(format!("{}.{suffix} ({e})", handle.name));
                    }
                }
            }
        }
        // A recreate under the same name waits for this retired
        // handle to settle (wait_for_retired_peers) before logging
        // on, so the detached stop cannot race a second logon.
        std::thread::spawn(move || {
            let _ = handle.stop_inner();
            handle.kill_loop();
            if let Some(id) = handle.steam_id() {
                ALL_BOT_IDS.lock_recover().remove(&id);
            }
        });
        if undeleted.is_empty() {
            Ok(true)
        } else {
            // Never report a clean delete over files that remain:
            // a surviving config resurrects the bot on restart.
            Err(format!(
                "Bot deleted, but these files could not be removed and must be deleted manually: {}",
                undeleted.join(", ")
            ))
        }
    }
    fn two_factor_token(&self, name: &str) -> Result<String, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        CmdBotApi::two_factor_auth(h.as_ref())
    }
    fn two_factor_confirmations(&self, name: &str) -> Result<Vec<serde_json::Value>, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        Ok(h.confirmations()?.iter().map(|c| c.to_xrf_json()).collect())
    }
    fn two_factor_handle_confirmations(
        &self,
        name: &str,
        accept: bool,
        creator_ids: Option<Vec<u64>>,
        accepted_type: Option<i32>,
    ) -> Result<Vec<serde_json::Value>, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        Ok(h.handle_confirmations(accept, creator_ids, accepted_type)?
            .iter()
            .map(|c| c.to_xrf_json())
            .collect())
    }
    fn two_factor_import(
        &self,
        name: &str,
        authenticator: serde_json::Value,
    ) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        h.import_authenticator(&authenticator)
    }
    fn two_factor_remove(&self, name: &str) -> Result<String, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        h.remove_authenticator()
    }
    fn log_entries(&self) -> Vec<(u64, u64, String)> {
        LOG_BUFFER.lock_recover().iter().cloned().collect()
    }
    fn log_entries_since(&self, seq: u64, limit: usize) -> Vec<(u64, u64, String)> {
        LOG_BUFFER
            .lock_recover()
            .iter()
            .filter(|e| e.0 > seq)
            .take(limit)
            .cloned()
            .collect()
    }
    fn log_entries_page(&self, count: usize, last_at: u64) -> (u64, Vec<(u64, u64, String)>) {
        let buffer = LOG_BUFFER.lock_recover();
        let total = buffer.back().map(|e| e.0).unwrap_or(0);
        let end = if last_at == 0 || last_at > total {
            total
        } else {
            last_at
        };
        let mut picked: Vec<(u64, u64, String)> = buffer
            .iter()
            .filter(|e| e.0 <= end)
            .rev()
            .take(count.max(1))
            .cloned()
            .collect();
        picked.reverse();
        (total, picked)
    }
    fn global_config(&self) -> Option<serde_json::Value> {
        // Masked copy only; the cache keeps the stored form for
        // stored_ipc_password and masked-save substitution.
        let mut value = self.global_config.lock_recover().clone();
        mask_secret_fields(&mut value, GLOBAL_SECRET_FIELDS);
        Some(value)
    }
    fn process_start_time(&self) -> Option<String> {
        Some(self.process_start_time.clone())
    }
    fn update_global_config(&self, config: serde_json::Value) -> Result<bool, String> {
        // Serialize the whole save (file + cache + owner id): the
        // IPC layer reads stored_ipc_password() right after, and
        // concurrent saves must not interleave into a file/cache/
        // live-password mismatch. An invalid IPCPasswordFormat is
        // rejected by GlobalConfig::from_json before anything is
        // written.
        let _save_guard = self.global_config_lock.lock_recover();
        reject_secret_casing_variants(&config, GLOBAL_SECRET_FIELDS)?;
        let mut config = config;
        // Audit-4 lockout guard: internal bookkeeping flags must
        // never be accepted from the posted JSON. The stored-form
        // marker used to travel IN-BAND in this object, so posting
        // it directly with a plain IPCPassword and a hashed
        // IPCPasswordFormat stored the password unhashed — and no
        // presented password could ever verify against it, locking
        // the owner out of the panel. Strip any such keys; the
        // marker is a local variable below.
        if let Some(obj) = config.as_object_mut() {
            obj.retain(|key, _| !key.starts_with("__xrf"));
        }
        let ipc_password_was_masked = is_masked(config.get("IPCPassword"));
        // Stored global config (cache, else file) for secret
        // preservation and format-change validation below.
        let stored_global = {
            let cache = self.global_config.lock_recover();
            if cache.is_object() {
                Some(cache.clone())
            } else {
                None
            }
        }
        .or_else(|| {
            xrf_config::GlobalConfig::load(&self.config_dir.join("XRF.json"))
                .ok()
                .flatten()
                .and_then(|g| serde_json::to_value(&g).ok())
        });
        // Masked secrets keep the stored values (see MASKED_SECRET).
        if GLOBAL_SECRET_FIELDS
            .iter()
            .any(|f| is_masked(config.get(f)))
            || config
                .get("WebProxy")
                .and_then(|v| v.as_str())
                .map(proxy_userinfo_masked)
                .unwrap_or(false)
        {
            let Some(stored) = stored_global.clone() else {
                return Err(
                    "Masked secret fields were posted but no stored global config holds the real values; enter the actual secrets."
                        .into(),
                );
            };
            // Changing IPCPasswordFormat while the password itself
            // is masked cannot work: the plain password is unknown
            // here, so it cannot be rehashed under the new format.
            if is_masked(config.get("IPCPassword")) {
                let stored_format = stored
                    .get("IPCPasswordFormat")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                // An absent format preserves the stored one; a
                // present, different format needs the real secret.
                let posted_format = config
                    .get("IPCPasswordFormat")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(stored_format);
                if posted_format != stored_format {
                    return Err(
                        "Enter the actual IPC password to change IPCPasswordFormat; a masked password cannot be rehashed."
                            .into(),
                    );
                }
            }
            if let Some(posted) = config
                .get("WebProxy")
                .and_then(|v| v.as_str())
                .filter(|url| proxy_userinfo_masked(url))
                .map(str::to_owned)
            {
                let stored_proxy = stored.get("WebProxy").and_then(|v| v.as_str());
                match restore_proxy_userinfo(&posted, stored_proxy) {
                    Some(restored) => {
                        if let Some(obj) = config.as_object_mut() {
                            obj.insert("WebProxy".into(), serde_json::Value::String(restored));
                        }
                    }
                    None => {
                        return Err(
                            "Masked WebProxy credentials were posted but no stored global config holds the real values; enter the actual proxy URL."
                                .into(),
                        );
                    }
                }
            }
            if let Some(obj) = config.as_object_mut() {
                for field in GLOBAL_SECRET_FIELDS {
                    if is_masked(obj.get(*field)) {
                        let value = stored
                            .get(*field)
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);
                        obj.insert((*field).to_owned(), value);
                    }
                }
            }
        }
        // Clear semantics, same as bot secrets: absent/null
        // PRESERVES the stored secret, an explicit empty string
        // CLEARS it, masked preserves, a real value replaces.
        // Absent IPCPassword used to silently drop the panel
        // password (open mode) on a partial save, and an empty
        // string under a hashed format stored hash("") — a
        // password no presented credential could ever match.
        let mut ipc_password_stored_form = ipc_password_was_masked;
        if let Some(obj) = config.as_object_mut() {
            // WebProxyPassword absent/null preserves; empty clears.
            match obj.get("WebProxyPassword") {
                None => {
                    if let Some(value) = stored_global
                        .as_ref()
                        .and_then(|stored| stored.get("WebProxyPassword"))
                        .filter(|v| !v.is_null())
                    {
                        obj.insert("WebProxyPassword".into(), value.clone());
                    }
                }
                Some(value) if value.is_null() => {
                    if let Some(value) = stored_global
                        .as_ref()
                        .and_then(|stored| stored.get("WebProxyPassword"))
                        .filter(|v| !v.is_null())
                    {
                        obj.insert("WebProxyPassword".into(), value.clone());
                    }
                }
                Some(value) if value.as_str().map(|v| v.is_empty()).unwrap_or(false) => {
                    obj.insert("WebProxyPassword".into(), serde_json::Value::Null);
                }
                _ => {}
            }
            let ipc_absent_or_null = match obj.get("IPCPassword") {
                None => true,
                Some(value) => value.is_null(),
            };
            let ipc_explicit_clear = obj
                .get("IPCPassword")
                .and_then(|v| v.as_str())
                .map(|v| v.is_empty())
                .unwrap_or(false);
            if ipc_explicit_clear {
                obj.insert("IPCPassword".into(), serde_json::Value::Null);
            } else if ipc_absent_or_null {
                if let Some(stored) = &stored_global {
                    let stored_password = stored
                        .get("IPCPassword")
                        .and_then(|v| v.as_str())
                        .filter(|v| !v.is_empty());
                    let stored_format = stored
                        .get("IPCPasswordFormat")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    if let Some(posted_format) =
                        obj.get("IPCPasswordFormat").and_then(|v| v.as_u64())
                    {
                        if stored_password.is_some() && posted_format != stored_format {
                            return Err(
                                "Enter the actual IPC password to change IPCPasswordFormat; an absent or null password cannot be rehashed."
                                    .into(),
                            );
                        }
                    }
                    if let Some(password) = stored_password {
                        obj.insert(
                            "IPCPassword".into(),
                            serde_json::Value::String(password.to_owned()),
                        );
                        // The preserved value is already in
                        // stored (hashed) form, under the stored
                        // format — pin both, whatever the post
                        // omitted.
                        obj.insert("IPCPasswordFormat".into(), serde_json::json!(stored_format));
                        ipc_password_stored_form = true;
                    }
                }
            }
            // Masked preserve with an absent format pins the
            // stored format too (defaulting it to PlainText
            // would strand the stored hash).
            if ipc_password_was_masked && obj.get("IPCPasswordFormat").is_none() {
                if let Some(stored_format) = stored_global
                    .as_ref()
                    .and_then(|stored| stored.get("IPCPasswordFormat"))
                {
                    obj.insert("IPCPasswordFormat".into(), stored_format.clone());
                }
            }
        }
        // The substituted IPCPassword (masked/preserved post) is
        // already in stored (hashed) form: the hashing step
        // below must not hash the hash. A local flag only —
        // never in-band in the posted JSON (lockout guard).
        let text = serde_json::to_string(&config).map_err(|e| e.to_string())?;
        let mut parsed = xrf_config::GlobalConfig::from_json(&text)
            .map_err(|e| format!("Invalid global config: {e}"))?;
        // The reference stores IPCPassword hashed per IPCPasswordFormat; the API
        // receives the plain value and the stored form is the hash.
        if !ipc_password_stored_form {
            if let Some(plain) = parsed.ipc_password.take() {
                if plain.is_empty() {
                    parsed.ipc_password = None;
                } else if parsed.ipc_password_format == xrf_config::e_hashing_method::PLAIN_TEXT {
                    parsed.ipc_password = Some(plain);
                } else {
                    let hashed = xrf_config::crypto::hash(parsed.ipc_password_format, &plain);
                    // Real-secret proof before writing: the
                    // stored form must verify against the posted
                    // password under the posted format.
                    if !xrf_config::crypto::verify_hash(parsed.ipc_password_format, &plain, &hashed)
                    {
                        return Err(
                            "Couldn't hash the IPC password with the configured IPCPasswordFormat; config unchanged."
                                .into(),
                        );
                    }
                    parsed.ipc_password = Some(hashed);
                }
            }
        }
        parsed
            .save(&self.config_dir.join("XRF.json"))
            .map_err(|e| format!("Couldn't save XRF.json: {e}"))?;
        *STEAM_OWNER_ID.lock_recover() = parsed.steam_owner_id;
        // Audit-8 live-apply: MaxTradeHoldDuration, the global
        // blacklist and the farming limits used to apply only at
        // restart / handle creation. They now update the statics,
        // the stored settings for future handles, and every
        // existing handle (background retry while a bot mutex is
        // busy with a logon).
        *MAX_TRADE_HOLD_DURATION.lock_recover() = parsed.max_trade_hold_duration;
        let settings = GlobalFarmingSettings {
            global_blacklist: parsed.blacklist.clone(),
            max_farming_time: parsed.max_farming_time,
            farming_delay: parsed.farming_delay,
            min_farming_delay_after_block: parsed.min_farming_delay_after_block,
            steam_protocols: parsed.steam_protocols,
            connection_timeout: parsed.connection_timeout,
        };
        *self.farming_settings.lock_recover() = settings.clone();
        for handle in self.snapshot() {
            if handle.is_retired() {
                continue;
            }
            handle.set_connection_options(settings.steam_protocols, settings.connection_timeout);
            if !handle.configure_farming_try(
                &settings.global_blacklist,
                settings.max_farming_time,
                settings.farming_delay,
                settings.min_farming_delay_after_block,
            ) {
                let settings = settings.clone();
                std::thread::spawn(move || {
                    for _ in 0..600 {
                        if handle.is_retired()
                            || handle.configure_farming_try(
                                &settings.global_blacklist,
                                settings.max_farming_time,
                                settings.farming_delay,
                                settings.min_farming_delay_after_block,
                            )
                        {
                            return;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                });
            }
        }
        let password_changed = {
            let cache = self.global_config.lock_recover();
            cache.is_object()
                && (cache.get("IPCPassword").and_then(|v| v.as_str())
                    != parsed.ipc_password.as_deref()
                    || cache
                        .get("IPCPasswordFormat")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        != u64::from(parsed.ipc_password_format))
        };
        *self.global_config.lock_recover() =
            serde_json::to_value(&parsed).unwrap_or(serde_json::Value::Null);
        if password_changed {
            // The IPC layer hot-swaps the live password from
            // stored_ipc_password() right after this save returns.
            elog(
                xrf_steam::LogLevel::Info,
                "IPC password updated; effective immediately.",
            );
        }
        elog(
            xrf_steam::LogLevel::Info,
            "Global config saved; some settings apply after restart.",
        );
        Ok(true)
    }
    fn stored_ipc_password(&self) -> Option<(Option<String>, u8)> {
        // Exactly what was just saved to XRF.json (post-hashing), so
        // the hot-swap matches what a restart would load. A
        // non-object cache means the saved form is unknown; leave
        // the live password unchanged then.
        let cache = self.global_config.lock_recover();
        if !cache.is_object() {
            return None;
        }
        let password = cache
            .get("IPCPassword")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        let format = match cache.get("IPCPasswordFormat") {
            None => 0,
            Some(v) => u8::try_from(v.as_u64()?).ok()?,
        };
        Some((password, format))
    }
    fn persist_migrated_ipc_password(
        &self,
        format: u8,
        old_stored: &str,
        new_stored: &str,
    ) -> bool {
        // Compare-and-swap under the same lock update_global_config
        // holds for its whole save, so file, cache and the live
        // hash the IPC layer swaps right after can never come from
        // different generations. The password itself is unchanged
        // (new_stored is the same password hashed with the current
        // key); only the stored hash form moves off the legacy
        // salt. Any mismatch — a concurrent save rotated the
        // password, the file was hand-edited, the cache form is
        // unknown — leaves everything untouched and the legacy
        // hash keeps verifying through the fallback.
        if old_stored.is_empty()
            || new_stored.is_empty()
            || old_stored == new_stored
            || format == xrf_config::e_hashing_method::PLAIN_TEXT
            || format > xrf_config::e_hashing_method::PBKDF2
        {
            return false;
        }
        let _save_guard = self.global_config_lock.lock_recover();
        {
            let cache = self.global_config.lock_recover();
            if !cache.is_object() {
                return false;
            }
            let cached = cache.get("IPCPassword").and_then(|v| v.as_str());
            let cached_format = cache
                .get("IPCPasswordFormat")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let matches = cached_format == u64::from(format)
                && matches!(cached, Some(p) if p == old_stored || p == new_stored);
            if !matches {
                return false;
            }
        }
        let path = self.config_dir.join("XRF.json");
        let mut global = match xrf_config::GlobalConfig::load(&path) {
            Ok(Some(global)) => global,
            _ => return false,
        };
        if global.ipc_password_format != format {
            return false;
        }
        match global.ipc_password.as_deref() {
            // Already migrated on disk (a twin login won the race):
            // just bring the cache field in line below.
            Some(stored) if stored == new_stored => {}
            Some(stored) if stored == old_stored => {
                global.ipc_password = Some(new_stored.to_owned());
                // GlobalConfig::save is the atomic write every
                // global save uses; every other field round-trips
                // through the struct (unknown fields included).
                if global.save(&path).is_err() {
                    return false;
                }
                elog(
                    xrf_steam::LogLevel::Info,
                    "IPC password hash migrated to the current key; the password itself is unchanged.",
                );
            }
            _ => return false,
        }
        let mut cache = self.global_config.lock_recover();
        if let Some(obj) = cache.as_object_mut() {
            obj.insert(
                "IPCPassword".into(),
                serde_json::Value::String(new_stored.to_owned()),
            );
        }
        true
    }
    fn xrf_action(&self, action: &str) -> Result<String, String> {
        match action {
            "exit" => {
                request_process_action(1);
                Ok("XRF is exiting.".into())
            }
            "restart" => {
                request_process_action(2);
                Ok("XRF is restarting.".into())
            }
            "update" => {
                // Self-update is fully disabled by the user's decision
                // (2026-12-06): no external release feed must ever drive an
                // update here.
                Err("Self-update is disabled in XinuRustyFarm.".into())
            }
            _ => Err(format!("Unknown XRF action: {action}")),
        }
    }
    fn add_license(&self, name: &str, apps: Vec<u32>) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        CmdBotApi::add_license(h.as_ref(), &apps).map(|_| true)
    }
    fn redeem_keys(&self, name: &str, keys: Vec<String>) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        h.redeem(&keys, &[], false).map(|_| true)
    }
    fn bot_input(&self, name: &str, input_type: i32, value: String) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        match input_type {
            1 => h.input_property("SteamLogin", &value).map(|_| true),
            2 => h.input_property("SteamPassword", &value).map(|_| true),
            3 | 5 => {
                // SteamGuard and TwoFactorAuthentication submissions feed
                // the same waiting slot of the in-flight logon, and the
                // value is also kept as BOTH presets: whichever guard
                // path the next attempt takes (e-mail code, device code,
                // or the fallback away from device confirmation), the
                // typed code is the one it will use.
                h.set_guard_code(Some(value.clone()));
                h.set_two_factor_code(Some(value));
                Ok(true)
            }
            4 => {
                let result = h.input_property("SteamParentalCode", &value).map(|_| true);
                if result.is_ok() {
                    h.reset_parental_cache();
                }
                result
            }
            6 => {
                xrf_config::crypto::set_encryption_key(&value);
                Ok(true)
            }
            7 => Err("DeviceConfirmation input is not supported by this build.".into()),
            8 => Err("QrCodeLogin input is not supported by this build.".into()),
            _ => Err(format!("Invalid input type: {input_type}")),
        }
    }
    fn rename_bot(&self, name: &str, new_name: &str) -> Result<bool, String> {
        // Serialize against upsert/delete/rollback of both names,
        // acquiring in a stable order to avoid deadlock.
        let (first, second) = if name.to_ascii_lowercase() <= new_name.to_ascii_lowercase() {
            (name, new_name)
        } else {
            (new_name, name)
        };
        let first_lock = bot_name_lock(first);
        let _first_guard = first_lock.lock_recover();
        let second_lock = bot_name_lock(second);
        let _second_guard = if first.eq_ignore_ascii_case(second) {
            None
        } else {
            Some(second_lock.lock_recover())
        };
        let old = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        let canonical = old.name.clone();
        // A case-only rename (Friday -> friday) targets the bot
        // itself: the existence checks below must not treat the
        // bot's own registration/files as a collision, and a
        // grandfathered name keeps its route characters.
        let case_only = canonical != new_name && canonical.eq_ignore_ascii_case(new_name);
        if canonical == new_name {
            return Err(format!("Bot {canonical} is already named {new_name}."));
        }
        if !valid_bot_name_inner(new_name, case_only) {
            return Err(format!("Invalid bot name: {new_name}"));
        }
        if let Some(other) = self.find(new_name) {
            if !Arc::ptr_eq(&other, &old) {
                return Err(format!("A bot named {new_name} already exists."));
            }
        }
        let old_path = self.config_dir.join(format!("{canonical}.json"));
        if !old_path.exists() {
            return Err(format!("Couldn't find the config file for {canonical}."));
        }
        let new_path = self.config_dir.join(format!("{new_name}.json"));
        if !case_only && new_path.exists() {
            return Err(format!("A bot config named {new_name} already exists."));
        }
        // Orphan sidecars under the new name (a previous bot deleted
        // incompletely, say) must not be silently overwritten by
        // the rename — on Unix rename(2) replaces the target, which
        // would destroy that token/database/authenticator. A
        // case-only rename's "orphans" are the bot's own sidecars.
        if !case_only {
            for suffix in ["tokens.json", "db", "maFile"] {
                if self
                    .config_dir
                    .join(format!("{new_name}.{suffix}"))
                    .exists()
                {
                    return Err(format!(
                        "A file {new_name}.{suffix} already exists; remove it before renaming."
                    ));
                }
            }
        }
        // A bot parked at a Steam Guard wait holds its op lock for
        // as long as the user takes to approve (up to the logon
        // wait cap, ~30 minutes). Quiescing it here stalled the
        // rename request — and, before the IPC handler moved to a
        // blocking thread, the whole panel — for that long.
        // Refuse up front with the honest reason instead: nothing
        // is retired or moved, and the rename can be retried once
        // the logon concludes or the bot is stopped.
        if old.awaiting_input_probe() != 0 {
            return Err(format!(
                "Bot {canonical} is waiting for Steam Guard input; finish the logon (approve in the Steam app or enter the code) or stop the bot, then rename. The rename was not started."
            ));
        }
        // Pre-load the config before quiescing anything: a load
        // failure must leave the running bot untouched.
        let mut cfg = xrf_config::BotConfig::load(&old_path)
            .map_err(|e| format!("Couldn't load the bot config for {canonical}: {e}"))?
            .ok_or_else(|| format!("Couldn't load the bot config for {canonical}."))?;
        // Stored form -> plain, the make_handle contract.
        if cfg.password_format != xrf_config::e_crypto_method::PLAIN_TEXT {
            if let Some(stored) = cfg.steam_password.take() {
                cfg.steam_password = xrf_config::crypto::decrypt(cfg.password_format, &stored);
            }
        }
        let enabled = cfg.enabled;
        let was_paused = *old.paused.lock_recover();
        // The InvalidPassword latch travels with the bot: renaming
        // must not resume automatic retries against a rejected
        // password.
        let carry_auth_terminal = old.auth_terminal();
        // Quiesce before any file moves: retire aborts a pending
        // start, quiescing waits an in-flight start out, and the
        // stop ends its session. Only then can the renamed handle
        // log on — never two logons for one account, and the old
        // start cannot recreate old-name files afterwards (retired
        // handles persist nothing).
        old.retire_and_quiesce();
        let _ = old.stop_inner();
        // Any failure from here rolls every moved file back and
        // revives the old handle: a half-renamed bot (config under
        // the new name, database/authenticator left behind, errors
        // swallowed) lost its stopped marker, token and maFile.
        let restore_old = |old: &Arc<BotHandle>| {
            old.unretire();
            if enabled && !old.is_stopped_by_user() {
                old.spawn_background_start();
            }
        };
        if let Err(e) = rename_bot_file(&old_path, &new_path) {
            restore_old(&old);
            return Err(format!("Couldn't rename the bot config: {e}"));
        }
        let mut moved: Vec<&str> = Vec::new();
        for suffix in ["tokens.json", "db", "maFile"] {
            let from = self.config_dir.join(format!("{canonical}.{suffix}"));
            if from.exists() {
                let to = self.config_dir.join(format!("{new_name}.{suffix}"));
                if let Err(e) = rename_bot_file(&from, &to) {
                    for done in moved {
                        let _ = rename_bot_file(
                            &self.config_dir.join(format!("{new_name}.{done}")),
                            &self.config_dir.join(format!("{canonical}.{done}")),
                        );
                    }
                    let _ = rename_bot_file(&new_path, &old_path);
                    restore_old(&old);
                    return Err(format!(
                        "Couldn't rename {canonical}.{suffix}: {e}; the rename was rolled back."
                    ));
                }
                moved.push(suffix);
            }
        }
        old.kill_loop();
        let handle = self.make_handle(new_name, cfg);
        if carry_auth_terminal {
            handle
                .auth_terminal
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if enabled && !handle.is_stopped_by_user() {
            handle.mark_queued();
        }
        {
            let mut handles = self.handles.lock_recover();
            if let Some(pos) = handles
                .iter()
                .position(|h| std::ptr::eq(h.as_ref(), old.as_ref()))
            {
                handles[pos] = handle.clone();
            } else {
                handles.push(handle.clone());
            }
        }
        if was_paused {
            // Same carry as a config save: the rename replaces the
            // handle, and the pause must survive the replacement
            // instead of silently resuming the bot.
            let _ = CmdBotApi::pause(handle.as_ref(), false);
        }
        elog(
            xrf_steam::LogLevel::Info,
            &format!("{canonical}: Renamed to {new_name}."),
        );
        if enabled && !handle.is_stopped_by_user() {
            // Background start: honors the persistent stopped-by-user
            // marker (it travels with the renamed bot database) and
            // rechecks it plus the epoch inside the start.
            handle.spawn_background_start();
        }
        Ok(true)
    }
    fn bot_inventory(&self, name: &str) -> Result<serde_json::Value, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        let items = h.inventory_items()?;
        let values: Vec<serde_json::Value> = items
            .iter()
            .map(|item| {
                serde_json::json!({
                    "AssetID": item.asset_id.parse::<u64>().unwrap_or(0),
                    "AppID": 753,
                    "ContextID": 6,
                    "Amount": item.amount,
                    "Tradable": item.tradable,
                    "Marketable": item.marketable,
                    "Type": item.asset_type(),
                    "RealAppID": item.market_fee_app.unwrap_or(0),
                })
            })
            .collect();
        Ok(serde_json::Value::Array(values))
    }
    fn games_to_redeem(&self, name: &str) -> Result<serde_json::Value, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        let db = h.load_db();
        let mut map = serde_json::Map::new();
        for (key, game_name) in db.games_to_redeem_in_background {
            map.insert(key, serde_json::Value::String(game_name));
        }
        // The reference's GamesToRedeemInBackgroundResponse shape: the panel
        // destructures { UnusedKeys, UsedKeys } per bot. Only the unused
        // queue is tracked here; used keys are not recorded.
        Ok(serde_json::json!({
            "UnusedKeys": serde_json::Value::Object(map),
            "UsedKeys": {},
        }))
    }
    fn set_games_to_redeem(
        &self,
        name: &str,
        games: Vec<(String, String)>,
    ) -> Result<bool, String> {
        validate_bgr_queue(&games)?;
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        {
            let _db_guard = h.db_guard();
            let mut db = h.load_db();
            db.games_to_redeem_in_background = games;
            h.save_db(&db)?;
        }
        // Keys saved while the bot is online redeem promptly, not
        // only at the next logon/periodic pass.
        h.spawn_background_redeemer();
        Ok(true)
    }
    fn clear_games_to_redeem(&self, name: &str) -> Result<bool, String> {
        let h = self
            .find(name)
            .ok_or_else(|| format!("Couldn't find any bot named {name}!"))?;
        let _db_guard = h.db_guard();
        let mut db = h.load_db();
        db.games_to_redeem_in_background.clear();
        h.save_db(&db)?;
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Config loading and maFile secrets.
// ---------------------------------------------------------------------------

/// A bot's mobile authenticator data (its `.maFile`): the shared secret
/// mints Guard tokens, the identity secret signs mobile confirmations.
#[derive(Clone)]
struct MaData {
    shared_secret: String,
    identity_secret: Option<String>,
    device_id: Option<String>,
    /// The account the maFile belongs to, when it says so
    /// (`account_name` in the standard maFile layout): used to
    /// refuse attaching another account's authenticator to a bot
    /// (audit-4), whose codes/confirmations would be wrong and
    /// whose identity secret would sign for the wrong account.
    account_name: Option<String>,
    /// The account's SteamID64 when the maFile carries one
    /// (`steamid`, or the session block's `SteamID`).
    steam_id: Option<u64>,
    raw: serde_json::Value,
}

/// Why this maFile does not belong to a bot with the given login /
/// known SteamID, when the maFile itself names a different
/// account. Unknown on either side is not a mismatch: minimal
/// maFiles without account fields, and bots whose login/SteamID
/// is not known yet, keep working as before.
fn ma_binding_error(ma: &MaData, login: Option<&str>, steam_id: Option<u64>) -> Option<String> {
    if let (Some(ma_account), Some(login)) = (&ma.account_name, login) {
        let login = login.trim();
        if !login.is_empty() && !ma_account.eq_ignore_ascii_case(login) {
            return Some(format!(
                "This maFile belongs to account {ma_account}, not to this bot's SteamLogin {login}; refusing to attach another account's authenticator."
            ));
        }
    }
    if let (Some(ma_id), Some(steam_id)) = (ma.steam_id, steam_id) {
        if ma_id != 0 && steam_id != 0 && ma_id != steam_id {
            return Some(format!(
                "This maFile belongs to SteamID {ma_id}, not to this bot's SteamID {steam_id}; refusing to attach another account's authenticator."
            ));
        }
    }
    None
}

fn ma_data_from_json(value: &serde_json::Value) -> Option<MaData> {
    let shared: String = value.get("shared_secret")?.as_str()?.to_owned();
    if shared.is_empty() {
        return None;
    }
    let get_secret = |key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let identity_secret = get_secret("identity_secret");
    let device_id = get_secret("device_id");
    let account_name = get_secret("account_name");
    let parse_id = |v: Option<&serde_json::Value>| -> Option<u64> {
        v.and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|text| text.trim().parse().ok()))
        })
        .filter(|id| *id != 0)
    };
    let steam_id = parse_id(value.get("steamid"))
        .or_else(|| parse_id(value.get("SteamID")))
        .or_else(|| {
            value
                .get("session")
                .or_else(|| value.get("Session"))
                .and_then(|session| {
                    parse_id(session.get("SteamID")).or_else(|| parse_id(session.get("steamid")))
                })
        });
    Some(MaData {
        shared_secret: shared,
        identity_secret,
        device_id,
        account_name,
        steam_id,
        raw: value.clone(),
    })
}

fn load_ma_data(config_dir: &Path, bot: &str) -> Option<MaData> {
    let path = config_dir.join(format!("{bot}.maFile"));
    let text = xrf_config::read_string_capped(&path, xrf_config::MAX_SECRET_FILE_BYTES).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    ma_data_from_json(&value)
}

/// First run: the config directory may not exist yet (fresh release
/// package). Create it before anything tries to write XRF.db or a
/// first bot config into it. A newly created directory is
/// owner-only (0700) on Unix; an existing directory's mode is left
/// alone (it may be shared deliberately) — the files inside are
/// tightened individually at startup regardless.
fn ensure_config_dir(config_dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true).mode(0o700);
        return builder.create(config_dir);
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(config_dir)
}

/// Panel settings live under `panel/storage.json`, outside the
/// bot config namespace: at the config root, storage.json was
/// loaded as a phantom disabled "storage" bot. A legacy root
/// file is migrated (renamed) on first start so theme/accent
/// settings survive; when the new file already exists it wins
/// and the legacy orphan is removed.
fn panel_storage_path(config_dir: &Path) -> PathBuf {
    let dir = config_dir.join("panel");
    let _ = ensure_config_dir(&dir);
    let new_path = dir.join("storage.json");
    let legacy = config_dir.join("storage.json");
    if legacy.exists() {
        if new_path.exists() {
            let _ = std::fs::remove_file(&legacy);
        } else if std::fs::rename(&legacy, &new_path).is_err() {
            // Rename failed (permissions?): keep using the legacy
            // file this run — the loader ignores it as a bot, so
            // settings still work and nothing is lost.
            return legacy;
        }
    }
    new_path
}

/// Startup migration for one bot config file: a SteamPassword
/// still AES-encrypted under the legacy default key is rewritten
/// under the current default key, so the legacy fallback is not
/// needed for this bot ever again and no manual save is required
/// to get there. Only the SteamPassword string changes — the rest
/// of the document is rewritten value-for-value (unknown fields
/// included), through the same atomic write every config save
/// uses, so a crash leaves the whole old or whole new file and
/// both decrypt to the same password. Returns `None` when no
/// migration applies (already migrated, non-AES format, custom
/// cryptkey, undecryptable value — the file is not touched),
/// `Some(true)` after a successful rewrite (the in-memory config
/// is updated to the migrated value), and `Some(false)` when the
/// rewrite failed, in which case the legacy value stays on disk
/// and keeps working through the read fallback until the next
/// start or save retries.
fn migrate_legacy_bot_password_file(path: &Path, cfg: &mut xrf_config::BotConfig) -> Option<bool> {
    let stored = cfg.steam_password.as_deref().filter(|p| !p.is_empty())?;
    let replacement = xrf_config::crypto::migrate_encrypted(cfg.password_format, stored)?;
    // Proof before writing: the replacement must decrypt to the
    // exact plaintext the stored value decrypts to.
    let plain = xrf_config::crypto::decrypt(cfg.password_format, stored)?;
    if xrf_config::crypto::decrypt(cfg.password_format, &replacement).as_deref()
        != Some(plain.as_str())
    {
        return Some(false);
    }
    let migrated = (|| -> Option<()> {
        let text = xrf_config::read_string_capped(path, xrf_config::MAX_CONFIG_FILE_BYTES).ok()?;
        let mut value: serde_json::Value = serde_json::from_str(&text).ok()?;
        // The file must still hold the exact value we loaded; a
        // hand edit in between wins and is left for the next load.
        if value.get("SteamPassword").and_then(|p| p.as_str()) != Some(stored) {
            return None;
        }
        value.as_object_mut()?.insert(
            "SteamPassword".into(),
            serde_json::Value::String(replacement.clone()),
        );
        let text = serde_json::to_string_pretty(&value).ok()?;
        xrf_config::atomic_write(path, &text).ok()
    })();
    match migrated {
        Some(()) => {
            cfg.steam_password = Some(replacement);
            Some(true)
        }
        None => Some(false),
    }
}

fn load_bots(config_dir: &Path) -> Vec<(String, xrf_config::BotConfig)> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(config_dir) {
        Ok(entries) => entries,
        Err(e) => {
            elog(
                xrf_steam::LogLevel::Error,
                &format!(
                    "Could not read the config directory {}: {e}; no bots loaded.",
                    config_dir.display()
                ),
            );
            return out;
        }
    };
    let mut seen_names = std::collections::BTreeSet::new();
    for e in entries.flatten() {
        let p = e.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let name = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_owned();
        if name.is_empty()
            || is_reserved_config_stem(&name)
            || name.ends_with(".tokens")
            || name.ends_with(".db")
        {
            // App files (XRF/AppID/storage), not bots: BotConfig
            // is all-defaults serde, so they would otherwise load
            // as phantom disabled bots.
            continue;
        }
        if !seen_names.insert(name.to_ascii_lowercase()) {
            elog(
                xrf_steam::LogLevel::Warn,
                &format!(
                "Bot config {} duplicates an earlier bot name (case-insensitive) and was skipped.",
                p.display()
            ),
            );
            continue;
        }
        // One corrupt bot config fails that bot closed, loudly, and
        // leaves its file untouched for manual repair — it must
        // never silently become a default config with its
        // credentials lost, and it must not take healthy bots down.
        match xrf_config::BotConfig::load(&p) {
            Ok(Some(mut cfg)) => {
                // Migrate a legacy-key SteamPassword on first load
                // (see migrate_legacy_bot_password_file). Safe here:
                // boot mutations still answer 503 until load_bots
                // finishes registering handles, so no save can race
                // this rewrite, and a failed rewrite only leaves the
                // legacy value working through the read fallback.
                match migrate_legacy_bot_password_file(&p, &mut cfg) {
                    Some(true) => elog(
                        xrf_steam::LogLevel::Info,
                        &format!(
                            "{name}: SteamPassword migrated to the current encryption key; the password itself is unchanged."
                        ),
                    ),
                    Some(false) => elog(
                        xrf_steam::LogLevel::Warn,
                        &format!(
                            "{name}: Could not migrate the stored SteamPassword to the current encryption key; it still works and migration will retry on the next start or save."
                        ),
                    ),
                    None => {}
                }
                out.push((name, cfg));
            }
            Ok(None) => {}
            Err(err) => {
                elog(xrf_steam::LogLevel::Error, &format!(
                    "{name}: Config {} is corrupt or unreadable ({err}); this bot will not start. Fix or remove the file manually; other bots are unaffected.",
                    p.display()
                ));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

// ---------------------------------------------------------------------------

/// `--version`/`--help` answer and exit before anything starts.
/// Without this, `xrfarm --version` (the natural smoke test after a
/// build) booted the whole app — IPC, bots and all — and hung
/// forever instead of printing a version (found stuck on serperku
/// since 2026-12-13).
fn early_exit_text(args: &[String]) -> Option<String> {
    if args.iter().any(|a| a == "--version" || a == "-V") {
        return Some(format!("XinuRustyFarm {VERSION}"));
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return Some(format!(
            "XinuRustyFarm {VERSION}\n\nUsage: xrfarm [--live] [--config <dir>] [--dry-run] [--once] [--guard-code <code>]\n  --live          connect bots to Steam (default: dry-run posture)\n  --config <dir>  config directory (default: ./config)\n  --dry-run       never connect, even with --live\n  --once          start, report status, exit\n  --guard-code    Steam Guard code (visible in ps; prefer XRF_GUARD_CODE_FILE)\n  --version       print version and exit"
        ));
    }
    None
}

#[tokio::main]
async fn main() {
    // Route core/steam diagnostics (badge discovery, occupied/
    // resume, inventory truncation) into the panel log ring
    // instead of stderr only (audit-7). elog also prints to
    // stdout, so journal visibility is unchanged.
    xrf_steam::set_log_sink(elog);
    let args: Vec<String> = std::env::args().collect();
    if let Some(text) = early_exit_text(&args) {
        println!("{text}");
        return;
    }
    let config_dir = arg_value(&args, "--config")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config"));
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let once = args.iter().any(|a| a == "--once");
    let live = args.iter().any(|a| a == "--live") && !dry_run;
    let guard_code = arg_value(&args, "--guard-code");
    if guard_code.is_some() {
        // Audit-6: argv is world-readable via ps//proc on Linux.
        // The code-file alternative already exists; point at it.
        elog(
            xrf_steam::LogLevel::Warn,
            "--guard-code puts the Steam Guard code in the process argument list, visible to other local users (ps). Prefer XRF_GUARD_CODE_FILE=<path> (the file may contain {login}) or entering the code in the panel.",
        );
    }

    let _ = PROCESS_START.set(std::time::Instant::now());
    if let Err(e) = ensure_config_dir(&config_dir) {
        // Fatal: configs and databases must be read and written in
        // this directory. Continuing used to start an open IPC
        // panel that could persist nothing.
        eprintln!(
            "ERROR: Could not create the config directory {}: {e}. Refusing to start.",
            config_dir.display()
        );
        std::process::exit(1);
    }
    elog(
        xrf_steam::LogLevel::Info,
        &format!(
            "XinuRustyFarm {VERSION} starting (config directory: {}).",
            config_dir.display()
        ),
    );
    // Owner-only enforcement for secret files already on disk
    // (configs, databases, tokens, maFiles and their backups):
    // saves write 0600, but a file copied in by hand or left by an
    // older version could sit world-readable forever if its bot
    // never saves. Runs before anything loads them.
    {
        // Crash-stranded atomic-write temps hold full secret
        // documents; remove ones older than an hour (a live
        // instance's in-flight save is far younger).
        let removed = xrf_config::cleanup_stale_atomic_temps(
            &config_dir,
            std::time::Duration::from_secs(3600),
        );
        if removed > 0 {
            elog(
                xrf_steam::LogLevel::Info,
                &format!(
                    "Removed {removed} stale temporary config {}.",
                    plural(removed as u64, "file", "files")
                ),
            );
        }
        let report = xrf_config::tighten_config_permissions(&config_dir);

        if report.tightened > 0 {
            elog(
                xrf_steam::LogLevel::Info,
                &format!(
                    "Tightened permissions to owner-only on {} config {}.",
                    report.tightened,
                    plural(report.tightened as u64, "file", "files")
                ),
            );
        }
        for path in &report.failed {
            elog(xrf_steam::LogLevel::Warn, &format!(
                "Could not tighten permissions on {}; check it manually because it may hold secrets.",
                path.display()
            ));
        }
    }
    // AppID cache lives in the configured dir for every mode
    // (live, dry-run, fake): initialized once here, not per bot.
    xrf_steam::init_app_id_cache(config_dir.join("AppID.json"));

    // Fail closed on a corrupt/unreadable EXISTING global config:
    // falling back to defaults silently discarded the IPC password
    // and then bound the panel on 0.0.0.0:1242 wide open. Only a
    // genuinely absent XRF.json (first run) boots into setup with
    // defaults. An invalid IPCPasswordFormat is rejected by the
    // loader the same way.
    let global = match xrf_config::GlobalConfig::load(&config_dir.join("XRF.json")) {
        Ok(Some(global)) => global,
        Ok(None) => {
            elog(
                xrf_steam::LogLevel::Info,
                "No XRF.json found; using the default global config for first-run setup.",
            );
            xrf_config::GlobalConfig::default()
        }
        Err(e) => {
            eprintln!(
                "ERROR: Global config {} is corrupt or unreadable ({e}). Refusing to start: falling back to defaults would discard the IPC password and expose the panel. Fix or remove the file manually.",
                config_dir.join("XRF.json").display()
            );
            std::process::exit(1);
        }
    };
    elog(
        xrf_steam::LogLevel::Debug,
        &format!("Global config: headless={}.", global.headless),
    );
    // Self-update is fully disabled (user decision, 2026-12-06):
    // GlobalConfig.UpdatePeriod is still parsed for config
    // compatibility but never acted on.
    *STEAM_OWNER_ID.lock_recover() = global.steam_owner_id;
    *MAX_TRADE_HOLD_DURATION.lock_recover() = global.max_trade_hold_duration;

    // Global database (XRF.db): create-or-load, minting the Identifier
    // assigned on first run, and persist it back.
    {
        let _gdb_guard = GLOBAL_DB_LOCK.lock_recover();
        let db_path = config_dir.join("XRF.db");
        let mut gdb = match xrf_config::database::GlobalDatabase::load(&db_path) {
            Ok(gdb) => gdb,
            Err(e) => {
                // Never overwrite a corrupt global database with a
                // defaulted one; the file stays for manual repair.
                elog(
                    xrf_steam::LogLevel::Error,
                    &format!(
                        "Global database {} is corrupt or unreadable ({e}); leaving it untouched.",
                        db_path.display()
                    ),
                );
                xrf_config::database::GlobalDatabase::default()
            }
        };
        let gdb_corrupt =
            db_path.exists() && xrf_config::database::GlobalDatabase::load(&db_path).is_err();
        if gdb.identifier.is_none() {
            // OS RNG on every platform (the /dev/urandom-only read
            // minted an all-zero identifier on Windows).
            let raw = xrf_config::crypto::os_random_bytes(16).unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                let mut fallback = [0u8; 16];
                fallback[..8].copy_from_slice(&nanos.to_le_bytes()[..8]);
                fallback[8..12].copy_from_slice(&std::process::id().to_le_bytes());
                fallback.to_vec()
            });
            let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            gdb.identifier = Some(format!(
                "{}-{}-{}-{}-{}",
                &hex[0..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..32]
            ));
        }
        if gdb_corrupt {
            // Already logged above; do not overwrite the file.
        } else {
            match gdb.save(&db_path) {
                Ok(()) => elog(
                    xrf_steam::LogLevel::Debug,
                    &format!("Global database ready ({}).", db_path.display()),
                ),
                Err(e) => elog(
                    xrf_steam::LogLevel::Error,
                    &format!(
                        "Could not save the global database {}: {e}",
                        db_path.display()
                    ),
                ),
            }
        }
    }

    let handles: Arc<Mutex<Vec<Arc<BotHandle>>>> = Arc::new(Mutex::new(Vec::new()));
    // The IPC panel starts listening BEFORE any bot starts: a bot that
    // waits on Steam Guard (or fails slowly) must never make the panel
    // look dead — the old order (bots first, IPC last) caused exactly
    // that, twice. Bots register into the shared list as they start.
    // IPC is built in and cannot be disabled (user decision,
    // 2026-12-11): GlobalConfig.IPC is still parsed for config
    // compatibility but never acted on, so a config with IPC=false
    // can no longer lock the owner out of the panel.
    let ipc_ready_state: Option<AppState>;
    let ipc_server = {
        let start_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let ipc = IpcBots {
            handles: handles.clone(),
            config_dir: config_dir.clone(),
            live,
            guard_code: guard_code.clone(),
            global_config: Mutex::new(
                serde_json::to_value(&global).unwrap_or(serde_json::Value::Null),
            ),
            global_config_lock: Mutex::new(()),
            process_start_time: rfc3339_utc(start_secs),
            farming_settings: Mutex::new(GlobalFarmingSettings {
                global_blacklist: global.blacklist.clone(),
                max_farming_time: global.max_farming_time,
                farming_delay: global.farming_delay,
                min_farming_delay_after_block: global.min_farming_delay_after_block,
                steam_protocols: global.steam_protocols,
                connection_timeout: global.connection_timeout,
            }),
        };
        let mut state = AppState::new(Arc::new(ipc))
            .with_version(VERSION)
            .with_storage_path(panel_storage_path(&config_dir));
        // Mutations answer 503 until load_bots has registered
        // every boot handle (the panel itself loads immediately).
        state.set_ready(false);
        ipc_ready_state = Some(state.clone());
        // No IPC password = loopback only (audit 2026-12-19, severe):
        // a fresh install must never expose an unauthenticated panel
        // on all interfaces. The beginner flow is unaffected — an SSH
        // tunnel reaches 127.0.0.1:1242 — and once a password is set
        // and the process restarted, the panel binds all interfaces
        // as before (the live reverse-proxied setup, password set,
        // is unchanged). Removing the password at runtime is also
        // covered: the IPC middleware then answers loopback only.
        let has_password = global
            .ipc_password
            .as_deref()
            .map(|pw| !pw.is_empty())
            .unwrap_or(false);
        if let Some(pw) = global.ipc_password.clone() {
            state = state
                .with_ipc_password(Some(pw))
                .with_ipc_password_format(global.ipc_password_format);
            if has_password {
                elog(xrf_steam::LogLevel::Info, "IPC password protection is on.");
            }
        }
        // XRF_IPC_BIND_ADDR pins the bind (audit-7): a proxy-only
        // deployment can stay on loopback even with a password
        // instead of relying on the host firewall to shield
        // 0.0.0.0:1242. A bad/refused override is fatal and loud,
        // never a silent fallback to a wider bind.
        let bind_override = std::env::var("XRF_IPC_BIND_ADDR").ok();
        let bind_addr = match xrf_ipc::resolve_ipc_bind_addr(has_password, bind_override.as_deref())
        {
            Ok(addr) => addr,
            Err(e) => {
                eprintln!("ERROR: {e}");
                std::process::exit(1);
            }
        };
        let log_ipc_listening = |bind_addr: &str| {
            if has_password {
                elog(
                    xrf_steam::LogLevel::Info,
                    &format!("IPC listening on {bind_addr}."),
                );
            } else {
                elog(xrf_steam::LogLevel::Info, &format!(
                    "IPC listening on {bind_addr} (loopback only: no IPC password set). Set an IPC password in the panel and restart XRFarm to allow remote access."
                ));
            }
        };
        // Audit-6: bind BEFORE any bot starts and exit nonzero
        // on failure. The old spawn-and-log shape left a
        // panel-less process that systemd saw as healthy, so
        // nothing ever restarted it. --once keeps the old
        // background shape: it is a one-shot diagnostic that
        // must not wait out the bind retry or die because a
        // real instance already holds the port.
        if once {
            log_ipc_listening(&bind_addr);
            Some(tokio::spawn(async move {
                if let Err(e) = xrf_ipc::serve(&bind_addr, state).await {
                    elog(
                        xrf_steam::LogLevel::Error,
                        &format!("IPC server failed: {e}"),
                    );
                }
            }))
        } else {
            let listener = match xrf_ipc::bind_ipc(&bind_addr).await {
                Ok(listener) => listener,
                Err(e) => {
                    eprintln!(
                        "ERROR: Could not bind the IPC panel on {bind_addr}: {e}. Refusing to start without the panel; is another XRFarm already running?"
                    );
                    std::process::exit(1);
                }
            };
            log_ipc_listening(&bind_addr);
            spawn_service_watchdog();
            Some(tokio::spawn(async move {
                if let Err(e) = xrf_ipc::serve_listener(listener, state).await {
                    elog(
                        xrf_steam::LogLevel::Error,
                        &format!("IPC server failed: {e}"),
                    );
                    // A dead panel is a dead service: shut down
                    // (bots stopped cleanly) and exit nonzero so
                    // the supervisor restarts us.
                    request_process_action(3);
                }
            }))
        }
    };
    let mut starters: Vec<(String, Arc<BotHandle>)> = Vec::new();
    for (name, mut cfg) in load_bots(&config_dir) {
        if cfg.password_format != xrf_config::e_crypto_method::PLAIN_TEXT {
            if let Some(stored) = cfg.steam_password.take() {
                cfg.steam_password = xrf_config::crypto::decrypt(cfg.password_format, &stored);
            }
        }
        let ma = load_ma_data(&config_dir, &name).filter(|ma| {
            match ma_binding_error(ma, cfg.steam_login.as_deref(), None) {
                Some(error) => {
                    elog(
                        xrf_steam::LogLevel::Warn,
                        &format!("{name}: Stored maFile ignored: {error}"),
                    );
                    false
                }
                None => true,
            }
        });
        let _tokens_path = config_dir.join(format!("{name}.tokens.json"));
        let handle = if live {
            #[cfg(feature = "steamkit")]
            {
                BotHandle::live(
                    name.clone(),
                    cfg.clone(),
                    ma,
                    _tokens_path.clone(),
                    config_dir.clone(),
                )
            }
            #[cfg(not(feature = "steamkit"))]
            {
                elog(
                    xrf_steam::LogLevel::Warn,
                    &format!("{name}: --live needs the steamkit feature; using the fake client."),
                );
                BotHandle::fake_in(name.clone(), cfg.clone(), ma, config_dir.clone())
            }
        } else {
            BotHandle::fake_in(name.clone(), cfg.clone(), ma, config_dir.clone())
        };
        // Boot handles are peers too: loot/trade-token lookup must
        // find bots that were loaded at startup, not only bots
        // created or saved through the panel afterwards.
        register_peer(&handle);
        handle.configure_farming(
            &global.blacklist,
            global.max_farming_time,
            global.farming_delay,
            global.min_farming_delay_after_block,
        );
        handle.set_connection_options(global.steam_protocols, global.connection_timeout);
        handle.set_guard_code(guard_code.clone());
        handle.arm_mafile_code();
        handles.lock_recover().push(handle.clone());
        if cfg.enabled {
            // Collected, not started: the bulk start below runs the
            // bots strictly one at a time (user decision, 2026-12-09).
            // Mark the queue state now so the panel shows loading for
            // waiting bots from the first poll; a stopped-by-user bot
            // stays settled-stopped.
            if handle.is_stopped_by_user() {
                handle.set_lifecycle(LifecycleState::Stopped);
            } else {
                handle.mark_queued();
            }
            starters.push((name.clone(), handle.clone()));
        } else {
            elog(
                xrf_steam::LogLevel::Info,
                &format!("{name}: Disabled in config."),
            );
        }
    }
    if let Some(state) = &ipc_ready_state {
        state.set_ready(true);
    }
    if !starters.is_empty() {
        std::thread::spawn(move || start_bots_sequentially(starters));
    }
    if handles.lock_recover().is_empty() {
        elog(
            xrf_steam::LogLevel::Warn,
            &format!("No bot configs found in {}.", config_dir.display()),
        );
    }

    // A one-off command from the CLI: xrfarm --config config --command "status XRF"
    if let Some(text) = arg_value(&args, "--command") {
        match run_command(&handles.lock_recover().clone(), &text) {
            Ok(reply) => println!("{reply}"),
            Err(e) => println!("Command failed: {e}"),
        }
    }

    // One-off web-session diagnostic: xrfarm --config <dir> --live --web-check
    if args.iter().any(|a| a == "--web-check") {
        for h in handles.lock_recover().iter() {
            match h.web_session() {
                Some(session) => {
                    let url = "https://steamcommunity.com/my/badges/?l=english&p=1";
                    match session.get_with_retry_after_final(url) {
                        Ok(got) => elog(xrf_steam::LogLevel::Debug, &format!(
                            "{}: Web check: HTTP {}, final: {}, logged-in page: {}, badge rows: {}, progress markers: {}.",
                            h.name,
                            got.status,
                            xrf_steam::web::redacted_url_for_log(&got.final_url),
                            xrf_steam::web::WebSession::looks_logged_in(&got.body),
                            got.body.matches("badge_row_inner").count(),
                            got.body.matches("progress_info_bold").count()
                        )),
                        Err(e) => elog(xrf_steam::LogLevel::Debug, &format!("{}: Web check failed: {e}", h.name)),
                    }
                }
                None => elog(
                    xrf_steam::LogLevel::Debug,
                    &format!(
                        "{}: Web check skipped: no web session (not logged on with a token).",
                        h.name
                    ),
                ),
            }
        }
    }

    if once {
        for h in handles.lock_recover().iter() {
            println!("{}: {}", h.name, h.state_text());
        }
        return;
    }

    let process_action = wait_for_shutdown().await;
    if let Some(server) = ipc_server {
        elog(xrf_steam::LogLevel::Info, "Shutting down.");
        server.abort();
    }

    // Snapshot first: stopping a Guard-parked bot waits for its
    // logon to conclude, and that wait must not hold the global
    // handles lock.
    let shutdown_handles = handles.lock_recover().clone();
    stop_all_bounded(&shutdown_handles, std::time::Duration::from_secs(25));
    if process_action == 3 {
        elog(
            xrf_steam::LogLevel::Error,
            "Exiting so the supervisor can restart the service after the IPC server failure.",
        );
        std::process::exit(1);
    }
    if process_action == 2 {
        // Under systemd (INVOCATION_ID is set), a spawned child dies with
        // this process's cgroup when we exit, so Restart would kill the
        // app for good. Exit non-zero instead and let systemd's
        // Restart=on-failure bring up the new process.
        if std::env::var_os("INVOCATION_ID").is_some() {
            elog(
                xrf_steam::LogLevel::Info,
                "Restarting; exiting for systemd to restart the service.",
            );
            std::process::exit(75);
        }
        // The reference's Restart: re-exec ourselves with the original arguments;
        // the new process retries the IPC bind until this one exits.
        match std::env::current_exe() {
            Ok(exe) => {
                let argv: Vec<String> = std::env::args().skip(1).collect();
                match std::process::Command::new(exe).args(&argv).spawn() {
                    Ok(_) => elog(
                        xrf_steam::LogLevel::Info,
                        "Restarting; a new XinuRustyFarm process was spawned.",
                    ),
                    Err(e) => elog(xrf_steam::LogLevel::Error, &format!("Restart failed: {e}")),
                }
            }
            Err(e) => elog(xrf_steam::LogLevel::Error, &format!("Restart failed: {e}")),
        }
    }
    let _ = BTreeMap::<String, String>::new(); // keep imports stable across feature sets
    let _ = BotState::Stopped;
}

/// systemd service watchdog (audit-6): when the unit sets
/// WatchdogSec (WATCHDOG_USEC + NOTIFY_SOCKET in the
/// environment), ping WATCHDOG=1 at half the interval and
/// announce READY=1 once the IPC panel is bound. Without those
/// variables this is a no-op — no unit file ships in the repo,
/// so nothing changes for installs that do not opt in.
fn spawn_service_watchdog() {
    let Some(socket) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let watchdog_usec = std::env::var("WATCHDOG_USEC")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|usec| *usec > 0);
    std::thread::spawn(move || {
        sd_notify(&socket, "READY=1");
        let Some(usec) = watchdog_usec else { return };
        let interval = std::time::Duration::from_micros((usec / 2).max(1_000_000));
        loop {
            std::thread::sleep(interval);
            sd_notify(&socket, "WATCHDOG=1");
        }
    });
}

/// One sd_notify datagram (filesystem or abstract socket path).
fn sd_notify(socket: &std::ffi::OsStr, message: &str) {
    #[cfg(target_os = "linux")]
    {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::ffi::OsStrExt;
        let Ok(datagram) = std::os::unix::net::UnixDatagram::unbound() else {
            return;
        };
        let bytes = socket.as_bytes();
        let addr = if let Some(name) = bytes.strip_prefix(b"@") {
            std::os::unix::net::SocketAddr::from_abstract_name(name)
        } else {
            std::os::unix::net::SocketAddr::from_pathname(socket)
        };
        if let Ok(addr) = addr {
            let _ = datagram.send_to_addr(message.as_bytes(), &addr);
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (socket, message);
    }
}

/// Stop every bot in parallel under one deadline. Sequential
/// unbounded stops let one Guard-parked logon hold process exit
/// (and systemd's stop) hostage; past the deadline we exit anyway
/// and say which bots had not finished.
fn stop_all_bounded(handles: &[Arc<BotHandle>], budget: std::time::Duration) {
    if handles.is_empty() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    for h in handles {
        let h = h.clone();
        let tx = tx.clone();
        std::thread::spawn(move || {
            let _ = h.stop_inner_timeout(budget);
            let _ = tx.send(h.name.clone());
        });
    }
    drop(tx);
    let deadline = std::time::Instant::now() + budget;
    let mut done = 0usize;
    while done < handles.len() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(_) => done += 1,
            Err(_) => break,
        }
    }
    if done < handles.len() {
        elog(
            xrf_steam::LogLevel::Warn,
            &format!(
                "Shutdown deadline reached with {} {} still stopping; exiting anyway.",
                handles.len() - done,
                plural((handles.len() - done) as u64, "bot", "bots")
            ),
        );
    }
}

/// Wait for Ctrl-C, SIGTERM (systemd stop / container stop), or
/// an IPC-requested process action (Exit/Restart). Returns the
/// PROCESS_ACTION value (0 = plain signal shutdown). SIGTERM
/// used to kill the process outright, skipping the graceful bot
/// stop entirely.
async fn wait_for_shutdown() -> u8 {
    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    loop {
        let action = PROCESS_ACTION.load(std::sync::atomic::Ordering::SeqCst);
        if action != 0 {
            return action;
        }
        #[cfg(unix)]
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => return 0,
                _ = async {
                    match sigterm.as_mut() {
                        Some(stream) => { stream.recv().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => return 0,
                _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
            }
        }
        #[cfg(not(unix))]
        tokio::select! {
            _ = tokio::signal::ctrl_c() => return 0,
            _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
        }
    }
}

fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

#[cfg(test)]
mod tests {
    use super::{
        discovery_offset_secs, early_exit_text, ensure_config_dir, redeem_switches,
        rollback_new_bot, BotHandle, DiscoverySchedule, LifecycleState, RollbackOutcome, VERSION,
    };
    use std::path::PathBuf;
    use std::sync::Arc;
    use xrf_config::e_redeeming_preferences as p;
    use xrf_config::MutexExt as _;

    fn flags(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn version_and_help_exit_early() {
        let v = early_exit_text(&["xrfarm".into(), "--version".into()]).unwrap();
        assert!(v.contains(VERSION));
        assert!(early_exit_text(&["xrfarm".into(), "--help".into()])
            .unwrap()
            .contains("Usage:"));
        assert!(early_exit_text(&["xrfarm".into(), "--live".into()]).is_none());
    }

    #[test]
    fn trade_offer_gives_sender_items_from_me_not_them() {
        // Audit-4 severe: loot/transfer/completed-sets put the
        // SENDER's selected items under `them`, asking the
        // recipient for assets it does not own. `me` gives, `them`
        // is requested from the recipient — these paths only give.
        let offer = crate::build_trade_offer(&[(111, 1), (222, 3)]);
        let me = offer["me"]["assets"].as_array().unwrap();
        assert_eq!(me.len(), 2);
        assert_eq!(me[0]["assetid"], 111);
        assert_eq!(me[0]["appid"], 753);
        assert_eq!(me[0]["contextid"], "6");
        assert_eq!(me[1]["assetid"], 222);
        assert_eq!(me[1]["amount"], 3);
        assert_eq!(offer["them"]["assets"].as_array().unwrap().len(), 0);
        assert_eq!(offer["newversion"], true);
        assert_eq!(offer["version"], 4);
    }

    #[test]
    fn trade_offer_referer_names_partner_account_id() {
        // 76561198000000000 - individual base = 39734272.
        assert_eq!(
            crate::trade_offer_referer(76_561_198_000_000_000, None),
            "https://steamcommunity.com/tradeoffer/new/?partner=39734272"
        );
        assert_eq!(
            crate::trade_offer_referer(76_561_198_000_000_000, Some("tok123")),
            "https://steamcommunity.com/tradeoffer/new/?partner=39734272&token=tok123"
        );
        // A non-individual ID still gets a same-site referer.
        assert_eq!(
            crate::trade_offer_referer(12345, None),
            "https://steamcommunity.com/tradeoffer/new/"
        );
    }

    #[test]
    fn wallet_json_reports_real_balance_and_currency() {
        // Audit-4 minor: details hardcoded WalletBalance 0.
        let (balance, currency) = crate::wallet_json(Some((1234, 1)));
        assert_eq!(balance, serde_json::json!(12.34));
        assert_eq!(currency, serde_json::json!(1));
        let (balance, _) = crate::wallet_json(Some((5, 3)));
        assert_eq!(balance.to_string(), "0.05");
        let (balance, currency) = crate::wallet_json(None);
        assert_eq!(balance, serde_json::json!(0));
        assert_eq!(currency, serde_json::json!(0));
    }

    #[test]
    fn product_keys_are_masked_for_display() {
        assert_eq!(
            crate::mask_product_key("ABCDE-FGHIJ-KLMNO"),
            "ABCDE-*****-*****"
        );
        assert_eq!(crate::mask_product_key("ABCDEFGH1234"), "ABCD****");
        assert_eq!(crate::mask_product_key("SHORT"), "****");
        assert!(!crate::mask_product_key("ABCDE-FGHIJ-KLMNO").contains("FGHIJ"));
    }

    #[test]
    fn mafile_binding_rejects_other_accounts() {
        let ma = crate::ma_data_from_json(&serde_json::json!({
            "shared_secret": "c2VjcmV0",
            "account_name": "alice",
            "session": { "SteamID": 76561198000000000u64 }
        }))
        .unwrap();
        assert!(crate::ma_binding_error(&ma, Some("alice"), None).is_none());
        assert!(crate::ma_binding_error(&ma, Some("ALICE"), None).is_none());
        assert!(crate::ma_binding_error(&ma, Some("bob"), None).is_some());
        assert!(crate::ma_binding_error(&ma, None, Some(76561198000000001)).is_some());
        assert!(crate::ma_binding_error(&ma, None, Some(76561198000000000)).is_none());
        // Minimal maFile without account fields binds to anything.
        let bare = crate::ma_data_from_json(&serde_json::json!({
            "shared_secret": "c2VjcmV0"
        }))
        .unwrap();
        assert!(crate::ma_binding_error(&bare, Some("bob"), Some(1)).is_none());
    }

    #[test]
    fn session_config_changed_only_for_logon_fields() {
        use crate::session_config_changed;
        let base = xrf_config::BotConfig::default();
        assert!(!session_config_changed(&base, &base.clone()));
        // Light edits apply in place: idle games, persona, trading.
        let mut light = base.clone();
        light.games_played_while_idle = vec![730, 440];
        light.online_status = xrf_config::e_persona_state::AWAY;
        light.trading_preferences = xrf_config::e_trading_preferences::ACCEPT_DONATIONS;
        assert!(!session_config_changed(&base, &light));
        // Credential and logon-presentation edits keep the full restart.
        let mut cred = base.clone();
        cred.steam_password = Some("new-secret".into());
        assert!(session_config_changed(&base, &cred));
        let mut login = base.clone();
        login.steam_login = Some("someone_else".into());
        assert!(session_config_changed(&base, &login));
        let mut proxy = base.clone();
        proxy.web_proxy_text = Some("http://127.0.0.1:8080".into());
        assert!(session_config_changed(&base, &proxy));
    }

    #[test]
    fn redeem_switches_follow_xrf_formula() {
        // Nothing set anywhere: all off.
        let s = redeem_switches(&flags(&[]), 0);
        assert!(!s.forward && !s.distribute && !s.keep_missing && !s.assume_wallet);
        // Config preferences alone turn behaviors on.
        let s = redeem_switches(
            &flags(&[]),
            p::FORWARDING | p::ASSUME_WALLET_KEY_ON_BAD_ACTIVATION_CODE,
        );
        assert!(s.forward && s.assume_wallet && !s.distribute && !s.keep_missing);
        // Force flags turn behaviors on without config.
        let s = redeem_switches(&flags(&["FD", "FKMG"]), 0);
        assert!(s.distribute && s.keep_missing && !s.forward);
        // Skip beats both Force and config (the reference: !Skip && (Force || pref)).
        let s = redeem_switches(&flags(&["FF", "SF"]), p::FORWARDING);
        assert!(!s.forward);
        let s = redeem_switches(
            &flags(&["SAWK"]),
            p::ASSUME_WALLET_KEY_ON_BAD_ACTIVATION_CODE,
        );
        assert!(!s.assume_wallet);
        // Long flag names work too, case-insensitively.
        let s = redeem_switches(&flags(&["forceforwarding"]), 0);
        assert!(s.forward);
    }

    /// A fake-client bot handle rooted at a fresh temp config dir, so
    /// its `<bot>.db` (where the stopped-by-user marker lives) is real.
    fn temp_handle(name: &str) -> (Arc<BotHandle>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "xrfarm-persistent-stop-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut config = xrf_config::BotConfig::default();
        config.enabled = true;
        // The fake client rejects an empty login, like Steam would.
        config.steam_login = Some("test".to_owned());
        config.steam_password = Some("test".to_owned());
        let handle = BotHandle::fake_in(name.to_owned(), config, None, dir.clone());
        (handle, dir)
    }

    #[test]
    fn stop_by_user_sets_persistent_marker() {
        let (handle, dir) = temp_handle("StopMark");
        assert!(!handle.is_stopped_by_user());
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        handle.stop_by_user().unwrap();
        assert!(!handle.is_running());
        assert!(handle.is_stopped_by_user());
        // The marker is really on disk, in the bot database.
        let db = xrf_config::database::BotDatabase::load(&dir.join("StopMark.db")).unwrap();
        assert!(db.stopped_by_user);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit6_rollback_never_deletes_manually_started_or_logged_bot() {
        // Manual Start wins the claim: rollback keeps bot + files.
        let (handle, dir) = temp_handle("RollbackKept");
        std::fs::write(dir.join("RollbackKept.json"), "{}").unwrap();
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        let handles = std::sync::Mutex::new(vec![handle.clone()]);
        assert_eq!(
            rollback_new_bot(&handles, &dir, "RollbackKept", &handle),
            RollbackOutcome::Kept
        );
        assert!(dir.join("RollbackKept.json").exists());
        assert_eq!(handles.lock_recover().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);

        // Rollback wins the claim: files go, and a manual Start
        // afterwards is refused instead of resurrecting files.
        let (handle, dir) = temp_handle("RollbackGone");
        std::fs::write(dir.join("RollbackGone.json"), "{}").unwrap();
        let handles = std::sync::Mutex::new(vec![handle.clone()]);
        assert_eq!(
            rollback_new_bot(&handles, &dir, "RollbackGone", &handle),
            RollbackOutcome::RolledBack
        );
        assert!(!dir.join("RollbackGone.json").exists());
        assert!(handles.lock_recover().is_empty());
        assert!(handle.start_by_user().is_err());
        assert!(!dir.join("RollbackGone.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn start_by_user_clears_persistent_marker() {
        let (handle, dir) = temp_handle("StartClear");
        handle.stop_by_user().unwrap();
        assert!(handle.is_stopped_by_user());
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        assert!(!handle.is_stopped_by_user());
        let db = xrf_config::database::BotDatabase::load(&dir.join("StartClear.db")).unwrap();
        assert!(!db.stopped_by_user);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_start_skips_stopped_by_user_bot() {
        let (handle, dir) = temp_handle("BgSkip");
        handle.stop_by_user().unwrap();
        // The startup/background path leaves a marked bot alone.
        assert!(handle.start_background().is_none());
        assert!(!handle.is_running());
        // Without the marker the same path starts the bot.
        handle.set_stopped_by_user(false);
        let started = handle
            .start_background()
            .expect("an unmarked bot must be started by the background path");
        assert!(started.is_ok());
        assert!(handle.is_running());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sequential_start_moves_past_stopped_and_failed_bots() {
        use crate::start_bots_sequentially;
        // A stopped-by-user bot at the head of the queue: skipped,
        // and the bot behind it still starts.
        let (stopped, dir1) = temp_handle("SeqStopped");
        stopped.stop_by_user().unwrap();
        let (good, dir2) = temp_handle("SeqGood");
        start_bots_sequentially(vec![
            ("SeqStopped".to_owned(), stopped.clone()),
            ("SeqGood".to_owned(), good.clone()),
        ]);
        assert!(!stopped.is_running());
        assert!(good.is_running());
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);

        // A bot whose logon fails (the fake client rejects an empty
        // login, like Steam rejecting a bad password): the failure
        // concludes its start, and the queue moves on.
        let dir3 = std::env::temp_dir().join(format!(
            "xrfarm-persistent-stop-test-{}-SeqFail",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir3);
        std::fs::create_dir_all(&dir3).unwrap();
        let mut bad_cfg = xrf_config::BotConfig::default();
        bad_cfg.enabled = true;
        let failing = BotHandle::fake_in("SeqFail".to_owned(), bad_cfg, None, dir3.clone());
        let (good2, dir4) = temp_handle("SeqGood2");
        start_bots_sequentially(vec![
            ("SeqFail".to_owned(), failing.clone()),
            ("SeqGood2".to_owned(), good2.clone()),
        ]);
        assert!(!failing.is_running());
        assert!(good2.is_running());
        let _ = std::fs::remove_dir_all(&dir3);
        let _ = std::fs::remove_dir_all(&dir4);
    }

    #[test]
    fn sequential_start_cap_releases_the_queue() {
        use crate::{start_bots_sequentially_with_cap, start_wait_expired};
        // The pure cap decision: not expired before the cap, expired
        // at/after it (a zero cap is already met).
        let now = std::time::Instant::now();
        assert!(!start_wait_expired(
            now,
            std::time::Duration::from_secs(600)
        ));
        assert!(start_wait_expired(now, std::time::Duration::ZERO));
        // With a zero cap the driver cannot be held by any start: it
        // detaches both start threads at once, and both bots still
        // come up in the background (the threads are not killed).
        let (one, dir1) = temp_handle("SeqCapOne");
        let (two, dir2) = temp_handle("SeqCapTwo");
        start_bots_sequentially_with_cap(
            vec![
                ("SeqCapOne".to_owned(), one.clone()),
                ("SeqCapTwo".to_owned(), two.clone()),
            ],
            std::time::Duration::ZERO,
        );
        for handle in [&one, &two] {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !handle.is_running() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(handle.is_running());
        }
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn lifecycle_state_tracks_start_and_stop() {
        let (handle, dir) = temp_handle("Lifecycle");
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        assert_eq!(handle.details()["LifecycleState"], "stopped");
        handle.mark_queued();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Queued);
        assert_eq!(handle.details()["LifecycleState"], "queued");
        handle.start_by_user().unwrap();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Running);
        assert_eq!(handle.details()["LifecycleState"], "running");
        handle.stop_by_user().unwrap();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        assert_eq!(handle.details()["LifecycleState"], "stopped");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_finish_does_not_overwrite_newer_operation() {
        let (handle, dir) = temp_handle("LifecycleGen");
        let start_generation = handle.begin_lifecycle(LifecycleState::Starting);
        let stop_generation = handle.begin_lifecycle(LifecycleState::Stopping);
        // The older start finishing late must not resurrect Running.
        handle.finish_lifecycle(start_generation, LifecycleState::Running);
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopping);
        handle.finish_lifecycle(stop_generation, LifecycleState::Stopped);
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_failed_start_settles_stopped() {
        let dir =
            std::env::temp_dir().join(format!("xrfarm-lifecycle-test-{}-Fail", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = xrf_config::BotConfig::default();
        cfg.enabled = true;
        // Empty login: the fake client rejects it like Steam would.
        let handle = BotHandle::fake_in("LifecycleFail".to_owned(), cfg, None, dir.clone());
        handle.mark_queued();
        assert!(handle.start_inner().is_err());
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_offset_is_deterministic_and_spreads_bots() {
        // Same bot, same phase, every process run.
        assert_eq!(
            discovery_offset_secs("Tuesday", 15),
            discovery_offset_secs("Tuesday", 15)
        );
        // Offsets stay inside the FarmingDelay window.
        let names = ["Friday", "Main", "Monday", "Sunday", "Tuesday"];
        let offsets: Vec<u64> = names
            .iter()
            .map(|name| discovery_offset_secs(name, 15))
            .collect();
        assert!(offsets.iter().all(|offset| *offset < 15 * 60));
        // The five live bots do not share one phase: at least three
        // distinct offsets, so their scrapes start minutes apart.
        let distinct: std::collections::BTreeSet<u64> = offsets.into_iter().collect();
        assert!(
            distinct.len() >= 3,
            "bot discovery offsets must spread across the window: {distinct:?}"
        );
    }

    #[test]
    fn discovery_schedule_waits_interval_plus_offset_then_interval() {
        // First periodic discovery: interval + phase offset.
        let mut schedule = DiscoverySchedule::new("Tuesday", 15, 60);
        assert!(schedule.next_in_secs >= 60 * 60);
        assert!(schedule.next_in_secs < 75 * 60);
        assert!(!schedule.tick(59 * 60));
        assert!(schedule.tick(16 * 60));
        // After a rate-limited outcome the block interval applies
        // exactly; after a success the normal cadence returns.
        assert_eq!(schedule.note_result(60), 60);
        assert!(!schedule.tick(59 * 60));
        assert!(schedule.tick(60));
        assert_eq!(schedule.note_result(15), 15);
        assert!(!schedule.tick(14 * 60));
        assert!(schedule.tick(60));
        // A shorter interval than the FarmingDelay window (the
        // transient-failure retry after a logon discovery) takes
        // the phase offset modulo the interval, so the retry is
        // not delayed by a whole-window offset.
        let mut retry = DiscoverySchedule::new("Tuesday", 15, 5);
        assert!(retry.next_in_secs >= 5 * 60);
        assert!(retry.next_in_secs < 10 * 60);
        retry.reset(5);
        assert!(retry.next_in_secs >= 5 * 60);
        assert!(retry.next_in_secs < 10 * 60);
        // The normal interval keeps its full offset.
        retry.reset(15);
        assert_eq!(retry.next_in_secs, 15 * 60 + retry.offset_secs);
    }

    #[test]
    fn invalid_password_latches_auth_terminal_until_config_save_or_manual_start() {
        // A bot whose logon Steam rejects (the fake client rejects
        // an empty login like Steam rejects a bad password).
        let dir = std::env::temp_dir().join(format!(
            "xrfarm-auth-terminal-test-{}-Bad",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = xrf_config::BotConfig::default();
        cfg.enabled = true;
        let handle = BotHandle::fake_in("AuthTerminal".to_owned(), cfg, None, dir.clone());
        assert!(!handle.auth_terminal());
        assert!(handle.start_inner().is_err());
        assert!(handle.auth_terminal());
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        // An unrelated in-place save does NOT clear the latch.
        let mut unrelated = xrf_config::BotConfig::default();
        unrelated.enabled = true;
        unrelated.games_played_while_idle = vec![730];
        handle.apply_config(unrelated);
        assert!(handle.auth_terminal());
        // A credential-changing config save clears the latch (fixed
        // credentials may be in the saved config); automatic
        // retries may resume.
        let mut fixed = xrf_config::BotConfig::default();
        fixed.enabled = true;
        fixed.steam_login = Some("test".to_owned());
        handle.apply_config(fixed);
        assert!(!handle.auth_terminal());
        // Failing again re-latches; a manual Start then retries for
        // real and the success leaves the latch clear.
        let mut broken = xrf_config::BotConfig::default();
        broken.enabled = true;
        handle.apply_config(broken);
        assert!(handle.start_inner().is_err());
        assert!(handle.auth_terminal());
        let mut fixed = xrf_config::BotConfig::default();
        fixed.enabled = true;
        fixed.steam_login = Some("test".to_owned());
        // Fix the login behind the handle back so only the manual
        // Start path can clear the latch in this step.
        match &handle.inner {
            super::Inner::Fake(bot) => bot.lock_recover().config = fixed,
            #[cfg(feature = "steamkit")]
            super::Inner::Live(bot) => bot.lock_recover().config = fixed,
        }
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        assert!(!handle.auth_terminal());
        let _ = handle.stop_inner();
        handle.kill_loop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handle_drop_does_not_leak_through_a_self_cycle() {
        let (handle, dir) = temp_handle("NoCycle");
        let weak = Arc::downgrade(&handle);
        drop(handle);
        assert!(
            weak.upgrade().is_none(),
            "handle leaked through a self-reference cycle"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peer_lookup_returns_current_handle_not_retired_predecessor() {
        let (old, dir1) = temp_handle("PeerOld");
        old.start_by_user().unwrap();
        let steam_id = old.steam_id().unwrap();
        crate::register_peer(&old);
        let (new, dir2) = temp_handle("PeerNew");
        new.start_by_user().unwrap();
        crate::register_peer(&new);
        old.retire();
        let found = crate::peer_handle(steam_id).expect("a current peer must be found");
        assert!(
            Arc::ptr_eq(&found, &new),
            "peer lookup returned the retired predecessor"
        );
        let _ = old.stop_inner();
        old.kill_loop();
        let _ = new.stop_inner();
        new.kill_loop();
        new.retire();
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn mark_queued_does_not_overwrite_starting_or_running() {
        let (handle, dir) = temp_handle("QueuedGuard");
        handle.begin_lifecycle(LifecycleState::Starting);
        handle.mark_queued();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Starting);
        handle.start_by_user().unwrap();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Running);
        handle.mark_queued();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Running);
        handle.stop_by_user().unwrap();
        handle.mark_queued();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Queued);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit8_mafile_secret_validated_at_arm_time() {
        assert!(!crate::mafile_secret_valid("!!!not-base64!!!"));
        assert!(!crate::mafile_secret_valid(""));
        // "secret" base64, as in the maFile fixtures.
        assert!(crate::mafile_secret_valid("c2VjcmV0"));
    }

    #[test]
    fn audit8_trade_security_snapshot_detects_mid_round_changes() {
        let (handle, dir) = temp_handle("TradeSnap");
        // Unique partner ID no other test uses as owner/bot, so
        // parallel tests mutating the global owner/registry cannot
        // change this partner's access level mid-test.
        let partner = 76_561_199_999_999_991u64;
        let (before, context) = handle.trade_security_snapshot(partner);
        assert!(!context.partner_blacklisted);
        let (again, _) = handle.trade_security_snapshot(partner);
        // Compare only the bot-local inputs, not full snapshot
        // equality: the snapshot also carries global registries
        // (live bot IDs, owner, hold limit) that parallel tests
        // legitimately mutate between the two calls, which made
        // this assertion flaky in CI.
        assert_eq!(before.bot_behaviour, again.bot_behaviour);
        assert_eq!(before.trading_preferences, again.trading_preferences);
        assert_eq!(before.matchable_types, again.matchable_types);
        assert_eq!(
            before.trading_blacklist.contains(&partner),
            again.trading_blacklist.contains(&partner),
            "unchanged inputs snapshot equal"
        );
        // Blacklist the partner mid-round: the recheck differs.
        let mut db = handle.load_db();
        db.trading_blacklist_steam_ids.insert(partner);
        handle.save_db(&db).unwrap();
        let (after, context) = handle.trade_security_snapshot(partner);
        assert_ne!(
            before.trading_blacklist.contains(&partner),
            after.trading_blacklist.contains(&partner)
        );
        assert!(context.partner_blacklisted);
        // Preference change also differs.
        let mut cfg = handle.config_snapshot();
        cfg.trading_preferences ^= xrf_config::e_trading_preferences::ACCEPT_DONATIONS;
        handle.apply_config(cfg);
        let (after2, _) = handle.trade_security_snapshot(partner);
        assert_ne!(after.trading_preferences, after2.trading_preferences);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit8_token_persist_never_overwrites_newer_pair() {
        let old = ("r1".to_owned(), "a1".to_owned());
        let new = ("r2".to_owned(), "a2".to_owned());
        // Stale snapshot, newer pair already persisted/current.
        assert!(!BotHandle::token_persist_decision(
            &old,
            Some(&new),
            Some(&new)
        ));
        // Snapshot still current and not persisted: write.
        assert!(BotHandle::token_persist_decision(
            &new,
            Some(&old),
            Some(&new)
        ));
        assert!(BotHandle::token_persist_decision(&new, None, Some(&new)));
        // Already persisted / no current pair: skip.
        assert!(!BotHandle::token_persist_decision(
            &new,
            Some(&new),
            Some(&new)
        ));
        assert!(!BotHandle::token_persist_decision(&new, None, None));
    }

    #[test]
    fn audit8_stop_timeout_signals_cancel_and_returns_promptly() {
        let (handle, dir) = temp_handle("StopTimeout");
        // Simulate an in-flight start holding the op lock.
        let op_guard = handle.op_lock.lock();
        let started = std::time::Instant::now();
        let outcome = handle.stop_inner_timeout(std::time::Duration::from_millis(100));
        assert!(outcome.is_none(), "stop must not hang behind the start");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        assert!(
            handle.core_cancel.load(std::sync::atomic::Ordering::SeqCst),
            "cancellation must be signalled to the in-flight start"
        );
        drop(op_guard);
        // Once the start concludes, the stop completes normally.
        handle.stop_inner().unwrap();
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn background_start_does_not_override_immediate_user_stop() {
        let (handle, dir) = temp_handle("BgStopRace");
        // Hold the op lock so the spawned background start is still
        // pending when the user Stop lands.
        let op_guard = handle.op_lock.lock();
        handle.spawn_background_start();
        let stopper = handle.clone();
        let stop_thread = std::thread::spawn(move || stopper.stop_by_user());
        // Let the stop record its intent (marker + epoch) while it
        // waits for the op lock, then release both racers.
        std::thread::sleep(std::time::Duration::from_millis(200));
        drop(op_guard);
        stop_thread.join().unwrap().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            !handle.is_running(),
            "background start overrode the user Stop"
        );
        assert!(handle.is_stopped_by_user());
        assert_eq!(handle.lifecycle_state(), LifecycleState::Stopped);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_bot_enabled_in_place_starts() {
        let dir = std::env::temp_dir().join(format!(
            "xrfarm-enable-in-place-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = xrf_config::BotConfig::default();
        cfg.steam_login = Some("test".to_owned());
        let handle = BotHandle::fake_in("EnableInPlace".to_owned(), cfg, None, dir.clone());
        assert!(handle.start_inner().is_err(), "disabled bot must not start");
        let mut enabled = handle.config_snapshot();
        enabled.enabled = true;
        handle.apply_config(enabled);
        handle.start_inner().unwrap();
        assert!(handle.is_running());
        let _ = handle.stop_inner();
        handle.kill_loop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_bot_config_is_skipped_healthy_bots_load() {
        let dir =
            std::env::temp_dir().join(format!("xrfarm-load-bots-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("Good.json"),
            r#"{ "Enabled": true, "SteamLogin": "good" }"#,
        )
        .unwrap();
        std::fs::write(dir.join("Broken.json"), "{ not json").unwrap();
        std::fs::write(dir.join("XRF.json"), r#"{ "IPCPassword": "placeholder" }"#).unwrap();
        std::fs::write(dir.join("AppID.json"), "{}").unwrap();
        std::fs::write(
            dir.join("storage.json"),
            r#"{ "xrfui-settings": { "darkMode": true } }"#,
        )
        .unwrap();
        let bots = crate::load_bots(&dir);
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].0, "Good");
        // The corrupt file is left untouched for manual repair.
        assert_eq!(
            std::fs::read_to_string(dir.join("Broken.json")).unwrap(),
            "{ not json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_storage_migrates_out_of_bot_namespace() {
        let dir =
            std::env::temp_dir().join(format!("xrfarm-panel-storage-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("storage.json"),
            r##"{ "xrfui-settings": { "accent": "#3b82f6" } }"##,
        )
        .unwrap();
        let path = crate::panel_storage_path(&dir);
        assert_eq!(path, dir.join("panel").join("storage.json"));
        assert!(!dir.join("storage.json").exists());
        assert!(std::fs::read_to_string(&path).unwrap().contains("#3b82f6"));
        // Second start: new file wins, legacy orphan removed.
        std::fs::write(dir.join("storage.json"), "{}").unwrap();
        assert_eq!(crate::panel_storage_path(&dir), path);
        assert!(!dir.join("storage.json").exists());
        assert!(std::fs::read_to_string(&path).unwrap().contains("#3b82f6"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_bot_database_is_never_overwritten() {
        let (handle, dir) = temp_handle("CorruptDb");
        std::fs::write(dir.join("CorruptDb.db"), "{ not json").unwrap();
        let db = handle.load_db();
        assert!(handle.save_db(&db).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("CorruptDb.db")).unwrap(),
            "{ not json"
        );
        // A retired handle refuses database saves outright, so it
        // cannot recreate files after delete-then-recreate.
        std::fs::remove_file(dir.join("CorruptDb.db")).unwrap();
        handle.retire();
        assert!(handle.save_db(&db).is_err());
        assert!(!dir.join("CorruptDb.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_schedule_resets_after_manual_restart() {
        let (handle, dir) = temp_handle("DiscoveryReset");
        handle.start_by_user().unwrap();
        // Simulate a nearly-due schedule left over from before a
        // stop, then a manual restart resetting it.
        {
            let mut schedule = handle.discovery_schedule.lock_recover();
            let schedule = schedule.as_mut().expect("schedule armed at start");
            schedule.next_in_secs = 30;
        }
        handle.stop_by_user().unwrap();
        handle.start_by_user().unwrap();
        let next = handle
            .discovery_schedule
            .lock_recover()
            .map(|schedule| schedule.next_in_secs)
            .unwrap();
        // The fake logon discovery fails ordinarily, so the full
        // interval the outcome dictates is the sooner transient
        // retry (5 minutes plus the phase offset within it) — not
        // the nearly-due 30 s leftover, and not a full FarmingDelay.
        assert!(
            (5 * 60..10 * 60).contains(&next),
            "periodic discovery must wait the full outcome interval after a restart, got {next}s"
        );
        handle.stop_by_user().unwrap();
        handle.kill_loop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ipc_bots(dir: PathBuf, handles: Vec<Arc<BotHandle>>) -> crate::IpcBots {
        crate::IpcBots {
            handles: Arc::new(std::sync::Mutex::new(handles)),
            config_dir: dir,
            live: false,
            guard_code: None,
            global_config: std::sync::Mutex::new(serde_json::json!({})),
            global_config_lock: std::sync::Mutex::new(()),
            process_start_time: String::new(),
            farming_settings: std::sync::Mutex::new(crate::GlobalFarmingSettings {
                global_blacklist: std::collections::BTreeSet::new(),
                max_farming_time: 10,
                farming_delay: 15,
                min_farming_delay_after_block: 60,
                steam_protocols: 7,
                connection_timeout: 90,
            }),
        }
    }

    #[test]
    fn audit8_global_config_live_applies_farming_and_trade_hold() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("GlobalLive");
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        let before_hold = *crate::MAX_TRADE_HOLD_DURATION.lock_recover();
        let result = ipc.update_global_config(serde_json::json!({
            "Blacklist": [730, 570],
            "MaxFarmingTime": 3,
            "FarmingDelay": 42,
            "MinFarmingDelayAfterBlock": 77,
            "MaxTradeHoldDuration": 2,
            "SteamOwnerID": 76561198000000001u64
        }));
        assert!(result.is_ok(), "{result:?}");
        // Existing handle reconfigured live.
        assert_eq!(handle.farming_delay_minutes(), 42);
        assert_eq!(handle.min_farming_delay_after_block_minutes(), 77);
        assert_eq!(
            *handle.global_blacklist.lock_recover(),
            std::collections::BTreeSet::from([570, 730])
        );
        assert_eq!(*crate::MAX_TRADE_HOLD_DURATION.lock_recover(), 2);
        assert_eq!(*crate::STEAM_OWNER_ID.lock_recover(), 76561198000000001u64);
        // Future handles inherit the new settings.
        let future = ipc.make_handle("FutureBot", xrf_config::BotConfig::default());
        assert_eq!(future.farming_delay_minutes(), 42);
        *crate::MAX_TRADE_HOLD_DURATION.lock_recover() = before_hold;
        *crate::STEAM_OWNER_ID.lock_recover() = 0;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit8_corrupt_config_files_survive_failed_upsert() {
        use xrf_ipc::BotApi as _;
        // A corrupt config never loaded (no handle), with
        // pre-existing tokens/db/maFile beside it. Saving the bot
        // again must not classify it as brand-new: the creation
        // gate rollback would delete those files on logon failure.
        let dir =
            std::env::temp_dir().join(format!("xrfarm-audit8-rollback-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("CorruptBot.json"), "{not json").unwrap();
        std::fs::write(dir.join("CorruptBot.tokens.json"), "{}").unwrap();
        std::fs::write(dir.join("CorruptBot.db"), "{}").unwrap();
        std::fs::write(dir.join("CorruptBot.maFile"), "{}").unwrap();
        assert!(crate::bot_files_preexist(&dir, "CorruptBot"));
        assert!(crate::bot_files_preexist(&dir, "corruptbot"));
        assert!(!crate::bot_files_preexist(&dir, "FreshBot"));
        let ipc = ipc_bots(dir.clone(), Vec::new());
        // Enabled with no login: the (fake) logon fails. A gated
        // creation would roll back and delete every file; the
        // existing-bot background path keeps them.
        let result = ipc.upsert_bot(
            "CorruptBot",
            serde_json::json!({ "Enabled": true, "SteamLogin": null }),
        );
        assert!(result.is_ok(), "{result:?}");
        std::thread::sleep(std::time::Duration::from_millis(500));
        for suffix in ["json", "tokens.json", "db", "maFile"] {
            assert!(
                dir.join(format!("CorruptBot.{suffix}")).exists(),
                "CorruptBot.{suffix} was deleted by rollback"
            );
        }
        assert!(ipc.find("CorruptBot").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_carries_auth_terminal_latch() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("RenameLatch");
        std::fs::write(
            dir.join("RenameLatch.json"),
            r#"{ "Enabled": false, "SteamLogin": "test" }"#,
        )
        .unwrap();
        handle
            .auth_terminal
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        ipc.rename_bot("RenameLatch", "RenamedLatch").unwrap();
        let renamed = ipc.find("RenamedLatch").expect("renamed bot registered");
        assert!(
            renamed.auth_terminal(),
            "rename cleared the InvalidPassword latch"
        );
        assert!(handle.is_retired());
        assert!(dir.join("RenamedLatch.json").exists());
        assert!(!dir.join("RenameLatch.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_name_validation_reserves_route_and_separator_names() {
        use crate::valid_bot_name;
        for ok in ["Friday", "Bot 1", "bot-2", "NewBot", "xrf2"] {
            assert!(valid_bot_name(ok), "{ok} should be valid");
        }
        for bad in [
            "",
            " ",
            " new",
            "new",
            "NEW",
            "XRF",
            "xrf",
            "@ALL",
            "!status",
            "a/b",
            "a\\b",
            "a,b",
            ".",
            "..",
            "bot.",
            "foo.tokens",
            ".hidden",
            "a.b",
            "a:b",
            "a|b",
            // Route-breaking characters, rejected server-side.
            "bot#1",
            "bot%20",
            "bot;param",
            "#bot",
            "%",
            ";",
        ] {
            assert!(!valid_bot_name(bad), "{bad:?} should be invalid");
        }
        assert!(!valid_bot_name(&"a".repeat(65)));
    }

    #[test]
    fn replacement_save_carries_latch_without_credential_change() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("ReplaceLatch");
        handle
            .auth_terminal
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        // Session-field change (proxy) with the same credentials:
        // the handle is replaced, the latch must carry over.
        ipc.upsert_bot(
            "ReplaceLatch",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": "test",
                "WebProxy": "http://127.0.0.1:8080"
            }),
        )
        .unwrap();
        let replaced = ipc.find("ReplaceLatch").expect("bot still registered");
        assert!(
            !Arc::ptr_eq(&replaced, &handle),
            "handle should have been replaced"
        );
        assert!(replaced.auth_terminal(), "replacement cleared the latch");
        assert!(handle.is_retired());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_quiesces_an_in_flight_start() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("RenameQuiesce");
        std::fs::write(
            dir.join("RenameQuiesce.json"),
            r#"{ "Enabled": false, "SteamLogin": "test" }"#,
        )
        .unwrap();
        let ipc = std::sync::Arc::new(ipc_bots(dir.clone(), vec![handle.clone()]));
        // Simulate an in-flight start holding the op lock: the
        // rename must wait for it instead of moving files under it.
        let op_guard = handle.op_lock.lock();
        let (tx, rx) = std::sync::mpsc::channel();
        let rename_ipc = ipc.clone();
        std::thread::spawn(move || {
            let _ = tx.send(rename_ipc.rename_bot("RenameQuiesce", "RenamedQuiesce"));
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "rename completed while a start was still in flight"
        );
        drop(op_guard);
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert!(handle.is_retired());
        assert!(ipc.find("RenamedQuiesce").is_some());
        assert!(dir.join("RenamedQuiesce.json").exists());
        assert!(!dir.join("RenameQuiesce.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn case_only_rename_moves_files_and_registration() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("CaseBot");
        std::fs::write(
            dir.join("CaseBot.json"),
            r#"{ "Enabled": false, "SteamLogin": "test" }"#,
        )
        .unwrap();
        std::fs::write(dir.join("CaseBot.db"), "{}").unwrap();
        std::fs::write(dir.join("CaseBot.maFile"), "{}").unwrap();
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        ipc.rename_bot("CaseBot", "casebot").unwrap();
        assert!(ipc.find("casebot").is_some());
        assert!(handle.is_retired());
        assert!(dir.join("casebot.json").exists());
        assert!(!dir.join("CaseBot.json").exists());
        assert!(dir.join("casebot.db").exists());
        assert!(dir.join("casebot.maFile").exists());
        // Exact same name is an honest error, not a silent no-op.
        assert!(ipc.rename_bot("casebot", "casebot").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_refuses_guard_parked_bot_without_touching_it() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("GuardBot");
        std::fs::write(
            dir.join("GuardBot.json"),
            r#"{ "Enabled": false, "SteamLogin": "test" }"#,
        )
        .unwrap();
        // Simulate a logon parked at a Steam Guard wait.
        *handle.awaiting_probe.lock_recover() = Some(Arc::new(std::sync::atomic::AtomicU8::new(6)));
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        let started = std::time::Instant::now();
        let err = ipc.rename_bot("GuardBot", "RenamedGuard").unwrap_err();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "rename stalled"
        );
        assert!(err.contains("Steam Guard"), "{err}");
        // Nothing retired, moved or re-registered.
        assert!(!handle.is_retired());
        assert!(ipc.find("GuardBot").is_some());
        assert!(ipc.find("RenamedGuard").is_none());
        assert!(dir.join("GuardBot.json").exists());
        assert!(!dir.join("RenamedGuard.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_proxy_save_is_a_visible_error_and_writes_nothing() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("ProxyBot");
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        let err = ipc
            .upsert_bot(
                "ProxyBot",
                serde_json::json!({
                    "Enabled": false,
                    "SteamLogin": "test",
                    "SteamPassword": "test",
                    "WebProxy": "not a proxy"
                }),
            )
            .unwrap_err();
        assert!(err.contains("Invalid WebProxy"), "{err}");
        assert!(
            !dir.join("ProxyBot.json").exists(),
            "invalid config was written"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn route_char_names_rejected_for_creation_but_grandfathered() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("Old#Bot");
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        // Creation under a route-breaking name is refused.
        for name in ["New#Bot", "New%Bot", "New;Bot"] {
            assert!(
                ipc.upsert_bot(
                    name,
                    serde_json::json!({ "Enabled": false, "SteamLogin": "test" })
                )
                .is_err(),
                "{name}"
            );
        }
        // The existing grandfathered bot still saves.
        ipc.upsert_bot(
            "Old#Bot",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": "test"
            }),
        )
        .unwrap();
        assert!(dir.join("Old#Bot.json").exists());
        // And its case-only rename stays allowed.
        ipc.rename_bot("Old#Bot", "old#bot").unwrap();
        assert!(dir.join("old#bot.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recreated_bot_waits_for_retired_predecessor_to_settle() {
        let (old, dir1) = temp_handle("RecreateWait");
        old.retire();
        // Simulate the predecessor stop still being in flight.
        old.op_stopped
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let (new, dir2) = temp_handle("RecreateWait");
        let starter = new.clone();
        let start_thread = std::thread::spawn(move || starter.start_inner());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(
            !new.is_running(),
            "recreated bot logged on before predecessor settled"
        );
        old.op_stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        start_thread.join().unwrap().unwrap();
        assert!(new.is_running());
        let _ = new.stop_inner();
        new.kill_loop();
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn global_config_save_rejects_invalid_password_format() {
        use xrf_ipc::BotApi as _;
        let dir =
            std::env::temp_dir().join(format!("xrfarm-global-format-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        let result = ipc.update_global_config(serde_json::json!({
            "IPCPassword": "placeholder",
            "IPCPasswordFormat": 3
        }));
        assert!(result.is_err());
        assert!(
            !dir.join("XRF.json").exists(),
            "invalid save must write nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn masked_bot_secrets_round_trip_without_leaking_or_clobbering() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("MaskBot");
        // Stored config with real secrets (plain format).
        std::fs::write(
            dir.join("MaskBot.json"),
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": "real-password",
                "SteamParentalCode": "1234",
                "SteamTradeToken": "token-abc",
                "WebProxyPassword": "proxy-pw"
            })
            .to_string(),
        )
        .unwrap();
        // Details expose only the mask.
        let details = handle.details();
        let text = details.to_string();
        assert!(!text.contains("real-password"), "{text}");
        assert!(!text.contains("token-abc"), "{text}");
        assert!(text.contains(crate::MASKED_SECRET), "{text}");
        // Saving the masked model back preserves every secret and
        // applies in place (no session change).
        let ipc = ipc_bots(dir.clone(), vec![handle.clone()]);
        ipc.upsert_bot(
            "MaskBot",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": crate::MASKED_SECRET,
                "SteamParentalCode": crate::MASKED_SECRET,
                "SteamTradeToken": crate::MASKED_SECRET,
                "WebProxyPassword": crate::MASKED_SECRET
            }),
        )
        .unwrap();
        let saved = std::fs::read_to_string(dir.join("MaskBot.json")).unwrap();
        assert!(saved.contains("real-password"), "{saved}");
        assert!(saved.contains("token-abc"), "{saved}");
        assert!(!saved.contains(crate::MASKED_SECRET), "{saved}");
        // Copy under a new name with the same login carries secrets.
        ipc.upsert_bot(
            "MaskCopy",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": crate::MASKED_SECRET
            }),
        )
        .unwrap();
        let copied = std::fs::read_to_string(dir.join("MaskCopy.json")).unwrap();
        assert!(copied.contains("real-password"), "{copied}");
        // A mask with no source is refused, nothing written.
        let result = ipc.upsert_bot(
            "MaskOrphan",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "nobody-else",
                "SteamPassword": crate::MASKED_SECRET
            }),
        );
        assert!(result.is_err());
        assert!(!dir.join("MaskOrphan.json").exists());
        // Explicit empty clears, prior semantics.
        ipc.upsert_bot(
            "MaskBot",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": ""
            }),
        )
        .unwrap();
        let cleared = std::fs::read_to_string(dir.join("MaskBot.json")).unwrap();
        assert!(!cleared.contains("real-password"), "{cleared}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn masked_global_secrets_keep_stored_form() {
        use xrf_ipc::BotApi as _;
        let dir =
            std::env::temp_dir().join(format!("xrfarm-global-mask-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "panel-pw",
            "IPCPasswordFormat": 2,
            "WebProxyPassword": "proxy-pw"
        }))
        .unwrap();
        let stored_before = std::fs::read_to_string(dir.join("XRF.json")).unwrap();
        assert!(!stored_before.contains("panel-pw"), "stored form is hashed");
        // GET masks both secrets.
        let shown = ipc.global_config().unwrap();
        assert_eq!(shown["IPCPassword"], crate::MASKED_SECRET);
        assert_eq!(shown["WebProxyPassword"], crate::MASKED_SECRET);
        // Masked save keeps the exact stored hash (no hash-of-hash).
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": crate::MASKED_SECRET,
            "IPCPasswordFormat": 2,
            "WebProxyPassword": crate::MASKED_SECRET
        }))
        .unwrap();
        let stored_after = std::fs::read_to_string(dir.join("XRF.json")).unwrap();
        let before: serde_json::Value = serde_json::from_str(&stored_before).unwrap();
        let after: serde_json::Value = serde_json::from_str(&stored_after).unwrap();
        assert_eq!(before["IPCPassword"], after["IPCPassword"]);
        assert_eq!(after["WebProxyPassword"], "proxy-pw");
        // Mask + format change is refused.
        assert!(ipc
            .update_global_config(serde_json::json!({
                "IPCPassword": crate::MASKED_SECRET,
                "IPCPasswordFormat": 1
            }))
            .is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn duplicate_enabled_steam_login_is_refused() {
        use xrf_ipc::BotApi as _;
        let dir = std::env::temp_dir().join(format!(
            "xrfarm-duplicate-login-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("First.json"),
            r#"{ "Enabled": true, "SteamLogin": "shared_account" }"#,
        )
        .unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        // Enabling a second bot on the same account (any casing)
        // is refused and writes nothing.
        let result = ipc.upsert_bot(
            "Second",
            serde_json::json!({
                "Enabled": true,
                "SteamLogin": "SHARED_ACCOUNT",
                "SteamPassword": "pw"
            }),
        );
        assert!(result.is_err(), "{result:?}");
        assert!(!dir.join("Second.json").exists());
        // A disabled copy may park the login until it is edited.
        ipc.upsert_bot(
            "Second",
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "shared_account",
                "SteamPassword": "pw"
            }),
        )
        .unwrap();
        assert!(dir.join("Second.json").exists());
        // Enabling that copy without changing the login is refused
        // and the stored config stays disabled.
        let result = ipc.upsert_bot(
            "Second",
            serde_json::json!({
                "Enabled": true,
                "SteamLogin": "shared_account",
                "SteamPassword": "pw"
            }),
        );
        assert!(result.is_err(), "{result:?}");
        let stored = std::fs::read_to_string(dir.join("Second.json")).unwrap();
        assert!(stored.contains("\"Enabled\": false"), "{stored}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn posted_internal_flag_cannot_store_plain_ipc_password() {
        use xrf_ipc::BotApi as _;
        // Audit-4 lockout: posting the internal stored-form flag
        // with a plain password and a hashed format used to store
        // the password unhashed, after which nothing could verify.
        let dir =
            std::env::temp_dir().join(format!("xrfarm-global-flag-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "panel-pw",
            "IPCPasswordFormat": 2,
            "__xrf_ipc_password_stored_form": true
        }))
        .unwrap();
        let stored = std::fs::read_to_string(dir.join("XRF.json")).unwrap();
        assert!(!stored.contains("panel-pw"), "stored plain: {stored}");
        assert!(!stored.contains("__xrf"), "{stored}");
        let (password, format) = ipc.stored_ipc_password().unwrap();
        assert_eq!(format, 2);
        assert!(xrf_config::crypto::verify_hash(
            2,
            "panel-pw",
            password.as_deref().unwrap()
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encrypt_hash_commands_are_honest() {
        let (handle, dir) = temp_handle("CryptoCmd");
        let handles = vec![handle];
        let reply = crate::run_command(&handles, "hash PlainText abc").unwrap();
        assert!(reply.contains("abc"), "{reply}");
        let reply = crate::run_command(&handles, "encrypt AES secret-text").unwrap();
        assert!(!reply.contains("secret-text"), "{reply}");
        let reply = crate::run_command(&handles, "encrypt Bogus x").unwrap();
        assert!(reply.contains("Unknown encryption method"), "{reply}");
        let reply = crate::run_command(&handles, "hash SHA256 abc").unwrap();
        assert!(reply.contains("Unknown hashing method"), "{reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_token_only_presented_for_its_account() {
        // Bound token: only its own account (case-insensitive).
        assert!(crate::refresh_token_bound_to(
            Some("pemboy004"),
            Some("Pemboy004")
        ));
        assert!(!crate::refresh_token_bound_to(
            Some("pemboy004"),
            Some("other")
        ));
        assert!(!crate::refresh_token_bound_to(Some("pemboy004"), None));
        // Legacy unbound token: presented once, bound on success.
        assert!(crate::refresh_token_bound_to(None, Some("anyone")));
        // SteamID binding: JWT subject must match the bound ID.
        let token = "h.eyJzdWIiOiI3NjU2MTE5ODAwMDAwMDAwMSJ9.s";
        assert!(crate::refresh_token_steam_id_ok(
            Some(76561198000000001),
            token
        ));
        assert!(!crate::refresh_token_steam_id_ok(
            Some(76561198000000002),
            token
        ));
        assert!(!crate::refresh_token_steam_id_ok(
            Some(76561198000000001),
            "opaque"
        ));
        assert!(crate::refresh_token_steam_id_ok(None, "opaque"));
    }

    #[test]
    fn secret_casing_variants_rejected_and_masked() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("SecretCase");
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        let err = ipc
            .upsert_bot(
                "SecretCase",
                serde_json::json!({"Enabled": false, "steampassword": "hunter2"}),
            )
            .unwrap_err();
        assert!(err.contains("steampassword"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
        let mut value = serde_json::json!({
            "steampassword": "hunter2",
            "webproxy": "http://alice:s3cret@proxy.example:8080"
        });
        crate::mask_secret_fields(&mut value, crate::BOT_SECRET_FIELDS);
        assert_eq!(value["steampassword"], crate::MASKED_SECRET);
        assert!(!value["webproxy"].as_str().unwrap().contains("s3cret"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn upsert_case_variant_uses_canonical_name() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("FridayCase");
        std::fs::write(
            dir.join("FridayCase.json"),
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "test",
                "SteamPassword": "pw"
            })
            .to_string(),
        )
        .unwrap();
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        // Posted absent secret must preserve from FridayCase.json,
        // and no fridaycase.json fork may appear.
        ipc.upsert_bot(
            "fridaycase",
            serde_json::json!({"Enabled": false, "SteamLogin": "test"}),
        )
        .unwrap();
        assert!(!dir.join("fridaycase.json").exists());
        let stored: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("FridayCase.json")).unwrap())
                .unwrap();
        assert_eq!(stored["SteamPassword"], "pw");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit6_webproxy_userinfo_masked_and_restored() {
        let url = "http://alice:s3cret@proxy.example:8080";
        let masked = crate::mask_proxy_userinfo(url);
        assert_eq!(
            masked,
            format!("http://{}@proxy.example:8080", crate::MASKED_SECRET)
        );
        assert!(crate::proxy_userinfo_masked(&masked));
        assert_eq!(
            crate::restore_proxy_userinfo(&masked, Some(url)).as_deref(),
            Some(url)
        );
        // No userinfo: untouched; no stored userinfo: no restore.
        assert_eq!(
            crate::mask_proxy_userinfo("http://proxy.example:8080"),
            "http://proxy.example:8080"
        );
        assert_eq!(
            crate::restore_proxy_userinfo(&masked, Some("http://proxy.example:8080")),
            None
        );
        // Config output masking covers the WebProxy field itself.
        let mut value = serde_json::json!({"WebProxy": url});
        crate::mask_secret_fields(&mut value, crate::BOT_SECRET_FIELDS);
        assert_eq!(value["WebProxy"], masked);
    }

    #[test]
    fn audit6_bgr_queue_and_artwork_claim_are_bounded() {
        assert!(crate::validate_bgr_queue(&[("ABCDE-12345".into(), "Game".into())]).is_ok());
        assert!(crate::validate_bgr_queue(&[("".into(), "Game".into())]).is_err());
        assert!(crate::validate_bgr_queue(&[("k".repeat(129), "Game".into())]).is_err());
        let huge: Vec<(String, String)> = (0..=crate::MAX_BGR_QUEUE)
            .map(|i| (format!("key{i}"), "Game".into()))
            .collect();
        assert!(crate::validate_bgr_queue(&huge).is_err());

        let mut inflight = std::collections::HashSet::new();
        assert_eq!(
            crate::claim_image_fetches(&mut inflight, [1, 2, 3], 2),
            vec![1, 2]
        );
        // Already-claimed ids are skipped by the next caller.
        assert_eq!(
            crate::claim_image_fetches(&mut inflight, [1, 2, 3], 2),
            vec![3]
        );
    }

    #[test]
    fn background_redeemer_outcomes_and_queue_removal() {
        for details in [0, 9, 13, 14, 15] {
            assert_eq!(
                crate::bgr_outcome(Some(details), None),
                crate::BgrOutcome::Remove,
                "{details}"
            );
        }
        // Rate limit, unknown results and transport failures keep
        // the key queued and stop the batch.
        for details in [Some(53), Some(50), Some(-1), None] {
            assert_eq!(
                crate::bgr_outcome(details, None),
                crate::BgrOutcome::KeepAndStop,
                "{details:?}"
            );
        }
        // A redeemed wallet key dequeues even though its product
        // result (50) is not terminal on its own.
        assert_eq!(
            crate::bgr_outcome(Some(50), Some(crate::WalletOutcome::Redeemed)),
            crate::BgrOutcome::Remove
        );
        assert_eq!(
            crate::bgr_outcome(Some(14), Some(crate::WalletOutcome::Redeemed)),
            crate::BgrOutcome::Remove
        );
        // Not a wallet key + invalid product key: terminal.
        assert_eq!(
            crate::bgr_outcome(Some(14), Some(crate::WalletOutcome::NotWalletKey)),
            crate::BgrOutcome::Remove
        );
        // A transient wallet failure keeps a possible wallet key
        // queued instead of dropping it as an invalid game key.
        assert_eq!(
            crate::bgr_outcome(Some(14), Some(crate::WalletOutcome::Failed)),
            crate::BgrOutcome::KeepAndStop
        );
        assert_eq!(
            crate::bgr_outcome(Some(50), Some(crate::WalletOutcome::Failed)),
            crate::BgrOutcome::KeepAndStop
        );
        let mut queue = vec![
            ("KEY1".to_owned(), "A".to_owned()),
            ("KEY2".to_owned(), "B".to_owned()),
            ("KEY1".to_owned(), "A again".to_owned()),
        ];
        crate::bgr_remove_redeemed(&mut queue, &["KEY1".to_owned()]);
        // One occurrence removed; the duplicate and other keys stay.
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[0].0, "KEY2");
        assert_eq!(queue[1].0, "KEY1");
    }

    #[test]
    fn loot_transfer_variants_never_fake_plain_behavior() {
        let (handle, dir) = temp_handle("LootVariant");
        let handles = vec![handle];
        // Rarity form: clear not-supported, not plain loot.
        let reply = crate::run_command(&handles, "loot& LootVariant").unwrap();
        assert!(reply.contains("not supported"), "{reply}");
        let reply = crate::run_command(&handles, "transfer& LootVariant Other").unwrap();
        assert!(reply.contains("not supported"), "{reply}");
        // Filtered forms without AppIDs error instead of looting all.
        let reply = crate::run_command(&handles, "loot^ LootVariant").unwrap();
        assert!(
            reply.contains("needs at least one AppID") || reply.contains("master bot"),
            "{reply}"
        );
        // Malformed AppID errors.
        assert_eq!(
            crate::parse_app_id_args(Some(&"730,abc".to_owned())).unwrap_err(),
            "Invalid AppID: abc"
        );
        assert_eq!(
            crate::parse_app_id_args(Some(&"730, 570".to_owned())).unwrap(),
            vec![730, 570]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loot_transfer_require_master_per_source_bot() {
        use xrf_commands::access::{FAMILY_SHARING, MASTER, NONE, OPERATOR, OWNER};
        // LootDest is the master bot loot sends to (its SteamID is
        // the configured SteamOwnerID); LootAlpha/LootBeta are the
        // sources. The sources stay logged off, so an allowed source
        // answers "not logged on" instead of sending anything.
        let (dest, dir_dest) = temp_handle("LootDest");
        dest.start_by_user().unwrap();
        let (alpha, dir_alpha) = temp_handle("LootAlpha");
        let (beta, dir_beta) = temp_handle("LootBeta");
        let handles = vec![dest.clone(), alpha, beta];
        let previous_owner = {
            let mut owner = crate::STEAM_OWNER_ID.lock_recover();
            std::mem::replace(&mut *owner, dest.steam_id().unwrap())
        };
        let run = |current: usize, text: &str, receiving: u8, access_of: &dyn Fn(&str) -> u8| {
            crate::run_command_with_access(&handles, current, text, receiving, access_of).unwrap()
        };
        // Master on LootAlpha only (Operator on LootBeta), command
        // received by LootDest where the caller rates feedback.
        let master_alpha = |name: &str| match name {
            "LootAlpha" => MASTER,
            "LootDest" => FAMILY_SHARING,
            _ => OPERATOR,
        };
        let loot_xrf_master_alpha = run(0, "loot XRF", FAMILY_SHARING, &master_alpha);
        let loot_beta_master_alpha = run(0, "loot LootBeta", FAMILY_SHARING, &master_alpha);
        let transfer_xrf_master_alpha =
            run(0, "transfer XRF LootDest", FAMILY_SHARING, &master_alpha);
        let transfer_beta_master_alpha = run(
            0,
            "transfer LootBeta LootDest",
            FAMILY_SHARING,
            &master_alpha,
        );
        // Owner on the receiving bot carries over to every source,
        // even with no per-bot access recorded anywhere else; the
        // production Owner wrapper answers identically.
        let loot_xrf_owner = run(0, "loot XRF", OWNER, &|_| NONE);
        let loot_xrf_wrapper = crate::run_command(&handles, "loot XRF").unwrap();
        // Below Master on every source: all denied, nothing sent.
        let loot_xrf_operator = run(0, "loot XRF", OPERATOR, &|_| OPERATOR);
        // Master on the receiving bot alone does not carry over:
        // below Owner, each source bot is re-evaluated (proxy rule).
        let loot_xrf_master_dest_only = run(0, "loot XRF", MASTER, &|_| NONE);
        // Received by the mastered bot itself: it loots, the other
        // source is still denied.
        let loot_xrf_received_by_alpha = run(1, "loot XRF", MASTER, &|_| NONE);
        // Below FamilySharing on the receiving bot: total silence,
        // like the dispatcher, even if mastered elsewhere.
        let loot_xrf_stranger = run(0, "loot XRF", NONE, &|_| MASTER);
        // Comma targets fan out per bot with the same per-source
        // Master gate; unknown names answer bot-not-found in place
        // instead of the whole command silently doing nothing.
        let loot_comma_owner = crate::run_command(&handles, "loot LootAlpha,LootBeta").unwrap();
        let loot_comma_master_alpha =
            run(0, "loot LootAlpha,LootBeta", FAMILY_SHARING, &master_alpha);
        let loot_comma_unknown = crate::run_command(&handles, "loot LootAlpha,NoSuchBot").unwrap();
        let loot_unknown = crate::run_command(&handles, "loot NoSuchBot").unwrap();
        let transfer_comma_unknown =
            crate::run_command(&handles, "transfer NoSuchBot,LootBeta LootDest").unwrap();
        *crate::STEAM_OWNER_ID.lock_recover() = previous_owner;
        let allowed_alpha = "<LootAlpha> Bot is not logged on (no web session).";
        let allowed_beta = "<LootBeta> Bot is not logged on (no web session).";
        assert_eq!(
            loot_xrf_master_alpha,
            format!("{allowed_alpha}\n<LootBeta> Access denied!")
        );
        assert_eq!(loot_beta_master_alpha, "<LootBeta> Access denied!");
        assert_eq!(transfer_xrf_master_alpha, loot_xrf_master_alpha);
        assert_eq!(transfer_beta_master_alpha, "<LootBeta> Access denied!");
        assert_eq!(loot_xrf_owner, format!("{allowed_alpha}\n{allowed_beta}"));
        assert_eq!(loot_xrf_wrapper, loot_xrf_owner);
        assert_eq!(
            loot_xrf_operator,
            "<LootAlpha> Access denied!\n<LootBeta> Access denied!"
        );
        assert_eq!(loot_xrf_master_dest_only, loot_xrf_operator);
        assert_eq!(
            loot_xrf_received_by_alpha,
            format!("{allowed_alpha}\n<LootBeta> Access denied!")
        );
        assert_eq!(loot_xrf_stranger, "");
        assert_eq!(loot_comma_owner, format!("{allowed_alpha}\n{allowed_beta}"));
        assert_eq!(
            loot_comma_master_alpha,
            format!("{allowed_alpha}\n<LootBeta> Access denied!")
        );
        assert_eq!(
            loot_comma_unknown,
            format!("{allowed_alpha}\n<XRF> Couldn't find any bot named NoSuchBot!")
        );
        assert_eq!(loot_unknown, "<XRF> Couldn't find any bot named NoSuchBot!");
        assert_eq!(
            transfer_comma_unknown,
            format!("<XRF> Couldn't find any bot named NoSuchBot!\n{allowed_beta}")
        );
        let _ = dest.stop_inner();
        let _ = std::fs::remove_dir_all(&dir_dest);
        let _ = std::fs::remove_dir_all(&dir_alpha);
        let _ = std::fs::remove_dir_all(&dir_beta);
    }

    #[test]
    fn corrupt_bot_db_fails_closed_for_background_start() {
        let (handle, dir) = temp_handle("CorruptDb");
        std::fs::write(dir.join("CorruptDb.db"), "{not json").unwrap();
        assert!(handle.is_stopped_by_user(), "corrupt DB must fail closed");
        assert!(handle.start_background().is_none());
        assert!(!handle.is_running());
        // Explicit user Start records the marker in memory and runs.
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        assert!(!handle.is_stopped_by_user());
        // Corrupt file was not overwritten.
        assert_eq!(
            std::fs::read_to_string(dir.join("CorruptDb.db")).unwrap(),
            "{not json"
        );
        let _ = handle.stop_inner();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn epoch_guarded_background_stop_spares_newer_start() {
        let (handle, dir) = temp_handle("EpochStop");
        handle.start_by_user().unwrap();
        assert!(handle.is_running());
        let stale_epoch = handle.start_epoch.load(std::sync::atomic::Ordering::SeqCst);
        // A newer Start bumps the epoch; the old background stop
        // completion must not kill it.
        handle
            .start_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let reply = handle.stop_inner_epoch(stale_epoch).unwrap();
        assert!(reply.contains("superseded"), "{reply}");
        assert!(handle.is_running());
        let _ = handle.stop_inner();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn authenticator_remove_propagates_delete_failure() {
        let (handle, dir) = temp_handle("MaRemove");
        // A directory where the maFile should be: remove_file fails.
        std::fs::create_dir(dir.join("MaRemove.maFile")).unwrap();
        let result = handle.remove_authenticator();
        assert!(result.is_err(), "delete failure must surface: {result:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_details_merge_keeps_games_but_not_stopped_state() {
        let cached = serde_json::json!({
            "LifecycleState": "running",
            "GamesToFarm": [{"AppID": 730}],
            "RequiredInput": null,
        });
        let skeleton = serde_json::json!({
            "LifecycleState": "running",
            "GamesToFarm": [],
            "RequiredInput": "SteamGuard",
        });
        let merged = crate::merge_busy_details(cached.clone(), skeleton);
        assert_eq!(merged["GamesToFarm"][0]["AppID"], 730);
        assert_eq!(merged["RequiredInput"], "SteamGuard");
        let stopped = serde_json::json!({
            "LifecycleState": "stopped",
            "GamesToFarm": [],
        });
        let merged = crate::merge_busy_details(cached, stopped);
        assert_eq!(merged["LifecycleState"], "stopped");
        assert_eq!(merged["GamesToFarm"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn redeem_validate_never_queues_and_skip_initial_skips() {
        let (one, dir1) = temp_handle("RedeemOne");
        let (two, dir2) = temp_handle("RedeemTwo");
        let handles = vec![one.clone(), two.clone()];
        // V: format only, nothing queued on either bot.
        let reply =
            crate::run_command(&handles, "r^ RedeemOne V ABCDE-12345-FGHIJ,not-a-key").unwrap();
        assert!(reply.contains("valid key format"), "{reply}");
        assert!(reply.contains("invalid key format"), "{reply}");
        assert!(reply.contains("not redeemed"), "{reply}");
        assert_eq!(one.bgr_count(), 0);
        assert_eq!(two.bgr_count(), 0);
        // SI: the initial bot is skipped; the foreground form
        // refuses to queue on the offline candidate, and the
        // initial bot still gets nothing.
        let reply = crate::run_command(&handles, "r^ RedeemOne SI ABCDE-12345-FGHIJ").unwrap();
        assert!(reply.contains("RedeemTwo"), "{reply}");
        assert_eq!(one.bgr_count(), 0);
        assert_eq!(two.bgr_count(), 0);
        // The non-foreground candidate path queues on the other bot.
        let (_, text) = two.redeem_single("ABCDE-12345-FGHIJ", &[], false).unwrap();
        assert!(text.contains("background"), "{text}");
        assert_eq!(two.bgr_count(), 1);
        // SI with no other bot redeems nothing.
        let reply = crate::run_command(
            std::slice::from_ref(&one),
            "r^ RedeemOne SI ABCDE-12345-FGHIJ",
        )
        .unwrap();
        assert!(reply.contains("no other bot"), "{reply}");
        assert_eq!(one.bgr_count(), 0);
        let _ = std::fs::remove_dir_all(&dir1);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    #[test]
    fn image_misses_are_bounded() {
        let mut misses = std::collections::HashMap::new();
        for id in 0..5000u32 {
            crate::note_image_miss(&mut misses, id);
        }
        assert!(misses.len() <= 4096);
    }

    #[test]
    fn confirmation_policy_recheck_defers_only_partner_relevant_changes() {
        let accepted = crate::TradeSecuritySnapshot {
            bot_behaviour: 0,
            trading_preferences: 1,
            matchable_types: std::collections::BTreeSet::from([1]),
            owner: 111,
            all_bots: std::collections::BTreeSet::from([222]),
            trading_blacklist: std::collections::BTreeSet::new(),
            max_trade_hold_duration: 0,
            partner_access: 0,
        };
        assert!(crate::confirmation_policy_still_valid(
            &accepted, &accepted, 333
        ));
        // Unrelated blacklist / bot-registry churn does not strand it.
        let mut unrelated = accepted.clone();
        unrelated.trading_blacklist.insert(999);
        unrelated.all_bots.insert(888);
        assert!(crate::confirmation_policy_still_valid(
            &accepted, &unrelated, 333
        ));
        // Partner blacklisted after acceptance defers.
        let mut blacklisted = accepted.clone();
        blacklisted.trading_blacklist.insert(333);
        assert!(!crate::confirmation_policy_still_valid(
            &accepted,
            &blacklisted,
            333
        ));
        // Preference / access changes defer.
        let mut prefs = accepted.clone();
        prefs.trading_preferences = 0;
        assert!(!crate::confirmation_policy_still_valid(
            &accepted, &prefs, 333
        ));
        let mut access = accepted.clone();
        access.partner_access = 2;
        assert!(!crate::confirmation_policy_still_valid(
            &accepted, &access, 333
        ));
    }

    #[test]
    fn retired_handle_refuses_fanout_commands_and_recreates_no_db() {
        let (handle, dir) = temp_handle("RetiredFanout");
        handle.retire();
        assert!(handle.start_by_user().is_err());
        assert!(handle.stop_by_user().is_err());
        assert!(crate::CmdBotApi::pause(handle.as_ref(), false).is_err());
        assert!(crate::CmdBotApi::resume(handle.as_ref()).is_err());
        assert!(crate::CmdBotApi::two_factor_auth(handle.as_ref()).is_err());
        assert!(handle.handle_confirmations(true, None, None).is_err());
        assert!(
            !dir.join("RetiredFanout.db").exists(),
            "retired stop recreated the deleted bot db"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn superseded_stop_settles_stopping_lifecycle() {
        let (handle, dir) = temp_handle("SupersededStop");
        // Hold the op lock so the stop queues behind it, then
        // supersede its epoch (a newer start/stop arrived) and
        // release: the superseded stop must settle the
        // Stopping lifecycle it began, not strand it.
        let guard = handle.op_lock.lock();
        let stopper = handle.clone();
        let epoch = handle.start_epoch.load(std::sync::atomic::Ordering::SeqCst);
        let thread = std::thread::spawn(move || stopper.stop_inner_epoch(epoch));
        std::thread::sleep(std::time::Duration::from_millis(150));
        handle
            .start_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(guard);
        thread.join().unwrap().unwrap();
        assert_ne!(
            handle.lifecycle_state(),
            crate::LifecycleState::Stopping,
            "superseded stop stranded the lifecycle in Stopping"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_password_absent_preserves_empty_clears_format_change_needs_secret() {
        use xrf_ipc::BotApi as _;
        let dir =
            std::env::temp_dir().join(format!("xrfarm-ipc-clear-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "panel-pw",
            "IPCPasswordFormat": 2,
            "WebProxyPassword": "proxy-pw"
        }))
        .unwrap();
        let read = |dir: &PathBuf| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join("XRF.json")).unwrap()).unwrap()
        };
        let hash = read(&dir)["IPCPassword"].clone();
        assert!(xrf_config::crypto::verify_hash(
            2,
            "panel-pw",
            hash.as_str().unwrap()
        ));
        // Absent password + absent format preserves both.
        ipc.update_global_config(serde_json::json!({})).unwrap();
        assert_eq!(read(&dir)["IPCPassword"], hash);
        assert_eq!(read(&dir)["IPCPasswordFormat"], 2);
        assert_eq!(read(&dir)["WebProxyPassword"], "proxy-pw");
        // Null password preserves; format change without the
        // real secret is refused and writes nothing.
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": null,
            "IPCPasswordFormat": 2
        }))
        .unwrap();
        assert_eq!(read(&dir)["IPCPassword"], hash);
        assert!(ipc
            .update_global_config(serde_json::json!({
                "IPCPassword": null,
                "IPCPasswordFormat": 1
            }))
            .is_err());
        assert_eq!(read(&dir)["IPCPassword"], hash);
        assert_eq!(read(&dir)["IPCPasswordFormat"], 2);
        // Real secret + format change rehashes and verifies.
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "new-pw",
            "IPCPasswordFormat": 1
        }))
        .unwrap();
        let stored = read(&dir);
        assert!(xrf_config::crypto::verify_hash(
            1,
            "new-pw",
            stored["IPCPassword"].as_str().unwrap()
        ));
        // Explicit empty string clears (never hash("")).
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "",
            "IPCPasswordFormat": 1,
            "WebProxyPassword": ""
        }))
        .unwrap();
        let stored = read(&dir);
        assert!(stored["IPCPassword"].is_null(), "{stored}");
        assert!(stored["WebProxyPassword"].is_null(), "{stored}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Stored-value vectors for the test password (see the
    // xrf-config crypto tests): AES ciphertext / PBKDF2 hash under
    // the legacy default key, and the hash under the current key.
    const LEGACY_TEST_PLAIN: &str =
        "a2o41PuPdZNDLw9AT6dZt5pLVC23MN9O7NfKI4a0MWJgWWIAVGt3naYiIA0BhPel";
    const LEGACY_TEST_CIPHERTEXT: &str = "ee92dkQz+BjfUfPPHMXqrzLZeW9V0ClffMlqoYU/wNzG7B3vNfbGOujI9J8n5jWOdRp0+GmgdN9ZXhKthgY2NMNOUu1MjUOYXMolrRD+MtSIOt2DMRD6UhOMLnY3cwun";
    const LEGACY_TEST_HASH: &str = "WlS48GNrs1hAhcNHPfV09TPTLhf03gExb6zpaKiwX5A=";
    const NEW_TEST_HASH: &str = "ylXsi/HK7v64qZQQRM3NFtY6dlXw8TvaYs2TPfRZLOs=";

    fn legacy_bot_handle(name: &str, dir: &PathBuf) -> Arc<BotHandle> {
        let mut cfg = xrf_config::BotConfig::default();
        cfg.enabled = false;
        cfg.steam_login = Some("legacy_bot".to_owned());
        cfg.steam_password = Some(LEGACY_TEST_PLAIN.to_owned());
        cfg.password_format = xrf_config::e_crypto_method::AES;
        BotHandle::fake_in(name.to_owned(), cfg, None, dir.clone())
    }

    fn write_legacy_bot_file(dir: &PathBuf, name: &str) {
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "legacy_bot",
                "SteamPassword": LEGACY_TEST_CIPHERTEXT,
                "PasswordFormat": 1
            })
            .to_string(),
        )
        .unwrap();
    }

    fn stored_bot_password(dir: &PathBuf, name: &str) -> String {
        let value: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(format!("{name}.json"))).unwrap(),
        )
        .unwrap();
        value["SteamPassword"].as_str().unwrap().to_owned()
    }

    #[test]
    fn upsert_and_input_migrate_preserved_legacy_bot_password() {
        use xrf_ipc::BotApi as _;
        // A value that cannot migrate is written back exactly.
        assert_eq!(
            crate::migrated_preserved_password(
                xrf_config::e_crypto_method::AES,
                "!!!not-base64!!!".to_owned()
            ),
            "!!!not-base64!!!"
        );
        assert_eq!(
            crate::migrated_preserved_password(
                xrf_config::e_crypto_method::PLAIN_TEXT,
                LEGACY_TEST_CIPHERTEXT.to_owned()
            ),
            LEGACY_TEST_CIPHERTEXT
        );

        // Upsert with a masked (preserved) password rewrites the
        // legacy ciphertext under the current key, same plaintext.
        let dir =
            std::env::temp_dir().join(format!("xrfarm-upsert-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_legacy_bot_file(&dir, "LegacyBot");
        let handle = legacy_bot_handle("LegacyBot", &dir);
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        let body = serde_json::json!({
            "Enabled": false,
            "SteamLogin": "legacy_bot",
            "SteamPassword": crate::MASKED_SECRET,
            "PasswordFormat": 1
        });
        ipc.upsert_bot("LegacyBot", body.clone()).unwrap();
        let migrated = stored_bot_password(&dir, "LegacyBot");
        assert_ne!(migrated, LEGACY_TEST_CIPHERTEXT);
        assert_eq!(
            xrf_config::crypto::decrypt(xrf_config::e_crypto_method::AES, &migrated).as_deref(),
            Some(LEGACY_TEST_PLAIN)
        );
        assert_eq!(
            xrf_config::crypto::migrate_encrypted(xrf_config::e_crypto_method::AES, &migrated),
            None
        );
        // Idempotent: saving again preserves the migrated value
        // byte-for-byte, no re-encryption churn.
        let first = std::fs::read(dir.join("LegacyBot.json")).unwrap();
        ipc.upsert_bot("LegacyBot", body).unwrap();
        assert_eq!(std::fs::read(dir.join("LegacyBot.json")).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);

        // INPUT of an unrelated property (password unchanged) does
        // the same migration on its direct-JSON write path.
        let dir =
            std::env::temp_dir().join(format!("xrfarm-input-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_legacy_bot_file(&dir, "InputBot");
        let handle = legacy_bot_handle("InputBot", &dir);
        handle.input_property("SteamParentalCode", "1234").unwrap();
        let migrated = stored_bot_password(&dir, "InputBot");
        assert_ne!(migrated, LEGACY_TEST_CIPHERTEXT);
        assert_eq!(
            xrf_config::crypto::decrypt(xrf_config::e_crypto_method::AES, &migrated).as_deref(),
            Some(LEGACY_TEST_PLAIN)
        );
        // Idempotent, including INPUT of the same password value.
        handle
            .input_property("SteamPassword", LEGACY_TEST_PLAIN)
            .unwrap();
        assert_eq!(stored_bot_password(&dir, "InputBot"), migrated);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_bots_migrates_legacy_bot_password_at_startup() {
        let dir = std::env::temp_dir().join(format!(
            "xrfarm-startup-migrate-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("LegacyStart.json"),
            serde_json::json!({
                "Enabled": false,
                "SteamLogin": "legacy_bot",
                "SteamPassword": LEGACY_TEST_CIPHERTEXT,
                "PasswordFormat": 1,
                "SomeFutureField": 42
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("PlainStart.json"),
            r#"{ "Enabled": false, "SteamLogin": "plain_bot", "SteamPassword": "plain-pw", "PasswordFormat": 0 }"#,
        )
        .unwrap();
        std::fs::write(dir.join("BrokenStart.json"), "{ not json").unwrap();
        let plain_before = std::fs::read(dir.join("PlainStart.json")).unwrap();

        let bots = crate::load_bots(&dir);
        assert_eq!(bots.len(), 2);
        // Legacy file migrated in place, unknown fields preserved,
        // and the loaded config already carries the migrated value.
        let migrated = stored_bot_password(&dir, "LegacyStart");
        assert_ne!(migrated, LEGACY_TEST_CIPHERTEXT);
        assert_eq!(
            xrf_config::crypto::decrypt(xrf_config::e_crypto_method::AES, &migrated).as_deref(),
            Some(LEGACY_TEST_PLAIN)
        );
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("LegacyStart.json")).unwrap())
                .unwrap();
        assert_eq!(value["SomeFutureField"], 42);
        let loaded = bots.iter().find(|(name, _)| name == "LegacyStart").unwrap();
        assert_eq!(loaded.1.steam_password.as_deref(), Some(migrated.as_str()));
        // Plain-format and corrupt files are never touched.
        assert_eq!(
            std::fs::read(dir.join("PlainStart.json")).unwrap(),
            plain_before
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("BrokenStart.json")).unwrap(),
            "{ not json"
        );
        // Idempotent: a second startup rewrites nothing.
        let first = std::fs::read(dir.join("LegacyStart.json")).unwrap();
        let bots = crate::load_bots(&dir);
        assert_eq!(bots.len(), 2);
        assert_eq!(std::fs::read(dir.join("LegacyStart.json")).unwrap(), first);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_migrated_ipc_password_compare_and_swaps_xrf_json() {
        use xrf_ipc::BotApi as _;
        let dir =
            std::env::temp_dir().join(format!("xrfarm-ipc-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stored = serde_json::json!({
            "IPCPassword": LEGACY_TEST_HASH,
            "IPCPasswordFormat": 2,
            "MaxFarmingTime": 3,
            "SomeFutureField": "keep"
        });
        std::fs::write(dir.join("XRF.json"), stored.to_string()).unwrap();
        let ipc = ipc_bots(dir.clone(), Vec::new());
        *ipc.global_config.lock_recover() = stored;

        // Legacy hash migrates; format and every other field stay.
        assert!(ipc.persist_migrated_ipc_password(2, LEGACY_TEST_HASH, NEW_TEST_HASH));
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("XRF.json")).unwrap()).unwrap();
        assert_eq!(value["IPCPassword"], NEW_TEST_HASH);
        assert_eq!(value["IPCPasswordFormat"], 2);
        assert_eq!(value["MaxFarmingTime"], 3);
        assert_eq!(value["SomeFutureField"], "keep");
        assert_eq!(
            ipc.stored_ipc_password(),
            Some((Some(NEW_TEST_HASH.to_owned()), 2))
        );
        // The same password verifies against the migrated hash.
        assert!(xrf_config::crypto::verify_hash(
            2,
            LEGACY_TEST_PLAIN,
            NEW_TEST_HASH
        ));
        // Idempotent twin login: already migrated, no rewrite.
        let first = std::fs::read(dir.join("XRF.json")).unwrap();
        assert!(ipc.persist_migrated_ipc_password(2, LEGACY_TEST_HASH, NEW_TEST_HASH));
        assert_eq!(std::fs::read(dir.join("XRF.json")).unwrap(), first);
        // Stale/format-mismatched requests change nothing.
        assert!(!ipc.persist_migrated_ipc_password(2, LEGACY_TEST_HASH, "other-hash"));
        assert!(!ipc.persist_migrated_ipc_password(1, NEW_TEST_HASH, "other-hash"));
        assert_eq!(std::fs::read(dir.join("XRF.json")).unwrap(), first);

        // A real rotation wins: a late migration for the old hash
        // must not overwrite the rotated password.
        ipc.update_global_config(serde_json::json!({
            "IPCPassword": "rotated-pw",
            "IPCPasswordFormat": 2
        }))
        .unwrap();
        let rotated: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("XRF.json")).unwrap()).unwrap();
        assert!(!ipc.persist_migrated_ipc_password(2, LEGACY_TEST_HASH, NEW_TEST_HASH));
        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("XRF.json")).unwrap()).unwrap();
        assert_eq!(after["IPCPassword"], rotated["IPCPassword"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bot_password_format_change_validates_real_secret_and_clear_semantics() {
        use xrf_ipc::BotApi as _;
        let (handle, dir) = temp_handle("FormatBot");
        let ipc = ipc_bots(dir.clone(), vec![handle]);
        let save = |body: serde_json::Value| ipc.upsert_bot("FormatBot", body);
        let read = |dir: &PathBuf| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(dir.join("FormatBot.json")).unwrap())
                .unwrap()
        };
        save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": "real-pw",
            "SteamTradeToken": "token-1",
            "PasswordFormat": 0
        }))
        .unwrap();
        // Masked password cannot become an env reference.
        assert!(save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": crate::MASKED_SECRET,
            "PasswordFormat": 3
        }))
        .is_err());
        assert_eq!(read(&dir)["PasswordFormat"], 0);
        // Explicit reference to a missing env var is refused.
        assert!(save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": "XRF_TEST_MISSING_ENV_VAR_9F3K",
            "PasswordFormat": 3
        }))
        .is_err());
        assert_eq!(read(&dir)["PasswordFormat"], 0);
        // Explicit reference that resolves: file keeps the
        // reference, never the secret.
        std::env::set_var("XRF_TEST_BOT_PW_9F3K", "env-secret");
        save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": "XRF_TEST_BOT_PW_9F3K",
            "PasswordFormat": 3
        }))
        .unwrap();
        let stored = read(&dir);
        assert_eq!(stored["SteamPassword"], "XRF_TEST_BOT_PW_9F3K");
        assert_eq!(stored["PasswordFormat"], 3);
        // Absent secrets preserve (trade token survives the
        // format saves above, which never posted it).
        assert_eq!(stored["SteamTradeToken"], "token-1");
        // Masked + same format preserves the reference.
        save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": crate::MASKED_SECRET,
            "PasswordFormat": 3
        }))
        .unwrap();
        assert_eq!(read(&dir)["SteamPassword"], "XRF_TEST_BOT_PW_9F3K");
        // Explicit empty clears password and token.
        save(serde_json::json!({
            "Enabled": false,
            "SteamLogin": "test",
            "SteamPassword": "",
            "SteamTradeToken": "",
            "PasswordFormat": 0
        }))
        .unwrap();
        let stored = read(&dir);
        assert!(stored["SteamPassword"].is_null(), "{stored}");
        assert!(stored["SteamTradeToken"].is_null(), "{stored}");
        std::env::remove_var("XRF_TEST_BOT_PW_9F3K");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_sequences_are_strictly_increasing_under_concurrency() {
        let marker = format!("seq-race-marker-{}", std::process::id());
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let marker = marker.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        crate::elog(xrf_steam::LogLevel::Info, &format!("{marker} {t} {i}"));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let buffer = crate::LOG_BUFFER.lock_recover();
        let seqs: Vec<u64> = buffer
            .iter()
            .filter(|e| e.2.contains(&marker))
            .map(|e| e.0)
            .collect();
        assert_eq!(seqs.len(), 400);
        assert!(
            seqs.windows(2).all(|w| w[0] < w[1]),
            "log buffer sequences out of order"
        );
    }

    #[test]
    fn ensure_config_dir_creates_missing_directory() {
        let dir =
            std::env::temp_dir().join(format!("xrfarm-config-dir-test-{}", std::process::id()));
        let nested = dir.join("config");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!nested.exists());
        ensure_config_dir(&nested).unwrap();
        assert!(nested.is_dir());
        // Idempotent on an existing directory.
        ensure_config_dir(&nested).unwrap();
        assert!(nested.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod audit3_tests {
    #[test]
    fn dedup_and_reserved_names() {
        assert_eq!(super::dedup_order(&[3, 1, 3, 2, 1]), vec![3, 1, 2]);
        for name in [
            "CON", "con", "PRN", "AUX", "NUL", "COM1", "lpt9", "CON.json",
        ] {
            assert!(!super::valid_bot_name(name), "{name}");
        }
        for name in ["COM0", "COM10", "Friday", "console"] {
            assert!(super::valid_bot_name(name), "{name}");
        }
    }
}
