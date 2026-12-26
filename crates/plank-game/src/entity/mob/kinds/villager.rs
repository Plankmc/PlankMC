//! `minecraft:villager` (M11e VC): the villager record and its hook table.
//!
//! [`VillagerState`] is the entity-owned state `Villager` and `AbstractVillager` keep: the
//! synched [`VillagerData`] with its finalized flag and unhappy counter, the merchant's
//! offers and inventory, the gossip container, the experience, restock and gossip clocks.
//! [`data`] holds the shared data records (the villager data codec, the inventory container
//! and the profession metadata).
//!
//! **Record.** The saved keys are `Offers` (when the list exists), `Inventory`, then
//! `VillagerData`, `VillagerDataFinalized`, `FoodLevel`, `Gossips`, `Xp`, `LastRestock`,
//! `LastGossipDecay` and `RestocksToday`. A `VillagerData` compound (or a true finalized flag)
//! marks the data finalized. Every key the kind does not own stays an unknown key of the base
//! record, so a villager file round-trips.
//!
//! **Metadata.** `DATA_UNHAPPY_COUNTER`, `DATA_VILLAGER_DATA` (the serializer's wire form) and
//! `DATA_VILLAGER_DATA_FINALIZED`; the shared mob sync writes the baby and age-locked flags of
//! the ageable record.
//!
//! **Behaviour.** The constructor's navigation (doors, floating, fire maluses) and loot
//! pickup; `finalizeSpawn` (a bred villager loses its profession, the type comes from the
//! biome unless finalized, and the ageable part never spawns a baby); the unhappy counter and
//! the gossip decay clock; the food/breeding points; the restock counters; the level-up
//! threshold; the lightning conversion to a witch and the zombie infection; the biome-weighted
//! child; the sounds and the never-despawn rule.
//!
//! The brain's packages and schedules are in [`crate::entity::ai::brain::villager`];
//! `refresh_brain` installs the ones of the villager's age and profession.

pub mod data;

#[cfg(test)]
mod tests;

use plank_items::ItemStack;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::super::breeding::BreedOffspring;
use super::super::convert::{ConversionParams, convert_to_gated, convert_to_with};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::behaviors::villager_job::{
    poi_releasable, update_special_prices_mob,
};
use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::entity::lightning::ThunderOutcome;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, EntityZap, SpawnReason, TransformReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::village::poi::{PoiManager, PoiOccupancyHooks};
use crate::world::BlockWorld;
use data::{PROFESSIONS, TYPES, VillagerData, VillagerInventory, registry_id};

/// `Villager`'s fields (the `AbstractVillager` part first, as its save order).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VillagerState {
    /// `offers` (`Offers`); `None` while the merchant has no list.
    pub offers: Option<crate::village::offers::MerchantOffers>,
    /// `inventory` (`Inventory`, eight slots).
    pub inventory: VillagerInventory,
    /// `DATA_VILLAGER_DATA` (`VillagerData`).
    pub data: VillagerData,
    /// `DATA_VILLAGER_DATA_FINALIZED` (`VillagerDataFinalized`).
    pub finalized: bool,
    /// `foodLevel` (`FoodLevel`).
    pub food_level: i8,
    /// `gossips` (`Gossips`).
    pub gossips: crate::village::gossip::GossipContainer,
    /// `villagerXp` (`Xp`).
    pub xp: i32,
    /// `lastRestockGameTime` (`LastRestock`).
    pub last_restock: i64,
    /// `lastGossipDecayTime` (`LastGossipDecay`).
    pub last_gossip_decay: i64,
    /// `numberOfRestocksToday` (`RestocksToday`).
    pub restocks_today: i32,
    /// `DATA_UNHAPPY_COUNTER` (synched, not saved).
    pub unhappy_counter: i32,
    /// `tradingPlayer`'s entity id (not saved).
    pub trading_player: Option<i32>,
    /// `Villager.updateSpecialPrices` ran for the trading player: the open menu must be
    /// refreshed from this list and resent the offers packet (not saved). The application
    /// consumes it; the brain sets it.
    pub resend_offers: bool,
    /// `lastTradedPlayer`'s entity id (not saved): the reputation event waits for the next
    /// AI step.
    pub last_traded_player: Option<i32>,
    /// `lastGossipTime` (not saved): the last gossip exchange.
    pub last_gossip_time: i64,
    /// `lastRestockCheckDay` (not saved): the timeline period of the last restock check.
    pub last_restock_check_day: i64,
    /// A brain rebuild is due (not saved): a profession change asks for one through
    /// `refresh_brain`, and the next AI step does it.
    pub brain_refresh: bool,
}

impl VillagerState {
    /// `Villager.BREEDING_FOOD_THRESHOLD`: the food points a pair needs.
    pub const BREEDING_FOOD_THRESHOLD: i32 = 12;
    /// `Villager.TIME_SINCE_SLEEPING_FOR_GOLEM_SPAWNING`.
    pub const TIME_SINCE_SLEEPING_FOR_GOLEM_SPAWNING: i64 = 24000;
    /// The restock cooldown: a second restock needs 2400 ticks since the first.
    pub const RESTOCK_COOLDOWN: i64 = 2400;
    /// The half day after which a restock check resets the day.
    pub const HALF_DAY: i64 = 12000;
    /// `setUnhappy()`'s counter.
    pub const UNHAPPY_TICKS: i32 = 40;

    /// `readAdditionalSaveData`: `AbstractVillager`'s offers and inventory, then `Villager`'s
    /// own keys. A `VillagerData` compound (or the finalized flag) marks the data finalized.
    pub fn load(&mut self, nbt: &Compound) {
        self.offers = crate::village::offers::MerchantOffers::from_nbt(nbt);
        self.inventory.load(nbt);
        let data = nbt.compound("VillagerData");
        if nbt.boolean("VillagerDataFinalized").unwrap_or(false) || data.is_some() {
            self.finalized = true;
            if let Some(data) = data {
                self.data = VillagerData::read(data);
            }
        }
        self.food_level = nbt.byte("FoodLevel").unwrap_or(0);
        self.gossips.load(nbt);
        self.xp = nbt.int("Xp").unwrap_or(0);
        self.last_restock = nbt.long("LastRestock").unwrap_or(0);
        self.last_gossip_decay = nbt.long("LastGossipDecay").unwrap_or(0);
        self.restocks_today = nbt.int("RestocksToday").unwrap_or(0);
    }

    /// `addAdditionalSaveData` in vanilla's order.
    pub fn save(&self, out: &mut Compound) {
        if let Some(offers) = &self.offers {
            offers.write(out);
        }
        self.inventory.save(out);
        out.insert("VillagerData", Tag::Compound(self.data.write()));
        out.insert("VillagerDataFinalized", self.finalized);
        out.insert("FoodLevel", self.food_level);
        self.gossips.save(out);
        out.insert("Xp", self.xp);
        out.insert("LastRestock", self.last_restock);
        out.insert("LastGossipDecay", self.last_gossip_decay);
        out.insert("RestocksToday", self.restocks_today);
    }

    /// `setVillagerData`: a profession change drops the offer list.
    pub fn set_data(&mut self, data: VillagerData) {
        if self.data.profession != data.profession {
            self.offers = None;
        }
        self.data = data;
    }

    /// `setVillagerDataFinalized`.
    pub fn set_finalized(&mut self, finalized: bool) {
        self.finalized = finalized;
    }

    /// `isTrading`: a customer is using the merchant.
    pub const fn is_trading(&self) -> bool {
        self.trading_player.is_some()
    }

    /// `setTradingPlayer`'s field write (the merchant screen is ME's).
    pub fn set_trading_player(&mut self, player: Option<i32>) {
        self.trading_player = player;
    }

    /// `stopTrading`: no customer.
    pub fn stop_trading(&mut self) {
        self.trading_player = None;
    }

    /// `shouldIncreaseLevel`: a level below 5 whose XP reached its next threshold.
    pub fn should_increase_level(&self) -> bool {
        VillagerData::can_level_up(self.data.level)
            && self.xp >= VillagerData::max_xp_per_level(self.data.level)
    }

    /// `increaseMerchantCareer`'s data part: the level up. The trade update of the new level
    /// is TR's. Returns whether the level changed.
    pub fn increase_level(&mut self) -> bool {
        if !self.should_increase_level() {
            return false;
        }
        self.set_data(self.data.with_level(self.data.level + 1));
        true
    }

    /// `allowedToRestock`: the first restock of the day, or a second one after the cooldown.
    pub const fn allowed_to_restock(&self, game_time: i64) -> bool {
        self.restocks_today == 0
            || (self.restocks_today < 2 && game_time > self.last_restock + Self::RESTOCK_COOLDOWN)
    }

    /// `restock`'s clock part: the restock time and the day's count. The offer resets and the
    /// demand update are TR's.
    pub fn note_restock(&mut self, game_time: i64) {
        self.last_restock = game_time;
        self.restocks_today += 1;
    }

    /// `catchUpDemand`'s missed updates (`2 - numberOfRestocksToday`, at least 0): the
    /// offers' uses reset once and the demand updates that many times.
    pub const fn missed_restock_updates(&self) -> i32 {
        let missed = 2 - self.restocks_today;
        if missed > 0 { missed } else { 0 }
    }

    /// `catchUpDemand`'s offer part for `missed` missed restocks (captured before the
    /// new-day reset zeroes the count): reset the uses, then update the demand per miss.
    pub fn catch_up_demand(
        &mut self,
        missed: i32,
        hooks: &dyn crate::hooks::GameHooks,
        scope: crate::hooks::Scope,
        villager: i32,
    ) {
        if let Some(offers) = self.offers.as_mut() {
            offers.catch_up_demand(missed, hooks, scope, villager);
        }
    }

    /// `resetNumberOfRestocks`'s data part (after the catch-up demand).
    pub fn reset_restocks_today(&mut self) {
        self.restocks_today = 0;
    }

    /// `shouldRestock`'s clock part: the new-day check (the half day, or the timeline period
    /// advancing) resets the restock time and count; returns whether the villager may restock
    /// now and whether a new day began (the caller then runs the catch-up demand for the
    /// missed restocks captured before this call). Whether an offer needs it is TR's.
    pub fn restock_clock_advance(&mut self, game_time: i64, current_day: i64) -> (bool, bool) {
        let half_day_passed = self.last_restock + Self::HALF_DAY;
        let mut new_day = game_time > half_day_passed;
        new_day |= self.last_restock_check_day > 0 && current_day > self.last_restock_check_day;
        self.last_restock_check_day = current_day;
        if new_day {
            self.last_restock = game_time;
            self.reset_restocks_today();
        }
        (self.allowed_to_restock(game_time), new_day)
    }

    /// [`Self::restock_clock_advance`]'s allowed part.
    pub fn restock_clock(&mut self, game_time: i64, current_day: i64) -> bool {
        self.restock_clock_advance(game_time, current_day).0
    }

    /// `maybeDecayGossip`: at the first call it only records the time, after the interval it
    /// decays the container and records it again (`GossipContainer.maybeDecay`).
    pub fn maybe_decay_gossip(&mut self, game_time: i64) {
        self.gossips
            .maybe_decay(&mut self.last_gossip_decay, game_time);
    }

    /// The food points of the inventory.
    pub fn count_food_points(&self) -> i32 {
        self.inventory.count_food_points()
    }

    /// `hungry`: below the breeding threshold.
    pub const fn hungry(&self) -> bool {
        self.food_level < 12
    }

    /// `canBreed`: enough food, awake, adult.
    pub fn can_breed(&self, sleeping: bool, age: i32) -> bool {
        i32::from(self.food_level) + self.count_food_points() >= Self::BREEDING_FOOD_THRESHOLD
            && !sleeping
            && age == 0
    }

    /// `hasExcessFood`: 24 points or more in the inventory.
    pub fn has_excess_food(&self) -> bool {
        self.count_food_points() >= 24
    }

    /// `wantsMoreFood`: fewer than 12 points in the inventory.
    pub fn wants_more_food(&self) -> bool {
        self.count_food_points() < 12
    }

    /// `hasFarmSeeds`: a stack in `#minecraft:villager_plantable_seeds`.
    pub fn has_farm_seeds(&self) -> bool {
        self.inventory.has_any_matching(|stack| {
            item_tagged(stack.item(), "minecraft:villager_plantable_seeds")
        })
    }

    /// `eatUntilFull`: eats inventory food, slot by slot, until the food level is full.
    pub fn eat_until_full(&mut self) {
        if !self.hungry() {
            return;
        }
        for slot in 0..VillagerInventory::SLOTS {
            let stack = self.inventory.get_item(slot);
            let Some(nutrition) = VillagerInventory::food_nutrition(&stack) else {
                continue;
            };
            let count = stack.count();
            let mut to_remove = 0;
            for _ in 0..count {
                #[allow(clippy::cast_possible_truncation, reason = "Java's byte narrowing")]
                {
                    self.food_level = (i32::from(self.food_level) + nutrition) as i8;
                }
                to_remove += 1;
                if !self.hungry() {
                    self.inventory.remove_item(slot, to_remove);
                    return;
                }
            }
            self.inventory.remove_item(slot, to_remove);
        }
    }

    /// `eatAndDigestFood`: fill up, then consume 12 points.
    pub fn eat_and_digest_food(&mut self) {
        self.eat_until_full();
        #[allow(clippy::cast_possible_truncation, reason = "Java's byte narrowing")]
        {
            self.food_level = (i32::from(self.food_level) - 12) as i8;
        }
    }

    /// `wantsToPickUp(level, stack)`: a pick-up item, villager food, or the profession's
    /// requested item, if the inventory has room.
    pub fn wants_to_pick_up(&self, stack: &ItemStack) -> bool {
        let item = stack.item();
        (item_tagged(item, "minecraft:villager_picks_up")
            || VillagerInventory::food_nutrition(stack).is_some()
            || VillagerInventory::profession_wants(self.data.profession, item))
            && self.inventory.can_add_item(stack)
    }

    /// `getPlayerReputation`: the weighted sum of the stored gossip (each value times its
    /// type's weight).
    pub fn player_reputation(&self, player_uuid: u128) -> i32 {
        use crate::village::gossip::GossipType;
        let reputation = self.gossips.reputation_of(player_uuid);
        GossipType::ALL
            .iter()
            .map(|kind| reputation.get(*kind) * kind.weight())
            .sum()
    }
}

/// Whether `item` is in item tag `tag`.
fn item_tagged(item: plank_items::ItemId, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:item", tag)
        .is_some_and(|t| t.contains(u32::from(item.raw())))
}

/// The villager fields of `mob`.
pub fn state(mob: &Mob) -> Option<&VillagerState> {
    match &mob.species {
        Species::Villager(state) => Some(state),
        _ => None,
    }
}

/// The villager fields of `mob`, mutable.
pub fn state_mut(mob: &mut Mob) -> Option<&mut VillagerState> {
    match &mut mob.species {
        Species::Villager(state) => Some(state),
        _ => None,
    }
}

/// `Villager`'s hooks: VC overrides only the hooks it implements.
pub struct Hooks;

impl super::e1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        pos: plank_types::Vec3,
        yaw: f32,
    ) {
        finalize(fin, group, pos, yaw);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        type_id: i32,
        reason: SpawnReason,
        pos: plank_types::BlockPos,
        l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, type_id, reason, pos, l)
    }

    fn custom_server_ai_step(&self, cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
        custom_server_ai_step(cx, brain);
    }

    fn post_tick(&self, cx: &mut MobCtx<'_>) {
        post_tick(cx);
    }

    fn on_hurt(&self, cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
        on_hurt(cx, source, outcome);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, type_id: i32) -> super::super::sounds::MobSoundSet {
        sounds(mob, type_id)
    }

    fn thunder_hit(&self, cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
        thunder_hit(cx, bolt)
    }

    fn remove_when_far_away(
        &self,
        species: &super::super::species::Species,
        named: bool,
        tick_count: i32,
    ) -> Option<bool> {
        remove_when_far_away(species, named, tick_count)
    }

    fn get_breed_offspring(&self, cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
        get_breed_offspring(cx, partner)
    }
}

/// `registerGoals` of a fresh villager: the navigation of `Villager` and `AbstractVillager`,
/// and the brain (the spec is baby- or adult-specific; the age is only known at spawn/load,
/// so [`custom_server_ai_step`] swaps it). The constructor draws the sensor delays from the
/// entity random afterwards (`delay_sensors`), like the other brain mobs.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    let _ = type_id;
    ai.navigation.set_can_open_doors(true);
    ai.navigation.set_can_float(true);
    ai.navigation.set_malus(PathType::FireInNeighbor, 16.0);
    ai.navigation.set_malus(PathType::Fire, -1.0);
    ai.brain = Some(Box::new(Brain::new(
        &crate::entity::ai::brain::villager::neutral_spec(false),
        &mut crate::util::java_random::JavaRandom::new(0),
    )));
}

/// `finalizeSpawn` of `Villager`: a bred villager is unemployed, the type comes from the
/// biome unless the data is finalized, then `AbstractVillager`'s group data (never a baby)
/// and the ageable and mob rolls.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: plank_types::Vec3,
    yaw: f32,
) {
    let _ = yaw;
    if fin.reason == SpawnReason::Breeding
        && let Some(state) = state_mut(fin.mob)
    {
        state.set_data(
            state
                .data
                .with_profession(registry_id(PROFESSIONS, "minecraft:none")),
        );
    }
    finalize_villager_type(fin, pos);
    // `AbstractVillager.finalizeSpawn`: `new AgeableMobGroupData(false)`.
    group.ageable.get_or_insert_with(|| GameAgeableGroup {
        should_spawn_baby: false,
        ..GameAgeableGroup::default()
    });
    fin.generic(group);
}

/// `AgeableMobGroupData` of the spawn module.
type GameAgeableGroup = super::super::spawn::AgeableGroup;

/// `VillagerDataHolder.finalizeVillagerType`: the type of the biome at `pos`, once.
fn finalize_villager_type(fin: &mut Finalize<'_, '_>, pos: plank_types::Vec3) {
    if state(fin.mob).is_none_or(|state| state.finalized) {
        return;
    }
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of the position")]
    let block = plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let biome = crate::environment::biome_zoom::biome_at(&*fin.world, block);
    let biome_name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome))
        .unwrap_or("minecraft:plains");
    let villager_type = registry_id(TYPES, super::zombie_villager::type_for_biome(biome_name));
    if let Some(state) = state_mut(fin.mob) {
        state.data.villager_type = villager_type;
        state.finalized = true;
    }
}

/// `Mob.checkMobSpawnRules` for the villager (the shared on-ground placement): a spawner, or
/// a sturdy floor. The floor test is the monsters' shared one, whose light rule a villager's
/// default `isValidSpawn` does not have (a known small difference).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    let _ = (type_id, l);
    matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner)
        || super::zombie::valid_spawn_floor(world.state(plank_types::BlockPos::new(
            pos.x,
            pos.y - 1,
            pos.z,
        )))
}

/// `customServerAiStep`: the brain tick, the last trade's reputation event and particles, the
/// raid splash roll, and the end of a trade with no offers.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        if refresh_needed(cx.mob, brain) {
            brain.stop_all(cx);
            refresh_brain(cx.mob, brain);
        }
        brain.tick(cx);
    }
    // `lastTradedPlayer`: the TRADE reputation event and the happy particles. Like
    // `onReputationEventFrom`, the event then refreshes the trading player's special
    // prices when the trader is still the source's customer.
    let traded = state_mut(cx.mob.mob_mut()).and_then(|state| state.last_traded_player.take());
    if let Some(player) = traded {
        let uuid = player_uuid(cx.mob, player);
        if let Some(uuid) = uuid
            && let Some(state) = state_mut(cx.mob.mob_mut())
        {
            state
                .gossips
                .on_reputation_event(crate::village::gossip::ReputationEvent::Trade, uuid);
        }
        let trading = state(cx.mob.mob()).and_then(|state| state.trading_player);
        if trading == Some(player) {
            update_special_prices_mob(cx.mob, player);
        }
        cx.mob.entity_event(14);
    }
    // The raid splash roll is drawn every tick (its outcome is RS's): keep the entity
    // random's sequence exact.
    if !cx.mob.mob().mob.no_ai {
        let _roll = cx.mob.e().next_int(100);
    }
    let stop = state(cx.mob.mob()).is_some_and(|state| {
        state.is_trading()
            && state
                .offers
                .as_ref()
                .is_none_or(crate::village::offers::MerchantOffers::is_empty)
    });
    if stop && let Some(state) = state_mut(cx.mob.mob_mut()) {
        state.stop_trading();
    }
}

/// Whether the brain's packages no longer match the villager (a fresh brain, an age change
/// or a profession change): the caller stops its running behaviors before [`refresh_brain`],
/// as the source's `refreshBrain` does.
pub(crate) fn refresh_needed(mob: &MobCtx<'_>, brain: &Brain) -> bool {
    use crate::entity::ai::brain::activity::Activity;
    !brain.has_schedule()
        || brain.has_activity(Activity::Play) != mob.mob().is_baby()
        || state(mob.mob()).is_some_and(|state| state.brain_refresh)
}

/// `Villager.refreshBrain`: the brain is rebuilt from the profession's provider (PLAY for a
/// baby, the work and core packages of the profession for an adult) and the schedule is set
/// again. A spec swap keeps the memories and the sensor countdowns (a known difference: the
/// source makes a new brain whose sensors draw their delays from the entity random again;
/// see `docs/known-differences.md`).
pub(crate) fn refresh_brain(mob: &mut MobCtx<'_>, brain: &mut Brain) {
    use crate::entity::ai::brain::villager::{
        ADULT_SCHEDULE, BABY_SCHEDULE, neutral_farmer_spec, neutral_spec,
    };
    let baby = mob.mob().is_baby();
    let farmer = state(mob.mob()).is_some_and(|state| {
        crate::entity::mob::kinds::villager::data::profession_metadata(state.data.profession)
            .held_job_site
            == Some(crate::village::poi::PoiKind::Farmer)
    });
    let spec = if baby {
        neutral_spec(true)
    } else if farmer {
        neutral_farmer_spec()
    } else {
        neutral_spec(false)
    };
    brain.rebuild(&spec);
    brain.set_schedule(if baby { BABY_SCHEDULE } else { ADULT_SCHEDULE });
    if let Some(state) = state_mut(mob.mob_mut()) {
        state.brain_refresh = false;
    }
}

/// `Villager.tick`'s tail: the unhappy counter and the gossip decay clock.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    count_down_unhappy(cx);
    decay_gossip_and_sync(cx);
}

/// The unhappy counter's countdown.
pub(crate) fn count_down_unhappy(cx: &mut MobCtx<'_>) {
    let unhappy = state(cx.mob()).map_or(0, |state| state.unhappy_counter);
    if unhappy > 0 {
        if let Some(state) = state_mut(cx.mob_mut()) {
            state.unhappy_counter = unhappy - 1;
        }
        let type_id = cx.type_id();
        if let Some(slot) = index(type_id, "DATA_UNHAPPY_COUNTER") {
            let value = state(cx.mob()).map_or(0, |state| state.unhappy_counter);
            cx.base_mut()
                .data
                .set_typed(type_id, slot, DataValue::Int(value));
        }
    }
}

/// `maybeDecayGossip`, and the synched values following the record.
pub(crate) fn decay_gossip_and_sync(cx: &mut MobCtx<'_>) {
    let type_id = cx.type_id();
    let game_time = cx.game_time();
    if let Some(state) = state_mut(cx.mob_mut()) {
        state.maybe_decay_gossip(game_time);
    }
    // Profession, level and finalized changes (job site, level up, cure) reach the clients:
    // the synched values follow the record every tick; unchanged values stay clean.
    if let Some((unhappy, villager, finalized)) =
        state(cx.mob()).map(|state| (state.unhappy_counter, state.data, state.finalized))
    {
        sync_fields(
            type_id,
            unhappy,
            villager,
            finalized,
            &mut cx.base_mut().data,
        );
    }
}

/// A sleeping villager's `getAmbientSound` is silent.
pub fn mutes_ambient(mob: &Mob) -> bool {
    state(mob).is_some() && mob.mob.sleeping_pos.is_some()
}

/// `AbstractVillager.playCelebrateSound` and the villager's sounds: a trading villager sounds
/// its trade (a sleeping one is muted by [`mutes_ambient`]).
pub fn sounds(mob: &Mob, type_id: i32) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    let _ = type_id;
    let trading = state(mob).is_some_and(VillagerState::is_trading);
    let ambient = if trading {
        sound_id("minecraft:entity.villager.trade")
    } else {
        sound_id("minecraft:entity.villager.ambient")
    };
    MobSoundSet {
        ambient,
        hurt: sound_id("minecraft:entity.villager.hurt"),
        death: sound_id("minecraft:entity.villager.death"),
        step: None,
    }
}

/// `setUnhappy`: the counter and the refusal sound.
fn set_unhappy(cx: &mut MobCtx<'_>) {
    if let Some(state) = state_mut(cx.mob_mut()) {
        state.unhappy_counter = VillagerState::UNHAPPY_TICKS;
    }
    let type_id = cx.type_id();
    if let Some(slot) = index(type_id, "DATA_UNHAPPY_COUNTER") {
        let value = state(cx.mob()).map_or(0, |state| state.unhappy_counter);
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Int(value));
    }
    let pitch = super::super::sounds::voice_pitch(cx);
    if let Some(sound) = super::super::sounds::sound_id("minecraft:entity.villager.no") {
        cx.sound(sound, 1.0, pitch);
    }
}

/// `mobInteract`: the trade gating; a baby refuses with the unhappy counter, no offers
/// consume the interaction, else the trade starts (the merchant screen is ME's).
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    let spawn_egg = plank_items::ItemId::from_name("minecraft:villager_spawn_egg") == Some(item);
    let trading = state(cx.mob()).is_some_and(VillagerState::is_trading);
    if spawn_egg || !cx.is_alive() || trading || cx.is_sleeping() {
        return InteractionResult::Pass;
    }
    if cx.mob().is_baby() {
        set_unhappy(cx);
        return InteractionResult::Success(SwingSource::Client);
    }
    // `mobInteract` counts the talk on the main hand, offers or not.
    if hand == Hand::Main {
        cx.world
            .context()
            .award
            .award_stat(player, crate::award::stat::TALKED_TO_VILLAGER, 1);
    }
    let no_offers = state(cx.mob())
        .and_then(|state| state.offers.as_ref())
        .is_none_or(crate::village::offers::MerchantOffers::is_empty);
    if hand == Hand::Main && no_offers {
        set_unhappy(cx);
    }
    if no_offers {
        return InteractionResult::Consume;
    }
    start_trading(cx, player);
    InteractionResult::Success(SwingSource::Client)
}

/// `startTrading`: the special prices (TR) then the customer.
fn start_trading(cx: &mut MobCtx<'_>, player: i32) {
    if let Some(state) = state_mut(cx.mob_mut()) {
        state.set_trading_player(Some(player));
    }
}

/// The console's line about a villager that lightning turns into a witch.
fn log_struck(cx: &mut MobCtx<'_>, bolt: i32) {
    let context = cx.world.context();
    let (Some(victim), Some(at)) = (
        context.entities.get(cx.id).cloned(),
        context.entities.get(bolt).map(|bolt| bolt.base.pos),
    ) else {
        return;
    };
    context.events.entities.push(EntityEvent::VillagerStruck {
        victim: Box::new(victim),
        bolt,
        bolt_pos: at,
    });
}

/// `Villager.thunderHit`: outside peaceful, a villager struck by lightning becomes a witch
/// (Paper's `EntityZapEvent` may cancel, then the base hit), with the witch finalized as a
/// conversion, persistent, and the villager's POIs released.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    const REPLACEMENT: &str = "minecraft:witch";
    if cx.world.context_ref().environment.difficulty == 0 {
        return ThunderOutcome::Base;
    }
    let Some(to_type) = crate::entity::types::type_id(REPLACEMENT) else {
        return ThunderOutcome::Base;
    };
    let mut cancelled = false;
    let converted = convert_to_gated(
        cx,
        to_type,
        TransformReason::Lightning,
        ConversionParams::single(false, false),
        |cx, converted| {
            super::super::spawn::finalize_spawn(
                &mut *cx.world,
                converted,
                SpawnReason::Lightning,
                &mut SpawnGroupData::default(),
            );
            if let EntityKind::Mob(mob) = &mut converted.kind {
                mob.mob.persistence_required = true;
            }
        },
        |cx, _| {
            let event = EntityZap {
                entity: cx.id,
                bolt,
                replacement_type: REPLACEMENT,
            };
            let hooks = cx.hooks();
            let scope = cx.world.context_ref().hook_scope();
            cancelled = matches!(
                hooks.ask(|hooks| hooks.entity_zap(scope, &event)),
                Decision::Cancel
            );
            if !cancelled {
                log_struck(cx, bolt);
                release_all_pois(&mut *cx.world, cx.id);
            }
            !cancelled
        },
    );
    if converted.is_some() || cancelled {
        ThunderOutcome::Handled
    } else {
        ThunderOutcome::Base
    }
}

/// A place a villager gives back (`Villager.releasePoi`): where the memory points and what may
/// stand there (`Villager.POI_MEMORIES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoiClaim {
    /// The place.
    pub pos: BlockPos,
    /// The memory that holds it.
    pub memory: MemoryId,
    /// The villager's profession: its job site must be one of that profession.
    pub profession: u32,
    /// The villager's entity id, for the ticket hooks.
    pub villager: i32,
}

impl PoiClaim {
    /// Frees the ticket when a place of a fitting type is there. `false` when the records of
    /// the place are not loaded, so nothing was decided yet.
    pub fn release_in<H: PoiOccupancyHooks>(&self, pois: &mut PoiManager<H>) -> bool {
        if !pois.is_loaded(self.pos) {
            return false;
        }
        if pois
            .get_type(self.pos)
            .is_some_and(|kind| poi_releasable(self.memory, kind, self.profession))
        {
            let _ = pois.release(self.pos, self.villager);
        }
        true
    }
}

/// `Villager.releasePoi`: gives the place of one memory back, in the level of the memory. A
/// place of another level, or whose records are not loaded, is left to the application.
pub fn release_poi(world: &mut dyn BlockWorld, dimension: &str, claim: PoiClaim) {
    if dimension == world.context_ref().environment.dimension
        && world
            .poi_manager()
            .is_none_or(|pois| claim.release_in(pois))
    {
        return;
    }
    world
        .context()
        .events
        .entities
        .push(EntityEvent::ReleasePoi {
            dimension: dimension.to_owned(),
            claim,
        });
}

/// `Villager.tellWitnessesThatIWasMurdered`: every villager the dead one could see gets the
/// `VILLAGER_KILLED` gossip about the entity behind the damage, be it a player or a mob.
/// Nothing without such an entity, and nothing for another mob.
pub fn tell_witnesses(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {
    let Some(murderer) = source.causing else {
        return;
    };
    let Some(uuid) = entity_uuid(world, murderer) else {
        return;
    };
    let Some((type_id, mob)) = stored_mob(world, id) else {
        return;
    };
    if state(mob).is_none() {
        return;
    }
    let Some(mut ai) = mob.ai.take() else {
        return;
    };
    let (_, _, brain, mut parts) = ai.split();
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = MobCtx {
        world: &mut *world,
        players: &mut players,
        id,
    };
    let witnesses = brain.map_or_else(Vec::new, |brain| {
        brain
            .memories
            .find_all_visible(&mut parts.cx(&mut cx), &mut |facts| {
                facts.type_id == type_id
            })
    });
    if let Some((_, mob)) = stored_mob(world, id) {
        mob.ai = Some(ai);
    }
    for witness in witnesses {
        let EntityRef::Stored(witness) = witness.entity else {
            continue;
        };
        // `onReputationEventFrom`: the gossip lands at once, and when the murderer is this
        // witness's trading player its prices refresh too (the application has the live
        // player's hero effect). Read the customer first, the gossip second.
        let trading = stored_mob(world, witness)
            .and_then(|(_, mob)| state(mob))
            .and_then(|state| state.trading_player);
        let refresh =
            trading.filter(|trading| entity_uuid(world, EntityRef::Player(*trading)) == Some(uuid));
        if let Some((_, mob)) = stored_mob(world, witness)
            && let Some(state) = state_mut(mob)
        {
            state.gossips.on_reputation_event(
                crate::village::gossip::ReputationEvent::VillagerKilled,
                uuid,
            );
        }
        // The same-tick price tail, in the death handling's own place in the event queue.
        if let Some(player) = refresh {
            world
                .context()
                .events
                .entities
                .push(EntityEvent::MerchantPrices {
                    merchant: witness,
                    player,
                });
        }
    }
}

/// The stored mob `id` with its type id.
fn stored_mob(world: &mut dyn BlockWorld, id: i32) -> Option<(i32, &mut Mob)> {
    let entity = world.context().entities.get_mut(id)?;
    let type_id = entity.base.type_id;
    match &mut entity.kind {
        EntityKind::Mob(mob) => Some((type_id, mob)),
        _ => None,
    }
}

/// `Villager.releaseAllPois`: the `HOME`, `JOB_SITE`, `POTENTIAL_JOB_SITE` and
/// `MEETING_POINT` tickets, in this order. The memories stay. Nothing for another mob.
pub fn release_all_pois(world: &mut dyn BlockWorld, id: i32) {
    const MEMORIES: [MemoryId; 4] = [
        MemoryId::Home,
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::MeetingPoint,
    ];
    let Some(EntityKind::Mob(mob)) = world.context_ref().entities.get(id).map(|e| &e.kind) else {
        return;
    };
    let (Some(state), Some(brain)) = (
        state(mob),
        mob.ai.as_ref().and_then(|ai| ai.brain.as_deref()),
    ) else {
        return;
    };
    let profession = state.data.profession;
    let claims = MEMORIES.map(|memory| match brain.memories.get(memory) {
        Some(MemoryValue::GlobalPos { dimension, pos }) => Some((
            dimension.clone(),
            PoiClaim {
                pos: *pos,
                memory,
                profession,
                villager: id,
            },
        )),
        _ => None,
    });
    for (dimension, claim) in claims.into_iter().flatten() {
        release_poi(world, &dimension, claim);
    }
}

/// The places the living villagers of the level still remember (`HOME`, `JOB_SITE`,
/// `POTENTIAL_JOB_SITE` and `MEETING_POINT`, in this level): the holder set a loaded
/// chunk's saved tickets are reconciled against (see
/// [`PoiManager::reconcile_chunk`](crate::village::poi::PoiManager::reconcile_chunk)).
/// A dead villager holds nothing; neither does one of another level.
pub fn poi_holders(world: &dyn BlockWorld) -> Vec<PoiClaim> {
    const MEMORIES: [MemoryId; 4] = [
        MemoryId::Home,
        MemoryId::JobSite,
        MemoryId::PotentialJobSite,
        MemoryId::MeetingPoint,
    ];
    let dimension = world.context_ref().environment.dimension;
    let mut claims = Vec::new();
    for entity in world.context_ref().entities.iter() {
        if !entity.base.is_alive() {
            continue;
        }
        let EntityKind::Mob(mob) = &entity.kind else {
            continue;
        };
        let (Some(state), Some(brain)) = (
            state(mob),
            mob.ai.as_ref().and_then(|ai| ai.brain.as_deref()),
        ) else {
            continue;
        };
        let profession = state.data.profession;
        let villager = entity.base.id;
        for memory in MEMORIES {
            if let Some(MemoryValue::GlobalPos {
                dimension: held_dimension,
                pos,
            }) = brain.memories.get(memory)
                && held_dimension == dimension
            {
                claims.push(PoiClaim {
                    pos: *pos,
                    memory,
                    profession,
                    villager,
                });
            }
        }
    }
    claims
}

/// `Villager.actuallyHurt`'s reputation part: the hurt adds `VILLAGER_HURT` gossip about the
/// mob responsible for the damage (`resolveMobResponsibleForDamage`: a living source, not
/// `#no_anger`), and a responsible player angers the villager (entity event 13, through
/// `setLastHurtByMob`).
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let responsible = crate::entity::mob::living::responsible_mob(cx.world.as_dyn(), cx.id, source);
    if let Some(by) = responsible
        && let Some(uuid) = entity_uuid(cx.world.as_dyn(), by)
        && let Some(state) = state_mut(cx.mob_mut())
    {
        state
            .gossips
            .on_reputation_event(crate::village::gossip::ReputationEvent::VillagerHurt, uuid);
    }
    // `onReputationEventFrom`'s tail: the trading player who hurt the villager sees the
    // raised prices at once.
    if let Some(EntityRef::Player(player)) = responsible {
        let trading = state(cx.mob()).and_then(|state| state.trading_player);
        if trading == Some(player) {
            update_special_prices_mob(cx, player);
        }
    }
    if matches!(responsible, Some(EntityRef::Player(_))) && cx.is_alive() {
        cx.entity_event(13);
    }
}

/// The UUID of a stored entity or player (the reputation events' source). The level answers,
/// not the player port: a hurt runs without the port.
fn entity_uuid(world: &dyn BlockWorld, entity: EntityRef) -> Option<u128> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .map(|facts| facts.uuid),
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map(|entity| entity.base.uuid),
    }
}

/// The UUID of the player `id` through the port.
fn player_uuid(cx: &MobCtx<'_>, id: i32) -> Option<u128> {
    cx.players.living(id).map(|living| living.uuid)
}

/// `AbstractVillager.die`'s end: the dead merchant has no customer. Nothing for another mob.
pub fn stop_trading_at_death(world: &mut dyn BlockWorld, id: i32) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        match &mut mob.species {
            Species::Villager(state) => state.stop_trading(),
            Species::WanderingTrader(state) => state.trading_player = None,
            _ => {}
        }
    }
}

/// `removeWhenFarAway`: a villager never despawns.
pub fn remove_when_far_away(
    species: &super::super::species::Species,
    named: bool,
    tick_count: i32,
) -> Option<bool> {
    let _ = (named, tick_count);
    matches!(species, Species::Villager(_)).then_some(false)
}

/// `Villager.getBreedOffspring`: the child's type is the biome's (half the time), this
/// parent's (a quarter) or the partner's (a quarter); it is born finalized and unemployed.
pub fn get_breed_offspring(cx: &mut MobCtx<'_>, partner: i32) -> BreedOffspring {
    let roll = cx.e().next_double();
    let own = state(cx.mob()).map_or_else(VillagerData::default, |state| state.data);
    let partner_data = match cx
        .world
        .context_ref()
        .entities
        .get(partner)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Mob(mob)) => state(mob).map(|state| state.data),
        _ => None,
    };
    let villager_type = if roll < 0.5 {
        let block = cx.base().block_pos();
        let biome = crate::environment::biome_zoom::biome_at(&*cx.world, block);
        let biome_name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|registry| registry.entry(biome))
            .unwrap_or("minecraft:plains");
        registry_id(TYPES, super::zombie_villager::type_for_biome(biome_name))
    } else if roll < 0.75 {
        own.villager_type
    } else {
        partner_data.unwrap_or(own).villager_type
    };
    let Some(type_id) = crate::entity::types::type_id("minecraft:villager") else {
        return BreedOffspring::Generic;
    };
    let pos = cx.base().pos;
    let mut baby = super::super::spawn::create(cx.world, type_id, pos);
    if let EntityKind::Mob(mob) = &mut baby.kind
        && let Some(state) = state_mut(mob)
    {
        state.data = VillagerData::new(
            villager_type,
            registry_id(PROFESSIONS, "minecraft:none"),
            state.data.level,
        );
        state.finalized = true;
    }
    BreedOffspring::Child(Box::new(baby))
}

/// `Zombie.killedEntity`'s villager infection, run for a zombie-family killer: Paper's
/// `E.nextDouble() * 100 < chance` (hard 100, normal 50, else 0) is drawn before the victim
/// check; a villager victim converts to a zombie villager that takes its data, gossip, offers
/// and XP over. Returns whether the victim's death drops go on (false when it converted).
pub fn zombie_killed_entity(cx: &mut MobCtx<'_>, victim: i32, _source: &DamageSource) -> bool {
    let chance = match cx.world.context_ref().environment.difficulty {
        3 => 100.0,
        2 => 50.0,
        _ => 0.0,
    };
    let roll = cx.e().next_double() * 100.0;
    if roll >= chance {
        return true;
    }
    let is_villager = matches!(
        cx.world.context_ref().entities.get(victim).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if matches!(mob.species, Species::Villager(_))
    );
    if !is_villager {
        return true;
    }
    let Some(to_type) = crate::entity::types::type_id("minecraft:zombie_villager") else {
        return true;
    };
    let silent = cx.base().silent;
    let pos = cx.base().block_pos();
    let mut victim_cx = MobCtx {
        world: &mut *cx.world,
        players: &mut *cx.players,
        id: victim,
    };
    let converted = convert_to_with(
        &mut victim_cx,
        to_type,
        TransformReason::Infection,
        ConversionParams::single(true, true),
        |vcx, converted| {
            let Some(old) = state(vcx.mob()).cloned() else {
                return;
            };
            let mut group = SpawnGroupData {
                zombie: Some(super::super::spawn::ZombieGroup {
                    baby: false,
                    can_spawn_jockey: true,
                    tried_camel_husk: false,
                }),
                ..SpawnGroupData::default()
            };
            super::super::spawn::finalize_spawn(
                &mut *vcx.world,
                converted,
                SpawnReason::Infection,
                &mut group,
            );
            let mut offers = Compound::new();
            if let Some(list) = &old.offers {
                list.write(&mut offers);
            }
            let mut gossip = Compound::new();
            old.gossips.save(&mut gossip);
            if let EntityKind::Mob(mob) = &mut converted.kind
                && let super::super::species::Species::ZombieVillager(zombie) = &mut mob.species
            {
                zombie.villager = old.data;
                zombie.finalized = old.finalized;
                zombie.offers = offers.get("Offers").cloned();
                zombie.gossips = gossip.get("Gossips").cloned();
                zombie.xp = old.xp;
            }
            super::super::spawn::sync_data(converted);
            if !silent {
                vcx.world
                    .context()
                    .events
                    .push(crate::world::events::WorldEvent::LevelEvent {
                        event: 1026,
                        pos,
                        data: 0,
                        global: false,
                        except: None,
                    });
            }
        },
    );
    converted.is_none()
}

/// The synched values the record decides (VC): the unhappy counter, the villager data and
/// its finalized flag.
pub fn sync_data(type_id: i32, data: &VillagerState, synched: &mut SynchedData) {
    sync_fields(
        type_id,
        data.unhappy_counter,
        data.data,
        data.finalized,
        synched,
    );
}

/// [`sync_data`] over the record's three synched fields.
fn sync_fields(
    type_id: i32,
    unhappy_counter: i32,
    villager: VillagerData,
    finalized: bool,
    synched: &mut SynchedData,
) {
    if let Some(slot) = index(type_id, "DATA_UNHAPPY_COUNTER") {
        synched.set_typed(type_id, slot, DataValue::Int(unhappy_counter));
    }
    if let Some(slot) = index(type_id, "DATA_VILLAGER_DATA") {
        if villager == VillagerData::default() {
            // A slot that held another value is overwritten with the default's wire form, not
            // cleared, so the change is always packed and sent to the clients.
            if synched.get(slot).is_some() {
                synched.set(slot, DataValue::Encoded(villager.encode()));
            }
        } else {
            synched.set(slot, DataValue::Encoded(villager.encode()));
        }
    }
    if let Some(slot) = index(type_id, "DATA_VILLAGER_DATA_FINALIZED") {
        synched.set_typed(type_id, slot, DataValue::Boolean(finalized));
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "Offers",
    "Inventory",
    "VillagerData",
    "VillagerDataFinalized",
    "FoodLevel",
    "Gossips",
    "Xp",
    "LastRestock",
    "LastGossipDecay",
    "RestocksToday",
];
