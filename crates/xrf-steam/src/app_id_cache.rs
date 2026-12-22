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
use xrf_config::MutexExt;

/// How long a recorded entry stays fresh: 30 days.
pub const STALE_AFTER_SECS: u64 = 30 * 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppIdEntry {
    pub name: String,
    /// PICS `common/type` ("Game", "DLC", "Tool", ...); empty = unknown.
    pub app_type: String,
    /// Whether `app_type` came from PICS (authoritative) rather
    /// than the store appdetails document. The two vocabularies
    /// disagree (FiveM: PICS "Application", store "advertising"),
    /// and store artwork polls used to overwrite the PICS type,
    /// then the next PICS fetch flipped it back — flip-flopping
    /// playability/game filtering between polls (audit-7). Store
    /// info may fill/refresh a store-sourced type, never a PICS one.
    pub type_from_pics: bool,
    /// Store `header_image` URL; empty = not resolved yet. Newer store
    /// assets live under a hashed CDN path that cannot be derived from
    /// the AppID, so the URL itself has to be fetched and kept.
    pub image: String,
    /// Epoch seconds when name/image were last fetched/confirmed
    /// (store or PICS).
    pub fetched: u64,
    /// Epoch seconds when the PICS type was last confirmed
    /// (audit-8): separate from `fetched`, because store artwork
    /// polls refresh name/image without confirming the PICS type
    /// — one shared stamp kept the type fresh forever and its
    /// scheduled PICS refetch never ran. 0 = never / not PICS.
    pub pics_fetched: u64,
    /// Epoch seconds until which PICS is known not to answer for
    /// this app (unknown/missing-token in a complete answer):
    /// negative cache so owned-library expansion does not
    /// refetch it on every pass. 0 = none.
    pub pics_negative_until: u64,
}

pub const MAX_APP_ID_ENTRIES: usize = 20_000;

/// Per-field string caps (audit-6): entry count was capped, but a
/// single unbounded name (corrupt file, hostile store/PICS/badge
/// payload) blew up the trigram index and every save. Real game
/// names/types/artwork URLs are far below these.
pub const MAX_APP_NAME_BYTES: usize = 512;
pub const MAX_APP_TYPE_BYTES: usize = 64;
pub const MAX_APP_IMAGE_BYTES: usize = 2048;

fn cap_string(mut value: String, max_bytes: usize) -> String {
    if value.len() > max_bytes {
        let mut end = max_bytes;
        while end > 0 && !value.is_char_boundary(end) {
            end -= 1;
        }
        value.truncate(end);
    }
    value
}

/// Game names arrive from badge-page HTML ("Name \t\t... &nbsp;")
/// as well as PICS/store JSON. Normalize at the cache boundary so
/// a polluted badge name can never overwrite a clean store name or
/// leak entities/tabs into the panel, picker search, or disk.
/// Characters that must never ride a game name into the panel,
/// logs or disk (audit-8): C0/C1 controls (log/terminal escape
/// injection), bidi overrides/isolates and directional marks
/// (name spoofing — a title rendering as another game), zero-width
/// and BOM/line-separator formatting. Ordinary letters, including
/// RTL scripts themselves, are untouched.
pub fn is_unsafe_name_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
        )
}

pub fn clean_app_name(name: &str) -> String {
    decode_html_entities(name)
        .chars()
        .filter(|c| !is_unsafe_name_char(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decode HTML entities in ONE pass (audit-7): numeric decimal
/// (`&#233;`), numeric hex (`&#xE9;`) and the named entities game
/// titles actually carry. Single-pass matters: the old chained
/// `replace` calls decoded `&amp;` first, so a title literally
/// containing `&quot;` (served as `&amp;quot;`) double-decoded
/// into a real quote. Unknown/malformed entities pass through
/// literally instead of being mangled or dropped.
pub fn decode_html_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        // An entity is `&` + up to 32 body chars + `;`.
        let decoded = tail[1..]
            .find(';')
            .filter(|end| *end <= 32)
            .and_then(|end| {
                let body = &tail[1..1 + end];
                decode_entity_body(body).map(|c| (c, end + 2))
            });
        match decoded {
            Some((c, consumed)) => {
                out.push(c);
                rest = &tail[consumed..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn decode_entity_body(body: &str) -> Option<char> {
    if let Some(numeric) = body.strip_prefix('#') {
        let value = if let Some(hex) = numeric
            .strip_prefix('x')
            .or_else(|| numeric.strip_prefix('X'))
        {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            numeric.parse::<u32>().ok()?
        };
        // NUL and lone surrogates are not characters a title can
        // carry; leave those entities literal. Audit-8: control
        // and bidi-override entities (&#x202e; and friends) stay
        // literal too — decoding them handed a hostile title a
        // name-spoofing / log-escape primitive. Tab/newline are
        // ordinary whitespace and still decode.
        if value == 0 {
            return None;
        }
        let c = char::from_u32(value)?;
        if is_unsafe_name_char(c) && !matches!(c, '\t' | '\n' | '\r') {
            return None;
        }
        return Some(c);
    }
    // Named entities: the XML five, whitespace, punctuation/
    // symbols and the Latin-1 letters that show up in titles.
    Some(match body {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "Tab" => '\t',
        "NewLine" => '\n',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "iexcl" => '¡',
        "iquest" => '¿',
        "deg" => '°',
        "plusmn" => '±',
        "times" => '×',
        "divide" => '÷',
        "frac12" => '½',
        "frac14" => '¼',
        "frac34" => '¾',
        "sup1" => '¹',
        "sup2" => '²',
        "sup3" => '³',
        "micro" => 'µ',
        "para" => '¶',
        "middot" => '·',
        "bull" => '•',
        "dagger" => '†',
        "Dagger" => '‡',
        "permil" => '‰',
        "prime" => '′',
        "Prime" => '″',
        "euro" => '€',
        "pound" => '£',
        "yen" => '¥',
        "cent" => '¢',
        "curren" => '¤',
        "sect" => '§',
        "uml" => '¨',
        "ordf" => 'ª',
        "ordm" => 'º',
        "macr" => '¯',
        "acute" => '´',
        "cedil" => '¸',
        "szlig" => 'ß',
        "agrave" => 'à',
        "aacute" => 'á',
        "acirc" => 'â',
        "atilde" => 'ã',
        "auml" => 'ä',
        "aring" => 'å',
        "aelig" => 'æ',
        "ccedil" => 'ç',
        "egrave" => 'è',
        "eacute" => 'é',
        "ecirc" => 'ê',
        "euml" => 'ë',
        "igrave" => 'ì',
        "iacute" => 'í',
        "icirc" => 'î',
        "iuml" => 'ï',
        "ntilde" => 'ñ',
        "ograve" => 'ò',
        "oacute" => 'ó',
        "ocirc" => 'ô',
        "otilde" => 'õ',
        "ouml" => 'ö',
        "oslash" => 'ø',
        "ugrave" => 'ù',
        "uacute" => 'ú',
        "ucirc" => 'û',
        "uuml" => 'ü',
        "yacute" => 'ý',
        "yuml" => 'ÿ',
        "Agrave" => 'À',
        "Aacute" => 'Á',
        "Acirc" => 'Â',
        "Atilde" => 'Ã',
        "Auml" => 'Ä',
        "Aring" => 'Å',
        "AElig" => 'Æ',
        "Ccedil" => 'Ç',
        "Egrave" => 'È',
        "Eacute" => 'É',
        "Ecirc" => 'Ê',
        "Euml" => 'Ë',
        "Igrave" => 'Ì',
        "Iacute" => 'Í',
        "Icirc" => 'Î',
        "Iuml" => 'Ï',
        "Ntilde" => 'Ñ',
        "Ograve" => 'Ò',
        "Oacute" => 'Ó',
        "Ocirc" => 'Ô',
        "Otilde" => 'Õ',
        "Ouml" => 'Ö',
        "Oslash" => 'Ø',
        "Ugrave" => 'Ù',
        "Uacute" => 'Ú',
        "Ucirc" => 'Û',
        "Uuml" => 'Ü',
        "Yacute" => 'Ý',
        "oelig" => 'œ',
        "OElig" => 'Œ',
        "scaron" => 'š',
        "Scaron" => 'Š',
        "fnof" => 'ƒ',
        "circ" => 'ˆ',
        "tilde" => '˜',
        _ => return None,
    })
}

/// Whether a freshness stamp is inside the stale window.
/// Audit-5: a stamp far in the future (corrupt file, clock set
/// wrong at write time) counted as fresh forever, so the entry
/// was never refetched. Small skew is tolerated; beyond a day
/// it is stale like any old entry.
fn stamp_is_fresh(stamp: u64, now: u64) -> bool {
    if stamp <= now && now - stamp > STALE_AFTER_SECS {
        return false;
    }
    stamp <= now.saturating_add(24 * 60 * 60)
}

fn cap_entry(entry: &mut AppIdEntry) {
    entry.name = cap_string(
        clean_app_name(&std::mem::take(&mut entry.name)),
        MAX_APP_NAME_BYTES,
    );
    entry.app_type = cap_string(std::mem::take(&mut entry.app_type), MAX_APP_TYPE_BYTES);
    entry.image = cap_string(std::mem::take(&mut entry.image), MAX_APP_IMAGE_BYTES);
}

#[derive(Default)]
pub struct AppIdCache {
    path: Option<PathBuf>,
    entries: HashMap<u32, AppIdEntry>,
    /// Trigram index over lowercased names (#6) for picker search.
    trigrams: HashMap<String, std::collections::HashSet<u32>>,
    loaded: bool,
    dirty: bool,
}

fn name_trigrams(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.to_lowercase().chars().collect();
    if chars.len() < 3 {
        return Vec::new();
    }
    chars.windows(3).map(|w| w.iter().collect()).collect()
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
        self.trigrams.clear();
        let Some(path) = &self.path else { return };
        let Ok(text) = xrf_config::read_string_capped(path, 32 * 1024 * 1024) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        let Some(object) = value.as_object() else {
            return;
        };
        for (key, entry) in object {
            let Ok(id) = key.parse::<u32>() else { continue };
            let name = entry
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let app_type = entry
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let image = entry
                .get("image")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned();
            let fetched = entry.get("fetched").and_then(|v| v.as_u64()).unwrap_or(0);
            // Legacy files carry no provenance: treat a recorded
            // type as PICS-sourced (conservative — store polls
            // then cannot flip it; a PICS refetch still can).
            let type_from_pics = entry
                .get("type_from_pics")
                .and_then(|v| v.as_bool())
                .unwrap_or(!app_type.is_empty());
            // Legacy files have one stamp: it was the PICS stamp
            // for PICS-typed entries.
            let pics_fetched = entry
                .get("pics_fetched")
                .and_then(|v| v.as_u64())
                .unwrap_or(if type_from_pics { fetched } else { 0 });
            let mut entry = AppIdEntry {
                name,
                app_type,
                type_from_pics,
                image,
                fetched,
                pics_fetched,
                pics_negative_until: entry
                    .get("pics_negative_until")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0),
            };
            cap_entry(&mut entry);
            self.entries.insert(id, entry);
        }
        self.rebuild_index();
        self.evict_if_needed();
    }

    fn rebuild_index(&mut self) {
        self.trigrams.clear();
        for (id, entry) in &self.entries {
            for tri in name_trigrams(&entry.name) {
                self.trigrams.entry(tri).or_default().insert(*id);
            }
        }
    }

    fn index_name(&mut self, id: u32, old: &str, new: &str) {
        if old == new {
            return;
        }
        for tri in name_trigrams(old) {
            if let Some(set) = self.trigrams.get_mut(&tri) {
                set.remove(&id);
            }
        }
        for tri in name_trigrams(new) {
            self.trigrams.entry(tri).or_default().insert(id);
        }
    }

    /// Cap 20k, evict oldest-fetched down to 95% (#6).
    fn evict_if_needed(&mut self) {
        if self.entries.len() <= MAX_APP_ID_ENTRIES {
            return;
        }
        let target = MAX_APP_ID_ENTRIES * 95 / 100;
        let mut by_age: Vec<(u64, u32)> = self
            .entries
            .iter()
            .map(|(id, e)| (e.fetched, *id))
            .collect();
        by_age.sort_unstable();
        let remove = self.entries.len() - target;
        for (_, id) in by_age.into_iter().take(remove) {
            if let Some(entry) = self.entries.remove(&id) {
                let name = entry.name.clone();
                self.index_name(id, &name, "");
            }
        }
        self.dirty = true;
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
        stamp_is_fresh(entry.fetched, now).then_some(entry)
    }

    /// The entry when its TYPE is fresh (audit-8): a PICS type
    /// ages by `pics_fetched`, a store type by `fetched`. Type
    /// consumers (games filter, playability, PICS refetch
    /// scheduling) must use this, not name/image freshness.
    pub fn fresh_typed(&self, id: u32, now: u64) -> Option<&AppIdEntry> {
        let entry = self.entries.get(&id)?;
        let stamp = if entry.type_from_pics {
            entry.pics_fetched
        } else {
            entry.fetched
        };
        stamp_is_fresh(stamp, now).then_some(entry)
    }

    /// Which of `ids` have no fresh entry and must be fetched from
    /// Steam. An entry whose type was never learned (it was only
    /// badge-noted) counts as missing even while fresh: without a type
    /// the games filter cannot tell a game from a DLC, so one PICS
    /// fetch must happen before the entry can serve on its own.
    pub fn missing_or_stale(&self, ids: &[u32], now: u64) -> Vec<u32> {
        ids.iter()
            .copied()
            .filter(|id| {
                if self
                    .entries
                    .get(id)
                    .is_some_and(|e| e.pics_negative_until > now)
                {
                    return false;
                }
                match self.fresh_typed(*id, now) {
                    Some(entry) => entry.app_type.is_empty(),
                    None => true,
                }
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
                self.fresh_typed(*id, now)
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
        let candidates: Option<std::collections::HashSet<u32>> = {
            let tris = name_trigrams(&needle);
            if tris.is_empty() {
                None
            } else {
                let mut iter = tris.iter();
                let mut set = iter
                    .next()
                    .and_then(|tri| self.trigrams.get(tri).cloned())
                    .unwrap_or_default();
                for tri in iter {
                    match self.trigrams.get(tri) {
                        Some(other) => set.retain(|id| other.contains(id)),
                        None => {
                            set.clear();
                            break;
                        }
                    }
                }
                Some(set)
            }
        };
        let mut hits: Vec<(u32, String)> = self
            .entries
            .iter()
            .filter(|(id, entry)| {
                candidates
                    .as_ref()
                    .map(|set| set.contains(id))
                    .unwrap_or(true)
                    && !entry.name.is_empty()
                    && entry.name.to_lowercase().contains(&needle)
            })
            .map(|(id, entry)| (*id, entry.name.clone()))
            .collect();
        hits.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
        hits.truncate(limit);
        hits
    }

    /// Record a freshly fetched PICS entry (the authoritative
    /// name/type source; see `type_from_pics`).
    pub fn put(&mut self, id: u32, name: String, app_type: String, now: u64) {
        // PICS data carries no artwork: keep any resolved image.
        // An empty PICS name/type (partial product info) likewise
        // keeps the recorded value instead of erasing it.
        let complete = !name.is_empty() && !app_type.is_empty();
        let old_entry = self.entries.get(&id);
        let image = old_entry.map(|e| e.image.clone()).unwrap_or_default();
        let (app_type, type_from_pics) = if app_type.is_empty() {
            (
                old_entry.map(|e| e.app_type.clone()).unwrap_or_default(),
                old_entry.map(|e| e.type_from_pics).unwrap_or(false),
            )
        } else {
            (app_type, true)
        };
        let name = if name.is_empty() {
            old_entry.map(|e| e.name.clone()).unwrap_or_default()
        } else {
            name
        };
        // Audit-8 freshness: a partial PICS answer (empty name
        // and/or empty type kept the recorded values above) did
        // not confirm those values, so it must not move the
        // freshness stamp — otherwise a perpetually partial
        // answer kept a stale type "fresh" forever and the real
        // refetch never happened. Only a complete answer stamps.
        let fetched = if complete {
            now
        } else {
            old_entry.map(|e| e.fetched).unwrap_or(0)
        };
        let pics_fetched = if complete {
            now
        } else {
            old_entry.map(|e| e.pics_fetched).unwrap_or(0)
        };
        let mut entry = AppIdEntry {
            name,
            app_type,
            type_from_pics,
            image,
            fetched,
            pics_fetched,
            // A complete answer clears any negative cache; a
            // partial one keeps it.
            pics_negative_until: if complete {
                0
            } else {
                old_entry.map(|e| e.pics_negative_until).unwrap_or(0)
            },
        };
        cap_entry(&mut entry);
        // The stamp is part of the entry, so a refetch that
        // confirms an unchanged stale entry still stores (and
        // persists) the new stamp instead of leaving it stale.
        let old = self.entries.get(&id).cloned();
        if old.as_ref() != Some(&entry) {
            let old_name = old.map(|e| e.name).unwrap_or_default();
            let new_name = entry.name.clone();
            self.entries.insert(id, entry);
            self.index_name(id, &old_name, &new_name);
            self.dirty = true;
            self.evict_if_needed();
        }
    }

    /// Negative-cache an app PICS did not answer for in a
    /// complete product-info response (unknown / missing token):
    /// refetching it on every owned-library expansion is pure
    /// Steam traffic for an answer that changes rarely. One day.
    pub fn put_pics_negative(&mut self, id: u32, now: u64) {
        let entry = self.entries.entry(id).or_insert_with(|| AppIdEntry {
            name: String::new(),
            app_type: String::new(),
            type_from_pics: false,
            image: String::new(),
            fetched: 0,
            pics_fetched: 0,
            pics_negative_until: 0,
        });
        let until = now.saturating_add(24 * 60 * 60);
        if entry.pics_negative_until < until {
            entry.pics_negative_until = until;
            self.dirty = true;
        }
    }

    /// Learn/refresh just a name (badge pages carry current names but no
    /// type): updates the name and the freshness stamp, keeps the type.
    pub fn note_name(&mut self, id: u32, name: &str, now: u64) {
        if name.is_empty() {
            return;
        }
        let capped = cap_string(clean_app_name(name), MAX_APP_NAME_BYTES);
        if capped.is_empty() {
            return;
        }
        let name = capped.as_str();
        let old_name = self
            .entries
            .get(&id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let is_new = !self.entries.contains_key(&id);
        let entry = self.entries.entry(id).or_insert_with(|| AppIdEntry {
            name: String::new(),
            app_type: String::new(),
            type_from_pics: false,
            image: String::new(),
            fetched: 0,
            pics_fetched: 0,
            pics_negative_until: 0,
        });
        if entry.name != name {
            entry.name = name.to_owned();
            // Audit-5: a badge name confirms the NAME only. It
            // used to also bump `fetched`, so a regularly scraped
            // bot kept every entry perpetually "fresh" and the
            // type/image were never refetched after going stale.
            // Only an untyped entry takes the stamp (its type is
            // still missing, so missing_or_stale forces a fetch
            // regardless); a typed entry keeps its PICS stamp and
            // goes stale on schedule.
            if entry.app_type.is_empty() {
                entry.fetched = now;
            }
            self.dirty = true;
        }
        // Same name: no stamp bump at all (see above) — the old
        // daily bump was the other half of the never-stale bug.
        self.index_name(id, &old_name, name);
        if is_new {
            self.evict_if_needed();
        }
    }

    /// Record store metadata (from the public appdetails document):
    /// refreshes the name and stores the header artwork URL, which
    /// the PICS path cannot supply. The store type only fills or
    /// refreshes a store-sourced type: overwriting a PICS type
    /// with the store vocabulary (FiveM "Application" ->
    /// "advertising") flip-flopped playability between artwork
    /// polls and PICS refetches (audit-7).
    pub fn put_store_info(
        &mut self,
        id: u32,
        name: String,
        app_type: String,
        image: String,
        now: u64,
    ) {
        let name = cap_string(clean_app_name(&name), MAX_APP_NAME_BYTES);
        let app_type = cap_string(app_type, MAX_APP_TYPE_BYTES);
        let image = cap_string(image, MAX_APP_IMAGE_BYTES);
        let old_name = self
            .entries
            .get(&id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let is_new = !self.entries.contains_key(&id);
        let entry = self.entries.entry(id).or_insert_with(|| AppIdEntry {
            name: String::new(),
            app_type: String::new(),
            type_from_pics: false,
            image: String::new(),
            fetched: 0,
            pics_fetched: 0,
            pics_negative_until: 0,
        });
        let mut changed = false;
        if !name.is_empty() && entry.name != name {
            entry.name = name;
            changed = true;
        }
        if !app_type.is_empty() && !entry.type_from_pics && entry.app_type != app_type {
            entry.app_type = app_type;
            changed = true;
        }
        if !image.is_empty() && entry.image != image {
            entry.image = image;
            changed = true;
        }
        // Audit-5 stale refetch: store info confirming an
        // unchanged stale entry must still move the stamp. The
        // old code bumped only on change, so a stale entry whose
        // name/type/image were all still correct stayed stale
        // forever and the details poll refetched it from the
        // store on every pass (8 parallel fetches per poll).
        if changed || entry.fetched != now {
            entry.fetched = now;
            self.dirty = true;
        }
        let new_name = self
            .entries
            .get(&id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        self.index_name(id, &old_name, &new_name);
        if is_new {
            self.evict_if_needed();
        }
    }

    /// Snapshot for a save performed outside the cache lock (#6).
    fn save_snapshot(&mut self) -> Option<(PathBuf, HashMap<u32, AppIdEntry>)> {
        self.ensure_loaded();
        if !self.dirty {
            return None;
        }
        let path = self.path.clone()?;
        self.dirty = false;
        Some((path, self.entries.clone()))
    }

    /// Persist pending changes atomically (temp file + rename, 0600).
    pub fn save(&mut self) {
        if let Some((path, entries)) = self.save_snapshot() {
            if !write_cache_file(&path, &entries) {
                self.dirty = true;
            }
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

fn write_cache_file(path: &std::path::Path, entries: &HashMap<u32, AppIdEntry>) -> bool {
    let mut object = serde_json::Map::new();
    for (id, entry) in entries {
        let mut item = serde_json::json!({
            "name": entry.name,
            "type": entry.app_type,
            "fetched": entry.fetched,
        });
        if !entry.image.is_empty() {
            item["image"] = serde_json::Value::String(entry.image.clone());
        }
        if !entry.app_type.is_empty() {
            item["type_from_pics"] = serde_json::Value::Bool(entry.type_from_pics);
        }
        if entry.pics_fetched != 0 {
            item["pics_fetched"] = serde_json::Value::from(entry.pics_fetched);
        }
        if entry.pics_negative_until != 0 {
            item["pics_negative_until"] = serde_json::Value::from(entry.pics_negative_until);
        }
        object.insert(id.to_string(), item);
    }
    let Ok(text) = serde_json::to_string_pretty(&serde_json::Value::Object(object)) else {
        return false;
    };
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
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
        true
    } else {
        let _ = std::fs::remove_file(&tmp);
        false
    }
}

/// Debounced shared-cache save (#6): coalesces bursts for 2 s, then
/// snapshots under the lock and writes outside it.
pub fn schedule_shared_save() {
    static SAVER_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering;
    if SAVER_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        // Audit-5 saver retry: a failing write (disk full,
        // read-only config dir) used to reschedule through the
        // lost-wakeup guard every 2 s forever — a thread spawn +
        // full-file serialize/write attempt twice a minute for
        // the process lifetime. Retry with escalating backoff
        // (2 s doubling to a 5 min cap) inside this saver instead;
        // success or a clean snapshot ends it as before.
        let mut delay = std::time::Duration::from_secs(2);
        loop {
            std::thread::sleep(delay);
            let snapshot = shared().lock_recover().save_snapshot();
            match snapshot {
                Some((path, entries)) => {
                    if !write_cache_file(&path, &entries) {
                        shared().lock_recover().dirty = true;
                        delay = (delay * 2).min(std::time::Duration::from_secs(300));
                        continue;
                    }
                    delay = std::time::Duration::from_secs(2);
                    if !shared().lock_recover().dirty {
                        break;
                    }
                }
                None => break,
            }
        }
        SAVER_RUNNING.store(false, Ordering::SeqCst);
        // Lost-wakeup guard: changes that landed while exiting.
        if shared().lock_recover().dirty {
            schedule_shared_save();
        }
    });
}

/// Point the shared cache at `<config dir>/AppID.json`. Called when the
/// first live bot is created; harmless to call again.
pub fn init_app_id_cache(path: PathBuf) {
    {
        let mut cache = shared().lock_recover();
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
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm",
        )
        .call()
        .ok()?;
    let body = response
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024 + 1)
        .read_to_string()
        .ok()?;
    if body.len() > 2 * 1024 * 1024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(&body).ok()?;
    let data = value.get(app_id.to_string())?.get("data")?;
    let name = data.get("name")?.as_str()?.to_owned();
    let app_type = data
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    let image = data
        .get("header_image")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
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
    // Picker store-search cache (#7): 600 s TTL, cap 512, in-flight
    // dedup so concurrent keystrokes share one store request.
    type SearchState = (
        HashMap<String, (std::time::Instant, Vec<(u32, String)>)>,
        std::collections::HashSet<String>,
    );
    static STATE: OnceLock<(Mutex<SearchState>, std::sync::Condvar)> = OnceLock::new();
    let (lock, condvar) = STATE.get_or_init(|| {
        (
            Mutex::new((HashMap::new(), Default::default())),
            std::sync::Condvar::new(),
        )
    });
    let key = term.trim().to_lowercase();
    {
        let mut state = lock.lock_recover();
        loop {
            if let Some((at, hits)) = state.0.get(&key) {
                if at.elapsed() < std::time::Duration::from_secs(600) {
                    return hits.clone();
                }
                state.0.remove(&key);
            }
            if state.1.contains(&key) {
                let (guard, _) = condvar
                    .wait_timeout(state, std::time::Duration::from_secs(10))
                    .unwrap_or_else(|e| e.into_inner());
                state = guard;
                // After waiting, serve cache if filled; else become leader.
                if let Some((at, hits)) = state.0.get(&key) {
                    if at.elapsed() < std::time::Duration::from_secs(600) {
                        return hits.clone();
                    }
                }
                if state.1.contains(&key) {
                    continue;
                }
            }
            state.1.insert(key.clone());
            break;
        }
    }
    let hits = search_store_uncached(term);
    {
        let mut state = lock.lock_recover();
        state.1.remove(&key);
        state
            .0
            .retain(|_, (at, _)| at.elapsed() < std::time::Duration::from_secs(600));
        if state.0.len() >= 512 {
            if let Some(oldest) = state
                .0
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
            {
                state.0.remove(&oldest);
            }
        }
        state
            .0
            .insert(key, (std::time::Instant::now(), hits.clone()));
    }
    condvar.notify_all();
    hits
}

fn search_store_uncached(term: &str) -> Vec<(u32, String)> {
    let url = format!(
        "https://store.steampowered.com/api/storesearch/?term={}&l=en&cc=US",
        percent_encode(term)
    );
    let mut response = match store_agent()
        .get(&url)
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) XinuRustyFarm",
        )
        .call()
    {
        Ok(response) => response,
        Err(_) => return Vec::new(),
    };
    let Ok(body) = response
        .body_mut()
        .with_config()
        .limit(1024 * 1024 + 1)
        .read_to_string()
    else {
        return Vec::new();
    };
    if body.len() > 1024 * 1024 {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Vec::new();
    };
    let Some(items) = value.get("items").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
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
    matches!(
        app_type.to_lowercase().as_str(),
        "game" | "application" | "demo"
    )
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
    let cache = shared().lock_recover();
    let entry = cache.fresh_typed(id, now_secs())?;
    if entry.app_type.is_empty() || !type_is_conclusive(&entry.app_type) {
        return None;
    }
    Some((entry.name.clone(), entry.app_type.clone()))
}

/// The subset of `ids` the shared cache knows to be real games
/// (see [`AppIdCache::game_ids`]). One lock for the whole list:
/// the farming fallback filters an account's entire owned set.
pub fn game_ids(ids: &[u32]) -> Vec<u32> {
    match shared().lock_some() {
        Some(cache) => cache.game_ids(ids, now_secs()),
        None => Vec::new(),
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
    match shared().lock_some() {
        Some(cache) => cache.name_matches(query, limit),
        None => Vec::new(),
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
        .filter(|(id, name)| name.to_lowercase().contains(&needle) || id.to_string().contains(raw))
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
    fn badge_polluted_names_are_cleaned() {
        let mut cache = AppIdCache::default();
        cache.note_name(
            1493640,
            "Banishers: Ghosts of New Eden\t\t\t\t&nbsp;",
            1_000,
        );
        assert_eq!(
            cache.fresh(1493640, 1_000).map(|e| e.name.as_str()),
            Some("Banishers: Ghosts of New Eden")
        );
        // An entity-only name never overwrites a real one.
        cache.note_name(1493640, "&nbsp;", 1_001);
        assert_eq!(
            cache.fresh(1493640, 1_001).map(|e| e.name.as_str()),
            Some("Banishers: Ghosts of New Eden")
        );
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
    fn pics_negative_cache_suppresses_refetch_for_a_day() {
        let mut cache = AppIdCache::default();
        cache.put_pics_negative(999, 1_000);
        assert!(cache.missing_or_stale(&[999], 1_000).is_empty());
        assert_eq!(
            cache.missing_or_stale(&[999], 1_000 + 24 * 3600 + 1),
            vec![999]
        );
        cache.put(999, "Game".into(), "Game".into(), 2_000);
        assert!(cache.missing_or_stale(&[999], 2_000).is_empty());
        assert_eq!(
            cache.fresh_typed(999, 2_000).map(|e| e.app_type.as_str()),
            Some("Game")
        );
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
    fn note_name_keeps_type_and_pics_stamp() {
        let mut cache = AppIdCache::default();
        cache.put(730, "Old Name".to_owned(), "Game".to_owned(), 100);
        cache.note_name(730, "New Name", 200);
        let entry = cache.fresh(730, 200).expect("entry");
        assert_eq!(entry.name, "New Name");
        assert_eq!(entry.app_type, "Game");
        // Audit-5: the badge name does not refresh the PICS
        // stamp, or typed entries would never go stale.
        assert_eq!(entry.fetched, 100);
        // A badge name for an unknown app creates a type-less entry.
        cache.note_name(570, "Dota 2", 200);
        assert_eq!(cache.fresh(570, 200).map(|e| e.app_type.as_str()), Some(""));
        // Empty names never overwrite.
        cache.note_name(730, "", 300);
        assert_eq!(
            cache.fresh(730, 300).map(|e| e.name.as_str()),
            Some("New Name")
        );
    }

    #[test]
    fn game_ids_keeps_only_fresh_games() {
        let mut cache = AppIdCache::default();
        cache.put(730, "Counter-Strike 2".to_owned(), "Game".to_owned(), 1_000);
        cache.put(570, "Dota 2".to_owned(), "game".to_owned(), 1_000);
        cache.put(
            844890,
            "Ishizuchi Starter Pack".to_owned(),
            "DLC".to_owned(),
            1_000,
        );
        cache.put(211, "Source SDK".to_owned(), "Tool".to_owned(), 1_000);
        cache.put(
            760,
            "Steam Screenshots".to_owned(),
            "Application".to_owned(),
            1_000,
        );
        // A name without a type (badge-noted only) settles nothing.
        cache.note_name(440, "Team Fortress 2", 1_000);
        assert_eq!(
            cache.game_ids(&[730, 570, 844890, 211, 760, 440, 999999], 2_000),
            vec![730, 570]
        );
        // Past the staleness window the same entries no longer count
        // as determined: the fallback must stay clean rather than
        // farm on month-old type data.
        assert!(cache
            .game_ids(&[730, 570], 1_001 + STALE_AFTER_SECS)
            .is_empty());
    }

    #[test]
    fn playable_types_are_games_applications_and_demos() {
        for ty in ["Game", "game", "Application", "Demo", "demo"] {
            assert!(is_playable_type(ty), "{ty} must be playable");
        }
        for ty in [
            "DLC",
            "dlc",
            "Video",
            "Tool",
            "Music",
            "advertising",
            "",
            "Hardware",
        ] {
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
        assert_eq!(
            owned_matches(&owned, "2676"),
            vec![(2676230, "FiveM".to_owned())]
        );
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
        assert_eq!(
            cache.name_matches("fivem", 10),
            vec![(2676230, "FiveM".to_owned())]
        );
        assert_eq!(
            cache.name_matches("FIVEM", 10),
            vec![(2676230, "FiveM".to_owned())]
        );
        assert!(cache.name_matches("", 10).is_empty());
        assert!(cache.name_matches("zelda", 10).is_empty());
        // Matching is by name only; playability is judged by the caller.
        assert_eq!(cache.name_matches("ishizuchi", 10).len(), 1);
    }

    #[test]
    fn merge_puts_owned_first_dedupes_excludes_and_caps() {
        let owned = vec![
            (730, "Counter-Strike 2".to_owned()),
            (570, "Dota 2".to_owned()),
        ];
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
            vec![
                (730, "Counter-Strike 2".to_owned()),
                (440, "Team Fortress 2".to_owned())
            ]
        );
        // The cap counts merged results, owned first.
        let merged = merge_picker_results(owned, catalog, &[], 2);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].0, 570);
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    #[test]
    fn trigram_name_matches_and_eviction() {
        let mut cache = AppIdCache::default();
        cache.put(1, "Portal Knights".into(), "Game".into(), 10);
        cache.put(2, "Portal 2".into(), "Game".into(), 10);
        cache.put(3, "Dota 2".into(), "Game".into(), 10);
        let hits = cache.name_matches("portal", 10);
        assert_eq!(hits.len(), 2);
        cache.note_name(2, "Renamed Game", 11);
        assert_eq!(cache.name_matches("portal", 10).len(), 1);
        assert_eq!(cache.name_matches("renamed", 10).len(), 1);
        for id in 100..(100 + MAX_APP_ID_ENTRIES as u32 + 5) {
            cache.put(id, format!("Game {id}"), "Game".into(), id as u64);
        }
        assert!(cache.len() <= MAX_APP_ID_ENTRIES);
        assert!(cache.fresh(100, 100).is_none(), "oldest evicted");
    }
}

#[cfg(test)]
mod audit5_tests {
    use super::*;

    #[test]
    fn unchanged_store_info_confirms_stale_entry() {
        // Audit-5 stale refetch: confirming identical store data
        // must move the stamp, else details polls refetch forever.
        let mut cache = AppIdCache::default();
        cache.put_store_info(730, "CS2".into(), "Game".into(), "img".into(), 1_000);
        let later = 1_000 + STALE_AFTER_SECS + 10;
        assert!(cache.fresh(730, later).is_none());
        cache.put_store_info(730, "CS2".into(), "Game".into(), "img".into(), later);
        assert!(cache.fresh(730, later).is_some());
        assert!(cache.missing_or_stale(&[730], later).is_empty());
    }

    #[test]
    fn badge_notes_do_not_keep_typed_entries_fresh_forever() {
        let mut cache = AppIdCache::default();
        cache.put(730, "CS2".into(), "Game".into(), 1_000);
        // Daily badge scrapes noting the same (or a new) name must
        // not defer the 30-day type refetch indefinitely.
        for day in 1..40u64 {
            cache.note_name(730, "CS2", 1_000 + day * 86_400);
        }
        assert_eq!(
            cache.missing_or_stale(&[730], 1_000 + 40 * 86_400),
            vec![730]
        );
    }

    #[test]
    fn far_future_stamp_is_stale_not_fresh_forever() {
        let mut cache = AppIdCache::default();
        cache.put(730, "CS2".into(), "Game".into(), 10_000_000_000);
        assert!(cache.fresh(730, 1_000).is_none());
        // Small clock skew still counts as fresh.
        cache.put(570, "Dota".into(), "Game".into(), 2_000);
        assert!(cache.fresh(570, 1_000).is_some());
    }

    #[test]
    fn audit6_entry_strings_are_capped_on_every_write_path() {
        let mut cache = AppIdCache::default();
        let huge_name = "é".repeat(10_000);
        cache.put(1, huge_name.clone(), "T".repeat(10_000), 1_000);
        let entry = cache.fresh(1, 1_000).unwrap();
        assert!(entry.name.len() <= MAX_APP_NAME_BYTES);
        assert!(entry.app_type.len() <= MAX_APP_TYPE_BYTES);
        cache.note_name(2, &huge_name, 1_000);
        assert!(cache.fresh(2, 1_000).unwrap().name.len() <= MAX_APP_NAME_BYTES);
        cache.put_store_info(
            3,
            huge_name,
            "Game".into(),
            "https://x/".to_owned() + &"a".repeat(10_000),
            1_000,
        );
        let entry = cache.fresh(3, 1_000).unwrap();
        assert!(entry.name.len() <= MAX_APP_NAME_BYTES);
        assert!(entry.image.len() <= MAX_APP_IMAGE_BYTES);
    }

    #[test]
    fn audit7_store_info_never_overwrites_pics_type() {
        // FiveM: PICS "Application" (playable), store
        // "advertising" (inconclusive). Artwork polls must not
        // flip the type, and a later PICS refetch must not need
        // to flip it back.
        let mut cache = AppIdCache::default();
        cache.put(2676230, "FiveM".into(), "Application".into(), 1_000);
        cache.put_store_info(
            2676230,
            "FiveM".into(),
            "advertising".into(),
            "https://cdn.example/header.jpg".into(),
            2_000,
        );
        let entry = cache.fresh(2676230, 2_000).unwrap();
        assert_eq!(entry.app_type, "Application");
        assert!(entry.type_from_pics);
        // Name/image/stamp from the store still land.
        assert_eq!(entry.image, "https://cdn.example/header.jpg");
        assert_eq!(entry.fetched, 2_000);
        // Repeated polls stay stable (no flip-flop).
        cache.put_store_info(
            2676230,
            "FiveM".into(),
            "advertising".into(),
            String::new(),
            3_000,
        );
        assert_eq!(cache.fresh(2676230, 3_000).unwrap().app_type, "Application");

        // A store-sourced type may still be refreshed by the
        // store, and a PICS fetch then takes over for good.
        cache.put_store_info(
            730,
            "CS2".into(),
            "advertising".into(),
            String::new(),
            1_000,
        );
        cache.put_store_info(730, "CS2".into(), "game".into(), String::new(), 2_000);
        assert_eq!(cache.fresh(730, 2_000).unwrap().app_type, "game");
        cache.put(730, "CS2".into(), "Game".into(), 3_000);
        cache.put_store_info(730, "CS2".into(), "dlc".into(), String::new(), 4_000);
        assert_eq!(cache.fresh(730, 4_000).unwrap().app_type, "Game");

        // Provenance survives a disk roundtrip; a legacy file
        // without it treats the recorded type as PICS-sourced.
        let path = std::env::temp_dir().join(format!(
            "xrf-appid-cache-audit7-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        std::fs::write(
            &path,
            r#"{"570": {"name": "Dota 2", "type": "Game", "fetched": 1000},
                "440": {"name": "TF2", "type": "advertising", "type_from_pics": false, "fetched": 1000}}"#,
        )
        .unwrap();
        let mut reloaded = AppIdCache::default();
        reloaded.set_path(path.clone());
        reloaded.put_store_info(570, "Dota 2".into(), "dlc".into(), String::new(), 2_000);
        assert_eq!(reloaded.fresh(570, 2_000).unwrap().app_type, "Game");
        reloaded.put_store_info(440, "TF2".into(), "game".into(), String::new(), 2_000);
        assert_eq!(reloaded.fresh(440, 2_000).unwrap().app_type, "game");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn audit8_partial_pics_and_store_polls_do_not_refresh_pics_type() {
        let mut cache = AppIdCache::default();
        cache.put(730, "CS2".into(), "Game".into(), 1_000);
        let later = 1_000 + STALE_AFTER_SECS + 1;
        // Partial PICS answer (empty type) confirms nothing.
        cache.put(730, "CS2".into(), String::new(), later);
        assert_eq!(cache.missing_or_stale(&[730], later), vec![730]);
        // Store artwork poll refreshes name/image freshness but
        // not the PICS type: the type still goes stale on its
        // own schedule and a PICS refetch is scheduled.
        cache.put_store_info(
            730,
            "CS2".into(),
            "game".into(),
            "https://example.invalid/x.jpg".into(),
            later,
        );
        assert!(cache.fresh(730, later).is_some(), "image stays fresh");
        assert_eq!(cache.missing_or_stale(&[730], later), vec![730]);
        assert!(cache.game_ids(&[730], later).is_empty());
        // A complete PICS answer re-stamps both.
        cache.put(730, "CS2".into(), "Game".into(), later);
        assert!(cache.missing_or_stale(&[730], later).is_empty());
        assert_eq!(cache.game_ids(&[730], later), vec![730]);
    }

    #[test]
    fn audit7_entity_decode_is_single_pass_numeric_and_named() {
        // Double-decode regression: a literal `&quot;` in the
        // title arrives as `&amp;quot;` and must stay `&quot;`.
        assert_eq!(decode_html_entities("&amp;quot;"), "&quot;");
        assert_eq!(decode_html_entities("&amp;amp;"), "&amp;");
        assert_eq!(decode_html_entities("&quot;Hi&quot;"), "\"Hi\"");
        assert_eq!(decode_html_entities("Tom &amp; Jerry"), "Tom & Jerry");
        // Numeric decimal + hex, named Latin-1/punctuation.
        assert_eq!(decode_html_entities("Pok&#233;mon"), "Pokémon");
        assert_eq!(decode_html_entities("Pok&#xE9;mon"), "Pokémon");
        assert_eq!(decode_html_entities("Pok&eacute;mon"), "Pokémon");
        assert_eq!(decode_html_entities("a&nbsp;b"), "a\u{a0}b");
        assert_eq!(decode_html_entities("it&#39;s &apos;ok&apos;"), "it's 'ok'");
        assert_eq!(decode_html_entities("5 &lt; 6 &gt; 4"), "5 < 6 > 4");
        // Unknown/malformed entities pass through literally.
        assert_eq!(decode_html_entities("&nosuchentity;"), "&nosuchentity;");
        assert_eq!(decode_html_entities("fish & chips"), "fish & chips");
        assert_eq!(decode_html_entities("&#0; &#xD800;"), "&#0; &#xD800;");
        // Audit-8: control / bidi-override entities stay literal,
        // and raw controls/bidi in a name are stripped by cleaning.
        assert_eq!(
            decode_html_entities("Evil&#x202e;Game&#1;"),
            "Evil&#x202e;Game&#1;"
        );
        assert_eq!(
            clean_app_name("Evil\u{202e}Game\u{1} Name"),
            "EvilGame Name"
        );
        assert_eq!(
            clean_app_name("Pok&eacute;mon&nbsp;&amp;&nbsp;Co"),
            "Pokémon & Co"
        );
    }
}
