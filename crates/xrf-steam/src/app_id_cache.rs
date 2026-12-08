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
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_ok() {
            self.dirty = false;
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
pub fn fetch_store_info(app_id: u32) -> Option<(String, String, String)> {
    // A hard timeout is load-bearing: this runs on IPC request threads,
    // and an unbounded store request once stalled the whole panel
    // (2026-12-08). One shared agent so connections pool across calls.
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    let agent = AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(6)))
            .timeout_connect(Some(std::time::Duration::from_secs(3)))
            .build()
            .into()
    });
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
}
