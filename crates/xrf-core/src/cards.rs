//! CardsFarmer data layer (execution-plan item 2): parsing of the Steam
//! badges page and ASF's farming-order application.
//!
//! The parsing mirrors ASF's `CardsFarmer.CheckPage` semantics: one
//! `badge_row_inner` block per badge; the appID comes from the
//! `card_drop_info_dialog` element id (5th `_`-separated field), cards
//! remaining from `progress_info_bold`, hours from
//! `badge_title_stats_playtime`, the game name from the last
//! `card_drop_info_body` ("… by playing <name>.") and the badge level
//! from "Level N," in the badge description. Only games with cards
//! remaining are returned (ASF's zero-remaining "risky discovery"
//! re-check of individual game pages is not ported).

use std::collections::BTreeSet;

/// One game with cards left to drop — ASF's `Steam/Cards/Game.cs`.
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
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Percent-decode (`Uri.UnescapeDataString` in ASF: `%XX` only, `+` kept).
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

/// The AppID of one badge block, whether or not the game still
/// has card drops: the card_drop_info_dialog element id first,
/// then the row overlay's gamecards link (audit-6: a row whose
/// dialog markup shifts must not vanish from discovery — and
/// from the pagination id set — entirely).
fn badge_block_app_id(block: &str) -> Option<u32> {
    if let Some(dialog) = block.find("card_drop_info_dialog") {
        if let Some(id_pos) = block[dialog..].find("id=\"") {
            let id_start = dialog + id_pos + 4;
            if let Some(id_end) = block[id_start..].find('"') {
                let id_text = &block[id_start..id_start + id_end];
                let parts: Vec<&str> = id_text.split('_').collect();
                let app_id = if parts.len() >= 5 {
                    parts[4].parse::<u32>().ok()
                } else {
                    parts.iter().rev().find_map(|p| p.parse::<u32>().ok())
                };
                if let Some(id) = app_id.filter(|id| *id > 0) {
                    return Some(id);
                }
            }
        }
    }
    // A gamecards link inside this row's title area:
    // .../gamecards/{appID}/... Restricted to before the stats
    // block: the NEXT row's overlay anchor trails this block
    // (blocks split on badge_row_inner, the overlay precedes it),
    // and taking that id would farm the wrong game.
    let title_area = match block.find("badge_title_stats") {
        Some(at) => &block[..at],
        None => block,
    };
    let pos = title_area.find("/gamecards/")? + "/gamecards/".len();
    let digits: String = title_area[pos..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok().filter(|id| *id > 0)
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

/// Every badge AppID on one badges page, including games with no
/// drops left. Badge discovery pages through the whole list and
/// uses this to tell "a page of exhausted badges" (keep going —
/// later pages may still hold drops) apart from "Steam served an
/// earlier page again past the end" (stop).
pub fn badge_page_app_ids(html: &str) -> Vec<u32> {
    html.split("badge_row_inner")
        .skip(1)
        .filter_map(badge_block_app_id)
        .collect()
}

/// Parse one badges page (`/my/badges/?l=english&p=N`) into the games
/// that still have card drops, in page order.
pub fn parse_badge_page(html: &str) -> Vec<FarmGame> {
    let mut games = Vec::new();
    // Each badge block starts with the badge_row_inner div; the first
    // split segment is the page preamble.
    for block in html.split("badge_row_inner").skip(1) {
        let Some(app_id) = badge_block_app_id(block) else {
            continue;
        };

        // Cards remaining: digits inside progress_info_bold,
        // falling back to the drops phrasing around it (audit-6:
        // markup drift in that one span must not zero a game
        // Steam says still has drops).
        let cards_remaining = element_text(block, "progress_info_bold")
            .and_then(|t| first_number(&t))
            .map(|n| n.min(f32::from(u16::MAX)) as u16)
            .filter(|n| *n > 0)
            .or_else(|| number_before(block, "card drops remaining"))
            .or_else(|| number_before(block, "more trading cards"))
            .unwrap_or(0);
        if cards_remaining == 0 {
            continue;
        }

        // Hours played: decimal inside badge_title_stats_playtime.
        let hours_played = element_text(block, "badge_title_stats_playtime")
            .and_then(|t| first_number(&t))
            .unwrap_or(0.0);

        // Name: last card_drop_info_body, "… by playing <name>.",
        // falling back to the badge title (audit-6: a dialog-body
        // wording/markup change used to drop the game silently
        // even though its drops parsed fine).
        let body = last_element_text(block, "card_drop_info_body").unwrap_or_default();
        // The badge title is the authoritative name; the dialog
        // body is the fallback (its "by playing <name>" phrasing
        // also matches generic text like "by playing this game").
        let title = element_text(block, "class=\"badge_title\"")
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
        let name = percent_decode(&name);

        // Badge level: "Level N," inside the block (absent = level 0).
        let badge_level = block
            .find("Level ")
            .and_then(|i| first_number(&block[i + 6..]))
            .map(|n| n.min(f32::from(u8::MAX)) as u8)
            .unwrap_or(0);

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

/// Apply ASF's `FarmingOrders` (EFarmingOrder values from asf-config)
/// the way ASF's SortGamesToFarm does: priority-queue membership is the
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
    // ASF's SortGamesToFarm: OrderByDescending(IsPriorityIdling) first,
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
                _ => Ordering::Equal,
            };
        }
        result
    });
    if farming_orders.contains(&o::RANDOM) {
        // ASF applies random order to ties; with the comparator above all
        // non-tied keys are already decided, so shuffle only exact ties by
        // shuffling wholesale when Random is the sole effective order —
        // simplest faithful approximation: full deterministic shuffle.
        let mut seed = (games.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ games.iter().map(|g| u64::from(g.app_id)).sum::<u64>();
        for i in (1..games.len()).rev() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let j = (seed % (i as u64 + 1)) as usize;
            games.swap(i, j);
        }
        // Priority still floats to the top after shuffling.
        games.sort_by_key(|g| !priority.contains(&g.app_id));
    }
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = r#"
    <div class="badge_row_inner">
      <div class="badge_title_stats_content">
        <div class="card_drop_info_dialog" id="card_drop_info_1_730"></div>
        <span class="progress_info_bold">3</span>
        <div class="badge_title_stats_playtime">12.5 hrs on record</div>
        <div class="card_drop_info_body">You can get 3 more trading cards by playing Counter-Strike 2.</div>
      </div>
      <div class="badge_info_description"><div>Counter-Strike 2</div><div>Level 2, 100 XP</div></div>
    </div>
    <div class="badge_row_inner">
      <div class="badge_title_stats_content">
        <div class="card_drop_info_dialog" id="card_drop_info_1_570"></div>
        <div class="badge_title_stats_playtime">0.4 hrs on record</div>
        <div class="card_drop_info_body">You don't have any more drops remaining for Dota 2.</div>
      </div>
    </div>"#;

    #[test]
    fn parses_badge_rows_like_asf() {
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
        <div class="badge_row_inner">
          <div class="badge_title_stats_content">
            <div class="card_drop_info_dialog" id="card_drop_info_gamebadge_730_1_0"></div>
            <span class="progress_info_bold">No card drops remaining</span>
            <div class="badge_title_stats_playtime">245 hrs on record</div>
            <div class="card_drop_info_body">You don't have any more drops remaining for Counter-Strike 2.</div>
          </div>
        </div>
        <div class="badge_row_inner">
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
              <div class="badge_title">Banishers: Ghosts of New Eden <span class="badge_view_details">View details</span></div>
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
}
