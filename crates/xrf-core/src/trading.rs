//! Faithful port of the pure decision logic in the reference's
//! `Steam/Exchange/Trading.cs`:
//! [`is_fair_exchange`], [`is_trade_neutral_or_better`] and
//! [`get_inventory_sets`] (plus their private helper `GetInventoryState`).
//!
//! The reference models items as `Asset` (Steam/Data/Asset.cs) whose fairness-relevant
//! identity is the tuple `(AppID, ContextID, RealAppID, Type, Rarity)` plus
//! `ClassID` for set membership and a mutable `Amount`. [`Asset`] here keeps
//! exactly those fields (plus `InstanceID`, which the reference's removal loop matches
//! on, and the marketable/tradable flags carried by the description).
//!
//! The reference throws `ArgumentNullException` for null/empty collections; this port
//! panics with the argument name instead, mirroring the throw. The reference's
//! `HashSet<Asset>` uses reference equality, so collection semantics that
//! matter (grouping/summing by class) are reproduced with ordered `Vec`s —
//! enumeration order follows the caller's order, as in the reference's tests.
//!
//! `ShouldAcceptTrade` is ported below as [`should_accept_trade`]: the
//! caller supplies the live state the reference fetches inline (partner access,
//! blacklist membership, own inventory, trade-hold duration). The one
//! branch not reproduced is the FilterBadBots lookup, which consults
//! an external network service — XRFarm does not phone home.
//! `ParseTrade`'s actions on the result live in the app.

use std::collections::BTreeMap;

/// `Asset.SteamAppID` in the reference.
pub const STEAM_APP_ID: u32 = 753;
/// `Asset.SteamCommunityContextID` in the reference.
pub const STEAM_COMMUNITY_CONTEXT_ID: u64 = 6;

/// The reference's `EAssetType` (Steam/Data/EAssetType.cs), discriminants in the reference order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum AssetType {
    Unknown = 0,
    BoosterPack,
    Emoticon,
    FoilTradingCard,
    ProfileBackground,
    TradingCard,
    SteamGems,
    SaleItem,
    Consumable,
    ProfileModifier,
    Sticker,
    ChatEffect,
    MiniProfileBackground,
    AvatarProfileFrame,
    AnimatedAvatar,
    KeyboardSkin,
    StartupVideo,
}

/// The reference's `EAssetRarity` (Steam/Data/EAssetRarity.cs). The reference aliases
/// (Epic = Mythical, Exotic = Legendary, Extraordinary = Ancient,
/// Contraband = Immortal) collapse to the canonical variants here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum AssetRarity {
    Unknown = 0,
    Common,
    Uncommon,
    Rare,
    Mythical,
    Legendary,
    Ancient,
    Immortal,
    Arcana,
    Unusual,
}

/// The subset of the reference's `Asset` + `InventoryDescription` that the pure
/// trading logic reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub app_id: u32,
    pub context_id: u64,
    pub asset_id: u64,
    pub class_id: u64,
    pub instance_id: u64,
    pub amount: u32,
    pub real_app_id: u32,
    pub asset_type: AssetType,
    pub rarity: AssetRarity,
    pub marketable: bool,
    pub tradable: bool,
}

impl Asset {
    /// Mirrors the `Asset(appID, contextID, classID, amount, description)`
    /// construction the reference's tests use, with the reference's defaults
    /// (SteamAppID / SteamCommunityContextID / instance 0).
    pub fn new(class_id: u64) -> Self {
        Asset {
            app_id: STEAM_APP_ID,
            context_id: STEAM_COMMUNITY_CONTEXT_ID,
            asset_id: 0,
            class_id,
            instance_id: 0,
            amount: 1,
            real_app_id: STEAM_APP_ID,
            asset_type: AssetType::TradingCard,
            rarity: AssetRarity::Common,
            marketable: false,
            tradable: false,
        }
    }

    /// The fairness/set key the reference groups by:
    /// `(AppID, ContextID, RealAppID, Type, Rarity)`.
    pub fn key(&self) -> SetKey {
        (
            self.app_id,
            self.context_id,
            self.real_app_id,
            self.asset_type,
            self.rarity,
        )
    }
}

/// The reference's set key: `(AppID, ContextID, RealAppID, Type, Rarity)`.
pub type SetKey = (u32, u64, u32, AssetType, AssetRarity);

fn require_non_empty<T>(items: &[T], name: &str) {
    if items.is_empty() {
        // The reference: throw new ArgumentNullException(name) for null *or* empty.
        panic!("ArgumentNullException: {name}");
    }
}

/// The reference's `GetInventoryState`: per set, a map of `ClassID -> total amount`.
fn get_inventory_state(inventory: &[Asset]) -> BTreeMap<SetKey, BTreeMap<u64, u32>> {
    require_non_empty(inventory, "inventory");

    let mut state: BTreeMap<SetKey, BTreeMap<u64, u32>> = BTreeMap::new();

    for item in inventory {
        let set = state.entry(item.key()).or_default();
        let total = set.entry(item.class_id).or_insert(0);
        *total = total.saturating_add(item.amount);
    }

    state
}

/// The reference's `Trading.GetInventorySets`: per set, the per-class amounts sorted
/// in ascending order.
pub fn get_inventory_sets(inventory: &[Asset]) -> BTreeMap<SetKey, Vec<u32>> {
    get_inventory_state(inventory)
        .into_iter()
        .map(|(key, set)| {
            let mut amounts: Vec<u32> = set.into_values().collect();
            amounts.sort_unstable();
            (key, amounts)
        })
        .collect()
}

/// The reference's `Trading.IsFairExchange`: for every fairness key, the amount
/// received must be at least the amount given (amounts are summed across
/// classIDs within the same key, exactly as the reference does).
pub fn is_fair_exchange(items_to_give: &[Asset], items_to_receive: &[Asset]) -> bool {
    require_non_empty(items_to_give, "itemsToGive");
    require_non_empty(items_to_receive, "itemsToReceive");

    let mut give_amounts: BTreeMap<SetKey, u32> = BTreeMap::new();
    for item in items_to_give {
        let total = give_amounts.entry(item.key()).or_insert(0);
        *total = total.saturating_add(item.amount);
    }

    let mut receive_amounts: BTreeMap<SetKey, u32> = BTreeMap::new();
    for item in items_to_receive {
        let total = receive_amounts.entry(item.key()).or_insert(0);
        *total = total.saturating_add(item.amount);
    }

    // Ensure that amount of items to give is at least amount of items to
    // receive (per all fairness factors) — the reference's wording; the check below is
    // The reference's code verbatim in effect.
    for (key, amount_to_give) in &give_amounts {
        match receive_amounts.get(key) {
            Some(amount_to_receive) if amount_to_give <= amount_to_receive => {}
            _ => return false,
        }
    }

    true
}

/// The reference's `Trading.IsTradeNeutralOrBetter`: apply the exchange to a copy of
/// the inventory and verify that, for every set present before the trade,
/// the sorted per-class amounts never lose ground (see the reference's comments and
/// the ported unit tests in this module).
pub fn is_trade_neutral_or_better(
    inventory: &[Asset],
    items_to_give: &[Asset],
    items_to_receive: &[Asset],
) -> bool {
    require_non_empty(inventory, "inventory");
    require_non_empty(items_to_give, "itemsToGive");
    require_non_empty(items_to_receive, "itemsToReceive");

    // Deep copy of the inventory (amounts are manipulated below).
    let mut inventory_state: Vec<Asset> = inventory.to_vec();

    // Initial sets state of our inventory.
    let initial_sets = get_inventory_sets(&inventory_state);

    // Remove the items we're supposed to give. A single given item may be
    // split across several inventory stacks, so consume stack by stack.
    for item_to_give in items_to_give {
        let mut amount_to_give = item_to_give.amount;
        let mut items_to_remove: Vec<usize> = Vec::new();

        for (index, item) in inventory_state.iter_mut().enumerate() {
            if (item.app_id == item_to_give.app_id)
                && (item.context_id == item_to_give.context_id)
                && (item.class_id == item_to_give.class_id)
                && (item.instance_id == item_to_give.instance_id)
            {
                if amount_to_give >= item.amount {
                    items_to_remove.push(index);
                    amount_to_give -= item.amount;
                } else {
                    item.amount -= amount_to_give;
                    amount_to_give = 0;
                }

                if amount_to_give == 0 {
                    break;
                }
            }
        }

        if amount_to_give > 0 {
            // The offer asks for more of this item than the
            // inventory holds — reachable with cumulative duplicate
            // entries for one stack, each individually satisfiable.
            // The reference throws InvalidOperationException here; for a trade
            // decision the honest answer is simply "not neutral":
            // we cannot give what we do not have, and a panic in
            // the trade round must never be the outcome.
            return false;
        }

        if !items_to_remove.is_empty() {
            let mut kept = Vec::with_capacity(inventory_state.len() - items_to_remove.len());
            for (index, item) in inventory_state.into_iter().enumerate() {
                if !items_to_remove.contains(&index) {
                    kept.push(item);
                }
            }
            inventory_state = kept;
        }
    }

    // Add the items we're supposed to receive.
    inventory_state.extend(items_to_receive.iter().cloned());

    // Final sets state after the exchange.
    let final_sets = get_inventory_sets(&inventory_state);

    // Check overall fairness per initial set.
    for (set, before_amounts) in &initial_sets {
        let mut before_amounts = before_amounts.clone();

        let after_amounts = match final_sets.get(set) {
            Some(amounts) => amounts,
            // If we have no info about this set, then it has to be a bad one.
            None => return false,
        };

        // If amount of unique items in the set decreases, this is always a
        // bad trade (e.g. 1 1 -> 0 2).
        if after_amounts.len() < before_amounts.len() {
            return false;
        }

        // Fill the missing holes — we actually had zeros there.
        while after_amounts.len() > before_amounts.len() {
            before_amounts.insert(0, 0);
        }

        // Neutrality is the running difference of the sorted amounts,
        // starting from the amounts we have the least of; it may never dip
        // below zero at any point. Computed in i64: the reference does the
        // subtraction in wrapping uint arithmetic cast to int, which
        // flips sign for amounts near u32::MAX; the mathematical
        // difference is the decision the reference means to make.
        let mut neutrality: i64 = 0;

        for i in 0..after_amounts.len() {
            neutrality += i64::from(after_amounts[i]) - i64::from(before_amounts[i]);

            if neutrality < 0 {
                return false;
            }
        }
    }

    // No reason found to reject: at least neutral for us.
    true
}

/// The reference's `CardsFarmer.SalesBlacklist`: app IDs whose cards the reference refuses
/// to trade away when a trade hold is present.
pub const SALES_BLACKLIST: &[u32] = &[
    267420, 303700, 335590, 368020, 425280, 480730, 566020, 639900, 762800, 876740, 991980,
    1195670, 1343890, 1465680, 1658760, 1797760, 2021850, 2243720, 2459330, 2640280, 2861690,
    2861720, 3558920, 3558940, 4761370,
];

/// The reference's `ETradeResult` (Steam/Exchange/ETradeResult.cs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TradeResult {
    Unknown = 0,
    Accepted,
    Blacklisted,
    Ignored,
    Rejected,
    TryAgain,
    RetryAfterOthers,
}

impl AssetType {
    /// From the reference's EAssetType discriminant (the web layer's raw value).
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::BoosterPack,
            2 => Self::Emoticon,
            3 => Self::FoilTradingCard,
            4 => Self::ProfileBackground,
            5 => Self::TradingCard,
            6 => Self::SteamGems,
            7 => Self::SaleItem,
            8 => Self::Consumable,
            9 => Self::ProfileModifier,
            10 => Self::Sticker,
            11 => Self::ChatEffect,
            12 => Self::MiniProfileBackground,
            13 => Self::AvatarProfileFrame,
            14 => Self::AnimatedAvatar,
            15 => Self::KeyboardSkin,
            16 => Self::StartupVideo,
            _ => Self::Unknown,
        }
    }
}

impl AssetRarity {
    /// From the reference's EAssetRarity discriminant (the web layer's raw value).
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Common,
            2 => Self::Uncommon,
            3 => Self::Rare,
            4 => Self::Mythical,
            5 => Self::Legendary,
            6 => Self::Ancient,
            7 => Self::Immortal,
            8 => Self::Arcana,
            9 => Self::Unusual,
            _ => Self::Unknown,
        }
    }
}

impl Asset {
    /// Build the decision-layer asset from a web-layer trade item
    /// (xrf-steam's `TradeItem`, whose derivations mirror the reference's
    /// `InventoryDescription`).
    pub fn from_trade_item(item: &xrf_steam::web::TradeItem) -> Self {
        Asset {
            app_id: item.app_id,
            context_id: item.context_id,
            asset_id: item.asset_id,
            class_id: item.class_id,
            instance_id: item.instance_id,
            amount: item.amount,
            real_app_id: item.real_app_id,
            asset_type: AssetType::from_u8(item.asset_type),
            rarity: AssetRarity::from_u8(item.rarity),
            marketable: item.marketable,
            tradable: item.tradable,
        }
    }
}

/// A received trade offer at the decision layer (the reference's `TradeOffer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOfferView {
    pub id: u64,
    pub other_id: u64,
    pub items_to_give: Vec<Asset>,
    pub items_to_receive: Vec<Asset>,
}

/// Everything the reference's `ShouldAcceptTrade` reads from the bot and the
/// global config, gathered by the caller.
#[derive(Debug, Clone)]
pub struct TradeContext {
    /// `Bot.GetAccess(other)` result (the reference's EBotUserAccess value).
    pub partner_access: u8,
    /// The partner is on the bot's trading blacklist (TB list).
    pub partner_blacklisted: bool,
    /// The partner is one of our own bots.
    pub partner_is_bot: bool,
    /// `BotConfig.TradingPreferences` (the reference's ETradingPreferences).
    pub trading_preferences: u8,
    /// `BotConfig.MatchableTypes` (EAssetType values).
    pub matchable_types: std::collections::BTreeSet<AssetType>,
    /// `GlobalConfig.MaxTradeHoldDuration` (reference default 15).
    pub max_trade_hold_duration: u8,
}

/// The reference's `TradeOffer.IsValidSteamItemsRequest`: every item we would
/// give must be a fully-described Steam Community item of an accepted
/// type. (the reference also requires AssetID > 0, which the Web API guarantees
/// for offer items and this layer does not model.)
pub fn is_valid_steam_items_request(
    items_to_give: &[Asset],
    accepted_types: &std::collections::BTreeSet<AssetType>,
) -> bool {
    items_to_give.iter().all(|item| {
        item.app_id == STEAM_APP_ID
            && item.context_id == STEAM_COMMUNITY_CONTEXT_ID
            && item.class_id > 0
            && item.real_app_id > 0
            && item.real_app_id != STEAM_APP_ID
            && item.asset_type > AssetType::Unknown
            && item.rarity > AssetRarity::Unknown
            && accepted_types.contains(&item.asset_type)
    })
}

/// Whether the reference would fetch the trade-hold duration for this offer at
/// all: only when a blacklisted card is involved, or the configured
/// maximum is below the reference's built-in maximum (15).
pub fn trade_needs_hold_duration(offer: &TradeOfferView, ctx: &TradeContext) -> bool {
    offer.items_to_give.iter().any(|item| {
        matches!(
            item.asset_type,
            AssetType::TradingCard | AssetType::FoilTradingCard
        ) && SALES_BLACKLIST.contains(&item.real_app_id)
    }) || ctx.max_trade_hold_duration < 15
}

/// The reference's `Trading.ShouldAcceptTrade`, with the caller supplying what
/// The reference fetches inline: the bot's own inventory (only the sets the
/// offer touches matter) and the trade-hold duration when
/// [`trade_needs_hold_duration`] says the reference would fetch it (`None` then
/// means the fetch failed). The FilterBadBots lookup is the
/// one branch not reproduced: XRFarm does not consult any external
/// network service. `handled_sets` is the reference's per-round set of already-accepted
/// sets, for the RetryAfterOthers rule.
#[allow(clippy::too_many_arguments)]
pub fn should_accept_trade(
    offer: &TradeOfferView,
    ctx: &TradeContext,
    inventory: &[Asset],
    hold_duration: Option<u8>,
    handled_sets: &mut std::collections::BTreeSet<SetKey>,
) -> TradeResult {
    use xrf_config::e_trading_preferences as prefs;
    // The reference: EBotUserAccess::Master = 100.
    if offer.other_id != 0 {
        if ctx.partner_blacklisted {
            return TradeResult::Blacklisted;
        }
        if ctx.partner_access >= 100 {
            return TradeResult::Accepted;
        }
    }

    match (
        offer.items_to_give.is_empty(),
        offer.items_to_receive.is_empty(),
    ) {
        (true, true) => return TradeResult::TryAgain,
        (true, false) => {
            // Donation: decide from AcceptDonations / DontAcceptBotTrades.
            let accept_donations = ctx.trading_preferences & prefs::ACCEPT_DONATIONS != 0;
            let accept_bot_trades = ctx.trading_preferences & prefs::DONT_ACCEPT_BOT_TRADES == 0;
            return match (accept_donations, accept_bot_trades) {
                (true, true) => TradeResult::Accepted,
                (false, false) => TradeResult::Rejected,
                _ => {
                    if (accept_donations && !ctx.partner_is_bot)
                        || (accept_bot_trades && ctx.partner_is_bot)
                    {
                        TradeResult::Accepted
                    } else {
                        TradeResult::Rejected
                    }
                }
            };
        }
        _ => {}
    }

    if ctx.trading_preferences & prefs::STEAM_TRADE_MATCHER == 0 {
        return TradeResult::Rejected;
    }
    if offer.items_to_give.len() > offer.items_to_receive.len() {
        return TradeResult::Rejected;
    }
    if ctx.matchable_types.is_empty()
        || !is_valid_steam_items_request(&offer.items_to_give, &ctx.matchable_types)
        || !is_fair_exchange(&offer.items_to_give, &offer.items_to_receive)
    {
        return TradeResult::Rejected;
    }

    let has_blacklisted_cards = offer.items_to_give.iter().any(|item| {
        matches!(
            item.asset_type,
            AssetType::TradingCard | AssetType::FoilTradingCard
        ) && SALES_BLACKLIST.contains(&item.real_app_id)
    });
    if has_blacklisted_cards || ctx.max_trade_hold_duration < 15 {
        match hold_duration {
            None => return TradeResult::TryAgain,
            Some(days)
                if days > 0 && (has_blacklisted_cards || days > ctx.max_trade_hold_duration) =>
            {
                return TradeResult::Rejected;
            }
            _ => {}
        }
    }

    if ctx.trading_preferences & prefs::MATCH_EVERYTHING != 0 {
        return TradeResult::Accepted;
    }

    // Neutrality check against our own inventory (the reference fetches it live;
    // an empty fetch is a temporary failure for the reference, hence TryAgain).
    if inventory.is_empty() {
        return TradeResult::TryAgain;
    }
    // The reference's neutrality core throws when the offer asks for items the
    // inventory does not hold (that exception surfaces as a retry);
    // guard instead of panicking.
    let covered = offer.items_to_give.iter().all(|give| {
        let held: u32 = inventory
            .iter()
            .filter(|item| {
                item.app_id == give.app_id
                    && item.context_id == give.context_id
                    && item.class_id == give.class_id
                    && item.instance_id == give.instance_id
            })
            .map(|item| item.amount)
            .fold(0u32, u32::saturating_add);

        held >= give.amount
    });
    if !covered {
        return TradeResult::TryAgain;
    }
    if !is_trade_neutral_or_better(inventory, &offer.items_to_give, &offer.items_to_receive) {
        return TradeResult::Rejected;
    }
    let wanted_sets: std::collections::BTreeSet<SetKey> =
        offer.items_to_give.iter().map(|item| item.key()).collect();
    if handled_sets.intersection(&wanted_sets).next().is_some() {
        return TradeResult::RetryAfterOthers;
    }
    handled_sets.extend(wanted_sets);
    TradeResult::Accepted
}

/// The reference's `Trading.MaxItemsPerTrade`.
pub const MAX_ITEMS_PER_TRADE: u32 = 255;
/// The reference's `Bot.MinCardsPerBadge`.
pub const MIN_CARDS_PER_BADGE: usize = 5;

/// The reference's `Bot.GetItemsForFullSets`: from each listed set, take
/// `sets_to_extract` items of *every* class (splitting stacks),
/// processing sets in ascending cards-per-set order and never
/// exceeding `max_items` items in total.
pub fn items_for_full_sets(
    inventory: &[Asset],
    amounts_to_extract: &[(SetKey, u32, u8)],
    max_items: u32,
) -> Vec<Asset> {
    // Group: set -> class -> items (inventory order preserved).
    let mut per_set: std::collections::BTreeMap<
        SetKey,
        std::collections::BTreeMap<u64, Vec<&Asset>>,
    > = std::collections::BTreeMap::new();
    for item in inventory {
        per_set
            .entry(item.key())
            .or_default()
            .entry(item.class_id)
            .or_default()
            .push(item);
    }
    let mut order: Vec<&(SetKey, u32, u8)> = amounts_to_extract.iter().collect();
    order.sort_by_key(|(_, _, items_per_set)| *items_per_set);
    let mut result: Vec<Asset> = Vec::new();
    for (set, sets_to_extract, items_per_set) in order {
        let items_per_set = u32::from(*items_per_set);
        let Some(classes) = per_set.get(set) else {
            continue;
        };
        if items_per_set < classes.len() as u32 {
            continue; // The reference throws here; skipping is the safe mirror.
        }
        if items_per_set > classes.len() as u32 {
            continue;
        }
        let max_sets_allowed = (max_items.saturating_sub(result.len() as u32)) / items_per_set;
        let real_sets = (*sets_to_extract).min(max_sets_allowed);
        if real_sets == 0 {
            break;
        }
        for items_of_class in classes.values() {
            let mut class_remaining = real_sets;
            for item in items_of_class {
                if class_remaining == 0 {
                    break;
                }
                if class_remaining >= item.amount {
                    result.push((*item).clone());
                    class_remaining -= item.amount;
                } else {
                    let mut partial = (*item).clone();
                    partial.amount = class_remaining;
                    result.push(partial);
                    class_remaining = 0;
                }
            }
        }
    }
    result
}

/// The reference's `Bot.SendCompletedSets` selection: from the tradable
/// inventory, the items forming complete badge sets of the configured
/// types, for games Steam shows as craftable (possibly completed).
/// `cards_per_set` comes from the per-game card counts (badge pages,
/// cached in the global database); a missing count skips the game
/// (the reference aborts the whole round on a failed fetch — the caller treats
/// an empty result the same way, by sending nothing).
pub fn complete_set_items(
    inventory: &[Asset],
    possibly_completed: &std::collections::BTreeSet<u32>,
    cards_per_set: &std::collections::BTreeMap<u32, u8>,
    complete_types: &std::collections::BTreeSet<AssetType>,
) -> Vec<Asset> {
    let filtered: Vec<Asset> = inventory
        .iter()
        .filter(|item| {
            item.tradable
                && possibly_completed.contains(&item.real_app_id)
                && complete_types.contains(&item.asset_type)
        })
        .cloned()
        .collect();
    if filtered.is_empty() {
        return Vec::new();
    }
    let sets = get_inventory_sets(&filtered);
    // Candidate apps: sets with at least MinCardsPerBadge classes.
    let candidates: std::collections::BTreeSet<u32> = sets
        .iter()
        .filter(|(_, amounts)| amounts.len() >= MIN_CARDS_PER_BADGE)
        .map(|(key, _)| key.2)
        .collect();
    let mut amounts_to_extract: Vec<(SetKey, u32, u8)> = Vec::new();
    for (key, amounts) in &sets {
        if !candidates.contains(&key.2) {
            continue;
        }
        let Some(&cards) = cards_per_set.get(&key.2) else {
            continue;
        };
        if cards == 0 || amounts.len() < cards as usize {
            continue;
        }
        // get_inventory_sets sorts amounts ascending: [0] is the
        // number of complete sets of this class distribution.
        amounts_to_extract.push((*key, amounts[0], cards));
    }
    if amounts_to_extract.is_empty() {
        return Vec::new();
    }
    items_for_full_sets(&filtered, &amounts_to_extract, MAX_ITEMS_PER_TRADE)
}

#[cfg(test)]
mod tests {
    //! Ported 1:1 from `Trading.cs` (MSTest).
    //! `create_item` mirrors the C# `CreateItem` helper and its defaults.
    use super::*;

    fn create_item(class_id: u64) -> Asset {
        Asset::new(class_id)
    }

    fn item(class_id: u64, amount: u32) -> Asset {
        let mut a = Asset::new(class_id);
        a.amount = amount;
        a
    }

    fn item_full(
        class_id: u64,
        app_id: u32,
        context_id: u64,
        amount: u32,
        real_app_id: u32,
        asset_type: AssetType,
        rarity: AssetRarity,
    ) -> Asset {
        let mut a = Asset::new(class_id);
        a.app_id = app_id;
        a.context_id = context_id;
        a.amount = amount;
        a.real_app_id = real_app_id;
        a.asset_type = asset_type;
        a.rarity = rarity;
        a
    }

    // C# CreateItem(1, amount: 40) style helpers used below are expressed via
    // `item(class, amount)` and field tweaks mirroring the named arguments.

    #[test]
    fn exploiting_new_sets_is_fair_but_not_neutral() {
        let inventory = vec![item(1, 40), item(2, 10), item(3, 10)];
        let give = vec![item(2, 5), item(3, 5)];
        let receive = vec![item(1, 9), create_item(4)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn issue_3203() {
        let inventory = vec![item(1, 2), item(2, 6), create_item(3), create_item(4)];
        let give = vec![create_item(1), item(2, 2)];
        let receive = vec![create_item(5), create_item(6), create_item(7)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn mismatch_app_is_not_fair() {
        let give = vec![item_full(
            1,
            1337,
            STEAM_COMMUNITY_CONTEXT_ID,
            1,
            STEAM_APP_ID,
            AssetType::TradingCard,
            AssetRarity::Common,
        )];
        let receive = vec![create_item(1)];
        assert!(!is_fair_exchange(&give, &receive));
    }

    #[test]
    fn mismatch_context_is_not_fair() {
        let give = vec![item_full(
            1,
            STEAM_APP_ID,
            1337,
            1,
            STEAM_APP_ID,
            AssetType::TradingCard,
            AssetRarity::Common,
        )];
        let receive = vec![create_item(1)];
        assert!(!is_fair_exchange(&give, &receive));
    }

    #[test]
    fn mismatch_rarity_is_not_fair() {
        let mut g = create_item(1);
        g.rarity = AssetRarity::Rare;
        let give = vec![g];
        let receive = vec![create_item(2)];
        assert!(!is_fair_exchange(&give, &receive));
    }

    #[test]
    fn mismatch_real_app_ids_is_not_fair() {
        let mut g = create_item(1);
        g.real_app_id = 570;
        let give = vec![g];
        let receive = vec![create_item(2)];
        assert!(!is_fair_exchange(&give, &receive));
    }

    #[test]
    fn mismatch_types_is_not_fair() {
        let mut g = create_item(1);
        g.asset_type = AssetType::Emoticon;
        let give = vec![g];
        let receive = vec![create_item(2)];
        assert!(!is_fair_exchange(&give, &receive));
    }

    fn emoticon_730(class_id: u64, amount: u32) -> Asset {
        let mut a = Asset::new(class_id);
        a.amount = amount;
        a.real_app_id = 730;
        a.asset_type = AssetType::Emoticon;
        a
    }

    fn card_730(class_id: u64, amount: u32) -> Asset {
        let mut a = Asset::new(class_id);
        a.amount = amount;
        a.real_app_id = 730;
        a
    }

    #[test]
    fn multi_game_multi_type_bad_reject() {
        let inventory = vec![item(1, 9), emoticon_730(3, 9), emoticon_730(4, 1)];
        let give = vec![create_item(1), emoticon_730(4, 1)];
        let receive = vec![create_item(2), emoticon_730(3, 1)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn multi_game_multi_type_neutral_accept() {
        let inventory = vec![item(1, 9), emoticon_730(3, 1)];
        let give = vec![create_item(1), emoticon_730(3, 1)];
        let receive = vec![create_item(2), emoticon_730(4, 1)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn multi_game_single_type_bad_reject() {
        let inventory = vec![item(1, 9), card_730(3, 1), card_730(4, 1)];
        let give = vec![create_item(1), card_730(3, 1)];
        let receive = vec![create_item(2), card_730(4, 1)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn multi_game_single_type_neutral_accept() {
        let inventory = vec![item(1, 2), card_730(3, 1)];
        let give = vec![create_item(1), card_730(3, 1)];
        let receive = vec![create_item(2), card_730(4, 1)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_abrynos_was_wrong_neutral_accept() {
        let inventory = vec![
            create_item(1),
            item(2, 2),
            create_item(3),
            create_item(4),
            create_item(5),
        ];
        let give = vec![create_item(2)];
        let receive = vec![create_item(3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_donation_accept() {
        let inventory = vec![create_item(1)];
        let give = vec![create_item(1)];
        let mut gems = create_item(3);
        gems.asset_type = AssetType::SteamGems;
        let receive = vec![create_item(2), gems];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_multi_type_bad_reject() {
        let mut e3 = item(3, 9);
        e3.asset_type = AssetType::Emoticon;
        let mut e4 = create_item(4);
        e4.asset_type = AssetType::Emoticon;
        let inventory = vec![item(1, 9), e3, e4.clone()];
        let give = vec![create_item(1), e4];
        let mut e3r = create_item(3);
        e3r.asset_type = AssetType::Emoticon;
        let receive = vec![create_item(2), e3r];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_multi_type_neutral_accept() {
        let mut e3 = create_item(3);
        e3.asset_type = AssetType::Emoticon;
        let inventory = vec![item(1, 9), e3.clone()];
        let give = vec![create_item(1), e3];
        let mut e4 = create_item(4);
        e4.asset_type = AssetType::Emoticon;
        let receive = vec![create_item(2), e4];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_quantity_bad_reject() {
        let inventory = vec![create_item(1), create_item(2), create_item(3)];
        let give = inventory.clone();
        let receive = vec![item(4, 3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_quantity_bad_reject_2() {
        let inventory = vec![create_item(1), item(2, 2)];
        let give = inventory.clone();
        let receive = vec![item(3, 3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_quantity_neutral_accept() {
        let inventory = vec![item(1, 2), create_item(2)];
        let give = vec![create_item(1), create_item(2)];
        let receive = vec![item(3, 2)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_bad_reject() {
        let inventory = vec![create_item(1), create_item(2)];
        let give = vec![create_item(1)];
        let receive = vec![create_item(2)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_bad_with_overpaying_reject() {
        let inventory = vec![item(1, 2), item(2, 2), item(3, 2)];
        let give = vec![create_item(2)];
        let receive = vec![create_item(1), create_item(3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_big_difference_accept() {
        let inventory = vec![create_item(1), item(2, 5), create_item(3)];
        let give = vec![create_item(2)];
        let receive = vec![create_item(3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_big_difference_reject() {
        let inventory = vec![
            create_item(1),
            item(2, 2),
            item(3, 2),
            item(4, 3),
            item(5, 10),
        ];
        let give = vec![create_item(2), create_item(5)];
        let receive = vec![create_item(3), create_item(4)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_good_accept() {
        let inventory = vec![item(1, 2)];
        let give = vec![create_item(1)];
        let receive = vec![create_item(2)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_neutral_accept() {
        let inventory = vec![create_item(1)];
        let give = vec![create_item(1)];
        let receive = vec![create_item(2)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn single_game_single_type_neutral_with_overpaying_accept() {
        let inventory = vec![item(1, 2), item(2, 2)];
        let give = vec![create_item(2)];
        let receive = vec![create_item(1), create_item(3)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn taking_excessive_amount_of_single_card_can_still_be_fair_and_neutral() {
        let inventory = vec![
            item(1, 52),
            item(2, 73),
            item(3, 52),
            item(4, 47),
            create_item(5),
        ];
        let give = vec![item(2, 73)];
        let receive = vec![item(1, 9), item(3, 9), item(4, 8), item(5, 24), item(6, 23)];
        assert!(is_fair_exchange(&give, &receive));
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    #[test]
    fn cumulative_duplicate_give_beyond_inventory_rejects_without_panic() {
        // Each duplicate entry is individually satisfiable from the
        // single stack of 2, but together they ask for 3: this used
        // to panic (the reference throws); the decision is a plain reject.
        let inventory = vec![item(1, 2), item(2, 2)];
        let give = vec![item(1, 2), create_item(1)];
        let receive = vec![item(2, 3)];
        assert!(!is_trade_neutral_or_better(&inventory, &give, &receive));
        // A duplicate split that exactly consumes the stack is fine.
        let give = vec![create_item(1), create_item(1)];
        let receive = vec![item(1, 2)];
        assert!(is_trade_neutral_or_better(&inventory, &give, &receive));
    }

    fn card(class_id: u64, real_app_id: u32) -> Asset {
        let mut a = Asset::new(class_id);
        a.real_app_id = real_app_id;
        a
    }

    fn ctx(prefs: u8) -> TradeContext {
        TradeContext {
            partner_access: 0,
            partner_blacklisted: false,
            partner_is_bot: false,
            trading_preferences: prefs,
            matchable_types: [AssetType::TradingCard].into_iter().collect(),
            max_trade_hold_duration: 15,
        }
    }

    fn offer(give: Vec<Asset>, receive: Vec<Asset>) -> TradeOfferView {
        TradeOfferView {
            id: 1,
            other_id: 42,
            items_to_give: give,
            items_to_receive: receive,
        }
    }

    #[test]
    fn should_accept_blacklist_and_master_first() {
        use xrf_config::e_trading_preferences as p;
        let mut handled = std::collections::BTreeSet::new();
        let mut c = ctx(0);
        c.partner_blacklisted = true;
        assert_eq!(
            should_accept_trade(
                &offer(vec![card(1, 730)], vec![card(2, 730)]),
                &c,
                &[],
                None,
                &mut handled
            ),
            TradeResult::Blacklisted
        );
        let mut c = ctx(0);
        c.partner_access = 100;
        assert_eq!(
            should_accept_trade(
                &offer(vec![card(1, 730)], vec![]),
                &c,
                &[],
                None,
                &mut handled
            ),
            TradeResult::Accepted,
            "master trades are always accepted"
        );
        let _ = p::NONE;
    }

    #[test]
    fn should_accept_donation_matrix() {
        use xrf_config::e_trading_preferences as p;
        let mut handled = std::collections::BTreeSet::new();
        let donation = || offer(vec![], vec![card(2, 730)]);
        // No preferences: donations off, bot trades on -> a human
        // donation is rejected, a bot donation accepted.
        assert_eq!(
            should_accept_trade(&donation(), &ctx(0), &[], None, &mut handled),
            TradeResult::Rejected
        );
        let mut c = ctx(0);
        c.partner_is_bot = true;
        assert_eq!(
            should_accept_trade(&donation(), &c, &[], None, &mut handled),
            TradeResult::Accepted
        );
        // AcceptDonations alone accepts everyone.
        assert_eq!(
            should_accept_trade(
                &donation(),
                &ctx(p::ACCEPT_DONATIONS),
                &[],
                None,
                &mut handled
            ),
            TradeResult::Accepted
        );
        // AcceptDonations + DontAcceptBotTrades: humans yes, bots no.
        let mut c = ctx(p::ACCEPT_DONATIONS | p::DONT_ACCEPT_BOT_TRADES);
        assert_eq!(
            should_accept_trade(&donation(), &c, &[], None, &mut handled),
            TradeResult::Accepted
        );
        c.partner_is_bot = true;
        assert_eq!(
            should_accept_trade(&donation(), &c, &[], None, &mut handled),
            TradeResult::Rejected
        );
        // Empty/empty is a Steam glitch: try again.
        assert_eq!(
            should_accept_trade(
                &offer(vec![], vec![]),
                &ctx(p::ALL),
                &[],
                None,
                &mut handled
            ),
            TradeResult::TryAgain
        );
    }

    #[test]
    fn should_accept_matcher_rules() {
        use xrf_config::e_trading_preferences as p;
        let mut handled = std::collections::BTreeSet::new();
        let fair = || offer(vec![card(1, 730)], vec![card(2, 730)]);
        // Without SteamTradeMatcher, regular trades are rejected.
        assert_eq!(
            should_accept_trade(&fair(), &ctx(0), &[], None, &mut handled),
            TradeResult::Rejected
        );
        // Giving more stacks than received is rejected.
        let uneven = offer(vec![card(1, 730), card(3, 730)], vec![card(2, 730)]);
        assert_eq!(
            should_accept_trade(
                &uneven,
                &ctx(p::STEAM_TRADE_MATCHER | p::MATCH_EVERYTHING),
                &[],
                None,
                &mut handled
            ),
            TradeResult::Rejected
        );
        // A type outside MatchableTypes is rejected.
        let mut alien = card(1, 730);
        alien.asset_type = AssetType::Emoticon;
        let alien_offer = offer(vec![alien], vec![card(2, 730)]);
        assert_eq!(
            should_accept_trade(
                &alien_offer,
                &ctx(p::STEAM_TRADE_MATCHER | p::MATCH_EVERYTHING),
                &[],
                None,
                &mut handled
            ),
            TradeResult::Rejected
        );
        // MatchEverything accepts a fair, valid trade outright.
        assert_eq!(
            should_accept_trade(
                &fair(),
                &ctx(p::STEAM_TRADE_MATCHER | p::MATCH_EVERYTHING),
                &[],
                None,
                &mut handled
            ),
            TradeResult::Accepted
        );
    }

    #[test]
    fn should_accept_hold_duration_rules() {
        use xrf_config::e_trading_preferences as p;
        let mut handled = std::collections::BTreeSet::new();
        let c = ctx(p::STEAM_TRADE_MATCHER | p::MATCH_EVERYTHING);
        // 267420 is on the reference's sales blacklist: any hold rejects, an
        // unknown hold retries, no hold accepts.
        let blacklisted = || offer(vec![card(1, 267420)], vec![card(2, 267420)]);
        assert_eq!(
            should_accept_trade(&blacklisted(), &c, &[], Some(3), &mut handled),
            TradeResult::Rejected
        );
        assert_eq!(
            should_accept_trade(&blacklisted(), &c, &[], None, &mut handled),
            TradeResult::TryAgain
        );
        assert_eq!(
            should_accept_trade(&blacklisted(), &c, &[], Some(0), &mut handled),
            TradeResult::Accepted
        );
        assert!(trade_needs_hold_duration(&blacklisted(), &c));
        assert!(!trade_needs_hold_duration(
            &offer(vec![card(1, 730)], vec![card(2, 730)]),
            &c
        ));
    }

    #[test]
    fn should_accept_neutrality_and_retry_after_others() {
        use xrf_config::e_trading_preferences as p;
        let c = ctx(p::STEAM_TRADE_MATCHER);
        // Two copies of class 1, one of class 2: trading a spare class 1
        // for a second class 2 keeps the set's sorted amounts [1, 2].
        let mut spare = card(1, 730);
        spare.amount = 2;
        let inventory = vec![spare, card(2, 730)];
        let mut handled = std::collections::BTreeSet::new();
        let trade = || offer(vec![card(1, 730)], vec![card(2, 730)]);
        assert_eq!(
            should_accept_trade(&trade(), &c, &inventory, None, &mut handled),
            TradeResult::Accepted
        );
        // The same set in the same round defers to the next round.
        assert_eq!(
            should_accept_trade(&trade(), &c, &inventory, None, &mut handled),
            TradeResult::RetryAfterOthers
        );
        // Empty inventory fetch is a temporary failure.
        let mut handled = std::collections::BTreeSet::new();
        assert_eq!(
            should_accept_trade(&trade(), &c, &[], None, &mut handled),
            TradeResult::TryAgain
        );
    }

    #[test]
    fn complete_sets_selection() {
        // Game 730 has 5 cards per set; we hold 2 of each class, all
        // tradable: exactly 2 full sets (10 items) are taken.
        let mut inventory: Vec<Asset> = Vec::new();
        for class in 1..=5u64 {
            let mut a = card(class, 730);
            a.amount = 2;
            a.tradable = true;
            a.asset_id = 1000 + class;
            inventory.push(a);
        }
        // An incomplete game (3 classes only) and a non-craftable
        // game's full set are both ignored.
        for class in 1..=3u64 {
            let mut a = card(class, 570);
            a.tradable = true;
            inventory.push(a);
        }
        for class in 1..=5u64 {
            let mut a = card(class, 440);
            a.tradable = true;
            inventory.push(a);
        }
        let possibly: std::collections::BTreeSet<u32> = [730, 570].into_iter().collect();
        let counts: std::collections::BTreeMap<u32, u8> =
            [(730, 5), (570, 5)].into_iter().collect();
        let types: std::collections::BTreeSet<AssetType> =
            [AssetType::TradingCard].into_iter().collect();
        let taken = complete_set_items(&inventory, &possibly, &counts, &types);
        assert_eq!(taken.len(), 5, "one stack per class");
        assert!(taken.iter().all(|a| a.real_app_id == 730));
        assert_eq!(
            taken.iter().map(|a| a.amount).sum::<u32>(),
            10,
            "2 sets x 5 cards"
        );
        // Nothing is taken when the type is not configured.
        let no_types: std::collections::BTreeSet<AssetType> = std::collections::BTreeSet::new();
        assert!(complete_set_items(&inventory, &possibly, &counts, &no_types).is_empty());
        // Stacks split when only part of a stack is needed.
        let mut single: Vec<Asset> = Vec::new();
        for class in 1..=5u64 {
            let mut a = card(class, 730);
            a.amount = 3;
            a.tradable = true;
            single.push(a);
        }
        let counts3: std::collections::BTreeMap<u32, u8> = [(730, 5)].into_iter().collect();
        let taken = complete_set_items(&single, &possibly, &counts3, &types);
        assert_eq!(
            taken.iter().map(|a| a.amount).sum::<u32>(),
            15,
            "3 sets x 5 cards"
        );
    }
}
