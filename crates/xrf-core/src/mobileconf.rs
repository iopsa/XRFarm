//! Steam mobile confirmations (mobileconf) — the web protocol behind
//! ASF's `MobileAuthenticator.GetConfirmations` / `HandleConfirmations`
//! (execution-plan item 4).
//!
//! Requests are signed with [`crate::ma::generate_confirmation_hash`]
//! (tag `conf`); the confirmation list comes from
//! `GET /mobileconf/getlist`, decisions go to
//! `POST /mobileconf/multiajaxop`. This module owns the pure parts —
//! URL/parameter construction and response mapping into ASF's
//! `Confirmation` shape — the HTTP itself rides the bot's
//! [`asf_steam::web::WebSession`].

/// ASF's `MobileAuthenticator.Confirmation`, in the exact JSON shape
/// ASF's IPC returns (snake_case property names, string-encoded u64s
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

/// Query string for `GET /mobileconf/getlist` (ASF's parameter set:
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
        ("op".to_owned(), if accept { "allow".into() } else { "cancel".into() }),
    ];
    for conf in confirmations {
        params.push(("cid[]".to_owned(), conf.id.to_string()));
        params.push(("ck[]".to_owned(), conf.nonce.to_string()));
    }
    params
}

pub const MULTIAJAXOP_URL: &str = "https://steamcommunity.com/mobileconf/multiajaxop";

/// Parse a mobileconf getlist response into ASF confirmations.
/// Steam answers `{"success": true, "conf": [...]}`; a failure body
/// (bad hash, no authenticator, ...) yields `Err` with Steam's message
/// when present.
pub fn parse_getlist(body: &str) -> Result<Vec<Confirmation>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Invalid confirmations response: {e}"))?;
    if value.get("success").and_then(|v| v.as_bool()) != Some(true) {
        let message = value
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Steam refused the confirmations request.");
        return Err(message.to_owned());
    }
    let mut out = Vec::new();
    if let Some(list) = value.get("conf").and_then(|v| v.as_array()) {
        for item in list {
            let parse_u64 = |key: &str| -> u64 {
                match item.get(key) {
                    Some(serde_json::Value::String(s)) => s.parse().unwrap_or(0),
                    Some(serde_json::Value::Number(n)) => n.as_u64().unwrap_or(0),
                    _ => 0,
                }
            };
            out.push(Confirmation {
                id: parse_u64("id"),
                nonce: parse_u64("key"),
                creator_id: parse_u64("creator_id"),
                conf_type: item
                    .get("type")
                    .and_then(|v| v.as_i64())
                    .and_then(|v| i32::try_from(v).ok())
                    .unwrap_or(0),
                type_name: item
                    .get("type_name")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
            });
        }
    }
    Ok(out)
}

/// Parse a multiajaxop response: Steam answers `{"success": true}`.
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
