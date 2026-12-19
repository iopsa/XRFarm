//! Persistent AppID -> (name, type) cache, stored as `AppID.json` in the
//! config directory and shared by every bot in the process.
//!
//! PICS app info is the expensive part of an `owns` query (one product-info
//! round trip per owned app), and app names/types are universal data that
//! barely ever change — so they are fetched from Steam exactly once,
//! recorded here, and served from disk afterwards. Entries go stale after
//! [`STALE_AFTER_SECS`] and are then refreshed lazily, the next time an
//! owns query actually needs them; names learned from badge pages (which
//! the bot scrapes anyway) overwrite entries for free via
//! [`AppIdCache::note_name`]. A missing or corrupt file is simply an empty
//! cache: worst case, behavior degrades to fetching from PICS every time,
//! exactly like before this cache existed.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// How long a recorded entry stays fresh: 30 days.
pub const STALE_AFTER_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIdEntry {
    pub name: String,
    /// PICS `common/type` ("Game", "DLC", "Tool", ...); empty = unknown.
    pub app_type: String,
    /// Store `header_image` URL; empty = not resolved yet. Newer store
    /// assets live under a hashed CDN path that cannot be derived from
    /// the AppID, so the URL itself has to be fetched and kept.
    pub image: String,
    /// Epoch seconds when this entry was last fetched/confirmed.
    pub fetched: u64,
}

#[derive(Default)]
pub struct AppIdCache {
    path: Option<PathBuf>,
    entries: HashMap<u32, AppIdEntry>,
    loaded: bool,
    dirty: bool,
}

impl AppIdCache {
    /// Point the cache at its file and load it (once). Later calls keep the
    /// first path: the whole process shares one config directory.
    pub fn set_path(&mut self, path: PathBuf) {
        if self.path.is_some() {
            return;
        }
        self.path = Some(path);
        self.loaded = false;
        self.load();
    }

    fn load(&mut self) {
        self.loaded = true;
        self.entries.clear();
        let Some(path) = &self.path else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return };
        let Some(object) = value.as_object() else { return };
        for (key, entry) in object {
            let Ok(id) = key.parse::<u32>() else { continue };
            let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let app_type = entry.get("type").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let image = entry.get("image").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
            let fetched = entry.get("fetched").and_then(|v| v.as_u64()).unwrap_or(0);
            self.entries.insert(id, AppIdEntry { name, app_type, image, fetched });
        }
    }

    fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.load();
        }
    }

    /// The entry for `id` if it exists and is not stale. An entry stamped
    /// in the future (clock skew) counts as fresh.
    pub fn fresh(&self, id: u32, now: u64) -> Option<&AppIdEntry> {
        let entry = self.entries.get(&id)?;
        if entry.fetched <= now && now - entry.fetched > STALE_AFTER_SECS {
            return None;
        }
        Some(entry)
    }

    /// Which of `ids` have no fresh entry and must be fetched from
    /// Steam. An entry whose type was never learned (it was only
    /// badge-noted) counts as missing even while fresh: without a type
    /// the games filter cannot tell a game from a DLC, so one PICS
    /// fetch must happen before the entry can serve on its own.
    pub fn missing_or_stale(&self, ids: &[u32], now: u64) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| match self.fresh(*id, now) {
                Some(entry) => entry.app_type.is_empty(),
                None => true,
            })
            .collect()
    }

    /// The subset of `ids` this cache knows to be real games: a
    /// fresh entry whose type is "game". Everything else — DLC,
    /// tools, SDKs, videos, Steam-internal apps, and ids with no
    /// fresh typed entry at all — is excluded. This is the farming
    /// fallback's hygiene filter: the fallback is a heuristic for
    /// "badge data unavailable", and idling a dedicated server or a
    /// depot as if it were a game is never part of that heuristic.
    pub fn game_ids(&self, ids: &[u32], now: u64) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| {
                self.fresh(*id, now)
                    .is_some_and(|entry| entry.app_type.eq_ignore_ascii_case("game"))
            })
            .collect()
    }

    /// (AppID, name) pairs whose recorded name matches `query`
    /// (case-insensitive substring), in name order, at most `limit`.
    pub fn name_matches(&self, query: &str, limit: usize) -> Vec<(u32, String)> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits: Vec<(u32, String)> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                !entry.name.is_empty() && entry.name.to_lowercase().contains(&needle)
            })
            .map(|(id, entry)| (*id, entry.name.clone()))
            .collect();
        hits.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        hits.truncate(limit);
        hits
    }

    /// Record a freshly fetched entry.
    pub fn put(&mut self, id: u32, name: String, app_type: String, now: u64) {
        // PICS data carries no artwork: keep any resolved image.
        let image = self.entries.get(&id).map(|e| e.image.clone()).unwrap_or_default();
        let entry = AppIdEntry { name, app_type, image, fetched: now };
        if self.entries.get(&id) != Some(&entry) {
            self.entries.insert(id, entry);
            self.dirty = true;
        }
    }

    /// Learn/refresh just a name (badge pages carry current names but no
    /// type): updates the name and the freshness stamp, keeps the type.
    pub fn note_name(&mut self, id: u32, name: &str, now: u64) {
        if name.is_empty() {
            return;
        }
        let entry = self.entries.entry(id).or_insert_with(|| AppIdEntry {
            name: String::new(),
            app_type: String::new(),
            image: String::new(),
            fetched: 0,
        });
        if entry.name != name {
            entry.name = name.to_owned();
            entry.fetched = now;
            self.dirty = true;
        } else if now.saturating_sub(entry.fetched) > 24 * 60 * 60 {
            // Same name: refresh the stamp at most once a day, so a
            // badge refresh cycle does not rewrite the whole file
            // every few minutes for zero information change.
            entry.fetched = now;
            self.dirty = true;
        }
    }

    /// Record store metadata (from the public appdetails document):
    /// refreshes name/type when provided and stores the header
    /// artwork URL, which the PICS path cannot supply.
    pub fn put_store_info(&mut self, id: u32, name: String, app_type: String, image: String, now: u64) {
        let entry = self.entries.entry(id).or_insert_with(|| AppIdEntry {
            name: String::new(),
            app_type: String::new(),
            image: String::new(),
            fetched: 0,
        });
        let mut changed = false;
        if !name.is_empty() && entry.name != name {
            entry.name = name;
            changed = true;
        }
        if !app_type.is_empty() && entry.app_type != app_type {
            entry.app_type = app_type;
            changed = true;
        }
        if !image.is_empty() && entry.image != image {
            entry.image = image;
            changed = true;
        }
        if changed {
            entry.fetched = now;
            self.dirty = true;
        }
    }

    /// Persist pending changes atomically (temp file + rename), so a crash
    /// mid-write can never leave a torn AppID.json behind.
    pub fn save(&mut self) {
        self.ensure_loaded();
        if !self.dirty {
            return;
        }
        let Some(path) = &self.path else { return };
        let mut object = serde_json::Map::new();
        for (id, entry) in &self.entries {
            let mut item = serde_json::json!({
                "name": entry.name,
                "type": entry.app_type,
                "fetched": entry.fetched,
            });
            if !entry.image.is_empty() {
                item["image"] = serde_json::Value::String(entry.image.clone());
            }
            object.insert(id.to_string(), item);
        }
        let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(object)) else {
            return;
        };
        // Unique temp name per writer: a fixed AppID.tmp let two
        // concurrent saves tear each other.
        static COUNTER: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        // Same owner-only discipline as the config writer: the
        // cache lives beside secret-bearing files in the config
        // directory and must not be the world-readable exception.
        let written = {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(&tmp)
                .and_then(|mut file| file.write_all(text.as_bytes()))
                .is_ok()
        };
        if written && std::fs::rename(&tmp, path).is_ok() {
            self.dirty = false;
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The process-wide shared cache (one AppID.json serves all bots).
pub fn shared() -> &'static Mutex<AppIdCache> {
    static SHARED: OnceLock<Mutex<AppIdCache>> = OnceLock::new();
    SHARED.get_or_init(|| Mutex::new(AppIdCache::default()))
}

/// Point the shared cache at `<config dir>/AppID.json`. Called when the
/// first live bot is created; harmless to call again.
pub fn init_app_id_cache(path: PathBuf) {
    if let Ok(mut cache) = shared().lock() {
        cache.set_path(path);
    }
}

/// Fetch an app's public store metadata — (name, type, header
/// artwork URL) — from the store's appdetails endpoint. Used for
/// the handful of games a bot page actually displays; results are
/// kept in the cache via [`AppIdCache::put_store_info`].
/// One shared store agent, so connections pool across calls. A hard
/// timeout is load-bearing: these calls run on IPC request threads,
/// and an unbounded store request once stalled the whole panel
/// (2026-12-08).
fn store_agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(6)))
            .timeout_connect(Some(std::time::Duration::from_secs(3)))
            .build()
            .into()
    })
}

pub fn fetch_store_info(app_id: u32) -> Option<(String, String, String)> {
    let agent = store_agent();
    let url = format!("https://store.steampowered.com/api/appdetails?appids={app_id}&cc=us&l=en");
    let mut response = agent
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm")
        .call()
        .ok()?;
    let body = response.body_mut().read_to_string().ok()?;
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    let data = value.get(app_id.to_string())?.get("data")?;
    let name = data.get("name")?.as_str()?.to_owned();
    let app_type = data.get("type").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let image = data.get("header_image").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    Some((name, app_type, image))
}

/// Percent-encode a query-string value (RFC 3986 unreserved
/// characters pass through, everything else becomes %XX).
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Search the public Steam store catalog by name (the storesearch
/// endpoint behind the store search box): candidate (AppID, name)
/// pairs in the store relevance order, at most 25. Any failure
/// (network, timeout, malformed body) yields an empty list, so
/// callers degrade to owned-only results instead of erroring.
pub fn search_store(term: &str) -> Vec<(u32, String)> {
    let url = format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=en&cc=US",
        percent_encode(term)
    );
    let mut response = match store_agent()
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm")
        .call()
    {
        Ok(response) => response,
        Err(_) => return Vec::new(),
    };
    let Ok(body) = response.body_mut().read_to_string() else { return Vec::new() };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else { return Vec::new() };
    let Some(items) = value.get("items").and_then(|v| v.as_array()) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| {
            let id = u32::try_from(item.get("id")?.as_u64()?).ok()?;
            let name = item.get("name")?.as_str()?.to_owned();
            Some((id, name))
        })
        .take(25)
        .collect()
}

/// Whether a PICS `common/type` (or a store appdetails type) names
/// something a bot can actually appear as playing: the user picker
/// rule is that an AppID is addable iff it is playable, regardless of
/// ownership. Games, applications (e.g. FiveM) and demos qualify;
/// DLC, videos, tools, soundtracks and everything else do not.
pub fn is_playable_type(app_type: &str) -> bool {
    matches!(app_type.to_lowercase().as_str(), "game" | "application" | "demo")
}

/// Whether a cached type settles playability on its own. The cache
/// mixes two vocabularies: PICS types (written by owns fetches) and
/// store appdetails types (written by artwork fetches) — and they
/// disagree exactly where it matters: FiveM is PICS "Application"
/// (playable) but store "advertising". A store-only type that PICS
/// would phrase differently ("advertising", "mod") is therefore not
/// conclusive and must fall through to a PICS lookup.
pub fn type_is_conclusive(app_type: &str) -> bool {
    !matches!(app_type.to_lowercase().as_str(), "advertising" | "mod")
}

/// The cached (name, type) for `id` when a fresh entry exists and
/// its type is conclusive (see [`type_is_conclusive`]).
pub fn cached_info(id: u32) -> Option<(String, String)> {
    let cache = shared().lock().ok()?;
    let entry = cache.fresh(id, now_secs())?;
    if entry.app_type.is_empty() || !type_is_conclusive(&entry.app_type) {
        return None;
    }
    Some((entry.name.clone(), entry.app_type.clone()))
}

/// The subset of `ids` the shared cache knows to be real games
/// (see [`AppIdCache::game_ids`]). One lock for the whole list:
/// the farming fallback filters an account's entire owned set.
pub fn game_ids(ids: &[u32]) -> Vec<u32> {
    match shared().lock() {
        Ok(cache) => cache.game_ids(ids, now_secs()),
        Err(_) => Vec::new(),
    }
}

/// Name matches from the shared cache (see
/// [`AppIdCache::name_matches`]). The store search index omits
/// non-purchasable entries — FiveM is store type "advertising" and
/// can never be found by name there — so the local index of
/// already-resolved Steam apps is a picker candidate source in its
/// own right. Candidates still pass the same PICS type check as
/// any other catalog hit before they are offered.
pub fn cached_name_matches(query: &str, limit: usize) -> Vec<(u32, String)> {
    match shared().lock() {
        Ok(cache) => cache.name_matches(query, limit),
        Err(_) => Vec::new(),
    }
}

/// The owned games matching a picker query, with exactly the
/// matching the panel picker used to apply client-side (name or
/// AppID substring, case-insensitive), in name order.
pub fn owned_matches(owned: &[(u32, String)], query: &str) -> Vec<(u32, String)> {
    let raw = query.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let needle = raw.to_lowercase();
    let mut hits: Vec<(u32, String)> = owned
        .iter()
        .filter(|(id, name)| {
            name.to_lowercase().contains(&needle) || id.to_string().contains(raw)
        })
        .cloned()
        .collect();
    hits.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
    hits
}

/// Merge picker results: owned matches first, then playable catalog
/// candidates, deduplicated by AppID (first occurrence wins), with
/// already-selected AppIDs excluded and the total capped at `limit`.
pub fn merge_picker_results(
    owned: Vec<(u32, String)>,
    catalog: Vec<(u32, String)>,
    exclude: &[u32],
    limit: usize,
) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (id, name) in owned.into_iter().chain(catalog) {
        if out.len() >= limit {
            break;
        }
        if exclude.contains(&id) || !seen.insert(id) {
            continue;
        }
        out.push((id, name));
    }
    out
}

/// Epoch seconds now (0 if the system clock is before the epoch).
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("xrf-appid-cache-{tag}-{}.json", std::process::id()))
    }

    #[test]
    fn roundtrip_through_disk() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        let mut cache = AppIdCache::default();
        cache.set_path(path.clone());
        cache.put(730, "Counter-Strike 2".to_owned(), "Game".to_owned(), 1_000);
        cache.put(570, "Dota 2".to_owned(), "Game".to_owned(), 1_000);
        cache.save();

        let mut reloaded = AppIdCache::default();
        reloaded.set_path(path.clone());
        assert_eq!(reloaded.len(), 2);
        let entry = reloaded.fresh(730, 2_000).expect("fresh entry");
        assert_eq!(entry.name, "Counter-Strike 2");
        assert_eq!(entry.app_type, "Game");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn staleness_window() {
        let mut cache = AppIdCache::default();
        cache.put(730, "CS 2".to_owned(), "Game".to_owned(), 1_000);
        assert!(cache.fresh(730, 1_000 + STALE_AFTER_SECS).is_some());
        assert!(cache.fresh(730, 1_001 + STALE_AFTER_SECS).is_none());
        assert_eq!(
            cache.missing_or_stale(&[730, 570], 1_001 + STALE_AFTER_SECS),
            vec![730, 570]
        );
        // Clock skew: a future stamp counts as fresh, never as stale.
        assert!(cache.fresh(730, 500).is_some());
    }

    #[test]
    fn corrupt_file_is_an_empty_cache() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "{ this is not json").unwrap();
        let mut cache = AppIdCache::default();
        cache.set_path(path.clone());
        assert!(cache.is_empty());
        assert_eq!(cache.missing_or_stale(&[730], 1_000), vec![730]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn typeless_entries_still_need_a_pics_fetch() {
        let mut cache = AppIdCache::default();
        cache.note_name(730, "Counter-Strike 2", 1_000);
        // Fresh and named, but the type is unknown: still missing.
        assert_eq!(cache.missing_or_stale(&[730], 1_000), vec![730]);
        cache.put(730, "Counter-Strike 2".to_owned(), "Game".to_owned(), 1_000);
        assert!(cache.missing_or_stale(&[730], 1_000).is_empty());
        // A same-name badge note within a day must not move the stamp.
        cache.note_name(730, "Counter-Strike 2", 1_100);
        assert_eq!(cache.fresh(730, 1_100).map(|e| e.fetched), Some(1_000));
    }

    #[test]
    fn note_name_keeps_type_and_refreshes_stamp() {
        let mut cache = AppIdCache::default();
        cache.put(730, "Old Name".to_owned(), "Game".to_owned(), 100);
        cache.note_name(730, "New Name", 200);
        let entry = cache.fresh(730, 200).expect("entry");
        assert_eq!(entry.name, "New Name");
        assert_eq!(entry.app_type, "Game");
        assert_eq!(entry.fetched, 200);
        // A badge name for an unknown app creates a type-less entry.
        cache.note_name(570, "Dota 2", 200);
        assert_eq!(cache.fresh(570, 200).map(|e| e.app_type.as_str()), Some(""));
        // Empty names never overwrite.
        cache.note_name(730, "", 300);
        assert_eq!(cache.fresh(730, 300).map(|e| e.name.as_str()), Some("New Name"));
    }

    #[test]
    fn game_ids_keeps_only_fresh_games() {
        let mut cache = AppIdCache::default();
        cache.put(730, "Counter-Strike 2".to_owned(), "Game".to_owned(), 1_000);
        cache.put(570, "Dota 2".to_owned(), "game".to_owned(), 1_000);
        cache.put(844890, "Ishizuchi Starter Pack".to_owned(), "DLC".to_owned(), 1_000);
        cache.put(211, "Source SDK".to_owned(), "Tool".to_owned(), 1_000);
        cache.put(760, "Steam Screenshots".to_owned(), "Application".to_owned(), 1_000);
        // A name without a type (badge-noted only) settles nothing.
        cache.note_name(440, "Team Fortress 2", 1_000);
        assert_eq!(cache.game_ids(&[730, 570, 844890, 211, 760, 440, 999999], 2_000), vec![730, 570]);
        // Past the staleness window the same entries no longer count
        // as determined: the fallback must stay clean rather than
        // farm on month-old type data.
        assert!(cache.game_ids(&[730, 570], 1_001 + STALE_AFTER_SECS).is_empty());
    }

    #[test]
    fn playable_types_are_games_applications_and_demos() {
        for ty in ["Game", "game", "Application", "Demo", "demo"] {
            assert!(is_playable_type(ty), "{ty} must be playable");
        }
        for ty in ["DLC", "dlc", "Video", "Tool", "Music", "advertising", "", "Hardware"] {
            assert!(!is_playable_type(ty), "{ty} must not be playable");
        }
    }

    #[test]
    fn store_only_types_are_not_conclusive() {
        // FiveM is PICS "Application" but store "advertising": a
        // cached "advertising" must never settle playability alone.
        assert!(!type_is_conclusive("advertising"));
        assert!(!type_is_conclusive("Mod"));
        for ty in ["Game", "game", "DLC", "Application", "Demo", "Video"] {
            assert!(type_is_conclusive(ty), "{ty} must be conclusive");
        }
    }

    #[test]
    fn owned_matches_by_name_or_appid() {
        let owned = vec![
            (730, "Counter-Strike 2".to_owned()),
            (570, "Dota 2".to_owned()),
            (2676230, "FiveM".to_owned()),
        ];
        assert_eq!(
            owned_matches(&owned, "counter"),
            vec![(730, "Counter-Strike 2".to_owned())]
        );
        assert_eq!(
            owned_matches(&owned, "COUNTER"),
            vec![(730, "Counter-Strike 2".to_owned())]
        );
        assert_eq!(owned_matches(&owned, "2676"), vec![(2676230, "FiveM".to_owned())]);
        assert!(owned_matches(&owned, "").is_empty());
        assert!(owned_matches(&owned, "zelda").is_empty());
    }

    #[test]
    fn name_matches_searches_the_cache_by_name() {
        let mut cache = AppIdCache::default();
        cache.put(2676230, "FiveM".to_owned(), "Application".to_owned(), 1_000);
        cache.put(
            844890,
            "World of Warships - Starter Pack: Ishizuchi".to_owned(),
            "DLC".to_owned(),
            1_000,
        );
        cache.put(730, "Counter-Strike 2".to_owned(), "Game".to_owned(), 1_000);
        assert_eq!(cache.name_matches("fivem", 10), vec![(2676230, "FiveM".to_owned())]);
        assert_eq!(cache.name_matches("FIVEM", 10), vec![(2676230, "FiveM".to_owned())]);
        assert!(cache.name_matches("", 10).is_empty());
        assert!(cache.name_matches("zelda", 10).is_empty());
        // Matching is by name only; playability is judged by the caller.
        assert_eq!(cache.name_matches("ishizuchi", 10).len(), 1);
    }

    #[test]
    fn merge_puts_owned_first_dedupes_excludes_and_caps() {
        let owned = vec![(730, "Counter-Strike 2".to_owned()), (570, "Dota 2".to_owned())];
        let catalog = vec![
            (730, "Counter-Strike 2 (catalog dupe)".to_owned()),
            (2676230, "FiveM".to_owned()),
            (440, "Team Fortress 2".to_owned()),
        ];
        let merged = merge_picker_results(owned.clone(), catalog.clone(), &[], 10);
        assert_eq!(
            merged,
            vec![
                (730, "Counter-Strike 2".to_owned()),
                (570, "Dota 2".to_owned()),
                (2676230, "FiveM".to_owned()),
                (440, "Team Fortress 2".to_owned()),
            ]
        );
        // Exclusion applies to both sources.
        let merged = merge_picker_results(owned.clone(), catalog.clone(), &[570, 2676230], 10);
        assert_eq!(
            merged,
            vec![(730, "Counter-Strike 2".to_owned()), (440, "Team Fortress 2".to_owned())]
        );
        // The cap counts merged results, owned first.
        let merged = merge_picker_results(owned, catalog, &[], 2);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].0, 570);
    }
}
