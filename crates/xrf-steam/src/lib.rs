//! Steam network boundary.
//!
//! Everything ASF does through SteamKit2 lives behind [`SteamClient`] so the
//! rest of the workspace never depends on a concrete Steam implementation.
//! The production implementation is planned on `steamkit` (steamkit-rs, the
//! Rust port of SteamKit2 — CM over TCP/WebSocket/UDP, password/Steam Guard/QR
//! logon, SteamUser/SteamFriends/SteamApps handlers) with `steamwire` as the
//! reference for the web side (trades, inventory, mobile confirmations).
//! See BLUEPRINT.md §4. A fake implementation drives the tests, so no live
//! Steam connection is ever needed (or allowed) in CI.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogOnError {
    InvalidPassword,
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

/// The subset of SteamKit2's surface that ASF's bot core actually uses.
pub mod app_id_cache;
pub mod web;

/// The parental-control facts Steam reports in the logon response
/// (SteamKit2's `ParentalSettings` proto): whether family view is
/// enabled, and the PIN hash + salt used to validate a candidate code
/// (`passwordhashtype` 4 = PBKDF2, 6 = SCrypt, ASF's
/// `Bot.ValidateSteamParental`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentalSettings {
    pub is_enabled: bool,
    pub password_hash: Vec<u8>,
    pub salt: Vec<u8>,
    pub hash_type: u32,
}

pub trait SteamClient {
    fn log_on(&mut self, login: &str, password: &str) -> Result<LoggedOn, LogOnError>;

    /// Steam Guard code (e-mail auth code or 2FA) for the next logon attempt.
    /// Default: unsupported and ignored (fake client).
    fn set_auth_code(&mut self, _code: Option<String>) {}

    /// Mobile-authenticator 2FA code for the next logon attempt.
    /// Default: unsupported and ignored (fake client).
    fn set_two_factor_code(&mut self, _code: Option<String>) {}

    /// Refresh token from an earlier auth session; when set, logon skips the
    /// password + Guard flow entirely. Default: unsupported (fake client).
    fn set_refresh_token(&mut self, _token: Option<String>) {}

    /// Tokens produced by the last successful auth session, for persistence.
    fn session_tokens(&self) -> Option<SessionTokens> {
        None
    }
    /// Web-capable access token from the current CM session (ASF's
    /// `Bot.AccessToken`): the backing credential of the web session.
    /// Default: none (fake client).
    fn access_token(&self) -> Option<String> {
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
    /// Owned games with display names (ASF's `owns` data). The default
    /// knows IDs only; live clients fill names from PICS app info.
    fn owned_games(&self) -> Vec<(u32, String)> {
        self.owned_app_ids().into_iter().map(|id| (id, String::new())).collect()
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
    /// ASF's EUserInputType the logon is currently waiting for, if any:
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
    /// Accept a pending friend invite (ASF's `ArchiHandler.AddFriend`
    /// in `OnFriendsList`). Default: unsupported.
    fn accept_friend_invite(&mut self, _steam_id: u64) -> bool {
        false
    }
    /// Decline a pending friend invite (ASF's `RemoveFriend`).
    fn decline_friend_invite(&mut self, _steam_id: u64) -> bool {
        false
    }
    /// Decline a pending group invite (ASF's
    /// `ArchiHandler.AcknowledgeClanInvite(id, false)`). Accepting a
    /// group invite is deliberately not offered: ASF accepts only its
    /// configured master clan, and XinuRustyFarm never configures one.
    fn decline_group_invite(&mut self, _clan_id: u64) -> bool {
        false
    }
    /// Guest passes waiting to be redeemed, as reported by Steam's
    /// GuestPassList callback (ASF's `OnGuestPassList` source).
    /// Default: none (fake client).
    fn take_guest_passes(&mut self) -> Vec<u64> {
        Vec::new()
    }
    /// Redeem one guest pass (ASF's `ArchiHandler.RedeemGuestPass`).
    /// Default: unsupported.
    fn redeem_guest_pass(&mut self, _guest_pass_id: u64) -> bool {
        false
    }
    /// Wallet info as reported by Steam (balance in cents + currency
    /// code), once known. Default: unknown.
    fn wallet(&self) -> Option<(i64, i32)> {
        None
    }
    /// Request free licenses (ASF's ADDLICENSE via SteamApps
    /// RequestFreeLicense); returns the granted appIDs.
    fn request_free_license(&mut self, _app_ids: &[u32]) -> Vec<u32> {
        Vec::new()
    }
    /// Set the account's persona name (ASF's NICKNAME). Default: unsupported.
    fn set_nickname(&mut self, _name: &str) -> bool {
        false
    }

    /// Start "playing" the given apps — this is what card idling looks like
    /// to the Steam network (SteamUser `games_played`).
    fn set_games_played(&mut self, app_ids: &[u32]);

    /// Persona presentation from `BotConfig.OnlineStatus` /
    /// `BotConfig.OnlineFlags` (ASF's `Bot.ResetPersonaState`, applied on
    /// every logon): the client stores the pair and applies it right
    /// after a successful logon, and immediately when called while
    /// already connected. Default: ignored (fake client).
    fn set_persona(&mut self, _status: i32, _flags: i32) {}

    /// ASF's `ArchiHandler.PlayGames` with a custom game name
    /// (`BotConfig.CustomGamePlayedWhileFarming` /
    /// `CustomGamePlayedWhileIdle`): the name rides as a shortcut entry
    /// ahead of the real games. Default: the name is ignored.
    fn set_games_played_named(&mut self, app_ids: &[u32], _custom_name: Option<&str>) {
        self.set_games_played(app_ids);
    }

    /// Logon presentation from the config (ASF's `LogOnDetails`):
    /// `BotConfig.GamingDeviceType`, and the already-formatted machine
    /// name derived from `BotConfig.MachineName`. Consumed by the next
    /// logon (auth session device name + CM logon details). Default:
    /// ignored (fake client).
    fn set_logon_presentation(&mut self, _gaming_device_type: i32, _machine_name: Option<String>) {}
}

/// The `GameID` ASF's `PlayGames` uses for a custom game name: a
/// shortcut (`GameType.Shortcut` = 2 in the type byte) with
/// `ModID = u32::MAX` and AppID 0 — verified against the SteamKit2
/// assembly ASF ships (`new GameID { AppType = Shortcut, ModID =
/// uint.MaxValue }` = 0xFFFFFFFF02000000).
pub const CUSTOM_GAME_ID: u64 = 0xFFFF_FFFF_0200_0000;

/// Steam's concurrent-games cap (ASF's `MaxGamesPlayedConcurrently`).
pub const MAX_GAMES_PLAYED: usize = 32;

/// Build the `(game_id, game_extra_info)` entries of a
/// `CMsgClientGamesPlayed` body, ASF `PlayGames` style: a non-empty
/// custom name becomes the first (shortcut) entry, followed by the
/// unique positive app IDs. When the cap is hit, ASF sacrifices the
/// custom entry to make room for one more real game; further games
/// beyond the cap are dropped (ASF throws for the no-name case — a
/// library must not panic its host, so we truncate instead).
pub fn build_play_entries(
    app_ids: &[u32],
    custom_name: Option<&str>,
) -> Vec<(u64, Option<String>)> {
    let name = custom_name.filter(|s| !s.is_empty());
    let mut entries: Vec<(u64, Option<String>)> = Vec::new();
    if let Some(name) = name {
        entries.push((CUSTOM_GAME_ID, Some(name.to_owned())));
    }
    let mut seen = std::collections::BTreeSet::new();
    for &app in app_ids {
        if app == 0 || !seen.insert(app) {
            continue;
        }
        if entries.len() >= MAX_GAMES_PLAYED {
            if entries.first().map(|(id, _)| *id) == Some(CUSTOM_GAME_ID) {
                entries.remove(0);
            } else {
                break;
            }
        }
        entries.push((u64::from(app), None));
    }
    entries
}

#[cfg(feature = "steamkit")]
mod steamkit_client;
#[cfg(feature = "steamkit")]
pub use steamkit_client::SteamKitClient;
pub use app_id_cache::init_app_id_cache;

/// In-memory fake for tests and `--dry-run`. Never touches the network.
#[derive(Default)]
pub struct FakeSteamClient {
    connected: bool,
    games_played: Vec<u32>,
    persona: Option<(i32, i32)>,
    games_played_named: Option<(Vec<u32>, Option<String>)>,
    logon_presentation: Option<(i32, Option<String>)>,
    parental: Option<ParentalSettings>,
    friend_invites: Vec<u64>,
    group_invites: Vec<u64>,
    accepted_invites: Vec<u64>,
    declined_friend_invites: Vec<u64>,
    declined_group_invites: Vec<u64>,
    guest_passes: Vec<u64>,
    redeemed_guest_passes: Vec<u64>,
}

impl FakeSteamClient {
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

    /// Last `(app_ids, custom_name)` passed to `set_games_played_named`.
    pub fn games_played_named(&self) -> Option<&(Vec<u32>, Option<String>)> {
        self.games_played_named.as_ref()
    }

    /// Last `(gaming_device_type, machine_name)` logon presentation.
    pub fn logon_presentation(&self) -> Option<&(i32, Option<String>)> {
        self.logon_presentation.as_ref()
    }
}

impl SteamClient for FakeSteamClient {
    fn log_on(&mut self, login: &str, _password: &str) -> Result<LoggedOn, LogOnError> {
        if login.is_empty() {
            return Err(LogOnError::InvalidPassword);
        }
        self.connected = true;
        Ok(LoggedOn { steam_id: 76_561_197_960_265_728, account_name: login.to_owned() })
    }
    fn log_off(&mut self) { self.connected = false; }
    fn is_connected(&self) -> bool { self.connected }
    fn owned_app_ids(&self) -> Vec<u32> { vec![730, 570] }
    fn owned_games(&self) -> Vec<(u32, String)> {
        vec![(730, "Counter-Strike 2".to_owned()), (570, "Dota 2".to_owned())]
    }
    fn set_games_played(&mut self, app_ids: &[u32]) { self.games_played = app_ids.to_vec(); }
    fn set_games_played_named(&mut self, app_ids: &[u32], custom_name: Option<&str>) {
        self.games_played = app_ids.to_vec();
        self.games_played_named = Some((app_ids.to_vec(), custom_name.map(str::to_owned)));
    }
    fn set_persona(&mut self, status: i32, flags: i32) { self.persona = Some((status, flags)); }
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
        self.accepted_invites.push(steam_id);
        true
    }
    fn decline_friend_invite(&mut self, steam_id: u64) -> bool {
        self.friend_invites.retain(|id| *id != steam_id);
        self.declined_friend_invites.push(steam_id);
        true
    }
    fn decline_group_invite(&mut self, clan_id: u64) -> bool {
        self.group_invites.retain(|id| *id != clan_id);
        self.declined_group_invites.push(clan_id);
        true
    }
    fn take_guest_passes(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.guest_passes)
    }
    fn redeem_guest_pass(&mut self, guest_pass_id: u64) -> bool {
        self.redeemed_guest_passes.push(guest_pass_id);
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
    fn play_entries_plain_games() {
        let entries = build_play_entries(&[730, 570, 730, 0], None);
        assert_eq!(entries, vec![(730, None), (570, None)]);
    }

    #[test]
    fn play_entries_custom_name_first() {
        let entries = build_play_entries(&[730], Some("Turun Berat Badan"));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], (CUSTOM_GAME_ID, Some("Turun Berat Badan".to_owned())));
        assert_eq!(entries[1], (730, None));
        // Empty names are treated as absent (ASF checks IsNullOrEmpty).
        assert_eq!(build_play_entries(&[730], Some("")), vec![(730, None)]);
    }

    #[test]
    fn play_entries_cap_sacrifices_custom_entry() {
        let apps: Vec<u32> = (1..=33).collect();
        let entries = build_play_entries(&apps, Some("custom"));
        assert_eq!(entries.len(), MAX_GAMES_PLAYED);
        // The shortcut entry was dropped to fit the 32nd real game.
        assert!(entries.iter().all(|(id, _)| *id != CUSTOM_GAME_ID));
        assert_eq!(entries.last().unwrap().0, 32);
        // Without a name, games past the cap are truncated.
        let entries = build_play_entries(&apps, None);
        assert_eq!(entries.len(), MAX_GAMES_PLAYED);
        assert_eq!(entries.last().unwrap().0, 32);
    }
}
