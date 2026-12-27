//! CardsFarmer data layer (execution-plan item 2): parsing of the Steam
//! badges page and the farming-order application.
//!
//! The parsing mirrors the reference's `CardsFarmer.CheckPage` semantics: one
//! `badge_row` per badge; the appID comes from the
//! `card_drop_info_dialog` element id (5th `_`-separated field)
//! inside that row's own `badge_title_stats_content`, cards
//! remaining only from the adjacent "N card drops remaining" /
//! "N more trading cards" phrasing (a bare `progress_info_bold`
//! number is a task count on non-game badges), hours from
//! `badge_title_stats_playtime`, the game name from the badge
//! title (dialog body fallback) and the badge level from
//! "Level N," in the badge description. Only games with cards
//! remaining are returned (the reference's zero-remaining "risky discovery"
//! re-check of individual game pages is not ported).

use std::collections::BTreeSet;

/// One game with cards left to drop — the reference's `Steam/Cards/Game.cs`.
#[derive(Debug, Clone, PartialEq)]
pub struct FarmGame {
    pub app_id: u32,
    pub name: String,
    pub hours_played: f32,
    pub cards_remaining: u16,
    pub badge_level: u8,
}

/// Text content of the first element whose opening tag contains `marker`:
/// the raw text between that tag's `>` and the next `<`, entity-decoded.
fn element_text(html: &str, marker: &str) -> Option<String> {
    let start = html.find(marker)?;
    let tag_end = html[start..].find('>')? + start + 1;
    let end = html[tag_end..]
        .find('<')
        .map(|i| i + tag_end)
        .unwrap_or(html.len());
    Some(decode_entities(html[tag_end..end].trim()))
}

/// Text content of the LAST element whose opening tag contains `marker`.
fn last_element_text(html: &str, marker: &str) -> Option<String> {
    let start = html.rfind(marker)?;
    let tag_end = html[start..].find('>')? + start + 1;
    let end = html[tag_end..]
        .find('<')
        .map(|i| i + tag_end)
        .unwrap_or(html.len());
    Some(decode_entities(html[tag_end..end].trim()))
}

fn decode_entities(text: &str) -> String {
    // Badge titles render as "Name \t\t\t... &nbsp;<span ...>":
    // entities must decode or they leak into the panel literally
    // ("Banishers... &nbsp;"). Shared single-pass decoder
    // (audit-7): numeric/named entities decode, and a literal
    // `&quot;` served as `&amp;quot;` no longer double-decodes
    // into a real quote the way the chained replaces did.
    xrf_steam::app_id_cache::decode_html_entities(text)
}

/// Collapse every whitespace run (tabs/newlines/nbsp) to one space.
fn clean_name(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Percent-decode (`Uri.UnescapeDataString` in the reference: `%XX` only, `+` kept).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Badge level from the description phrasing only: "Level N,
/// <xp> XP" inside `badge_info_description` (audit-8). A game
/// title, task or dialog mentioning a level is not the badge
/// level; absent phrasing is level 0.
fn badge_level_from_row(row: &str) -> u8 {
    let Some(desc) = row.find("badge_info_description") else {
        return 0;
    };
    let desc = &row[desc..];
    let end = [
        "badge_progress_info",
        "badge_title_stats",
        "badge_craft_button",
    ]
    .iter()
    .filter_map(|marker| desc.find(marker))
    .min()
    .unwrap_or(desc.len());
    let desc = &desc[..end];
    let mut rest = desc;
    while let Some(at) = rest.find("Level ") {
        let after = &rest[at + "Level ".len()..];
        let digits: String = after.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let tail = after[digits.len()..].trim_start();
            if let Some(xp) = tail.strip_prefix(',') {
                let xp = xp.trim_start();
                let xp_digits: String = xp.chars().take_while(|ch| ch.is_ascii_digit()).collect();
                if !xp_digits.is_empty() && xp[xp_digits.len()..].trim_start().starts_with("XP") {
                    return digits.parse::<u32>().unwrap_or(0).min(255) as u8;
                }
            }
        }
        rest = after;
    }
    0
}

fn first_number(text: &str) -> Option<f32> {
    let mut num = String::new();
    let mut seen_digit = false;
    for c in text.chars() {
        if c.is_ascii_digit() || (c == '.' && seen_digit && !num.contains('.')) {
            num.push(c);
            seen_digit = true;
        } else if c == ',' && seen_digit {
            // Thousands separator ("1,234 hrs on record"): skip it
            // instead of ending the number at the comma (which used
            // to parse 1,234 hours as 1.0).
            continue;
        } else if seen_digit {
            break;
        }
    }
    if seen_digit {
        num.parse().ok()
    } else {
        None
    }
}

/// One `badge_row` segment per badge. Splitting on
/// `badge_row_inner` (the old shape) glued the NEXT row's overlay
/// anchor onto the previous block: the non-game "Pillar of
/// Community" badge (no card dialog, its `progress_info_bold` is a
/// community-task count like 14/18/19) then borrowed the next
/// game's gamecards AppID and farmed a Franken-game named "Pillar
/// of Community" with the task count as cards remaining. Rows are
/// the unit the reference parses, so rows are the unit here: a segment runs
/// from one `class="badge_row` opening to the next, excluding the
/// `_inner`/`_overlay` sub-elements that share the prefix.
fn badge_rows(html: &str) -> Vec<&str> {
    // Row openings are `class="badge_row"` or
    // `class="badge_row is_link"`; the `_inner`/`_overlay`
    // sub-elements inside a row share the prefix and must not
    // start (or truncate) a segment.
    let marker = "class=\"badge_row";
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(at) = html[from..].find(marker) {
        let start = from + at;
        let after = &html[start + marker.len()..];
        if after.starts_with('"') || after.starts_with(' ') {
            starts.push(start);
        }
        from = start + marker.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let end = starts.get(i + 1).copied().unwrap_or(html.len());
            &html[start..end]
        })
        .collect()
}

/// The stats-content slice of one row, when present. The card
/// dialog must live inside it (reference parity): a dialog or gamecards
/// link elsewhere in the row — or in a neighbouring row — never
/// makes this badge a farmable game.
fn stats_content(row: &str) -> Option<&str> {
    let at = row.find("badge_title_stats_content")?;
    Some(&row[at..])
}

/// The AppID of one badge row from its card_drop_info_dialog id
/// inside the row's own stats content. Non-game badges (Pillar of
/// Community, event badges) have no such dialog and yield None.
fn badge_row_app_id(row: &str) -> Option<u32> {
    let stats = stats_content(row)?;
    let dialog = stats.find("card_drop_info_dialog")?;
    let id_pos = stats[dialog..].find("id=\"")?;
    let id_start = dialog + id_pos + 4;
    let id_end = stats[id_start..].find('"')?;
    let id_text = &stats[id_start..id_start + id_end];
    let parts: Vec<&str> = id_text.split('_').collect();
    let app_id = if parts.len() >= 5 {
        parts[4].parse::<u32>().ok()
    } else {
        parts.iter().rev().find_map(|p| p.parse::<u32>().ok())
    };
    app_id.filter(|id| *id > 0)
}

/// The number immediately before `phrase` ("3 card drops
/// remaining", "get 3 more trading cards"), when present.
fn number_before(text: &str, phrase: &str) -> Option<u16> {
    let at = text.find(phrase)?;
    let before = text[..at].trim_end();
    let digits: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse().ok()
}

/// Tags stripped to spaces, so "3</span> <span>card drops
/// remaining" reads as the adjacent phrase it renders as.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

/// Cards remaining for one row, only from phrasing adjacent to
/// the drops text inside the row's stats content: "N card drops
/// remaining" (the progress_info_bold number renders directly
/// before that phrase) or the dialog body's "N more trading
/// cards". Steam uses the singular for exactly one drop ("1 card
/// drop remaining", "get 1 more trading card") — matching only
/// the plural made a game vanish from discovery the moment its
/// remaining drops reached 1 (live: Banishers, 2026-12-27). A
/// bare progress_info_bold number is NOT drops — on non-game
/// badges it is a task count, and on game rows without the
/// phrase Steam prints "No card drops remaining".
fn cards_remaining(row: &str) -> u16 {
    let Some(stats) = stats_content(row) else {
        return 0;
    };
    let text = strip_tags(stats);
    number_before(&text, "card drops remaining")
        .or_else(|| number_before(&text, "card drop remaining"))
        .or_else(|| number_before(&text, "more trading cards"))
        .or_else(|| number_before(&text, "more trading card"))
        .unwrap_or(0)
}

/// Every badge AppID on one badges page, including games with no
/// drops left. Badge discovery pages through the whole list and
/// uses this to tell "a page of exhausted badges" (keep going —
/// later pages may still hold drops) apart from "Steam served an
/// earlier page again past the end" (stop). Non-game badges have
/// no card dialog and contribute no AppID.
pub fn badge_page_app_ids(html: &str) -> Vec<u32> {
    badge_rows(html)
        .into_iter()
        .filter_map(badge_row_app_id)
        .collect()
}

/// Parse one badges page (`/my/badges/?l=english&p=N`) into the games
/// that still have card drops, in page order.
pub fn parse_badge_page(html: &str) -> Vec<FarmGame> {
    let mut games = Vec::new();
    for row in badge_rows(html) {
        let Some(app_id) = badge_row_app_id(row) else {
            continue;
        };
        let cards_remaining = cards_remaining(row);
        if cards_remaining == 0 {
            continue;
        }

        // Hours played: decimal inside badge_title_stats_playtime.
        let hours_played = element_text(row, "badge_title_stats_playtime")
            .and_then(|t| first_number(&t))
            .unwrap_or(0.0);

        // Name: the badge title is authoritative; the dialog
        // body's "by playing <name>" is the fallback.
        let body = last_element_text(row, "card_drop_info_body").unwrap_or_default();
        let title = element_text(row, "class=\"badge_title\"")
            .map(|t| t.trim_end_matches("View details").trim().to_owned())
            .filter(|t| !t.is_empty());
        let name = if let Some(title) = title {
            title
        } else if let Some(i) = body.find(" by playing ") {
            let start = i + " by playing ".len();
            body[start..].trim_end_matches('.').trim().to_owned()
        } else if let Some(i) = body.find("You don't have any more drops remaining for ") {
            let start = i + "You don't have any more drops remaining for ".len();
            body[start..].trim_end_matches('.').trim().to_owned()
        } else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let name = clean_name(&percent_decode(&name));
        if name.is_empty() {
            continue;
        }

        // Badge level: only the description phrasing "Level N,
        // <xp> XP" counts (audit-8) — a title/task/dialog mention
        // of "Level 5" is not the badge level. Absent = level 0.
        let badge_level = badge_level_from_row(row);

        games.push(FarmGame {
            app_id,
            name,
            hours_played,
            cards_remaining,
            badge_level,
        });
    }
    games
}

/// Apply the reference's `FarmingOrders` (EFarmingOrder values from xrf-config)
/// the way the reference's SortGamesToFarm does: priority-queue membership is the
/// primary key, each configured order a ThenBy tiebreaker. Orders
/// needing data we do not have (RedeemDateTimes, Marketable) are
/// skipped, as is Unordered.
pub fn order_games(
    mut games: Vec<FarmGame>,
    farming_orders: &[u8],
    priority: &BTreeSet<u32>,
) -> Vec<FarmGame> {
    use std::cmp::Ordering;
    use xrf_config::e_farming_order as o;
    // Random is a ThenBy tiebreaker like every other order: each
    // game draws one random key up front and the comparator only
    // consults it where the orders before it tied. (The old code
    // shuffled wholesale after sorting, destroying every other
    // configured order whenever Random was present.)
    let random_keys: std::collections::HashMap<u32, u64> = if farming_orders.contains(&o::RANDOM) {
        let mut seed = xrf_config::crypto::os_random_bytes(8)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u64::from_le_bytes)
            .unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0x9E37_79B9_7F4A_7C15)
            })
            ^ (games.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        games
            .iter()
            .map(|g| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (g.app_id, seed)
            })
            .collect()
    } else {
        std::collections::HashMap::new()
    };
    // The reference's SortGamesToFarm: OrderByDescending(IsPriorityIdling) first,
    // then every FarmingOrder as a ThenBy tiebreaker.
    games.sort_by(|a, b| {
        let mut result = priority
            .contains(&b.app_id)
            .cmp(&priority.contains(&a.app_id));
        for &order in farming_orders {
            if result != Ordering::Equal {
                break;
            }
            result = match order {
                o::APP_IDS_ASCENDING => a.app_id.cmp(&b.app_id),
                o::APP_IDS_DESCENDING => b.app_id.cmp(&a.app_id),
                o::CARD_DROPS_ASCENDING => a.cards_remaining.cmp(&b.cards_remaining),
                o::CARD_DROPS_DESCENDING => b.cards_remaining.cmp(&a.cards_remaining),
                o::HOURS_ASCENDING => a.hours_played.total_cmp(&b.hours_played),
                o::HOURS_DESCENDING => b.hours_played.total_cmp(&a.hours_played),
                o::NAMES_ASCENDING => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                o::NAMES_DESCENDING => b.name.to_lowercase().cmp(&a.name.to_lowercase()),
                o::BADGE_LEVELS_ASCENDING => a.badge_level.cmp(&b.badge_level),
                o::BADGE_LEVELS_DESCENDING => b.badge_level.cmp(&a.badge_level),
                o::RANDOM => random_keys
                    .get(&a.app_id)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&random_keys.get(&b.app_id).copied().unwrap_or(0)),
                _ => Ordering::Equal,
            };
        }
        result
    });
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
    <div class="badge_row"><div class="badge_row_inner">
      <div class="badge_title_stats_content">
        <div class="card_drop_info_dialog" id="card_drop_info_1_730"></div>
        <span class="progress_info_bold">3</span>
        <div class="badge_title_stats_playtime">12.5 hrs on record</div>
        <div class="card_drop_info_body">You can get 3 more trading cards by playing Counter-Strike 2.</div>
      </div>
      <div class="badge_info_description"><div>Counter-Strike 2</div><div>Level 2, 100 XP</div></div>
    </div>
    <div class="badge_row"><div class="badge_row_inner">
      <div class="badge_title_stats_content">
        <div class="card_drop_info_dialog" id="card_drop_info_1_570"></div>
        <div class="badge_title_stats_playtime">0.4 hrs on record</div>
        <div class="card_drop_info_body">You don't have any more drops remaining for Dota 2.</div>
      </div>
    </div>"#;

    #[test]
    fn parses_badge_rows_like_reference() {
        let games = parse_badge_page(PAGE);
        // Dota 2 has no progress_info_bold -> 0 remaining -> excluded.
        assert_eq!(games.len(), 1);
        let g = &games[0];
        assert_eq!(g.app_id, 730);
        assert_eq!(g.name, "Counter-Strike 2");
        assert_eq!(g.cards_remaining, 3);
        assert_eq!(g.hours_played, 12.5);
        assert_eq!(g.badge_level, 2);
    }

    #[test]
    fn parses_real_world_gamebadge_ids() {
        // Shape captured from a live badges page (2026-12-06): the dialog
        // id is card_drop_info_gamebadge_<appID>_1_0 and games without
        // drops print no number in progress_info_bold.
        const LIVE: &str = r#"
        <div class="badge_row"><div class="badge_row_inner">
          <div class="badge_title_stats_content">
            <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_730_1_0"></div>
            <span class="progress_info_bold">No card drops remaining</span>
            <div class="badge_title_stats_playtime">245 hrs on record</div>
            <div class="card_drop_info_body">You don't have any more drops remaining for Counter-Strike 2.</div>
          </div>
        </div>
        <div class="badge_row"><div class="badge_row_inner">
          <div class="badge_title_stats_content">
            <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_440_1_0"></div>
            <span class="progress_info_bold">2</span>
            <div class="badge_title_stats_playtime">1.5 hrs on record</div>
            <div class="card_drop_info_body">You can earn 2 more trading cards by playing Team Fortress 2.</div>
          </div>
        </div>"#;
        let games = parse_badge_page(LIVE);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].app_id, 440);
        assert_eq!(games[0].cards_remaining, 2);
        assert_eq!(games[0].name, "Team Fortress 2");
    }

    #[test]
    fn audit6_banishers_unplayed_game_with_drops_is_discovered() {
        // Representative row (audit-6, Main): Banishers: Ghosts of
        // New Eden (AppID 1493640), never played, 0 of 6 cards
        // collected, 3 card drops remaining, badge level 0. A
        // discovery that returns 0 games for an account holding
        // this row is the reported bug; the row must parse.
        const BANISHERS: &str = r#"
        <div class="badge_row is_link">
          <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000000/gamecards/1493640/"></a>
          <div class="badge_row_inner">
            <div class="badge_title_row">
              <div class="badge_title">Banishers: Ghosts of New Eden 				&nbsp;<span class="badge_view_details">View details</span></div>
            </div>
            <div class="badge_content">
              <div class="badge_current">
                <div class="badge_info">
                  <div class="badge_info_description">
                    <div>Banishers: Ghosts of New Eden</div>
                    <div>Level 0, 0 XP</div>
                  </div>
                </div>
              </div>
              <div class="badge_title_stats">
                <div class="badge_title_stats_content">
                  <div class="badge_title_stats_drops">
                    <span class="progress_info_bold">3</span>
                    <span class="progress_info">card drops remaining</span>
                    <span class="card_drop_info_dialog_ctn">
                      <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_1493640_1_0" style="display: none;">
                        <div class="card_drop_info_header">Card drops earned: 0</div>
                        <div class="card_drop_info_body">You can get 3 more trading cards by playing Banishers: Ghosts of New Eden.</div>
                      </div>
                    </span>
                  </div>
                  <div class="badge_title_stats_playtime">0 hrs on record</div>
                  <div class="badge_title_stats_cards">0 of 6 cards collected</div>
                </div>
              </div>
            </div>
          </div>
        </div>"#;
        let games = parse_badge_page(BANISHERS);
        assert_eq!(games.len(), 1, "Banishers row must be discovered");
        assert_eq!(games[0].app_id, 1493640);
        assert_eq!(games[0].name, "Banishers: Ghosts of New Eden");
        assert_eq!(games[0].cards_remaining, 3);
        assert_eq!(games[0].hours_played, 0.0);
        assert_eq!(games[0].badge_level, 0);
        assert_eq!(badge_page_app_ids(BANISHERS), vec![1493640]);

        // Markup-drift variant: no progress_info_bold number and a
        // dialog body that does not carry the "by playing" phrase.
        // The drops phrasing + badge title must still yield the game.
        let drifted = BANISHERS
            .replace(
                "<span class=\"progress_info_bold\">3</span>\n                    <span class=\"progress_info\">card drops remaining</span>",
                "<span class=\"progress_info\">3 card drops remaining</span>",
            )
            .replace(
                "You can get 3 more trading cards by playing Banishers: Ghosts of New Eden.",
                "Card drops are earned by playing this game.",
            );
        let games = parse_badge_page(&drifted);
        assert_eq!(games.len(), 1, "drifted row must still be discovered");
        assert_eq!(games[0].app_id, 1493640);
        assert_eq!(games[0].cards_remaining, 3);
        assert_eq!(games[0].name, "Banishers: Ghosts of New Eden");

        // Singular variant (live 2026-12-27): exactly one drop
        // left renders as "1 card drop remaining" / "get 1 more
        // trading card". Plural-only matching dropped the game
        // from discovery at 1 remaining, so it never farmed its
        // last card.
        let singular = BANISHERS
            .replace(
                "<span class=\"progress_info_bold\">3</span>",
                "<span class=\"progress_info_bold\">1</span>",
            )
            .replace("card drops remaining", "card drop remaining")
            .replace(
                "You can get 3 more trading cards by playing Banishers: Ghosts of New Eden.",
                "You can get 1 more trading card by playing Banishers: Ghosts of New Eden.",
            );
        let games = parse_badge_page(&singular);
        assert_eq!(games.len(), 1, "singular 1-drop row must be discovered");
        assert_eq!(games[0].app_id, 1493640);
        assert_eq!(games[0].cards_remaining, 1);
    }

    #[test]
    fn pillar_of_community_is_not_a_franken_game() {
        // Live regression: the non-game Pillar of Community badge
        // (progress_info_bold = community-task count, no card
        // dialog) sits directly before a game row whose overlay
        // carries the gamecards AppID. Splitting on badge_row_inner
        // glued that overlay onto the Pillar block, yielding a
        // farmable "Pillar of Community" with the next game's
        // AppID and the task count as cards remaining — Friday/
        // Monday/Sunday/Tuesday all farmed such Franken-games.
        const PILLAR: &str = r#"
        <div class="badge_row">
          <div class="badge_row_inner">
            <div class="badge_title_row">
              <div class="badge_title">Pillar of Community <span class="badge_view_details">View details</span></div>
            </div>
            <div class="badge_content">
              <div class="badge_title_stats">
                <div class="badge_title_stats_content">
                  <span class="progress_info_bold">14</span>
                  <span class="progress_info">tasks completed</span>
                </div>
              </div>
            </div>
          </div>
        </div>"#;
        const EXHAUSTED: &str = r#"
        <div class="badge_row is_link">
          <a class="badge_row_overlay" href="https://steamcommunity.com/profiles/76561198000000000/gamecards/282800/"></a>
          <div class="badge_row_inner">
            <div class="badge_title_row">
              <div class="badge_title">Pillars of Eternity <span class="badge_view_details">View details</span></div>
            </div>
            <div class="badge_title_stats">
              <div class="badge_title_stats_content">
                <div class="badge_title_stats_drops">
                  <span class="progress_info_bold">No card drops remaining</span>
                  <span class="card_drop_info_dialog_ctn">
                    <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_282800_1_0" style="display: none;">
                      <div class="card_drop_info_body">You don't have any more drops remaining for Pillars of Eternity.</div>
                    </div>
                  </span>
                </div>
                <div class="badge_title_stats_playtime">40 hrs on record</div>
              </div>
            </div>
          </div>
        </div>"#;
        let page = format!("{PILLAR}{EXHAUSTED}");
        assert_eq!(parse_badge_page(&page).len(), 0, "no Franken-game");
        assert_eq!(badge_page_app_ids(&page), vec![282800]);

        // Pillar before a game WITH drops: only the game farms,
        // with its own name/AppID/count.
        let page = format!(
            "{PILLAR}{}",
            EXHAUSTED
                .replace(
                    "<span class=\"progress_info_bold\">No card drops remaining</span>",
                    "<span class=\"progress_info_bold\">2</span><span class=\"progress_info\">card drops remaining</span>",
                )
                .replace(
                    "You don't have any more drops remaining for Pillars of Eternity.",
                    "You can get 2 more trading cards by playing Pillars of Eternity.",
                )
        );
        let games = parse_badge_page(&page);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].app_id, 282800);
        assert_eq!(games[0].name, "Pillars of Eternity");
        assert_eq!(games[0].cards_remaining, 2);
    }

    #[test]
    fn badge_page_app_ids_include_exhausted_games() {
        // Discovery pagination keys on this: a page whose games all
        // exhausted their drops still reports its badge AppIDs, so
        // the walk continues to later pages instead of stopping.
        assert_eq!(badge_page_app_ids(PAGE), vec![730, 570]);
        assert_eq!(parse_badge_page(PAGE).len(), 1);
        assert!(badge_page_app_ids("<html>no badges</html>").is_empty());
    }

    #[test]
    fn audit7_badge_names_decode_entities_once() {
        const ENTITY_PAGE: &str = r#"
        <div class="badge_row"><div class="badge_row_inner">
          <div class="badge_title">Pok&eacute;mon &amp;quot;Quest&amp;quot; &#8212; &#xC9;dition <span class="badge_view_details">View details</span></div>
          <div class="badge_title_stats_content">
            <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_730_1_0"></div>
            <span class="progress_info_bold">2</span>
            <span class="progress_info">card drops remaining</span>
            <div class="badge_title_stats_playtime">1 hrs on record</div>
            <div class="card_drop_info_body">You can get 2 more trading cards by playing X.</div>
          </div>
        </div></div>"#;
        let games = parse_badge_page(ENTITY_PAGE);
        assert_eq!(games.len(), 1);
        // Named + numeric decode; &amp;quot; stays a literal
        // &quot; instead of double-decoding into a quote.
        assert_eq!(games[0].name, "Pokémon &quot;Quest&quot; — Édition");
    }

    #[test]
    fn ordering_applies_priority_then_orders() {
        let games = vec![
            FarmGame {
                app_id: 10,
                name: "B".into(),
                hours_played: 1.0,
                cards_remaining: 5,
                badge_level: 0,
            },
            FarmGame {
                app_id: 20,
                name: "A".into(),
                hours_played: 9.0,
                cards_remaining: 1,
                badge_level: 0,
            },
            FarmGame {
                app_id: 30,
                name: "C".into(),
                hours_played: 0.0,
                cards_remaining: 3,
                badge_level: 0,
            },
        ];
        let priority = BTreeSet::from([30]);
        let ordered = order_games(games, &[7], &priority); // NamesAscending
                                                           // Priority first (30), then the rest by name: A(20), B(10)
        assert_eq!(
            ordered.iter().map(|g| g.app_id).collect::<Vec<_>>(),
            vec![30, 20, 10]
        );
    }

    #[test]
    fn random_order_only_breaks_ties() {
        // NamesAscending decides every pair here, so adding
        // Random (9) must not shuffle the decided order.
        let games = vec![
            FarmGame {
                app_id: 10,
                name: "B".into(),
                hours_played: 1.0,
                cards_remaining: 5,
                badge_level: 0,
            },
            FarmGame {
                app_id: 20,
                name: "A".into(),
                hours_played: 9.0,
                cards_remaining: 1,
                badge_level: 0,
            },
            FarmGame {
                app_id: 30,
                name: "C".into(),
                hours_played: 0.0,
                cards_remaining: 3,
                badge_level: 0,
            },
        ];
        for _ in 0..20 {
            let ordered = order_games(games.clone(), &[7, 9], &BTreeSet::new());
            assert_eq!(
                ordered.iter().map(|g| g.app_id).collect::<Vec<_>>(),
                vec![20, 10, 30]
            );
        }
    }

    #[test]
    fn audit8_badge_level_ignores_title_and_task_mentions() {
        // Title/task mention Level 5; description says Level 2.
        let row = r#"<div class="badge_info_description"><div>Level 5 Quest</div><div>Level 2, 100 XP</div></div><div class="badge_title_stats">Reach Level 5, 999 XP</div>"#;
        assert_eq!(badge_level_from_row(row), 2);
        let no_desc = r#"<div>Level 5, 1000 XP</div>"#;
        assert_eq!(badge_level_from_row(no_desc), 0);
        let level50 = r#"<div class="badge_info_description"><div>Level 50, 5000 XP</div></div>"#;
        assert_eq!(badge_level_from_row(level50), 50);
    }
}
