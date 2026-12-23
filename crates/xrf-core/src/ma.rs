//! Faithful port of the pure cryptography in the reference's
//! `Steam/Security/MobileAuthenticator.cs`:
//! [`generate_token_for_time`] (the Steam Guard 5-character code) and
//! [`generate_confirmation_hash`] (the base64 HMAC used for mobile
//! confirmations).
//!
//! The reference's versions are instance methods that additionally require a live
//! `Bot` (for logging and, elsewhere in the class, for Steam time sync and
//! web requests). The computation itself is pure, so here the secrets and
//! the time are explicit parameters and an invalid secret yields `None`
//! where the reference logs an error and returns `null`. The reference throws
//! `ArgumentOutOfRangeException` for `time == 0`; this port returns
//! `None` instead (audit-7): callers derive the time from the
//! system clock with an epoch fallback, so a clock set before
//! 1970 fed 0 straight into a panic in the request task.
//!
//! Not ported (needs live state): `GenerateToken` (fetches Steam server
//! time), `GetSteamTime`, `GetConfirmations`, `HandleConfirmations`,
//! `ResolveDeviceID`, and the confirmations rate limiter — all of them talk
//! to Steam through the bot's web handler.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use hmac::{Hmac, Mac};
use sha1::Sha1;

type HmacSha1 = Hmac<Sha1>;

/// The reference's `MobileAuthenticator.CodeDigits`.
pub const CODE_DIGITS: usize = 5;
/// The reference's `MobileAuthenticator.CodeInterval` (seconds).
pub const CODE_INTERVAL: u64 = 30;
/// The reference's `CodeCharacters`, in order:
/// `23456789BCDFGHJKMNPQRTVWXY` (26 symbols).
pub const CODE_CHARACTERS: &[u8; 26] = b"23456789BCDFGHJKMNPQRTVWXY";

/// The reference decodes secrets into a fixed 32-byte buffer, so a secret decoding to
/// more than 32 bytes is invalid there; the same limit is enforced here.
const MAX_SECRET_BYTES: usize = 32;

fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = HmacSha1::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(data);
    let bytes = mac.finalize().into_bytes();
    let mut out = [0u8; 20];
    out.copy_from_slice(&bytes);
    out
}

/// The reference's decode path: strict base64 first, then the relaxed fallback
/// (`TryFromBase64StringRelaxed`) for non-canonical secrets whose final
/// group carries non-zero discarded bits.
fn decode_secret(secret: &str) -> Option<Vec<u8>> {
    if let Ok(bytes) = BASE64.decode(secret) {
        if bytes.len() <= MAX_SECRET_BYTES {
            return Some(bytes);
        }
        // The reference's strict decode into the 32-byte buffer would have failed too.
    }

    decode_secret_relaxed(secret)
}

/// Port of the reference's `TryFromBase64StringRelaxed`: validate the padding shape,
/// decode with `=` replaced by `A`, then keep only the bytes the unpadded
/// length actually encodes.
fn decode_secret_relaxed(input: &str) -> Option<Vec<u8>> {
    let input = input.as_bytes();
    let trimmed_len = input.iter().rposition(|&b| b != b'=').map_or(0, |i| i + 1);
    let padding_len = input.len() - trimmed_len;
    let first_padding = input.iter().position(|&b| b == b'=');

    if input.is_empty()
        || (input.len() % 4 != 0)
        || (padding_len > 2)
        || (trimmed_len % 4 == 1)
        || first_padding.is_some_and(|pos| pos != trimmed_len)
    {
        return None;
    }

    let required_bytes = ((trimmed_len / 4) * 3) + (((trimmed_len % 4) * 6) / 8);

    if required_bytes > MAX_SECRET_BYTES {
        return None;
    }

    let replaced: Vec<u8> = input
        .iter()
        .map(|&b| if b == b'=' { b'A' } else { b })
        .collect();

    let mut decoded = BASE64.decode(replaced).ok()?;
    decoded.truncate(required_bytes);

    if decoded.len() == required_bytes {
        Some(decoded)
    } else {
        None
    }
}

/// The reference's `GenerateTokenForTime(time)`: the 5-character Steam Guard code for
/// the given Unix time, from the base64 `shared_secret`.
///
/// HMAC-SHA1 over the big-endian `time / 30` counter, dynamic truncation
/// (offset = low nibble of the last hash byte), then 5 symbols drawn from
/// [`CODE_CHARACTERS`] by repeated modulo/division — exactly Steam's
/// algorithm as the reference implements it.
pub fn generate_token_for_time(shared_secret: &str, time: u64) -> Option<String> {
    if time == 0 {
        // The reference throws ArgumentOutOfRangeException here; None is
        // this port's error channel (see module docs).
        return None;
    }

    let secret = decode_secret(shared_secret)?;

    let time_array = ((time / CODE_INTERVAL) as i64).to_be_bytes();
    let hash = hmac_sha1(&secret, &time_array);

    // The last 4 bits of the mac say where the code starts.
    let start = (hash[hash.len() - 1] & 0x0f) as usize;

    // Extract those 4 bytes and build the alphanumeric code.
    let mut full_code = u32::from_be_bytes([
        hash[start],
        hash[start + 1],
        hash[start + 2],
        hash[start + 3],
    ]) & 0x7fff_ffff;

    let mut code = String::with_capacity(CODE_DIGITS);
    for _ in 0..CODE_DIGITS {
        code.push(CODE_CHARACTERS[(full_code % CODE_CHARACTERS.len() as u32) as usize] as char);
        full_code /= CODE_CHARACTERS.len() as u32;
    }

    Some(code)
}

/// The reference's `GenerateConfirmationHash(time, tag)`: base64 of HMAC-SHA1 (keyed
/// with the base64 `identity_secret`) over the big-endian time followed by
/// the UTF-8 tag, the tag truncated to at most 32 characters as in the reference.
/// A missing/empty tag hashes the time alone.
pub fn generate_confirmation_hash(
    identity_secret: &str,
    time: u64,
    tag: Option<&str>,
) -> Option<String> {
    if time == 0 {
        // The reference throws ArgumentOutOfRangeException here; None is
        // this port's error channel (see module docs).
        return None;
    }

    let secret = decode_secret(identity_secret)?;

    let mut buffer = Vec::with_capacity(8 + 32);
    buffer.extend_from_slice(&time.to_be_bytes());

    if let Some(tag) = tag {
        if !tag.is_empty() {
            // The reference: (byte) Math.Min(32, tag.Length), taken over the char span.
            let truncated: String = tag.chars().take(32).collect();
            buffer.extend_from_slice(truncated.as_bytes());
        }
    }

    let hash = hmac_sha1(&secret, &buffer);

    Some(BASE64.encode(hash))
}

#[cfg(test)]
mod tests {
    //! Ported 1:1 from `MobileAuthenticator.cs`
    //! (the `[DataRow]` vectors of both test methods).
    use super::*;

    // GenerateTokenForTime rows: (shared_secret, time, expected code)
    #[test]
    fn generate_token_for_time_vectors() {
        let cases: [(&str, u64, &str); 2] = [
            ("KDHC3rsY8+CmiswnXJcE5e5dRfd=", 1337, "47J4D"),
            ("KDHC3rsY8+CmiswnXJcE5e5dRfd=", 1_723_332_288, "JQ3HQ"),
        ];

        for (secret, time, expected) in cases {
            assert_eq!(
                generate_token_for_time(secret, time).as_deref(),
                Some(expected),
                "secret={secret} time={time}"
            );
        }
    }

    // GenerateConfirmationHash rows: (identity_secret, time, expected, tag)
    #[test]
    fn generate_confirmation_hash_vectors() {
        let cases: [(&str, u64, &str, Option<&str>); 4] = [
            (
                "qrg+wW8/u/TDt2i/+FQuPhuVrmY=",
                1337,
                "QFo72j9TnG+uRXe9EIJs4zyBPo0=",
                None,
            ),
            (
                "qrg+wW8/u/TDt2i/+FQuPhuVrmY=",
                1337,
                "mYbCKs8ZvsVN2odCMxpvidrIu1c=",
                Some("conf"),
            ),
            (
                "qrg+wW8/u/TDt2i/+FQuPhuVrmY=",
                1_723_332_288,
                "hiEx+JBqJqFJnSSL+dEthPHOmsc=",
                None,
            ),
            (
                "qrg+wW8/u/TDt2i/+FQuPhuVrmY=",
                1_723_332_288,
                "hpZUxyNgwBvtKPROvedjuvVPQiE=",
                Some("conf"),
            ),
        ];

        for (secret, time, expected, tag) in cases {
            assert_eq!(
                generate_confirmation_hash(secret, time, tag).as_deref(),
                Some(expected),
                "secret={secret} time={time} tag={tag:?}"
            );
        }
    }

    #[test]
    fn audit7_time_zero_is_none_not_a_panic() {
        // A system clock before the epoch makes callers feed 0;
        // that must be an honest error, never a request-task panic.
        assert_eq!(
            generate_token_for_time("KDHC3rsY8+CmiswnXJcE5e5dRfd=", 0),
            None
        );
        assert_eq!(
            generate_confirmation_hash("qrg+wW8/u/TDt2i/+FQuPhuVrmY=", 0, Some("conf")),
            None
        );
    }

    #[test]
    fn invalid_secret_yields_none_like_xrf_null() {
        assert_eq!(generate_token_for_time("!!!not-base64!!!", 1337), None);
        assert_eq!(
            generate_confirmation_hash("!!!not-base64!!!", 1337, None),
            None
        );
    }
}
