//! Real Steam client on `steamkit-rs` (feature `steamkit`).
//!
//! Logon uses Steam's modern authentication flow, the same one the official
//! client and website use: connect to a CM server, run
//! `BeginAuthSessionViaCredentials` (RSA-encrypted password), answer the
//! Steam Guard prompt through an [`IAuthenticator`], poll for tokens, then
//! log on to the CM with the resulting refresh token. The legacy
//! password-only `CMsgClientLogon` is rejected by Steam for accounts that
//! have only ever used the new flow (it answers `InvalidPassword` even for
//! the correct password), which is why this path exists.
//!
//! Guard codes come from, in order: a code set through the `SteamClient`
//! trait (CLI `--guard-code`, or a code generated from the bot's `.maFile`),
//! or a code file (env `XRF_GUARD_CODE_FILE`, only when explicitly
//! configured) that an external helper fills in while the authenticator
//! waits — used to fetch e-mail codes from the mailbox API without
//! restarting the logon session (a fresh session would invalidate the
//! code that was just sent). With the env unset there is NO default
//! file: the old shared predictable `/tmp/guard.txt` let any local
//! writer — or another bot's helper — feed a code into whichever bot
//! happened to be waiting. The env value may contain `{login}`, which
//! is replaced by the bot's Steam login so one setting can still give
//! every bot its own file.
//!
//! The synchronous `SteamClient` trait is bridged with a private tokio
//! runtime; all `block_on` calls run on a fresh OS thread because the app
//! itself runs under tokio and `block_on` panics inside a runtime context.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use xrf_config::MutexExt;

use async_trait::async_trait;
use steamkit::error::SteamError;
use steamkit::steam::authentication::auth_session_details::AuthSessionDetails;
use steamkit::steam::authentication::i_authenticator::IAuthenticator;
use steamkit::steam::handlers::steam_friends::steam_friends::SteamFriends;
use steamkit::steam::handlers::steam_user::callbacks::LoggedOnCallback;
use steamkit::steam::handlers::steam_user::steam_user::{LogOnDetails, SteamUser};
use steamkit::steam::steam_client::callbacks::ConnectedCallback;
use steamkit::steam::steam_client::steam_client::SteamClient as SkClient;

use crate::{LogOnError, LoggedOn, SessionTokens, SteamClient};

/// Records a CM disconnect for the reconnect loop. Only an unexpected
/// disconnect (network failure, server close) marks the connection
/// lost. A user-initiated disconnect is our own Stop/logoff: its
/// callback is queued while the callback pump is already aborted, so
/// it is delivered by the NEXT logon pump, after the flag was cleared
/// for the new session. Counting it marked every manually restarted
/// bot as connection-lost on a healthy session, and the 60-second
/// farming loop then stop/started it forever (the ~62 s reconnect
/// cycle: 60 s tick plus ~2 s of stop/start work).
fn note_disconnect(flag: &AtomicBool, connected_flag: &AtomicBool, user_initiated: bool) {
    // Generation gate without a generation in the callback: a
    // genuine disconnect only counts while a connection is up. A
    // stale disconnect queued by a previous session is delivered by
    // the next logon pump BEFORE that session ConnectedCallback
    // (callback queue order), when connected_flag is still false —
    // counting it marked the fresh session lost. A disconnect of
    // the live session always finds connected_flag true.
    if !user_initiated && connected_flag.load(Ordering::SeqCst) {
        flag.store(true, Ordering::SeqCst);
        connected_flag.store(false, Ordering::SeqCst);
    }
}

/// The Guard code file for one logon, from the explicit
/// `XRF_GUARD_CODE_FILE` env setting only. Unset/empty means no file
/// polling at all (never a shared default path). `{login}` in the
/// value is replaced by the sanitized Steam login, so an operator
/// can scope the file per bot with a single setting; without the
/// placeholder the configured path is used verbatim, exactly as
/// before, for the bot the operator targets with it.
fn guard_code_file(env_value: Option<std::ffi::OsString>, login: &str) -> Option<PathBuf> {
    let raw = env_value?;
    let raw = raw.to_string_lossy();
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.contains("{login}") {
        let safe: String = login
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        Some(PathBuf::from(raw.replace("{login}", &safe)))
    } else {
        Some(PathBuf::from(raw))
    }
}

/// Whether a callback pump of `generation` is still the current
/// pump: a superseded pump stops draining the shared callback queue
/// at its next loop turn instead of competing with its successor.
fn pump_is_current(generation: u64, current: &AtomicU64) -> bool {
    current.load(Ordering::SeqCst) == generation
}

/// Whether a state callback belongs to the CURRENT session.
/// Callbacks carry no generation, but the queue is FIFO: anything
/// a previous session queued is delivered by the next logon pump
/// BEFORE that session ConnectedCallback, while connected_flag is
/// still false (the same ordering note_disconnect relies on).
/// Gating every state write on the flag therefore drops stale
/// callbacks — a leftover PlayingSessionState, LicenseList,
/// LoggedOn or invite list can no longer pollute the new session
/// (the auto-pause race: a stale "blocked" verdict gated the fresh
/// session, a stale LoggedOn could complete a logon that never
/// happened). log_on additionally drains the queue and resets the
/// flag before connecting, and log_off clears it before
/// disconnecting, so late callbacks of a dying session drop too.
fn callback_is_current(connected_flag: &AtomicBool) -> bool {
    connected_flag.load(Ordering::SeqCst)
}

/// Bound for one CM job request (PICS, free licenses, token mint):
/// the vendored jobs await their response callback with no
/// deadline, so a CM that stops answering parked the calling bot
/// thread — and with it the bot mutex — forever.
const CM_JOB_TIMEOUT: Duration = Duration::from_secs(30);

/// WebSocket CM endpoints from a Steam Directory answer, in
/// directory order (nearest cell first), deduplicated by host.
fn select_websocket_servers(
    records: Vec<steamkit::steam::discovery::server_record::ServerRecord>,
) -> Vec<steamkit::steam::discovery::server_record::ServerRecord> {
    use steamkit::networking::steam3::protocol_type::ProtocolTypes;
    let mut seen = std::collections::BTreeSet::new();
    records
        .into_iter()
        .filter(|record| record.protocol_types().has(ProtocolTypes::WEB_SOCKET))
        .filter(|record| seen.insert(record.get_host()))
        .collect()
}

/// The hardcoded fallback CM endpoints, used only when Steam
/// Directory discovery fails or answers nothing usable — a single
/// hardcoded endpoint used to be the ONLY route, so its outage
/// (or a routing problem to that one host) took every bot down.
fn cm_fallback_servers() -> Vec<steamkit::steam::discovery::server_record::ServerRecord> {
    [
        "cmp2-sea1.steamserver.net:443",
        "cmp1-sea1.steamserver.net:443",
    ]
    .iter()
    .filter_map(|endpoint| {
        steamkit::steam::discovery::server_record::ServerRecord::create_web_socket_server(endpoint)
            .ok()
    })
    .collect()
}

/// CM endpoints for one logon: the Steam Directory list (cached
/// process-wide for an hour — five bots logging on together share
/// one directory query), or the hardcoded fallbacks when discovery
/// is unavailable. Never empty.
async fn cm_servers(
    client: &SkClient,
) -> Vec<steamkit::steam::discovery::server_record::ServerRecord> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<
        Mutex<
            Option<(
                std::time::Instant,
                Vec<steamkit::steam::discovery::server_record::ServerRecord>,
            )>,
        >,
    > = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    {
        let slot = cache.lock_recover();
        if let Some((fetched, servers)) = &*slot {
            if fetched.elapsed() < Duration::from_secs(3600) && !servers.is_empty() {
                return servers.clone();
            }
        }
    }
    let discovered = tokio::time::timeout(
        Duration::from_secs(10),
        steamkit::steam::webapi::steam_directory::SteamDirectory::load(client.configuration()),
    )
    .await
    .ok()
    .and_then(|result| result.ok())
    .map(select_websocket_servers)
    .unwrap_or_default();
    if discovered.is_empty() {
        return cm_fallback_servers();
    }
    {
        let mut slot = cache.lock_recover();
        *slot = Some((std::time::Instant::now(), discovered.clone()));
    }
    discovered
}

/// Pending async CM results keyed by correlation id (friend-added
/// SteamID, guest-pass job id): the sender registers `None`, the
/// response callback fills `Some(ok)`, the sender polls briefly.
/// Entries are removed by the waiter (or cleared at session
/// boundaries), so the map cannot grow past in-flight actions.
type PendingResults = Arc<Mutex<std::collections::HashMap<u64, Option<bool>>>>;

fn pending_register(pending: &PendingResults, key: u64) {
    {
        let mut map = pending.lock_recover();
        map.insert(key, None);
    }
}

fn pending_complete(pending: &PendingResults, key: u64, ok: bool) {
    {
        let mut map = pending.lock_recover();
        if let Some(slot) = map.get_mut(&key) {
            *slot = Some(ok);
        }
    }
}

/// Wait up to `timeout` for a registered pending result; always
/// removes the entry. `None` = no answer in time (not a success:
/// callers treat it as a failed, backoff-worthy attempt).
fn pending_wait(pending: &PendingResults, key: u64, timeout: Duration) -> Option<bool> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        {
            let mut map = pending.lock_recover();
            match map.get(&key) {
                Some(Some(ok)) => {
                    let ok = *ok;
                    map.remove(&key);
                    return Some(ok);
                }
                Some(None) => {}
                None => return None,
            }
        }
        if std::time::Instant::now() >= deadline {
            {
                let mut map = pending.lock_recover();
                map.remove(&key);
            }
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Persona avatar hashes kept per client. Only the bot's own hash
/// is ever read (`avatar_hash`), but Steam reports persona state
/// for every friend; without a bound a large friends list grows
/// this map for the process lifetime. Oldest entries evict first.
const MAX_PERSONA_HASHES: usize = 256;

fn insert_persona_hash(
    map: &mut std::collections::HashMap<u64, String>,
    order: &mut std::collections::VecDeque<u64>,
    steam_id: u64,
    hash: String,
) {
    if map.insert(steam_id, hash).is_none() {
        order.push_back(steam_id);
    }
    while map.len() > MAX_PERSONA_HASHES {
        match order.pop_front() {
            Some(oldest) => {
                map.remove(&oldest);
            }
            None => break,
        }
    }
}

// ---------------------------------------------------------------------------
// Steam Guard answering
// ---------------------------------------------------------------------------

struct GuardAuthenticator {
    email_code: Option<String>,
    device_code: Option<String>,
    /// Fresh maFile code source (audit-4): generated at the moment
    /// Steam asks, never pre-armed to expire in a slot. A manually
    /// submitted/preset `device_code` still wins over the source.
    device_code_source: Option<crate::TwoFactorCodeSource>,
    code_file: Option<PathBuf>,
    /// Code submitted while the logon is already waiting (ASF's IPC
    /// Input endpoint writes here via the client's setters).
    manual_code: Arc<Mutex<Option<String>>>,
    /// The last code this authenticator returned: when Steam reports
    /// it was incorrect, the same value must never be handed back
    /// again (the retry has to wait for a genuinely new code).
    last_code: Mutex<Option<String>>,
    /// EUserInputType currently being waited for (0 = none).
    awaiting: Arc<AtomicU8>,
    /// How many codes Steam has rejected across this client's
    /// logons: shared with the client so the panel can be told a
    /// submitted code was wrong (a rejection otherwise changes
    /// nothing observable — the session just waits for another code).
    guard_rejections: Arc<AtomicU64>,
    /// When this auth session began: a code file written at or after
    /// this moment belongs to the session; anything older is a
    /// leftover from a previous one.
    session_start: std::time::SystemTime,
}

impl GuardAuthenticator {
    /// The code Steam just rejected, if the previous attempt failed:
    /// it is banned from being returned again by this authenticator.
    fn banned_code(&self, previous_code_was_incorrect: bool) -> Option<String> {
        if previous_code_was_incorrect {
            self.last_code.lock_some().and_then(|slot| slot.clone())
        } else {
            None
        }
    }

    fn remember_code(&self, code: &str) {
        {
            let mut slot = self.last_code.lock_recover();
            *slot = Some(code.to_owned());
        }
    }

    /// Poll the manually-submitted code slot and the code file for up
    /// to ~10 minutes (the code belongs to the session that just began;
    /// abandoning it early would invalidate the code). A `banned` code
    /// (the one Steam just rejected) is never returned again, and the
    /// code file only counts when it was written for THIS session:
    /// Steam sends the code when the auth session is created, which
    /// can be moments before this wait starts polling, so freshness
    /// is judged by the file's mtime against the session start —
    /// content comparison alone cannot tell a fast-delivered current
    /// code from a previous session's leftover.
    /// The code file belongs to this session when it was written at
    /// or after the session began (10 s of slack for write/clock
    /// granularity); a previous session's leftover is older than that
    /// by minutes to hours.
    fn code_file_is_fresh(&self, path: &std::path::Path) -> bool {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map(|mtime| mtime + std::time::Duration::from_secs(10) >= self.session_start)
            .unwrap_or(false)
    }

    async fn wait_for_submitted_code(&self, banned: Option<&str>) -> Option<String> {
        for _ in 0..200 {
            {
                let slot = self.manual_code.lock_recover();
                if let Some(code) = &*slot {
                    let code = code.trim();
                    if !code.is_empty() && Some(code) != banned {
                        return Some(code.to_owned());
                    }
                }
            }
            if let Some(path) = &self.code_file {
                if let Ok(text) = xrf_config::read_string_capped(path, 4 * 1024) {
                    let code = text.trim().to_owned();
                    if !code.is_empty()
                        && Some(code.as_str()) != banned
                        && self.code_file_is_fresh(path)
                    {
                        // Consume the file: a code is single-use, and
                        // leaving it in place lets another waiting bot
                        // (explicit shared env path) or a later session
                        // pick the same code up. A rejected code is
                        // banned in memory anyway, so nothing needs
                        // the file after this read.
                        let _ = std::fs::remove_file(path);
                        return Some(code);
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        None
    }
}

#[async_trait]
impl IAuthenticator for GuardAuthenticator {
    async fn get_device_code(
        &self,
        previous_code_was_incorrect: bool,
    ) -> Result<String, SteamError> {
        if previous_code_was_incorrect {
            self.guard_rejections.fetch_add(1, Ordering::SeqCst);
        }
        let banned = self.banned_code(previous_code_was_incorrect);
        if let Some(code) = &self.device_code {
            if Some(code.as_str()) != banned.as_deref() {
                self.remember_code(code);
                return Ok(code.clone());
            }
            // The preset code was rejected: fall through to the
            // fresh source / submitted-code wait instead of
            // resubmitting it verbatim.
        }
        if let Some(source) = &self.device_code_source {
            // Generate NOW, at the moment of use (audit-4): the
            // code's 30-second window starts when Steam asks, not
            // when the bot was armed before connecting.
            if let Some(code) = source() {
                if Some(code.as_str()) != banned.as_deref() {
                    self.remember_code(&code);
                    return Ok(code);
                }
                // The just-rejected code is still the current
                // window's code (rejection at a window boundary, or
                // clock skew): wait for the next window and mint
                // that one instead of resubmitting the banned value
                // or parking the logon on manual input.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let wait = 30 - (now % 30) + 1;
                tokio::time::sleep(Duration::from_secs(wait)).await;
                if let Some(code) = source() {
                    if Some(code.as_str()) != banned.as_deref() {
                        self.remember_code(&code);
                        return Ok(code);
                    }
                }
            }
        }
        // No code source: wait for one to be submitted (IPC Input) or
        // dropped into the code file, like the e-mail path below, and
        // advertise the wait as RequiredInput = TwoFactorAuthentication.
        self.awaiting.store(5, Ordering::SeqCst);
        let result = self.wait_for_submitted_code(banned.as_deref()).await;
        self.awaiting.store(0, Ordering::SeqCst);
        match result {
            Some(code) => {
                self.remember_code(&code);
                Ok(code)
            }
            None => Err(SteamError::Connection(
                "no device (2FA) code available".to_string(),
            )),
        }
    }

    async fn get_email_code(
        &self,
        _email: &str,
        previous_code_was_incorrect: bool,
    ) -> Result<String, SteamError> {
        if previous_code_was_incorrect {
            self.guard_rejections.fetch_add(1, Ordering::SeqCst);
        }
        let banned = self.banned_code(previous_code_was_incorrect);
        if let Some(code) = &self.email_code {
            if Some(code.as_str()) != banned.as_deref() {
                self.remember_code(code);
                return Ok(code.clone());
            }
            // The configured code was rejected: wait for a submitted
            // one instead of resubmitting it verbatim.
        }
        // Advertise the wait as RequiredInput = SteamGuard while polling
        // the submitted-code slot and the code file.
        self.awaiting.store(3, Ordering::SeqCst);
        let result = self.wait_for_submitted_code(banned.as_deref()).await;
        self.awaiting.store(0, Ordering::SeqCst);
        match result {
            Some(code) => {
                self.remember_code(&code);
                Ok(code)
            }
            None => Err(SteamError::Connection(
                "no e-mail code available".to_string(),
            )),
        }
    }

    async fn accept_device_confirmation(&self) -> Result<bool, SteamError> {
        // With a code source (a maFile-generated device code) the code path
        // is unattended and faster. A code the user typed into the panel
        // while this session was being set up takes precedence the same
        // way: declining here makes the session fall back to the code
        // path, whose getter polls exactly that submitted-code slot.
        let code_waiting = self
            .manual_code
            .lock_some()
            .map(|slot| slot.as_ref().is_some_and(|c| !c.trim().is_empty()))
            .unwrap_or(false);
        if self.device_code.is_some() || self.device_code_source.is_some() || code_waiting {
            return Ok(false);
        }
        // Accept the device confirmation so the user can approve the
        // logon in the Steam app; declining without any code would force
        // a device code we cannot provide, and the logon would fail with
        // SteamGuardRequired. The wait is advertised with the internal
        // value 6 (reported to the panel as a separate
        // AwaitingDeviceConfirmation flag — ASF's EUserInputType has no
        // value for it) so the UI can say what the logon is waiting for
        // instead of showing a bare spinner.
        self.awaiting.store(6, Ordering::SeqCst);
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LogOnState {
    result: Option<steamkit::base::generated::steam_language::EResult>,
    steam_id: Option<u64>,
}

#[derive(Default)]
struct OwnedExpansionState {
    in_flight: bool,
    empty_until: Option<std::time::Instant>,
    failures: u32,
    next_attempt: Option<std::time::Instant>,
    last_owned: Vec<u32>,
}
type OwnedExpansion = Arc<(Mutex<OwnedExpansionState>, std::sync::Condvar)>;

#[derive(Default)]
struct RemintState {
    in_flight: bool,
    failures: u32,
    next_attempt: Option<std::time::Instant>,
}
type RemintGate = Arc<(Mutex<RemintState>, std::sync::Condvar)>;

fn escalating_backoff(failures: u32) -> Duration {
    let secs = 120u64
        .saturating_mul(1u64 << failures.saturating_sub(1).min(3))
        .min(900);
    Duration::from_secs(secs)
}

/// One Tokio runtime shared by every bot in the process. Each
/// bot used to build its own multi-thread runtime (a worker pool
/// sized to the CPU count, per bot), so five bots meant five
/// pools of mostly-idle threads. Sharing is safe here: bots only
/// `block_on` bounded operations and run their callback pump as a
/// task; the pump is aborted and generation-superseded on logoff
/// and on every logon, so no bot depends on runtime drop to stop
/// its tasks. The runtime therefore lives for the process
/// lifetime, which matches the app (bots come and go, the process
/// does not). Worker count is capped: the workload is waiting on
/// CM sockets and timers, not CPU.
fn shared_runtime() -> Result<Arc<tokio::runtime::Runtime>, LogOnError> {
    static SHARED: Mutex<Option<Arc<tokio::runtime::Runtime>>> = Mutex::new(None);
    let mut slot = SHARED.lock_recover();
    if let Some(runtime) = slot.as_ref() {
        return Ok(Arc::clone(runtime));
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().min(4))
        .unwrap_or(2);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("xrf-steam")
        .enable_all()
        .build()
        .map_err(|e| LogOnError::Network(e.to_string()))?;
    let runtime = Arc::new(runtime);
    *slot = Some(Arc::clone(&runtime));
    Ok(runtime)
}

pub struct SteamKitClient {
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    client: Arc<SkClient>,
    user: Arc<SteamUser>,
    friends: Arc<SteamFriends>,
    state: Arc<Mutex<LogOnState>>,
    connected_flag: Arc<AtomicBool>,
    disconnected_flag: Arc<AtomicBool>,
    connected: bool,
    auth_code: Option<String>,
    two_factor_code: Option<String>,
    /// Fresh maFile code source for the next logon (audit-4): the
    /// authenticator generates at the moment Steam asks, so the
    /// 30-second TOTP window cannot expire in a pre-armed slot.
    two_factor_source: Option<crate::TwoFactorCodeSource>,
    refresh_token: Option<String>,
    /// The last presented stored refresh token was rejected by
    /// Steam (see LogOnError::TokenRejected).
    token_rejected: bool,
    tokens: Arc<Mutex<Option<SessionTokens>>>,
    licenses: Arc<Mutex<Vec<u32>>>,
    /// Set by the LicenseList callback: distinguishes "the license
    /// list has not arrived yet" from "the account owns nothing"
    /// (an arrived, empty list).
    licenses_received: Arc<AtomicBool>,
    /// Callback subscriptions live as long as the client, not the
    /// logon (see the registration site in `log_on`).
    callbacks_registered: bool,
    personas: Arc<Mutex<std::collections::HashMap<u64, String>>>,
    personas_order: Arc<Mutex<std::collections::VecDeque<u64>>>,
    games_cache: Arc<Mutex<Vec<(u32, String)>>>,
    manual_code: Arc<Mutex<Option<String>>>,
    awaiting: Arc<AtomicU8>,
    /// Guard codes Steam has rejected, counted across every logon run
    /// on this client (audit #3 finding 5, closed by analysis): the
    /// counter is per SteamKitClient — one client per bot handle — so
    /// it resets when the process restarts or the handle (and with it
    /// the client) is replaced, and accumulates across that client's
    /// logons in between. The panel only compares it against a value
    /// captured at code-submit time within the same bot creation, whose
    /// handle is the polled one throughout, so those reset edges can
    /// neither forge nor hide a rejection notice mid-creation.
    guard_rejections: Arc<AtomicU64>,
    web_access: Arc<Mutex<Option<String>>>,
    wallet: Arc<Mutex<Option<(i64, i32)>>>,
    /// Playing-session state from Steam's ClientPlayingSessionState
    /// callback (ASF's `Bot.PlayingBlocked`): `Some((true, app_id))`
    /// while another client on the account holds the playing
    /// session, `Some((false, _))` once free, `None` until Steam
    /// reports anything this session.
    playing_session: Arc<Mutex<Option<(bool, u32)>>>,
    /// Parental settings from the latest logon response (ASF's
    /// `LoggedOnCallback.ParentalSettings`).
    parental: Arc<Mutex<Option<crate::ParentalSettings>>>,
    /// Pending incoming friend invites (RequestRecipient, individual
    /// accounts) from the friends-list callbacks (ASF's OnFriendsList).
    friend_invites: Arc<Mutex<std::collections::BTreeSet<u64>>>,
    /// Pending incoming group invites (RequestRecipient, clan accounts).
    group_invites: Arc<Mutex<std::collections::BTreeSet<u64>>>,
    /// Guest pass IDs Steam listed as redeemable (ASF's OnGuestPassList).
    guest_passes: Arc<Mutex<std::collections::BTreeSet<u64>>>,
    /// A guest-pass list has arrived this session (distinguishes
    /// "no list yet" from "Steam listed none").
    guest_pass_list_received: Arc<AtomicBool>,
    /// In-flight friend-accept results by SteamID and guest-pass
    /// redeem results by job id (see PendingResults).
    pending_friend_results: PendingResults,
    pending_guest_results: PendingResults,
    /// BotConfig.OnlineStatus / OnlineFlags, applied after every logon
    /// (ASF's ResetPersonaState). Defaults mirror ASF's config defaults.
    persona_status: i32,
    persona_flags: i32,
    /// BotConfig.GamingDeviceType / MachineName for the next logon
    /// (ASF's LogOnDetails + auth-session device name).
    gaming_device_type: i32,
    machine_name: Option<String>,

    owned_expansion: OwnedExpansion,
    remint_gate: RemintGate,
    pump: Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// Generation of the current callback pump; bumped whenever a
    /// pump is superseded or stopped (see pump_is_current).
    pump_generation: Arc<AtomicU64>,
}

impl SteamKitClient {
    pub fn new() -> Result<Self, LogOnError> {
        let runtime = shared_runtime()?;
        let client = SkClient::new();
        let user = client
            .get_required_handler::<SteamUser>()
            .map_err(|e| LogOnError::Other(e.to_string()))?;
        let friends = client
            .get_required_handler::<SteamFriends>()
            .map_err(|e| LogOnError::Other(e.to_string()))?;
        Ok(Self {
            runtime: Some(runtime),
            client,
            user,
            friends,
            state: Arc::new(Mutex::new(LogOnState::default())),
            connected_flag: Arc::new(AtomicBool::new(false)),
            disconnected_flag: Arc::new(AtomicBool::new(false)),
            connected: false,
            auth_code: None,
            two_factor_code: None,
            two_factor_source: None,
            refresh_token: None,
            token_rejected: false,
            tokens: Arc::new(Mutex::new(None)),
            licenses: Arc::new(Mutex::new(Vec::new())),
            licenses_received: Arc::new(AtomicBool::new(false)),
            callbacks_registered: false,
            personas: Arc::new(Mutex::new(std::collections::HashMap::new())),
            personas_order: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            games_cache: Arc::new(Mutex::new(Vec::new())),
            manual_code: Arc::new(Mutex::new(None)),
            awaiting: Arc::new(AtomicU8::new(0)),
            guard_rejections: Arc::new(AtomicU64::new(0)),
            web_access: Arc::new(Mutex::new(None)),
            wallet: Arc::new(Mutex::new(None)),
            playing_session: Arc::new(Mutex::new(None)),
            parental: Arc::new(Mutex::new(None)),
            friend_invites: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            group_invites: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            guest_passes: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            guest_pass_list_received: Arc::new(AtomicBool::new(false)),
            pending_friend_results: Arc::new(Mutex::new(std::collections::HashMap::new())),
            pending_guest_results: Arc::new(Mutex::new(std::collections::HashMap::new())),
            persona_status: 1, // EPersonaState::Online, ASF's default
            persona_flags: 0,
            gaming_device_type: 1, // EGamingDeviceType::StandardPC, ASF's default
            machine_name: None,
            owned_expansion: Arc::new((
                Mutex::new(OwnedExpansionState::default()),
                std::sync::Condvar::new(),
            )),
            remint_gate: Arc::new((
                Mutex::new(RemintState::default()),
                std::sync::Condvar::new(),
            )),
            pump: Arc::new(Mutex::new(None)),
            pump_generation: Arc::new(AtomicU64::new(0)),
        })
    }

    fn block_on_fresh_thread<F: FnOnce(&tokio::runtime::Runtime) + Send>(&self, f: F) {
        // A panic inside the worker (e.g. the vendored library choking
        // on a malformed CM message) must not take the calling bot
        // thread down with it: swallow the join error and let the
        // caller observe the missing result through its Option.
        let Some(runtime) = self.runtime.as_ref() else {
            return;
        };
        block_on_fresh_thread(runtime, f);
    }

    fn remint_context(&self) -> RemintContext {
        RemintContext {
            connected: self.connected,
            state: Arc::clone(&self.state),
            tokens: Arc::clone(&self.tokens),
            refresh_token: self.refresh_token.clone(),
            runtime: self.runtime.clone(),
            remint_gate: Arc::clone(&self.remint_gate),
            web_access: Arc::clone(&self.web_access),
            client: Arc::clone(&self.client),
        }
    }

    /// Drop every piece of per-session state a previous logon left
    /// behind: licenses, named-games cache, web token, wallet,
    /// parental settings, pending friend/group invites, guest
    /// passes, persona hashes, session tokens and in-flight action
    /// results. Called at every logon start (the reconnect path
    /// never calls log_off), on log_off, and after a failed logon,
    /// so no session can observe or act on its predecessor's data.
    /// Persistent handled/backoff state lives in the app/core layers
    /// and deliberately survives: it is what stops a refused invite
    /// or guest pass from being retried from scratch every relogon.
    fn clear_session_state(&self) {
        {
            let mut l = self.licenses.lock_recover();
            l.clear();
        }
        self.licenses_received.store(false, Ordering::SeqCst);
        {
            let mut c = self.games_cache.lock_recover();
            c.clear();
        }
        {
            let mut w = self.web_access.lock_recover();
            *w = None;
        }
        {
            let mut w = self.wallet.lock_recover();
            *w = None;
        }
        // ASF resets PlayingBlocked on logoff: a verdict from the
        // previous session must not gate (or un-gate) this one.
        {
            let mut p = self.playing_session.lock_recover();
            *p = None;
        }
        {
            let mut p = self.parental.lock_recover();
            *p = None;
        }
        {
            let mut set = self.friend_invites.lock_recover();
            set.clear();
        }
        {
            let mut set = self.group_invites.lock_recover();
            set.clear();
        }
        {
            let mut set = self.guest_passes.lock_recover();
            set.clear();
        }
        self.guest_pass_list_received.store(false, Ordering::SeqCst);
        {
            let mut map = self.personas.lock_recover();
            map.clear();
        }
        {
            let mut order = self.personas_order.lock_recover();
            order.clear();
        }
        {
            let mut t = self.tokens.lock_recover();
            *t = None;
        }
        {
            let mut map = self.pending_friend_results.lock_recover();
            map.clear();
        }
        {
            let mut map = self.pending_guest_results.lock_recover();
            map.clear();
        }
        {
            let mut s = self.state.lock_recover();
            s.result = None;
            s.steam_id = None;
        }
        {
            let mut owned = self.owned_expansion.0.lock_recover();
            owned.empty_until = None;
            owned.failures = 0;
            owned.next_attempt = None;
            owned.last_owned.clear();
        }
        {
            let mut remint = self.remint_gate.0.lock_recover();
            remint.failures = 0;
            remint.next_attempt = None;
        }
    }

    /// ASF's `Bot.ResetPersonaState` + `ArchiHandler.SetPersonaState`:
    /// an Offline config sends nothing at all (the account simply never
    /// comes online); any other status goes out as a persona-state
    /// change, and positive flags additionally as a raw
    /// `CMsgClientChangeStatus` carrying `persona_state_flags`.
    fn apply_persona_state(&self) {
        use steamkit::base::generated::steam_language::EPersonaState;
        if self.persona_status == 0 {
            return; // EPersonaState::Offline
        }
        let Some(state) = EPersonaState::from_value(self.persona_status) else {
            return; // Undefined enum value: ASF would throw; we stay put.
        };
        let _ = self.friends.set_persona_state(state);
        if self.persona_flags > 0 {
            use steamkit::base::client_msg::ClientMsgProtobuf;
            use steamkit::base::generated::steam_language::EMsg;
            use steamkit_protos::steam::CMsgClientChangeStatus;
            let mut msg =
                ClientMsgProtobuf::<CMsgClientChangeStatus>::new(EMsg::ClientChangeStatus);
            msg.body_mut().persona_state = u32::try_from(self.persona_status).ok();
            msg.body_mut().persona_state_flags = u32::try_from(self.persona_flags).ok();
            let _ = self.client.send(&msg);
        }
    }

    /// ASF's `ArchiHandler.PlayGames`: a `ClientGamesPlayedWithDataBlob`
    /// message carrying the OS type and the played-games entries.
    fn send_games_played(&self, app_ids: &[u32]) {
        if !self.connected {
            return;
        }
        use steamkit::base::client_msg::ClientMsgProtobuf;
        use steamkit::base::generated::steam_language::EMsg;
        use steamkit_protos::steam::c_msg_client_games_played::GamePlayed;
        use steamkit_protos::steam::CMsgClientGamesPlayed;

        let mut msg =
            ClientMsgProtobuf::<CMsgClientGamesPlayed>::new(EMsg::ClientGamesPlayedWithDataBlob);
        msg.body_mut().client_os_type = Some(client_os_type());
        msg.body_mut().games_played = crate::build_play_entries(app_ids)
            .into_iter()
            .map(|(game_id, extra)| {
                let mut game = GamePlayed::default();
                game.game_id = Some(game_id);
                game.game_extra_info = extra;
                game
            })
            .collect();
        let _ = self.client.send(&msg);
    }

    fn map_auth_error(error: SteamError) -> LogOnError {
        let text = error.to_string();
        if text.contains("InvalidPassword") || text.contains("AccessDenied") {
            // Credentials-path rejection (this mapper only runs for
            // the credentials auth session, never for a stored
            // token): terminal for automatic retries.
            LogOnError::InvalidPassword
        } else if text.contains("no e-mail code available")
            || text.contains("no device (2FA) code available")
            || text.contains("AccountLogonDenied")
            || text.contains("AccountLoginDeniedNeedTwoFactor")
        {
            LogOnError::SteamGuardRequired
        } else if text.contains("RateLimitExceeded") {
            LogOnError::Other(format!("Steam rate limit hit: {text}"))
        } else {
            LogOnError::Other(format!("auth failed: {text}"))
        }
    }
}

impl SteamKitClient {
    /// Lock-free handle to the Guard wait state, for callers that must
    /// not block on the bot mutex while a logon is in progress (the
    /// IPC creation gate polls this).
    pub fn awaiting_probe(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.awaiting)
    }

    /// Lock-free handle to the Guard rejection counter, for the
    /// same callers as the awaiting probe: the panel polls this to
    /// learn that a submitted code was wrong.
    pub fn guard_rejections_probe(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.guard_rejections)
    }

    /// Lock-free handle to the submitted-code slot, for the same
    /// reason as the awaiting probe: the bot mutex is held for the
    /// whole logon, so a Guard code typed into the panel can only
    /// reach the waiting authenticator through this slot.
    pub fn manual_code_slot(&self) -> Arc<Mutex<Option<String>>> {
        Arc::clone(&self.manual_code)
    }
}

/// Runs `f` against `runtime` on a fresh OS thread and returns
/// what it returns; a panic inside the worker is swallowed and
/// reported as `None`, so a malformed CM message choking the
/// vendored library cannot take the calling thread down. Shared
/// by `SteamKitClient::block_on_fresh_thread` and the lock-free
/// picker operations (audit #6, m3).
fn block_on_fresh_thread<T: Send>(
    runtime: &tokio::runtime::Runtime,
    f: impl FnOnce(&tokio::runtime::Runtime) -> T + Send,
) -> Option<T> {
    // Minor: only spawn a thread when already inside a tokio
    // runtime (block_on would panic there); otherwise run direct.
    if tokio::runtime::Handle::try_current().is_err() {
        return std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(runtime))).ok();
    }
    let mut out: Option<T> = None;
    let out_ref = &mut out;
    std::thread::scope(|scope| {
        let _ = scope
            .spawn(move || {
                *out_ref = Some(f(runtime));
            })
            .join();
    });
    out
}

/// The network body of `SteamKitClient::owned_app_ids`, factored
/// over the client shared (Arc) state so the games picker can run
/// the same expansion through `PickerNet` without holding the
/// per-bot mutex (audit #6, m3). Fills `games_cache` with the
/// named games list, exactly like the method does.
fn pics_owned_app_ids(
    runtime: &tokio::runtime::Runtime,
    client: Arc<SkClient>,
    licenses: Arc<Mutex<Vec<u32>>>,
    licenses_received: Arc<AtomicBool>,
    games_cache: Arc<Mutex<Vec<(u32, String)>>>,
    expansion: &OwnedExpansion,
) -> Vec<u32> {
    // #3: dedup concurrent expansions, 15 min negative cache for a
    // genuinely empty library, escalating failure backoff.
    {
        let (lock, condvar) = &**expansion;
        let mut state = lock.lock_recover();
        loop {
            let now = std::time::Instant::now();
            if state.empty_until.map(|t| t > now).unwrap_or(false) {
                return Vec::new();
            }
            if state.next_attempt.map(|t| t > now).unwrap_or(false) {
                return state.last_owned.clone();
            }
            if state.in_flight {
                let (guard, timeout) = condvar
                    .wait_timeout(state, Duration::from_secs(120))
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                if timeout.timed_out() {
                    return state.last_owned.clone();
                }
                continue;
            }
            state.in_flight = true;
            break;
        }
    }
    let (owned, success) = pics_owned_inner(
        runtime,
        client,
        licenses,
        licenses_received,
        games_cache.clone(),
    );
    {
        let (lock, condvar) = &**expansion;
        let mut state = lock.lock_recover();
        state.in_flight = false;
        if success {
            state.failures = 0;
            state.next_attempt = None;
            state.last_owned = owned.clone();
            let named_empty = games_cache.lock_recover().is_empty();
            if owned.is_empty() || named_empty {
                state.empty_until = Some(std::time::Instant::now() + Duration::from_secs(15 * 60));
            } else {
                state.empty_until = None;
            }
        } else {
            state.failures = state.failures.saturating_add(1);
            state.next_attempt =
                Some(std::time::Instant::now() + escalating_backoff(state.failures));
        }
        condvar.notify_all();
    }
    owned
}

fn pics_owned_inner(
    runtime: &tokio::runtime::Runtime,
    client: Arc<SkClient>,
    licenses: Arc<Mutex<Vec<u32>>>,
    licenses_received: Arc<AtomicBool>,
    games_cache: Arc<Mutex<Vec<(u32, String)>>>,
) -> (Vec<u32>, bool) {
    block_on_fresh_thread(runtime, move |runtime| {
        runtime.block_on(async move {
            use steamkit::steam::handlers::steam_apps::steam_apps::{PICSRequest, SteamApps};
            // Steam sends the license list right after logon; wait for it.
            let mut packages: Vec<u32> = Vec::new();
            for _ in 0..60 {
                {
                    let l = licenses.lock_recover();
                    if !l.is_empty() {
                        packages = l.clone();
                        break;
                    }
                }
                // An arrived-but-empty list means the account
                // owns nothing: stop waiting instead of burning
                // the full 15 s on every owns query.
                if licenses_received.load(Ordering::SeqCst) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            if packages.is_empty() {
                return (Vec::new(), licenses_received.load(Ordering::SeqCst));
            }
            let apps = match SteamApps::new(&client) {
                a => a,
            };
            let tokens = tokio::time::timeout(
                CM_JOB_TIMEOUT,
                apps.pics_get_access_tokens_for_ids(&[], &packages),
            )
            .await
            .ok()
            .and_then(|result| result.ok())
            .map(|cb| cb.package_tokens().clone())
            .unwrap_or_default();
            let requests: Vec<PICSRequest> = packages
                .iter()
                .map(|id| PICSRequest::new(*id, tokens.get(id).copied().unwrap_or(0)))
                .collect();
            let mut owned = std::collections::BTreeSet::new();
            let mut package_info_ok = false;
            if let Ok(Ok(set)) = tokio::time::timeout(
                CM_JOB_TIMEOUT,
                apps.pics_get_product_info_for_ids(&[], &requests, false),
            )
            .await
            {
                package_info_ok = true;
                for cb in set.results.unwrap_or_default() {
                    for info in cb.packages().values() {
                        for child in info.key_values().children() {
                            if child.name().map(|n| n.eq_ignore_ascii_case("appids")) == Some(true)
                            {
                                for entry in child.children() {
                                    if let Some(v) =
                                        entry.value().and_then(|s| s.parse::<u32>().ok())
                                    {
                                        owned.insert(v);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let owned_ids: Vec<u32> = owned.into_iter().collect();
            // Names/types (ASF's `owns` lists them) come from the
            // persistent AppID.json cache first; only missing or stale
            // (>30 days) entries are fetched from PICS (app info
            // carries the display name under common/name) and then
            // recorded, so this costs Steam traffic once per app, not
            // once per query or per process start.
            let now = crate::app_id_cache::now_secs();
            let to_fetch: Vec<u32> = match crate::app_id_cache::shared().lock_some() {
                Some(cache) => cache.missing_or_stale(&owned_ids, now),
                None => owned_ids.clone(),
            };
            if !to_fetch.is_empty() {
                let app_tokens = tokio::time::timeout(
                    CM_JOB_TIMEOUT,
                    apps.pics_get_access_tokens_for_ids(&to_fetch, &[]),
                )
                .await
                .ok()
                .and_then(|result| result.ok())
                .map(|cb| cb.app_tokens().clone())
                .unwrap_or_default();
                let app_requests: Vec<PICSRequest> = to_fetch
                    .iter()
                    .map(|id| PICSRequest::new(*id, app_tokens.get(id).copied().unwrap_or(0)))
                    .collect();
                if let Ok(Ok(set)) = tokio::time::timeout(
                    CM_JOB_TIMEOUT,
                    apps.pics_get_product_info_for_ids(&app_requests, &[], false),
                )
                .await
                {
                    let mut names: std::collections::HashMap<u32, String> =
                        std::collections::HashMap::new();
                    let mut types: std::collections::HashMap<u32, String> =
                        std::collections::HashMap::new();
                    for cb in set.results.unwrap_or_default() {
                        for (app_id, info) in cb.apps() {
                            for section in info.key_values().children() {
                                if section.name().map(|n| n.eq_ignore_ascii_case("common"))
                                    == Some(true)
                                {
                                    for field in section.children() {
                                        if field.name().map(|n| n.eq_ignore_ascii_case("name"))
                                            == Some(true)
                                        {
                                            if let Some(value) = field.value() {
                                                names.insert(*app_id, value.to_owned());
                                            }
                                        }
                                        if field.name().map(|n| n.eq_ignore_ascii_case("type"))
                                            == Some(true)
                                        {
                                            if let Some(value) = field.value() {
                                                types.insert(*app_id, value.to_owned());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    {
                        let mut cache = crate::app_id_cache::shared().lock_recover();
                        for (id, name) in &names {
                            cache.put(
                                *id,
                                name.clone(),
                                types.get(id).cloned().unwrap_or_default(),
                                now,
                            );
                        }
                        drop(cache);
                        crate::app_id_cache::schedule_shared_save();
                    }
                }
            }
            // Assemble the named list from fresh cache entries; an ID
            // without one keeps an empty name and an unknown type,
            // exactly like an unread PICS entry before this cache.
            let snapshot: std::collections::HashMap<u32, (String, String)> =
                match crate::app_id_cache::shared().lock_some() {
                    Some(cache) => owned_ids
                        .iter()
                        .filter_map(|id| {
                            cache
                                .fresh(*id, now)
                                .map(|e| (*id, (e.name.clone(), e.app_type.clone())))
                        })
                        .collect(),
                    None => std::collections::HashMap::new(),
                };
            crate::log_line!(
                "AppID names: {} from cache, {} requested from Steam",
                snapshot.len(),
                to_fetch.len()
            );
            let mut named: Vec<(u32, String)> = owned_ids
                .iter()
                .map(|id| {
                    (
                        *id,
                        snapshot.get(id).map(|(n, _)| n.clone()).unwrap_or_default(),
                    )
                })
                .collect();
            // Games only for the named list (XRF-ui's games
            // picker): PICS marks DLC/tools/soundtracks via
            // common/type; entries whose type could not be read
            // are kept so real games never vanish silently.
            let before = named.len();
            named.retain(|(id, _)| {
                snapshot
                    .get(id)
                    .map(|(_, ty)| ty.is_empty() || ty.eq_ignore_ascii_case("game"))
                    .unwrap_or(true)
            });
            crate::log_line!(
                "owned games list: {} games kept, {} non-game entries (DLC/tool/etc.) filtered out",
                named.len(),
                before - named.len()
            );
            {
                // Audit-6: a failed PICS expansion must not empty
                // the named-games cache — the picker/details fell
                // back to a blank library until the next success,
                // even though the previous list was still the
                // best knowledge available.
                let mut cache = games_cache.lock_recover();
                *cache = merge_games_cache(std::mem::take(&mut *cache), named, package_info_ok);
            }
            (owned_ids, package_info_ok)
        })
    })
    .unwrap_or_default()
}

/// Fold a fresh PICS named-games list into the cache: on
/// failure keep the previous list untouched; on success take the
/// fresh list, but keep a previously known name where the fresh
/// entry has none (the app-info fetch can fail while the
/// package expansion succeeds).
fn merge_games_cache(
    old: Vec<(u32, String)>,
    fresh: Vec<(u32, String)>,
    success: bool,
) -> Vec<(u32, String)> {
    if !success {
        return old;
    }
    let old_names: std::collections::HashMap<u32, String> = old.into_iter().collect();
    fresh
        .into_iter()
        .map(|(id, name)| {
            if name.is_empty() {
                let kept = old_names.get(&id).cloned().unwrap_or_default();
                (id, kept)
            } else {
                (id, name)
            }
        })
        .collect()
}

/// The PICS body of `SteamKitClient::app_info` (the cache half
/// stays with the callers), factored over the client shared state
/// for `PickerNet` (audit #6, m3). Records the PICS answer in the
/// persistent AppID cache, exactly like the method does.
fn pics_app_info(
    runtime: &tokio::runtime::Runtime,
    client: Arc<SkClient>,
    app_id: u32,
) -> Option<(String, String)> {
    // #7: in-flight dedup + 5 min negative cache per app.
    type PicsState = (
        std::collections::HashSet<u32>,
        std::collections::HashMap<u32, std::time::Instant>,
    );
    static STATE: std::sync::OnceLock<(Mutex<PicsState>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    let (lock, condvar) = STATE.get_or_init(|| {
        (
            Mutex::new((Default::default(), Default::default())),
            std::sync::Condvar::new(),
        )
    });
    {
        let mut state = lock.lock_recover();
        loop {
            if state
                .1
                .get(&app_id)
                .map(|t| *t > std::time::Instant::now())
                .unwrap_or(false)
            {
                return None;
            }
            if state.0.contains(&app_id) {
                let (guard, timeout) = condvar
                    .wait_timeout(state, Duration::from_secs(35))
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                if timeout.timed_out() {
                    return crate::app_id_cache::cached_info(app_id);
                }
                if let Some(info) = crate::app_id_cache::cached_info(app_id) {
                    return Some(info);
                }
                continue;
            }
            state.0.insert(app_id);
            break;
        }
    }
    let result = pics_app_info_inner(runtime, client, app_id);
    {
        let mut state = lock.lock_recover();
        state.0.remove(&app_id);
        if result.is_none() {
            state.1.retain(|_, t| *t > std::time::Instant::now());
            state.1.insert(
                app_id,
                std::time::Instant::now() + Duration::from_secs(5 * 60),
            );
        } else {
            state.1.remove(&app_id);
        }
    }
    condvar.notify_all();
    result
}

fn pics_app_info_inner(
    runtime: &tokio::runtime::Runtime,
    client: Arc<SkClient>,
    app_id: u32,
) -> Option<(String, String)> {
    let info = block_on_fresh_thread(runtime, move |runtime| {
        runtime.block_on(async move {
            use steamkit::steam::handlers::steam_apps::steam_apps::{PICSRequest, SteamApps};
            let apps = SteamApps::new(&client);
            let tokens = tokio::time::timeout(
                CM_JOB_TIMEOUT,
                apps.pics_get_access_tokens_for_ids(&[app_id], &[]),
            )
            .await
            .ok()
            .and_then(|result| result.ok())
            .map(|cb| cb.app_tokens().clone())
            .unwrap_or_default();
            let request = PICSRequest::new(app_id, tokens.get(&app_id).copied().unwrap_or(0));
            let mut found: Option<(String, String)> = None;
            if let Ok(Ok(set)) = tokio::time::timeout(
                CM_JOB_TIMEOUT,
                apps.pics_get_product_info_for_ids(&[request], &[], false),
            )
            .await
            {
                for cb in set.results.unwrap_or_default() {
                    for (id, info) in cb.apps() {
                        if *id != app_id {
                            continue;
                        }
                        let mut name = String::new();
                        let mut app_type = String::new();
                        for section in info.key_values().children() {
                            if section.name().map(|n| n.eq_ignore_ascii_case("common"))
                                == Some(true)
                            {
                                for field in section.children() {
                                    if field.name().map(|n| n.eq_ignore_ascii_case("name"))
                                        == Some(true)
                                    {
                                        if let Some(value) = field.value() {
                                            name = value.to_owned();
                                        }
                                    }
                                    if field.name().map(|n| n.eq_ignore_ascii_case("type"))
                                        == Some(true)
                                    {
                                        if let Some(value) = field.value() {
                                            app_type = value.to_owned();
                                        }
                                    }
                                }
                            }
                        }
                        if !name.is_empty() || !app_type.is_empty() {
                            found = Some((name, app_type));
                        }
                    }
                }
            }
            found
        })
    })
    .flatten()?;
    // Record the PICS answer so the lookup happens once per app,
    // not once per picker keystroke (this also repairs entries
    // whose type a store fetch overwrote with store vocabulary).
    let now = crate::app_id_cache::now_secs();
    {
        let mut cache = crate::app_id_cache::shared().lock_recover();
        cache.put(app_id, info.0.clone(), info.1.clone(), now);
        drop(cache);
        crate::app_id_cache::schedule_shared_save();
    }
    Some(info)
}

/// Shared state a token remint needs, snapshot-able so the remint
/// (network, up to the CM job timeout) runs WITHOUT the bot mutex
/// (audit-5: it used to run inside `access_token()` under that
/// mutex, stalling the panel for the bot on every expiry).
struct RemintContext {
    connected: bool,
    state: Arc<Mutex<LogOnState>>,
    tokens: Arc<Mutex<Option<SessionTokens>>>,
    refresh_token: Option<String>,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    remint_gate: RemintGate,
    web_access: Arc<Mutex<Option<String>>>,
    client: Arc<SkClient>,
}

fn mint_access_token(ctx: &RemintContext) -> Option<String> {
    // Audit-4: the cached token used to be returned forever.
    // Steam access tokens are JWTs with a finite `exp` (about a
    // day), so a long-lived bot's web session silently died at
    // expiry and never recovered until relogon. An expired
    // cached token is dropped and reminted below, on demand.
    let fresh_cached = |ctx: &RemintContext| -> Option<String> {
        let token = ctx.web_access.lock_some().and_then(|w| w.clone())?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if crate::web::access_token_expired(&token, now) {
            let mut slot = ctx.web_access.lock_recover();
            if slot.as_deref() == Some(token.as_str()) {
                *slot = None;
            }
            None
        } else {
            Some(token)
        }
    };
    if let Some(token) = fresh_cached(ctx) {
        return Some(token);
    }
    // #10: remint on demand (deduped, escalating backoff
    // 120 s cap 15 min, 30 s timeout) when the logon-time mint
    // failed, the token was cleared, or it expired.
    if !ctx.connected {
        return None;
    }
    let steam_id = ctx.state.lock_some().and_then(|s| s.steam_id)?;
    if steam_id == 0 {
        return None;
    }
    let refresh = ctx
        .tokens
        .lock_some()
        .and_then(|slot| slot.clone().map(|t| t.refresh_token))
        .filter(|t| !t.is_empty())
        .or_else(|| ctx.refresh_token.clone().filter(|t| !t.is_empty()))?;
    let runtime = ctx.runtime.clone()?;
    {
        let (lock, condvar) = &*ctx.remint_gate;
        let mut state = lock.lock_recover();
        loop {
            if let Some(token) = fresh_cached(ctx) {
                return Some(token);
            }
            if state
                .next_attempt
                .map(|t| t > std::time::Instant::now())
                .unwrap_or(false)
            {
                return None;
            }
            if state.in_flight {
                let (guard, timeout) = condvar
                    .wait_timeout(state, Duration::from_secs(35))
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                if timeout.timed_out() {
                    return fresh_cached(ctx);
                }
                continue;
            }
            state.in_flight = true;
            break;
        }
    }
    let client = Arc::clone(&ctx.client);
    let minted = block_on_fresh_thread(&runtime, move |runtime| {
        runtime.block_on(async move {
            let id = steamkit::types::steam_id::SteamID::from_id(steam_id);
            match tokio::time::timeout(
                CM_JOB_TIMEOUT,
                client
                    .authentication()
                    .generate_access_token_for_app(id, &refresh, true),
            )
            .await
            {
                Ok(Ok(gen)) if !gen.access_token.is_empty() => {
                    Some((gen.access_token, gen.refresh_token))
                }
                _ => None,
            }
        })
    })
    .flatten();
    // A freshly minted token that is already expired (clock
    // skew, a Steam-side oddity) must not be cached and handed
    // out, and must not remint in a tight loop: it counts as a
    // failed mint for the backoff below.
    let minted = minted.filter(|(access, _)| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        !crate::web::access_token_expired(access, now)
    });
    let result = match minted {
        Some((access, new_refresh)) => {
            {
                let mut w = ctx.web_access.lock_recover();
                *w = Some(access.clone());
            }
            {
                let mut slot = ctx.tokens.lock_recover();
                let previous = slot.clone();
                *slot = Some(SessionTokens {
                    refresh_token: if new_refresh.is_empty() {
                        previous
                            .as_ref()
                            .map(|p| p.refresh_token.clone())
                            .unwrap_or_default()
                    } else {
                        new_refresh
                    },
                    access_token: access.clone(),
                    new_guard_data: previous.and_then(|p| p.new_guard_data),
                });
            }
            Some(access)
        }
        None => None,
    };
    {
        let (lock, condvar) = &*ctx.remint_gate;
        let mut state = lock.lock_recover();
        state.in_flight = false;
        if result.is_some() {
            state.failures = 0;
            state.next_attempt = None;
        } else {
            state.failures = state.failures.saturating_add(1);
            state.next_attempt =
                Some(std::time::Instant::now() + escalating_backoff(state.failures));
        }
        condvar.notify_all();
    }
    result
}

impl SteamClient for SteamKitClient {
    fn set_auth_code(&mut self, code: Option<String>) {
        // Also feed the in-flight slot: an Input submission during a
        // waiting logon must reach the authenticator of THIS attempt.
        {
            let mut slot = self.manual_code.lock_recover();
            *slot = code.clone();
        }
        self.auth_code = code;
    }

    fn set_two_factor_code(&mut self, code: Option<String>) {
        {
            let mut slot = self.manual_code.lock_recover();
            *slot = code.clone();
        }
        self.two_factor_code = code;
    }

    fn set_two_factor_code_source(&mut self, source: Option<crate::TwoFactorCodeSource>) {
        self.two_factor_source = source;
    }

    fn set_persona(&mut self, status: i32, flags: i32) {
        self.persona_status = status;
        self.persona_flags = flags;
        if self.connected {
            self.apply_persona_state();
        }
    }

    fn set_logon_presentation(&mut self, gaming_device_type: i32, machine_name: Option<String>) {
        self.gaming_device_type = gaming_device_type;
        self.machine_name = machine_name;
    }

    fn set_refresh_token(&mut self, token: Option<String>) {
        self.refresh_token = token;
    }

    fn refresh_token_rejected(&self) -> bool {
        self.token_rejected
    }

    fn session_tokens(&self) -> Option<SessionTokens> {
        self.tokens.lock_some().and_then(|t| t.clone())
    }

    fn access_token(&self) -> Option<String> {
        mint_access_token(&self.remint_context())
    }

    fn access_token_source(&self) -> crate::AccessTokenSource {
        let ctx = self.remint_context();
        std::sync::Arc::new(move || mint_access_token(&ctx))
    }

    fn owned_fallback_source(&self) -> Option<crate::OwnedFallbackSource> {
        let net = self.picker_net()?;
        Some(std::sync::Arc::new(move || {
            net.owned_games().into_iter().map(|(id, _)| id).collect()
        }))
    }

    fn log_on(&mut self, login: &str, password: &str) -> Result<LoggedOn, LogOnError> {
        use steamkit::base::generated::steam_language::EResult;

        // Callback subscriptions (registered once per CLIENT, not per
        // logon: the SkClient outlives individual logons and the
        // vendored callback manager only ever adds registrations, so
        // re-subscribing on every logon stacked duplicate handlers —
        // after N reconnects, every callback fired N times).
        if !self.callbacks_registered {
            self.callbacks_registered = true;
            let flag = Arc::clone(&self.connected_flag);
            self.client
                .subscribe::<ConnectedCallback>(Box::new(move |_cb| {
                    flag.store(true, Ordering::SeqCst);
                }));
            let dflag = Arc::clone(&self.disconnected_flag);
            let cflag = Arc::clone(&self.connected_flag);
            self.client
                .subscribe::<steamkit::steam::steam_client::callbacks::DisconnectedCallback>(
                    Box::new(move |cb| {
                        note_disconnect(&dflag, &cflag, cb.user_initiated());
                    }),
                );
            let licenses = Arc::clone(&self.licenses);
            let licenses_received = Arc::clone(&self.licenses_received);
            let gate = Arc::clone(&self.connected_flag);
            self.client
                .subscribe::<steamkit::steam::handlers::steam_apps::callbacks::LicenseListCallback>(
                    Box::new(move |cb| {
                        if !callback_is_current(&gate) {
                            return;
                        }
                        {
                            let mut l = licenses.lock_recover();
                            *l = cb
                                .license_list()
                                .iter()
                                .map(|lic| lic.package_id())
                                .collect();
                        }
                        licenses_received.store(true, Ordering::SeqCst);
                    }),
                );
            let wallet = Arc::clone(&self.wallet);
            let gate = Arc::clone(&self.connected_flag);
            self.client
                .subscribe::<steamkit::steam::handlers::steam_user::callbacks::WalletInfoCallback>(
                    Box::new(move |cb| {
                        if !callback_is_current(&gate) {
                            return;
                        }
                        if cb.has_wallet() {
                            {
                                let mut w = wallet.lock_recover();
                                *w = Some((cb.balance().into(), cb.currency() as i32));
                            }
                        }
                    }),
                );
            // Playing-session state (ASF's OnPlayingSessionState): Steam
            // reports when another client on the account — the user
            // playing on their PC — takes or releases the account's one
            // playing session. While blocked, sending ClientGamesPlayed
            // logs the bot off with LoggedInElsewhere, so the core
            // gates every games-played send on this state.
            let playing_session = Arc::clone(&self.playing_session);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<
            steamkit::steam::handlers::steam_user::callbacks::PlayingSessionStateCallback,
        >(Box::new(move |cb| {
            if !callback_is_current(&gate) {
                return;
            }
            { let mut p = playing_session.lock_recover();
                *p = Some((cb.playing_blocked(), cb.playing_app_id()));
            }
        }));
            let personas = Arc::clone(&self.personas);
            let personas_order = Arc::clone(&self.personas_order);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<steamkit::steam::handlers::steam_friends::callbacks::PersonaStateCallback>(
            Box::new(move |cb| {
                if !callback_is_current(&gate) {
                    return;
                }
                if let Some(hash) = cb.avatar_hash() {
                    if !hash.is_empty() && hash.iter().any(|b| *b != 0) {
                        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
                        {
                            let mut map = personas.lock_recover();
                            let mut order = personas_order.lock_recover();
                            insert_persona_hash(
                                &mut map,
                                &mut order,
                                cb.friend_id().convert_to_u64(),
                                hex,
                            );
                        }
                    }
                }
            }),
        );
            let state = Arc::clone(&self.state);
            let parental = Arc::clone(&self.parental);
            let gate = Arc::clone(&self.connected_flag);
            self.client
                .subscribe::<LoggedOnCallback>(Box::new(move |cb| {
                    if !callback_is_current(&gate) {
                        return;
                    }
                    {
                        let mut s = state.lock_recover();
                        s.result = Some(cb.result());
                        s.steam_id = cb.client_steam_id().map(|id| id.convert_to_u64());
                    }
                    {
                        let mut slot = parental.lock_recover();
                        *slot = cb.parental_settings().map(|ps| crate::ParentalSettings {
                            is_enabled: ps.is_enabled.unwrap_or(false),
                            password_hash: ps.passwordhash.clone().unwrap_or_default(),
                            salt: ps.salt.clone().unwrap_or_default(),
                            hash_type: ps.passwordhashtype.unwrap_or(0),
                        });
                    }
                }));
            // Guest passes (ASF's OnGuestPassList): each list update
            // REPLACES the known set — including an empty redeem list —
            // so a pass that disappeared (redeemed elsewhere, expired)
            // is observed as gone and its retry state can be evicted,
            // instead of lingering in the set forever.
            let guest_passes = Arc::clone(&self.guest_passes);
            let guest_pass_list_received = Arc::clone(&self.guest_pass_list_received);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<
            steamkit::steam::handlers::steam_apps::callbacks::GuestPassListCallback,
        >(Box::new(move |cb| {
            if !callback_is_current(&gate) {
                return;
            }
            let mut listed = std::collections::BTreeSet::new();
            if cb.count_guest_passes_to_redeem() > 0 {
                for pass in cb.guest_passes() {
                    let gid = pass.get("gid").as_unsigned_long(0);
                    if gid != 0 {
                        listed.insert(gid);
                    }
                }
            }
            { let mut set = guest_passes.lock_recover();
                *set = listed;
            }
            guest_pass_list_received.store(true, Ordering::SeqCst);
        }));
            // Async result of a friend accept (ClientAddFriendResponse):
            // correlated by the added SteamID the callback carries (the
            // vendored callback drops the job id, so the SteamID is the
            // honest correlation key).
            let pending_friend_results = Arc::clone(&self.pending_friend_results);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<
            steamkit::steam::handlers::steam_friends::callbacks::FriendAddedCallback,
        >(Box::new(move |cb| {
            if !callback_is_current(&gate) {
                return;
            }
            use steamkit::base::generated::steam_language::EResult;
            pending_complete(
                &pending_friend_results,
                cb.steam_id().convert_to_u64(),
                cb.result() == EResult::OK,
            );
        }));
            // Async result of a guest-pass redeem
            // (ClientRedeemGuestPassResponse), correlated by job id:
            // the redeem message carries our source job id and the
            // response callback reports it back.
            let pending_guest_results = Arc::clone(&self.pending_guest_results);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<
            steamkit::steam::handlers::steam_apps::callbacks::RedeemGuestPassResponseCallback,
        >(Box::new(move |cb| {
            if !callback_is_current(&gate) {
                return;
            }
            use steamkit::base::generated::steam_language::EResult;
            use steamkit::steam::steam_client::callback_mgr::callback_msg::CallbackMsg;
            pending_complete(
                &pending_guest_results,
                cb.job_id().value(),
                cb.result() == EResult::OK,
            );
        }));
            // Pending invites (ASF's OnFriendsList): track the
            // RequestRecipient entries, split by account type; entries
            // whose relationship moved on are dropped again.
            let friend_invites = Arc::clone(&self.friend_invites);
            let group_invites = Arc::clone(&self.group_invites);
            let gate = Arc::clone(&self.connected_flag);
            self.client.subscribe::<
            steamkit::steam::handlers::steam_friends::callbacks::FriendsListCallback,
        >(Box::new(move |cb| {
            if !callback_is_current(&gate) {
                return;
            }
            use steamkit::base::generated::steam_language::{EAccountType, EFriendRelationship};
            for friend in cb.friend_list() {
                let id = friend.steam_id().convert_to_u64();
                let is_clan = friend.steam_id().account_type() == EAccountType::Clan;
                let set = if is_clan { &group_invites } else { &friend_invites };
                { let mut set = set.lock_recover();
                    if friend.relationship() == EFriendRelationship::RequestRecipient {
                        set.insert(id);
                    } else {
                        set.remove(&id);
                    }
                }
            }
        }));
        }

        let client = Arc::clone(&self.client);
        let user = Arc::clone(&self.user);
        let tokens = Arc::clone(&self.tokens);
        let login_owned = login.to_owned();
        let password_owned = password.to_owned();
        // A fresh attempt must not inherit a stale wait state or a code
        // submitted for a previous session.
        self.awaiting.store(0, Ordering::SeqCst);
        // A code submitted while the previous attempt was parked at a
        // step that could not consume it (an app-approval wait) is not
        // stale: it becomes this attempt's preset below, so the retry
        // takes the code path. The slot is emptied either way — a code
        // is spent by the attempt that takes it.
        let submitted_code = self
            .manual_code
            .lock_some()
            .and_then(|mut slot| slot.take());
        // Nor may it serve the previous session's data (licenses,
        // invites, guest passes, wallet, parental, ...): the
        // reconnect path never calls log_off, so the reset lives
        // here, at every logon.
        self.clear_session_state();
        let awaiting_flag = Arc::clone(&self.awaiting);
        let manual_slot = Arc::clone(&self.manual_code);
        let authenticator = Arc::new(GuardAuthenticator {
            email_code: submitted_code.clone().or_else(|| self.auth_code.clone()),
            device_code: submitted_code.or_else(|| self.two_factor_code.clone()),
            device_code_source: self.two_factor_source.clone(),
            manual_code: Arc::clone(&self.manual_code),
            last_code: Mutex::new(None),
            awaiting: Arc::clone(&self.awaiting),
            guard_rejections: Arc::clone(&self.guard_rejections),
            session_start: std::time::SystemTime::now(),
            code_file: guard_code_file(std::env::var_os("XRF_GUARD_CODE_FILE"), login),
        });
        let refresh_token = self.refresh_token.clone();
        let gaming_device_type = self.gaming_device_type;
        let machine_name = self.machine_name.clone();
        let web_access = Arc::clone(&self.web_access);
        let state = Arc::clone(&self.state);
        let connected_flag = Arc::clone(&self.connected_flag);
        let pump_slot = Arc::clone(&self.pump);
        let pump_generation = Arc::clone(&self.pump_generation);

        self.disconnected_flag.store(false, Ordering::SeqCst);
        if self.refresh_token.is_some() {
            // Presenting a stored token starts a fresh verdict; the
            // credentials fallback that follows a rejection (no
            // token presented) must not clear it before the app
            // layer has cleared the token from disk.
            self.token_rejected = false;
        }
        let used_stored_token = self.refresh_token.is_some();
        let mut out: Option<Result<LoggedOn, LogOnError>> = None;
        let out_ref = &mut out;
        self.block_on_fresh_thread(move |runtime| {
            *out_ref = Some(runtime.block_on(async move {
                // Supersede any previous session's callback pump
                // BEFORE this attempt's pump starts: abort it and
                // await its end, and bump the generation so even a
                // pump that outlives the abort (stuck inside a
                // callback) stops draining the shared queue at its
                // next turn. Two pumps must never consume the same
                // queue during a reconnect.
                let generation = pump_generation.fetch_add(1, Ordering::SeqCst) + 1;
                let old_pump = pump_slot.lock_some().and_then(|mut slot| slot.take());
                if let Some(old) = old_pump {
                    old.abort();
                    let _ = tokio::time::timeout(Duration::from_secs(5), old).await;
                }
                // Pump callbacks for the whole attempt.
                let pump_client = Arc::clone(&client);
                let pump_gen = Arc::clone(&pump_generation);
                let pump = tokio::spawn(async move {
                    while pump_is_current(generation, &pump_gen) {
                        // Event-driven wait: run_wait_all_callbacks
                        // returns as soon as a callback arrives, so
                        // the timeout only bounds how often an idle
                        // pump re-checks its generation (abort
                        // interrupts the wait immediately). 500 ms
                        // cuts idle wakeups fivefold per bot with
                        // no callback latency change.
                        pump_client
                            .run_wait_all_callbacks(Duration::from_millis(500))
                            .await;
                    }
                });
                let pump_slot = Arc::clone(&pump_slot);

                // Drain whatever a previous session left queued
                // BEFORE this attempt connects: with the flag down,
                // the gated state callbacks drop stale verdicts
                // (playing-session, licenses, invites, a leftover
                // LoggedOn) instead of polluting this session, and
                // a stale ConnectedCallback cannot fake this
                // attempt connection. The reset after the drain
                // clears anything the drain itself set.
                connected_flag.store(false, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(200)).await;
                connected_flag.store(false, Ordering::SeqCst);
                { let mut s = state.lock_recover();
                    s.result = None;
                    s.steam_id = None;
                }

                // A previous attempt may have left the CM connection up
                // (the failure paths used to skip disconnecting): connect()
                // would then be rejected with "a connection is already in
                // progress" forever, poisoning every later retry until a
                // process restart. Drop any leftover connection first.
                if client.is_connected() {
                    let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
                    let clear_deadline =
                        tokio::time::Instant::now() + Duration::from_secs(5);
                    while client.is_connected()
                        && tokio::time::Instant::now() < clear_deadline
                    {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }

                // Connect to a CM: try the discovered endpoints in
                // order (at most four, 15 s each) instead of one
                // hardcoded host whose outage bricked every logon.
                let servers = cm_servers(&client).await;
                let mut connected = false;
                let mut last_error = String::from("no CM server available");
                for record in servers.into_iter().take(4) {
                    connected_flag.store(false, Ordering::SeqCst);
                    if let Err(e) = client.connect(Some(record.clone())) {
                        last_error = e.to_string();
                        continue;
                    }
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
                    while !connected_flag.load(Ordering::SeqCst)
                        && tokio::time::Instant::now() < deadline
                    {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    if connected_flag.load(Ordering::SeqCst) {
                        connected = true;
                        break;
                    }
                    last_error = format!("connect to {} timed out", record.get_host());
                    let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect())
                        .await;
                    connected_flag.store(false, Ordering::SeqCst);
                }
                if !connected {
                    pump.abort();
                    return Err(LogOnError::Network(last_error));
                }

                // Obtain a refresh token: reuse the stored one when present,
                // otherwise run the credentials auth session.
                let (account_name, token) = if let Some(token) = refresh_token {
                    (login_owned.clone(), token)
                } else {
                    // Bounded auth-session restart loop (audit #3
                    // finding 1): a session that has committed to
                    // device confirmation cannot consume a Guard code
                    // typed afterwards: Steam does not honor codes
                    // submitted to a confirmation-committed session,
                    // and the refusal surfaces nowhere. So when a code
                    // arrives while the session is parked at the
                    // approval wait, the watcher below cancels the
                    // session and a fresh one begins inside this same
                    // log_on: its authenticator sees the waiting code,
                    // declines the confirmation, and the session takes
                    // the code branch and consumes the code (the
                    // mechanism proven live on 2026-12-09). At most 3
                    // restarts per log_on, so repeated submissions
                    // cannot spin sessions forever.
                    let mut session_restarts = 0u32;
                    loop {
                        let mut details = AuthSessionDetails::new();
                        details.username = Some(login_owned.clone());
                        details.password = Some(password_owned.clone());
                        details.is_persistent_session = true;
                        // ASF sets the auth session's device name from
                        // the same computed MachineName as the CM logon.
                        if let Some(name) = &machine_name {
                            details.device_friendly_name = Some(name.clone());
                        }
                        details.authenticator = Some(Arc::clone(&authenticator) as Arc<dyn IAuthenticator>);
                        let session = match tokio::time::timeout(
                            Duration::from_secs(60),
                            client
                                .authentication()
                                .begin_auth_session_via_credentials(&details),
                        )
                        .await
                        {
                            Ok(Ok(s)) => s,
                            Ok(Err(e)) => {
                                awaiting_flag.store(0, Ordering::SeqCst);
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(10),
                                    client.disconnect(),
                                )
                                .await;
                                pump.abort();
                                return Err(Self::map_auth_error(e));
                            }
                            Err(_) => {
                                awaiting_flag.store(0, Ordering::SeqCst);
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(10),
                                    client.disconnect(),
                                )
                                .await;
                                pump.abort();
                                return Err(LogOnError::Network(
                                    "auth session start timed out".into(),
                                ));
                            }
                        };
                        let cancel = tokio_util::sync::CancellationToken::new();
                        // The watcher: only it holds this session's
                        // token, and it cancels only when a Guard code
                        // is waiting while the session is parked at the
                        // device-confirmation wait (awaiting == 6).
                        let watcher = {
                            let awaiting = Arc::clone(&awaiting_flag);
                            let slot = Arc::clone(&manual_slot);
                            let token = cancel.clone();
                            tokio::spawn(async move {
                                loop {
                                    tokio::time::sleep(Duration::from_secs(2)).await;
                                    if token.is_cancelled() {
                                        return;
                                    }
                                    if awaiting.load(Ordering::SeqCst) != 6 {
                                        continue;
                                    }
                                    let has_code = slot
                                        .lock_some()
                                        .map(|s| {
                                            s.as_ref()
                                                .is_some_and(|c| !c.trim().is_empty())
                                        })
                                        .unwrap_or(false);
                                    if has_code {
                                        token.cancel();
                                        return;
                                    }
                                }
                            })
                        };
                        // Bounded: an abandoned Guard wait (nobody
                        // approves in the app, no code ever typed)
                        // must not park this logon — and the bot
                        // mutex behind it — forever. 30 minutes is
                        // far beyond a human approval; the reconnect
                        // loop starts a fresh session afterwards.
                        let poll_result = match tokio::time::timeout(
                            Duration::from_secs(30 * 60),
                            session.polling_wait_for_result(cancel.clone()),
                        )
                        .await
                        {
                            Ok(result) => result,
                            Err(_) => {
                                cancel.cancel();
                                watcher.abort();
                                awaiting_flag.store(0, Ordering::SeqCst);
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(10),
                                    client.disconnect(),
                                )
                                .await;
                                pump.abort();
                                return Err(LogOnError::Other(
                                    "Steam Guard wait timed out".into(),
                                ));
                            }
                        };
                        watcher.abort();
                        match poll_result {
                            Ok(poll) => {
                                awaiting_flag.store(0, Ordering::SeqCst);
                                { let mut t = tokens.lock_recover();
                                    *t = Some(SessionTokens {
                                        refresh_token: poll.refresh_token.clone(),
                                        access_token: poll.access_token.clone(),
                                        new_guard_data: poll.new_guard_data.clone(),
                                    });
                                }
                                if session_restarts > 0
                                    && authenticator
                                        .last_code
                                        .lock_some()
                                        .and_then(|held| held.clone())
                                        .is_some()
                                {
                                    crate::log_line!(
                                        "auth session for {}: logon completed with the Guard code submitted during the approval wait (session restarted to use it)",
                                        login_owned
                                    );
                                }
                                break (poll.account_name, poll.refresh_token);
                            }
                            Err(e) => {
                                // Only the watcher cancels the token,
                                // and it fires only when a code was
                                // waiting at cancel time: begin a fresh
                                // session so the code is used. The
                                // restart decision rests on the
                                // cancellation alone, never on a slot
                                // recheck: the slot can read empty in a
                                // race (audit #4 finding 1), and that
                                // must not turn the watcher cancel into
                                // a spurious logon failure. If the
                                // fresh session finds no code after
                                // all, it simply proceeds as a normal
                                // session.
                                if cancel.is_cancelled() && session_restarts < 3 {
                                    session_restarts += 1;
                                    crate::log_line!(
                                        "auth session for {}: a Guard code was submitted during the device-confirmation wait; restarting the auth session so the code is used",
                                        login_owned
                                    );
                                    continue;
                                }
                                awaiting_flag.store(0, Ordering::SeqCst);
                                let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
                                pump.abort();
                                return Err(Self::map_auth_error(e));
                            }
                        }
                    }
                };

                // CM logon with the refresh token.
                let token_for_web = token.clone();
                let mut logon = LogOnDetails::default();
                logon.username = Some(account_name.clone());
                logon.access_token = Some(token);
                logon.should_remember_password = true;
                // ASF's LogOnDetails: GamingDeviceType + MachineName
                // from the bot config (A3/A4).
                logon.gaming_device_type =
                    steamkit::base::generated::steam_language::EGamingDeviceType::from_value(
                        gaming_device_type,
                    )
                    .unwrap_or(
                        steamkit::base::generated::steam_language::EGamingDeviceType::Unknown,
                    );
                if let Some(name) = &machine_name {
                    logon.machine_name = Some(name.clone());
                }
                if let Err(e) = user.log_on(&logon) {
                    let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
                    pump.abort();
                    return Err(LogOnError::Other(e.to_string()));
                }

                let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
                loop {
                    let got = state
                        .lock_some()
                        .and_then(|s| s.result.map(|r| (r, s.steam_id)));
                    if let Some((result, steam_id)) = got {
                        if result == EResult::OK {
                            // Web access token for the web session (ASF's
                            // Bot.AccessToken): minted from the refresh
                            // token now that the account's SteamID is known.
                            // Failure is not fatal — farming continues, the
                            // web layer simply stays unavailable.
                            let sid = steam_id.unwrap_or_default();
                            if sid != 0 {
                                let id = steamkit::types::steam_id::SteamID::from_id(sid);
                                if let Ok(Ok(gen)) = tokio::time::timeout(
                                    CM_JOB_TIMEOUT,
                                    client.authentication().generate_access_token_for_app(
                                        id,
                                        &token_for_web,
                                        true,
                                    ),
                                )
                                .await
                                {
                                    if !gen.access_token.is_empty() {
                                        { let mut w = web_access.lock_recover();
                                            *w = Some(gen.access_token.clone());
                                        }
                                        { let mut slot = tokens.lock_recover();
                                            let previous = slot.clone();
                                            *slot = Some(SessionTokens {
                                                refresh_token: if gen.refresh_token.is_empty() {
                                                    token_for_web.clone()
                                                } else {
                                                    gen.refresh_token.clone()
                                                },
                                                access_token: gen.access_token.clone(),
                                                new_guard_data: previous
                                                    .and_then(|p| p.new_guard_data),
                                            });
                                        }
                                    }
                                }
                            }
                            { let mut slot = pump_slot.lock_recover();
                                // The session pump outlives the logon
                                // attempt; the next logon supersedes
                                // it before spawning its own (above).
                                if let Some(old) = slot.replace(pump) {
                                    old.abort();
                                }
                            }
                        } else {
                            let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
                            pump.abort();
                        }
                        return match result {
                            EResult::OK => Ok(LoggedOn {
                                steam_id: steam_id.unwrap_or_default(),
                                account_name,
                            }),
                            EResult::InvalidPassword | EResult::AccessDenied
                                if used_stored_token =>
                            {
                                // The stored refresh token is
                                // revoked/expired; the credentials
                                // were never presented. Distinct
                                // error so the caller clears the
                                // token and falls back to a
                                // credentials logon instead of
                                // latching InvalidPassword forever.
                                Err(LogOnError::TokenRejected)
                            }
                            EResult::InvalidPassword | EResult::AccessDenied => {
                                Err(LogOnError::InvalidPassword)
                            }
                            EResult::AccountLoginDeniedNeedTwoFactor
                            | EResult::AccountLogonDenied
                            | EResult::TwoFactorCodeMismatch => {
                                Err(LogOnError::SteamGuardRequired)
                            }
                            other => Err(LogOnError::Other(format!(
                                "logon result: {other:?}"
                            ))),
                        };
                    }
                    if tokio::time::Instant::now() >= deadline {
                        let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
                        pump.abort();
                        return Err(LogOnError::Network("logon timed out".into()));
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }));
        });
        let result = match out {
            Some(result) => result,
            None => Err(LogOnError::Other("logon worker thread failed".into())),
        };
        // Audit #3 finding 4: nothing typed for this logon may leak
        // into the next one. A session that ended via app approval
        // never consumed a code submitted during its confirmation
        // wait, and the Input setters also keep the value as a preset
        // on this client — left in place, that stale code would make
        // the next Guard-needing logon decline the confirmation and
        // submit an expired code. Clear the shared slot and both
        // presets now that this logon is over, whatever its outcome.
        // (Once per log_on, after the worker thread: never between
        // the auth-session restarts inside it, which exist precisely
        // to consume the submitted code. A bot with a .maFile is not
        // stranded by this: its code is regenerated and re-armed by
        // BotHandle::start_inner before every start.)
        // Exception: a rejected stored token falls back to one
        // credentials logon immediately (Bot::start), and that
        // fallback still needs the armed maFile/Guard code — the
        // token attempt never consumed it. Keep the presets for
        // exactly that next attempt; it clears them when it ends.
        if result != Err(LogOnError::TokenRejected) {
            {
                let mut slot = self.manual_code.lock_recover();
                *slot = None;
            }
            self.auth_code = None;
            self.two_factor_code = None;
            self.two_factor_source = None;
        }
        let logged = match result {
            Ok(logged) => logged,
            Err(e) => {
                // A failed logon leaves no connection behind,
                // whatever a previous session left in the flags:
                // is_connected/connection_lost must agree with the
                // bot state the caller settles into.
                self.connected = false;
                self.connected_flag.store(false, Ordering::SeqCst);
                self.disconnected_flag.store(false, Ordering::SeqCst);
                // Whatever this attempt's callbacks populated
                // (invites, wallet, parental, ...) belongs to a
                // session that never established: drop it now
                // rather than at the next logon.
                self.clear_session_state();
                if e == LogOnError::TokenRejected {
                    self.token_rejected = true;
                    self.refresh_token = None;
                    {
                        let mut slot = self.tokens.lock_recover();
                        *slot = None;
                    }
                }
                return Err(e);
            }
        };
        self.connected = true;
        // ASF sets the persona state right after logon (BotConfig
        // OnlineStatus/OnlineFlags via ResetPersonaState; default
        // Online). Without this the account stays "Offline" to everyone
        // and Steam shows no in-game status, even though games-played
        // messages are accepted.
        self.apply_persona_state();
        Ok(logged)
    }

    fn log_off(&mut self) {
        // Supersede the pump by generation as well as aborting it:
        // abort is asynchronous, and a pump inside a callback must
        // not drain the queue into the next session.
        self.pump_generation.fetch_add(1, Ordering::SeqCst);
        {
            let mut slot = self.pump.lock_recover();
            if let Some(pump) = slot.take() {
                pump.abort();
            }
        }
        self.clear_session_state();
        // Flags down BEFORE disconnecting: callbacks the dying
        // session still queues are gated out as stale instead of
        // repopulating the state just cleared.
        self.connected = false;
        self.connected_flag.store(false, Ordering::SeqCst);
        self.disconnected_flag.store(false, Ordering::SeqCst);
        let _ = self.user.log_off();
        let client = Arc::clone(&self.client);
        self.block_on_fresh_thread(move |runtime| {
            runtime.block_on(async move {
                let _ = tokio::time::timeout(Duration::from_secs(10), client.disconnect()).await;
            });
        });
    }

    fn is_connected(&self) -> bool {
        self.connected && !self.disconnected_flag.load(Ordering::SeqCst)
    }

    fn connection_lost(&self) -> bool {
        self.connected && self.disconnected_flag.load(Ordering::SeqCst)
    }

    fn awaiting_input(&self) -> u8 {
        self.awaiting.load(Ordering::SeqCst)
    }

    fn parental_settings(&self) -> Option<crate::ParentalSettings> {
        self.parental.lock_some().and_then(|slot| slot.clone())
    }

    fn friend_invites(&self) -> Vec<u64> {
        self.friend_invites
            .lock_some()
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    fn group_invites(&self) -> Vec<u64> {
        self.group_invites
            .lock_some()
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    fn accept_friend_invite(&mut self, steam_id: u64) -> bool {
        // Await Steam's ClientAddFriendResponse instead of treating
        // a successful CM send as acceptance: a refused accept used
        // to be marked handled and never retried.
        if !self.connected {
            return false;
        }
        pending_register(&self.pending_friend_results, steam_id);
        let id = steamkit::types::steam_id::SteamID::from_id(steam_id);
        if self.friends.add_friend_by_steam_id(id).is_err() {
            {
                let mut map = self.pending_friend_results.lock_recover();
                map.remove(&steam_id);
            }
            return false;
        }
        match pending_wait(
            &self.pending_friend_results,
            steam_id,
            Duration::from_secs(10),
        ) {
            Some(true) => {
                {
                    let mut set = self.friend_invites.lock_recover();
                    set.remove(&steam_id);
                }
                true
            }
            // Refused, or no answer in time: the invite stays
            // listed and the caller's backoff governs the retry.
            _ => false,
        }
    }

    fn decline_friend_invite(&mut self, steam_id: u64) -> bool {
        // RemoveFriend has no response message in the protocol (and
        // none in the vendored library): send success is NOT proof
        // Steam dropped the invite. So the invite is left in the
        // set and false is returned — the caller's backoff defers
        // the next attempt, and if Steam did honor the decline the
        // FriendsList update removes the invite meanwhile, which
        // prunes the backoff. Returning true here would mark a
        // possibly-ignored decline as permanently handled.
        if !self.connected {
            return false;
        }
        let id = steamkit::types::steam_id::SteamID::from_id(steam_id);
        let _ = self.friends.remove_friend(id);
        false
    }

    fn decline_group_invite(&mut self, clan_id: u64) -> bool {
        // ASF's ArchiHandler.AcknowledgeClanInvite: a raw
        // ClientAcknowledgeClanInvite CM message. steamkit-protos does
        // not generate that body, so it is defined locally (SteamKit2's
        // steammessages layout: fixed64 clan_id, bool accept_invite).
        use steamkit::base::client_msg::ClientMsgProtobuf;
        use steamkit::base::generated::steam_language::EMsg;

        #[derive(Clone, PartialEq, prost::Message)]
        struct CMsgClientAcknowledgeClanInvite {
            #[prost(fixed64, optional, tag = "1")]
            clan_id: Option<u64>,
            #[prost(bool, optional, tag = "2")]
            accept_invite: Option<bool>,
        }

        if !self.connected {
            return false;
        }
        let mut msg = ClientMsgProtobuf::<CMsgClientAcknowledgeClanInvite>::new(
            EMsg::ClientAcknowledgeClanInvite,
        );
        msg.body_mut().clan_id = Some(clan_id);
        msg.body_mut().accept_invite = Some(false);
        // Like RemoveFriend, AcknowledgeClanInvite has no response
        // message: send success does not prove the invite is gone.
        // Leave it listed and report unconfirmed (false) so the
        // caller's backoff applies; the FriendsList update removes
        // it if Steam honored the decline.
        let _ = self.client.send(&msg);
        false
    }

    fn take_guest_passes(&mut self) -> Vec<u64> {
        self.guest_passes
            .lock_some()
            .map(|mut set| std::mem::take(&mut *set).into_iter().collect())
            .unwrap_or_default()
    }

    fn guest_passes_snapshot(&mut self) -> Option<Vec<u64>> {
        if !self.guest_pass_list_received.load(Ordering::SeqCst) {
            return None;
        }
        Some(
            self.guest_passes
                .lock_some()
                .map(|set| set.iter().copied().collect())
                .unwrap_or_default(),
        )
    }

    fn redeem_guest_pass(&mut self, guest_pass_id: u64) -> bool {
        // ASF's ArchiHandler.RedeemGuestPass awaits the response
        // job; so do we. The message carries a source job id, the
        // ClientRedeemGuestPassResponse callback reports it back,
        // and only an OK result counts as redeemed — a refused
        // pass (already owned, region-locked, ...) used to be
        // marked handled on mere send success and never retried
        // or reported.
        use steamkit::base::client_msg::{ClientMsgProtobuf, IClientMsg};
        use steamkit::base::generated::steam_language::EMsg;
        use steamkit_protos::steam::CMsgClientRedeemGuestPass;
        if !self.connected {
            return false;
        }
        let job_id = self.client.get_next_job_id();
        pending_register(&self.pending_guest_results, job_id.value());
        let mut msg =
            ClientMsgProtobuf::<CMsgClientRedeemGuestPass>::new(EMsg::ClientRedeemGuestPass);
        msg.body_mut().guest_pass_id = Some(guest_pass_id);
        msg.set_source_job_id(job_id);
        if self.client.send(&msg).is_err() {
            {
                let mut map = self.pending_guest_results.lock_recover();
                map.remove(&job_id.value());
            }
            return false;
        }
        matches!(
            pending_wait(
                &self.pending_guest_results,
                job_id.value(),
                Duration::from_secs(10),
            ),
            Some(true)
        )
    }

    fn avatar_hash(&self) -> Option<String> {
        let steam_id = self.state.lock_some().and_then(|s| s.steam_id)?;
        self.personas
            .lock_some()
            .and_then(|map| map.get(&steam_id).cloned())
    }

    fn owned_app_ids(&self) -> Vec<u32> {
        if !self.connected {
            return Vec::new();
        }
        let Some(runtime) = self.runtime.as_ref() else {
            return Vec::new();
        };
        pics_owned_app_ids(
            runtime,
            Arc::clone(&self.client),
            Arc::clone(&self.licenses),
            Arc::clone(&self.licenses_received),
            Arc::clone(&self.games_cache),
            &self.owned_expansion,
        )
    }

    fn owned_games(&self) -> Vec<(u32, String)> {
        {
            let cache = self.games_cache.lock_recover();
            if !cache.is_empty() {
                return cache.clone();
            }
        }
        let _ = self.owned_app_ids();
        self.games_cache
            .lock_some()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    fn owned_games_cached(&self) -> Vec<(u32, String)> {
        self.games_cache
            .lock_some()
            .map(|c| c.clone())
            .unwrap_or_default()
    }

    fn invalidate_owned_games(&mut self) {
        {
            let mut cache = self.games_cache.lock_recover();
            cache.clear();
        }
        let (lock, condvar) = &*self.owned_expansion;
        {
            let mut state = lock.lock_recover();
            state.empty_until = None;
            state.failures = 0;
            state.next_attempt = None;
            state.last_owned.clear();
        }
        condvar.notify_all();
    }

    fn game_app_ids(&self, ids: &[u32]) -> Vec<u32> {
        // Answered entirely from the persistent AppID cache, which
        // owned_app_ids() has just refreshed for this exact set:
        // a fresh "game" type keeps the app, anything else (another
        // type, no entry, a stale entry) drops it.
        crate::app_id_cache::game_ids(ids)
    }

    fn app_info(&self, app_id: u32) -> Option<(String, String)> {
        if let Some(info) = crate::app_id_cache::cached_info(app_id) {
            return Some(info);
        }
        if !self.connected {
            return None;
        }
        let runtime = self.runtime.as_ref()?;
        pics_app_info(runtime, Arc::clone(&self.client), app_id)
    }

    fn picker_net(&self) -> Option<crate::PickerNet> {
        // Snapshot the shared state the two picker operations need;
        // the returned context runs them (the owned-games PICS
        // expansion, the per-app PICS lookup) with no per-bot mutex
        // held (audit #6, m3). The connected flag is read once,
        // here: a disconnect during a search makes the PICS calls
        // fail into the same cache-only answers the locked path
        // would have given.
        let runtime = self.runtime.clone();
        let client = Arc::clone(&self.client);
        let licenses = Arc::clone(&self.licenses);
        let licenses_received = Arc::clone(&self.licenses_received);
        let games_cache = Arc::clone(&self.games_cache);
        let owned_expansion = Arc::clone(&self.owned_expansion);
        let connected = self.connected;
        let owned_games = {
            let runtime = runtime.clone();
            let client = client.clone();
            let licenses = licenses.clone();
            let licenses_received = licenses_received.clone();
            let games_cache = games_cache.clone();
            let owned_expansion = owned_expansion.clone();
            move || -> Vec<(u32, String)> {
                {
                    let cache = games_cache.lock_recover();
                    if !cache.is_empty() {
                        return cache.clone();
                    }
                }
                if connected {
                    if let Some(runtime) = runtime.as_ref() {
                        pics_owned_app_ids(
                            runtime,
                            client.clone(),
                            licenses.clone(),
                            licenses_received.clone(),
                            games_cache.clone(),
                            &owned_expansion,
                        );
                    }
                }
                games_cache
                    .lock_some()
                    .map(|c| c.clone())
                    .unwrap_or_default()
            }
        };
        let app_info = move |app_id: u32| -> Option<(String, String)> {
            if let Some(info) = crate::app_id_cache::cached_info(app_id) {
                return Some(info);
            }
            if !connected {
                return None;
            }
            let runtime = runtime.as_ref()?;
            pics_app_info(runtime, client.clone(), app_id)
        };
        Some(crate::PickerNet::new(owned_games, app_info))
    }

    fn note_app_names(&mut self, apps: &[(u32, String)]) {
        if apps.is_empty() {
            return;
        }
        let now = crate::app_id_cache::now_secs();
        {
            let mut cache = crate::app_id_cache::shared().lock_recover();
            for (id, name) in apps {
                cache.note_name(*id, name, now);
            }
            drop(cache);
            crate::app_id_cache::schedule_shared_save();
        }
    }

    fn wallet(&self) -> Option<(i64, i32)> {
        self.wallet.lock_some().and_then(|w| *w)
    }

    fn playing_session_state(&self) -> Option<(bool, u32)> {
        // A lost connection ends the session the verdict belonged
        // to: report unknown rather than a stale blocked/free, so
        // the core resets instead of gating on a dead session.
        if self.connection_lost() {
            return None;
        }
        self.playing_session.lock_some().and_then(|p| *p)
    }

    fn request_free_license(&mut self, app_ids: &[u32]) -> Vec<u32> {
        if !self.connected || app_ids.is_empty() {
            return Vec::new();
        }
        let client = Arc::clone(&self.client);
        let apps: Vec<u32> = app_ids.to_vec();
        let mut out: Option<Vec<u32>> = None;
        let out_ref = &mut out;
        self.block_on_fresh_thread(move |runtime| {
            *out_ref = Some(runtime.block_on(async move {
                use steamkit::steam::handlers::steam_apps::steam_apps::SteamApps;
                let apps_handler = SteamApps::new(&client);
                match tokio::time::timeout(
                    CM_JOB_TIMEOUT,
                    apps_handler.request_free_licenses(&apps),
                )
                .await
                {
                    Ok(Ok(cb)) => cb.granted_apps().to_vec(),
                    _ => Vec::new(),
                }
            }));
        });
        out.unwrap_or_default()
    }

    fn set_nickname(&mut self, name: &str) -> bool {
        if !self.connected {
            return false;
        }
        self.friends.set_persona_name(name).is_ok()
    }

    fn set_games_played(&mut self, app_ids: &[u32]) {
        // Defense in depth at the send itself: the core gates on
        // the same state, but the callback can land between its
        // check and this send, and a non-empty ClientGamesPlayed
        // while another client holds the playing session logs the
        // bot off with LoggedInElsewhere. Refuse here too; the
        // core re-applies the selection once the session is free.
        if !app_ids.is_empty()
            && matches!(
                self.playing_session.lock_some().and_then(|p| *p),
                Some((true, _))
            )
        {
            crate::log_line!("games-played send suppressed: account occupied on another device");
            return;
        }
        self.send_games_played(app_ids);
    }
}

/// The `client_os_type` of games-played messages: the same value
/// steamkit-rs detects for the CM logon (its `get_os_type` is private,
/// so the Linux kernel-version table is mirrored here; other platforms
/// report Unknown, which Steam treats as unspecified).
fn client_os_type() -> u32 {
    use steamkit::base::generated::steam_language::EOSType;
    #[cfg(target_os = "linux")]
    let os = {
        let text = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
        let mut parts = text.trim().split('.');
        let major: i32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(-1);
        let minor: i32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(-1);
        match major {
            2 => match minor {
                2 => EOSType::Linux22,
                4 => EOSType::Linux24,
                6 => EOSType::Linux26,
                _ => EOSType::LinuxUnknown,
            },
            3 => match minor {
                2 => EOSType::Linux32,
                5 => EOSType::Linux35,
                6 => EOSType::Linux36,
                10 => EOSType::Linux310,
                16 => EOSType::Linux316,
                18 => EOSType::Linux318,
                _ => EOSType::Linux3x,
            },
            4 => match minor {
                1 => EOSType::Linux41,
                4 => EOSType::Linux44,
                9 => EOSType::Linux49,
                14 => EOSType::Linux414,
                19 => EOSType::Linux419,
                _ => EOSType::Linux4x,
            },
            5 => match minor {
                4 => EOSType::Linux54,
                10 => EOSType::Linux510,
                _ => EOSType::Linux5x,
            },
            6 => EOSType::Linux6x,
            7 => EOSType::Linux7x,
            _ => EOSType::LinuxUnknown,
        }
    };
    #[cfg(not(target_os = "linux"))]
    let os = EOSType::Unknown;
    os as i32 as u32
}

impl Drop for SteamKitClient {
    fn drop(&mut self) {
        // A tokio runtime cannot be dropped inside another runtime's context
        // (the app itself runs under tokio); drop it on a plain thread.
        if let Some(runtime) = self.runtime.take() {
            let _ = std::thread::spawn(move || drop(runtime)).join();
        }
    }
}

#[cfg(test)]
mod guard_authenticator_tests {
    use super::*;

    #[test]
    fn audit6_pics_failure_preserves_games_cache() {
        let old = vec![
            (730, "Counter-Strike 2".to_owned()),
            (440, "TF2".to_owned()),
        ];
        // Failed expansion (empty fresh list): cache untouched.
        assert_eq!(merge_games_cache(old.clone(), Vec::new(), false), old);
        // Successful expansion: fresh list wins, known names fill
        // gaps, genuinely empty library clears.
        assert_eq!(
            merge_games_cache(
                old.clone(),
                vec![(730, String::new()), (570, "Dota 2".to_owned())],
                true
            ),
            vec![
                (730, "Counter-Strike 2".to_owned()),
                (570, "Dota 2".to_owned())
            ]
        );
        assert!(merge_games_cache(old, Vec::new(), true).is_empty());
    }

    fn authenticator(device_code: Option<String>, manual: Option<String>) -> GuardAuthenticator {
        GuardAuthenticator {
            email_code: None,
            device_code,
            device_code_source: None,
            code_file: None,
            manual_code: Arc::new(Mutex::new(manual)),
            last_code: Mutex::new(None),
            awaiting: Arc::new(AtomicU8::new(0)),
            guard_rejections: Arc::new(AtomicU64::new(0)),
            session_start: std::time::SystemTime::now(),
        }
    }

    fn run<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    #[test]
    fn device_confirmation_declined_when_panel_code_waiting() {
        let auth = authenticator(None, Some("AB3DE".into()));
        assert!(!run(auth.accept_device_confirmation()).unwrap());
        assert_eq!(auth.awaiting.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn device_confirmation_accepted_and_advertised_without_any_code() {
        let auth = authenticator(None, None);
        assert!(run(auth.accept_device_confirmation()).unwrap());
        assert_eq!(auth.awaiting.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn device_confirmation_declined_with_preset_device_code() {
        let auth = authenticator(Some("AB3DE".into()), None);
        assert!(!run(auth.accept_device_confirmation()).unwrap());
    }

    #[test]
    fn device_code_source_generates_at_use_and_declines_confirmation() {
        // Audit-4: the maFile code must be minted when Steam asks,
        // not armed before logon to expire in the slot. The source
        // counts its calls: nothing is generated at setup or at
        // the confirmation decision, exactly one fresh code at use.
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let mut auth = authenticator(None, None);
        auth.device_code_source = Some(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            Some("FRESH".to_owned())
        }));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!run(auth.accept_device_confirmation()).unwrap());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(run(auth.get_device_code(false)).unwrap(), "FRESH");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn user_initiated_disconnect_does_not_mark_connection_lost() {
        let flag = AtomicBool::new(false);
        let connected = AtomicBool::new(true);
        note_disconnect(&flag, &connected, true);
        assert!(!flag.load(Ordering::SeqCst));
        note_disconnect(&flag, &connected, false);
        assert!(flag.load(Ordering::SeqCst));
        assert!(!connected.load(Ordering::SeqCst));
    }

    #[test]
    fn guard_code_file_only_when_explicitly_configured() {
        use std::ffi::OsString;
        // Unset or empty: no polling, never a shared default path.
        assert_eq!(guard_code_file(None, "bot1"), None);
        assert_eq!(guard_code_file(Some(OsString::from("")), "bot1"), None);
        assert_eq!(guard_code_file(Some(OsString::from("  ")), "bot1"), None);
        // Explicit path verbatim (the targeted-bot workflow).
        assert_eq!(
            guard_code_file(Some(OsString::from("/run/guard-friday.txt")), "pemboy004"),
            Some(PathBuf::from("/run/guard-friday.txt"))
        );
        // {login} scopes one setting per bot, sanitized.
        assert_eq!(
            guard_code_file(Some(OsString::from("/run/guard-{login}.txt")), "pemboy004"),
            Some(PathBuf::from("/run/guard-pemboy004.txt"))
        );
        assert_eq!(
            guard_code_file(Some(OsString::from("/run/{login}")), "../evil"),
            Some(PathBuf::from("/run/.._evil"))
        );
    }

    #[test]
    fn superseded_pump_stops_being_current() {
        let current = AtomicU64::new(1);
        assert!(pump_is_current(1, &current));
        current.fetch_add(1, Ordering::SeqCst);
        assert!(!pump_is_current(1, &current));
        assert!(pump_is_current(2, &current));
    }

    #[test]
    fn pending_result_wait_resolves_and_cleans_up() {
        let pending: PendingResults = Arc::new(Mutex::new(std::collections::HashMap::new()));
        pending_register(&pending, 42);
        let completer = Arc::clone(&pending);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            pending_complete(&completer, 42, true);
        });
        assert_eq!(
            pending_wait(&pending, 42, Duration::from_secs(5)),
            Some(true)
        );
        assert!(pending.lock_recover().is_empty());
        // Unanswered registrations time out and are removed.
        pending_register(&pending, 43);
        assert_eq!(pending_wait(&pending, 43, Duration::from_millis(60)), None);
        assert!(pending.lock_recover().is_empty());
        // A completion for an unregistered key is dropped, not stored.
        pending_complete(&pending, 99, true);
        assert!(pending.lock_recover().is_empty());
    }

    #[test]
    fn persona_hashes_are_bounded_oldest_first() {
        let mut map = std::collections::HashMap::new();
        let mut order = std::collections::VecDeque::new();
        for id in 0..(MAX_PERSONA_HASHES as u64 + 10) {
            insert_persona_hash(&mut map, &mut order, id, format!("h{id}"));
        }
        assert_eq!(map.len(), MAX_PERSONA_HASHES);
        assert!(!map.contains_key(&0));
        assert!(map.contains_key(&(MAX_PERSONA_HASHES as u64 + 9)));
        // Updating an existing entry does not evict another.
        let newest = MAX_PERSONA_HASHES as u64 + 9;
        insert_persona_hash(&mut map, &mut order, newest, "new".into());
        assert_eq!(map.len(), MAX_PERSONA_HASHES);
        assert_eq!(map.get(&newest).map(String::as_str), Some("new"));
    }

    #[test]
    fn stale_state_callbacks_are_gated_until_connected() {
        // Previous session callbacks delivered before this session
        // ConnectedCallback find the flag down and are dropped.
        let connected = AtomicBool::new(false);
        assert!(!callback_is_current(&connected));
        connected.store(true, Ordering::SeqCst);
        assert!(callback_is_current(&connected));
    }

    #[test]
    fn cm_discovery_selects_websocket_endpoints_once() {
        use steamkit::steam::discovery::server_record::ServerRecord;
        let records = vec![
            ServerRecord::create_web_socket_server("cm-a.example:443").unwrap(),
            ServerRecord::create_dns_socket_server("cm-b.example:27017").unwrap(),
            ServerRecord::create_web_socket_server("cm-a.example:443").unwrap(),
            ServerRecord::create_web_socket_server("cm-c.example:443").unwrap(),
        ];
        let selected = select_websocket_servers(records);
        let hosts: Vec<String> = selected.iter().map(|r| r.get_host()).collect();
        assert_eq!(hosts, vec!["cm-a.example", "cm-c.example"]);
        // Fallbacks always exist and are WebSocket endpoints.
        assert_eq!(cm_fallback_servers().len(), 2);
    }

    #[test]
    fn stale_disconnect_before_connect_does_not_mark_connection_lost() {
        // A previous session disconnect delivered by the next
        // logon pump before its ConnectedCallback: connected_flag
        // is still false, so it must not poison the fresh session.
        let flag = AtomicBool::new(false);
        let connected = AtomicBool::new(false);
        note_disconnect(&flag, &connected, false);
        assert!(!flag.load(Ordering::SeqCst));
    }
}
