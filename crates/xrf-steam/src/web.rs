//! Steam web session (ASF's `ArchiWebHandler` foundation).
//!
//! ASF does not log in to the Steam website separately: the access token
//! from the CM auth session becomes the `steamLoginSecure` cookie
//! (`{steamID}||{accessToken}`), plus a random `sessionid`. This module is
//! that cookie jar + HTTP client: one session per bot, cookies refreshed
//! from `Set-Cookie` response headers, requests against steamcommunity /
//! the Steam store with the session attached.
//!
//! The access token is a credential: it is never logged or serialized.

use std::collections::BTreeMap;
use std::sync::Mutex;
use xrf_config::MutexExt;

/// Body caps (audit batch 3 #5): no Steam web response may allocate
/// unboundedly. Inventory pages are the one legitimately huge shape.
pub const MAX_WEB_BODY_BYTES: u64 = 8 * 1024 * 1024;
pub const MAX_INVENTORY_BODY_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_APPDETAILS_BODY_BYTES: u64 = 2 * 1024 * 1024;

/// Process-wide badge-scrape turnstile shared by farming discovery
/// and the completed-sets rescrape (audit batch 3 #1/#2): one badge
/// walk at a time across all bots (shared public IP).
pub fn badge_scrape_turnstile() -> std::sync::MutexGuard<'static, ()> {
    static TURNSTILE: Mutex<()> = Mutex::new(());
    TURNSTILE.lock_recover()
}

/// The `exp` claim (Unix seconds) of a Steam access token, which
/// is a JWT: header.payload.signature, payload base64url JSON.
/// `None` for anything that does not parse as such — an opaque or
/// malformed token is treated as non-expiring by the caller rather
/// than reminted in a loop.
pub fn access_token_expiry(token: &str) -> Option<u64> {
    let payload = token.split('.').nth(1)?;
    // base64url decode without padding.
    let mut value: u32 = 0;
    let mut bits: u32 = 0;
    let mut decoded: Vec<u8> = Vec::with_capacity(payload.len() * 3 / 4);
    for byte in payload.bytes() {
        let digit = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a' + 26),
            b'0'..=b'9' => u32::from(byte - b'0' + 52),
            b'-' => 62,
            b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        value = (value << 6) | digit;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((value >> bits) as u8);
        }
    }
    let claims: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    claims.get("exp")?.as_u64()
}

/// True when the token's JWT expiry has passed (or is within a
/// minute of passing, so a request started now does not ride a
/// token that dies mid-flight). Tokens without a parseable `exp`
/// are never "expired" here.
pub fn access_token_expired(token: &str, now_secs: u64) -> bool {
    access_token_expiry(token).is_some_and(|exp| exp <= now_secs.saturating_add(60))
}

/// Seconds east of UTC for the `timezoneOffset` cookie Steam uses
/// to render dates. Was hardcoded to 25200 (UTC+7, the original
/// operator's zone), which misreported every other install's
/// local time to Steam. Resolution order: the
/// `XRF_TIMEZONE_OFFSET_SECS` environment override (seconds east
/// of UTC, e.g. 25200 or -18000), then the system zone from
/// `/etc/localtime` (TZif), then UTC. Cached: the zone does not
/// change under a running process in any way worth re-reading
/// the file for on every request.
pub fn local_timezone_offset_secs() -> i32 {
    static OFFSET: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *OFFSET.get_or_init(|| {
        if let Ok(raw) = std::env::var("XRF_TIMEZONE_OFFSET_SECS") {
            if let Ok(secs) = raw.trim().parse::<i32>() {
                return secs.clamp(-14 * 3600, 14 * 3600);
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        std::fs::read("/etc/localtime")
            .ok()
            .and_then(|bytes| tzif_offset_at(&bytes, now))
            .unwrap_or(0)
    })
}

/// UTC offset (seconds east) in effect at `epoch` per a TZif file
/// (the `/etc/localtime` format), or `None` for anything that
/// does not parse. Handles TZif v1 and the v2+ 64-bit block.
fn tzif_offset_at(bytes: &[u8], epoch: i64) -> Option<i32> {
    fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }
    fn be_i32(bytes: &[u8], at: usize) -> Option<i32> {
        Some(i32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
    }
    // One header (44 bytes) + data block; returns the offset and
    // the block length so a v2 file can skip its v1 block.
    fn block(bytes: &[u8], epoch: i64, wide: bool) -> Option<(Option<i32>, usize)> {
        if bytes.get(0..4)? != b"TZif" {
            return None;
        }
        let isutcnt = be_u32(bytes, 20)? as usize;
        let isstdcnt = be_u32(bytes, 24)? as usize;
        let leapcnt = be_u32(bytes, 28)? as usize;
        let timecnt = be_u32(bytes, 32)? as usize;
        let typecnt = be_u32(bytes, 36)? as usize;
        let charcnt = be_u32(bytes, 40)? as usize;
        if typecnt == 0 {
            return None;
        }
        let time_size = if wide { 8 } else { 4 };
        let leap_size = if wide { 12 } else { 8 };
        let times_at = 44;
        let types_at = times_at + timecnt * time_size;
        let ttinfo_at = types_at + timecnt;
        let total = ttinfo_at + typecnt * 6 + charcnt + leapcnt * leap_size + isstdcnt + isutcnt;
        if bytes.len() < total {
            return None;
        }
        let offset_of =
            |index: usize| -> Option<i32> { be_i32(bytes, ttinfo_at + index.min(typecnt - 1) * 6) };
        // Last transition at or before epoch governs; before the
        // first transition, use the first non-DST type (the TZif
        // convention), else type 0.
        let mut chosen: Option<usize> = None;
        for i in 0..timecnt {
            let at = times_at + i * time_size;
            let when = if wide {
                i64::from_be_bytes(bytes.get(at..at + 8)?.try_into().ok()?)
            } else {
                i64::from(be_i32(bytes, at)?)
            };
            if when <= epoch {
                chosen = Some(*bytes.get(types_at + i)? as usize);
            } else {
                break;
            }
        }
        let index = match chosen {
            Some(index) => index,
            None => (0..typecnt)
                .find(|&i| bytes.get(ttinfo_at + i * 6 + 4) == Some(&0))
                .unwrap_or(0),
        };
        Some((offset_of(index), total))
    }
    let version = *bytes.get(4)?;
    if version == 0 {
        return block(bytes, epoch, false)?.0;
    }
    // v2+: skip the v1 block, read the 64-bit block after it.
    let (_, v1_len) = block(bytes, epoch, false)?;
    block(bytes.get(v1_len..)?, epoch, true)?.0
}

struct WebSessionInner {
    steam_id: u64,
    access_token: String,
    session_id: String,
    cookies: Mutex<BTreeMap<String, String>>,
    agent: ureq::Agent,
    proxy: Option<ProxyConfig>,
    /// Parental unlock latched once per pooled session (#8).
    parental_unlocked: std::sync::atomic::AtomicBool,
}

/// Audit-5 Tuesday-429 latch, keyed by SteamID process-wide.
/// The completed-sets rescrape backoff used to live on the pooled
/// session, whose pool key includes the access-token hash: every
/// token remint (daily) built a fresh session with no latch, and
/// the farming discovery scrape never consulted it at all — so a
/// persistently throttled account (Tuesday) kept getting badge
/// walks from both paths at base cadence. One latch per account,
/// shared by both scrapers, survives remints and handle swaps.
fn badge_backoff_map() -> &'static Mutex<std::collections::HashMap<u64, (std::time::Instant, u32)>>
{
    static MAP: std::sync::OnceLock<
        Mutex<std::collections::HashMap<u64, (std::time::Instant, u32)>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// When badge scraping for `steam_id` may resume, if latched.
pub fn badge_backoff_until(steam_id: u64) -> Option<std::time::Instant> {
    let map = badge_backoff_map().lock_recover();
    map.get(&steam_id)
        .map(|(until, _)| *until)
        .filter(|until| *until > std::time::Instant::now())
}

/// How long an expired latch entry keeps its 429 streak
/// (audit-6): the deferred path only scrapes again AFTER the
/// latch expires, so pruning expired entries before reading the
/// streak reset it on every cycle — a persistently throttled
/// account (Tuesday) scraped at the base cadence forever and the
/// doubling never engaged. The streak now survives expiry for a
/// day; a scrape that succeeds clears it outright, and an account
/// left alone longer than the grace starts fresh.
const BADGE_STREAK_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// Ceiling for the latched badge-scrape backoff: 6 hours.
const MAX_BADGE_BACKOFF_MINUTES: u64 = 360;

/// Latch/extend the badge-scrape backoff after a 429: base
/// `base_minutes`, doubling per consecutive 429, cap 6 h (never
/// below the base). Returns the latched delay.
pub fn note_badge_rate_limited(steam_id: u64, base_minutes: u8) -> std::time::Duration {
    let mut map = badge_backoff_map().lock_recover();
    note_badge_rate_limited_in(&mut map, steam_id, base_minutes, std::time::Instant::now())
}

fn note_badge_rate_limited_in(
    map: &mut std::collections::HashMap<u64, (std::time::Instant, u32)>,
    steam_id: u64,
    base_minutes: u8,
    now: std::time::Instant,
) -> std::time::Duration {
    // Bound the map without losing live streaks: an entry is dead
    // weight only once its latch expired more than the grace ago.
    map.retain(|_, (until, _)| *until + BADGE_STREAK_GRACE > now);
    let streak = map
        .get(&steam_id)
        .map(|(_, streak)| streak.saturating_add(1).min(16))
        .unwrap_or(1);
    let base = u64::from(base_minutes.max(1));
    let delay_minutes =
        (base << streak.saturating_sub(1).min(4)).min(MAX_BADGE_BACKOFF_MINUTES.max(base));
    let delay = std::time::Duration::from_secs(delay_minutes.saturating_mul(60));
    map.insert(steam_id, (now + delay, streak));
    delay
}

/// A successful badge scrape clears the account's latch/streak.
pub fn clear_badge_backoff(steam_id: u64) {
    badge_backoff_map().lock_recover().remove(&steam_id);
}

/// A logged-in Steam web session for one account. Cheap to clone:
/// clones share the pooled inner (cookie jar, agent, parental latch).
#[derive(Clone)]
pub struct WebSession {
    inner: std::sync::Arc<WebSessionInner>,
}

/// Per-bot web proxy (ASF's `BotConfig.WebProxy` cluster): the proxy
/// URL text plus the optional separate credentials ASF applies on top
/// (`WebProxyUsername`/`WebProxyPassword` replace any URI userinfo).
/// Only web traffic uses it — ASF never routes the CM connection
/// through the web proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub url: String,
    pub username: Option<String>,
    pub password: Option<String>,
}

/// Build the ureq proxy for `cfg`, or a visible error. ASF silently
/// treats an unparseable proxy URI as "no proxy", which routes the
/// bot's web traffic DIRECTLY — leaking the real IP the proxy was
/// configured to hide, with nothing in the log. XRFarm deviates:
/// an invalid configured proxy is an error the caller must surface,
/// and no session is built on top of it (fail closed, never direct).
/// The error never echoes the URL: it may carry userinfo credentials.
pub fn build_proxy(cfg: &ProxyConfig) -> Result<ureq::Proxy, String> {
    let invalid = || {
        "Invalid WebProxy: expected a proxy URL like http://host:port,          https://host:port or socks5://host:port."
            .to_owned()
    };
    let base = ureq::Proxy::new(cfg.url.trim()).map_err(|_| invalid())?;
    if base.host().is_empty() || base.port() == 0 {
        return Err(invalid());
    }
    if cfg.username.is_none() && cfg.password.is_none() {
        return Ok(base);
    }
    let mut builder = ureq::Proxy::builder(base.protocol())
        .host(base.host())
        .port(base.port());
    if let Some(username) = &cfg.username {
        builder = builder.username(username);
    }
    if let Some(password) = &cfg.password {
        builder = builder.password(password);
    }
    builder.build().map_err(|_| invalid())
}

/// Validate a configured proxy without building a session (config
/// save path): `Ok(())` when the proxy is usable.
pub fn validate_proxy(cfg: &ProxyConfig) -> Result<(), String> {
    build_proxy(cfg).map(|_| ())
}

fn build_agent(proxy: Option<ureq::Proxy>) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(std::time::Duration::from_secs(30)));
    if let Some(proxy) = proxy {
        builder = builder.proxy(Some(proxy));
    }
    let agent: ureq::Agent = builder.build().into();
    agent
}

fn new_session_id() -> String {
    // 24 hex chars, seeded from the OS RNG when available: the
    // sessionid doubles as the CSRF token on every form POST, so it
    // should be unpredictable (ASF uses random bytes). Time/pid
    // remains only as a fallback seed.
    let mut seed = [0u8; 8];
    let from_os = match xrf_config::crypto::os_random_bytes(8) {
        Some(bytes) => {
            seed.copy_from_slice(&bytes);
            true
        }
        None => false,
    };
    let mut x = u64::from_le_bytes(seed);
    if !from_os || x == 0 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        x ^= nanos ^ (u64::from(std::process::id()) << 32) ^ 0x9E37_79B9_7F4A_7C15;
    }
    let mut out = String::with_capacity(24);
    while out.len() < 24 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.push_str(&format!("{x:016x}"));
    }
    out.truncate(24);
    out
}

/// Cookie-jar bounds (audit-6): Steam sets a handful of small
/// cookies; an unbounded jar let a hostile or broken endpoint
/// grow it (and every later Cookie header) without limit. New
/// names past the cap are refused; refreshing an existing cookie
/// always works, so the session cookies Steam rotates keep
/// updating. The two cookies the header builds itself are never
/// stored from the wire.
const MAX_COOKIES: usize = 64;
const MAX_COOKIE_NAME_BYTES: usize = 128;
const MAX_COOKIE_VALUE_BYTES: usize = 4096;

fn absorb_cookie(cookies: &mut BTreeMap<String, String>, set_cookie: &str) {
    // `name=value; Path=/; ...` — attributes after the first ';'
    // are not part of the pair (and a bare pair is legal too).
    let pair = set_cookie.split(';').next().unwrap_or_default();
    let Some((name, value)) = pair.split_once('=') else {
        return;
    };
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty()
        || name.len() > MAX_COOKIE_NAME_BYTES
        || value.len() > MAX_COOKIE_VALUE_BYTES
        || name == "sessionid"
        || name == "steamLoginSecure"
        // A name carrying separators/control bytes could break the
        // Cookie header apart when echoed back.
        || !name
            .bytes()
            .all(|b| b.is_ascii_graphic() && !matches!(b, b'=' | b';' | b','))
        || value.bytes().any(|b| b < 0x20 || b == 0x7f || b == b';')
    {
        return;
    }
    if !cookies.contains_key(name) && cookies.len() >= MAX_COOKIES {
        return;
    }
    cookies.insert(name.to_owned(), value.to_owned());
}

impl WebSession {
    pub fn new(steam_id: u64, token: impl Into<String>) -> Self {
        Self::build(steam_id, token.into(), None)
    }

    /// A session whose HTTP traffic goes through the bot's configured
    /// web proxy (ASF's `BotConfig.WebProxy`). An invalid proxy is
    /// an `Err` — the session is NOT built direct (see
    /// [`build_proxy`]).
    pub fn try_new_proxied(
        steam_id: u64,
        token: impl Into<String>,
        proxy: &ProxyConfig,
    ) -> Result<Self, String> {
        Ok(Self::build(
            steam_id,
            token.into(),
            Some(build_proxy(proxy)?),
        ))
    }

    fn build(steam_id: u64, access_token: String, proxy: Option<ureq::Proxy>) -> Self {
        Self::from_inner(WebSessionInner {
            steam_id,
            access_token,
            session_id: new_session_id(),
            cookies: Mutex::new(BTreeMap::new()),
            agent: build_agent(proxy),
            proxy: None,
            parental_unlocked: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn from_inner(inner: WebSessionInner) -> Self {
        Self {
            inner: std::sync::Arc::new(inner),
        }
    }

    /// Pooled session per (SteamID, token, proxy) (#8): repeated
    /// web_session() calls reuse the cookie jar/agent and the
    /// parental-unlock latch instead of rebuilding (and re-unlocking)
    /// on every loop tick. Weak entries: the pool never keeps a
    /// session alive past its last user.
    pub fn pooled(
        steam_id: u64,
        token: impl Into<String>,
        proxy: Option<&ProxyConfig>,
    ) -> Result<Self, String> {
        let token = token.into();
        fn fnv(parts: &[&str]) -> u64 {
            let mut hash = 0xcbf29ce484222325u64;
            for part in parts {
                for byte in part.bytes().chain(std::iter::once(0)) {
                    hash ^= u64::from(byte);
                    hash = hash.wrapping_mul(0x100000001b3);
                }
            }
            hash
        }
        let proxy_key = proxy.map(|p| {
            fnv(&[
                p.url.as_str(),
                p.username.as_deref().unwrap_or(""),
                p.password.as_deref().unwrap_or(""),
            ])
        });
        let key = (steam_id, fnv(&[token.as_str()]), proxy_key);
        type Pool =
            std::collections::HashMap<(u64, u64, Option<u64>), std::sync::Weak<WebSessionInner>>;
        static POOL: std::sync::OnceLock<Mutex<Pool>> = std::sync::OnceLock::new();
        let pool = POOL.get_or_init(|| Mutex::new(Pool::new()));
        {
            let mut pool = pool.lock_recover();
            pool.retain(|_, weak| weak.strong_count() > 0);
            if let Some(inner) = pool.get(&key).and_then(|weak| weak.upgrade()) {
                // Verify against hash collisions before reusing.
                if inner.access_token == token && inner.proxy.as_ref() == proxy {
                    return Ok(Self { inner });
                }
            }
            if pool.len() >= 64 {
                pool.clear();
            }
        }
        let agent_proxy = match proxy {
            Some(cfg) => Some(build_proxy(cfg)?),
            None => None,
        };
        let session = Self::from_inner(WebSessionInner {
            steam_id,
            access_token: token,
            session_id: new_session_id(),
            cookies: Mutex::new(BTreeMap::new()),
            agent: build_agent(agent_proxy),
            proxy: proxy.cloned(),
            parental_unlocked: std::sync::atomic::AtomicBool::new(false),
        });
        pool.lock_recover()
            .insert(key, std::sync::Arc::downgrade(&session.inner));
        Ok(session)
    }

    pub fn steam_id(&self) -> u64 {
        self.inner.steam_id
    }

    pub fn session_id(&self) -> &str {
        &self.inner.session_id
    }

    /// The access token backing this session (web API calls such as
    /// mobileconf key generation need it as a parameter). Never log it.
    pub fn access_token(&self) -> &str {
        &self.inner.access_token
    }

    fn cookie_header(&self) -> String {
        let mut parts = vec![
            format!(
                "steamLoginSecure={}%7C%7C{}",
                self.inner.steam_id, self.inner.access_token
            ),
            format!("sessionid={}", self.inner.session_id),
            "Steam_Language=english".to_owned(),
            format!("timezoneOffset={},0", local_timezone_offset_secs()),
        ];
        {
            let cookies = self.inner.cookies.lock_recover();
            for (name, value) in cookies.iter() {
                if name != "sessionid" && name != "steamLoginSecure" {
                    parts.push(format!("{name}={value}"));
                }
            }
        }
        parts.join("; ")
    }

    fn absorb_cookies(&self, response: &ureq::http::Response<impl Sized>) {
        let mut cookies = self.inner.cookies.lock_recover();
        for value in response.headers().get_all("set-cookie") {
            if let Ok(text) = value.to_str() {
                absorb_cookie(&mut cookies, text);
            }
        }
    }

    /// ASF's `ArchiWebHandler.MarkInventory`: loading the own
    /// inventory page with the session is what clears Steam's "new
    /// items" notification (used for `DismissInventoryNotifications`).
    pub fn mark_inventory(&self) -> bool {
        matches!(
            self.get("https://steamcommunity.com/my/inventory"),
            Ok((200, _))
        )
    }

    /// ASF's `Bot.GetPossiblyCompletedBadgeAppIDs`: app IDs whose
    /// badge can be crafted right now (a craft button on the badges
    /// page) or is already at level 5 — the games that may hold
    /// complete card sets. ASF parses the DOM; this scans the same
    /// markers in the page text. `None` on fetch failure (ASF aborts).
    pub fn badge_craftable_app_ids(&self) -> Option<std::collections::BTreeSet<u32>> {
        self.badge_craftable_app_ids_paced(0)
    }

    /// Completed-sets badge rescrape (#1): 400 ms pacing per page,
    /// one 429 retry honoring Retry-After (cap 120 s), then a
    /// MinFarmingDelayAfterBlock backoff latched on the pooled
    /// session so later rounds do not re-hit a throttling endpoint.
    /// Callers hold [`badge_scrape_turnstile`] around this.
    pub fn badge_craftable_app_ids_paced(
        &self,
        min_delay_after_block_minutes: u8,
    ) -> Option<std::collections::BTreeSet<u32>> {
        if badge_backoff_until(self.inner.steam_id).is_some() {
            return None;
        }
        let mut result = std::collections::BTreeSet::new();
        let mut page = 1u32;
        loop {
            if page > 1 {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let url = format!("https://steamcommunity.com/my/badges/?l=english&p={page}");
            let mut retried = false;
            let (status, body) = loop {
                let (status, body, retry_after) = self.get_with_retry_after(&url).ok()?;
                if status == 429 && !retried {
                    retried = true;
                    let wait = retry_after.unwrap_or(5).min(120);
                    std::thread::sleep(std::time::Duration::from_secs(wait));
                    continue;
                }
                break (status, body);
            };
            if status == 429 {
                note_badge_rate_limited(self.inner.steam_id, min_delay_after_block_minutes);
                return None;
            }
            if status != 200 || !Self::looks_logged_in(&body) {
                // A dead session redirects /my/ to the login page:
                // that is a failure, not an empty craftable set
                // (and must not clear the 429 latch below).
                return None;
            }
            extract_craftable_app_ids(&body, &mut result);
            let max_page = badge_page_count(&body);
            if page >= max_page || page >= 40 {
                break;
            }
            page += 1;
        }
        clear_badge_backoff(self.inner.steam_id);
        Some(result)
    }

    /// ASF's `ArchiWebHandler.GetCardCountForGame`: how many cards
    /// the game's badge set has, from its game cards page (0 on
    /// failure, which makes ASF's caller abort the round).
    pub fn card_count_for_game(&self, app_id: u32) -> u8 {
        let Ok((status, body)) = self.get(&format!(
            "https://steamcommunity.com/my/gamecards/{app_id}/?l=english"
        )) else {
            return 0;
        };
        if status != 200 {
            return 0;
        }
        let mut count = 0u32;
        let mut rest = body.as_str();
        while let Some(pos) = rest.find("badge_card_set_card") {
            let after = &rest[pos + "badge_card_set_card".len()..];
            if !after
                .chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                .unwrap_or(false)
            {
                count += 1; // not the "badge_card_set_cards" container or a longer class name
            }
            rest = after;
        }
        count.min(255) as u8
    }

    /// ASF's `ArchiWebHandler.GetTradeOffers(active, received, !sent,
    /// descriptions)`: the IEconService list of active received offers,
    /// with item descriptions resolved into ASF's asset derivations.
    pub fn get_trade_offers(&self) -> Result<Vec<TradeOfferData>, String> {
        let url = format!(
            "https://api.steampowered.com/IEconService/GetTradeOffers/v1?access_token={}&active_only=true&time_historical_cutoff=4294967295&get_received_offers=true&get_sent_offers=false&get_descriptions=true",
            self.inner.access_token
        );
        let (status, body) = self.get(&url)?;
        if status != 200 {
            return Err(format!("GetTradeOffers failed with HTTP {status}"));
        }
        parse_trade_offers(&body)
    }

    /// ASF's `ArchiWebHandler.GetTradeOffer` (single offer, used for
    /// its escrow/hold data among other things).
    pub fn get_trade_offer(&self, trade_offer_id: u64) -> Result<Option<TradeOfferData>, String> {
        let url = format!(
            "https://api.steampowered.com/IEconService/GetTradeOffer/v1?access_token={}&tradeofferid={trade_offer_id}&get_descriptions=true",
            self.inner.access_token
        );
        let (status, body) = self.get(&url)?;
        if status != 200 {
            return Err(format!("GetTradeOffer failed with HTTP {status}"));
        }
        let value: serde_json::Value =
            serde_json::from_str(&body).map_err(|e| format!("Invalid response: {e}"))?;
        let Some(response) = value.get("response") else {
            return Ok(None);
        };
        let descriptions = collect_descriptions(response);
        Ok(response
            .get("trade_offer")
            .map(|offer| trade_offer_from_json(offer, &descriptions)))
    }

    /// ASF's `ArchiWebHandler.AcceptTradeOffer`: POST to the community
    /// accept endpoint; Ok carries Steam's mobile-confirmation flag.
    pub fn accept_trade_offer(&self, trade_offer_id: u64) -> Result<bool, String> {
        let params = vec![
            ("serverid".to_owned(), "1".to_owned()),
            ("tradeofferid".to_owned(), trade_offer_id.to_string()),
            ("sessionid".to_owned(), self.inner.session_id.clone()),
        ];
        let (status, body) = self.post_form_with_referer(
            &format!("https://steamcommunity.com/tradeoffer/{trade_offer_id}/accept"),
            &params,
            &format!("https://steamcommunity.com/tradeoffer/{trade_offer_id}"),
        )?;
        if status != 200 {
            return Err(format!("AcceptTradeOffer failed with HTTP {status}"));
        }
        let value: serde_json::Value =
            serde_json::from_str(&body).map_err(|e| format!("Invalid response: {e}"))?;
        if let Some(error) = value.get("strError").and_then(|v| v.as_str()) {
            return Err(format!("Steam refused the trade accept: {error}"));
        }
        Ok(value
            .get("needs_mobile_confirmation")
            .and_then(|v| v.as_bool())
            .unwrap_or(false))
    }

    /// The app's currently-free purchase package, if any. The
    /// store's public appdetails data lists purchase options
    /// ("subs"); a promotional free-to-keep offer appears as its own
    /// package with a zero price (e.g. "Limited Free Promotional
    /// Package"), next to the regular paid package.
    pub fn free_package_for_app(&self, app_id: u32) -> Option<u32> {
        let url =
            format!("https://store.steampowered.com/api/appdetails?appids={app_id}&cc=us&l=en");
        let (status, body) = self.get_capped(&url, MAX_APPDETAILS_BODY_BYTES).ok()?;
        if status != 200 {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(&body).ok()?;
        pick_free_package(&value, app_id)
    }

    /// ASF's `ArchiWebHandler.AddFreeLicense`: claim a free package
    /// (sub) through the store endpoint, POST
    /// `/freelicense/addfreelicense/{subID}` with `ajax=true`. The CM
    /// RequestFreeLicense only grants apps whose own package is free;
    /// discounted-to-free offers (100%-off games, promo DLC packs)
    /// exist only as store packages and must go through this route.
    /// The endpoint's replies vary wildly (in ASF's words, it returns
    /// sometimes `[ ]`, sometimes a purchaseresultdetail object,
    /// sometimes an error object): success here means HTTP 200 with
    /// no `error` member and, when a purchaseresultdetail is
    /// present, Steam's Success value (1).
    pub fn add_free_license_package(&self, package_id: u32) -> bool {
        let params = vec![
            ("ajax".to_owned(), "true".to_owned()),
            ("sessionid".to_owned(), self.inner.session_id.clone()),
        ];
        let Ok((status, body)) = self.post_form(
            &format!("https://store.steampowered.com/freelicense/addfreelicense/{package_id}"),
            &params,
        ) else {
            return false;
        };
        if status != 200 {
            return false;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
            return false;
        };
        if value.get("error").is_some() {
            return false;
        }
        match value.get("purchaseresultdetail").and_then(|d| d.as_u64()) {
            Some(detail) => detail == 1,
            None => true,
        }
    }

    /// ASF's `ArchiWebHandler.DeclineTradeOffer` (received offers).
    pub fn decline_trade_offer(&self, trade_offer_id: u64) -> bool {
        self.post_session_only(&format!(
            "https://steamcommunity.com/tradeoffer/{trade_offer_id}/decline"
        ))
    }

    /// ASF's `ArchiWebHandler.CancelTradeOffer` (sent offers).
    pub fn cancel_trade_offer(&self, trade_offer_id: u64) -> bool {
        self.post_session_only(&format!(
            "https://steamcommunity.com/tradeoffer/{trade_offer_id}/cancel"
        ))
    }

    fn post_session_only(&self, url: &str) -> bool {
        let params = vec![("sessionid".to_owned(), self.inner.session_id.clone())];
        matches!(self.post_form(url, &params), Ok((200, _)))
    }

    /// Every page of the account's Steam Community inventory
    /// (app 753, context 6), following Steam's start_assetid
    /// cursor. The old panel path fetched a single count=5000 page
    /// and silently truncated larger inventories. Truncation is
    /// still possible at the page cap (or a non-advancing cursor),
    /// but it is now announced instead of silent.
    /// Page-wise inventory walk (#4): each page is processed and
    /// dropped before the next fetch; no Vec of every page and no
    /// envelope deep-clone. Cursor/cap semantics unchanged.
    fn for_each_inventory_page(
        &self,
        mut process: impl FnMut(serde_json::Value),
    ) -> Result<(), String> {
        let mut start: Option<String> = None;
        for page in 0..40 {
            // Audit-5 inventory pacing: pages were fetched
            // back-to-back (40 pages x 5000 items unspaced),
            // tripping the same limiter the badge scrape paces
            // against, and a 429 simply failed the whole walk.
            // Pace like the badge scrape and retry one 429 per
            // page honoring Retry-After (cap 120 s).
            if page > 0 {
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
            let mut url = format!(
                "https://steamcommunity.com/inventory/{}/753/6?l=english&count=5000",
                self.inner.steam_id
            );
            if let Some(asset_id) = &start {
                url.push_str(&format!("&start_assetid={asset_id}"));
            }
            let mut retried = false;
            let (status, body) = loop {
                let (status, body, retry_after) =
                    self.get_with_retry_after_capped(&url, MAX_INVENTORY_BODY_BYTES)?;
                if status == 429 && !retried {
                    retried = true;
                    let wait = retry_after.unwrap_or(5).min(120);
                    std::thread::sleep(std::time::Duration::from_secs(wait));
                    continue;
                }
                break (status, body);
            };
            if status != 200 {
                return Err(format!("Inventory fetch failed with HTTP {status}"));
            }
            let value: serde_json::Value =
                serde_json::from_str(&body).map_err(|e| format!("Invalid response: {e}"))?;
            let more = value.get("more_items").and_then(|v| v.as_i64()) == Some(1);
            let next = value
                .get("last_assetid")
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            process(value);
            if !more {
                return Ok(());
            }
            match next {
                Some(next) if start.as_deref() != Some(next.as_str()) => {
                    start = Some(next);
                }
                _ => {
                    eprintln!(
                        "inventory for {} truncated: Steam reported more items but no advancing cursor",
                        self.inner.steam_id
                    );
                    return Ok(());
                }
            }
        }
        eprintln!(
            "inventory for {} truncated at the 40-page cap (200000 items)",
            self.inner.steam_id
        );
        Ok(())
    }

    pub fn inventory_trade_items(&self) -> Result<Vec<TradeItem>, String> {
        let mut items = Vec::new();
        self.for_each_inventory_page(|mut page| {
            let descriptions = collect_descriptions_owned(&mut page);
            if let Some(assets) = take_array(&mut page, "assets") {
                for asset in &assets {
                    let key = (
                        json_u64(asset.get("classid")),
                        json_u64(asset.get("instanceid")),
                    );
                    items.push(trade_item_from_json(asset, descriptions.get(&key)));
                }
            }
        })?;
        Ok(items)
    }

    pub fn inventory_detailed_items(&self) -> Result<Vec<DetailedItem>, String> {
        let mut items = Vec::new();
        self.for_each_inventory_page(|mut page| {
            let descriptions = collect_descriptions_owned(&mut page);
            if let Some(assets) = take_array(&mut page, "assets") {
                for asset in &assets {
                    let class_id = json_u64(asset.get("classid"));
                    let instance_id = json_u64(asset.get("instanceid"));
                    let description = descriptions.get(&(class_id, instance_id));
                    items.push(DetailedItem {
                        asset_id: json_u64(asset.get("assetid")).to_string(),
                        amount: u32::try_from(json_u64(asset.get("amount"))).unwrap_or(u32::MAX),
                        market_fee_app: description.and_then(|d| {
                            let raw = json_u64(d.get("market_fee_app"));
                            u32::try_from(raw).ok().filter(|v| *v != 0)
                        }),
                        tradable: description
                            .map(|d| json_u64(d.get("tradable")) == 1)
                            .unwrap_or(false),
                        marketable: description
                            .map(|d| json_u64(d.get("marketable")) == 1)
                            .unwrap_or(false),
                        type_name: description
                            .and_then(|d| d.get("type"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_owned(),
                    });
                }
            }
        })?;
        Ok(items)
    }

    /// ASF's `ArchiWebHandler.UnlockParentalAccount`: POST the PIN to
    /// `/parental/ajaxunlock` on both the community and the store; the
    /// `steamparental` cookie Steam sets in reply is absorbed into this
    /// session's jar. ASF counts a received, non-expired response as
    /// success (it never inspects a success field), so HTTP 200 on both
    /// services is our success bar too.
    /// Unlock once per pooled session; later calls are free.
    pub fn unlock_parental_once(&self, code: &str) -> bool {
        use std::sync::atomic::Ordering;
        if self.inner.parental_unlocked.load(Ordering::SeqCst) {
            return true;
        }
        let ok = self.unlock_parental(code);
        if ok {
            self.inner.parental_unlocked.store(true, Ordering::SeqCst);
        }
        ok
    }

    pub fn unlock_parental(&self, code: &str) -> bool {
        let mut ok = true;
        for base in [
            "https://steamcommunity.com",
            "https://store.steampowered.com",
        ] {
            let params = vec![
                ("pin".to_owned(), code.to_owned()),
                ("sessionid".to_owned(), self.inner.session_id.clone()),
            ];
            match self.post_form(&format!("{base}/parental/ajaxunlock"), &params) {
                Ok((200, _)) => {}
                _ => ok = false,
            }
        }
        ok
    }

    /// GET `url` with the session cookies; returns (status, body).
    pub fn get(&self, url: &str) -> Result<(u16, String), String> {
        self.get_capped(url, MAX_WEB_BODY_BYTES)
    }

    pub fn get_capped(&self, url: &str, cap: u64) -> Result<(u16, String), String> {
        let (status, body, _) = self.get_with_retry_after_capped(url, cap)?;
        Ok((status, body))
    }

    /// GET like `get`, additionally returning the Retry-After delay
    /// (whole seconds, integer form) when the server sent one — the
    /// badge scrape uses it to back off politely on HTTP 429. The
    /// HTTP-date form is not parsed and yields None.
    pub fn get_with_retry_after(&self, url: &str) -> Result<(u16, String, Option<u64>), String> {
        self.get_with_retry_after_capped(url, MAX_WEB_BODY_BYTES)
    }

    fn get_with_retry_after_capped(
        &self,
        url: &str,
        cap: u64,
    ) -> Result<(u16, String, Option<u64>), String> {
        let mut response = self
            .inner
            .agent
            .get(url)
            .header("Cookie", self.cookie_header())
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm",
            )
            .call()
            .map_err(|e| format!("web GET failed: {e}"))?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<u64>().ok());
        self.absorb_cookies(&response);
        let body = response
            .body_mut()
            .with_config()
            .limit(cap + 1)
            .read_to_string()
            .map_err(|e| format!("web GET body failed: {e}"))?;
        if body.len() as u64 > cap {
            return Err(format!("web GET body exceeds {cap} byte cap"));
        }
        Ok((status, body, retry_after))
    }

    /// POST a form (application/x-www-form-urlencoded) with the session
    /// cookies; returns (status, body).
    pub fn post_form(
        &self,
        url: &str,
        params: &[(String, String)],
    ) -> Result<(u16, String), String> {
        self.post_form_impl(url, params, None)
    }

    /// `post_form` with a `Referer` header. Steam Community's trade
    /// accept endpoint rejects POSTs without one (HTTP 403); ASF's
    /// `AcceptTradeOffer` passes the trade offer page as the referer.
    pub fn post_form_with_referer(
        &self,
        url: &str,
        params: &[(String, String)],
        referer: &str,
    ) -> Result<(u16, String), String> {
        self.post_form_impl(url, params, Some(referer))
    }

    fn post_form_impl(
        &self,
        url: &str,
        params: &[(String, String)],
        referer: Option<&str>,
    ) -> Result<(u16, String), String> {
        let encode = |s: &str| -> String {
            let mut out = String::new();
            for b in s.bytes() {
                match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        out.push(b as char)
                    }
                    b' ' => out.push('+'),
                    _ => out.push_str(&format!("%{b:02X}")),
                }
            }
            out
        };
        let body: Vec<String> = params
            .iter()
            .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
            .collect();
        let body = body.join("&");
        let request = self
            .inner
            .agent
            .post(url)
            .header("Cookie", self.cookie_header())
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm",
            );
        let request = match referer {
            Some(referer) => request.header("Referer", referer),
            None => request,
        };
        let mut response = request
            .send(body.as_bytes())
            .map_err(|e| format!("web POST failed: {e}"))?;
        let status = response.status().as_u16();
        self.absorb_cookies(&response);
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_WEB_BODY_BYTES + 1)
            .read_to_string()
            .map_err(|e| format!("web POST body failed: {e}"))?;
        if text.len() as u64 > MAX_WEB_BODY_BYTES {
            return Err("web POST body exceeds cap".to_owned());
        }
        Ok((status, text))
    }

    /// True when `body` looks like a page served to a logged-in user
    /// rather than the sign-in page. Callers fetch `/my/badges/`
    /// only: that URL is account-private, so a dead session is
    /// redirected to the sign-in page (login button, no badge
    /// rows), while a live session gets the account's own badge
    /// list. Badge rows / persona therefore DO prove the session
    /// here — the Banishers bug was fetching the PUBLIC
    /// `/profiles/{id}/badges/` URL, where rows prove nothing;
    /// the fix is the `/my/` URL, not rejecting rows. (Live
    /// 2026-12-20: every bot's `/my/badges/` answered without
    /// `account_pulldown`/`header_notification`, so a header-only
    /// check failed every discovery as "logged-out".)
    pub fn looks_logged_in(body: &str) -> bool {
        !body.contains("login_btn_signin")
            && (body.contains("account_pulldown")
                || body.contains("header_notification")
                || body.contains("badge_row_inner")
                || body.contains("persona_name"))
    }
}

fn app_id_from_href(href: &str) -> Option<u32> {
    let path = href.split('?').next()?;
    path.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

fn href_after(body: &str, from: usize, needle: &str) -> Option<u32> {
    let window = body.get(from..(from + 400).min(body.len()))?;
    let start = window.find(needle)? + needle.len();
    let rest = &window[start..];
    let end = rest.find('"')?;
    app_id_from_href(&rest[..end])
}

/// The badges-page markers ASF's DOM queries select: craft buttons,
/// and the row-overlay links of badges already at level 5.
fn extract_craftable_app_ids(body: &str, out: &mut std::collections::BTreeSet<u32>) {
    let mut rest = body;
    let mut offset = 0usize;
    while let Some(pos) = rest.find("badge_craft_button") {
        let absolute = offset + pos;
        if let Some(app_id) = href_after(body, absolute, "href=\"") {
            out.insert(app_id);
        }
        offset = absolute + "badge_craft_button".len();
        rest = &body[offset..];
    }
    // Level 5 rows: take the nearest preceding badge_row_overlay href.
    let mut overlays: Vec<(usize, u32)> = Vec::new();
    let mut rest = body;
    let mut offset = 0usize;
    while let Some(pos) = rest.find("badge_row_overlay") {
        let absolute = offset + pos;
        if let Some(app_id) = href_after(body, absolute, "href=\"") {
            overlays.push((absolute, app_id));
        }
        offset = absolute + "badge_row_overlay".len();
        rest = &body[offset..];
    }
    let mut rest = body;
    let mut offset = 0usize;
    while let Some(pos) = rest.find("Level 5") {
        let absolute = offset + pos;
        if let Some((_, app_id)) = overlays.iter().rev().find(|(at, _)| *at < absolute) {
            out.insert(*app_id);
        }
        offset = absolute + "Level 5".len();
        rest = &body[offset..];
    }
}

/// Total badge pages per Steam's pagination links (1 when the
/// page carries none — callers must not treat that as proof the
/// list ends there; see the discovery walk).
pub fn badge_page_count(body: &str) -> u32 {
    let mut max_page = 1u32;
    let mut rest = body;
    while let Some(pos) = rest.find("pagelink") {
        // Boundary-safe window: a multi-byte character straddling
        // the fixed 200-byte cut used to panic the slice, and the
        // panic killed the farming loop thread for good.
        let mut end = (pos + 200).min(rest.len());
        while end > pos && !rest.is_char_boundary(end) {
            end -= 1;
        }
        let window = &rest[pos..end];
        if let Some(p) = window.find("p=") {
            let digits: String = window[p + 2..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<u32>() {
                max_page = max_page.max(n);
            }
        }
        rest = &rest[pos + "pagelink".len()..];
    }
    max_page
}

/// One item of a trade offer or the community inventory, with ASF's
/// `InventoryDescription` derivations applied (type/rarity/real app
/// from the description tags). `asset_type`/`rarity` carry ASF's
/// EAssetType/EAssetRarity discriminants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeItem {
    pub app_id: u32,
    pub context_id: u64,
    pub asset_id: u64,
    pub class_id: u64,
    pub instance_id: u64,
    pub amount: u32,
    pub real_app_id: u32,
    pub asset_type: u8,
    pub rarity: u8,
    pub marketable: bool,
    pub tradable: bool,
}

/// One inventory item with its description fields, for the panel
/// inventory and the loot type filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailedItem {
    pub asset_id: String,
    pub amount: u32,
    pub market_fee_app: Option<u32>,
    pub tradable: bool,
    pub marketable: bool,
    pub type_name: String,
}

/// A trade offer as reported by IEconService (ASF's `TradeOffer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOfferData {
    pub id: u64,
    pub other_id: u64,
    pub state: u32,
    pub is_our_offer: bool,
    pub escrow_end_date: u64,
    pub items_to_give: Vec<TradeItem>,
    pub items_to_receive: Vec<TradeItem>,
}

fn json_u64(value: Option<&serde_json::Value>) -> u64 {
    match value {
        Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(serde_json::Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

type DescriptionMap<'a> = std::collections::HashMap<(u64, u64), &'a serde_json::Value>;
type OwnedDescriptionMap = std::collections::HashMap<(u64, u64), serde_json::Value>;

fn collect_descriptions(root: &serde_json::Value) -> DescriptionMap<'_> {
    let mut map = DescriptionMap::new();
    if let Some(list) = root.get("descriptions").and_then(|v| v.as_array()) {
        for description in list {
            let key = (
                json_u64(description.get("classid")),
                json_u64(description.get("instanceid")),
            );
            map.insert(key, description);
        }
    }
    map
}

/// Move descriptions out of a page envelope (no deep clone, #4).
fn collect_descriptions_owned(root: &mut serde_json::Value) -> OwnedDescriptionMap {
    let mut map = OwnedDescriptionMap::new();
    if let Some(list) = take_array(root, "descriptions") {
        for description in list {
            let key = (
                json_u64(description.get("classid")),
                json_u64(description.get("instanceid")),
            );
            map.insert(key, description);
        }
    }
    map
}

fn take_array(root: &mut serde_json::Value, key: &str) -> Option<Vec<serde_json::Value>> {
    match root.as_object_mut()?.remove(key)? {
        serde_json::Value::Array(items) => Some(items),
        _ => None,
    }
}

/// ASF's `InventoryDescription.RealAppID`: the `app_<id>` tag of the
/// `Game` category, 0 when absent.
fn derive_real_app_id(description: &serde_json::Value) -> u32 {
    if let Some(tags) = description.get("tags").and_then(|v| v.as_array()) {
        for tag in tags {
            if tag.get("category").and_then(|v| v.as_str()) == Some("Game") {
                if let Some(name) = tag.get("internal_name").and_then(|v| v.as_str()) {
                    if let Some(id) = name.strip_prefix("app_") {
                        return id.parse().unwrap_or(0);
                    }
                }
            }
        }
    }
    0
}

/// ASF's `InventoryDescription.Type`: `cardborder` decides cards and
/// foils first; `item_class` covers the rest (with item_class_2 as the
/// trading-card fallback). Returns ASF's EAssetType discriminant.
fn derive_asset_type(description: &serde_json::Value) -> u8 {
    const UNKNOWN: u8 = 0;
    const BOOSTER_PACK: u8 = 1;
    const EMOTICON: u8 = 2;
    const FOIL_TRADING_CARD: u8 = 3;
    const PROFILE_BACKGROUND: u8 = 4;
    const TRADING_CARD: u8 = 5;
    const STEAM_GEMS: u8 = 6;
    const SALE_ITEM: u8 = 7;
    const CONSUMABLE: u8 = 8;
    const PROFILE_MODIFIER: u8 = 9;
    const STICKER: u8 = 10;
    const CHAT_EFFECT: u8 = 11;
    const MINI_PROFILE_BACKGROUND: u8 = 12;
    const AVATAR_PROFILE_FRAME: u8 = 13;
    const ANIMATED_AVATAR: u8 = 14;
    const KEYBOARD_SKIN: u8 = 15;
    const STARTUP_VIDEO: u8 = 16;
    let mut fallback = UNKNOWN;
    if let Some(tags) = description.get("tags").and_then(|v| v.as_array()) {
        for tag in tags {
            let category = tag.get("category").and_then(|v| v.as_str()).unwrap_or("");
            let name = tag
                .get("internal_name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            match category {
                "cardborder" => {
                    return match name {
                        "cardborder_0" => TRADING_CARD,
                        "cardborder_1" => FOIL_TRADING_CARD,
                        _ => UNKNOWN,
                    };
                }
                "item_class" => match name {
                    "item_class_2" => {
                        if fallback == UNKNOWN {
                            fallback = TRADING_CARD;
                        }
                    }
                    "item_class_3" => return PROFILE_BACKGROUND,
                    "item_class_4" => return EMOTICON,
                    "item_class_5" => return BOOSTER_PACK,
                    "item_class_6" => return CONSUMABLE,
                    "item_class_7" => return STEAM_GEMS,
                    "item_class_8" => return PROFILE_MODIFIER,
                    "item_class_10" => return SALE_ITEM,
                    "item_class_11" => return STICKER,
                    "item_class_12" => return CHAT_EFFECT,
                    "item_class_13" => return MINI_PROFILE_BACKGROUND,
                    "item_class_14" => return AVATAR_PROFILE_FRAME,
                    "item_class_15" => return ANIMATED_AVATAR,
                    "item_class_16" => return KEYBOARD_SKIN,
                    "item_class_17" => return STARTUP_VIDEO,
                    _ => {}
                },
                _ => {}
            }
        }
    }
    fallback
}

/// ASF's `InventoryDescription.Rarity` for the `droprate` category
/// (0/1/2 -> Common/Uncommon/Rare; anything else stays Unknown).
fn derive_rarity(description: &serde_json::Value) -> u8 {
    if let Some(tags) = description.get("tags").and_then(|v| v.as_array()) {
        for tag in tags {
            let category = tag.get("category").and_then(|v| v.as_str()).unwrap_or("");
            if category.eq_ignore_ascii_case("droprate") {
                return match tag.get("internal_name").and_then(|v| v.as_str()) {
                    Some("droprate_0") => 1,
                    Some("droprate_1") => 2,
                    Some("droprate_2") => 3,
                    _ => 0,
                };
            }
        }
    }
    0
}

fn trade_item_from_json(
    asset: &serde_json::Value,
    description: Option<&serde_json::Value>,
) -> TradeItem {
    let class_id = json_u64(asset.get("classid"));
    let instance_id = json_u64(asset.get("instanceid"));
    TradeItem {
        app_id: u32::try_from(json_u64(asset.get("appid"))).unwrap_or(0),
        context_id: json_u64(asset.get("contextid")),
        asset_id: json_u64(asset.get("assetid")),
        class_id,
        instance_id,
        amount: u32::try_from(json_u64(asset.get("amount"))).unwrap_or(u32::MAX),
        real_app_id: description.map(|d| derive_real_app_id(d)).unwrap_or(0),
        asset_type: description.map(|d| derive_asset_type(d)).unwrap_or(0),
        rarity: description.map(|d| derive_rarity(d)).unwrap_or(0),
        marketable: description
            .map(|d| json_u64(d.get("marketable")) == 1)
            .unwrap_or(false),
        tradable: description
            .map(|d| json_u64(d.get("tradable")) == 1)
            .unwrap_or(false),
    }
}

fn trade_offer_from_json(
    offer: &serde_json::Value,
    descriptions: &DescriptionMap<'_>,
) -> TradeOfferData {
    let items = |key: &str| -> Vec<TradeItem> {
        offer
            .get(key)
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .map(|a| {
                        trade_item_from_json(
                            a,
                            descriptions
                                .get(&(json_u64(a.get("classid")), json_u64(a.get("instanceid"))))
                                .copied(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    TradeOfferData {
        id: json_u64(offer.get("tradeofferid")),
        other_id: json_u64(offer.get("accountid_other")) + 76_561_197_960_265_728,
        state: u32::try_from(json_u64(offer.get("trade_offer_state"))).unwrap_or(0),
        is_our_offer: offer
            .get("is_our_offer")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        escrow_end_date: json_u64(offer.get("escrow_end_date")),
        items_to_give: items("items_to_give"),
        items_to_receive: items("items_to_receive"),
    }
}

/// Parse an IEconService `GetTradeOffers` response body (ASF's
/// `TradeOffersResponse` handling).
pub fn parse_trade_offers(body: &str) -> Result<Vec<TradeOfferData>, String> {
    let mut value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid response: {e}"))?;
    let response = value
        .as_object_mut()
        .and_then(|obj| obj.remove("response"))
        .unwrap_or(serde_json::Value::Null);
    let descriptions = collect_descriptions(&response);
    let offers = response
        .get("trade_offers_received")
        .and_then(|v| v.as_array())
        .map(|list| {
            list.iter()
                .map(|o| trade_offer_from_json(o, &descriptions))
                .collect()
        })
        .unwrap_or_default();
    Ok(offers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_header_carries_login_secure() {
        let session = WebSession::new(76561198000000000, "token-value");
        let header = session.cookie_header();
        assert!(header.contains("steamLoginSecure=76561198000000000%7C%7Ctoken-value"));
        assert!(header.contains("sessionid="));
        assert_eq!(session.session_id().len(), 24);
    }

    #[test]
    fn tzif_offset_reads_transitions() {
        // Synthetic TZif v1: type 0 = UTC+7 standard, type 1 =
        // UTC+8 DST; one transition to type 1 at epoch 1_000_000.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"TZif");
        bytes.push(0); // version 1
        bytes.extend_from_slice(&[0u8; 15]);
        for count in [0u32, 0, 0, 1, 2, 4] {
            bytes.extend_from_slice(&count.to_be_bytes());
        }
        bytes.extend_from_slice(&1_000_000i32.to_be_bytes()); // transition
        bytes.push(1); // -> type 1
        bytes.extend_from_slice(&25200i32.to_be_bytes());
        bytes.extend_from_slice(&[0, 0]); // std, abbr index
        bytes.extend_from_slice(&28800i32.to_be_bytes());
        bytes.extend_from_slice(&[1, 0]); // dst, abbr index
        bytes.extend_from_slice(b"WIB\0");
        assert_eq!(tzif_offset_at(&bytes, 0), Some(25200));
        assert_eq!(tzif_offset_at(&bytes, 999_999), Some(25200));
        assert_eq!(tzif_offset_at(&bytes, 1_000_000), Some(28800));
        assert_eq!(tzif_offset_at(b"not a tzif", 0), None);
        assert_eq!(tzif_offset_at(&bytes[..20], 0), None);
    }

    #[test]
    fn logged_in_detection() {
        assert!(WebSession::looks_logged_in(
            "<a id='account_pulldown'>user</a><div class='badge_row_inner'></div>"
        ));
        // /my/badges/ with rows + persona but no account header
        // markers is a live session (Steam's current header does
        // not render account_pulldown on this page).
        assert!(WebSession::looks_logged_in(
            "<div class='persona_name'>user</div><div class='badge_row_inner'></div>"
        ));
        // Dead session: /my/ redirects to sign-in, even if the
        // login page somehow carried badge markup.
        assert!(!WebSession::looks_logged_in(
            "<a class='login_btn_signin'>Sign in</a><div class='badge_row_inner'></div>"
        ));
        assert!(!WebSession::looks_logged_in(
            "<a class='login_btn_signin'>Sign in</a>"
        ));
    }

    #[test]
    fn parses_trade_offers_with_descriptions() {
        let body = r#"{"response":{"trade_offers_received":[{
            "tradeofferid":"123456789","accountid_other":22202,"trade_offer_state":2,
            "is_our_offer":false,"escrow_end_date":0,
            "items_to_give":[{"appid":753,"contextid":"6","assetid":"111","classid":"100","instanceid":"0","amount":1}],
            "items_to_receive":[{"appid":753,"contextid":"6","assetid":"222","classid":"200","instanceid":"0","amount":1}]
        }],"descriptions":[
            {"appid":753,"classid":"100","instanceid":"0","marketable":1,"tradable":1,
             "tags":[{"category":"Game","internal_name":"app_730"},{"category":"cardborder","internal_name":"cardborder_0"},{"category":"droprate","internal_name":"droprate_2"}]},
            {"appid":753,"classid":"200","instanceid":"0","marketable":1,"tradable":1,
             "tags":[{"category":"Game","internal_name":"app_730"},{"category":"item_class","internal_name":"item_class_5"}]}
        ]}}"#;
        let offers = parse_trade_offers(body).unwrap();
        assert_eq!(offers.len(), 1);
        let offer = &offers[0];
        assert_eq!(offer.id, 123_456_789);
        assert_eq!(offer.other_id, 76_561_197_960_265_728 + 22_202);
        assert_eq!(offer.state, 2);
        let give = &offer.items_to_give[0];
        assert_eq!(give.real_app_id, 730);
        assert_eq!(give.asset_type, 5, "cardborder_0 = TradingCard");
        assert_eq!(give.rarity, 3, "droprate_2 = Rare");
        assert!(give.tradable);
        let receive = &offer.items_to_receive[0];
        assert_eq!(receive.asset_type, 1, "item_class_5 = BoosterPack");
        assert_eq!(receive.rarity, 0);
        // Empty/absent lists parse to no offers, not an error.
        assert!(parse_trade_offers(r#"{"response":{}}"#).unwrap().is_empty());
    }

    #[test]
    fn access_token_expiry_reads_jwt_exp() {
        // Payload {"exp":2000000000,"sub":"1"} base64url, no padding.
        let token = "header.eyJleHAiOjIwMDAwMDAwMDAsInN1YiI6IjEifQ.signature";
        assert_eq!(access_token_expiry(token), Some(2_000_000_000));
        assert!(!access_token_expired(token, 1_900_000_000));
        // Within the 60 s safety margin counts as expired.
        assert!(access_token_expired(token, 2_000_000_000 - 30));
        assert!(access_token_expired(token, 2_000_000_001));
        let old = "header.eyJleHAiOjEwMDAwMDAwMDAsInN1YiI6IjEifQ.signature";
        assert!(access_token_expired(old, 1_900_000_000));
        // Opaque/malformed tokens never read as expired (no remint loop).
        for opaque in ["", "not-a-jwt", "a.!!!.c", "a.e30.c"] {
            assert_eq!(access_token_expiry(opaque), None, "{opaque}");
            assert!(!access_token_expired(opaque, u64::MAX - 120), "{opaque}");
        }
    }

    #[test]
    fn proxy_config_credentials_override() {
        let cfg = ProxyConfig {
            url: "http://proxy.example:8080".to_owned(),
            username: Some("alice".to_owned()),
            password: Some("s3cret".to_owned()),
        };
        let proxy = build_proxy(&cfg).expect("proxy parses");
        assert_eq!(proxy.host(), "proxy.example");
        assert_eq!(proxy.port(), 8080);
        assert_eq!(proxy.username(), Some("alice"));
        assert_eq!(proxy.password(), Some("s3cret"));
        // An unparseable proxy is a visible error, never a silent
        // direct connection (ASF's behaviour, deliberately not kept).
        for url in [
            "not a uri",
            "ftp://proxy.example:21",
            "http://",
            "http://:8080",
        ] {
            let bad = ProxyConfig {
                url: url.to_owned(),
                username: None,
                password: None,
            };
            let err = build_proxy(&bad).unwrap_err();
            assert!(err.contains("Invalid WebProxy"), "{url}: {err}");
            assert!(validate_proxy(&bad).is_err(), "{url}");
            assert!(
                WebSession::try_new_proxied(1, "token", &bad).is_err(),
                "{url}: session must not be built direct"
            );
        }
        assert!(validate_proxy(&cfg).is_ok());
        // A schemeless host:port is a usable HTTP proxy for ureq,
        // not an invalid one: it routes through the proxy.
        let schemeless = ProxyConfig {
            url: "proxy.example:8080".to_owned(),
            username: None,
            password: None,
        };
        assert_eq!(build_proxy(&schemeless).unwrap().host(), "proxy.example");
    }

    #[test]
    fn proxied_session_routes_through_proxy() {
        use std::io::{BufRead, BufReader, Read, Write};
        // A one-shot local HTTP proxy: the session's request must reach
        // the proxy (absolute-URI form, or CONNECT for a tunnel), never
        // the (unresolvable) target directly.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut first_line = String::new();
            reader.read_line(&mut first_line).unwrap();
            // Drain headers.
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            if first_line.starts_with("CONNECT") {
                reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
                    .unwrap();
                let mut tunneled = String::new();
                reader.read_line(&mut tunneled).unwrap();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
            }
            reader
                .get_mut()
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                )
                .unwrap();
            first_line
        });
        let session = WebSession::try_new_proxied(
            123,
            "token",
            &ProxyConfig {
                url: format!("http://127.0.0.1:{port}"),
                username: None,
                password: None,
            },
        )
        .expect("valid proxy");
        let (status, body) = session
            .get("http://example.invalid/thing")
            .expect("proxied GET");
        assert_eq!(status, 200);
        assert_eq!(body, "hello");
        let first_line = server.join().unwrap();
        assert!(
            first_line.contains("example.invalid"),
            "proxy saw unexpected request: {first_line}"
        );
        // Silence the unused-import warning path for Read in some cfgs.
        let _ = std::io::empty().read(&mut [0u8; 1]);
    }
}

/// Pick the free package for an app out of its store appdetails
/// document: among the zero-price purchase options, prefer the one
/// whose text says "Promotional" (a limited free offer next to a
/// permanently-free option would otherwise be ambiguous); fall back
/// to any zero-price option. `None` when nothing is free.
fn pick_free_package(appdetails: &serde_json::Value, app_id: u32) -> Option<u32> {
    let groups = appdetails
        .get(app_id.to_string())?
        .get("data")?
        .get("package_groups")?
        .as_array()?;
    let mut free: Vec<&serde_json::Value> = Vec::new();
    for group in groups {
        if let Some(subs) = group.get("subs").and_then(|s| s.as_array()) {
            for sub in subs {
                if sub
                    .get("price_in_cents_with_discount")
                    .and_then(|p| p.as_u64())
                    == Some(0)
                {
                    free.push(sub);
                }
            }
        }
    }
    let chosen = free
        .iter()
        .find(|sub| {
            sub.get("option_text")
                .and_then(|t| t.as_str())
                .is_some_and(|t| t.contains("Promotional"))
        })
        .or_else(|| free.first())?;
    chosen
        .get("packageid")?
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
}

#[cfg(test)]
mod free_package_tests {
    use super::pick_free_package;

    fn doc(subs: &str) -> serde_json::Value {
        serde_json::from_str(&format!(
            r#"{{"844890": {{"data": {{"package_groups": [{{"subs": [{subs}]}}]}}}}}}"#
        ))
        .unwrap()
    }

    #[test]
    fn prefers_the_promotional_free_package() {
        let value = doc(
            r#"{"packageid": 1919031, "price_in_cents_with_discount": 0, "option_text": "Pack Limited Free Promotional Package - Dec 2026"},
               {"packageid": 264135, "price_in_cents_with_discount": 2420, "option_text": "Pack - $24.20"}"#,
        );
        assert_eq!(pick_free_package(&value, 844890), Some(1919031));
    }

    #[test]
    fn plain_free_package_and_paid_only() {
        let value =
            doc(r#"{"packageid": 123, "price_in_cents_with_discount": 0, "option_text": "Free"}"#);
        assert_eq!(pick_free_package(&value, 844890), Some(123));
        let value = doc(
            r#"{"packageid": 123, "price_in_cents_with_discount": 500, "option_text": "Paid"}"#,
        );
        assert_eq!(pick_free_package(&value, 844890), None);
        assert_eq!(pick_free_package(&serde_json::json!({}), 844890), None);
    }
}

#[cfg(test)]
mod badge_page_count_tests {
    use super::badge_page_count;

    #[test]
    fn reads_the_highest_pagelink() {
        let body = r#"<a class="pagelink" href="?p=2">2</a> <a class="pagelink" href="?p=7">7</a>"#;
        assert_eq!(badge_page_count(body), 7);
        assert_eq!(badge_page_count("<html>no links</html>"), 1);
    }

    #[test]
    fn multibyte_char_straddling_the_window_does_not_panic() {
        // Place a 3-byte character so it straddles the fixed
        // 200-byte window cut after "pagelink": the old slice
        // panicked on the non-char-boundary index.
        let mut body = String::from("pagelink");
        body.push_str(&"a".repeat(191));
        body.push('\u{20ac}'); // 3 bytes: occupies 199..202 from pos 0
        body.push_str(" href=\"?p=3\"");
        assert_eq!(badge_page_count(&body), 1);
        // And a page number inside the window still parses when a
        // multi-byte character follows it.
        let body2 = format!("pagelink href=\"?p=4\" {}", "\u{20ac}".repeat(100));
        assert_eq!(badge_page_count(&body2), 4);
    }

    #[test]
    fn audit5_badge_backoff_latch_is_per_account_and_doubles() {
        let id = 76561198000000001;
        super::clear_badge_backoff(id);
        assert!(super::badge_backoff_until(id).is_none());
        let first = super::note_badge_rate_limited(id, 60);
        assert_eq!(first, std::time::Duration::from_secs(3600));
        assert!(super::badge_backoff_until(id).is_some());
        // Consecutive 429 doubles; a different account is free.
        let second = super::note_badge_rate_limited(id, 60);
        assert_eq!(second, std::time::Duration::from_secs(7200));
        assert!(super::badge_backoff_until(id + 1).is_none());
        super::clear_badge_backoff(id);
        assert!(super::badge_backoff_until(id).is_none());
    }

    #[test]
    fn audit6_badge_streak_survives_latch_expiry_and_caps_at_six_hours() {
        // The deferred path (Tuesday): each scrape happens only
        // after the previous latch expired. The streak must still
        // double 60 -> 120 -> 240 -> 360 (cap), not reset to 60.
        let mut map = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let mut now = t0;
        for expected_minutes in [60u64, 120, 240, 360, 360] {
            let delay = super::note_badge_rate_limited_in(&mut map, 42, 60, now);
            assert_eq!(
                delay,
                std::time::Duration::from_secs(expected_minutes * 60),
                "streak step at {now:?}"
            );
            // Next scrape just after this latch expires.
            now += delay + std::time::Duration::from_secs(60);
        }
        // Left alone past the grace, the streak starts fresh.
        now += super::BADGE_STREAK_GRACE + std::time::Duration::from_secs(60);
        assert_eq!(
            super::note_badge_rate_limited_in(&mut map, 42, 60, now),
            std::time::Duration::from_secs(3600)
        );
    }

    #[test]
    fn audit6_cookie_jar_is_capped_and_sanitized() {
        let mut jar = std::collections::BTreeMap::new();
        super::absorb_cookie(&mut jar, "steamCountry=ID; Path=/; Secure");
        super::absorb_cookie(&mut jar, "bare=value");
        assert_eq!(jar.get("steamCountry").map(String::as_str), Some("ID"));
        assert_eq!(jar.get("bare").map(String::as_str), Some("value"));
        // Session cookies are built by the header, never absorbed.
        super::absorb_cookie(&mut jar, "sessionid=forged; Path=/");
        super::absorb_cookie(&mut jar, "steamLoginSecure=forged; Path=/");
        assert!(!jar.contains_key("sessionid"));
        assert!(!jar.contains_key("steamLoginSecure"));
        // Oversized / header-breaking pairs are refused.
        super::absorb_cookie(&mut jar, &format!("big={}", "x".repeat(5000)));
        super::absorb_cookie(&mut jar, "bad name=v; Path=/");
        assert!(!jar.contains_key("big"));
        assert_eq!(jar.len(), 2);
        // Count cap: new names refused, refresh still works.
        for i in 0..200 {
            super::absorb_cookie(&mut jar, &format!("c{i}=v; Path=/"));
        }
        assert_eq!(jar.len(), super::MAX_COOKIES);
        super::absorb_cookie(&mut jar, "steamCountry=US; Path=/");
        assert_eq!(jar.get("steamCountry").map(String::as_str), Some("US"));
    }
}
