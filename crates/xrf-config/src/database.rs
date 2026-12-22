//! ASF database files (`ASF.db` and `<bot>.db`).
//!
//! ASF's `.db` files are JSON documents written by `GenericDatabase`
//! (`Storage/GenericDatabase.cs`): the serialized fields of
//! `GlobalDatabase` / `BotDatabase` plus a free-form `KeyValueJsonStorage`
//! object both share. This module mirrors those shapes — same JSON names
//! (including ASF's `Backing*`, `_CellID` and `_MobileAuthenticator`
//! renames), same value types — with `load`/`save` to disk.
//!
//! Like ASF, empty collections are meaningful state here; unlike ASF's
//! saving mode (which omits empty/default fields via `ShouldSerialize*`),
//! this module always writes the full shape, which ASF loads identically.
//!
//! `DateTime` values are carried as ISO 8601 strings, the exact form
//! System.Text.Json writes, and `Guid` as its string form (see crate docs).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::{ExtraFields, ProtocolTypes};

/// ASF's `Storage/PackageData.cs` — one entry of `GlobalDatabase.PackagesData`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PackageData {
    #[serde(rename = "AppIDs", skip_serializing_if = "Option::is_none")]
    pub app_ids: Option<BTreeSet<u32>>,
    #[serde(rename = "ChangeNumber")]
    pub change_number: u32,
    #[serde(
        rename = "OnlyAllowRunInCountries",
        skip_serializing_if = "Option::is_none"
    )]
    pub only_allow_run_in_countries: Option<BTreeSet<String>>,
    #[serde(
        rename = "ProhibitRunInCountries",
        skip_serializing_if = "Option::is_none"
    )]
    pub prohibit_run_in_countries: Option<BTreeSet<String>>,
    /// ASF `DateTime` — ISO 8601 string.
    #[serde(rename = "ValidUntil")]
    pub valid_until: String,
}

/// One endpoint of ASF's `InMemoryServerListProvider`
/// (`Steam/SteamKit2/ServerRecordEndPoint.cs`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerRecordEndPoint {
    #[serde(rename = "Host")]
    pub host: String,
    #[serde(rename = "Port")]
    pub port: u16,
    #[serde(rename = "ProtocolTypes")]
    pub protocol_types: ProtocolTypes,
}

/// ASF's `InMemoryServerListProvider`, stored inside `GlobalDatabase`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerListProvider {
    /// ASF `DateTime`; `None` stands for `DateTime.MinValue` (never refreshed).
    #[serde(
        rename = "LastServerListRefresh",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_server_list_refresh: Option<String>,
    #[serde(rename = "ServerRecords")]
    pub server_records: Vec<ServerRecordEndPoint>,
}

/// ASF's `MobileAuthenticator` as stored in `BotDatabase` under
/// `_MobileAuthenticator` — only its two serialized secrets; the TOTP logic
/// belongs to `asf-steam`. Placeholder values only, never log these.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MobileAuthenticatorData {
    #[serde(rename = "identity_secret")]
    pub identity_secret: String,
    #[serde(rename = "shared_secret")]
    pub shared_secret: String,
}

/// Shared load/save behaviour for the two database documents.
macro_rules! db_impl {
    ($type:ty) => {
        impl $type {
            pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
                serde_json::from_str(text)
            }

            pub fn to_json(&self) -> Result<String, serde_json::Error> {
                serde_json::to_string_pretty(self)
            }

            /// Load from `path`; a missing file yields a fresh default
            /// database, mirroring ASF's `CreateOrLoad`.
            pub fn load(path: &Path) -> std::io::Result<Self> {
                match crate::read_string_capped(path, crate::MAX_CONFIG_FILE_BYTES) {
                    Ok(text) => Self::from_json(&text)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
                    Err(e) => Err(e),
                }
            }

            pub fn save(&self, path: &Path) -> std::io::Result<()> {
                let text = self
                    .to_json()
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
                // Atomic (unique temp file + rename, see
                // crate::atomic_write): a crash mid-save must not
                // leave a torn database behind — a torn bot db
                // silently loses both the refresh token and the
                // stopped-by-user marker on the next load, and two
                // writers sharing one fixed temp path could tear
                // each other even without a crash.
                crate::atomic_write(path, &text)
            }

            /// ASF's `SaveToJsonStorage`: plugin key/value storage.
            pub fn save_to_json_storage(
                &mut self,
                key: impl Into<String>,
                value: serde_json::Value,
            ) {
                self.key_value_json_storage.insert(key.into(), value);
            }

            /// ASF's `LoadFromJsonStorage`; `None` when the key is absent
            /// (ASF returns a default `JsonElement`, which is null-like).
            pub fn load_from_json_storage(&self, key: &str) -> Option<&serde_json::Value> {
                self.key_value_json_storage.get(key)
            }

            /// ASF's `DeleteFromJsonStorage`.
            pub fn delete_from_json_storage(&mut self, key: &str) {
                self.key_value_json_storage.remove(key);
            }
        }
    };
}

/// ASF's `GlobalDatabase` — the `ASF.db` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GlobalDatabase {
    /// ASF `Guid` — string form; a fresh ASF database gets a random one.
    #[serde(rename = "Identifier", skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    #[serde(rename = "CachedBadBots")]
    pub cached_bad_bots: BTreeSet<u64>,
    #[serde(rename = "CardCountsPerGame")]
    pub card_counts_per_game: BTreeMap<u32, u8>,
    #[serde(rename = "_CellID")]
    pub cell_id: u32,
    #[serde(rename = "_LastChangeNumber")]
    pub last_change_number: u32,
    #[serde(rename = "ServerListProvider")]
    pub server_list_provider: ServerListProvider,
    #[serde(rename = "PackagesAccessTokens")]
    pub packages_access_tokens: BTreeMap<u32, u64>,
    #[serde(rename = "PackagesData")]
    pub packages_data: BTreeMap<u32, PackageData>,
    /// From ASF's `GenericDatabase` base class.
    #[serde(rename = "KeyValueJsonStorage")]
    pub key_value_json_storage: BTreeMap<String, serde_json::Value>,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

db_impl!(GlobalDatabase);

/// ASF's `BotDatabase` — the `<bot>.db` file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BotDatabase {
    #[serde(rename = "BackingTradeRestrictionsAcknowledged")]
    pub trade_restrictions_acknowledged: bool,
    /// Session secret — placeholder values only, never log.
    #[serde(rename = "BackingAccessToken", skip_serializing_if = "Option::is_none")]
    pub access_token: Option<String>,
    #[serde(
        rename = "CachedSteamParentalCode",
        skip_serializing_if = "Option::is_none"
    )]
    pub cached_steam_parental_code: Option<String>,
    #[serde(rename = "ExtraStorePackages")]
    pub extra_store_packages: BTreeSet<u32>,
    /// ASF `DateTime`; `None` stands for `DateTime.MinValue`.
    #[serde(
        rename = "BackingExtraStorePackagesRefreshedAt",
        skip_serializing_if = "Option::is_none"
    )]
    pub extra_store_packages_refreshed_at: Option<String>,
    #[serde(rename = "FarmingBlacklistAppIDs")]
    pub farming_blacklist_app_ids: BTreeSet<u32>,
    #[serde(rename = "FarmingPriorityQueueAppIDs")]
    pub farming_priority_queue_app_ids: BTreeSet<u32>,
    /// AppID → ASF `DateTime` (ISO 8601 string) until which it is ignored.
    #[serde(rename = "FarmingRiskyIgnoredAppIDs")]
    pub farming_risky_ignored_app_ids: BTreeMap<u32, String>,
    #[serde(rename = "FarmingRiskyPrioritizedAppIDs")]
    pub farming_risky_prioritized_app_ids: BTreeSet<u32>,
    /// ASF's `OrderedDictionary<string, string>` of CD keys awaiting
    /// background redemption: product key → game name, in insertion order.
    #[serde(
        rename = "GamesToRedeemInBackground",
        serialize_with = "serialize_ordered_pairs",
        deserialize_with = "deserialize_ordered_pairs"
    )]
    pub games_to_redeem_in_background: Vec<(String, String)>,
    #[serde(rename = "MatchActivelyBlacklistAppIDs")]
    pub match_actively_blacklist_app_ids: BTreeSet<u32>,
    #[serde(
        rename = "_MobileAuthenticator",
        skip_serializing_if = "Option::is_none"
    )]
    pub mobile_authenticator: Option<MobileAuthenticatorData>,
    /// Session secret — placeholder values only, never log.
    #[serde(
        rename = "BackingRefreshToken",
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_token: Option<String>,
    /// Session secret — placeholder values only, never log.
    #[serde(
        rename = "BackingSteamGuardData",
        skip_serializing_if = "Option::is_none"
    )]
    pub steam_guard_data: Option<String>,
    /// XinuRustyFarm extension (not an ASF field): the account name
    /// the stored refresh token was issued to. A token is only
    /// presented when the bot config still names this account —
    /// without the binding, editing SteamLogin left the old
    /// account's token in place and the bot kept farming as the old
    /// account. Absent on databases written before the binding
    /// existed; those tokens bind on their next successful logon.
    #[serde(
        rename = "RefreshTokenAccount",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_token_account: Option<String>,
    /// XinuRustyFarm extension: SteamID the stored refresh token
    /// was issued to (its JWT `sub`). Verified before the token
    /// is presented and after logon; absent on older databases,
    /// bound on the next successful logon.
    #[serde(
        rename = "RefreshTokenSteamID",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub refresh_token_steam_id: Option<u64>,
    /// XinuRustyFarm extension (not an ASF field; ASF ignores the
    /// unknown property when loading): set when the user stops this
    /// bot explicitly. A marked bot must not auto-start — not on
    /// process start, not on background starts — until an explicit
    /// Start clears the marker (user decision, 2026-12-06; a
    /// deliberate deviation from ASF, where Stop is runtime-only).
    /// Omitted from the file while `false`, so unmarked databases
    /// keep ASF's exact shape.
    #[serde(rename = "StoppedByUser", default, skip_serializing_if = "is_false")]
    pub stopped_by_user: bool,
    #[serde(rename = "TradingBlacklistSteamIDs")]
    pub trading_blacklist_steam_ids: BTreeSet<u64>,
    /// From ASF's `GenericDatabase` base class.
    #[serde(rename = "KeyValueJsonStorage")]
    pub key_value_json_storage: BTreeMap<String, serde_json::Value>,
    #[serde(flatten)]
    pub extra: ExtraFields,
}

db_impl!(BotDatabase);

/// For `skip_serializing_if` on bool fields that only serialize when set.
fn is_false(value: &bool) -> bool {
    !*value
}

/// Serialize an insertion-ordered pair list as a JSON object (ASF's
/// `OrderedDictionary` shape).
fn serialize_ordered_pairs<S>(pairs: &[(String, String)], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_map(pairs.iter().map(|(k, v)| (k, v)))
}

/// Deserialize a JSON object into an insertion-ordered pair list.
fn deserialize_ordered_pairs<'de, D>(deserializer: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OrderedPairsVisitor;

    impl<'de> serde::de::Visitor<'de> for OrderedPairsVisitor {
        type Value = Vec<(String, String)>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a JSON object of string -> string")
        }

        fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut pairs = Vec::with_capacity(access.size_hint().unwrap_or(0));
            while let Some((key, value)) = access.next_entry::<String, String>()? {
                pairs.push((key, value));
            }
            Ok(pairs)
        }
    }

    deserializer.deserialize_map(OrderedPairsVisitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ASF.db` in the shape ASF writes it (placeholder values only).
    const GLOBAL_DB_JSON: &str = r#"{
        "Identifier": "12345678-1234-1234-1234-123456789abc",
        "CachedBadBots": [76561197960265728],
        "CardCountsPerGame": { "730": 5, "570": 12 },
        "_CellID": 42,
        "_LastChangeNumber": 123456,
        "ServerListProvider": {
            "LastServerListRefresh": "2026-12-01T10:15:30.0000000Z",
            "ServerRecords": [
                { "Host": "cmp1.example.steamserver.net", "Port": 27017, "ProtocolTypes": 1 },
                { "Host": "cmp2.example.steamserver.net", "Port": 443, "ProtocolTypes": 4 }
            ]
        },
        "PackagesAccessTokens": { "12345": 9876543210 },
        "PackagesData": {
            "12345": {
                "AppIDs": [730, 570],
                "ChangeNumber": 777,
                "ValidUntil": "2027-01-01T00:00:00.0000000Z"
            }
        },
        "KeyValueJsonStorage": { "ExamplePlugin.Key": { "Nested": true } }
    }"#;

    #[test]
    fn global_database_round_trip() {
        let db = GlobalDatabase::from_json(GLOBAL_DB_JSON).unwrap();
        assert_eq!(
            db.identifier.as_deref(),
            Some("12345678-1234-1234-1234-123456789abc")
        );
        assert_eq!(db.cell_id, 42);
        assert_eq!(db.last_change_number, 123456);
        assert_eq!(db.card_counts_per_game.get(&730), Some(&5));
        assert_eq!(db.packages_access_tokens.get(&12345), Some(&9876543210));
        let package = &db.packages_data[&12345];
        assert_eq!(package.change_number, 777);
        assert_eq!(package.app_ids, Some(BTreeSet::from([570, 730])));
        assert_eq!(db.server_list_provider.server_records.len(), 2);
        assert_eq!(
            db.server_list_provider.server_records[1].protocol_types,
            crate::protocol_types::WEB_SOCKET
        );
        assert_eq!(
            db.load_from_json_storage("ExamplePlugin.Key"),
            Some(&serde_json::json!({ "Nested": true }))
        );

        let text = db.to_json().unwrap();
        for name in [
            "\"_CellID\": 42",
            "\"_LastChangeNumber\": 123456",
            "\"KeyValueJsonStorage\"",
        ] {
            assert!(text.contains(name), "missing {name} in:\n{text}");
        }
        let db2 = GlobalDatabase::from_json(&text).unwrap();
        assert_eq!(db, db2);
    }

    /// `<bot>.db` in the shape ASF writes it (placeholder secrets only).
    const BOT_DB_JSON: &str = r#"{
        "BackingTradeRestrictionsAcknowledged": true,
        "BackingAccessToken": "placeholder-access-token",
        "CachedSteamParentalCode": "0000",
        "ExtraStorePackages": [440],
        "BackingExtraStorePackagesRefreshedAt": "2026-12-01T10:15:30.0000000Z",
        "FarmingBlacklistAppIDs": [10],
        "FarmingPriorityQueueAppIDs": [730, 570],
        "FarmingRiskyIgnoredAppIDs": { "620": "2027-01-01T00:00:00.0000000Z" },
        "FarmingRiskyPrioritizedAppIDs": [620],
        "GamesToRedeemInBackground": {
            "AAAAA-BBBBB-CCCCC": "Example Game",
            "DDDDD-EEEEE-FFFFF": "Another Game"
        },
        "MatchActivelyBlacklistAppIDs": [20],
        "_MobileAuthenticator": {
            "identity_secret": "placeholder-identity-secret",
            "shared_secret": "placeholder-shared-secret"
        },
        "BackingRefreshToken": "placeholder-refresh-token",
        "BackingSteamGuardData": "placeholder-guard-data",
        "TradingBlacklistSteamIDs": [76561197960265728]
    }"#;

    #[test]
    fn bot_database_round_trip() {
        let db = BotDatabase::from_json(BOT_DB_JSON).unwrap();
        assert!(db.trade_restrictions_acknowledged);
        assert_eq!(db.access_token.as_deref(), Some("placeholder-access-token"));
        // Insertion order of the ordered dictionary must survive.
        assert_eq!(
            db.games_to_redeem_in_background,
            vec![
                ("AAAAA-BBBBB-CCCCC".to_owned(), "Example Game".to_owned()),
                ("DDDDD-EEEEE-FFFFF".to_owned(), "Another Game".to_owned()),
            ]
        );
        let ma = db.mobile_authenticator.as_ref().unwrap();
        assert_eq!(ma.shared_secret, "placeholder-shared-secret");
        assert_eq!(
            db.farming_risky_ignored_app_ids
                .get(&620)
                .map(String::as_str),
            Some("2027-01-01T00:00:00.0000000Z")
        );

        let text = db.to_json().unwrap();
        for name in [
            "\"BackingAccessToken\"",
            "\"_MobileAuthenticator\"",
            "\"identity_secret\"",
            "\"GamesToRedeemInBackground\"",
        ] {
            assert!(text.contains(name), "missing {name} in:\n{text}");
        }
        // Order is preserved in the written object too.
        let first = text.find("AAAAA-BBBBB-CCCCC").unwrap();
        let second = text.find("DDDDD-EEEEE-FFFFF").unwrap();
        assert!(first < second);
        let db2 = BotDatabase::from_json(&text).unwrap();
        assert_eq!(db, db2);
    }

    #[test]
    fn empty_databases_use_xrf_defaults() {
        let global = GlobalDatabase::from_json("{}").unwrap();
        assert_eq!(global, GlobalDatabase::default());
        assert_eq!(global.cell_id, 0);
        assert!(global.packages_data.is_empty());

        let bot = BotDatabase::from_json("{}").unwrap();
        assert_eq!(bot, BotDatabase::default());
        assert!(!bot.trade_restrictions_acknowledged);
        assert!(bot.mobile_authenticator.is_none());
        assert!(bot.games_to_redeem_in_background.is_empty());
    }

    #[test]
    fn stopped_by_user_marker_round_trip() {
        // Absent from the file → false, and an unmarked database keeps
        // ASF's exact shape (the field is not written at all).
        let db = BotDatabase::from_json("{}").unwrap();
        assert!(!db.stopped_by_user);
        assert!(!db.to_json().unwrap().contains("StoppedByUser"));

        // Marked → survives a serialize/parse round trip.
        let db = BotDatabase::from_json(r#"{ "StoppedByUser": true }"#).unwrap();
        assert!(db.stopped_by_user);
        let text = db.to_json().unwrap();
        assert!(
            text.contains("\"StoppedByUser\": true"),
            "missing marker in:\n{text}"
        );
        assert_eq!(BotDatabase::from_json(&text).unwrap(), db);
    }

    #[test]
    fn json_storage_helpers() {
        let mut db = BotDatabase::default();
        assert!(db.load_from_json_storage("k").is_none());
        db.save_to_json_storage("k", serde_json::json!([1, 2]));
        assert_eq!(
            db.load_from_json_storage("k"),
            Some(&serde_json::json!([1, 2]))
        );
        db.delete_from_json_storage("k");
        assert!(db.load_from_json_storage("k").is_none());
    }

    #[test]
    fn database_load_save_to_disk() {
        let dir = std::env::temp_dir().join(format!("xrf-config-db-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // Missing file → fresh default database, like ASF's CreateOrLoad.
        let global_path = dir.join("XRF.db");
        let mut global = GlobalDatabase::load(&global_path).unwrap();
        assert_eq!(global, GlobalDatabase::default());
        global.cell_id = 7;
        global.save(&global_path).unwrap();
        assert_eq!(GlobalDatabase::load(&global_path).unwrap().cell_id, 7);

        let bot_path = dir.join("example_bot.db");
        let mut bot = BotDatabase::load(&bot_path).unwrap();
        bot.farming_blacklist_app_ids.insert(730);
        bot.save(&bot_path).unwrap();
        let loaded = BotDatabase::load(&bot_path).unwrap();
        assert_eq!(loaded, bot);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
