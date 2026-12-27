//! Bot core: bot lifecycle, card farming (CardsFarmer) and trading —
//! see docs/architecture.md. State machines only; all Steam I/O goes
//! through `xrf_steam::SteamClient`.
//!
//! Pure logic with its test cases lives in [`trading`],
//! [`ma`] and [`steam_utilities`].

pub mod cards;
pub mod ma;
pub mod mobileconf;
pub mod steam_utilities;
pub mod trading;

pub use cards::FarmGame;
pub use trading::{is_fair_exchange, is_trade_neutral_or_better, Asset, AssetRarity, AssetType};

use xrf_config::{BotConfig, MutexExt};
use xrf_steam::{LogOnError, SessionTokens, SteamClient};

/// Invalid persona values used to silently do nothing (the
/// account stayed at whatever Steam defaulted to, with no log).
/// Clamp to the reference's defaults and say so.
fn sanitize_persona_status(status: i32) -> i32 {
    if (0..=7).contains(&status) {
        status
    } else {
        xrf_steam::log_warn!(
            "Invalid OnlineStatus {status}; using Online (1). Valid values are 0-7."
        );
        1
    }
}

fn sanitize_persona_flags(flags: i32) -> i32 {
    if flags >= 0 {
        flags
    } else {
        xrf_steam::log_warn!("Invalid OnlineFlags {flags}; using 0.");
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotState {
    Disabled,
    Stopped,
    Connecting,
    Online,
    Farming,
}

#[derive(Debug)]
pub enum BotError {
    LogOn(LogOnError),
    Disabled,
}

/// Delay between consecutive badge-page fetches inside one discovery
/// scrape. The scrape walks the badges pages back-to-back; unspaced,
/// a large account (hundreds of badges, a dozen-plus pages at 50
/// badges per page) trips Steam's rate limiter mid-walk — Tuesday's
/// 709-app library made its scrape the longest of all bots and the
/// one that kept dying on HTTP 429. 400 ms adds only ~0.4 s per extra
/// page (a 20-page scrape gains ~8 s) while meaningfully spacing the
/// requests out.
const BADGE_PAGE_PACING: std::time::Duration = std::time::Duration::from_millis(400);

/// Hard cap on badge pages per discovery walk (50 badges a page, so
/// ~5000 badges). Hitting it with fresh badges still arriving is
/// announced in the log: games past the cap are not scanned and
/// would otherwise silently never farm.
const BADGE_PAGE_CAP: u32 = 100;

/// How many times one badge page is retried after an HTTP 429 before
/// the discovery gives up and fails (through the usual failure path).
/// One retry only: journal evidence (Dec 2026) showed the old 3-retry
/// 5/15/45 s schedule rescued only 15 of 72 rate-limited episodes while
/// firing four requests into an already-throttling endpoint. The real
/// remedy is the long post-block delay before the NEXT discovery
/// (MinFarmingDelayAfterBlock, see `discovery_delay_minutes`), not
/// hammering the page that just said 429.
const BADGE_429_MAX_RETRIES: u32 = 1;

/// Upper bound on a server-provided Retry-After we are willing to
/// honor: beyond this the scrape would park for many minutes, and
/// the periodic discovery can simply try again later.
const BADGE_429_RETRY_AFTER_CAP_SECS: u64 = 120;

/// Total 429 retry waiting one discovery may spend across all its
/// pages. Without a budget, a scrape whose every page is throttled
/// once (Retry-After up to the cap each) could hold the process-wide
/// scrape lock for hours; with it, the worst case is bounded by
/// this budget plus 100 paced page fetches (400 ms pacing and the
/// web layer's 30 s request timeout each).
const BADGE_429_TOTAL_WAIT_BUDGET_SECS: u64 = 180;

/// Seconds to wait before retry `attempt` (1-based) of a badge page
/// that answered HTTP 429: Steam's Retry-After when it sent one
/// (capped), otherwise the 5 s first step of the old exponential
/// schedule (later steps remain for safety if the retry cap grows).
fn badge_429_wait_secs(retry_after_secs: Option<u64>, attempt: u32) -> u64 {
    if let Some(secs) = retry_after_secs {
        return secs.min(BADGE_429_RETRY_AFTER_CAP_SECS);
    }
    const SCHEDULE: [u64; 3] = [5, 15, 45];
    let idx = (attempt.saturating_sub(1) as usize).min(SCHEDULE.len() - 1);
    SCHEDULE[idx]
}

/// Consecutive ordinary (non-429) badge-discovery failures
/// required before the owned-games fallback engages. One ordinary
/// failure is usually transient — Tuesday's badge scrape answered
/// HTTP 503 right after a reconnect while every discovery before
/// it had succeeded with zero card drops, and the single failure
/// threw the bot into blind fallback farming of its whole owned
/// library. Below this threshold the bot idles on
/// `GamesPlayedWhileIdle` and retries discovery sooner (see
/// `TRANSIENT_DISCOVERY_RETRY_MINUTES`); only a sustained run of
/// failures — a persistently private profile, say, where badge
/// data is genuinely unobtainable — takes the reference-parity blind
/// fallback. A successful discovery resets the count.
pub const ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD: u32 = 3;

/// Minutes until the next badge discovery while ordinary failures
/// are still below the fallback threshold: sooner than the normal
/// FarmingDelay cadence, so a transient failure (an HTTP 503
/// after a reconnect) is re-read quickly instead of leaving the
/// bot idling a full FarmingDelay — but never slower than a
/// FarmingDelay configured below this.
const TRANSIENT_DISCOVERY_RETRY_MINUTES: u64 = 5;

/// Minutes until the next periodic badge discovery: the normal
/// FarmingDelay cadence, except after a rate-limited (HTTP 429,
/// retries exhausted) discovery, where the reference's
/// `MinFarmingDelayAfterBlock` governs instead — Steam has just
/// throttled this account's badge scrape, so the next scrape waits
/// the long block delay rather than re-hitting the limiter one
/// FarmingDelay later. The block delay never makes discovery MORE
/// frequent than the normal cadence, even if configured lower.
/// A transient ordinary failure (below the fallback threshold)
/// instead retries sooner than the normal cadence.
/// Ceiling for the adaptive post-429 discovery wait: even a bot
/// Steam keeps throttling (Tuesday's persistent 429s) retries a
/// few times a day, so recovery is noticed the same day, while
/// the scrape load on an already-throttling endpoint drops to a
/// trickle instead of one full badge walk every block delay.
pub const MAX_DISCOVERY_DELAY_AFTER_BLOCK_MINUTES: u64 = 360;

pub fn discovery_delay_minutes(
    rate_limited: bool,
    transient_ordinary_failure: bool,
    farming_delay_minutes: u8,
    min_delay_after_block_minutes: u8,
    consecutive_rate_limits: u32,
) -> u64 {
    let normal = u64::from(farming_delay_minutes.max(1));
    if !rate_limited {
        if transient_ordinary_failure {
            return normal.min(TRANSIENT_DISCOVERY_RETRY_MINUTES);
        }
        return normal;
    }
    // MinFarmingDelayAfterBlock is the base wait for the first
    // rate-limited discovery; each consecutive 429 doubles it
    // (60 -> 120 -> 240 -> 360 cap at the default base), so a
    // persistently throttled account backs off instead of
    // re-hitting the limiter at a fixed cadence forever. The wait
    // never drops below the configured base or the normal cadence.
    let base = normal.max(u64::from(min_delay_after_block_minutes));
    let doublings = consecutive_rate_limits.saturating_sub(1).min(4);
    (base << doublings).min(MAX_DISCOVERY_DELAY_AFTER_BLOCK_MINUTES.max(base))
}

/// Anti-flap cooldown after Steam reports the playing session
/// free again (the user closed the game on their PC) before the
/// bot resumes farming/idling: closing one game to open another
/// must not make the bot grab the session in between and fight
/// the PC for it. Deliberately separate from
/// `MinFarmingDelayAfterBlock`, which XRFarm repurposed as the
/// badge-scrape 429 delay in minutes.
const PLAYING_UNBLOCK_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(45);

/// Total attempts allowed for one stuck item (guest pass, invite)
/// before it is left alone until it disappears from Steam's list:
/// a permanently refused item must not be retried hourly forever.
pub const MAX_ITEM_ATTEMPTS: u32 = 8;

/// Per-item retry backoff for small Steam actions that used to be
/// retried every minute forever when they kept failing (guest-pass
/// redemption, friend/group invite accept/decline): one stuck item
/// meant ~1,440 CM requests a day against Steam. Failures defer the
/// next attempt by 15 minutes, then 60 minutes, then 4 hours, then
/// a day; callers stop after [`MAX_ITEM_ATTEMPTS`] attempts in
/// total. Success — or the item disappearing from Steam's list
/// (`retain_keys`) — resets the item completely.
#[derive(Debug, Default)]
pub struct ItemRetryBackoff<K: Ord + Clone> {
    entries: std::collections::BTreeMap<K, (u32, std::time::Instant)>,
}

impl<K: Ord + Clone> ItemRetryBackoff<K> {
    pub fn new() -> Self {
        Self {
            entries: std::collections::BTreeMap::new(),
        }
    }

    /// Whether `key` may be attempted at `now` (never failed, reset,
    /// or its backoff has elapsed).
    pub fn due(&self, key: &K, now: std::time::Instant) -> bool {
        match self.entries.get(key) {
            None => true,
            Some((_, next_attempt)) => now >= *next_attempt,
        }
    }

    /// Record a failed attempt and return the failure count: the
    /// next attempt is deferred 15 minutes after the first failure,
    /// 60 minutes after the second, 4 hours after the third and a
    /// day after every later one, so a permanently refused item
    /// decays to a daily probe even before the attempt cap bites.
    pub fn note_failure(&mut self, key: K, now: std::time::Instant) -> u32 {
        let failures = self.entries.get(&key).map(|(n, _)| *n).unwrap_or(0) + 1;
        let delay_secs = match failures {
            0 | 1 => 15 * 60,
            2 => 60 * 60,
            3 => 4 * 60 * 60,
            _ => 24 * 60 * 60,
        };
        self.entries.insert(
            key,
            (failures, now + std::time::Duration::from_secs(delay_secs)),
        );
        failures
    }

    /// Failures recorded for `key` so far (0 = never failed / reset).
    pub fn failures(&self, key: &K) -> u32 {
        self.entries.get(key).map(|(n, _)| *n).unwrap_or(0)
    }

    /// Whether `key` has exhausted its attempts and must be left
    /// alone until it disappears from Steam's list (which resets it
    /// through `retain_keys`) or succeeds some other way.
    pub fn exhausted(&self, key: &K) -> bool {
        self.failures(key) >= MAX_ITEM_ATTEMPTS
    }

    /// A successful attempt clears the item's backoff entirely.
    pub fn note_success(&mut self, key: &K) {
        self.entries.remove(key);
    }

    /// Drop backoff state for items Steam no longer lists, so a
    /// later reappearance starts fresh instead of inheriting a
    /// stale deferral.
    pub fn retain_keys(&mut self, present: &std::collections::BTreeSet<K>) {
        self.entries.retain(|key, _| present.contains(key));
    }
}

/// One bot, one per config file in `config/`.
pub struct Bot<C: SteamClient> {
    pub name: String,
    pub config: BotConfig,
    pub state: BotState,
    client: C,
    farming: CardsFarmer,
    steam_id: Option<u64>,
    account_name: Option<String>,
    played_games: Vec<u32>,
    paused: bool,
    /// Another client on the account (the user playing on their
    /// PC) holds the account's one playing session, per Steam's
    /// ClientPlayingSessionState callback (the reference's
    /// `Bot.PlayingBlocked`). While true — including the short
    /// anti-flap cooldown after Steam reports the session free —
    /// the bot sends no games-played at all: Steam revoked its
    /// playing session, and sending ClientGamesPlayed while
    /// blocked logs the bot off with LoggedInElsewhere. Independent
    /// of the manual `paused` gate: neither overrides the other.
    playing_blocked: bool,
    /// The app being played on the other client, when blocked
    /// (0 = unknown / non-Steam shortcut).
    playing_blocked_app_id: u32,
    /// When the post-unblock cooldown ends and play may resume.
    /// `Some` only between Steam reporting the session free and
    /// the resume being applied.
    playing_resume_at: Option<std::time::Instant>,
    manual_games: Option<Vec<u32>>,
    farming_priority: std::collections::BTreeSet<u32>,
    idling_blacklist: std::collections::BTreeSet<u32>,
    family_sharing_ids: std::collections::BTreeSet<u64>,
    max_farming_time_hours: u8,
    /// Latched when MaxFarmingTime trips: the budget is per logon
    /// session, so the periodic badge refresh must not re-enter
    /// farming (and trip the limit again) every cycle. Cleared by
    /// `Bot::start` together with the farmed-time counter.
    max_farming_exhausted: bool,
    farming_delay_minutes: u8,
    /// The reference's `MinFarmingDelayAfterBlock`: minutes before the next
    /// badge discovery after Steam rate-limited one (HTTP 429).
    min_farming_delay_after_block_minutes: u8,
    /// Backoff for failed friend/group invite actions, keyed by
    /// (0 = friend, 1 = group, id) so the two id spaces never mix.
    invite_backoff: ItemRetryBackoff<(u8, u64)>,
    /// Parental resolution state, shared so a snapshot handle can
    /// resolve the PIN brute-force WITHOUT the bot mutex
    /// (audit-5: the KDF scan ran under that mutex and stalled
    /// every panel operation for the bot).
    parental_shared: std::sync::Arc<ParentalShared>,
    /// An invalid-WebProxy error was already logged for this handle:
    /// web_session() is called on loop ticks, and the same visible
    /// error must not spam the log every minute.
    proxy_error_logged: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Discovery generation (#2): bumped by begin/apply_config/stop;
    /// a scrape finishing with a stale generation is discarded.
    discovery_generation: u64,
    /// When the account 429 latch that deferred the latest
    /// discovery expires (audit-6): the next periodic scrape is
    /// scheduled at that expiry, not a full doubled interval
    /// after the deferred attempt. Cleared by any real scrape
    /// outcome.
    discovery_deferred_until: Option<std::time::Instant>,
    /// Stop cancellation (audit-8): set lock-free by the app layer
    /// while a start holds the op lock (Guard wait / badge walk),
    /// so Stop does not hang behind it. The discovery scrape and
    /// the Guard wait poll it; a fresh start clears it.
    cancel_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Outcome of the reference's `Bot.ValidateSteamParental` for the current logon:
/// whether family view is active on the account, and the PIN that
/// unlocks it (from the config, or brute-force recovered from the
/// parental hash exactly like the reference) when one could be determined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentalResolution {
    pub active: bool,
    pub code: Option<String>,
}

/// Shared parental-resolution cache/dedup (audit-4 dedup,
/// audit-5 lock-free snapshot).
#[derive(Default)]
pub struct ParentalShared {
    /// (generation, cached resolution): reset bumps the generation
    /// so a resolution still brute-forcing for the old session
    /// cannot store its stale result over the reset.
    cache: std::sync::Mutex<(u64, Option<ParentalResolution>)>,
    /// One resolver at a time; the rest wait and read the cache.
    resolve_lock: std::sync::Mutex<()>,
}

/// A snapshot that can resolve parental state without the bot
/// mutex: the shared cache plus the (cheap) inputs — Steam's
/// parental settings and the configured code.
#[derive(Clone)]
pub struct ParentalHandle {
    shared: std::sync::Arc<ParentalShared>,
    settings: Option<xrf_steam::ParentalSettings>,
    config_code: Option<String>,
}

impl ParentalHandle {
    /// The cached resolution, if one has completed. Never runs
    /// the KDF scan (panel polls use this).
    pub fn cached(&self) -> Option<ParentalResolution> {
        self.shared.cache.lock_recover().1.clone()
    }

    /// Resolve (deduped, cached): config code first, then the reference's
    /// 4-digit PIN brute-force. Expensive — call WITHOUT the bot
    /// mutex held.
    pub fn resolution(&self) -> ParentalResolution {
        if let Some(resolution) = self.cached() {
            return resolution;
        }
        let _resolve_guard = self.shared.resolve_lock.lock_recover();
        let generation = {
            let cache = self.shared.cache.lock_recover();
            if let Some(resolution) = &cache.1 {
                return resolution.clone();
            }
            cache.0
        };
        let resolution = resolve_parental(self.settings.as_ref(), self.config_code.as_deref());
        {
            let mut cache = self.shared.cache.lock_recover();
            if cache.0 == generation {
                cache.1 = Some(resolution.clone());
            }
        }
        resolution
    }
}

/// The reference's `Bot.ValidateSteamParental` core over snapshot inputs.
fn resolve_parental(
    settings: Option<&xrf_steam::ParentalSettings>,
    config_code: Option<&str>,
) -> ParentalResolution {
    let inactive = ParentalResolution {
        active: false,
        code: None,
    };
    let Some(settings) = settings else {
        return inactive;
    };
    if !settings.is_enabled || settings.password_hash.is_empty() {
        return inactive;
    }
    let method = match settings.hash_type {
        4 => xrf_config::e_hashing_method::PBKDF2,
        6 => xrf_config::e_hashing_method::S_CRYPT,
        _ => {
            return ParentalResolution {
                active: true,
                code: None,
            }
        }
    };
    if let Some(code) = config_code {
        if xrf_config::crypto::parental_code_matches(
            code,
            &settings.password_hash,
            &settings.salt,
            method,
        ) {
            return ParentalResolution {
                active: true,
                code: Some(code.to_owned()),
            };
        }
    }
    let code =
        xrf_config::crypto::recover_parental_code(&settings.password_hash, &settings.salt, method);
    ParentalResolution { active: true, code }
}

/// Snapshot taken under the bot mutex for building a web session
/// WITHOUT it (audit-5): the token source may remint over the
/// network, the parental handle may brute-force the PIN (KDF),
/// and the parental unlock is HTTP — none of that may run under
/// the bot mutex.
pub struct WebSessionJob {
    name: String,
    steam_id: Option<u64>,
    token_source: xrf_steam::AccessTokenSource,
    proxy: Option<xrf_steam::web::ProxyConfig>,
    parental: ParentalHandle,
    proxy_error_logged: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl WebSessionJob {
    pub fn build(&self) -> Option<xrf_steam::web::WebSession> {
        let steam_id = self.steam_id?;
        let token = (self.token_source)()?;
        let session = match xrf_steam::web::WebSession::pooled(steam_id, token, self.proxy.as_ref())
        {
            Ok(session) => session,
            Err(_e) => {
                if !self
                    .proxy_error_logged
                    .swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    xrf_steam::log_error!(
                        "{}: Web session refused: invalid WebProxy. Fix WebProxy in the bot config; traffic was not sent direct.",
                        self.name
                    );
                }
                return None;
            }
        };
        let resolution = self.parental.resolution();
        if resolution.active {
            match &resolution.code {
                Some(code) => {
                    if !session.unlock_parental_once(code) {
                        return None;
                    }
                }
                None => return None,
            }
        }
        Some(session)
    }
}

/// Log reason for a latch-deferred discovery, quoting the actual
/// wait until the latch expires (audit-6 message consistency:
/// the app loop's "next discovery in N minutes" and this line
/// must agree, and neither may claim a fresh HTTP 429).
fn deferred_reason(until: std::time::Instant) -> String {
    let minutes = until
        .saturating_duration_since(std::time::Instant::now())
        .as_secs()
        .div_ceil(60)
        .max(1);
    let minute_word = if minutes == 1 { "minute" } else { "minutes" };
    format!("account rate-limited (HTTP 429); retry in ~{minutes} {minute_word}")
}

/// Snapshot taken under the bot mutex for a lock-free badge scrape
/// (audit batch 3 #2): everything the network walk needs, nothing
/// that requires holding the bot.
pub struct DiscoveryJob {
    pub generation: u64,
    name: String,
    steam_id: Option<u64>,
    /// Lock-free token source: a remint is network and must not
    /// run under the bot mutex at snapshot time (audit-5).
    token_source: xrf_steam::AccessTokenSource,
    proxy: Option<xrf_steam::web::ProxyConfig>,
    proxy_error: Option<String>,
    /// Lock-free parental resolver: the PIN brute-force is KDF
    /// work and must not run under the bot mutex (audit-5).
    parental: ParentalHandle,
    /// Lock-free owned-fallback resolver, run by the scrape only
    /// when discovery fails ordinarily AND that failure reaches
    /// the sustained-failure threshold (audit-5: the PICS owned
    /// expansion used to run under the bot mutex in
    /// apply_play_selection). `None` when the client resolves
    /// cheaply in-process (fake): `fallback_snapshot` carries it.
    owned_fallback_source: Option<xrf_steam::OwnedFallbackSource>,
    fallback_snapshot: Option<Vec<u32>>,
    /// This discovery's ordinary failure would engage the
    /// owned-games fallback (the consecutive-failure count
    /// reaches the threshold, no badge data governs, and the
    /// fallback queue is not resolved yet): only then is the
    /// owned set worth resolving lock-free. A transient failure
    /// below the threshold idles and retries instead, so its
    /// scrape must not spend the PICS expansion at all.
    resolve_fallback: bool,
    min_delay_after_block_minutes: u8,
    cancel_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// (games with drops, hit the page cap, pages scanned, badge
/// rows scanned) — the scan stats make a false-empty discovery
/// diagnosable from the log alone (audit-6 Banishers).
type BadgeScrapeResult =
    Result<(Vec<crate::cards::FarmGame>, bool, u32, usize, String), (BadgeFailureKind, String)>;

/// Result of the lock-free scrape, applied under the bot mutex by
/// `finish_discovery` (discarded when its generation is stale).
pub struct DiscoveryOutcome {
    pub generation: u64,
    result: BadgeScrapeResult,
    /// Owned-games fallback queue resolved lock-free by the
    /// scrape when discovery failed ordinarily at the sustained-
    /// failure threshold.
    fallback_ids: Option<Vec<u32>>,
    /// `Some(expiry)` when the scrape never ran because the
    /// account 429 latch was live (audit-6): no new 429 happened,
    /// so neither streak may advance, and the next scrape is due
    /// at the latch expiry.
    deferred_until: Option<std::time::Instant>,
}

impl<C: SteamClient> Bot<C> {
    pub fn new(name: impl Into<String>, config: BotConfig, client: C) -> Self {
        let state = if config.enabled {
            BotState::Stopped
        } else {
            BotState::Disabled
        };
        Self {
            name: name.into(),
            config,
            state,
            client,
            farming: CardsFarmer::default(),
            steam_id: None,
            account_name: None,
            played_games: Vec::new(),
            paused: false,
            playing_blocked: false,
            playing_blocked_app_id: 0,
            playing_resume_at: None,
            manual_games: None,
            farming_priority: std::collections::BTreeSet::new(),
            idling_blacklist: std::collections::BTreeSet::new(),
            family_sharing_ids: std::collections::BTreeSet::new(),
            max_farming_time_hours: 10,
            max_farming_exhausted: false,
            farming_delay_minutes: 15,
            min_farming_delay_after_block_minutes: 60,
            invite_backoff: ItemRetryBackoff::new(),
            parental_shared: std::sync::Arc::new(ParentalShared::default()),
            proxy_error_logged: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            discovery_generation: 0,
            discovery_deferred_until: None,
            cancel_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Forward a Steam Guard code to the client for the next logon attempt.
    pub fn set_auth_code(&mut self, code: Option<String>) {
        self.client.set_auth_code(code);
    }

    /// Forward a mobile-authenticator code to the client for the next logon.
    pub fn set_two_factor_code(&mut self, code: Option<String>) {
        self.client.set_two_factor_code(code);
    }

    /// Forward a fresh-code source (maFile) to the client: the
    /// code is generated when the auth session asks, not armed
    /// ahead of time to expire in the slot (audit-4).
    pub fn set_two_factor_code_source(&mut self, source: Option<xrf_steam::TwoFactorCodeSource>) {
        self.client.set_two_factor_code_source(source);
    }

    /// Forward a stored refresh token; logon then skips password + Guard.
    pub fn set_refresh_token(&mut self, token: Option<String>) {
        self.client.set_refresh_token(token);
    }

    /// True when the last logon presented a stored refresh token
    /// and Steam rejected it: the app layer clears it from disk.
    pub fn refresh_token_rejected(&self) -> bool {
        self.client.refresh_token_rejected()
    }

    /// Tokens from the last successful auth session, for persistence.
    pub fn session_tokens(&self) -> Option<SessionTokens> {
        self.client.session_tokens()
    }

    /// Lock-free stop-cancellation flag shared with the app layer
    /// (audit-8): setting it ends a Guard wait / badge walk that
    /// holds the start path, without needing the bot mutex.
    pub fn cancel_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.cancel_flag)
    }

    /// Clear a stale stop cancellation before a fresh start.
    /// The APP layer calls this under its op lock after
    /// rechecking the start epoch/marker, so a Stop that lands
    /// after the clear still cancels this attempt. Clearing
    /// unconditionally inside `begin_start` raced that Stop:
    /// the stop signalled cancel, then the queued start began
    /// and erased the signal, parking at a Guard wait the user
    /// had already cancelled.
    pub fn clear_cancel(&self) {
        self.cancel_flag
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a stop cancellation is in flight for this bot.
    pub fn cancel_requested(&self) -> bool {
        self.cancel_flag.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Web-capable access token of the current session, if any.
    pub fn access_token(&self) -> Option<String> {
        self.client.access_token()
    }

    /// The bot's configured web proxy, when `WebProxy` is set.
    fn proxy_config(&self) -> Option<xrf_steam::web::ProxyConfig> {
        self.config
            .web_proxy_text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| xrf_steam::web::ProxyConfig {
                url: text.to_owned(),
                username: self
                    .config
                    .web_proxy_username
                    .clone()
                    .filter(|v| !v.is_empty()),
                password: self
                    .config
                    .web_proxy_password
                    .clone()
                    .filter(|v| !v.is_empty()),
            })
    }

    /// Why the configured web proxy is unusable, when it is: lets
    /// failure paths name the real cause instead of a generic
    /// "web session unavailable".
    pub fn proxy_error(&self) -> Option<String> {
        self.proxy_config()
            .and_then(|proxy| xrf_steam::web::validate_proxy(&proxy).err())
    }

    /// Snapshot for building the web session without the bot
    /// mutex (audit-5). Cheap: clones Arcs and config fields.
    pub fn web_session_job(&self) -> WebSessionJob {
        WebSessionJob {
            name: self.name.clone(),
            steam_id: self.steam_id,
            token_source: self.client.access_token_source(),
            proxy: self.proxy_config(),
            parental: self.parental_handle(),
            proxy_error_logged: std::sync::Arc::clone(&self.proxy_error_logged),
        }
    }

    /// A Steam web session for this bot (item 1 of the execution plan):
    /// built from the logon SteamID + the session access token, exactly
    /// like the reference's WebHandler.Init. `None` until the bot is logged on
    /// with a token-backed session. When family view is active, the reference's
    /// Init unlocks it with the parental code first — and fails without
    /// a code — so the same happens here.
    /// Callers holding the bot mutex must use [`Self::web_session_job`]
    /// and build after releasing it (audit-5).
    pub fn web_session(&self) -> Option<xrf_steam::web::WebSession> {
        self.web_session_job().build()
    }

    /// Read config fields without cloning the whole config (minor:
    /// tick paths used to clone BotConfig every minute).
    pub fn with_config<T>(&self, read: impl FnOnce(&BotConfig) -> T) -> T {
        read(&self.config)
    }

    /// Snapshot handle for resolving parental state without the
    /// bot mutex (audit-5).
    pub fn parental_handle(&self) -> ParentalHandle {
        ParentalHandle {
            shared: std::sync::Arc::clone(&self.parental_shared),
            settings: self.client.parental_settings(),
            config_code: self.config.steam_parental_code.clone(),
        }
    }

    /// The reference's `Bot.ValidateSteamParental`, resolved once per logon and
    /// cached. Expensive on first call (PIN brute-force): callers
    /// holding the bot mutex must snapshot [`Self::parental_handle`]
    /// and resolve after releasing it (audit-5).
    pub fn parental_resolution(&self) -> ParentalResolution {
        self.parental_handle().resolution()
    }

    /// Forget the cached parental resolution (after the user supplies a
    /// new `SteamParentalCode` through INPUT, so it gets re-validated).
    pub fn reset_parental_cache(&self) {
        let mut cache = self.parental_shared.cache.lock_recover();
        cache.0 = cache.0.wrapping_add(1);
        cache.1 = None;
    }

    /// Guest passes Steam listed as redeemable (the reference's OnGuestPassList
    /// source), drained for the app's AcceptGifts handling.
    pub fn take_guest_passes(&mut self) -> Vec<u64> {
        self.client.take_guest_passes()
    }

    /// Redeemable guest passes as Steam last listed them this
    /// session (see `SteamClient::guest_passes_snapshot`).
    pub fn guest_passes_snapshot(&mut self) -> Option<Vec<u64>> {
        self.client.guest_passes_snapshot()
    }

    /// Redeem one guest pass (the reference's `Handler.RedeemGuestPass`).
    pub fn redeem_guest_pass(&mut self, guest_pass_id: u64) -> bool {
        self.client.redeem_guest_pass(guest_pass_id)
    }

    /// The reference's `OnFriendsList` invite handling, driven from the app's
    /// per-minute loop instead of the CM callback: a friend invite from
    /// a user with at least FamilySharing access is accepted; with
    /// `RejectInvalidFriendInvites` any other invite is declined;
    /// otherwise it is left pending (the reference only logs it). Group invites
    /// are declined with `RejectInvalidGroupInvites` — and never
    /// accepted: the reference accepts only its configured master clan, and
    /// XinuRustyFarm never configures one (SteamMasterClanID stays 0).
    pub fn process_friend_invites(&mut self, owner_id: u64) {
        self.process_friend_invites_at(owner_id, std::time::Instant::now());
    }

    /// Invite handling with per-item failure backoff: an accept or
    /// decline Steam keeps refusing is retried after 15 minutes,
    /// then hourly — not on every one-minute loop tick forever.
    /// Items that vanish from Steam's lists lose their backoff.
    fn process_friend_invites_at(&mut self, owner_id: u64, now: std::time::Instant) {
        use xrf_config::{e_bot_behaviour as behaviour, e_bot_user_access};
        let friend_invites = self.client.friend_invites();
        let group_invites = self.client.group_invites();
        let present: std::collections::BTreeSet<(u8, u64)> = friend_invites
            .iter()
            .map(|id| (0u8, *id))
            .chain(group_invites.iter().map(|id| (1u8, *id)))
            .collect();
        self.invite_backoff.retain_keys(&present);
        for steam_id in friend_invites {
            let key = (0u8, steam_id);
            if self.invite_backoff.exhausted(&key) || !self.invite_backoff.due(&key, now) {
                continue;
            }
            let acted = if self.get_access(steam_id, owner_id) >= e_bot_user_access::FAMILY_SHARING
            {
                Some(self.client.accept_friend_invite(steam_id))
            } else if self.config.bot_behaviour & behaviour::REJECT_INVALID_FRIEND_INVITES != 0 {
                Some(self.client.decline_friend_invite(steam_id))
            } else {
                None
            };
            match acted {
                Some(true) => self.invite_backoff.note_success(&key),
                Some(false) => {
                    if self.invite_backoff.note_failure(key, now) >= MAX_ITEM_ATTEMPTS {
                        xrf_steam::log_warn!(
                            "{}: Friend invite from {steam_id} refused after {MAX_ITEM_ATTEMPTS} attempts; leaving it pending.",
                            self.name
                        );
                    }
                }
                None => {}
            }
        }
        if self.config.bot_behaviour & behaviour::REJECT_INVALID_GROUP_INVITES != 0 {
            for clan_id in group_invites {
                let key = (1u8, clan_id);
                if self.invite_backoff.exhausted(&key) || !self.invite_backoff.due(&key, now) {
                    continue;
                }
                if self.client.decline_group_invite(clan_id) {
                    self.invite_backoff.note_success(&key);
                } else if self.invite_backoff.note_failure(key, now) >= MAX_ITEM_ATTEMPTS {
                    xrf_steam::log_warn!(
                        "{}: Group invite from {clan_id} refused after {MAX_ITEM_ATTEMPTS} attempts; leaving it pending.",
                        self.name
                    );
                }
            }
        }
    }

    /// The reference's `ShouldAckChatMessage`: mark a conversation as read when    /// `MarkReceivedMessagesAsRead` is set, or — with
    /// `MarkBotMessagesAsRead` — when the sender is one of our bots.
    /// (No Steam chat ingress exists yet to consume this; the predicate
    /// is the reference's, ready for it.)
    pub fn should_ack_chat_message(&self, steam_id: u64, bot_steam_ids: &[u64]) -> bool {
        use xrf_config::e_bot_behaviour as behaviour;
        if self.config.bot_behaviour & behaviour::MARK_RECEIVED_MESSAGES_AS_READ != 0 {
            return true;
        }
        self.config.bot_behaviour & behaviour::MARK_BOT_MESSAGES_AS_READ != 0
            && bot_steam_ids.contains(&steam_id)
    }

    /// Own avatar hash (hex) as reported by Steam persona state.
    pub fn avatar_hash(&self) -> Option<String> {
        self.client.avatar_hash()
    }

    /// EUserInputType the current logon is waiting for (0 = none). When
    /// family view is active but no parental code could be determined,
    /// The reference asks for `SteamParentalCode` (4) — mirrored here once the
    /// (cheap, settings-gated) resolution has run.
    pub fn awaiting_input(&self) -> u8 {
        let waiting = self.client.awaiting_input();
        if waiting != 0 {
            return waiting;
        }
        // Audit-5: never run the PIN brute-force from a status
        // poll. Resolution is triggered on the start path and by
        // web-session builds (both lock-free); until it lands,
        // report no input rather than stall behind the KDF.
        if let Some(resolution) = self.parental_shared.cache.lock_recover().1.clone() {
            if resolution.active && resolution.code.is_none() {
                return 4; // EUserInputType::SteamParentalCode
            }
        }
        0
    }

    /// Owned games with display names, live from Steam.
    pub fn owned_games(&self) -> Vec<(u32, String)> {
        self.client.owned_games()
    }

    /// (Name, PICS type) of one app — owned or not — resolved
    /// through the AppID cache / PICS (the picker playability check).
    pub fn app_info(&self, app_id: u32) -> Option<(String, String)> {
        self.client.app_info(app_id)
    }

    /// Lock-free network context for the games picker (audit #6,
    /// m3), when the client offers one: see
    /// [`xrf_steam::SteamClient::picker_net`].
    pub fn picker_net(&self) -> Option<xrf_steam::PickerNet> {
        self.client.picker_net()
    }

    /// AppIDs this account owns (licenses -> PICS), live from Steam.
    pub fn owned_app_ids(&self) -> Vec<u32> {
        self.client.owned_app_ids()
    }

    /// Farming priority queue (the reference's BotDatabase
    /// `FarmingPriorityQueueAppIDs`, loaded by the app).
    pub fn set_farming_priority(&mut self, ids: std::collections::BTreeSet<u32>) {
        self.farming_priority = ids;
    }

    /// Apps that must never be idled (global blacklist + the bot
    /// database's `FarmingBlacklistAppIDs`).
    pub fn set_idling_blacklist(&mut self, ids: std::collections::BTreeSet<u32>) {
        self.idling_blacklist = ids;
    }

    /// Members of this account's Steam family group (the reference's
    /// `SteamFamilySharingIDs`, the fallback source of FamilySharing
    /// access in `GetAccess`).
    pub fn set_family_sharing_ids(&mut self, ids: std::collections::BTreeSet<u64>) {
        self.family_sharing_ids = ids;
    }

    /// The reference's `Bot.GetAccess`: the effective access of a Steam user on
    /// this bot. The global owner (`GlobalConfig.SteamOwnerID`) is
    /// Owner; a `SteamUserPermissions` entry maps 1:1 onto the
    /// `EBotUserAccess` ladder; a family-group member gets at least
    /// FamilySharing; everyone else gets None. (the reference throws for
    /// SteamID 0; we answer None.)
    pub fn get_access(&self, steam_id: u64, owner_id: u64) -> xrf_config::EBotUserAccess {
        use xrf_config::{e_bot_access, e_bot_user_access};
        if steam_id == 0 {
            return e_bot_user_access::NONE;
        }
        if owner_id != 0 && steam_id == owner_id {
            return e_bot_user_access::OWNER;
        }
        if let Some(permission) = self.config.steam_user_permissions.get(&steam_id) {
            return match *permission {
                e_bot_access::NONE => e_bot_user_access::NONE,
                e_bot_access::FAMILY_SHARING => e_bot_user_access::FAMILY_SHARING,
                e_bot_access::OPERATOR => e_bot_user_access::OPERATOR,
                e_bot_access::MASTER => e_bot_user_access::MASTER,
                _ => e_bot_user_access::NONE,
            };
        }
        if self.family_sharing_ids.contains(&steam_id) {
            return e_bot_user_access::FAMILY_SHARING;
        }
        e_bot_user_access::NONE
    }

    /// Global farming limits (the reference's GlobalConfig `MaxFarmingTime` in
    /// hours, `FarmingDelay` in minutes, and
    /// `MinFarmingDelayAfterBlock` in minutes).
    pub fn set_farming_limits(
        &mut self,
        max_farming_time_hours: u8,
        farming_delay_minutes: u8,
        min_farming_delay_after_block_minutes: u8,
    ) {
        self.max_farming_time_hours = max_farming_time_hours;
        self.farming_delay_minutes = farming_delay_minutes;
        self.min_farming_delay_after_block_minutes = min_farming_delay_after_block_minutes;
    }

    /// GlobalConfig.SteamProtocols / ConnectionTimeout, forwarded
    /// to the client for its next connection.
    pub fn set_connection_options(&mut self, protocols: i32, timeout_secs: u8) {
        self.client.set_connection_options(protocols, timeout_secs);
    }

    pub fn farming_delay_minutes(&self) -> u8 {
        self.farming_delay_minutes
    }

    pub fn min_farming_delay_after_block_minutes(&self) -> u8 {
        self.min_farming_delay_after_block_minutes
    }

    /// The latest completed badge discovery was rate-limited by
    /// Steam (HTTP 429, retries exhausted) and no discovery has
    /// succeeded since: the bot is in the rate-limit idle posture.
    pub fn badge_rate_limited(&self) -> bool {
        self.farming.rate_limited()
    }

    /// Minutes the app loop should wait before the next periodic
    /// badge discovery (see `discovery_delay_minutes`): the long
    /// MinFarmingDelayAfterBlock wait while rate-limited, a sooner
    /// retry while ordinary failures are still transient (below
    /// the fallback threshold), the normal FarmingDelay cadence
    /// otherwise. A successful discovery clears both failure
    /// postures, restoring normal cadence.
    pub fn next_discovery_delay_minutes(&self) -> u64 {
        // Audit-6: a deferred discovery retries when the latch
        // expires. The old path also counted the deferral as a
        // fresh 429, doubling the farmer streak each time, so the
        // schedule (and the log line quoting it) drifted far past
        // the actual latch expiry.
        if let Some(until) = self.discovery_deferred_until {
            let remaining = until.saturating_duration_since(std::time::Instant::now());
            if !remaining.is_zero() {
                return remaining.as_secs().div_ceil(60).max(1);
            }
        }
        discovery_delay_minutes(
            self.farming.rate_limited(),
            self.farming.transient_ordinary_failure(),
            self.farming_delay_minutes,
            self.min_farming_delay_after_block_minutes,
            self.farming.rate_limit_streak(),
        )
    }

    /// The current farming queue with real per-game data when badge
    /// discovery ran; otherwise the owned-games fallback (names from PICS,
    /// zeroed card data — badge data is the only source of card counts),
    /// but only while the fallback actually governs: a transient
    /// failure below the threshold (or a rate limit) idles the bot,
    /// and a fallback queue resolved by an earlier sustained episode
    /// must not present as the queue then.
    pub fn farming_games(&self) -> Vec<FarmGame> {
        if self.farming.badge_data {
            return self.farming.games.clone();
        }
        if !self.farming.fallback_allowed() {
            return Vec::new();
        }
        let names: std::collections::HashMap<u32, String> =
            self.client.owned_games_cached().into_iter().collect();
        self.farming
            .fallback
            .iter()
            .map(|id| FarmGame {
                app_id: *id,
                name: names.get(id).cloned().unwrap_or_default(),
                hours_played: 0.0,
                cards_remaining: 0,
                badge_level: 0,
            })
            .collect()
    }

    /// Record a failed badge discovery: log it (a failed reading
    /// must be distinguishable from a successful-but-empty one —
    /// the success line alone made the two look identical, which
    /// hid a whole class of farming faults), record the failure
    /// kind for this session, and re-evaluate what the bot plays
    /// under the new posture — the same guard as the success path
    /// in `refresh_farming`, so a failure that changes the kind
    /// (say, a rate limit after an ordinary failure) moves the bot
    /// immediately instead of at some later tick.
    fn note_badge_failure(&mut self, kind: BadgeFailureKind, reason: &str) {
        self.farming.note_discovery_failure(kind);
        // The posture this failure puts the bot in, in the same
        // line: a transient ordinary failure idles and retries
        // sooner, a sustained run engages the blind fallback, and
        // with badge data in hand neither changes what is played.
        // Without this the log showed the failure and then a
        // Farming status with no reason connecting the two.
        let streak = self.farming.ordinary_failure_streak();
        let threshold = ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD;
        match kind {
            BadgeFailureKind::Other if !self.farming.badge_data && streak < threshold => {
                xrf_steam::log_warn!(
                    "{}: Badge scan failed: {reason}. Idling; will retry sooner (failure {streak}/{threshold}).",
                    self.name
                );
            }
            BadgeFailureKind::Other if !self.farming.badge_data => {
                xrf_steam::log_error!(
                    "{}: Badge scan failed: {reason}. Owned-games fallback engaged (failure {streak}/{threshold}).",
                    self.name
                );
            }
            _ => {
                xrf_steam::log_warn!("{}: Badge scan failed: {reason}.", self.name);
            }
        }
        if matches!(self.state, BotState::Online | BotState::Farming) && !self.paused {
            self.apply_play_selection();
        }
    }

    /// Record a discovery deferred by the account 429 latch: the
    /// rate-limited posture applies, but no scrape ran and no new
    /// 429 arrived, so the streak must not advance (audit-6).
    fn note_badge_deferred(&mut self, until: std::time::Instant, reason: &str) {
        xrf_steam::log_warn!("{}: Badge scan deferred: {reason}.", self.name);
        self.discovery_deferred_until = Some(until);
        self.farming.note_discovery_deferred();
        if matches!(self.state, BotState::Online | BotState::Farming) && !self.paused {
            self.apply_play_selection();
        }
    }

    /// Fetch one badge page for `refresh_farming`, absorbing Steam
    /// rate limiting: an HTTP 429 retries the same page with backoff
    /// (see `badge_429_wait_secs`) up to BADGE_429_MAX_RETRIES times
    /// instead of failing the whole discovery on the spot. Every
    /// other outcome — success, another HTTP status, a transport
    /// error — comes back to the caller unchanged; `Err` carries the
    /// failure kind and reason for `note_badge_failure` (transport
    /// errors, and a 429 that outlasted the retries — the play
    /// selection treats the rate-limited kind differently).
    fn fetch_badge_page(
        name: &str,
        session: &xrf_steam::web::WebSession,
        url: &str,
        page: u32,
        wait_budget_secs: &mut u64,
        cancel_flag: &std::sync::atomic::AtomicBool,
    ) -> Result<(u16, String, String), (BadgeFailureKind, String)> {
        let mut retries = 0u32;
        loop {
            match session.get_with_retry_after_final(url) {
                Ok(got) if got.status == 429 => {
                    let retry_after = got.retry_after;
                    if retries >= BADGE_429_MAX_RETRIES {
                        return Err((
                            BadgeFailureKind::RateLimited,
                            format!(
                                "badge page answered HTTP 429 (still rate-limited after {BADGE_429_MAX_RETRIES} retries)"
                            ),
                        ));
                    }
                    retries += 1;
                    let wait = badge_429_wait_secs(retry_after, retries);
                    if wait > *wait_budget_secs {
                        return Err((
                            BadgeFailureKind::RateLimited,
                            "badge scrape rate-limited (HTTP 429) and its retry-wait budget is spent".to_owned(),
                        ));
                    }
                    *wait_budget_secs -= wait;
                    xrf_steam::log_debug!(
                        "{name}: Badge scan page {page} rate-limited (HTTP 429); retry {retries}/{BADGE_429_MAX_RETRIES} in {wait}s."
                    );
                    // Sliced so a Stop during the 429 wait ends
                    // the walk promptly (audit-8).
                    let mut waited = 0u64;
                    while waited < wait {
                        if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                            return Err((
                                BadgeFailureKind::Other,
                                "badge discovery cancelled by Stop".to_owned(),
                            ));
                        }
                        let slice = (wait - waited).min(1);
                        std::thread::sleep(std::time::Duration::from_secs(slice));
                        waited += slice;
                    }
                }
                Ok(got) => return Ok((got.status, got.body, got.final_url)),
                Err(e) => {
                    return Err((
                        BadgeFailureKind::Other,
                        format!("badge page request failed: {e}"),
                    ))
                }
            }
        }
    }

    /// Scrape the badges pages through the web session and rebuild the
    /// farming queue from real card data (the reference's CardsFarmer discovery).
    /// Returns false when no web session is available or the scrape
    /// failed — the caller then keeps the previous queue. Every
    /// failure is logged with its reason and recorded on the farmer
    /// with its kind: a sustained run of ordinary failures is what
    /// allows the owned-games fallback to engage (a transient one
    /// idles and retries sooner), while a rate-limited one
    /// (HTTP 429, retries exhausted) puts the bot in the idle
    /// posture instead.
    pub fn refresh_farming(&mut self) -> bool {
        let job = self.begin_discovery();
        let outcome = Self::scrape_discovery_guarded(&job);
        self.finish_discovery(outcome)
    }

    /// [`Self::scrape_discovery`] with the panic guard every
    /// discovery path needs: a panic anywhere in the scrape (a
    /// parser slicing surprise on a changed Steam page, say) must
    /// fail this discovery, never kill the thread that called it —
    /// a dead farming loop silently stops reconnects, trades and
    /// every later discovery for the process lifetime.
    pub fn scrape_discovery_guarded(job: &DiscoveryJob) -> DiscoveryOutcome {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Self::scrape_discovery(job)))
        {
            Ok(outcome) => outcome,
            Err(_) => {
                xrf_steam::log_debug!(
                    "{}: Badge scan panicked; treating it as a failed scan.",
                    job.name
                );
                DiscoveryOutcome {
                    generation: job.generation,
                    result: Err((BadgeFailureKind::Other, "discovery panicked".to_owned())),
                    fallback_ids: None,
                    deferred_until: None,
                }
            }
        }
    }

    /// The serialized badge-page walk itself: fetch pages until an
    /// empty/repeated page (at most 100), returning the raw games
    /// plus scan stats, or the failure kind + reason. Runs under the badge-scrape
    /// turnstile (see scrape_discovery); everything else discovery does —
    /// session creation, failure handling, cache save, play
    /// selection — runs outside that lock.
    fn scrape_badge_pages(
        name: &str,
        session: &xrf_steam::web::WebSession,
        cancel_flag: &std::sync::atomic::AtomicBool,
    ) -> BadgeScrapeResult {
        let mut games = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        // Every badge AppID seen on any page, drops or not: this is
        // what distinguishes the end of the list from a page that
        // merely holds no games with drops left.
        let mut seen_badges = std::collections::BTreeSet::new();
        let mut idless_pages = 0u32;
        let mut wait_budget_secs = BADGE_429_TOTAL_WAIT_BUDGET_SECS;
        // True only when the walk ended because the badge list did
        // (empty/repeated/idless page). Running out of pages with
        // fresh badges still arriving means the 100-page cap cut
        // the list short — the caller announces that instead of
        // silently farming a partial library.
        let mut ended_naturally = false;
        let mut pages_scanned = 0u32;
        let mut rows_scanned = 0usize;
        let mut drops_phrase = 0usize;
        let mut no_drops_phrase = 0usize;
        let mut progress_bold = 0usize;
        // Total pages per Steam's own pagination links, learned
        // from page 1: the walk never stops short of it on a
        // heuristic (audit-6), and never walks past it either.
        let mut total_pages: Option<u32> = None;
        // Final URL of the last page fetched (redacted in the
        // stats): `/id/<vanity>/badges` is the owner's page Steam
        // canonicalizes `/my/badges/` to; `/login/...` or a public
        // profile page here is the false-empty signature.
        let mut last_final_url = String::new();
        for page in 1..=BADGE_PAGE_CAP {
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return Err((
                    BadgeFailureKind::Other,
                    "badge discovery cancelled by Stop".to_owned(),
                ));
            }
            if page > 1 {
                // Pacing between consecutive page fetches (see
                // BADGE_PAGE_PACING): an unspaced burst is what gets
                // large scrapes rate-limited in the first place.
                std::thread::sleep(BADGE_PAGE_PACING);
            }
            // Audit-6 (Banishers): /my/badges/, exactly like the reference
            // and the completed-sets rescrape — never
            // /profiles/{id}/badges/. The profile URL is a PUBLIC
            // page: with a dead/expired web session Steam serves
            // the public badge list (earned badges only, no
            // card-drop dialogs), which parsed as a successful
            // discovery of 0 games with drops, forever, while the
            // account's own page showed drops remaining. /my/
            // redirects a dead session to the login page, which
            // the final-URL + logged-in checks below reject as a
            // failure (fallback/idle posture) instead of a false
            // empty. (The redirect hop itself must carry the
            // session cookie — ureq strips it, so the web layer
            // follows redirects manually; that strip was the
            // actual 2026-12-20 root cause, token aud was fine.)
            let url = format!("https://steamcommunity.com/my/badges/?l=english&p={page}");
            let (status, body, final_url) = Self::fetch_badge_page(
                name,
                session,
                &url,
                page,
                &mut wait_budget_secs,
                cancel_flag,
            )?;
            last_final_url = final_url;
            if status != 200 {
                return Err((
                    BadgeFailureKind::Other,
                    format!("badge page answered HTTP {status}"),
                ));
            }
            if xrf_steam::web::session_expired_url(&last_final_url)
                || !xrf_steam::web::WebSession::looks_logged_in(&body)
            {
                // Marker stats only (never body/cookies): tells a
                // dead session (login button, 0 rows) apart from a
                // Steam markup change (rows, no login button).
                return Err((
                    BadgeFailureKind::Other,
                    format!(
                        "badge page did not recognize the web session \
                         (logged-out/public page; final={}, bytes={}, badge_rows={}, \
                         progress_bold={}, login_button={}, account_pulldown={}, \
                         header_notification={}, persona_name={})",
                        xrf_steam::web::redacted_url_for_log(&last_final_url),
                        body.len(),
                        body.matches("badge_row_inner").count(),
                        body.matches("progress_info_bold").count(),
                        body.contains("login_btn_signin"),
                        body.contains("account_pulldown"),
                        body.contains("header_notification"),
                        body.contains("persona_name"),
                    ),
                ));
            }
            pages_scanned = page;
            // Only a stated count above 1 is trusted: 1 is also
            // the no-pagination-links answer, and truncating the
            // walk there would hide every badge past page 1.
            let stated = xrf_steam::web::badge_page_count(&body);
            if stated > 1 {
                total_pages = Some(total_pages.map_or(stated, |t| t.max(stated)));
            }
            let rows_on_page = body.matches("badge_row_inner").count();
            rows_scanned += rows_on_page;
            // Plural + singular ("1 card drop remaining"): the
            // singular is not a substring of the plural, so the
            // counts add without double-counting.
            drops_phrase += body.matches("card drops remaining").count()
                + body.matches("card drop remaining").count();
            no_drops_phrase += body.matches("No card drops remaining").count();
            progress_bold += body.matches("progress_info_bold").count();
            for game in crate::cards::parse_badge_page(&body) {
                if seen.insert(game.app_id) {
                    games.push(game);
                }
            }
            let page_badge_ids = crate::cards::badge_page_app_ids(&body);
            let mut new_badges = 0usize;
            for app_id in &page_badge_ids {
                if seen_badges.insert(*app_id) {
                    new_badges += 1;
                }
            }
            // End of the list: an empty page, or a page whose badges
            // were all seen before (Steam serves page 1 again past
            // the end in some flows). A page of exhausted badges —
            // rows present, none with drops left — is NOT the end:
            // stopping there (the old `added == 0` rule) meant games
            // on later pages never farmed. The 100-page cap and the
            // 429 pacing/retry budget above still bound the walk.
            if total_pages.is_some_and(|total| page >= total) {
                ended_naturally = true;
                break;
            }
            if rows_on_page == 0 {
                ended_naturally = true;
                break;
            }
            if new_badges == 0 {
                // Rows but no new badge AppIDs: either a repeated
                // page (ids present, all seen — the end) or a page
                // of non-game badges with no dialog ids at all
                // (mid-list; keep going, but bound consecutive such
                // pages so a pathological response cannot walk the
                // full 100 pages every discovery).
                if !page_badge_ids.is_empty() {
                    // A repeated page before Steam's stated last
                    // page means the p parameter is not being
                    // honored; walking on would only re-scrape
                    // page 1 into the rate limiter.
                    ended_naturally = true;
                    break;
                }
                idless_pages += 1;
                // Non-game badge pages carry no dialog ids. When
                // Steam stated a page count, trust it and walk
                // them all; the consecutive-idless bound only
                // guards the no-pagination-links shape.
                if total_pages.is_none() && idless_pages > 3 {
                    ended_naturally = true;
                    break;
                }
            } else {
                idless_pages = 0;
            }
        }
        Ok((
            games,
            !ended_naturally,
            pages_scanned,
            rows_scanned,
            format!(
                "badge_ids={}, drops_phrase={drops_phrase}, \
                 no_drops_phrase={no_drops_phrase}, progress_bold={progress_bold}, \
                 total_pages_stated={}, final={}",
                seen_badges.len(),
                total_pages.map_or("none".to_owned(), |t| t.to_string()),
                xrf_steam::web::redacted_url_for_log(&last_final_url),
            ),
        ))
    }

    /// Begin a discovery under the bot mutex (#2): snapshot only.
    pub fn begin_discovery(&mut self) -> DiscoveryJob {
        self.discovery_generation = self.discovery_generation.wrapping_add(1);
        // Audit-5: snapshot only. Token remint (network), parental
        // resolution (KDF) and owned-fallback expansion (PICS)
        // all run in the lock-free scrape via these sources.
        // The owned set is resolved only when this discovery's
        // ordinary failure would reach the sustained-failure
        // threshold: a transient failure idles and retries, so
        // resolving the whole library for it is wasted PICS work
        // (and arming it is exactly the blind-farming fault).
        let resolve_fallback = !self.farming.badge_data
            && !self.farming.fallback_resolved()
            && self.farming.next_ordinary_failure_engages_fallback();
        let owned_fallback_source = self.client.owned_fallback_source();
        let fallback_snapshot = if resolve_fallback && owned_fallback_source.is_none() {
            // Cheap in-process client (fake): snapshot now. The
            // live client always offers the lock-free source.
            let owned = self.client.owned_app_ids();
            Some(self.client.game_app_ids(&owned))
        } else {
            None
        };
        DiscoveryJob {
            generation: self.discovery_generation,
            name: self.name.clone(),
            steam_id: self.steam_id,
            token_source: self.client.access_token_source(),
            proxy: self.proxy_config(),
            proxy_error: self.proxy_error(),
            parental: self.parental_handle(),
            owned_fallback_source,
            fallback_snapshot,
            resolve_fallback,
            min_delay_after_block_minutes: self.min_farming_delay_after_block_minutes,
            cancel_flag: std::sync::Arc::clone(&self.cancel_flag),
        }
    }

    /// The lock-free scrape: session build + parental unlock +
    /// turnstile-serialized badge walk. No bot mutex held.
    pub fn scrape_discovery(job: &DiscoveryJob) -> DiscoveryOutcome {
        let mut deferred_until: Option<std::time::Instant> = None;
        let result = (|| {
            // Audit-5 Tuesday latch: if a recent badge scrape for
            // this account was 429ed (either path), do not walk
            // the badges again until the latch expires — report
            // the rate-limited posture without touching Steam.
            if let Some(steam_id) = job.steam_id {
                if let Some(until) = xrf_steam::web::badge_backoff_until(steam_id) {
                    deferred_until = Some(until);
                    return Err((BadgeFailureKind::RateLimited, deferred_reason(until)));
                }
            }
            let (Some(steam_id), Some(token)) = (job.steam_id, (job.token_source)()) else {
                let reason = if let Some(error) = &job.proxy_error {
                    format!("{error} Web session refused (not sent direct)")
                } else if job.steam_id.is_none() {
                    "not logged on".to_owned()
                } else {
                    "no web access token this session (the logon-time token mint did not produce one)"
                        .to_owned()
                };
                return Err((BadgeFailureKind::Other, reason));
            };
            let session = xrf_steam::web::WebSession::pooled(steam_id, token, job.proxy.as_ref())
                .map_err(|e| {
                (
                    BadgeFailureKind::Other,
                    format!("{e} Web session refused (not sent direct)"),
                )
            })?;
            let parental = job.parental.resolution();
            if parental.active {
                match &parental.code {
                    Some(code) if session.unlock_parental_once(code) => {}
                    _ => {
                        return Err((
                            BadgeFailureKind::Other,
                            "web session unavailable (parental unlock failed)".to_owned(),
                        ));
                    }
                }
            }
            let _turn = xrf_steam::web::badge_scrape_turnstile();
            // Re-check the latch inside the turnstile: another
            // bot/path may have latched this account while queued.
            if let Some(until) = xrf_steam::web::badge_backoff_until(steam_id) {
                deferred_until = Some(until);
                return Err((BadgeFailureKind::RateLimited, deferred_reason(until)));
            }
            Self::scrape_badge_pages(&job.name, &session, &job.cancel_flag)
        })();
        // Audit-5: latch/clear the shared account backoff from
        // this outcome, and resolve the owned fallback lock-free
        // on an ordinary failure that reaches the sustained-
        // failure threshold (never on 429, and never for a
        // transient failure: both idle instead).
        let mut fallback_ids = None;
        match &result {
            Ok(_) => {
                if let Some(steam_id) = job.steam_id {
                    xrf_steam::web::clear_badge_backoff(steam_id);
                }
            }
            Err((BadgeFailureKind::RateLimited, _)) => {
                if let Some(steam_id) = job.steam_id {
                    // Only latch on a real scrape 429. A deferred
                    // outcome must never re-note — not even when
                    // the latch expired in the meantime, which the
                    // old is_none() check alone allowed, doubling
                    // the backoff without any scrape (audit-6).
                    if deferred_until.is_none()
                        && xrf_steam::web::badge_backoff_until(steam_id).is_none()
                    {
                        xrf_steam::web::note_badge_rate_limited(
                            steam_id,
                            job.min_delay_after_block_minutes,
                        );
                    }
                }
            }
            Err((BadgeFailureKind::Other, _)) if job.resolve_fallback => {
                fallback_ids = Some(match &job.owned_fallback_source {
                    Some(source) => source(),
                    None => job.fallback_snapshot.clone().unwrap_or_default(),
                });
            }
            Err((BadgeFailureKind::Other, _)) => {}
        }
        DiscoveryOutcome {
            generation: job.generation,
            result,
            fallback_ids,
            deferred_until,
        }
    }

    /// Finish under the bot mutex; stale generations (a newer
    /// discovery, config save or stop intervened) are discarded.
    pub fn finish_discovery(&mut self, outcome: DiscoveryOutcome) -> bool {
        if self.cancel_requested() {
            // Stop cancelled this walk (audit-8): its outcome —
            // success, failure or 429 — must not arm a posture or
            // a play selection for a bot being stopped.
            return false;
        }
        if outcome.generation != self.discovery_generation {
            xrf_steam::log_debug!(
                "{}: Badge scan result discarded: stale generation {} (current {}).",
                self.name,
                outcome.generation,
                self.discovery_generation
            );
            return false;
        }
        let (mut games, capped, pages_scanned, rows_scanned, scan_stats) = match outcome.result {
            Ok(result) => {
                self.discovery_deferred_until = None;
                result
            }
            Err((kind, reason)) => {
                // Fallback queue was resolved lock-free by the
                // scrape (audit-5); arm it before the play
                // selection runs inside note_badge_failure — but
                // only when this failure reaches the sustained-
                // failure threshold. A transient failure's ids
                // (a scrape snapshot taken before the threshold
                // existed, a hand-built outcome) are discarded:
                // arming them is what threw Tuesday into blind
                // farming after one HTTP 503.
                if kind == BadgeFailureKind::Other
                    && !self.farming.badge_data
                    && self.farming.next_ordinary_failure_engages_fallback()
                {
                    if let Some(ids) = &outcome.fallback_ids {
                        if !self.farming.fallback_resolved() {
                            self.farming.begin_fallback(ids);
                        }
                    }
                }
                match outcome.deferred_until {
                    Some(until) => self.note_badge_deferred(until, &reason),
                    None => {
                        self.discovery_deferred_until = None;
                        self.note_badge_failure(kind, &reason);
                    }
                }
                return false;
            }
        };
        let remaining = games.len();
        let game_word = if remaining == 1 { "game" } else { "games" };
        let badge_word = if rows_scanned == 1 { "badge" } else { "badges" };
        let page_word = if pages_scanned == 1 { "page" } else { "pages" };
        xrf_steam::log_info!(
            "{}: Badge scan completed. {remaining} {game_word} remaining ({rows_scanned} {badge_word} scanned, {pages_scanned} {page_word}).",
            self.name
        );
        xrf_steam::log_debug!("{}: Badge scan parser stats: {scan_stats}.", self.name);
        if capped {
            xrf_steam::log_warn!(
                "{}: Badge scan hit the {BADGE_PAGE_CAP}-page cap with more badges still listed; games past page {BADGE_PAGE_CAP} were not scanned and will not farm until the library shrinks below the cap.",
                self.name
            );
        }
        let prefs = self.config.farming_preferences;
        games.retain(|g| !self.idling_blacklist.contains(&g.app_id));
        if prefs & xrf_config::e_farming_preferences::FARM_PRIORITY_QUEUE_ONLY != 0 {
            games.retain(|g| self.farming_priority.contains(&g.app_id));
        }
        if prefs & xrf_config::e_farming_preferences::SKIP_UNPLAYED_GAMES != 0 {
            games.retain(|g| g.hours_played > 0.0);
        }
        let ordered =
            crate::cards::order_games(games, &self.config.farming_orders, &self.farming_priority);
        let noted: Vec<(u32, String)> =
            ordered.iter().map(|g| (g.app_id, g.name.clone())).collect();
        self.farming.set_badge_games(ordered);
        self.client.note_app_names(&noted);
        if matches!(self.state, BotState::Online | BotState::Farming) && !self.paused {
            self.apply_play_selection();
        }
        true
    }

    /// Periodic farming engine tick (called by the app's farming loop):
    /// accrues played time onto the current games, enforces
    /// MaxFarmingTime, and re-evaluates the solo/batch selection.
    /// Observe occupation transitions outside play decisions: log
    /// the block when the user starts playing on their PC, and
    /// once Steam reports the session free and the anti-flap
    /// cooldown has elapsed, resume the play selection. A manually
    /// paused bot resumes to its idle games only —
    /// apply_play_selection keeps the pause gate, so unblocking
    /// never unpauses. Driven by the farming tick (headless
    /// cadence) and by panel details polls (prompt status).
    pub fn refresh_playing_blocked(&mut self) {
        if self.sync_playing_blocked() && matches!(self.state, BotState::Online | BotState::Farming)
        {
            self.apply_play_selection();
        }
    }

    pub fn farming_tick(&mut self, elapsed: std::time::Duration) {
        // Occupation transitions are observed here even when the
        // bot is merely idling online (the common case when the
        // user starts playing on their PC).
        self.refresh_playing_blocked();
        if self.state != BotState::Farming || self.paused || self.playing_blocked {
            return;
        }
        self.farming.farmed_total += elapsed;
        if self.max_farming_time_hours > 0
            && self.farming.farmed_total
                >= std::time::Duration::from_secs(u64::from(self.max_farming_time_hours) * 3600)
        {
            // The reference stops farming when MaxFarmingTime is reached and
            // falls back to the idle games. Latch the exhaustion: the
            // budget covers the whole logon session, and without the
            // latch the next badge refresh re-entered farming and
            // tripped the limit again a minute later, flip-flopping
            // the bot between Farming and Online until relog.
            self.max_farming_exhausted = true;
            self.play_idle();
            self.state = BotState::Online;
            return;
        }
        let hours = elapsed.as_secs_f32() / 3600.0;
        let played = self.played_games.clone();
        self.farming.add_hours(&played, hours);
        // Blind-fallback rotation: move the 32-game window on
        // schedule so games past the first window farm too.
        if self.farming.advance_fallback(elapsed) {
            xrf_steam::log_debug!(
                "{}: Fallback farming rotating to the next owned-games window.",
                self.name
            );
        }
        self.apply_play_selection();
    }

    /// Start and run the initial badge discovery inline. Callers
    /// holding the bot mutex across this call should prefer the
    /// split form ([`Self::begin_start`] -> lock-free scrape ->
    /// [`Self::finish_start_discovery`]) so the badge walk does not
    /// stall the panel behind the mutex (audit-4), exactly like
    /// the periodic discovery already does.
    pub fn start(&mut self) -> Result<(), BotError> {
        // Standalone start: no app-layer epoch to recheck, so a
        // stale cancellation from an earlier stop is cleared
        // here. The split app path clears under its op lock
        // instead (see clear_cancel).
        self.clear_cancel();
        if let Some(job) = self.begin_start()? {
            let outcome = Self::scrape_discovery_guarded(&job);
            self.finish_start_discovery(outcome);
        }
        Ok(())
    }

    /// The logon half of start: everything up to (but not
    /// including) the initial badge discovery, whose job snapshot
    /// is returned for a lock-free scrape. `Ok(None)` when the bot
    /// was already live and nothing needs discovering.
    pub fn begin_start(&mut self) -> Result<Option<DiscoveryJob>, BotError> {
        if !self.config.enabled {
            // A disabled bot never starts, whatever state a stale
            // session left behind.
            if !matches!(self.state, BotState::Online | BotState::Farming) {
                self.state = BotState::Disabled;
            }
            return Err(BotError::Disabled);
        }
        if self.state == BotState::Disabled {
            // Enabled in place after being created disabled: the
            // core used to stay Disabled forever, so every start
            // (manual included) was rejected until a handle
            // replacement. Enabling is a transition to Stopped.
            self.state = BotState::Stopped;
        }
        // Starting an already-live bot is a no-op (reference semantics): a
        // second logon attempt against the live session is rejected by
        // SteamKit ("a connection is already in progress") and must
        // never tear the healthy session down.
        if (self.state == BotState::Online || self.state == BotState::Farming)
            && !self.connection_lost()
        {
            return Ok(None);
        }
        // Per-session state from any previous logon is stale now:
        // the parental resolution belongs to the old session's
        // settings and must be re-resolved from this logon's.
        self.reset_parental_cache();
        // Same for the playing-blocked verdict (the reference resets it on
        // logoff): if the user is still playing when this logon
        // lands, Steam reports it again on the new session and
        // the gate re-engages before any games-played send.
        self.playing_blocked = false;
        self.playing_blocked_app_id = 0;
        self.playing_resume_at = None;
        // NOTE: the cancel flag is NOT cleared here. The caller
        // clears a stale cancellation before the attempt (app:
        // under the op lock with an epoch recheck; standalone
        // start(): above), so a Stop signalled while this start
        // was queued survives into the attempt it cancels.
        self.state = BotState::Connecting;
        // Persona + logon presentation come from the config (the reference applies
        // them on every logon): OnlineStatus/OnlineFlags (A1),
        // GamingDeviceType + MachineName (A3/A4).
        self.client.set_persona(
            sanitize_persona_status(self.config.online_status),
            sanitize_persona_flags(self.config.online_flags),
        );
        self.client.set_logon_presentation(
            self.config.gaming_device_type,
            Some(machine_name_for(
                self.config.machine_name.as_deref(),
                &host_name(),
            )),
        );
        let login = self.config.steam_login.clone().unwrap_or_default();
        let password = self.config.steam_password.clone().unwrap_or_default();
        let logged = match self.client.log_on(&login, &password) {
            Ok(logged) => logged,
            Err(LogOnError::TokenRejected) => {
                // The stored refresh token is revoked/expired. It
                // used to brick the bot: every start presented the
                // same dead token, the rejection latched the
                // InvalidPassword terminal state, and correcting
                // the password in the panel changed nothing. Clear
                // the token and fall back to ONE credentials logon;
                // only a rejection of the credentials themselves
                // may latch the terminal state. The app layer
                // clears the token from disk via
                // refresh_token_rejected().
                xrf_steam::log_warn!(
                    "{}: Stored refresh token rejected; falling back to credentials logon.",
                    self.name
                );
                self.client.set_refresh_token(None);
                match self.client.log_on(&login, &password) {
                    Ok(logged) => logged,
                    Err(e) => {
                        self.state = BotState::Stopped;
                        return Err(BotError::LogOn(e));
                    }
                }
            }
            Err(e) => {
                // A failed logon must not leave the bot stuck "Connecting"
                // forever (seen after the InvalidPassword rejection).
                self.state = BotState::Stopped;
                return Err(BotError::LogOn(e));
            }
        };
        if logged.steam_id <= 76_561_197_960_265_728 {
            // A logon "success" without a real individual SteamID
            // (0 / the account base) is not a session: every
            // identity-keyed path (trading trust, loot, peer
            // lookup) would key on nobody/everybody.
            self.client.log_off();
            self.state = BotState::Stopped;
            return Err(BotError::LogOn(LogOnError::Other(
                "logon succeeded without a valid SteamID".into(),
            )));
        }
        self.steam_id = Some(logged.steam_id);
        self.account_name = Some(logged.account_name);
        self.state = BotState::Online;
        self.farming.farmed_total = std::time::Duration::ZERO;
        self.max_farming_exhausted = false;
        // Audit-8: the previous session's badge queue is stale the
        // moment a new logon lands. It used to survive a relogon
        // whose discovery then failed (ordinary or 429): badge_data
        // stayed true, so the bot farmed the old queue instead of
        // taking the fallback / rate-limit idle posture this
        // session's discovery outcome dictates. Clear queue +
        // badge_data + failure posture; the 429 streak and the
        // ordinary-failure count survive (a relogon must not reset
        // the backoff, nor erase a sustained-failure run — only a
        // successful discovery resets either).
        self.farming.reset_for_relogon();
        // Parental resolution is NOT run here (audit-5): the PIN
        // brute-force is KDF work and this runs under the bot
        // mutex. The discovery scrape resolves it lock-free via
        // the job's parental handle, which also populates the
        // cache awaiting_input reads.
        // Badge discovery first (real card data) — as a job for the
        // caller to scrape WITHOUT the bot mutex, like the periodic
        // path. finish_start_discovery applies the outcome and the
        // play selection (idle on a transient failure, the
        // owned-games fallback only on a sustained run).
        Ok(Some(self.begin_discovery()))
    }

    /// Apply the initial discovery outcome after a split start:
    /// the play selection runs whatever the outcome (a failed
    /// discovery idles, or falls back to the owned-games queue
    /// once failures are sustained; a paused bot idles), unless
    /// the outcome is stale — a newer
    /// operation (stop, config save, another discovery) owns the
    /// bot then and its own selection stands.
    pub fn finish_start_discovery(&mut self, outcome: DiscoveryOutcome) -> bool {
        let stale = outcome.generation != self.discovery_generation;
        let done = self.finish_discovery(outcome);
        if !stale
            && !self.cancel_requested()
            && (!done || self.paused)
            && matches!(self.state, BotState::Online | BotState::Farming)
        {
            self.apply_play_selection();
        }
        done
    }

    /// Decide what Steam sees this bot playing, reference-style: a paused bot (or
    /// one with nothing to farm) idles `GamesPlayedWhileIdle`; otherwise the
    /// CardsFarmer queue is played and the bot is Farming.
    fn apply_play_selection(&mut self) {
        // Occupied gate (the reference's IsPlayingPossible): while the user
        // plays on another client, send nothing at all — Steam
        // revoked this bot's playing session and any
        // ClientGamesPlayed now logs it off with
        // LoggedInElsewhere. Manual games, farming queue and idle
        // selection all wait; the farming tick resumes them once
        // the session is free and the cooldown has elapsed.
        self.sync_playing_blocked();
        if self.playing_blocked {
            self.played_games.clear();
            if self.state == BotState::Farming {
                self.state = BotState::Online;
            }
            return;
        }
        if let Some(manual) = self.manual_games.clone() {
            self.play_games(manual);
            if matches!(self.state, BotState::Online | BotState::Farming) {
                self.state = BotState::Online;
            }
            return;
        }
        if !self.paused && !self.max_farming_exhausted {
            if self.farming.badge_data {
                if !self.farming.games.is_empty() {
                    let apps = self.farming.select_apps(self.config.hours_until_card_drops);
                    self.play_games(apps);
                    self.state = BotState::Farming;
                    return;
                }
            } else if self.farming.discovery_failed() {
                if self.farming.rate_limited() {
                    // Rate-limited discovery (HTTP 429 with the page
                    // retries exhausted): Steam is throttling the
                    // badge scrape itself, not withholding card data
                    // for good. Farming blind would pile more load
                    // onto the limiter and misrepresent the account,
                    // so the bot takes the no-data posture — idle
                    // below, playing GamesPlayedWhileIdle — until a
                    // later discovery succeeds. The posture change
                    // is announced once per transition into it.
                    if self.farming.enter_rate_limit_idle() {
                        xrf_steam::log_debug!(
                            "{}: Badge scan rate-limited; idling until a later scan succeeds.",
                            self.name
                        );
                    }
                } else if !self.farming.fallback_allowed() {
                    // Transient ordinary failure: fewer than the
                    // threshold of consecutive failures since the
                    // last successful discovery (Tuesday's single
                    // HTTP 503 after a reconnect, following repeated
                    // successful zero-drop readings). Card data is
                    // not proven unobtainable, so the bot idles
                    // below on GamesPlayedWhileIdle and discovery
                    // retries sooner — it must not farm the owned
                    // library blind, not even from a fallback queue
                    // an earlier sustained episode already resolved.
                    // The failure line in note_badge_failure
                    // announces this posture; nothing logs here, so
                    // repeated evaluations stay quiet.
                } else if !self.farming.fallback_resolved() {
                    // The fallback exists for one situation only: badge
                    // discovery has failed ordinarily a sustained run
                    // of times since the last success, so card data is
                    // unobtainable and the owned games are farmed
                    // blind (reference parity for a persistently private
                    // profile). The initial no-data state — no
                    // discovery has completed yet — never reaches
                    // this branch and idles below instead.
                    //
                    // Resolve the owned set once per session (the reference
                    // parity): re-running the full licenses-to-PICS
                    // query on every evaluation would repeat it every
                    // farming tick for bots whose badge discovery is
                    // unavailable. The queue is games only: the raw
                    // license expansion also carries tools, SDKs,
                    // depots and Steam-internal apps, which must never
                    // be idled as if they were games.
                    // Audit-5: the owned expansion is PICS network
                    // work and must not run under the bot mutex.
                    // The scrape resolves it lock-free into the
                    // outcome (finish_discovery arms it); reaching
                    // here unresolved with a network client means
                    // no scrape outcome has supplied it yet, so
                    // idle this evaluation — the next discovery
                    // outcome arms the fallback. A cheap in-process
                    // client (no lock-free source offered) resolves
                    // inline exactly as before.
                    if self.client.owned_fallback_source().is_none() {
                        let owned = self.client.owned_app_ids();
                        let games_only = self.client.game_app_ids(&owned);
                        self.farming.begin_fallback(&games_only);
                    } else {
                        xrf_steam::log_debug!(
                            "{}: Owned-games fallback not resolved yet; idling until the next badge scan.",
                            self.name
                        );
                    }
                }
                if self.farming.fallback_allowed() && self.farming.has_fallback() {
                    let apps = self.farming.current_apps();
                    self.play_games(apps);
                    self.state = BotState::Farming;
                    return;
                }
            }
        }
        self.play_idle();
        self.state = BotState::Online;
    }

    /// The reference's idle play: the bot plays its `GamesPlayedWhileIdle`.
    fn play_idle(&mut self) {
        let idle = self.config.games_played_while_idle.clone();
        self.play_games(idle);
    }

    fn play_games(&mut self, apps: Vec<u32>) {
        // Last-line occupied gate for direct callers that bypass
        // apply_play_selection (manual PLAY, MaxFarmingTime idle):
        // a non-empty games-played send while the user plays on
        // another client logs the bot off with LoggedInElsewhere.
        // The selection is remembered by the caller (manual games,
        // farming queue, idle config) and applied on resume.
        if !apps.is_empty() {
            self.sync_playing_blocked();
            if self.playing_blocked {
                self.played_games.clear();
                return;
            }
        }
        self.client.set_games_played(&apps);
        self.played_games = apps;
    }

    /// Pause semantics: pausing stops farming and switches to the idle
    /// games; resuming re-evaluates farming.
    pub fn set_paused(&mut self, paused: bool) {
        // Pausing also stops a manual PLAY selection: manual games
        // outrank the pause gate in apply_play_selection, so leaving
        // them set kept the bot playing after Pause. Clearing on
        // every pause (even when already paused — PLAY may have been
        // issued while paused) makes Pause mean stop playing.
        if paused {
            let had_manual = self.manual_games.take().is_some();
            if self.paused {
                if had_manual && matches!(self.state, BotState::Online | BotState::Farming) {
                    self.apply_play_selection();
                }
                return;
            }
        } else if self.paused == paused {
            return;
        }
        self.paused = paused;
        if !paused {
            self.manual_games = None;
        }

        if matches!(self.state, BotState::Online | BotState::Farming) {
            self.apply_play_selection();
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// True while another client on the account holds the playing
    /// session (the user playing on their PC), including the
    /// anti-flap cooldown after Steam reports it free. The bot
    /// stays online and connected; it just does not play anything.
    pub fn playing_blocked(&self) -> bool {
        self.playing_blocked
    }

    /// The app being played on the other client while blocked
    /// (0 = unknown).
    pub fn playing_blocked_app_id(&self) -> u32 {
        self.playing_blocked_app_id
    }

    /// Fold Steam's latest playing-session verdict into the bot
    /// state (the reference's `OnPlayingSessionState` +
    /// `CheckOccupationStatus`). Called at every play decision and
    /// on the farming tick, so no send path can act on a stale
    /// verdict. Returns true exactly once, on the call where the
    /// post-unblock cooldown has elapsed and play may resume; the
    /// caller then re-applies the play selection. Unchanged
    /// verdicts are deduped (no repeated logs, no state churn).
    fn sync_playing_blocked(&mut self) -> bool {
        match self.client.playing_session_state() {
            None => {
                // No verdict this session (fresh logon, or the
                // connection carrying the old verdict died): the
                // occupied state belonged to that session and must
                // not gate this one. No resume send here — a fresh
                // logon applies its play selection itself, and a
                // dead connection is healed by reconnect.
                self.playing_blocked = false;
                self.playing_blocked_app_id = 0;
                self.playing_resume_at = None;
                false
            }
            Some((true, app_id)) => {
                if !self.playing_blocked {
                    let playing = if app_id != 0 {
                        format!(", playing app {app_id}")
                    } else {
                        String::new()
                    };
                    xrf_steam::log_info!(
                        "{}: Account occupied{playing} on another device; pausing play until it is free.",
                        self.name
                    );
                }
                self.playing_blocked = true;
                self.playing_blocked_app_id = app_id;
                // A fresh block cancels any pending resume: the
                // user closed one game and opened another inside
                // the cooldown.
                self.playing_resume_at = None;
                // Steam revoked this bot's playing session; the
                // panel must not keep showing it in-game. Nothing
                // is sent: any ClientGamesPlayed while blocked
                // logs the bot off with LoggedInElsewhere.
                self.played_games.clear();
                if self.state == BotState::Farming {
                    self.state = BotState::Online;
                }
                false
            }
            Some((false, _)) => {
                if !self.playing_blocked {
                    return false;
                }
                let now = std::time::Instant::now();
                match self.playing_resume_at {
                    None => {
                        xrf_steam::log_info!(
                            "{}: Account free again; resuming play in {}s.",
                            self.name,
                            PLAYING_UNBLOCK_COOLDOWN.as_secs()
                        );
                        self.playing_resume_at = Some(now + PLAYING_UNBLOCK_COOLDOWN);
                        false
                    }
                    Some(resume_at) if now >= resume_at => {
                        self.playing_blocked = false;
                        self.playing_blocked_app_id = 0;
                        self.playing_resume_at = None;
                        xrf_steam::log_debug!("{}: Resuming play after occupation.", self.name);
                        true
                    }
                    Some(_) => false,
                }
            }
        }
    }

    /// Replace this bot's config without touching its session
    /// (XinuRustyFarm deviation from the reference behavior, at the user's request): the
    /// persona and the current play selection are re-applied from the
    /// new config, and farming/trading/redeeming read the config fresh
    /// every cycle, so light edits — GamesPlayedWhileIdle above all —
    /// take effect immediately instead of forcing a relogon.
    pub fn apply_config(&mut self, config: BotConfig) {
        self.discovery_generation = self.discovery_generation.wrapping_add(1);
        let orders_changed = self.config.farming_orders != config.farming_orders;
        self.config = config;
        if orders_changed && self.farming.badge_data {
            // Re-order the known queue now instead of at the next
            // discovery: a FarmingOrders edit otherwise had no
            // visible effect for a whole FarmingDelay.
            let games = std::mem::take(&mut self.farming.games);
            self.farming.games = crate::cards::order_games(
                games,
                &self.config.farming_orders,
                &self.farming_priority,
            );
        }
        // Enabled toggles are state transitions, not just a flag:
        // enabling a Disabled bot makes it startable (Stopped),
        // disabling a settled bot parks it in Disabled. A live
        // session is left for the caller to stop (the app layer
        // stops it in place on a disable save).
        if self.config.enabled && self.state == BotState::Disabled {
            self.state = BotState::Stopped;
        } else if !self.config.enabled && self.state == BotState::Stopped {
            self.state = BotState::Disabled;
        }
        if matches!(self.state, BotState::Online | BotState::Farming) {
            self.client.set_persona(
                sanitize_persona_status(self.config.online_status),
                sanitize_persona_flags(self.config.online_flags),
            );
            self.apply_play_selection();
        }
    }

    /// SteamID from the successful logon, once known.
    pub fn steam_id(&self) -> Option<u64> {
        self.steam_id
    }

    /// The account name Steam confirmed at logon (canonical casing),
    /// for binding stored session tokens to their account.
    pub fn account_name(&self) -> Option<String> {
        self.account_name.clone()
    }

    /// AppIDs Steam currently sees this bot playing.
    pub fn played_games(&self) -> &[u32] {
        &self.played_games
    }

    /// AppIDs still queued for farming (including the ones being played).
    pub fn farming_queue(&self) -> Vec<u32> {
        if self.farming.badge_data {
            self.farming.games.iter().map(|g| g.app_id).collect()
        } else if self.farming.fallback_allowed() {
            self.farming.fallback.clone()
        } else {
            // Idling (no discovery yet, a transient failure, or a
            // rate limit): no queue governs, whatever an earlier
            // sustained episode resolved.
            Vec::new()
        }
    }

    /// True when the underlying connection dropped unexpectedly.
    pub fn connection_lost(&self) -> bool {
        self.client.connection_lost()
    }

    /// Wallet (balance in cents, currency code) once Steam reported it.
    pub fn wallet(&self) -> Option<(i64, i32)> {
        self.client.wallet()
    }

    /// Request free licenses; returns granted appIDs.
    pub fn request_free_license(&mut self, app_ids: &[u32]) -> Vec<u32> {
        let granted = self.client.request_free_license(app_ids);
        if !granted.is_empty() {
            self.client.invalidate_owned_games();
        }
        granted
    }

    pub fn invalidate_owned_games(&mut self) {
        self.client.invalidate_owned_games();
    }

    /// Set the persona name (the reference's NICKNAME command).
    pub fn set_nickname(&mut self, name: &str) -> bool {
        self.client.set_nickname(name)
    }

    /// The reference's PLAY: play the given games manually, suspending farming
    /// selection until resume/reset/start re-evaluates it.
    pub fn play_custom(&mut self, app_ids: Vec<u32>) {
        self.manual_games = Some(app_ids.clone());
        self.play_games(app_ids);
        if matches!(self.state, BotState::Online | BotState::Farming) {
            self.state = BotState::Online;
        }
    }

    /// The reference's RESET: drop the current farming queue and rediscover.
    pub fn reset_farming(&mut self) {
        let job = self.begin_reset();
        let outcome = Self::scrape_discovery_guarded(&job);
        self.finish_reset_discovery(outcome);
    }

    /// The reset half that needs the bot: drop the queue and
    /// snapshot a discovery job for a lock-free scrape (audit-4:
    /// RESET used to run the whole badge walk under the bot mutex).
    pub fn begin_reset(&mut self) -> DiscoveryJob {
        self.manual_games = None;
        // Audit-5 Tuesday: RESET must not reset the 429 streak —
        // a persistently throttled account would go straight back
        // to base-cadence badge walks. The ordinary-failure count
        // survives for the same reason: only a successful
        // discovery resets a sustained-failure run.
        let streak = self.farming.rate_limit_streak();
        let ordinary_streak = self.farming.ordinary_failure_streak();
        self.farming = CardsFarmer::default();
        self.farming.rate_limit_streak = streak;
        self.farming.ordinary_failure_streak = ordinary_streak;
        self.begin_discovery()
    }

    /// Apply a reset discovery outcome: on failure the play
    /// selection still runs (fallback/idle); on success
    /// finish_discovery already applied it. Stale outcomes (a
    /// newer operation intervened) change nothing.
    pub fn finish_reset_discovery(&mut self, outcome: DiscoveryOutcome) -> bool {
        let stale = outcome.generation != self.discovery_generation;
        let done = self.finish_discovery(outcome);
        if !stale
            && !done
            && !self.cancel_requested()
            && matches!(self.state, BotState::Online | BotState::Farming)
            && !self.paused
        {
            self.apply_play_selection();
        }
        done
    }

    pub fn stop(&mut self) {
        self.cancel_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.discovery_generation = self.discovery_generation.wrapping_add(1);
        self.reset_parental_cache();
        self.playing_blocked = false;
        self.playing_blocked_app_id = 0;
        self.playing_resume_at = None;
        self.played_games.clear();
        self.client.set_games_played(&[]);
        self.client.log_off();
        self.state = if self.config.enabled {
            BotState::Stopped
        } else {
            BotState::Disabled
        };
    }
}

/// Why the latest completed badge discovery failed. The play
/// selection treats the kinds differently: a sustained run of
/// ordinary failures arms the owned-games fallback (a transient
/// one idles and retries sooner), while a rate-limited one (Steam
/// throttling the badge scrape itself) puts the bot in the idle
/// posture instead — farming blind would only pile more requests
/// onto the limiter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BadgeFailureKind {
    /// Steam answered HTTP 429 and the page retries ran out.
    RateLimited,
    /// Any other genuine failure: no web session, a transport
    /// error, a non-429 HTTP status, a logged-out page.
    Other,
}

/// Counterpart of the reference's `CardsFarmer`: holds the queue of games that
/// still have cards to drop (from badge-page discovery) and decides what
/// is played — solo for games past `HoursUntilCardDrops`, batch-boosting
/// (up to 32 at once, the reference's MaxGamesPlayedConcurrently) for the rest.
/// Without badge data it falls back to the owned-games queue — but only
/// after a sustained run of ordinary discovery failures since the last
/// success (see `ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD`): the
/// initial no-data state (no discovery completed yet) and a transient
/// failure idle instead, so a slow or unlucky reading — one HTTP 503
/// after a reconnect — can never throw the bot into blind fallback
/// farming, and a rate-limited discovery idles the bot until a later
/// discovery succeeds.
#[derive(Default)]
pub struct CardsFarmer {
    games: Vec<FarmGame>,
    badge_data: bool,
    /// The latest completed badge discovery of this session failed,
    /// and why. This — not the mere absence of badge data — is what
    /// governs the bot while there is no badge data: a sustained
    /// run of ordinary failures arms the owned-games fallback, a
    /// transient one or a rate-limited one idles the bot. Cleared
    /// when a session's farming state resets; once a discovery
    /// succeeds, `badge_data` takes over and this no longer
    /// matters.
    last_failure: Option<BadgeFailureKind>,
    /// Consecutive ordinary (non-429) discovery failures since
    /// the last successful discovery. Below
    /// `ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD` the failure
    /// is treated as transient: idle on GamesPlayedWhileIdle and
    /// retry discovery sooner. At the threshold the owned-games
    /// fallback engages (reference parity for card data that is
    /// genuinely unobtainable). A successful discovery resets
    /// the count, and so does a rate-limited discovery — the
    /// threshold is a run of ordinary failures, and Steam
    /// throttling the scrape is a different posture that idles.
    /// Deliberately NOT cleared by `reset_fallback`: a relogon or
    /// RESET must not erase a sustained run (a persistently
    /// private profile behind a flaky connection would otherwise
    /// never reach the threshold), exactly like the rate-limit
    /// streak below.
    ordinary_failure_streak: u32,
    /// The bot has taken the rate-limited idle posture (and logged
    /// it). Tracked so the posture is announced once per transition
    /// into it, not on every play evaluation.
    rate_limit_idle: bool,
    /// Consecutive rate-limited discoveries since the last
    /// successful one. Drives the adaptive post-block wait (see
    /// `discovery_delay_minutes`). Deliberately NOT cleared by
    /// `reset_fallback`: a relogon must not reset the backoff and
    /// send a persistently throttled account straight back at the
    /// limiter at the base cadence.
    rate_limit_streak: u32,
    fallback: Vec<u32>,
    fallback_resolved: bool,
    /// Start of the current 32-game fallback window. Without badge
    /// data nothing marks a fallback game done, so the window
    /// rotates through the owned list (see `advance_fallback`)
    /// instead of idling the first 32 games forever while the rest
    /// never farm.
    fallback_offset: usize,
    /// Farming time accumulated toward the next window rotation.
    fallback_elapsed: std::time::Duration,
    farmed_total: std::time::Duration,
}

/// How long one fallback window farms before rotating to the next
/// 32 owned games.
const FALLBACK_ROTATION: std::time::Duration = std::time::Duration::from_secs(30 * 60);

impl CardsFarmer {
    fn set_badge_games(&mut self, games: Vec<FarmGame>) {
        self.games = games;
        self.badge_data = true;
        self.rate_limit_idle = false;
        // A successful discovery ends any failure posture, including
        // the rate-limited one: normal FarmingDelay cadence resumes
        // instead of the long post-block wait, and the ordinary-
        // failure count starts over — the next single failure is
        // transient again, never an instant fallback.
        self.last_failure = None;
        self.rate_limit_streak = 0;
        self.ordinary_failure_streak = 0;
    }

    /// Record a completed-but-failed badge discovery for this
    /// session, with its kind: the latest completed outcome always
    /// governs, so a new failure replaces the previous failure's
    /// posture.
    fn note_discovery_failure(&mut self, kind: BadgeFailureKind) {
        self.last_failure = Some(kind);
        if kind == BadgeFailureKind::RateLimited {
            self.rate_limit_streak = self.rate_limit_streak.saturating_add(1).min(16);
            // A 429 breaks the ordinary-failure run: the fallback
            // threshold is consecutive ordinary failures, and the
            // rate-limited posture idles rather than farming blind.
            self.ordinary_failure_streak = 0;
        } else {
            self.rate_limit_idle = false;
            self.ordinary_failure_streak = self.ordinary_failure_streak.saturating_add(1);
        }
    }

    /// A discovery deferred by the account latch: rate-limited
    /// posture without a streak step — only a real scrape 429
    /// advances the doubling (audit-6). The ordinary-failure
    /// count likewise does not move: no scrape ran, so there is
    /// no new evidence either way.
    fn note_discovery_deferred(&mut self) {
        self.last_failure = Some(BadgeFailureKind::RateLimited);
    }

    fn rate_limit_streak(&self) -> u32 {
        self.rate_limit_streak
    }

    fn ordinary_failure_streak(&self) -> u32 {
        self.ordinary_failure_streak
    }

    /// The owned-games fallback may govern: the latest failure is
    /// ordinary and the consecutive ordinary-failure run has
    /// reached the sustained-failure threshold.
    fn fallback_allowed(&self) -> bool {
        self.last_failure == Some(BadgeFailureKind::Other)
            && self.ordinary_failure_streak >= ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD
    }

    /// An ordinary failure is on record but still below the
    /// fallback threshold: idle and retry discovery sooner.
    fn transient_ordinary_failure(&self) -> bool {
        self.last_failure == Some(BadgeFailureKind::Other)
            && self.ordinary_failure_streak < ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD
    }

    /// One more ordinary failure would reach the threshold (or
    /// the run is already past it): that failure engages the
    /// fallback, so its scrape should resolve the owned set.
    fn next_ordinary_failure_engages_fallback(&self) -> bool {
        self.ordinary_failure_streak.saturating_add(1)
            >= ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD
    }

    fn discovery_failed(&self) -> bool {
        self.last_failure.is_some()
    }

    /// The governing discovery failure is the rate-limited kind.
    fn rate_limited(&self) -> bool {
        self.last_failure == Some(BadgeFailureKind::RateLimited)
    }

    /// Take the rate-limited idle posture; returns true only on
    /// the transition into it, so the caller announces it once.
    fn enter_rate_limit_idle(&mut self) -> bool {
        if self.rate_limit_idle {
            return false;
        }
        self.rate_limit_idle = true;
        true
    }

    /// Returns true when there is anything to farm.
    fn begin_fallback(&mut self, owned_app_ids: &[u32]) -> bool {
        self.fallback = owned_app_ids.to_vec();
        self.fallback_resolved = true;
        self.fallback_offset = 0;
        self.fallback_elapsed = std::time::Duration::ZERO;
        !self.fallback.is_empty()
    }

    /// Accrue fallback farming time; every FALLBACK_ROTATION the
    /// window advances by 32 games (wrapping), so a large library
    /// is farmed in turn. Returns true when the window moved and
    /// the play selection should be re-applied.
    fn advance_fallback(&mut self, elapsed: std::time::Duration) -> bool {
        if self.badge_data || !self.fallback_allowed() || self.fallback.len() <= 32 {
            return false;
        }
        self.fallback_elapsed += elapsed;
        if self.fallback_elapsed < FALLBACK_ROTATION {
            return false;
        }
        self.fallback_elapsed = std::time::Duration::ZERO;
        self.fallback_offset += 32;
        if self.fallback_offset >= self.fallback.len() {
            self.fallback_offset = 0;
        }
        true
    }

    fn fallback_resolved(&self) -> bool {
        self.fallback_resolved
    }

    fn has_fallback(&self) -> bool {
        !self.fallback.is_empty()
    }

    /// New session: the owned set is resolved again on first use,
    /// and no discovery has completed yet — the fallback starts
    /// disarmed. The failure streaks deliberately survive (see
    /// their field docs): only a successful discovery resets a
    /// sustained-failure run or the 429 backoff.
    fn reset_fallback(&mut self) {
        self.fallback.clear();
        self.fallback_resolved = false;
        self.fallback_offset = 0;
        self.fallback_elapsed = std::time::Duration::ZERO;
        self.last_failure = None;
        self.rate_limit_idle = false;
    }

    /// New logon session (audit-8): drop the previous session's
    /// badge queue and badge_data flag as well as the fallback, so
    /// a failed first discovery of THIS session takes the
    /// transient-idle / sustained-fallback / rate-limit posture
    /// its failure run dictates instead of farming a stale queue.
    /// The failure streaks deliberately survive.
    fn reset_for_relogon(&mut self) {
        self.games.clear();
        self.badge_data = false;
        self.reset_fallback();
    }

    fn current_apps(&self) -> Vec<u32> {
        if self.fallback.is_empty() {
            return Vec::new();
        }
        // The offset can outlive a shrinking queue (on_game_done);
        // wrap instead of returning an empty window.
        let offset = self.fallback_offset % self.fallback.len();
        self.fallback
            .iter()
            .skip(offset)
            .take(32)
            .copied()
            .collect()
    }

    /// The reference's farming selection: with a card-drop hour threshold, games at
    /// or past it are farmed one at a time (first in queue order); games
    /// below it are boosted together, closest to the threshold first.
    /// Without a threshold, the first game is farmed solo.
    fn select_apps(&self, hours_until_card_drops: u8) -> Vec<u32> {
        let threshold = f32::from(hours_until_card_drops);
        if threshold > 0.0 {
            if let Some(game) = self.games.iter().find(|g| g.hours_played >= threshold) {
                return vec![game.app_id];
            }
            let mut below: Vec<&FarmGame> = self
                .games
                .iter()
                .filter(|g| g.hours_played < threshold)
                .collect();
            below.sort_by(|a, b| b.hours_played.total_cmp(&a.hours_played));
            return below.iter().take(32).map(|g| g.app_id).collect();
        }
        self.games
            .first()
            .map(|g| vec![g.app_id])
            .unwrap_or_default()
    }

    fn add_hours(&mut self, app_ids: &[u32], hours: f32) {
        for game in &mut self.games {
            if app_ids.contains(&game.app_id) {
                game.hours_played += hours;
            }
        }
    }

    pub fn on_game_done(&mut self, app_id: u32) {
        self.games.retain(|g| g.app_id != app_id);
        self.fallback.retain(|&a| a != app_id);
    }
    pub fn is_empty(&self) -> bool {
        if self.badge_data {
            self.games.is_empty()
        } else {
            !self.fallback_allowed() || self.fallback.is_empty()
        }
    }
}

/// The reference's machine-name computation (`Bot.OnLoggedOn`): the config value
/// is a format string over `{0}` = the machine's host name, `{1}` = the
/// program identifier, `{2}` = the program version; when unset, the reference
/// uses `"{0} ({1}/{2})"`. XinuRustyFarm's identifier/version are its own
/// ("XinuRustyFarm", workspace version) — the mechanism is the reference's, the
/// product identity is this program's.
pub fn machine_name_for(config_value: Option<&str>, host_name: &str) -> String {
    let template = config_value
        .filter(|s| !s.is_empty())
        .unwrap_or("{0} ({1}/{2})");
    template
        .replace("{0}", host_name)
        .replace("{1}", "XinuRustyFarm")
        .replace("{2}", env!("CARGO_PKG_VERSION"))
}

/// This machine's host name, the way the reference's `Environment.MachineName`
/// would see it.
fn host_name() -> String {
    if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
        let name = text.trim();
        if !name.is_empty() {
            return name.to_owned();
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// Count-only convenience. This is **not** the reference's
/// trade decision: the reference's pure logic is [`trading::is_fair_exchange`] /
/// [`trading::is_trade_neutral_or_better`] (ported with the reference's tests in
/// [`trading`]), and its full `ShouldAcceptTrade` additionally needs live
/// bot/Steam state, so it is not ported. This helper merely encodes the
/// naive pre-check shape: never give items for nothing unless donations
/// are explicitly allowed.
pub fn should_accept_trade(
    items_to_give: u32,
    items_to_receive: u32,
    is_donation_allowed: bool,
) -> bool {
    if items_to_receive == 0 && items_to_give > 0 {
        return is_donation_allowed;
    }
    items_to_receive >= items_to_give
}

#[cfg(test)]
mod tests {
    use super::*;
    use xrf_steam::FakeSteamClient;

    #[test]
    fn badge_429_wait_uses_exponential_schedule_without_retry_after() {
        assert_eq!(badge_429_wait_secs(None, 1), 5);
        assert_eq!(badge_429_wait_secs(None, 2), 15);
        assert_eq!(badge_429_wait_secs(None, 3), 45);
        // Attempts past the schedule clamp to the last step.
        assert_eq!(badge_429_wait_secs(None, 4), 45);
    }

    #[test]
    fn discovery_delay_uses_block_delay_only_while_rate_limited() {
        // Normal cadence when the last discovery was not throttled.
        assert_eq!(discovery_delay_minutes(false, false, 15, 60, 0), 15);
        // A transient ordinary failure retries sooner than the
        // normal cadence, but never slower than a FarmingDelay
        // already configured below the retry interval.
        assert_eq!(
            discovery_delay_minutes(false, true, 15, 60, 0),
            TRANSIENT_DISCOVERY_RETRY_MINUTES
        );
        assert_eq!(discovery_delay_minutes(false, true, 3, 60, 0), 3);
        // Rate-limited: MinFarmingDelayAfterBlock governs, even if
        // a transient flag were somehow also set — the 429 posture
        // always wins over the sooner retry.
        assert_eq!(discovery_delay_minutes(true, false, 15, 60, 1), 60);
        assert_eq!(discovery_delay_minutes(true, true, 15, 60, 1), 60);
        // A block delay configured below the normal cadence never
        // makes discovery more frequent than normal.
        assert_eq!(discovery_delay_minutes(true, false, 15, 5, 1), 15);
        assert_eq!(discovery_delay_minutes(true, false, 15, 0, 1), 15);
        // Degenerate FarmingDelay still waits at least a minute.
        assert_eq!(discovery_delay_minutes(false, false, 0, 60, 0), 1);
        // Consecutive 429s double the block wait up to the cap:
        // a persistently throttled bot backs off instead of
        // scraping at a fixed hourly cadence forever.
        assert_eq!(discovery_delay_minutes(true, false, 15, 60, 2), 120);
        assert_eq!(discovery_delay_minutes(true, false, 15, 60, 3), 240);
        assert_eq!(discovery_delay_minutes(true, false, 15, 60, 4), 360);
        assert_eq!(discovery_delay_minutes(true, false, 15, 60, 16), 360);
        // A base above the cap is honored, never shortened.
        assert_eq!(discovery_delay_minutes(true, false, 15, 255, 1), 255);
    }

    #[test]
    fn successful_discovery_restores_normal_discovery_cadence() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.set_farming_limits(10, 15, 60);
        assert_eq!(bot.next_discovery_delay_minutes(), 15);
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        assert!(bot.badge_rate_limited());
        assert_eq!(bot.next_discovery_delay_minutes(), 60);
        // A second consecutive 429 doubles the wait, and a session
        // reset (relogon) does not reset the streak.
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        assert_eq!(bot.next_discovery_delay_minutes(), 120);
        bot.farming.reset_fallback();
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        assert_eq!(bot.next_discovery_delay_minutes(), 240);
        // The next successful discovery clears the block wait.
        bot.farming.set_badge_games(Vec::new());
        assert!(!bot.badge_rate_limited());
        assert_eq!(bot.next_discovery_delay_minutes(), 15);
    }

    #[test]
    fn item_retry_backoff_progresses_15_then_60_and_resets() {
        let t0 = std::time::Instant::now();
        let min = std::time::Duration::from_secs(60);
        let mut backoff: ItemRetryBackoff<u64> = ItemRetryBackoff::new();
        // Never failed: due immediately.
        assert!(backoff.due(&7, t0));
        // First failure: next attempt in 15 minutes, not before.
        backoff.note_failure(7, t0);
        assert!(!backoff.due(&7, t0 + min));
        assert!(!backoff.due(&7, t0 + 14 * min));
        assert!(backoff.due(&7, t0 + 15 * min));
        // Second failure: hourly from there, capped.
        backoff.note_failure(7, t0 + 15 * min);
        assert!(!backoff.due(&7, t0 + 15 * min + 59 * min));
        assert!(backoff.due(&7, t0 + 75 * min));
        // Third failure escalates to 4 hours instead of staying hourly.
        backoff.note_failure(7, t0 + 75 * min);
        assert!(!backoff.due(&7, t0 + 75 * min + 59 * min));
        assert!(!backoff.due(&7, t0 + 75 * min + 239 * min));
        assert!(backoff.due(&7, t0 + 315 * min));
        // Later failures decay to a daily probe.
        backoff.note_failure(7, t0 + 315 * min);
        assert!(!backoff.due(&7, t0 + 315 * min + 23 * 60 * min));
        assert!(backoff.due(&7, t0 + 315 * min + 24 * 60 * min));
        // Other items are unaffected.
        assert!(backoff.due(&8, t0));
        // Success resets completely.
        backoff.note_success(&7);
        assert!(backoff.due(&7, t0));
        // Disappearing from the list resets too.
        backoff.note_failure(7, t0);
        assert!(!backoff.due(&7, t0 + min));
        backoff.retain_keys(&std::collections::BTreeSet::new());
        assert!(backoff.due(&7, t0 + min));
    }

    #[test]
    fn item_retry_backoff_exhausts_after_attempt_cap() {
        let t0 = std::time::Instant::now();
        let mut backoff: ItemRetryBackoff<u64> = ItemRetryBackoff::new();
        for attempt in 1..MAX_ITEM_ATTEMPTS {
            assert_eq!(backoff.note_failure(7, t0), attempt);
            assert!(!backoff.exhausted(&7));
        }
        assert_eq!(backoff.note_failure(7, t0), MAX_ITEM_ATTEMPTS);
        assert!(backoff.exhausted(&7));
        // Disappearing from Steam's list resets even an exhausted item.
        backoff.retain_keys(&std::collections::BTreeSet::new());
        assert!(!backoff.exhausted(&7));
        assert_eq!(backoff.failures(&7), 0);
    }

    #[test]
    fn badge_429_wait_honors_retry_after_with_cap() {
        assert_eq!(badge_429_wait_secs(Some(30), 1), 30);
        assert_eq!(badge_429_wait_secs(Some(30), 3), 30);
        assert_eq!(
            badge_429_wait_secs(Some(3600), 1),
            BADGE_429_RETRY_AFTER_CAP_SECS
        );
    }

    #[test]
    fn disabled_bot_refuses_to_start() {
        let mut bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        assert!(matches!(bot.start(), Err(BotError::Disabled)));
    }

    #[test]
    fn enabling_a_disabled_bot_in_place_makes_it_startable() {
        // Created disabled, enabled by an in-place config apply:
        // the core must leave Disabled or every start is rejected.
        let mut bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        assert_eq!(bot.state, BotState::Disabled);
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        bot.apply_config(cfg);
        assert_eq!(bot.state, BotState::Stopped);
        bot.start().unwrap();
        assert!(matches!(bot.state, BotState::Online | BotState::Farming));
        // Symmetric disable: apply while live, stop settles Disabled,
        // start refuses, re-enable makes it startable again.
        let mut cfg = bot.config.clone();
        cfg.enabled = false;
        bot.apply_config(cfg);
        bot.stop();
        assert_eq!(bot.state, BotState::Disabled);
        assert!(matches!(bot.start(), Err(BotError::Disabled)));
        let mut cfg = bot.config.clone();
        cfg.enabled = true;
        bot.apply_config(cfg);
        assert_eq!(bot.state, BotState::Stopped);
        bot.start().unwrap();
        bot.stop();
        assert_eq!(bot.state, BotState::Stopped);
    }

    #[test]
    fn fallback_window_rotates_through_the_owned_list() {
        let mut farmer = CardsFarmer::default();
        // The fallback governs only after a sustained run of
        // ordinary failures; rotation follows that posture.
        for _ in 0..ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD {
            farmer.note_discovery_failure(BadgeFailureKind::Other);
        }
        let owned: Vec<u32> = (1..=70).collect();
        assert!(farmer.begin_fallback(&owned));
        assert_eq!(farmer.current_apps(), (1..=32).collect::<Vec<_>>());
        // Not yet: rotation needs a full interval of farming time.
        assert!(!farmer.advance_fallback(std::time::Duration::from_secs(60)));
        assert_eq!(farmer.current_apps().first(), Some(&1));
        assert!(farmer.advance_fallback(FALLBACK_ROTATION));
        assert_eq!(farmer.current_apps(), (33..=64).collect::<Vec<_>>());
        assert!(farmer.advance_fallback(FALLBACK_ROTATION));
        assert_eq!(farmer.current_apps(), (65..=70).collect::<Vec<_>>());
        // Wraps back to the start.
        assert!(farmer.advance_fallback(FALLBACK_ROTATION));
        assert_eq!(farmer.current_apps().first(), Some(&1));
        // A queue that fits in one window never rotates.
        let mut small = CardsFarmer::default();
        for _ in 0..ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD {
            small.note_discovery_failure(BadgeFailureKind::Other);
        }
        assert!(small.begin_fallback(&[10, 20]));
        assert!(!small.advance_fallback(FALLBACK_ROTATION * 2));
        assert_eq!(small.current_apps(), vec![10, 20]);
    }

    #[test]
    fn rejected_refresh_token_falls_back_to_credentials_once() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        let mut client = FakeSteamClient::default();
        client.set_reject_refresh_token(true);
        let mut bot = Bot::new("b", cfg, client);
        bot.set_refresh_token(Some("dead-token".into()));
        bot.start().unwrap();
        assert!(matches!(bot.state, BotState::Online | BotState::Farming));
        // Exactly two attempts: the dead token, then credentials.
        assert_eq!(bot.client.logon_attempts(), 2);
        assert!(bot.refresh_token_rejected());
        bot.stop();
    }

    #[test]
    fn rejected_token_then_rejected_credentials_reports_invalid_password() {
        // Empty login = credentials Steam rejects. The terminal
        // error must be the credentials rejection, not the token's,
        // and the fallback must not loop.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        let mut client = FakeSteamClient::default();
        client.set_reject_refresh_token(true);
        let mut bot = Bot::new("b", cfg, client);
        bot.set_refresh_token(Some("dead-token".into()));
        let err = bot.start().unwrap_err();
        assert!(
            matches!(err, BotError::LogOn(LogOnError::InvalidPassword)),
            "{err:?}"
        );
        assert_eq!(bot.client.logon_attempts(), 2);
        assert_eq!(bot.state, BotState::Stopped);
    }

    #[test]
    fn enabled_bot_logs_on_and_idles_after_one_failed_discovery() {
        // The fake web session never materializes, so the logon
        // discovery fails ordinarily — once. That is transient:
        // the bot stays Online idling (no idle games configured
        // here) with a sooner discovery retry, instead of farming
        // its owned library blind.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.start().unwrap();
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.played_games().is_empty());
        assert!(bot.farming_queue().is_empty());
        assert_eq!(
            bot.next_discovery_delay_minutes(),
            TRANSIENT_DISCOVERY_RETRY_MINUTES
        );
        bot.stop();
        assert_eq!(bot.state, BotState::Stopped);
    }

    /// A client whose owned set mixes a game with non-games and
    /// whose game filter drops the non-games, for the fallback tests.
    struct MixedLibraryClient {
        inner: FakeSteamClient,
    }

    impl SteamClient for MixedLibraryClient {
        fn log_on(
            &mut self,
            login: &str,
            password: &str,
        ) -> Result<xrf_steam::LoggedOn, LogOnError> {
            self.inner.log_on(login, password)
        }
        fn log_off(&mut self) {
            self.inner.log_off()
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn owned_app_ids(&self) -> Vec<u32> {
            vec![730, 211, 760]
        }
        fn game_app_ids(&self, ids: &[u32]) -> Vec<u32> {
            ids.iter().copied().filter(|id| *id == 730).collect()
        }
        fn set_games_played(&mut self, app_ids: &[u32]) {
            self.inner.set_games_played(app_ids)
        }
        fn set_persona(&mut self, status: i32, flags: i32) {
            self.inner.set_persona(status, flags)
        }
        fn set_logon_presentation(
            &mut self,
            gaming_device_type: i32,
            machine_name: Option<String>,
        ) {
            self.inner
                .set_logon_presentation(gaming_device_type, machine_name)
        }
    }

    #[test]
    fn no_fallback_before_the_first_discovery_completes() {
        // The initial no-data state: no badge discovery has completed
        // for this session, so the play selection must idle — the
        // fallback arms only on a genuine discovery failure, never
        // on a reading that has merely not happened yet.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.state = BotState::Online;
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
    }

    #[test]
    fn successful_discovery_keeps_the_fallback_disarmed() {
        // A successful discovery (here: zero drops) puts the badge
        // path in charge for the session; a later failure keeps the
        // previous badge data and must not resurrect the fallback.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.state = BotState::Online;
        bot.farming.set_badge_games(Vec::new());
        bot.farming.note_discovery_failure(BadgeFailureKind::Other);
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
    }

    #[test]
    fn audit8_relogon_drops_stale_badge_queue_before_failed_discovery() {
        // Previous session farmed 570 from badge data. A relogon
        // whose first discovery fails ordinarily must idle on the
        // idle games (one failure is transient) and, once failures
        // are sustained, take the fallback posture (730) — never
        // the stale badge queue either way; a 429 first discovery
        // must idle, also never 570.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("pw".into());
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.farming.set_badge_games(vec![FarmGame {
            app_id: 570,
            name: "Dota 2".into(),
            hours_played: 0.0,
            cards_remaining: 3,
            badge_level: 1,
        }]);
        bot.start().unwrap();
        // One ordinary failure after the relogon: transient idle,
        // neither the stale 570 queue nor the blind fallback.
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.farming_queue().is_empty());
        assert_eq!(bot.played_games(), &vec![440]);
        // Sustained ordinary failures engage the fallback.
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.farming_queue(), vec![730]);
        assert_eq!(bot.played_games(), &vec![730]);
        bot.stop();
        // 429 arm: reset as a relogon does, then the rate-limited
        // posture idles instead of farming the old queue.
        bot.farming.set_badge_games(vec![FarmGame {
            app_id: 570,
            name: "Dota 2".into(),
            hours_played: 0.0,
            cards_remaining: 3,
            badge_level: 1,
        }]);
        bot.farming.reset_for_relogon();
        bot.state = BotState::Online;
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        bot.apply_play_selection();
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
    }

    #[test]
    fn audit8_cancelled_discovery_outcome_is_discarded() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.state = BotState::Online;
        let job = bot.begin_discovery();
        bot.cancel_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let outcome = DiscoveryOutcome {
            generation: job.generation,
            result: Err((BadgeFailureKind::Other, "cancelled".into())),
            fallback_ids: Some(vec![730]),
            deferred_until: None,
        };
        assert!(!bot.finish_start_discovery(outcome));
        assert!(bot.farming_queue().is_empty());
        assert!(!bot.farming.discovery_failed());
    }

    #[test]
    fn begin_start_does_not_erase_a_queued_stop_cancellation() {
        // A Stop signalled while the start was queued must
        // survive into the attempt: begin_start no longer
        // clears the flag (the caller clears stale cancels
        // before the attempt, under its own synchronization).
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.cancel_flag
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let job = bot.begin_start().unwrap();
        assert!(bot.cancel_requested(), "queued Stop was erased");
        if let Some(job) = job {
            let outcome = Bot::<FakeSteamClient>::scrape_discovery_guarded(&job);
            assert!(!bot.finish_start_discovery(outcome));
        }
        // The explicit clear is the caller's fresh-start signal.
        bot.stop();
        bot.clear_cancel();
        assert!(!bot.cancel_requested());
        bot.start().unwrap();
        bot.stop();
    }

    #[test]
    fn fallback_queue_contains_games_only() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.start().unwrap();
        // The fake web session never materializes, so the start-time
        // discovery failed ordinarily — once, which is transient:
        // no fallback yet. Two more consecutive failures make it
        // sustained and the fallback engages — but 211 (an SDK) and
        // 760 (a Steam-internal app) are owned without being games:
        // only 730 may be fallback-farmed.
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.farming_queue().is_empty());
        bot.note_badge_failure(BadgeFailureKind::Other, "no web session");
        bot.note_badge_failure(BadgeFailureKind::Other, "no web session");
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.farming_queue(), vec![730]);
        assert_eq!(bot.played_games(), &vec![730]);
        bot.stop();
    }

    #[test]
    fn rate_limited_discovery_idles_instead_of_farming_the_fallback() {
        // A discovery that failed only because Steam rate-limited
        // the scrape (HTTP 429, retries exhausted) must not arm the
        // fallback: the bot idles on its GamesPlayedWhileIdle even
        // though it owns a farmable game (730 via MixedLibraryClient),
        // and the fallback queue is not even built.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.state = BotState::Online;
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        assert!(!bot.farming.fallback_resolved());
    }

    #[test]
    fn sustained_ordinary_discovery_failures_farm_the_fallback() {
        // The reference-parity posture, gated on persistence: ordinary
        // failures below the threshold idle on the idle games;
        // reaching it arms the games-only fallback.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.state = BotState::Online;
        for _ in 1..ORDINARY_DISCOVERY_FAILURE_FALLBACK_THRESHOLD {
            bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
            assert_eq!(bot.state, BotState::Online);
            assert_eq!(bot.played_games(), &vec![440]);
            assert!(bot.farming_queue().is_empty());
        }
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![730]);
        assert_eq!(bot.farming_queue(), vec![730]);
    }

    #[test]
    fn one_failure_after_successful_zero_drop_discovery_idles_not_farms() {
        // Tuesday regression (2026-12-22): repeated badge
        // discoveries succeeded with zero card drops, the
        // connection dropped, and the first discovery after the
        // relogon answered HTTP 503 — one ordinary failure threw
        // the bot into blind fallback farming of 136 owned games.
        // Now that failure idles on GamesPlayedWhileIdle with a
        // sooner discovery retry; only a sustained run engages
        // the fallback, and a success resets the count.
        fn fail_discovery(bot: &mut Bot<MixedLibraryClient>, kind: BadgeFailureKind) {
            let job = bot.begin_discovery();
            let outcome = DiscoveryOutcome {
                generation: job.generation,
                result: Err((kind, "HTTP 503".into())),
                // Even with the owned set already resolved, a
                // sub-threshold failure must not arm it.
                fallback_ids: Some(vec![730]),
                deferred_until: None,
            };
            assert!(!bot.finish_discovery(outcome));
        }

        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.set_farming_limits(10, 15, 60);
        bot.state = BotState::Online;
        // Successful discovery, zero games with card drops.
        bot.farming.set_badge_games(Vec::new());
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        // Connection lost + relogon: badge data is dropped, then
        // the first discovery fails ordinarily (HTTP 503).
        bot.farming.reset_for_relogon();
        fail_discovery(&mut bot, BadgeFailureKind::Other);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        assert!(!bot.farming.fallback_resolved());
        assert_eq!(
            bot.next_discovery_delay_minutes(),
            TRANSIENT_DISCOVERY_RETRY_MINUTES
        );
        // A second consecutive failure is still transient.
        fail_discovery(&mut bot, BadgeFailureKind::Other);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        // The third makes it sustained: the fallback engages and
        // the cadence returns to the normal FarmingDelay.
        fail_discovery(&mut bot, BadgeFailureKind::Other);
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![730]);
        assert_eq!(bot.farming_queue(), vec![730]);
        assert_eq!(bot.next_discovery_delay_minutes(), 15);
        // A successful discovery resets the count: after another
        // relogon, one ordinary failure is transient again.
        bot.farming.set_badge_games(Vec::new());
        assert_eq!(bot.farming.ordinary_failure_streak(), 0);
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot.farming.reset_for_relogon();
        fail_discovery(&mut bot, BadgeFailureKind::Other);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        // A rate-limited discovery still idles under the long
        // block delay, and breaks the ordinary-failure run.
        fail_discovery(&mut bot, BadgeFailureKind::RateLimited);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        assert_eq!(bot.farming.ordinary_failure_streak(), 0);
        assert_eq!(bot.next_discovery_delay_minutes(), 60);
    }

    #[test]
    fn success_after_rate_limiting_restores_the_badge_path() {
        // While rate-limited the bot idles; once a discovery
        // succeeds, badge data takes over: with drops remaining it
        // farms the badge queue — not the idle games, not the
        // fallback.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.state = BotState::Online;
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot.farming.set_badge_games(vec![FarmGame {
            app_id: 570,
            name: "Dota 2".into(),
            hours_played: 0.0,
            cards_remaining: 3,
            badge_level: 1,
        }]);
        bot.apply_play_selection();
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![570]);
    }

    #[test]
    fn failure_kind_switch_moves_the_bot_between_idle_and_fallback() {
        // The governing posture is always the latest completed
        // discovery outcome: sustained ordinary failures after a
        // rate limit engage the fallback, and a rate limit after
        // that leaves the fallback and idles again — breaking the
        // ordinary run, so the next single ordinary failure idles
        // instead of resuming the resolved fallback queue.
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.games_played_while_idle = vec![440];
        let client = MixedLibraryClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.state = BotState::Online;
        bot.note_badge_failure(BadgeFailureKind::RateLimited, "HTTP 429");
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        // One ordinary failure after the rate limit: transient.
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        // Sustained ordinary failures engage the fallback.
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![730]);
        // A rate limit idles again and hides the fallback queue.
        bot.note_badge_failure(BadgeFailureKind::RateLimited, "HTTP 429");
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
        // The 429 broke the run: one ordinary failure must not
        // resume blind farming from the resolved queue.
        bot.note_badge_failure(BadgeFailureKind::Other, "HTTP 503");
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.farming_queue().is_empty());
    }

    #[test]
    fn parental_resolution_validates_and_recovers() {
        use xrf_steam::ParentalSettings;
        let salt = b"core-salt".to_vec();
        let stored = xrf_config::crypto::hash_parental(
            xrf_config::e_hashing_method::PBKDF2,
            b"0007",
            &salt,
            32,
        );
        let settings = ParentalSettings {
            is_enabled: true,
            password_hash: stored,
            salt,
            hash_type: 4,
        };
        // No config code: the reference brute-force recovers the PIN.
        let mut client = FakeSteamClient::default();
        client.set_parental_settings(Some(settings.clone()));
        let bot = Bot::new("b", BotConfig::default(), client);
        let resolution = bot.parental_resolution();
        assert!(resolution.active);
        assert_eq!(resolution.code.as_deref(), Some("0007"));
        // A correct config code validates directly.
        let mut cfg = BotConfig::default();
        cfg.steam_parental_code = Some("0007".into());
        let mut client = FakeSteamClient::default();
        client.set_parental_settings(Some(settings.clone()));
        let bot = Bot::new("b", cfg, client);
        assert_eq!(bot.parental_resolution().code.as_deref(), Some("0007"));
        // Disabled parental (or none reported) stays inactive.
        let mut client = FakeSteamClient::default();
        client.set_parental_settings(Some(ParentalSettings {
            is_enabled: false,
            ..settings
        }));
        let bot = Bot::new("b", BotConfig::default(), client);
        assert!(!bot.parental_resolution().active);
        let bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        assert!(!bot.parental_resolution().active);
    }

    /// A client whose invite actions always fail (Steam refusing),
    /// counting attempts so the backoff can be observed.
    struct FailingInviteClient {
        inner: FakeSteamClient,
        attempts: u32,
    }

    impl SteamClient for FailingInviteClient {
        fn log_on(
            &mut self,
            login: &str,
            password: &str,
        ) -> Result<xrf_steam::LoggedOn, LogOnError> {
            self.inner.log_on(login, password)
        }
        fn log_off(&mut self) {
            self.inner.log_off()
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn owned_app_ids(&self) -> Vec<u32> {
            self.inner.owned_app_ids()
        }
        fn owned_games(&self) -> Vec<(u32, String)> {
            self.inner.owned_games()
        }
        fn set_games_played(&mut self, app_ids: &[u32]) {
            self.inner.set_games_played(app_ids)
        }
        fn set_persona(&mut self, status: i32, flags: i32) {
            self.inner.set_persona(status, flags)
        }
        fn set_logon_presentation(
            &mut self,
            gaming_device_type: i32,
            machine_name: Option<String>,
        ) {
            self.inner
                .set_logon_presentation(gaming_device_type, machine_name)
        }
        fn friend_invites(&self) -> Vec<u64> {
            self.inner.friend_invites()
        }
        fn group_invites(&self) -> Vec<u64> {
            self.inner.group_invites()
        }
        fn decline_friend_invite(&mut self, _steam_id: u64) -> bool {
            self.attempts += 1;
            false
        }
        fn decline_group_invite(&mut self, _clan_id: u64) -> bool {
            self.attempts += 1;
            false
        }
    }

    #[test]
    fn failed_invite_actions_back_off_instead_of_retrying_every_minute() {
        use xrf_config::e_bot_behaviour;
        let mut inner = FakeSteamClient::default();
        inner.set_invites(vec![222], vec![333]);
        let client = FailingInviteClient { inner, attempts: 0 };
        let mut cfg = BotConfig::default();
        cfg.bot_behaviour = e_bot_behaviour::REJECT_INVALID_FRIEND_INVITES
            | e_bot_behaviour::REJECT_INVALID_GROUP_INVITES;
        let mut bot = Bot::new("b", cfg, client);
        let t0 = std::time::Instant::now();
        let min = std::time::Duration::from_secs(60);
        // First round: both invites attempted, both fail.
        bot.process_friend_invites_at(999, t0);
        assert_eq!(bot.client.attempts, 2);
        // The next minute ticks do not retry them.
        bot.process_friend_invites_at(999, t0 + min);
        bot.process_friend_invites_at(999, t0 + 14 * min);
        assert_eq!(bot.client.attempts, 2);
        // After 15 minutes they are due again; failing again defers
        // the following attempt by a full hour.
        bot.process_friend_invites_at(999, t0 + 15 * min);
        assert_eq!(bot.client.attempts, 4);
        bot.process_friend_invites_at(999, t0 + 15 * min + 59 * min);
        assert_eq!(bot.client.attempts, 4);
        bot.process_friend_invites_at(999, t0 + 75 * min);
        assert_eq!(bot.client.attempts, 6);
    }

    #[test]
    fn friend_invites_follow_bot_behaviour() {
        use xrf_config::{e_bot_access, e_bot_behaviour};
        // 111 has Operator access (>= FamilySharing) -> accepted.
        // 222 is a stranger: declined only with the reject flag.
        // 333 is a clan: declined only with the group reject flag.
        let mut client = FakeSteamClient::default();
        client.set_invites(vec![111, 222], vec![333]);
        let mut cfg = BotConfig::default();
        cfg.steam_user_permissions
            .insert(111, e_bot_access::OPERATOR);
        cfg.bot_behaviour = e_bot_behaviour::REJECT_INVALID_FRIEND_INVITES
            | e_bot_behaviour::REJECT_INVALID_GROUP_INVITES;
        let mut bot = Bot::new("b", cfg, client);
        bot.process_friend_invites(999);
        assert_eq!(bot.client.accepted_invites(), &[111]);
        assert_eq!(bot.client.declined_friend_invites(), &[222]);
        assert_eq!(bot.client.declined_group_invites(), &[333]);

        // Without the flags, strangers and clans are left pending.
        let mut client = FakeSteamClient::default();
        client.set_invites(vec![222], vec![333]);
        let mut bot = Bot::new("b", BotConfig::default(), client);
        bot.process_friend_invites(999);
        assert!(bot.client.declined_friend_invites().is_empty());
        assert!(bot.client.declined_group_invites().is_empty());
        assert_eq!(bot.client.friend_invites(), vec![222]);
    }

    #[test]
    fn should_ack_chat_message_matches_reference() {
        use xrf_config::e_bot_behaviour;
        let mut cfg = BotConfig::default();
        cfg.bot_behaviour = e_bot_behaviour::MARK_BOT_MESSAGES_AS_READ;
        let bot = Bot::new("b", cfg, FakeSteamClient::default());
        assert!(bot.should_ack_chat_message(555, &[555, 666]));
        assert!(!bot.should_ack_chat_message(777, &[555, 666]));
        let mut cfg = BotConfig::default();
        cfg.bot_behaviour = e_bot_behaviour::MARK_RECEIVED_MESSAGES_AS_READ;
        let bot = Bot::new("b", cfg, FakeSteamClient::default());
        assert!(bot.should_ack_chat_message(777, &[]));
        let bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        assert!(!bot.should_ack_chat_message(555, &[555]));
    }

    #[test]
    fn get_access_ladder() {
        use xrf_config::{e_bot_access, e_bot_user_access};
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        cfg.steam_user_permissions.insert(111, e_bot_access::MASTER);
        cfg.steam_user_permissions
            .insert(222, e_bot_access::OPERATOR);
        cfg.steam_user_permissions.insert(333, e_bot_access::NONE);
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.set_family_sharing_ids([444].into_iter().collect());
        // The global owner outranks every config entry.
        assert_eq!(bot.get_access(999, 999), e_bot_user_access::OWNER);
        assert_eq!(bot.get_access(111, 999), e_bot_user_access::MASTER);
        assert_eq!(bot.get_access(222, 999), e_bot_user_access::OPERATOR);
        // An explicit None entry wins over family sharing fallback.
        assert_eq!(bot.get_access(333, 999), e_bot_user_access::NONE);
        assert_eq!(bot.get_access(444, 999), e_bot_user_access::FAMILY_SHARING);
        assert_eq!(bot.get_access(555, 999), e_bot_user_access::NONE);
        assert_eq!(bot.get_access(0, 999), e_bot_user_access::NONE);
        // No owner configured: nobody is Owner.
        assert_eq!(bot.get_access(999, 0), e_bot_user_access::NONE);
    }

    #[test]
    fn machine_name_formatting() {
        // reference default: "{0} ({1}/{2})" with host name + identity.
        assert_eq!(
            machine_name_for(None, "serperku"),
            format!("serperku (XinuRustyFarm/{})", env!("CARGO_PKG_VERSION"))
        );
        // A config format string is honored verbatim.
        assert_eq!(
            machine_name_for(Some("Bot di {0}"), "serperku"),
            "Bot di serperku"
        );
        assert_eq!(machine_name_for(Some("Statis"), "serperku"), "Statis");
    }

    #[test]
    fn start_forwards_logon_presentation() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        cfg.gaming_device_type = 544; // SteamDeck
        cfg.machine_name = Some("Mesin {0}".into());
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.start().unwrap();
        let (device, name) = bot.client.logon_presentation().unwrap();
        assert_eq!(*device, 544);
        let name = name.as_deref().unwrap();
        assert!(name.starts_with("Mesin "), "machine name formatted: {name}");
        assert!(!name.contains("{0}"), "placeholder substituted: {name}");
        bot.stop();
    }

    #[test]
    fn start_forwards_config_persona_to_client() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        cfg.online_status = xrf_config::e_persona_state::AWAY;
        cfg.online_flags = 256;
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.start().unwrap();
        assert_eq!(bot.client.persona(), Some((3, 256)));
        bot.stop();
    }

    #[test]
    fn apply_config_keeps_session_and_reapplies_idle_and_persona() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("secret".into());
        cfg.games_played_while_idle = vec![730];
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.start().unwrap();
        bot.set_paused(true);
        assert_eq!(bot.played_games(), &vec![730]);
        let mut new_cfg = bot.config.clone();
        new_cfg.games_played_while_idle = vec![440];
        new_cfg.online_status = xrf_config::e_persona_state::AWAY;
        new_cfg.online_flags = 256;
        bot.apply_config(new_cfg);
        // Same session (no relogon happened — the fake client would have
        // recorded one), persona forwarded, idle games switched at once.
        assert_eq!(bot.client.persona(), Some((3, 256)));
        assert_eq!(bot.played_games(), &vec![440]);
        assert!(bot.is_paused());
        bot.stop();
    }

    struct ZeroIdClient {
        inner: FakeSteamClient,
    }
    impl SteamClient for ZeroIdClient {
        fn log_on(
            &mut self,
            _login: &str,
            _password: &str,
        ) -> Result<xrf_steam::LoggedOn, LogOnError> {
            Ok(xrf_steam::LoggedOn {
                steam_id: 0,
                account_name: "zero".into(),
            })
        }
        fn log_off(&mut self) {
            self.inner.log_off()
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn owned_app_ids(&self) -> Vec<u32> {
            Vec::new()
        }
        fn set_games_played(&mut self, app_ids: &[u32]) {
            self.inner.set_games_played(app_ids)
        }
    }

    #[test]
    fn logon_without_valid_steam_id_is_not_online() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        let mut bot = Bot::new(
            "b",
            cfg,
            ZeroIdClient {
                inner: FakeSteamClient::default(),
            },
        );
        assert!(bot.start().is_err());
        assert_eq!(bot.state, BotState::Stopped);
        assert_eq!(bot.steam_id, None);
    }

    #[test]
    fn invalid_persona_values_clamp_to_defaults() {
        assert_eq!(super::sanitize_persona_status(99), 1);
        assert_eq!(super::sanitize_persona_status(3), 3);
        assert_eq!(super::sanitize_persona_flags(-5), 0);
        assert_eq!(super::sanitize_persona_flags(256), 256);
    }

    #[test]
    fn trade_master_rule() {
        assert!(!should_accept_trade(3, 0, false));
        assert!(should_accept_trade(3, 0, true));
        assert!(should_accept_trade(2, 2, false));
        assert!(!should_accept_trade(3, 2, false));
    }

    /// A started bot idling its GamesPlayedWhileIdle (paused, so
    /// the fallback queue from the failed start-time discovery
    /// does not farm): the posture Main is in when the user starts
    /// playing on their PC.
    fn occupied_test_bot() -> Bot<FakeSteamClient> {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        cfg.games_played_while_idle = vec![440];
        let mut bot = Bot::new("b", cfg, FakeSteamClient::default());
        bot.start().unwrap();
        bot.set_paused(true);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot
    }

    fn assert_no_nonempty_send_since(bot: &Bot<FakeSteamClient>, mark: usize) {
        for sent in &bot.client.games_played_history()[mark..] {
            assert!(
                sent.is_empty(),
                "non-empty games-played sent while occupied: {sent:?}"
            );
        }
    }

    #[test]
    fn pause_stops_manual_play() {
        let mut bot = occupied_test_bot();
        bot.set_paused(false);
        bot.play_custom(vec![730]);
        assert_eq!(bot.played_games(), &vec![730]);
        bot.set_paused(true);
        assert_eq!(
            bot.played_games(),
            &vec![440],
            "pause returns to idle games"
        );
        // PLAY while paused, then Pause again: still stops.
        bot.play_custom(vec![730]);
        assert_eq!(bot.played_games(), &vec![730]);
        bot.set_paused(true);
        assert_eq!(bot.played_games(), &vec![440]);
    }

    #[test]
    fn playing_blocked_gates_every_play_path() {
        let mut bot = occupied_test_bot();
        // The user starts playing app 570 on their PC.
        bot.client.set_playing_session(Some((true, 570)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        assert_eq!(bot.playing_blocked_app_id(), 570);
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.played_games().is_empty());
        let mark = bot.client.games_played_history().len();
        // Every path that could send games-played, exercised while
        // occupied: none may send a non-empty selection (that
        // would log the bot off with LoggedInElsewhere).
        bot.apply_play_selection();
        bot.set_paused(false);
        bot.farming_tick(std::time::Duration::from_secs(60));
        let _ = bot.refresh_farming();
        bot.reset_farming();
        bot.play_custom(vec![730]);
        let mut new_cfg = bot.config.clone();
        new_cfg.games_played_while_idle = vec![730];
        bot.apply_config(new_cfg);
        bot.set_paused(true);
        bot.set_paused(false);
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert_no_nonempty_send_since(&bot, mark);
        assert!(bot.playing_blocked());
        assert!(bot.played_games().is_empty());
        assert_eq!(bot.state, BotState::Online);
        bot.stop();
    }

    #[test]
    fn resume_after_unblock_waits_for_the_cooldown() {
        let mut bot = occupied_test_bot();
        bot.client.set_playing_session(Some((true, 570)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        // Game closed on the PC: Steam reports the session free,
        // but the anti-flap cooldown keeps the gate shut.
        bot.client.set_playing_session(Some((false, 0)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        assert!(bot.played_games().is_empty());
        // Re-blocking inside the cooldown (user opened another
        // game) cancels the pending resume and updates the app.
        bot.client.set_playing_session(Some((true, 730)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        assert_eq!(bot.playing_blocked_app_id(), 730);
        assert!(bot.playing_resume_at.is_none());
        // Free again; once the cooldown has elapsed the tick
        // resumes the idle selection on its own.
        bot.client.set_playing_session(Some((false, 0)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        bot.playing_resume_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(!bot.playing_blocked());
        assert_eq!(bot.playing_blocked_app_id(), 0);
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot.stop();
    }

    #[test]
    fn manual_pause_is_not_overridden_by_unblocking() {
        let mut bot = occupied_test_bot();
        // Give the bot real badge data so unpausing would farm.
        bot.farming.set_badge_games(vec![FarmGame {
            app_id: 570,
            name: "Dota 2".into(),
            hours_played: 0.0,
            cards_remaining: 3,
            badge_level: 1,
        }]);
        bot.set_paused(false);
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![570]);
        // Occupied mid-farming: state drops to Online, nothing sent.
        bot.client.set_playing_session(Some((true, 730)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.played_games().is_empty());
        // The user pauses manually while occupied; unblocking must
        // resume to the idle games, never back into farming.
        bot.set_paused(true);
        bot.client.set_playing_session(Some((false, 0)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        bot.playing_resume_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(!bot.playing_blocked());
        assert!(bot.is_paused());
        assert_eq!(bot.state, BotState::Online);
        assert_eq!(bot.played_games(), &vec![440]);
        bot.stop();
    }

    #[test]
    fn unpausing_while_occupied_waits_for_resume() {
        let mut bot = occupied_test_bot();
        bot.farming.set_badge_games(vec![FarmGame {
            app_id: 570,
            name: "Dota 2".into(),
            hours_played: 0.0,
            cards_remaining: 3,
            badge_level: 1,
        }]);
        bot.client.set_playing_session(Some((true, 730)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        // Unpause while occupied: farming must not start until the
        // session is free and the cooldown has elapsed.
        bot.set_paused(false);
        assert!(bot.played_games().is_empty());
        bot.client.set_playing_session(Some((false, 0)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.played_games().is_empty());
        bot.playing_resume_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert_eq!(bot.state, BotState::Farming);
        assert_eq!(bot.played_games(), &vec![570]);
        bot.stop();
    }

    #[test]
    fn playing_blocked_resets_on_stop_and_start() {
        let mut bot = occupied_test_bot();
        bot.client.set_playing_session(Some((true, 570)));
        bot.farming_tick(std::time::Duration::from_secs(60));
        assert!(bot.playing_blocked());
        bot.stop();
        assert!(!bot.playing_blocked());
        assert_eq!(bot.playing_blocked_app_id(), 0);
        // A fresh logon starts with no verdict (the reference resets on
        // logoff): play selection proceeds normally.
        bot.start().unwrap();
        assert!(!bot.playing_blocked());
        assert!(!bot.played_games().is_empty());
        bot.stop();
    }

    /// A client that always reports the account occupied, as if
    /// Steam sent the blocked verdict during logon itself.
    struct OccupiedClient {
        inner: FakeSteamClient,
    }

    impl SteamClient for OccupiedClient {
        fn log_on(
            &mut self,
            login: &str,
            password: &str,
        ) -> Result<xrf_steam::LoggedOn, LogOnError> {
            self.inner.log_on(login, password)
        }
        fn log_off(&mut self) {
            self.inner.log_off()
        }
        fn is_connected(&self) -> bool {
            self.inner.is_connected()
        }
        fn owned_app_ids(&self) -> Vec<u32> {
            self.inner.owned_app_ids()
        }
        fn set_games_played(&mut self, app_ids: &[u32]) {
            self.inner.set_games_played(app_ids)
        }
        fn playing_session_state(&self) -> Option<(bool, u32)> {
            Some((true, 570))
        }
    }

    #[test]
    fn occupied_at_logon_gates_the_start_selection() {
        let mut cfg = BotConfig::default();
        cfg.enabled = true;
        cfg.steam_login = Some("example_bot".into());
        cfg.steam_password = Some("placeholder".into());
        cfg.games_played_while_idle = vec![440];
        let client = OccupiedClient {
            inner: FakeSteamClient::default(),
        };
        let mut bot = Bot::new("b", cfg, client);
        bot.start().unwrap();
        // Online and connected, but playing nothing and never
        // having sent a non-empty selection.
        assert!(bot.playing_blocked());
        assert_eq!(bot.state, BotState::Online);
        assert!(bot.played_games().is_empty());
        for sent in bot.client.inner.games_played_history() {
            assert!(sent.is_empty(), "sent while occupied at logon: {sent:?}");
        }
        bot.stop();
    }

    #[test]
    fn audit5_awaiting_input_never_runs_parental_kdf() {
        use xrf_steam::ParentalSettings;
        let mut client = FakeSteamClient::default();
        client.set_parental_settings(Some(ParentalSettings {
            is_enabled: true,
            password_hash: vec![1, 2, 3],
            salt: b"salt".to_vec(),
            hash_type: 99,
        }));
        let bot = Bot::new("b", BotConfig::default(), client);
        // Not resolved yet: a status poll must not trigger the
        // resolution (KDF under the bot mutex in production).
        assert_eq!(bot.awaiting_input(), 0);
        let handle = bot.parental_handle();
        assert!(handle.cached().is_none());
        let resolution = handle.resolution();
        assert!(resolution.active && resolution.code.is_none());
        // Once resolved lock-free, the prompt appears.
        assert_eq!(bot.awaiting_input(), 4);
    }

    #[test]
    fn audit6_deferred_discovery_keeps_streak_and_schedules_at_latch_expiry() {
        let mut bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        bot.set_farming_limits(10, 15, 60);
        // One real 429: streak 1, normal block delay 60.
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        assert_eq!(bot.farming.rate_limit_streak(), 1);
        // Deferred attempts (latch live, no scrape) must not
        // advance the streak, and the next scrape is due at the
        // latch expiry (~42 min), not a doubled interval later.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(42 * 60);
        bot.note_badge_deferred(until, "deferred");
        bot.note_badge_deferred(until, "deferred");
        assert!(bot.badge_rate_limited());
        assert_eq!(bot.farming.rate_limit_streak(), 1);
        assert_eq!(bot.next_discovery_delay_minutes(), 42);
    }

    #[test]
    fn audit5_reset_preserves_discovery_failure_streaks() {
        let mut bot = Bot::new("b", BotConfig::default(), FakeSteamClient::default());
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        bot.farming
            .note_discovery_failure(BadgeFailureKind::RateLimited);
        assert_eq!(bot.farming.rate_limit_streak(), 2);
        // An ordinary-failure run below the threshold likewise
        // survives RESET: only a successful discovery resets it.
        bot.farming.note_discovery_failure(BadgeFailureKind::Other);
        bot.farming.note_discovery_failure(BadgeFailureKind::Other);
        assert_eq!(bot.farming.ordinary_failure_streak(), 2);
        let _job = bot.begin_reset();
        assert_eq!(bot.farming.rate_limit_streak(), 2);
        assert_eq!(bot.farming.ordinary_failure_streak(), 2);
    }
}
