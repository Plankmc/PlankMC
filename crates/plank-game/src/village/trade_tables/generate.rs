//! Offer generation from a trade set (M11e TR).
//!
//! `AbstractVillager.addOffersFromTradeSet`: the set's `amount` provider says how many
//! offers to make; the pool is walked by removing a random member each round (never with
//! duplicates in the shipped data); each trade's `getOffer` path builds the offer or drops
//! it. The Paper acquire event is asked before an offer is added: a cancel drops it but the
//! round still counts as found, exactly like the patched source.

use plank_items::components::ComponentType;

use crate::exploration::ExplorationMaps;
use crate::hooks::{GameHooks, Scope, VillagerAcquireTrade};
use crate::loot::random::{RandomSequences, RandomSource};

use super::data::{Trade, TradeCost, TradeData, trade_data};
use super::functions::{self, Outcome};
use crate::village::offers::{ItemCost, Offer};

/// The merchant offers are generated for: what the hooks and predicates read.
#[derive(Debug, Clone, Copy)]
pub struct MerchantInfo<'a> {
    /// The merchant's entity id.
    pub entity: i32,
    /// Its `minecraft:villager_profession` registry id.
    pub profession: i32,
    /// Its villager level (1 to 5).
    pub level: i32,
    /// Its `minecraft:villager_type` name (`minecraft:plains` on a fresh villager).
    pub villager_type: &'a str,
    /// Its position: the loot context's `ORIGIN`, where an exploration map searches from.
    pub origin: plank_types::BlockPos,
}

/// Generates the offers of trade set `set_id` from the shipped data.
///
/// Draws exactly the source draws: the amount, one pool index per round, and each chosen
/// trade's own draws. Hook calls draw nothing.
pub fn add_offers_from_trade_set(
    set_id: &str,
    info: &MerchantInfo<'_>,
    random: &mut dyn RandomSource,
    hooks: &dyn GameHooks,
    scope: Scope,
    maps: &dyn ExplorationMaps,
) -> Vec<Offer> {
    add_offers_from(trade_data(), set_id, info, random, hooks, scope, maps)
}

/// The random a trade set draws from (`LootContext.Builder.create(tradeSet.randomSequence())`):
/// the set's own sequence from `sequences`, or the level random when the set names none.
/// The one selection both offer-generation paths (the brain's and the merchant screen's)
/// share — never an entity's random.
pub fn trade_set_random<'a>(
    set_id: &str,
    sequences: &'a mut RandomSequences,
    level_random: &'a mut dyn RandomSource,
) -> &'a mut dyn RandomSource {
    match trade_set_sequence(set_id) {
        Some(sequence) => sequences.get(sequence),
        None => level_random,
    }
}

/// The random sequence the trade set `set_id` names, if any.
pub fn trade_set_sequence(set_id: &str) -> Option<&'static str> {
    trade_data().trade_set(set_id)?.random_sequence.as_deref()
}

/// [`add_offers_from_trade_set`] against any decoded data (tests build small documents).
pub(crate) fn add_offers_from(
    data: &TradeData,
    set_id: &str,
    info: &MerchantInfo<'_>,
    random: &mut dyn RandomSource,
    hooks: &dyn GameHooks,
    scope: Scope,
    maps: &dyn ExplorationMaps,
) -> Vec<Offer> {
    let Some(set) = data.trade_set(set_id) else {
        return Vec::new();
    };
    let members = set.trades.names_in(data);
    let amount = set.amount.get(random);
    let mut offers = Vec::new();
    let mut found = 0;
    if set.allow_duplicates {
        let mut potential: Vec<usize> = (0..members.len()).collect();
        while found < amount && !potential.is_empty() {
            let pick = pick_index(random, potential.len());
            let member = potential[pick];
            let trade = members[member];
            match data
                .trade(trade)
                .and_then(|trade| create_offer(trade, info, random, maps))
            {
                None => {
                    potential.remove(pick);
                }
                Some(offer) => {
                    if acquire(hooks, scope, info, member, &offer) {
                        offers.push(offer);
                    }
                    found += 1;
                }
            }
        }
    } else {
        let mut leftover: Vec<usize> = (0..members.len()).collect();
        while found < amount && !leftover.is_empty() {
            let pick = pick_index(random, leftover.len());
            let member = leftover.remove(pick);
            let Some(offer) = data
                .trade(members[member])
                .and_then(|trade| create_offer(trade, info, random, maps))
            else {
                continue;
            };
            if acquire(hooks, scope, info, member, &offer) {
                offers.push(offer);
            }
            found += 1;
        }
    }
    offers
}

/// `tryAcquireTrade`: asks the acquire event; a cancel drops the offer. The round still
/// counts as found either way (the caller increments `offersFound` after this returns).
fn acquire(
    hooks: &dyn GameHooks,
    scope: Scope,
    info: &MerchantInfo<'_>,
    trade: usize,
    _offer: &Offer,
) -> bool {
    let event = VillagerAcquireTrade {
        villager: info.entity,
        profession: info.profession,
        level: info.level,
        trade: i32::try_from(trade).unwrap_or(i32::MAX),
    };
    !hooks
        .ask(|hooks| hooks.villager_acquire_trade(scope, &event))
        .is_cancelled()
}

/// `random.nextInt(len)` as a list index.
fn pick_index(random: &mut dyn RandomSource, len: usize) -> usize {
    let bound = i32::try_from(len).unwrap_or(i32::MAX);
    usize::try_from(random.next_int_bounded(bound)).unwrap_or(0)
}

/// `VillagerTrade.getOffer`: the offer of one trade, `None` when a predicate or a modifier
/// drops it or a cost is empty.
pub fn create_offer(
    trade: &Trade,
    info: &MerchantInfo<'_>,
    random: &mut dyn RandomSource,
    maps: &dyn ExplorationMaps,
) -> Option<Offer> {
    if let Some(predicate) = &trade.merchant_predicate
        && !predicate.matches(info.villager_type)
    {
        return None;
    }
    let mut stack = trade.gives.create();
    for modifier in &trade.modifiers {
        // A trade offer allows `additional_cost_component`.
        let outcome = functions::apply(modifier, &mut stack, random, maps, info.origin, true);
        if outcome == Outcome::Discard {
            return None;
        }
    }
    let mut additional = match stack.get(ComponentType::ADDITIONAL_TRADE_COST) {
        Some(value) => value.as_int().unwrap_or(0),
        None => 0,
    };
    stack.remove(ComponentType::ADDITIONAL_TRADE_COST);
    if let Some(tag) = &trade.double_trade_price_enchantments {
        let stored =
            crate::village::offers::enchantment_levels(&stack, ComponentType::STORED_ENCHANTMENTS);
        if stored.keys().any(|id| {
            plank_items::registry::entry_of("minecraft:enchantment", *id)
                .is_some_and(|name| tag.contains(name))
        }) {
            additional *= 2;
        }
    }
    let buy = to_item_cost(&trade.wants, random, additional)?;
    let buy_b = match &trade.additional_wants {
        Some(cost) => Some(to_item_cost(cost, random, 0)?),
        None => None,
    };
    let max_uses = trade.max_uses.get(random).max(1);
    let xp = trade.xp.get(random).max(0);
    let price_multiplier = trade.reputation_discount.get(random).max(0.0);
    Some(Offer::new(
        buy,
        buy_b,
        stack,
        max_uses,
        xp,
        price_multiplier,
    ))
}

/// `TradeCost.toItemCost`: the count plus the added cost, clamped to the item's default
/// maximum stack size; `None` when that leaves nothing.
pub fn to_item_cost(
    cost: &TradeCost,
    random: &mut dyn RandomSource,
    additional: i32,
) -> Option<ItemCost> {
    let count = cost.count.get(random).wrapping_add(additional);
    let max = default_max_stack_size(cost.item);
    let count = count.clamp(0, max);
    if count < 1 {
        return None;
    }
    Some(ItemCost::new(cost.item, count, cost.components.clone()))
}

/// `Item.getDefaultMaxStackSize`: the item's `max_stack_size` default, 1 when absent.
pub fn default_max_stack_size(item: plank_items::ItemId) -> i32 {
    plank_items::defaults::of(item)
        .get(ComponentType::MAX_STACK_SIZE)
        .and_then(plank_items::ComponentValue::as_int)
        .unwrap_or(1)
}
