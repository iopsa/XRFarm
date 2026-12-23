//! Steam mobile confirmations (mobileconf) — the web protocol behind
//! `MobileAuthenticator.GetConfirmations` / `HandleConfirmations`
//! (execution-plan item 4).
//!
//! Requests are signed with [`crate::ma::generate_confirmation_hash`]
//! (tag `conf`); the confirmation list comes from
//! `GET /mobileconf/getlist`, decisions go to
//! `POST /mobileconf/multiajaxop`. This module owns the pure parts —
//! URL/parameter construction and response mapping into the reference's
//! `Confirmation` shape — the HTTP itself rides the bot's
//! [`xrf_steam::web::WebSession`].

/// `MobileAuthenticator.Confirmation`, in the exact JSON shape the
/// IPC returns (snake_case property names, string-encoded u64s
/// deserialize to numbers in the swagger schema).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    pub id: u64,
    pub nonce: u64,
    pub creator_id: u64,
    pub conf_type: i32,
    pub type_name: Option<String>,
}

impl Confirmation {
    pub fn to_xrf_json(&self) -> serde_json::Value {
        serde_json::json!({
            "type": self.conf_type,
            "type_name": self.type_name,
            "creator_id": self.creator_id,
            "id": self.id,
            "nonce": self.nonce,
        })
    }
}

/// Query string for `GET /mobileconf/getlist` (the reference's parameter set:
/// p=device, a=steamID, k=confirmation hash, t=time, m=react, tag=conf).
pub fn getlist_url(device_id: &str, steam_id: u64, hash: &str, time: u64) -> String {
    format!(
        "https://steamcommunity.com/mobileconf/getlist?p={}&a={}&k={}&t={}&m=react&tag=conf",
        url_encode(device_id),
        steam_id,
        url_encode(hash),
        time
    )
}

/// Form parameters for `POST /mobileconf/multiajaxop` handling the
/// given confirmations with one operation (`allow` / `cancel`).
pub fn multiajaxop_params(
    device_id: &str,
    steam_id: u64,
    hash: &str,
    time: u64,
    accept: bool,
    confirmations: &[Confirmation],
) -> Vec<(String, String)> {
    let mut params = vec![
        ("p".to_owned(), device_id.to_owned()),
        ("a".to_owned(), steam_id.to_string()),
        ("k".to_owned(), hash.to_owned()),
        ("t".to_owned(), time.to_string()),
        ("m".to_owned(), "react".to_owned()),
        ("tag".to_owned(), "conf".to_owned()),
        (
            "op".to_owned(),
            if accept {
                "allow".into()
            } else {
                "cancel".into()
            },
        ),
    ];
    for conf in confirmations {
        params.push(("cid[]".to_owned(), conf.id.to_string()));
        params.push(("ck[]".to_owned(), conf.nonce.to_string()));
    }
    params
}

pub const MULTIAJAXOP_URL: &str = "https://steamcommunity.com/mobileconf/multiajaxop";

/// Requested creator IDs with no selected confirmation, deduped in
/// request order. A non-empty result means handling only the
/// selected subset would be a partial success: callers must not
/// report the whole request handled (or submit the subset and
/// strand the rest behind an error the retry cannot distinguish).
pub fn missing_creator_ids(requested: &[u64], selected: &[Confirmation]) -> Vec<u64> {
    let mut missing: Vec<u64> = Vec::new();
    for id in requested {
        if !selected.iter().any(|c| c.creator_id == *id) && !missing.contains(id) {
            missing.push(*id);
        }
    }
    missing
}

/// Parse a mobileconf getlist response into confirmations.
/// Steam answers `{"success": true, "conf": [...]}`; a failure body
/// (bad hash, no authenticator, ...) yields `Err` with Steam's message
/// when present.
///
/// Fully fail-closed: anything malformed — a missing/non-array
/// `conf`, a non-object entry, an unparseable or zero `id`/`key`, a
/// missing `type`, duplicate ids — is an `Err`, never a silently
/// shortened or zero-filled list. Confirmations move trades and
/// market listings; acting on a half-parsed entry (id 0, type 0)
/// could accept/decline the wrong thing or report success for a
/// decision Steam never received, so one bad entry poisons the
/// whole response and the caller handles nothing.
pub fn parse_getlist(body: &str) -> Result<Vec<Confirmation>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid confirmations response: {e}"))?;
    let Some(obj) = value.as_object() else {
        return Err("Invalid confirmations response: not an object.".into());
    };
    if obj.get("success").and_then(|v| v.as_bool()) != Some(true) {
        let message = obj
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Steam refused the confirmations request.");
        return Err(message.to_owned());
    }
    let Some(list) = obj.get("conf").and_then(|v| v.as_array()) else {
        return Err("Invalid confirmations response: missing conf list.".into());
    };
    let mut out = Vec::with_capacity(list.len());
    let mut seen_ids = std::collections::BTreeSet::new();
    for item in list {
        let Some(item) = item.as_object() else {
            return Err("Invalid confirmations response: entry is not an object.".into());
        };
        // Steam sends the u64s as strings; numbers are accepted too,
        // but anything else (missing, float, negative, non-numeric
        // string) is malformed rather than a default 0.
        let parse_u64 = |key: &str| -> Result<u64, String> {
            match item.get(key) {
                Some(serde_json::Value::String(s)) => s
                    .parse::<u64>()
                    .map_err(|_| format!("Invalid confirmations response: bad {key}.")),
                Some(serde_json::Value::Number(n)) => n
                    .as_u64()
                    .ok_or_else(|| format!("Invalid confirmations response: bad {key}.")),
                _ => Err(format!("Invalid confirmations response: missing {key}.")),
            }
        };
        let id = parse_u64("id")?;
        let nonce = parse_u64("key")?;
        if id == 0 || nonce == 0 {
            return Err("Invalid confirmations response: zero id/key.".into());
        }
        if !seen_ids.insert(id) {
            return Err("Invalid confirmations response: duplicate id.".into());
        }
        let conf_type = item
            .get("type")
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| "Invalid confirmations response: bad type.".to_owned())?;
        let type_name = match item.get("type_name") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err("Invalid confirmations response: bad type_name.".into());
            }
        };
        out.push(Confirmation {
            id,
            nonce,
            creator_id: parse_u64("creator_id")?,
            conf_type,
            type_name,
        });
    }
    Ok(out)
}

/// Parse a multiajaxop response: Steam answers `{"success": true}`.
/// Fail-closed like [`parse_getlist`]: only an explicit boolean
/// `true` counts as handled.
pub fn parse_multiajaxop(body: &str) -> Result<(), String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid confirmation response: {e}"))?;
    if value.get("success").and_then(|v| v.as_bool()) == Some(true) {
        Ok(())
    } else {
        let message = value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Steam refused to handle the confirmations.");
        Err(message.to_owned())
    }
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_getlist_into_xrf_shape() {
        let body = r#"{"success": true, "conf": [
            {"id": "12345678901", "key": "987654321", "title": "Trade with x",
             "type": 2, "type_name": "Trade", "creator_id": "555444333"}
        ]}"#;
        let confs = parse_getlist(body).unwrap();
        assert_eq!(confs.len(), 1);
        let c = &confs[0];
        assert_eq!(c.id, 12345678901);
        assert_eq!(c.nonce, 987654321);
        assert_eq!(c.creator_id, 555444333);
        assert_eq!(c.conf_type, 2);
        let json = c.to_xrf_json();
        assert_eq!(json["type"], 2);
        assert_eq!(json["id"], 12345678901u64);
        assert_eq!(json["nonce"], 987654321u64);
    }

    #[test]
    fn getlist_failure_carries_steam_message() {
        let err = parse_getlist(r#"{"success": false, "message": "Invalid authentication key"}"#)
            .unwrap_err();
        assert_eq!(err, "Invalid authentication key");
    }

    #[test]
    fn getlist_malformed_entries_fail_closed() {
        // Every one of these used to parse into a (possibly empty or
        // zero-filled) list the caller would then act on.
        for body in [
            r#"{"success": true}"#,               // no conf
            r#"{"success": true, "conf": {}}"#,   // conf not a list
            r#"{"success": true, "conf": [42]}"#, // entry not object
            r#"{"success": true, "conf": [{"key": "2", "type": 2, "creator_id": "3"}]}"#, // no id
            r#"{"success": true, "conf": [{"id": "0", "key": "2", "type": 2, "creator_id": "3"}]}"#,
            r#"{"success": true, "conf": [{"id": "1", "key": "0", "type": 2, "creator_id": "3"}]}"#,
            r#"{"success": true, "conf": [{"id": "x", "key": "2", "type": 2, "creator_id": "3"}]}"#,
            r#"{"success": true, "conf": [{"id": 1.5, "key": "2", "type": 2, "creator_id": "3"}]}"#,
            r#"{"success": true, "conf": [{"id": "1", "key": "2", "creator_id": "3"}]}"#, // no type
            r#"{"success": true, "conf": [{"id": "1", "key": "2", "type": 2}]}"#, // no creator
            r#"{"success": true, "conf": [
                {"id": "1", "key": "2", "type": 2, "creator_id": "3"},
                {"id": "1", "key": "4", "type": 2, "creator_id": "5"}]}"#, // duplicate id
            r#"{"conf": []}"#,                                                    // no success flag
            r#"[]"#,
        ] {
            assert!(parse_getlist(body).is_err(), "{body}");
        }
        // A genuinely empty list is fine.
        assert_eq!(
            parse_getlist(r#"{"success": true, "conf": []}"#)
                .unwrap()
                .len(),
            0
        );
        // multiajaxop: only explicit true is success.
        assert!(parse_multiajaxop(r#"{"success": true}"#).is_ok());
        assert!(parse_multiajaxop(r#"{"success": "true"}"#).is_err());
        assert!(parse_multiajaxop(r#"{}"#).is_err());
    }

    #[test]
    fn missing_creator_ids_detects_partial_selection() {
        let conf = |creator_id| Confirmation {
            id: creator_id + 100,
            nonce: 1,
            creator_id,
            conf_type: 2,
            type_name: None,
        };
        // All requested creators present (duplicates in the
        // request do not need duplicate confirmations).
        assert!(missing_creator_ids(&[3, 3, 4], &[conf(4), conf(3)]).is_empty());
        // A subset is partial, never full success.
        assert_eq!(missing_creator_ids(&[3, 4, 4, 5], &[conf(4)]), vec![3, 5]);
        assert_eq!(missing_creator_ids(&[3], &[]), vec![3]);
        assert!(missing_creator_ids(&[], &[conf(3)]).is_empty());
    }

    #[test]
    fn multiajaxop_params_carry_pairs() {
        let confs = vec![Confirmation {
            id: 1,
            nonce: 2,
            creator_id: 3,
            conf_type: 2,
            type_name: None,
        }];
        let params = multiajaxop_params("android:xyz", 7656, "hash", 100, true, &confs);
        assert!(params.contains(&("op".into(), "allow".into())));
        assert!(params.contains(&("cid[]".into(), "1".into())));
        assert!(params.contains(&("ck[]".into(), "2".into())));
        assert!(getlist_url("android:x y", 1, "a+b=", 2).contains("p=android%3Ax%20y"));
    }
}
