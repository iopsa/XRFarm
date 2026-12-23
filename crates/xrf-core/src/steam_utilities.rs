//! Faithful port of the pure `TryParseGameIdentifier` overloads in the reference's
//! `Steam/Integration/SteamUtilities.cs` — the only
//! `SteamUtilities` helpers the reference's test suite covers
//! (`SteamUtilities.cs`, all 30 `[DataRow]` cases are
//! ported in this module's tests).
//!
//! The reference parses through .NET's `System.Uri`; Rust's std has no URI type, so
//! the two URI shapes the reference actually handles — `http(s)://
//! store.steampowered.com/<app|sub>/<id>/…` and
//! `steam://<launch|install|run>/<id>/…` — are matched directly. Every
//! other absolute URI falls through to the reference's `<prefix>/<value>` handling
//! exactly as in C# (where an unmatched URI scheme/host simply exits the
//! URI switch). The reference throws on null/empty input; this port returns `None`
//! for empty input. The reference also validates that `default_type` is a defined
//! enum value — unrepresentable here, as [`GameIdentifier`] is closed.
//!
//! Not ported: `ToSteamClientLanguage` (needs .NET `CultureInfo` semantics;
//! a pure mapping is possible but the reference's tests do not cover it) and
//! `InterpretError` (depends on SteamKit2's `EResult` and the reference's logger).

/// The reference's `EGameIdentifier` (Steam/Interaction/EGameIdentifier.cs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameIdentifier {
    Application,
    Package,
    Name,
    Regex,
}

/// .NET `uint.TryParse` with default styles: optional surrounding
/// whitespace, an optional leading `+`, decimal digits only, no overflow.
fn try_parse_u32_dotnet(text: &str) -> Option<u32> {
    let text = text.trim();
    let text = text.strip_prefix('+').unwrap_or(text);

    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    text.parse::<u32>().ok()
}

fn parse_positive_u32(text: &str) -> Option<u32> {
    match try_parse_u32_dotnet(text) {
        Some(value) if value > 0 => Some(value),
        _ => None,
    }
}

/// Splits `input` as `<scheme>://<host><path>` for the URI shapes the reference
/// handles. Returns `(scheme, host, path)` with scheme/host lowercased
/// (as .NET's `Uri` normalizes them), or `None` when there is no `://`.
fn split_absolute_uri(input: &str) -> Option<(&str, String, String, &str)> {
    let (scheme, rest) = input.split_once("://")?;

    // .NET Uri schemes are case-insensitive and normalized to lowercase;
    // a scheme must start with a letter for TryCreate(Absolute) to succeed.
    if scheme.is_empty()
        || !scheme.as_bytes()[0].is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }

    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };

    // Uri.Host excludes any port and userinfo.
    let host = authority
        .rsplit('@')
        .next()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    Some((scheme, scheme.to_ascii_lowercase(), host, path))
}

/// The reference's string overload:
/// `TryParseGameIdentifier(input, defaultType, out type, out string? value)`.
/// Returns `(type, value)` on success.
pub fn try_parse_game_identifier_str(
    input: &str,
    default_type: GameIdentifier,
) -> Option<(GameIdentifier, String)> {
    if input.is_empty() {
        // The reference: ArgumentException.ThrowIfNullOrEmpty(input)
        return None;
    }

    if let Some((_, scheme, host, path)) = split_absolute_uri(input) {
        match scheme.as_str() {
            "http" | "https" if host == "store.steampowered.com" => {
                // Handle https://store.steampowered.com/<type>/<appID>
                let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

                if segments.len() >= 2 {
                    let parsed_type = match segments[0].to_uppercase().as_str() {
                        "APP" => Some(GameIdentifier::Application),
                        "SUB" => Some(GameIdentifier::Package),
                        _ => None,
                    };

                    if let Some(parsed_type) = parsed_type {
                        if parse_positive_u32(segments[1]).is_some() {
                            return Some((parsed_type, segments[1].to_owned()));
                        }
                    }
                }
                // The reference `break`s out of the URI switch here and continues
                // with the <format>/<input> handling below.
            }
            "steam" if matches!(host.as_str(), "launch" | "install" | "run") => {
                // Handle steam://launch/<appID>/, steam://launch/<appID>/Dialog,
                // steam://install/<appID>, steam://run/<appID>//<arguments>
                let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

                if let Some(first) = segments.first() {
                    if parse_positive_u32(first).is_some() {
                        return Some((GameIdentifier::Application, (*first).to_owned()));
                    }
                }
                // The reference `break`s to the <format>/<input> handling below.
            }
            _ => {}
        }
    }

    // Handle the common <format>/<input> format
    if let Some(slash_index) = input.find('/') {
        if (slash_index > 0) && (input.len() > slash_index + 1) {
            let input_type = &input[..slash_index];

            let parsed_type = match input_type.to_uppercase().as_str() {
                "A" | "APP" => Some(GameIdentifier::Application),
                "S" | "SUB" => Some(GameIdentifier::Package),
                "R" | "REGEX" => Some(GameIdentifier::Regex),
                "N" | "NAME" => Some(GameIdentifier::Name),
                _ => None,
            };

            return match parsed_type {
                Some(parsed_type) => {
                    let value = &input[slash_index + 1..];

                    if matches!(
                        parsed_type,
                        GameIdentifier::Application | GameIdentifier::Package
                    ) && parse_positive_u32(value).is_none()
                    {
                        return None;
                    }

                    Some((parsed_type, value.to_owned()))
                }
                // The reference returns false here (it does *not* fall through to the
                // default-type handling once a slash format was attempted).
                None => None,
            };
        }
    }

    match default_type {
        GameIdentifier::Application | GameIdentifier::Package => {
            if parse_positive_u32(input).is_some() {
                Some((default_type, input.to_owned()))
            } else {
                None
            }
        }
        GameIdentifier::Name | GameIdentifier::Regex => Some((default_type, input.to_owned())),
    }
}

/// The reference's numeric overload:
/// `TryParseGameIdentifier(input, defaultType, out type, out uint id)`.
/// Returns `(type, id)` on success.
pub fn try_parse_game_identifier(
    input: &str,
    default_type: GameIdentifier,
) -> Option<(GameIdentifier, u32)> {
    let (parsed_type, value) = try_parse_game_identifier_str(input, default_type)?;
    let id = parse_positive_u32(&value)?;
    Some((parsed_type, id))
}

#[cfg(test)]
mod tests {
    //! Ported 1:1 from `SteamUtilities.cs` — all three
    //! test methods, every `[DataRow]`.
    use super::*;
    use GameIdentifier::*;

    #[test]
    fn try_parse_game_identifier_returns_expected_id() {
        // (input, defaultType, expectedType, expectedId)
        let cases: [(&str, GameIdentifier, GameIdentifier, u32); 13] = [
            ("730", Application, Application, 730),
            ("730", Package, Package, 730),
            ("app/730", Package, Application, 730),
            ("a/730", Package, Application, 730),
            ("sub/123", Application, Package, 123),
            ("s/123", Application, Package, 123),
            (
                "https://store.steampowered.com/app/730",
                Package,
                Application,
                730,
            ),
            (
                "https://store.steampowered.com/sub/123",
                Application,
                Package,
                123,
            ),
            (
                "https://store.steampowered.com/app/730/SomeGameName/",
                Package,
                Application,
                730,
            ),
            ("steam://launch/730/Dialog", Package, Application, 730),
            ("steam://launch/730/", Package, Application, 730),
            ("steam://run/2357570", Package, Application, 2_357_570),
            ("steam://run/730//-console", Package, Application, 730),
        ];

        for (input, default_type, expected_type, expected_id) in cases {
            assert_eq!(
                try_parse_game_identifier(input, default_type),
                Some((expected_type, expected_id)),
                "input={input}"
            );
        }
    }

    #[test]
    fn try_parse_game_identifier_returns_false_for_invalid_input() {
        // (input, defaultType) — the reference also asserts type == null and id == 0.
        let cases: [(&str, GameIdentifier); 11] = [
            ("0", Application),
            ("abc", Application),
            ("app/0", Package),
            ("sub/abc", Application),
            ("unknown/123", Application),
            ("https://store.steampowered.com/bundle/123", Application),
            ("https://example.com/app/730", Package),
            ("regex/pattern", Application),
            ("name/Half-Life", Application),
            ("steam://launch/Half-Life/", Package),
            ("steam://run/Half-Life/", Package),
        ];

        for (input, default_type) in cases {
            assert_eq!(
                try_parse_game_identifier(input, default_type),
                None,
                "input={input}"
            );
        }
    }

    #[test]
    fn try_parse_game_identifier_string_returns_expected_value() {
        // (input, defaultType, expectedType, expectedValue)
        let cases: [(&str, GameIdentifier, GameIdentifier, &str); 6] = [
            ("regex/pattern", Application, Regex, "pattern"),
            ("r/test.*", Application, Regex, "test.*"),
            ("name/Half-Life", Application, Name, "Half-Life"),
            ("n/Portal", Application, Name, "Portal"),
            ("http:CS2", Name, Name, "http:CS2"),
            ("steam:CS2", Name, Name, "steam:CS2"),
        ];

        for (input, default_type, expected_type, expected_value) in cases {
            assert_eq!(
                try_parse_game_identifier_str(input, default_type),
                Some((expected_type, expected_value.to_owned())),
                "input={input}"
            );
        }
    }
}
