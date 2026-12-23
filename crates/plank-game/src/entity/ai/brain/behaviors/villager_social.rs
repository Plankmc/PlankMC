//! WG: the villager's social behaviors (M11e). The behaviors
//! `VillagerGoalPackages` puts in the daily and work packages that this package owns:
//! `SocializeAtBell`, `ShowTradesToPlayer`, `GiveGiftToHero` and `TradeWithVillager`.
//!
//! Each behavior follows the 26.3 source (see `dev-notes/m11e/notes/wg.md`): the same entry
//! conditions, the same draws from the same random source, and the same memory effects.
//! Per-instance state lives in the behavior's struct (carried by its
//! [`VillagerBehavior`] variant), never reconstructed from memories.
//!
//! One-shot behaviors run from [`trigger`]; timed ones (a duration drawn from `L` at start)
//! run through `check_extra`, `start`, `can_still_use`, `tick` and `stop`.
//!
//! WG orchestrates the social exchange only: the gossip container and its transfer are GP's
//! ([`crate::village::gossip`]), the golem summoning BR's
//! ([`crate::village::golem::gossip_tick`]), the special prices BJ's
//! (`villager_job::update_special_prices`), the item throwing BF's
//! ([`super::villager_farm::throw_half_stack`], [`super::villager_farm::throw_item`]) and the
//! offers ME's/TR's.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_types::Vec3;

use super::super::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use super::interact::EntityFilter;
use super::villager::VillagerBehavior;
use super::{block_distance_sqr, distance_sqr, set_walk_and_look, with_other_memories};
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::mob::Mob;
use crate::entity::mob::kinds::villager::{self, VillagerState};
use crate::loot::random::RandomSource;
use crate::village::gossip::GossipContainer;

#[cfg(test)]
#[path = "villager_social_tests.rs"]
mod tests;

// =============================================================================================
// Per-instance state
// =============================================================================================

/// `ShowTradesToPlayer`'s instance fields: the player's last held item, the assembled offers
/// it matches, the cycling counters and the look time.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShowTradesToPlayerState {
    /// `playerItemStack`, `None` while null (it becomes the held item, empty included, on the
    /// first tick).
    player_item: Option<ItemId>,
    /// `displayItems`: the assembled result of every matching offer.
    display_items: Vec<ItemStack>,
    /// `cycleCounter`.
    cycle_counter: i32,
    /// `displayIndex`.
    display_index: usize,
    /// `lookTime`.
    look_time: i32,
}

impl ShowTradesToPlayerState {
    /// `MAX_LOOK_TIME`: the look time once something is displayed.
    pub const MAX_LOOK_TIME: i32 = 900;
    /// `STARTING_LOOK_TIME`: the look time at start and without display.
    pub const STARTING_LOOK_TIME: i32 = 40;

    /// A fresh instance: nothing held, nothing displayed.
    pub const NEW: Self = Self {
        player_item: None,
        display_items: Vec::new(),
        cycle_counter: 0,
        display_index: 0,
        look_time: 0,
    };
}

/// `GiveGiftToHero`'s instance fields: the gift cooldown, whether this run gave its gift and
/// when the run started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GiveGiftToHeroState {
    /// `timeUntilNextGift`, starting at [`Self::MIN_TIME_BETWEEN_GIFTS`].
    time_until_next_gift: i32,
    /// `giftGivenDuringThisRun`.
    gift_given_during_this_run: bool,
    /// `timeSinceStart`.
    time_since_start: i64,
}

impl GiveGiftToHeroState {
    /// `MIN_TIME_BETWEEN_GIFTS`.
    pub const MIN_TIME_BETWEEN_GIFTS: i32 = 600;
    /// The bound of the `L.nextInt` of the gift interval.
    pub const TIME_BETWEEN_GIFTS_BOUND: i32 = 6001;
    /// `TIME_TO_DELAY_FOR_HEAD_TO_FINISH_TURNING`.
    pub const HEAD_TURN_DELAY: i64 = 20;
    /// How close the walk to a far hero needs to get, in blocks.
    pub const WALK_TO_HERO_RANGE: i32 = 5;
    /// `THROW_GIFT_AT_DISTANCE`.
    pub const THROW_GIFT_AT_DISTANCE: f64 = 5.0;
    /// `SPEED_MODIFIER`.
    pub const SPEED_MODIFIER: f32 = 0.5;

    /// A fresh instance: the first gift after 600 hero-visible attempts, no gift yet.
    pub const NEW: Self = Self {
        time_until_next_gift: Self::MIN_TIME_BETWEEN_GIFTS,
        gift_given_during_this_run: false,
        time_since_start: 0,
    };
}

/// `TradeWithVillager`'s instance field: the items this villager trades to its partner.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TradeWithVillagerState {
    /// `trades`: the partner's profession items minus its own.
    trades: Vec<ItemId>,
}

impl TradeWithVillagerState {
    /// A fresh instance: nothing to trade yet.
    pub const NEW: Self = Self { trades: Vec::new() };
}

// =============================================================================================
// Dispatch
// =============================================================================================

/// The one-shot dispatch: `SocializeAtBell` is the only social one-shot.
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = time;
    match kind {
        VillagerBehavior::SocializeAtBell => socialize_at_bell(cx, memories),
        _ => false,
    }
}

/// The timed `checkExtraStartConditions` of the social behaviors.
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    match kind {
        VillagerBehavior::ShowTradesToPlayer(state) => show_trades_check_extra(state, cx, memories),
        VillagerBehavior::GiveGiftToHero(state) => give_gift_check_extra(state, cx, memories),
        VillagerBehavior::TradeWithVillager(_) => trade_check_extra(cx, memories),
        _ => false,
    }
}

/// The timed `start` of the social behaviors.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    match kind {
        VillagerBehavior::ShowTradesToPlayer(state) => show_trades_start(state, memories),
        VillagerBehavior::GiveGiftToHero(state) => {
            give_gift_start(state, cx, memories, time);
        }
        VillagerBehavior::TradeWithVillager(state) => trade_start(state, cx, memories),
        _ => {}
    }
}

/// The timed `canStillUse` of the social behaviors.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    _time: i64,
) -> bool {
    match kind {
        VillagerBehavior::ShowTradesToPlayer(state) => {
            show_trades_can_still_use(state, cx, memories)
        }
        VillagerBehavior::GiveGiftToHero(state) => give_gift_can_still_use(state, cx, memories),
        VillagerBehavior::TradeWithVillager(_) => trade_check_extra(cx, memories),
        _ => false,
    }
}

/// The timed `tick` of the social behaviors.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    match kind {
        VillagerBehavior::ShowTradesToPlayer(state) => show_trades_tick(state, cx, memories),
        VillagerBehavior::GiveGiftToHero(state) => give_gift_tick(state, cx, memories, time),
        VillagerBehavior::TradeWithVillager(state) => trade_tick(state, cx, memories, time),
        _ => {}
    }
}

/// The timed `stop` of the social behaviors.
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    _time: i64,
) {
    match kind {
        VillagerBehavior::ShowTradesToPlayer(state) => show_trades_stop(state, cx, memories),
        VillagerBehavior::GiveGiftToHero(state) => give_gift_stop(state, cx, memories),
        VillagerBehavior::TradeWithVillager(_) => memories.erase(MemoryId::InteractionTarget),
        _ => {}
    }
}

// =============================================================================================
// Shared helpers
// =============================================================================================

/// The villager entity type id.
fn villager_type() -> i32 {
    crate::entity::types::type_id("minecraft:villager").unwrap_or(-1)
}

/// The villager record of the mob in `cx`.
fn villager_state<'a>(cx: &'a AiCx<'_, '_>) -> Option<&'a VillagerState> {
    villager::state(cx.mob.mob())
}

/// The villager record of the mob in `cx`, mutable.
fn villager_state_mut<'a>(cx: &'a mut AiCx<'_, '_>) -> Option<&'a mut VillagerState> {
    villager::state_mut(cx.mob.mob_mut())
}

/// `BlockPos.closerToCenterThan(Vec3, double)`: the block's centre is closer than `distance`.
fn closer_to_center(pos: plank_types::BlockPos, point: Vec3, distance: f64) -> bool {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    center.distance_squared(point) < distance * distance
}

/// The profession id of the mob (`minecraft:none` when it is not a villager).
fn profession(cx: &AiCx<'_, '_>) -> u32 {
    villager_state(cx).map_or(0, |state| state.data.profession)
}

/// `profession().is(FARMER)`.
fn is_farmer(cx: &AiCx<'_, '_>) -> bool {
    villager::data::profession_id("farmer") == Some(profession(cx))
}

// =============================================================================================
// SocializeAtBell
// =============================================================================================

/// `SocializeAtBell.create()`: one level-random draw in a hundred, at the meeting point and
/// in its dimension, picks the closest visible villager within 32 squared and walks to it.
fn socialize_at_bell(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    if !memories.is_registered(MemoryId::WalkTarget)
        || !memories.is_registered(MemoryId::LookTarget)
        || !memories.check(MemoryId::MeetingPoint, MemoryStatus::ValuePresent)
        || !memories.check(
            MemoryId::NearestVisibleLivingEntities,
            MemoryStatus::ValuePresent,
        )
        || !memories.check(MemoryId::InteractionTarget, MemoryStatus::ValueAbsent)
    {
        return false;
    }
    if cx.mob.l().next_int_bounded(100) != 0 {
        return false;
    }
    let Some((dimension, point)) = meeting_point(memories) else {
        return false;
    };
    let body = cx.mob.base().pos;
    if dimension != cx.mob.environment().dimension || !closer_to_center(point, body, 4.0) {
        return false;
    }
    let filter = EntityFilter::Type("minecraft:villager");
    if memories
        .find_visible(cx, &mut |facts| filter.test(facts))
        .is_none()
    {
        return false;
    }
    let found = memories.find_visible(cx, &mut |facts| {
        filter.test(facts) && distance_sqr(facts.pos, body) <= 32.0
    });
    if let Some(target) = found {
        memories.set(
            MemoryId::InteractionTarget,
            MemoryValue::Entity(target.entity),
        );
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Entity(target.entity, true)),
        );
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Entity(target.entity, false),
                speed: 0.3,
                close_enough: 1,
            }),
        );
    }
    true
}

/// The meeting point memory as its dimension and block.
fn meeting_point(memories: &Memories) -> Option<(String, plank_types::BlockPos)> {
    match memories.get(MemoryId::MeetingPoint) {
        Some(MemoryValue::GlobalPos { dimension, pos }) => Some((dimension.clone(), *pos)),
        _ => None,
    }
}

// =============================================================================================
// ShowTradesToPlayer
// =============================================================================================

/// `checkExtraStartConditions`: an alive adult villager within 17 squared of an alive player
/// interaction target.
fn show_trades_check_extra(
    _state: &mut ShowTradesToPlayerState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    let Some(target) = memories.entity(MemoryId::InteractionTarget) else {
        return false;
    };
    let Some(facts) = cx.mob.living(target) else {
        return false;
    };
    facts.is_player
        && cx.mob.is_alive()
        && facts.alive
        && !cx.mob.mob().is_baby()
        && distance_sqr(cx.mob.base().pos, facts.pos) <= 17.0
}

/// `canStillUse`: the start conditions, a positive look time and a still present target.
fn show_trades_can_still_use(
    state: &mut ShowTradesToPlayerState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    show_trades_check_extra(state, cx, memories)
        && state.look_time > 0
        && memories.has(MemoryId::InteractionTarget)
}

/// `start`: look at the target, counters zeroed, the starting look time.
fn show_trades_start(state: &mut ShowTradesToPlayerState, memories: &mut Memories) {
    let _ = look_at_target(memories);
    state.cycle_counter = 0;
    state.display_index = 0;
    state.look_time = ShowTradesToPlayerState::STARTING_LOOK_TIME;
}

/// `lookAtTarget`: the look target is the interaction target's eyes.
fn look_at_target(memories: &mut Memories) -> Option<EntityRef> {
    let target = memories.entity(MemoryId::InteractionTarget)?;
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Entity(target, true)),
    );
    Some(target)
}

/// `tick`: display the offers matching the player's held item, cycle them, then count the
/// look time down.
fn show_trades_tick(
    state: &mut ShowTradesToPlayerState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) {
    let Some(target) = look_at_target(memories) else {
        return;
    };
    find_items_to_display(state, cx, target);
    if state.display_items.is_empty() {
        clear_held_item(cx);
        state.look_time = state
            .look_time
            .min(ShowTradesToPlayerState::STARTING_LOOK_TIME);
    } else {
        display_cycling_items(state, cx);
    }
    state.look_time -= 1;
}

/// `findItemsToDisplay`: when the player's main-hand item changed, rebuild the display from
/// the offers that cost it; a non-empty display resets the look time and shows its first item.
fn find_items_to_display(
    state: &mut ShowTradesToPlayerState,
    cx: &mut AiCx<'_, '_>,
    trading_partner: EntityRef,
) {
    let Some(player_view) = cx.mob.living(trading_partner) else {
        return;
    };
    let held_now = player_view.hands[0];
    // An unchanged held item keeps the current display untouched: no rebuild
    // and no look-time reset on this tick.
    if state.player_item == Some(held_now) {
        return;
    }
    state.player_item = Some(held_now);
    state.display_items.clear();
    if held_now == ItemId::AIR {
        return;
    }
    rebuild_display_from_offers(state, cx);
    if state.display_items.is_empty() {
        return;
    }
    state.look_time = ShowTradesToPlayerState::MAX_LOOK_TIME;
    show_the_leading_offer(state, cx);
}

/// `updateDisplayItems`: every in-stock offer whose cost A or B is the held item, in offer
/// order, its assembled result (`villager.getOffers()` generates the offers first).
fn rebuild_display_from_offers(state: &mut ShowTradesToPlayerState, cx: &mut AiCx<'_, '_>) {
    super::villager_job::ensure_offers(cx);
    let Some(held) = state.player_item else {
        return;
    };
    let Some(offers) = villager_state(cx).and_then(|state| state.offers.as_ref()) else {
        return;
    };
    for offer in offers.offers() {
        if !offer.is_out_of_stock()
            && (offer.base_cost_a.item == held
                || offer.cost_b.as_ref().is_some_and(|cost| cost.item == held))
        {
            state.display_items.push(offer.result.clone());
        }
    }
}

/// `displayFirstItem`.
fn show_the_leading_offer(state: &ShowTradesToPlayerState, cx: &mut AiCx<'_, '_>) {
    if let Some(stack) = state.display_items.first() {
        display_as_held_item(cx, stack.clone());
    }
}

/// `displayCyclingItems`: with at least two items, every 40 ticks the display advances.
fn display_cycling_items(state: &mut ShowTradesToPlayerState, cx: &mut AiCx<'_, '_>) {
    if state.display_items.len() < 2 {
        return;
    }
    state.cycle_counter += 1;
    if state.cycle_counter < 40 {
        return;
    }
    state.display_index += 1;
    state.cycle_counter = 0;
    if state.display_index >= state.display_items.len() {
        state.display_index = 0;
    }
    let stack = state.display_items[state.display_index].clone();
    display_as_held_item(cx, stack);
}

/// `clearHeldItem`: an empty main hand with the default drop chance.
fn clear_held_item(cx: &mut AiCx<'_, '_>) {
    crate::entity::mob::pickup::replace_item_slot(
        cx.mob,
        EquipmentSlot::Mainhand,
        ItemStack::EMPTY,
    );
    let mob = cx.mob.mob_mut();
    mob.mob.drop_chances.set(EquipmentSlot::Mainhand, 0.085);
}

/// `displayAsHeldItem`: the item in the main hand, never dropped.
fn display_as_held_item(cx: &mut AiCx<'_, '_>, stack: ItemStack) {
    crate::entity::mob::pickup::replace_item_slot(cx.mob, EquipmentSlot::Mainhand, stack);
    let mob = cx.mob.mob_mut();
    mob.mob.drop_chances.set(EquipmentSlot::Mainhand, 0.0);
}

/// `stop`: forget the target, clear the hand and the stored player item.
fn show_trades_stop(
    state: &mut ShowTradesToPlayerState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) {
    memories.erase(MemoryId::InteractionTarget);
    clear_held_item(cx);
    state.player_item = None;
}

// =============================================================================================
// GiveGiftToHero
// =============================================================================================

/// The `minecraft:hero_of_the_village` effect id.
fn hero_of_the_village() -> Option<u32> {
    plank_data::effects::mob_effect_id("minecraft:hero_of_the_village").map(u32::from)
}

/// `isHero`: the player has the hero of the village effect (through the player port).
fn is_hero(cx: &AiCx<'_, '_>, player: EntityRef) -> bool {
    let EntityRef::Player(id) = player else {
        return false;
    };
    let Some(hero) = hero_of_the_village() else {
        return false;
    };
    cx.mob
        .players
        .living(id)
        .is_some_and(|living| living.effects.contains(&hero))
}

/// `getNearestTargetableHero`: the nearest visible player, when it is a hero.
fn nearest_targetable_hero(cx: &AiCx<'_, '_>, memories: &Memories) -> Option<EntityRef> {
    let player = memories.entity(MemoryId::NearestVisiblePlayer)?;
    is_hero(cx, player).then_some(player)
}

/// `checkExtraStartConditions`: a visible hero, then the gift cooldown (which only counts
/// down while a hero is visible).
fn give_gift_check_extra(
    state: &mut GiveGiftToHeroState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    if nearest_targetable_hero(cx, memories).is_none() {
        return false;
    }
    if state.time_until_next_gift > 0 {
        state.time_until_next_gift -= 1;
        return false;
    }
    true
}

/// `start`: the run begins, the hero becomes the interaction target and is looked at.
fn give_gift_start(
    state: &mut GiveGiftToHeroState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    state.gift_given_during_this_run = false;
    state.time_since_start = time;
    let Some(player) = nearest_targetable_hero(cx, memories) else {
        return;
    };
    memories.set(MemoryId::InteractionTarget, MemoryValue::Entity(player));
    look_at_entity(memories, player);
}

/// `canStillUse`: a visible hero and no gift given in this run.
fn give_gift_can_still_use(
    state: &GiveGiftToHeroState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    !state.gift_given_during_this_run && nearest_targetable_hero(cx, memories).is_some()
}

/// `tick`: look at the hero; throw the gift within five blocks after the head turn delay,
/// otherwise walk to it.
fn give_gift_tick(
    state: &mut GiveGiftToHeroState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let Some(hero) = nearest_targetable_hero(cx, memories) else {
        return;
    };
    look_at_entity(memories, hero);
    if !within_throwing_distance(cx, hero) {
        set_walk_and_look(
            memories,
            PositionTracker::Entity(hero, true),
            GiveGiftToHeroState::SPEED_MODIFIER,
            GiveGiftToHeroState::WALK_TO_HERO_RANGE,
        );
        return;
    }
    if time - state.time_since_start <= GiveGiftToHeroState::HEAD_TURN_DELAY {
        return;
    }
    throw_gift(cx, hero);
    state.gift_given_during_this_run = true;
}

/// `BehaviorUtils.lookAtEntity`: the look target is the entity's eyes.
fn look_at_entity(memories: &mut Memories, entity: EntityRef) {
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Entity(entity, true)),
    );
}

/// `isWithinThrowingDistance`: the block positions are closer than five.
fn within_throwing_distance(cx: &AiCx<'_, '_>, player: EntityRef) -> bool {
    let Some(facts) = cx.mob.living(player) else {
        return false;
    };
    let player_pos = super::containing(facts.pos);
    block_distance_sqr(cx.mob.base().block_pos(), player_pos)
        < GiveGiftToHeroState::THROW_GIFT_AT_DISTANCE * GiveGiftToHeroState::THROW_GIFT_AT_DISTANCE
}

/// `throwGift`: the profession's gift table rolled at the villager, every stack thrown at the
/// hero.
fn throw_gift(cx: &mut AiCx<'_, '_>, player: EntityRef) {
    let Some(target) = cx.mob.living(player).map(|facts| facts.pos) else {
        return;
    };
    for stack in gift_stacks(cx) {
        super::villager_farm::throw_item(cx.mob, stack, target);
    }
}

/// The stacks of the gift table of this villager (`dropFromGiftLootTable`): the GIFT loot
/// context (origin and this entity), rolled through the table's random sequence.
fn gift_stacks(cx: &mut AiCx<'_, '_>) -> Vec<ItemStack> {
    let table = gift_table(cx);
    let Some(this) = crate::enchant::location::facts_from_world(
        cx.mob.world.as_dyn(),
        EntityRef::Stored(cx.mob.id),
    ) else {
        return Vec::new();
    };
    let origin = super::containing(cx.mob.base().pos);
    let params = crate::loot::eval::EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    crate::loot::entity::roll(cx.mob.world, table, 0, &params, origin, 0.0)
}

/// `getLootTableToThrow`: the baby gift, else the profession's table (`unemployed_gift` for a
/// missing entry: `none`, `nitwit` and unknown professions).
fn gift_table(cx: &AiCx<'_, '_>) -> &'static str {
    if cx.mob.mob().is_baby() {
        return "minecraft:gameplay/hero_of_the_village/baby_gift";
    }
    let name = villager::data::registry_name(villager::data::PROFESSIONS, profession(cx));
    match name {
        "minecraft:armorer" => concat!("minecraft:gameplay/hero_of_the_village/", "armorer_gift"),
        "minecraft:butcher" => concat!("minecraft:gameplay/hero_of_the_village/", "butcher_gift"),
        "minecraft:cartographer" => {
            concat!(
                "minecraft:gameplay/hero_of_the_village/",
                "cartographer_gift"
            )
        }
        "minecraft:cleric" => concat!("minecraft:gameplay/hero_of_the_village/", "cleric_gift"),
        "minecraft:farmer" => concat!("minecraft:gameplay/hero_of_the_village/", "farmer_gift"),
        "minecraft:fisherman" => {
            concat!("minecraft:gameplay/hero_of_the_village/", "fisherman_gift")
        }
        "minecraft:fletcher" => {
            concat!("minecraft:gameplay/hero_of_the_village/", "fletcher_gift")
        }
        "minecraft:leatherworker" => {
            concat!(
                "minecraft:gameplay/hero_of_the_village/",
                "leatherworker_gift"
            )
        }
        "minecraft:librarian" => {
            concat!("minecraft:gameplay/hero_of_the_village/", "librarian_gift")
        }
        "minecraft:mason" => concat!("minecraft:gameplay/hero_of_the_village/", "mason_gift"),
        "minecraft:shepherd" => {
            concat!("minecraft:gameplay/hero_of_the_village/", "shepherd_gift")
        }
        "minecraft:toolsmith" => {
            concat!("minecraft:gameplay/hero_of_the_village/", "toolsmith_gift")
        }
        "minecraft:weaponsmith" => {
            concat!(
                "minecraft:gameplay/hero_of_the_village/",
                "weaponsmith_gift"
            )
        }
        _ => "minecraft:gameplay/hero_of_the_village/unemployed_gift",
    }
}

/// `stop`: draw the next gift interval from the level random and forget the targets.
fn give_gift_stop(state: &mut GiveGiftToHeroState, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    state.time_until_next_gift = GiveGiftToHeroState::MIN_TIME_BETWEEN_GIFTS
        + cx.mob
            .l()
            .next_int_bounded(GiveGiftToHeroState::TIME_BETWEEN_GIFTS_BOUND);
    memories.erase(MemoryId::InteractionTarget);
    memories.erase(MemoryId::WalkTarget);
    memories.erase(MemoryId::LookTarget);
}

// =============================================================================================
// TradeWithVillager
// =============================================================================================

/// `checkExtraStartConditions` and `canStillUse`: the interaction target is a living,
/// visible villager.
fn trade_check_extra(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let Some(target) = memories.entity(MemoryId::InteractionTarget) else {
        return false;
    };
    let Some(facts) = cx.mob.living(target) else {
        return false;
    };
    if facts.type_id != villager_type() || !facts.alive {
        return false;
    }
    memories.contains_visible(cx, target)
}

/// `start`: the pair looks and walks at each other, and the tradable items are chosen.
fn trade_start(state: &mut TradeWithVillagerState, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
    let Some(target) = memories.entity(MemoryId::InteractionTarget) else {
        return;
    };
    lock_gaze_and_walk_to_each_other(cx, memories, target);
    state.trades = figure_out_trades(cx, target);
}

/// `BehaviorUtils.lockGazeAndWalkToEachOther(body, target, 0.5F, 2)`: both look at the
/// other's eyes and walk to each other.
fn lock_gaze_and_walk_to_each_other(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    target: EntityRef,
) {
    let me = EntityRef::Stored(cx.mob.id);
    set_walk_and_look(memories, PositionTracker::Entity(target, true), 0.5, 2);
    with_other_memories(cx, target, |other| {
        set_walk_and_look(other, PositionTracker::Entity(me, true), 0.5, 2);
    });
}

/// `figureOutWhatIAmWillingToTrade`: the partner's requested items minus its own.
fn figure_out_trades(cx: &mut AiCx<'_, '_>, target: EntityRef) -> Vec<ItemId> {
    let EntityRef::Stored(id) = target else {
        return Vec::new();
    };
    let target_items = cx
        .mob
        .with_other_ai(id, |_, mob| requested_items(mob))
        .unwrap_or_default();
    let own_items = requested_items(cx.mob.mob());
    target_items
        .into_iter()
        .filter(|item| !own_items.contains(item))
        .collect()
}

/// A villager's profession requested items as item ids, in metadata order.
fn requested_items(mob: &Mob) -> Vec<ItemId> {
    let Some(state) = villager::state(mob) else {
        return Vec::new();
    };
    villager::data::profession_metadata(state.data.profession)
        .requested_items
        .iter()
        .filter_map(|name| ItemId::from_name(name))
        .collect()
}

/// `tick`: near enough, keep the pair locked, gossip, and hand over food, wheat or trade
/// items.
fn trade_tick(
    state: &mut TradeWithVillagerState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let Some(target) = memories.entity(MemoryId::InteractionTarget) else {
        return;
    };
    let Some(facts) = cx.mob.living(target) else {
        return;
    };
    if distance_sqr(cx.mob.base().pos, facts.pos) > 5.0 {
        return;
    }
    lock_gaze_and_walk_to_each_other(cx, memories, target);
    gossip(cx, memories, target, time);
    let farmer = is_farmer(cx);
    if has_excess_food(cx) && (farmer || target_wants_more_food(cx, target)) {
        super::villager_farm::throw_half_stack(
            cx.mob,
            |stack| stack.has(ComponentType::VILLAGER_FOOD),
            facts.pos,
        );
    }
    if farmer && count_item(cx, "minecraft:wheat") > half_stack("minecraft:wheat") {
        super::villager_farm::throw_half_stack(
            cx.mob,
            |stack| stack.item().name() == "minecraft:wheat",
            facts.pos,
        );
    }
    if !state.trades.is_empty() && inventory_has_any(cx, &state.trades) {
        let trades = &state.trades;
        super::villager_farm::throw_half_stack(
            cx.mob,
            |stack| trades.contains(&stack.item()),
            facts.pos,
        );
    }
}

/// `hasExcessFood`.
fn has_excess_food(cx: &AiCx<'_, '_>) -> bool {
    villager_state(cx).is_some_and(VillagerState::has_excess_food)
}

/// `target.wantsMoreFood()`.
fn target_wants_more_food(cx: &mut AiCx<'_, '_>, target: EntityRef) -> bool {
    let EntityRef::Stored(id) = target else {
        return false;
    };
    cx.mob
        .with_other_ai(id, |_, mob| {
            villager::state(mob).is_some_and(VillagerState::wants_more_food)
        })
        .unwrap_or(false)
}

/// `inventory.countItem(item)`.
fn count_item(cx: &AiCx<'_, '_>, name: &str) -> i32 {
    let Some(item) = ItemId::from_name(name) else {
        return 0;
    };
    let Some(state) = villager_state(cx) else {
        return 0;
    };
    let mut count = 0;
    for slot in 0..villager::data::VillagerInventory::SLOTS {
        let stack = state.inventory.get_item(slot);
        if stack.item() == item {
            count += stack.count();
        }
    }
    count
}

/// `item.getDefaultMaxStackSize() / 2` (the wheat threshold).
fn half_stack(name: &str) -> i32 {
    ItemId::from_name(name).map_or(0, |item| ItemStack::of(item, 1).max_stack_size() / 2)
}

/// `inventory.hasAnyOf(items)`.
fn inventory_has_any(cx: &AiCx<'_, '_>, items: &[ItemId]) -> bool {
    villager_state(cx).is_some_and(|state| {
        state
            .inventory
            .has_any_matching(|stack| items.contains(&stack.item()))
    })
}

/// `Villager.gossip(level, target, timestamp)`: the exchange with GP's container when both
/// cooldowns allow it, then the golem tick and the trading player's special prices.
fn gossip(cx: &mut AiCx<'_, '_>, memories: &mut Memories, target: EntityRef, time: i64) {
    let EntityRef::Stored(id) = target else {
        return;
    };
    let Some((mut target_gossips, mut target_last)) = other_gossips(cx, id) else {
        return;
    };
    let mut random = cx.mob.e().clone();
    let moved = {
        let Some(state) = villager_state_mut(cx) else {
            return;
        };
        state.gossips.exchange(
            &mut target_gossips,
            &mut state.last_gossip_time,
            &mut target_last,
            &mut random,
            time,
        )
    };
    *cx.mob.e() = random;
    let _ = cx.mob.with_other_ai(id, |_, mob| {
        if let Some(other) = villager::state_mut(mob) {
            other.last_gossip_time = target_last;
        }
    });
    let Some(moved) = moved else {
        return;
    };
    crate::village::golem::gossip_tick(cx, memories);
    let trading = villager_state(cx).and_then(|state| state.trading_player);
    if let Some(player) = trading
        && moved > 0
    {
        super::villager_job::update_special_prices(cx, player);
    }
}

/// The gossip container and last exchange time of another villager.
fn other_gossips(cx: &mut AiCx<'_, '_>, id: i32) -> Option<(GossipContainer, i64)> {
    cx.mob
        .with_other_ai(id, |_, mob| {
            villager::state(mob).map(|state| (state.gossips.clone(), state.last_gossip_time))
        })
        .flatten()
}
