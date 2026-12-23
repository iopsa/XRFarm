//! Steam network boundary.
//!
//! Everything done through SteamKit2 lives behind [`SteamClient`] so the
//! rest of the workspace never depends on a concrete Steam implementation.
//! The production implementation is planned on `steamkit` (steamkit-rs, the
//! Rust port of SteamKit2 — CM over TCP/WebSocket/UDP, password/Steam Guard/QR
//! logon, SteamUser/SteamFriends/SteamApps handlers) with `steamwire` as the
//! reference for the web side (trades, inventory, mobile confirmations).
//! See docs/architecture.md. A fake implementation drives the tests, so no live
//! Steam connection is ever needed (or allowed) in CI.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogOnError {
    InvalidPassword,
    /// Steam answered AccessDenied: not proof the password is
    /// wrong (account restrictions, Guard state and token scope
    /// all surface this way), so it must not latch the
    /// InvalidPassword terminal state. Automatic retries still
    /// back off through the reconnect schedule.
    AccessDenied,
    /// The stored refresh token was rejected (revoked/expired): the
    /// credentials were never presented, so this must not latch the
    /// InvalidPassword terminal state. The caller clears the stored
    /// token and falls back to one credentials logon.
    TokenRejected,
    SteamGuardRequired,
    Network(String),
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedOn {
    pub steam_id: u64,
    pub account_name: String,
}

/// Tokens from a completed credentials auth session (Steam's modern logon
/// flow). The refresh token logs the bot on next time without a password or
/// a new Steam Guard prompt; `new_guard_data` does the same for e-mail Guard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTokens {
    pub refresh_token: String,
    pub access_token: String,
    pub new_guard_data: Option<String>,
}

/// The subset of SteamKit2's surface that the reference's bot core actually uses.
pub mod app_id_cache;
pub mod web;

/// Panel log sink (audit-7): core/steam diagnostics used to go to
/// stderr only, bypassing the panel log ring the app serves over
/// NLog — badge-discovery and occupied/resume lines were invisible
/// in the panel exactly when the owner needed them. The embedding
/// app registers its ring logger once at startup; without a sink
/// (tests, library use) lines fall back to stderr as before.
/// Severity of one log line. INFO is a meaningful result, WARN a
/// recoverable problem, ERROR a failed operation, DEBUG internal
/// diagnostics (parser statistics, scheduling offsets) that stay
/// available without cluttering the normal log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

impl LogLevel {
    /// Uppercase label stored with the line and shown in the panel.
    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
            LogLevel::Debug => "DEBUG",
        }
    }
}

static LOG_SINK: std::sync::OnceLock<fn(LogLevel, &str)> = std::sync::OnceLock::new();

/// Register the process log sink. Returns false when one was
/// already registered (the first registration wins for the whole
/// process, so a later caller cannot silently reroute logs).
pub fn set_log_sink(sink: fn(LogLevel, &str)) -> bool {
    LOG_SINK.set(sink).is_ok()
}

/// Emit one log line to the registered sink, or stderr.
pub fn emit_log_line(level: LogLevel, message: String) {
    match LOG_SINK.get() {
        Some(sink) => sink(level, &message),
        None => eprintln!("{} {message}", level.label()),
    }
}

/// Leveled log macros that reach the panel log ring when the app
/// registered a sink (see [`set_log_sink`]).
#[macro_export]
macro_rules! log_info {
    ($($arg:tt)*) => {
        $crate::emit_log_line($crate::LogLevel::Info, format!($($arg)*))
    };
}
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::emit_log_line($crate::LogLevel::Warn, format!($($arg)*))
    };
}
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::emit_log_line($crate::LogLevel::Error, format!($($arg)*))
    };
}
#[macro_export]
macro_rules! log_debug {
    ($($arg:tt)*) => {
        $crate::emit_log_line($crate::LogLevel::Debug, format!($($arg)*))
    };
}

/// The parental-control facts Steam reports in the logon response
/// (SteamKit2's `ParentalSettings` proto): whether family view is
/// enabled, and the PIN hash + salt used to validate a candidate code
/// (`passwordhashtype` 4 = PBKDF2, 6 = SCrypt, the reference's
/// `Bot.ValidateSteamParental`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentalSettings {
    pub is_enabled: bool,
    pub password_hash: Vec<u8>,
    pub salt: Vec<u8>,
    pub hash_type: u32,
}

/// Lock-free network operations for the GamesPlayedWhileIdle
/// picker (audit #6, m3): the two picker operations whose live
/// implementation waits on the network (the owned-games PICS
/// expansion and the per-app PICS lookup), packaged as clonable
/// closures over the client shared state, so the caller can run
/// them WITHOUT holding the per-bot mutex. Clients that cannot
/// offer this (the fake) return `None` from
/// [`SteamClient::picker_net`] and the caller falls back to the
/// regular locked calls; the fake never touches the network, so
/// its results are the same either way.
#[derive(Clone)]
pub struct PickerNet {
    owned_games: std::sync::Arc<dyn Fn() -> Vec<(u32, String)> + Send + Sync>,
    app_info: std::sync::Arc<dyn Fn(u32) -> Option<(String, String)> + Send + Sync>,
}

impl PickerNet {
    pub fn new(
        owned_games: impl Fn() -> Vec<(u32, String)> + Send + Sync + 'static,
        app_info: impl Fn(u32) -> Option<(String, String)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            owned_games: std::sync::Arc::new(owned_games),
            app_info: std::sync::Arc::new(app_info),
        }
    }

    /// Owned games with display names; the same results
    /// [`SteamClient::owned_games`] gives on the offering client.
    pub fn owned_games(&self) -> Vec<(u32, String)> {
        (self.owned_games)()
    }

    /// (Name, PICS type) of one app; the same results
    /// [`SteamClient::app_info`] gives on the offering client.
    pub fn app_info(&self, app_id: u32) -> Option<(String, String)> {
        (self.app_info)(app_id)
    }
}

/// A source that mints a FRESH mobile-authenticator code on each
/// call (audit-4): a maFile TOTP code lives 30 seconds, so arming
/// a precomputed code string before logon could hand Steam an
/// expired code by the time the auth session actually asked for
/// it (CM connect + session setup in between). The authenticator
/// calls this at the moment of use instead.
pub type TwoFactorCodeSource = std::sync::Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Lock-free access-token source (audit-5): snapshot under the
/// bot mutex, call outside it. The live client's `access_token`
/// can remint over the network (30 s timeout); calling it under
/// the bot mutex stalled every panel operation for that bot.
pub type AccessTokenSource = std::sync::Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Lock-free owned-games fallback source (audit-5): resolves the
/// games-only owned AppIDs without the bot mutex (PICS network).
pub type OwnedFallbackSource = std::sync::Arc<dyn Fn() -> Vec<u32> + Send + Sync>;

pub trait SteamClient {
    fn log_on(&mut self, login: &str, password: &str) -> Result<LoggedOn, LogOnError>;

    /// Cancel an in-flight logon (audit-8 Stop): Guard waits and
    /// the auth-session poll observe this promptly instead of
    /// parking Stop behind them. Default: unsupported (fake).
    fn cancel_logon(&self) {}

    /// Lock-free handle to the cancellation flag, for callers
    /// that cannot take the bot mutex while a logon holds it.
    fn cancel_flag(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    /// Steam Guard code (e-mail auth code or 2FA) for the next logon attempt.
    /// Default: unsupported and ignored (fake client).
    fn set_auth_code(&mut self, _code: Option<String>) {}

    /// Mobile-authenticator 2FA code for the next logon attempt.
    /// Default: unsupported and ignored (fake client).
    fn set_two_factor_code(&mut self, _code: Option<String>) {}

    /// A fresh-code source for the next logon attempt (see
    /// [`TwoFactorCodeSource`]): preferred over a precomputed
    /// [`Self::set_two_factor_code`] value, which may expire
    /// before the auth session asks. A manually submitted code
    /// still takes precedence over the source. Default:
    /// unsupported and ignored (fake client).
    fn set_two_factor_code_source(&mut self, _source: Option<TwoFactorCodeSource>) {}

    /// Refresh token from an earlier auth session; when set, logon skips the
    /// password + Guard flow entirely. Default: unsupported (fake client).
    fn set_refresh_token(&mut self, _token: Option<String>) {}

    /// True when the most recent logon attempt presented a stored
    /// refresh token and Steam rejected it (see
    /// [`LogOnError::TokenRejected`]): the app layer uses this to
    /// clear the token from persistent storage so the next start
    /// does not present the same dead token again. Default: never
    /// (fake client overrides it for tests).
    fn refresh_token_rejected(&self) -> bool {
        false
    }
    /// Tokens produced by the last successful auth session, for persistence.
    fn session_tokens(&self) -> Option<SessionTokens> {
        None
    }
    /// Web-capable access token from the current CM session (the reference's
    /// `Bot.AccessToken`): the backing credential of the web session.
    /// Default: none (fake client).
    fn access_token(&self) -> Option<String> {
        None
    }
    /// Snapshot a lock-free token source. Default: the current
    /// token value (cheap for the fake client); the live client
    /// overrides so a remint never runs under the bot mutex.
    fn access_token_source(&self) -> AccessTokenSource {
        let token = self.access_token();
        std::sync::Arc::new(move || token.clone())
    }
    /// Lock-free owned-fallback resolver, when the client can
    /// offer one. Default: none (the caller snapshots cheaply).
    fn owned_fallback_source(&self) -> Option<OwnedFallbackSource> {
        None
    }
    fn log_off(&mut self);
    fn is_connected(&self) -> bool;
    /// True when an established connection was lost unexpectedly (CM
    /// disconnect). Default: never (fake client).
    fn connection_lost(&self) -> bool {
        false
    }
    /// AppIDs the account owns (SteamApps / PICS in SteamKit2).
    fn owned_app_ids(&self) -> Vec<u32>;
    /// The subset of `ids` that are real games (PICS `common/type`
    /// "game") — the farming fallback's hygiene filter, so the
    /// owned-apps queue never idles tools, SDKs, depots, videos or
    /// Steam-internal apps as if they were games. Default: no
    /// filtering (the fake client's owned set is games by
    /// construction). The live client answers from the AppID cache
    /// that `owned_app_ids` just populated, and drops every app
    /// whose type cannot be determined: the fallback is a heuristic
    /// and must stay clean.
    fn game_app_ids(&self, ids: &[u32]) -> Vec<u32> {
        ids.to_vec()
    }
    /// Owned games with display names (the reference's `owns` data). The default
    /// knows IDs only; live clients fill names from PICS app info.
    fn owned_games(&self) -> Vec<(u32, String)> {
        self.owned_app_ids()
            .into_iter()
            .map(|id| (id, String::new()))
            .collect()
    }
    /// Cache-only owned games (#2): never a network expansion.
    /// Panel/details paths use this so a poll cannot trigger PICS.
    fn owned_games_cached(&self) -> Vec<(u32, String)> {
        self.owned_games()
    }
    /// (Name, PICS type) of one app — owned or not — for the
    /// GamesPlayedWhileIdle picker playability check. The default
    /// answers from the persistent AppID cache only (when its type
    /// is conclusive); live clients fall back to a PICS lookup and
    /// record the result in the cache.
    fn app_info(&self, app_id: u32) -> Option<(String, String)> {
        crate::app_id_cache::cached_info(app_id)
    }
    /// A lock-free network context for the games picker (audit #6,
    /// m3): when a client offers one, the picker network waits run
    /// through it instead of under the per-bot mutex. Default: not
    /// offered (the fake client).
    fn picker_net(&self) -> Option<PickerNet> {
        None
    }
    /// Names learned from another channel (badge-page discovery carries
    /// current names): live clients record them in the persistent
    /// AppID.json cache so PICS never has to be asked for them. Default:
    /// ignored (fake client).
    fn note_app_names(&mut self, _apps: &[(u32, String)]) {}
    /// Own avatar hash (hex), once Steam has told us our persona state.
    fn avatar_hash(&self) -> Option<String> {
        None
    }
    /// The reference's EUserInputType the logon is currently waiting for, if any:
    /// 3 = SteamGuard (e-mail code), 5 = TwoFactorAuthentication (device
    /// code), 0 = not waiting. Drives the IPC `RequiredInput` field.
    fn awaiting_input(&self) -> u8 {
        0
    }
    /// Parental settings from the logon response (SteamKit2's
    /// `LoggedOnCallback.ParentalSettings`), when Steam sent any.
    /// Default: none (fake client).
    fn parental_settings(&self) -> Option<ParentalSettings> {
        None
    }
    /// Pending incoming friend invites (individual accounts in the
    /// RequestRecipient relationship), as last reported by Steam.
    /// Default: none (fake client).
    fn friend_invites(&self) -> Vec<u64> {
        Vec::new()
    }
    /// Pending incoming group (clan) invites, as last reported.
    fn group_invites(&self) -> Vec<u64> {
        Vec::new()
    }
    /// Accept a pending friend invite (the reference's `Handler.AddFriend`
    /// in `OnFriendsList`). Default: unsupported.
    fn accept_friend_invite(&mut self, _steam_id: u64) -> bool {
        false
    }
    /// Decline a pending friend invite (the reference's `RemoveFriend`).
    fn decline_friend_invite(&mut self, _steam_id: u64) -> bool {
        false
    }
    /// Decline a pending group invite (the reference's
    /// `Handler.AcknowledgeClanInvite(id, false)`). Accepting a
    /// group invite is deliberately not offered: the reference accepts only its
    /// configured master clan, and XinuRustyFarm never configures one.
    fn decline_group_invite(&mut self, _clan_id: u64) -> bool {
        false
    }
    /// Guest passes waiting to be redeemed, as reported by Steam's
    /// GuestPassList callback (the reference's `OnGuestPassList` source).
    /// Default: none (fake client).
    fn take_guest_passes(&mut self) -> Vec<u64> {
        Vec::new()
    }
    /// The redeemable guest passes Steam most recently listed this
    /// session, WITHOUT draining them: `None` until a guest-pass
    /// list has actually arrived (so "no list yet" is never mistaken
    /// for "every pass disappeared"), `Some(list)` afterwards —
    /// including an empty list, which is how a pass that vanished
    /// (redeemed elsewhere, expired, revoked) is detected and its
    /// retry/handled state evicted. Default: no list ever arrives.
    fn guest_passes_snapshot(&mut self) -> Option<Vec<u64>> {
        None
    }
    /// Redeem one guest pass (the reference's `Handler.RedeemGuestPass`).
    /// Default: unsupported.
    fn redeem_guest_pass(&mut self, _guest_pass_id: u64) -> bool {
        false
    }
    /// Wallet info as reported by Steam (balance in cents + currency
    /// code), once known. Default: unknown.
    fn wallet(&self) -> Option<(i64, i32)> {
        None
    }
    /// Playing-session state as last reported by Steam (SteamKit2's
    /// `PlayingSessionStateCallback`, the reference's `Bot.PlayingBlocked`):
    /// `Some((true, app_id))` while another client on the same
    /// account — the user playing on their PC — holds the account's
    /// one playing session, `Some((false, _))` once Steam reports
    /// it free again, `None` until Steam has reported anything this
    /// session. While blocked, sending `ClientGamesPlayed` logs the
    /// bot off with `LoggedInElsewhere`, so the core gates every
    /// games-played send on this. Default: never reported (fake
    /// client overrides it for tests).
    fn playing_session_state(&self) -> Option<(bool, u32)> {
        None
    }
    /// Request free licenses (the reference's ADDLICENSE via SteamApps
    /// RequestFreeLicense); returns the granted appIDs.
    fn request_free_license(&mut self, _app_ids: &[u32]) -> Vec<u32> {
        Vec::new()
    }
    /// Drop owned-games caches after a free-license grant (#3).
    fn invalidate_owned_games(&mut self) {}
    /// Set the account's persona name (the reference's NICKNAME). Default: unsupported.
    fn set_nickname(&mut self, _name: &str) -> bool {
        false
    }

    /// Start "playing" the given apps — this is what card idling looks like
    /// to the Steam network (SteamUser `games_played`).
    fn set_games_played(&mut self, app_ids: &[u32]);

    /// Persona presentation from `BotConfig.OnlineStatus` /
    /// `BotConfig.OnlineFlags` (the reference's `Bot.ResetPersonaState`, applied on
    /// every logon): the client stores the pair and applies it right
    /// after a successful logon, and immediately when called while
    /// already connected. Default: ignored (fake client).
    fn set_persona(&mut self, _status: i32, _flags: i32) {}

    /// Logon presentation from the config (the reference's `LogOnDetails`):
    /// `BotConfig.GamingDeviceType`, and the already-formatted machine
    /// name derived from `BotConfig.MachineName`. Consumed by the next
    /// logon (auth session device name + CM logon details). Default:
    /// ignored (fake client).
    fn set_logon_presentation(&mut self, _gaming_device_type: i32, _machine_name: Option<String>) {}

    /// GlobalConfig.SteamProtocols / ConnectionTimeout for the
    /// next connection. Default: ignored (fake records it).
    fn set_connection_options(&mut self, _protocols: i32, _timeout_secs: u8) {}
}

/// Steam's concurrent-games cap (the reference's `MaxGamesPlayedConcurrently`).
pub const MAX_GAMES_PLAYED: usize = 32;

/// Build the `(game_id, game_extra_info)` entries of a
/// `CMsgClientGamesPlayed` body: the unique positive app IDs, capped
/// at Steam's concurrent-games limit — games beyond the cap are
/// dropped (the reference throws there; a library must not panic its host, so
/// we truncate instead).
pub fn build_play_entries(app_ids: &[u32]) -> Vec<(u64, Option<String>)> {
    let mut entries: Vec<(u64, Option<String>)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for &app in app_ids {
        if app == 0 || !seen.insert(app) {
            continue;
        }
        if entries.len() >= MAX_GAMES_PLAYED {
            break;
        }
        entries.push((u64::from(app), None));
    }
    entries
}

#[cfg(feature = "steamkit")]
mod steamkit_client;
pub use app_id_cache::init_app_id_cache;
#[cfg(feature = "steamkit")]
pub use steamkit_client::SteamKitClient;

/// Append to a test-observability list, keeping only the most
/// recent entries so a long dry-run cannot grow it without bound.
fn push_bounded(list: &mut Vec<u64>, value: u64) {
    const MAX_OBSERVED: usize = 1024;
    if list.len() >= MAX_OBSERVED {
        list.drain(..list.len() + 1 - MAX_OBSERVED);
    }
    list.push(value);
}

/// In-memory fake for tests and `--dry-run`. Never touches the network.
#[derive(Default)]
pub struct FakeSteamClient {
    connected: bool,
    games_played: Vec<u32>,
    games_played_history: Vec<Vec<u32>>,
    playing_session: Option<(bool, u32)>,
    persona: Option<(i32, i32)>,
    connection_options: Option<(i32, u8)>,
    logon_presentation: Option<(i32, Option<String>)>,
    parental: Option<ParentalSettings>,
    friend_invites: Vec<u64>,
    group_invites: Vec<u64>,
    accepted_invites: Vec<u64>,
    declined_friend_invites: Vec<u64>,
    declined_group_invites: Vec<u64>,
    guest_passes: Vec<u64>,
    guest_pass_list_received: bool,
    redeemed_guest_passes: Vec<u64>,
    refresh_token: Option<String>,
    reject_refresh_token: bool,
    token_rejected: bool,
    logon_attempts: u32,
}

impl FakeSteamClient {
    /// Make the next stored-token logon fail as a revoked/expired
    /// refresh token would (tests for the credentials fallback).
    pub fn set_reject_refresh_token(&mut self, reject: bool) {
        self.reject_refresh_token = reject;
    }
    /// How many log_on calls this client has seen (tests).
    pub fn logon_attempts(&self) -> u32 {
        self.logon_attempts
    }
    /// Inject pending invites as if Steam had reported them (tests).
    pub fn set_invites(&mut self, friends: Vec<u64>, groups: Vec<u64>) {
        self.friend_invites = friends;
        self.group_invites = groups;
    }

    /// Invites accepted so far (test observability).
    pub fn accepted_invites(&self) -> &[u64] {
        &self.accepted_invites
    }

    /// Friend invites declined so far (test observability).
    pub fn declined_friend_invites(&self) -> &[u64] {
        &self.declined_friend_invites
    }

    /// Group invites declined so far (test observability).
    pub fn declined_group_invites(&self) -> &[u64] {
        &self.declined_group_invites
    }

    /// Inject redeemable guest passes as if Steam had listed them.
    pub fn set_guest_passes(&mut self, passes: Vec<u64>) {
        self.guest_passes = passes;
        self.guest_pass_list_received = true;
    }

    /// Guest passes redeemed so far (test observability).
    pub fn redeemed_guest_passes(&self) -> &[u64] {
        &self.redeemed_guest_passes
    }
    /// Inject parental settings as if Steam had sent them at logon
    /// (test observability for the parental pipeline).
    pub fn set_parental_settings(&mut self, settings: Option<ParentalSettings>) {
        self.parental = settings;
    }
    /// Last persona pair passed to `set_persona` (test observability).
    pub fn persona(&self) -> Option<(i32, i32)> {
        self.persona
    }
    pub fn connection_options(&self) -> Option<(i32, u8)> {
        self.connection_options
    }

    /// Last `(gaming_device_type, machine_name)` logon presentation.
    pub fn logon_presentation(&self) -> Option<&(i32, Option<String>)> {
        self.logon_presentation.as_ref()
    }

    /// Report a playing-session state as if Steam had sent the
    /// callback (tests): `Some((true, app_id))` = the user is
    /// playing `app_id` on another client, `Some((false, 0))` =
    /// free again, `None` = nothing reported this session.
    pub fn set_playing_session(&mut self, state: Option<(bool, u32)>) {
        self.playing_session = state;
    }

    /// Every `set_games_played` call so far, in order (test
    /// observability for the playing-blocked gate: while blocked,
    /// no non-empty entry may appear).
    pub fn games_played_history(&self) -> &[Vec<u32>] {
        &self.games_played_history
    }
}

impl SteamClient for FakeSteamClient {
    fn set_refresh_token(&mut self, token: Option<String>) {
        self.refresh_token = token;
    }
    fn refresh_token_rejected(&self) -> bool {
        self.token_rejected
    }
    fn log_on(&mut self, login: &str, _password: &str) -> Result<LoggedOn, LogOnError> {
        self.logon_attempts += 1;
        if self.refresh_token.is_some() {
            // Presenting a token starts a fresh verdict; a
            // credentials fallback (no token) must not clear the
            // rejection the app layer still has to act on.
            self.token_rejected = false;
        }
        if self.refresh_token.is_some() && self.reject_refresh_token {
            // A revoked/expired stored token: rejected before the
            // credentials are ever presented.
            self.refresh_token = None;
            self.token_rejected = true;
            self.connected = false;
            return Err(LogOnError::TokenRejected);
        }
        if login.is_empty() {
            self.connected = false;
            return Err(LogOnError::InvalidPassword);
        }
        // A fresh session has no playing-session verdict yet, like
        // the live client (the reference resets PlayingBlocked on logoff).
        self.playing_session = None;
        self.connected = true;
        Ok(LoggedOn {
            steam_id: 76_561_197_960_265_728 + 1,
            account_name: login.to_owned(),
        })
    }
    fn log_off(&mut self) {
        self.connected = false;
        // Per-session state ends with the session, like the live
        // client: invites, guest passes and parental settings from
        // this logon must not leak into the next one. (The
        // accepted/declined/redeemed observability lists are test
        // history and intentionally survive.)
        self.friend_invites.clear();
        self.group_invites.clear();
        self.guest_passes.clear();
        self.guest_pass_list_received = false;
        self.parental = None;
        self.playing_session = None;
    }
    fn is_connected(&self) -> bool {
        self.connected
    }
    fn owned_app_ids(&self) -> Vec<u32> {
        vec![730, 570]
    }
    fn owned_games(&self) -> Vec<(u32, String)> {
        vec![
            (730, "Counter-Strike 2".to_owned()),
            (570, "Dota 2".to_owned()),
        ]
    }
    fn set_games_played(&mut self, app_ids: &[u32]) {
        self.games_played = app_ids.to_vec();
        if self.games_played_history.len() >= 1024 {
            self.games_played_history.drain(..512);
        }
        self.games_played_history.push(app_ids.to_vec());
    }
    fn playing_session_state(&self) -> Option<(bool, u32)> {
        self.playing_session
    }
    fn set_persona(&mut self, status: i32, flags: i32) {
        self.persona = Some((status, flags));
    }
    fn set_connection_options(&mut self, protocols: i32, timeout_secs: u8) {
        self.connection_options = Some((protocols, timeout_secs));
    }
    fn set_logon_presentation(&mut self, gaming_device_type: i32, machine_name: Option<String>) {
        self.logon_presentation = Some((gaming_device_type, machine_name));
    }
    fn parental_settings(&self) -> Option<ParentalSettings> {
        self.parental.clone()
    }
    fn friend_invites(&self) -> Vec<u64> {
        self.friend_invites.clone()
    }
    fn group_invites(&self) -> Vec<u64> {
        self.group_invites.clone()
    }
    fn accept_friend_invite(&mut self, steam_id: u64) -> bool {
        self.friend_invites.retain(|id| *id != steam_id);
        push_bounded(&mut self.accepted_invites, steam_id);
        true
    }
    fn decline_friend_invite(&mut self, steam_id: u64) -> bool {
        self.friend_invites.retain(|id| *id != steam_id);
        push_bounded(&mut self.declined_friend_invites, steam_id);
        true
    }
    fn decline_group_invite(&mut self, clan_id: u64) -> bool {
        self.group_invites.retain(|id| *id != clan_id);
        push_bounded(&mut self.declined_group_invites, clan_id);
        true
    }
    fn take_guest_passes(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.guest_passes)
    }
    fn guest_passes_snapshot(&mut self) -> Option<Vec<u64>> {
        self.guest_pass_list_received
            .then(|| self.guest_passes.clone())
    }
    fn redeem_guest_pass(&mut self, guest_pass_id: u64) -> bool {
        self.guest_passes.retain(|id| *id != guest_pass_id);
        push_bounded(&mut self.redeemed_guest_passes, guest_pass_id);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fake_logon_and_idle() {
        let mut c = FakeSteamClient::default();
        assert!(!c.is_connected());
        let on = c.log_on("example_bot", "placeholder").unwrap();
        assert_eq!(on.account_name, "example_bot");
        c.set_games_played(&c.owned_app_ids());
        assert!(c.is_connected());
        c.log_off();
        assert!(!c.is_connected());
    }

    #[test]
    fn fake_records_persona() {
        let mut c = FakeSteamClient::default();
        assert_eq!(c.persona(), None);
        c.set_persona(3, 256);
        assert_eq!(c.persona(), Some((3, 256)));
    }

    #[test]
    fn fake_game_filter_is_unfiltered_by_default() {
        // The trait default keeps the fake client's owned set as-is;
        // only the live client filters by cached PICS type.
        let c = FakeSteamClient::default();
        assert_eq!(c.game_app_ids(&[730, 570]), vec![730, 570]);
    }

    #[test]
    fn play_entries_plain_games() {
        let entries = build_play_entries(&[730, 570, 730, 0]);
        assert_eq!(entries, vec![(730, None), (570, None)]);
    }

    #[test]
    fn audit7_log_line_reaches_registered_sink() {
        // The sink is process-global and first-registration-wins;
        // this is the only test that registers one, and lines from
        // other tests landing in the capture are harmless.
        static CAPTURED: std::sync::Mutex<Vec<(LogLevel, String)>> =
            std::sync::Mutex::new(Vec::new());
        fn capture(level: LogLevel, message: &str) {
            CAPTURED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((level, message.to_owned()));
        }
        assert!(set_log_sink(capture));
        assert!(!set_log_sink(capture), "second registration must lose");
        crate::log_warn!("bot1: Badge scan failed: {}.", "HTTP 429");
        let captured = CAPTURED.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            captured.iter().any(|(level, line)| *level == LogLevel::Warn
                && line == "bot1: Badge scan failed: HTTP 429."),
            "{captured:?}"
        );
    }

    #[test]
    fn play_entries_cap_truncates() {
        let apps: Vec<u32> = (1..=33).collect();
        let entries = build_play_entries(&apps);
        assert_eq!(entries.len(), MAX_GAMES_PLAYED);
        assert_eq!(entries.last().unwrap().0, 32);
    }
}
