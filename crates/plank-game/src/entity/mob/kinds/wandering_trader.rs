//! `minecraft:wandering_trader` (M11e WT): the species state and codec, the goals and the
//! despawn, the interaction, the sounds and the spawn rules.
//!
//! [`TraderState`] is the entity-owned state: the merchant's offers and inventory (eight
//! slots, shared with the villager), the despawn delay and the wander target, plus the
//! trading player, the synched unhappy counter and Paper's two drink flags (none of those
//! four saved). Saved keys in vanilla's order: `Offers`, `Inventory`, `DespawnDelay`,
//! `wander_target`.
//!
//! **Goals** ([`register_goals`], insertion order): float 0; use invisibility potion 0 (dark
//! outside, not invisible); use milk 0 (bright outside, invisible); trade with player 1;
//! avoid zombie 8, evoker 12, vindicator 8, vex 8, pillager 15, illusioner 12 and zoglin 10
//! (all 0.5); panic 0.5 at 1; look at the trading player 1; wander to the saved target 2
//! (stop 2, speed 0.35); move towards the home restriction 4 (0.35); water-avoiding stroll 8
//! (0.35); interact with a player within 3 at 9; look at a mob within 8 at 10.
//!
//! **Despawn** (`ai_step`): while the delay is above 0 and nobody trades, it counts down and
//! at 0 the trader leaves with the despawn reason (Paper's remove cause).
//!
//! **Interaction** (`interact`): an adult trader nobody trades with opens its merchant
//! screen (CONSUME while it has no offers); else the ageable interaction. The menu itself is
//! ME's.
//!
//! The trades are TR's (`MerchantOffers` and the trade sets); this file only keeps and saves
//! the offer list.

#![allow(
    clippy::unused_self,
    clippy::trivially_copy_pass_by_ref,
    reason = "the goal dispatch calls every goal through the same method receivers, zero-sized ones included"
)]

#[cfg(test)]
mod tests;

use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::super::{Mob, MobCtx};
use super::e1;
use super::villager::data::VillagerInventory;
use crate::entity::ai::AiCx;
use crate::entity::ai::goal::{
    Flags, GoalKind, LOOK, MOVE, animal::PanicGoal, look::LookAtPlayerGoal, movement::FloatGoal,
    movement::RandomStrollGoal, target::EntityClass,
};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::mob::spawn::{AgeableGroup, Finalize, SpawnGroupData};
use crate::entity::mob::species::Species;
use crate::entity::{EntityKind, EntityRef, RemovalReason};
use crate::hooks::SpawnReason;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::village::offers::MerchantOffers;
use crate::world::BlockWorld;

/// `WanderingTrader`'s fields (the `AbstractVillager` part first).
#[derive(Debug, Clone, PartialEq)]
pub struct TraderState {
    /// `offers` (`Offers`); `None` while the merchant has no list.
    pub offers: Option<MerchantOffers>,
    /// `inventory` (`Inventory`, eight slots).
    pub inventory: VillagerInventory,
    /// `despawnDelay` (`DespawnDelay`).
    pub despawn_delay: i32,
    /// `wander_target` (`wander_target`), the position its wander goal heads to.
    pub wander_target: Option<BlockPos>,
    /// `tradingPlayer` (not saved): the player currently trading with it.
    pub trading_player: Option<i32>,
    /// `DATA_UNHAPPY_COUNTER` (synched, not saved).
    pub unhappy_counter: i32,
    /// Paper's `canDrinkPotion` (not saved, default true).
    pub can_drink_potion: bool,
    /// Paper's `canDrinkMilk` (not saved, default true).
    pub can_drink_milk: bool,
}

impl Default for TraderState {
    fn default() -> Self {
        Self {
            offers: None,
            inventory: VillagerInventory::default(),
            despawn_delay: 0,
            wander_target: None,
            trading_player: None,
            unhappy_counter: 0,
            can_drink_potion: true,
            can_drink_milk: true,
        }
    }
}

impl TraderState {
    /// `readAdditionalSaveData`: `AbstractVillager`'s offers and inventory, then
    /// `WanderingTrader`'s own keys. The age clamp (`setAge(max(0, getAge()))`) belongs to
    /// the ageable state, which the species codec cannot reach (a known difference).
    pub fn load(&mut self, nbt: &Compound) {
        self.offers = MerchantOffers::from_nbt(nbt);
        self.inventory.load(nbt);
        self.despawn_delay = nbt.int("DespawnDelay").unwrap_or(0);
        self.wander_target = match nbt.int_array("wander_target") {
            Some([x, y, z]) => Some(BlockPos::new(*x, *y, *z)),
            _ => None,
        };
    }

    /// `addAdditionalSaveData` in vanilla's order.
    pub fn save(&self, out: &mut Compound) {
        if let Some(offers) = &self.offers {
            offers.write(out);
        }
        self.inventory.save(out);
        out.insert("DespawnDelay", self.despawn_delay);
        if let Some(target) = self.wander_target {
            out.insert(
                "wander_target",
                plank_nbt::Tag::IntArray(vec![target.x, target.y, target.z]),
            );
        }
    }

    /// `isTrading`: a trading player is set.
    pub fn is_trading(&self) -> bool {
        self.trading_player.is_some()
    }
}

/// `WanderingTrader`'s hooks: WT overrides only the hooks it implements.
pub struct Hooks;

impl e1::Hooks for Hooks {
    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, type_id: i32) {
        register_goals(ai, type_id);
    }

    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        // `AbstractVillager.finalizeSpawn`: a group that never spawns babies (no baby roll),
        // then `AgeableMob`'s group size and `Mob`'s part.
        group.ageable.get_or_insert(AgeableGroup {
            should_spawn_baby: false,
            ..AgeableGroup::default()
        });
        fin.ageable(group);
        fin.mob_part();
    }

    fn check_spawn_rules(
        &self,
        world: &dyn BlockWorld,
        type_id: i32,
        reason: SpawnReason,
        pos: BlockPos,
        l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, type_id, reason, pos, l)
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        maybe_despawn(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        mob_interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, type_id: i32) -> super::super::sounds::MobSoundSet {
        trader_sounds(mob, type_id)
    }

    fn remove_when_far_away(
        &self,
        _species: &Species,
        _named: bool,
        _tick_count: i32,
    ) -> Option<bool> {
        // `WanderingTrader.removeWhenFarAway`: never.
        Some(false)
    }

    fn before_remove(&self, world: &mut dyn BlockWorld, id: i32) {
        if let Some(EntityKind::Mob(mob)) = world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
            && let Species::WanderingTrader(state) = &mut mob.species
        {
            state.trading_player = None;
        }
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &["Offers", "Inventory", "DespawnDelay", "wander_target"];

/// The synched values the record decides: `DATA_UNHAPPY_COUNTER`.
pub fn sync_data(type_id: i32, data: &TraderState, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_UNHAPPY_COUNTER") {
        synched.set_typed(type_id, slot, DataValue::Int(data.unhappy_counter));
    }
}

/// The trader state of `mob`, `None` for another species.
fn data_of(mob: &Mob) -> Option<&TraderState> {
    match &mob.species {
        Species::WanderingTrader(state) => Some(state),
        _ => None,
    }
}

/// The trader state of the mob in `cx`.
fn data<'a>(cx: &'a MobCtx<'_>) -> Option<&'a TraderState> {
    data_of(cx.mob())
}

/// Runs `f` on the trader state of the mob in `cx`.
fn with_data<R>(cx: &mut MobCtx<'_>, f: impl FnOnce(&mut TraderState) -> R) -> Option<R> {
    match &mut cx.mob_mut().species {
        Species::WanderingTrader(state) => Some(f(state)),
        _ => None,
    }
}

// =============================================================================================
// Goals
// =============================================================================================

/// `registerGoals` of the wandering trader, in insertion order.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
    let float = FloatGoal::new(&mut ai.navigation);
    let goals = &mut ai.goals;
    goals.add(0, GoalKind::Float(float));
    goals.add(
        0,
        GoalKind::Trader(TraderGoal::UseItem(UseItem::invisibility_potion())),
    );
    goals.add(0, GoalKind::Trader(TraderGoal::UseItem(UseItem::milk())));
    goals.add(
        1,
        GoalKind::Trader(TraderGoal::TradeWithPlayer(TradeWithPlayer)),
    );
    for (class, distance) in avoid_classes() {
        goals.add(
            1,
            GoalKind::AvoidEntity(crate::entity::ai::goal::movement::AvoidEntityGoal::new(
                class, distance, 0.5, 0.5,
            )),
        );
    }
    goals.add(1, GoalKind::Panic(PanicGoal::new(0.5)));
    goals.add(
        1,
        GoalKind::Trader(TraderGoal::LookAtTradingPlayer(LookAtTradingPlayer::new())),
    );
    goals.add(
        2,
        GoalKind::Trader(TraderGoal::WanderToPosition(WanderToPosition {
            stop_distance: 2.0,
            speed: 0.35,
        })),
    );
    goals.add(
        4,
        GoalKind::Trader(TraderGoal::MoveTowardsRestriction(
            super::guardian::MoveTowardsRestriction::NEW,
        )),
    );
    goals.add(
        8,
        GoalKind::RandomStroll(RandomStrollGoal::water_avoiding(0.35)),
    );
    goals.add(9, GoalKind::Trader(TraderGoal::Interact(Interact::new())));
    goals.add(
        10,
        GoalKind::LookAtPlayer(LookAtPlayerGoal::new(EntityClass::Mob, 8.0)),
    );
}

/// The avoided classes and distances, in goal order.
fn avoid_classes() -> [(EntityClass, f32); 7] {
    [
        (EntityClass::Zombie, 8.0),
        (exact("minecraft:evoker"), 12.0),
        (exact("minecraft:vindicator"), 8.0),
        (exact("minecraft:vex"), 8.0),
        (exact("minecraft:pillager"), 15.0),
        (exact("minecraft:illusioner"), 12.0),
        (exact("minecraft:zoglin"), 10.0),
    ]
}

/// The exact class of the registered type `name` (`i32::MIN` when unknown, which no type is).
fn exact(name: &str) -> EntityClass {
    EntityClass::Exact(crate::entity::types::type_id(name).unwrap_or(i32::MIN))
}

/// One wandering trader goal: a variant per vanilla goal.
#[derive(Debug, Clone, PartialEq)]
pub enum TraderGoal {
    /// `UseItemGoal` (the invisibility potion or the milk).
    UseItem(UseItem),
    /// `TradeWithPlayerGoal`.
    TradeWithPlayer(TradeWithPlayer),
    /// `LookAtTradingPlayerGoal`.
    LookAtTradingPlayer(LookAtTradingPlayer),
    /// `WanderingTrader.WanderToPositionGoal`.
    WanderToPosition(WanderToPosition),
    /// `MoveTowardsRestrictionGoal` (the guardian's shared struct).
    MoveTowardsRestriction(super::guardian::MoveTowardsRestriction),
    /// `InteractGoal`.
    Interact(Interact),
}

impl TraderGoal {
    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        match self {
            Self::UseItem(goal) => goal.flags(),
            Self::TradeWithPlayer(goal) => goal.flags(),
            Self::LookAtTradingPlayer(goal) => goal.flags(),
            Self::WanderToPosition(goal) => goal.flags(),
            Self::MoveTowardsRestriction(_) => MOVE,
            Self::Interact(goal) => goal.flags(),
        }
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::UseItem(goal) => goal.java_name(),
            Self::TradeWithPlayer(goal) => goal.java_name(),
            Self::LookAtTradingPlayer(goal) => goal.java_name(),
            Self::WanderToPosition(goal) => goal.java_name(),
            Self::MoveTowardsRestriction(_) => "MoveTowardsRestrictionGoal",
            Self::Interact(goal) => goal.java_name(),
        }
    }

    /// `canUse`.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::UseItem(goal) => goal.can_use(cx),
            Self::TradeWithPlayer(goal) => goal.can_use(cx),
            Self::LookAtTradingPlayer(goal) => goal.can_use(cx),
            Self::WanderToPosition(goal) => goal.can_use(cx),
            Self::MoveTowardsRestriction(goal) => goal.can_use(cx),
            Self::Interact(goal) => goal.can_use(cx),
        }
    }

    /// `canContinueToUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::UseItem(goal) => goal.can_continue(cx),
            Self::TradeWithPlayer(goal) => goal.can_continue(cx),
            Self::LookAtTradingPlayer(goal) => goal.can_continue(cx),
            Self::WanderToPosition(goal) => goal.can_continue(cx),
            Self::MoveTowardsRestriction(_) => !cx.nav.is_done(),
            Self::Interact(goal) => goal.can_continue(cx),
        }
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::UseItem(goal) => goal.start(cx),
            Self::TradeWithPlayer(goal) => goal.start(cx),
            Self::LookAtTradingPlayer(goal) => goal.start(cx),
            Self::WanderToPosition(goal) => goal.start(cx),
            Self::MoveTowardsRestriction(goal) => {
                let Vec3 { x, y, z } = goal.wanted;
                cx.nav.move_to_pos(cx.mob, x, y, z, 0.35);
            }
            Self::Interact(goal) => goal.start(cx),
        }
    }

    /// `stop`.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::UseItem(goal) => goal.stop(cx),
            Self::TradeWithPlayer(goal) => goal.stop(cx),
            Self::LookAtTradingPlayer(goal) => goal.stop(cx),
            Self::WanderToPosition(goal) => goal.stop(cx),
            Self::MoveTowardsRestriction(_) => {}
            Self::Interact(goal) => goal.stop(cx),
        }
    }

    /// `tick`.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::UseItem(goal) => goal.tick(cx),
            Self::TradeWithPlayer(goal) => goal.tick(cx),
            Self::LookAtTradingPlayer(goal) => goal.tick(cx),
            Self::WanderToPosition(goal) => goal.tick(cx),
            Self::MoveTowardsRestriction(_) => {}
            Self::Interact(goal) => goal.tick(cx),
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        match self {
            Self::UseItem(goal) => goal.requires_update_every_tick(),
            Self::TradeWithPlayer(goal) => goal.requires_update_every_tick(),
            Self::LookAtTradingPlayer(goal) => goal.requires_update_every_tick(),
            Self::WanderToPosition(goal) => goal.requires_update_every_tick(),
            Self::MoveTowardsRestriction(_) => false,
            Self::Interact(goal) => goal.requires_update_every_tick(),
        }
    }
}

/// What a [`UseItem`] goal drinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrinkItem {
    /// A potion of invisibility (`PotionContents.createItemStack(POTION, INVISIBILITY)`).
    InvisibilityPotion,
    /// A milk bucket (`new ItemStack(Items.MILK_BUCKET)`).
    Milk,
}

impl DrinkItem {
    /// The stack the goal puts in the main hand.
    pub fn stack(self) -> plank_items::ItemStack {
        match self {
            Self::InvisibilityPotion => {
                super::witch::potion_stack("minecraft:potion", "minecraft:invisibility")
            }
            Self::Milk => plank_items::ItemId::from_name("minecraft:milk_bucket")
                .map_or(plank_items::ItemStack::EMPTY, |id| {
                    plank_items::ItemStack::of(id, 1)
                }),
        }
    }
}

/// `UseItemGoal`: drinks one item when its selector matches, playing a finish sound.
#[derive(Debug, Clone, PartialEq)]
pub struct UseItem {
    /// The item it uses.
    pub item: DrinkItem,
    /// `finishUsingSound`, by registry name.
    pub finish_sound: Option<&'static str>,
}

impl UseItem {
    /// The invisibility potion goal of `WanderingTrader.registerGoals`.
    pub fn invisibility_potion() -> Self {
        Self {
            item: DrinkItem::InvisibilityPotion,
            finish_sound: Some("minecraft:entity.wandering_trader.disappeared"),
        }
    }

    /// The milk goal of `WanderingTrader.registerGoals`.
    pub fn milk() -> Self {
        Self {
            item: DrinkItem::Milk,
            finish_sound: Some("minecraft:entity.wandering_trader.reappeared"),
        }
    }

    fn flags(&self) -> Flags {
        0
    }

    fn java_name(&self) -> &'static str {
        "UseItemGoal"
    }

    /// `canUse`: the selector, `isDarkOutside && !isInvisible` for the potion (Paper's
    /// `canDrinkPotion` too), `isBrightOutside && isInvisible` for the milk (`canDrinkMilk`).
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let (allowed, dark, invisible) = {
            let state = data(cx.mob);
            let allowed = match self.item {
                DrinkItem::InvisibilityPotion => state.is_none_or(|state| state.can_drink_potion),
                DrinkItem::Milk => state.is_none_or(|state| state.can_drink_milk),
            };
            (
                allowed,
                is_dark_outside(cx.mob),
                has_effect(cx.mob, "minecraft:invisibility"),
            )
        };
        allowed
            && match self.item {
                DrinkItem::InvisibilityPotion => dark && !invisible,
                DrinkItem::Milk => !dark && invisible,
            }
    }

    /// `canContinueToUse`: the mob is using an item.
    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        cx.mob.mob().living.use_state.is_using()
    }

    /// `start`: the main hand gets the item and the use starts.
    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        let stack = self.item.stack();
        let duration = crate::interaction::consume::use_duration(&stack).unwrap_or(0);
        crate::entity::mob::pickup::replace_item_slot(
            cx.mob,
            plank_items::components::equippable::EquipmentSlot::Mainhand,
            stack.clone(),
        );
        let mob = cx.mob.mob_mut();
        mob.living.use_state.start(Hand::Main, stack, duration);
    }

    /// `stop`: the hand empties and the finish sound plays at `0.9 + E.nextFloat() * 0.2`.
    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        crate::entity::mob::pickup::replace_item_slot(
            cx.mob,
            plank_items::components::equippable::EquipmentSlot::Mainhand,
            plank_items::ItemStack::EMPTY,
        );
        if self.finish_sound.is_some() {
            let pitch = cx.mob.e().next_float() * 0.2 + 0.9;
            if let Some(sound) = self
                .finish_sound
                .and_then(crate::entity::mob::sounds::sound_id)
            {
                cx.mob.sound(sound, 1.0, pitch);
            }
        }
    }

    fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `TradeWithPlayerGoal`: freezes a trader that is being traded with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TradeWithPlayer;

impl TradeWithPlayer {
    fn flags(&self) -> Flags {
        MOVE | crate::entity::ai::goal::JUMP
    }

    fn java_name(&self) -> &'static str {
        "TradeWithPlayerGoal"
    }

    /// `canUse`: alive, not in water, on ground, not hurt recently, and the trading player
    /// within 4 blocks (16 squared).
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.mob.is_alive()
            || cx.mob.base().physics.in_water
            || !cx.mob.base().on_ground
            || cx.mob.mob().living.hurt_time > 0
        {
            return false;
        }
        let Some(trading) = data(cx.mob).and_then(|state| state.trading_player) else {
            return false;
        };
        let Some(player) = cx
            .mob
            .world
            .players()
            .iter()
            .find(|player| player.entity_id == trading)
        else {
            return false;
        };
        player.feet.distance_squared(cx.mob.base().pos) <= 16.0
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
    }

    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = with_data(cx.mob, |state| state.trading_player = None);
    }

    fn tick(&mut self, _cx: &mut AiCx<'_, '_>) {}

    fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `LookAtTradingPlayerGoal`: looks at the trading player while there is one.
#[derive(Debug, Clone, PartialEq)]
pub struct LookAtTradingPlayer {
    /// The look goal it extends (`Player` class, 8 blocks).
    pub look: LookAtPlayerGoal,
}

impl LookAtTradingPlayer {
    fn new() -> Self {
        Self {
            look: LookAtPlayerGoal::new(EntityClass::Player, 8.0),
        }
    }

    fn flags(&self) -> Flags {
        self.look.flags()
    }

    fn java_name(&self) -> &'static str {
        "LookAtTradingPlayerGoal"
    }

    /// `canUse`: a trading player exists; it becomes the look target (no probability draw).
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(trading) = data(cx.mob).and_then(|state| state.trading_player) else {
            return false;
        };
        self.look.look_at = Some(EntityRef::Player(trading));
        true
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.look.can_continue(cx)
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.start(cx);
    }

    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.stop(cx);
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.tick(cx);
    }

    fn requires_update_every_tick(&self) -> bool {
        self.look.requires_update_every_tick()
    }
}

/// `WanderingTrader.WanderToPositionGoal`: walks to the saved wander target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WanderToPosition {
    /// `stopDistance`.
    pub stop_distance: f64,
    /// `speedModifier`.
    pub speed: f64,
}

impl WanderToPosition {
    fn flags(&self) -> Flags {
        MOVE
    }

    fn java_name(&self) -> &'static str {
        "WanderingTrader$WanderToPositionGoal"
    }

    /// `canUse`: a target farther than the stop distance.
    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let Some(target) = data(cx.mob).and_then(|state| state.wander_target) else {
            return false;
        };
        !closer(target, cx.mob.base().pos, self.stop_distance)
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    fn start(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `stop`: the target clears and the navigation stops.
    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let _ = with_data(cx.mob, |state| state.wander_target = None);
        cx.nav.stop();
    }

    /// `tick`: once the navigation is done, head 10 blocks toward a target farther than 10,
    /// else straight to it.
    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let Some(target) = data(cx.mob).and_then(|state| state.wander_target) else {
            return;
        };
        if !cx.nav.is_done() {
            return;
        }
        let pos = cx.mob.base().pos;
        if closer(target, pos, 10.0) {
            cx.nav.move_to_pos(
                cx.mob,
                f64::from(target.x),
                f64::from(target.y),
                f64::from(target.z),
                self.speed,
            );
        } else {
            let wanted = toward(pos, target, 10.0);
            cx.nav
                .move_to_pos(cx.mob, wanted.x, wanted.y, wanted.z, self.speed);
        }
    }

    fn requires_update_every_tick(&self) -> bool {
        false
    }
}

/// `InteractGoal`: a `LookAtPlayerGoal` with the move flag too (probability 1).
#[derive(Debug, Clone, PartialEq)]
pub struct Interact {
    /// The look goal it extends (`Player` class, 3 blocks, probability 1).
    pub look: LookAtPlayerGoal,
}

impl Interact {
    fn new() -> Self {
        Self {
            look: LookAtPlayerGoal::with(EntityClass::Player, 3.0, 1.0, false),
        }
    }

    fn flags(&self) -> Flags {
        MOVE | LOOK
    }

    fn java_name(&self) -> &'static str {
        "InteractGoal"
    }

    fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.look.can_use(cx)
    }

    fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.look.can_continue(cx)
    }

    fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.start(cx);
    }

    fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.stop(cx);
    }

    fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        self.look.tick(cx);
    }

    fn requires_update_every_tick(&self) -> bool {
        self.look.requires_update_every_tick()
    }
}

// =============================================================================================
// Kind behaviour
// =============================================================================================

/// `BlockPos.closerToCenterThan(Vec3, double)`.
fn closer(block: BlockPos, pos: Vec3, distance: f64) -> bool {
    crate::entity::ai::navigation::closer_to_center_than(block, pos, distance)
}

/// `Vec3.normalize()`, `scale(10)` and `add(trader position)`: the point 10 blocks from `pos`
/// toward `target`.
fn toward(pos: Vec3, target: BlockPos, distance: f64) -> Vec3 {
    let dx = f64::from(target.x) - pos.x;
    let dy = f64::from(target.y) - pos.y;
    let dz = f64::from(target.z) - pos.z;
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    if length < 1.0e-4 {
        return pos;
    }
    Vec3::new(
        pos.x + dx / length * distance,
        pos.y + dy / length * distance,
        pos.z + dz / length * distance,
    )
}

/// `Level.isDarkOutside()`: a dimension with a day cycle whose sky darkening is at least 4.
fn is_dark_outside(cx: &MobCtx<'_>) -> bool {
    let environment = cx.environment();
    let fixed_time = matches!(
        environment.dimension,
        "minecraft:the_nether" | "minecraft:the_end"
    );
    !fixed_time && environment.sky_darken >= 4
}

/// Whether the mob in `cx` has the effect `name`.
fn has_effect(cx: &MobCtx<'_>, name: &str) -> bool {
    let id = crate::living::effects::effect_id(name);
    cx.mob().living.effects.has(id)
}

/// `WanderingTrader.aiStep`'s `maybeDespawn`: while the delay is above 0 and nobody trades,
/// it counts down and discards the trader at 0.
fn maybe_despawn(cx: &mut MobCtx<'_>) {
    let Some((delay, trading)) = data(cx).map(|state| (state.despawn_delay, state.is_trading()))
    else {
        return;
    };
    if delay <= 0 || trading {
        return;
    }
    let next = delay - 1;
    let _ = with_data(cx, |state| state.despawn_delay = next);
    if next == 0 {
        crate::entity::mob::remove_mob(cx.world, cx.id, RemovalReason::Despawn);
    }
}

/// `WanderingTrader.mobInteract`: an adult trader nobody trades with opens its merchant
/// screen (CONSUME while it has no offers); else the ageable interaction.
fn mob_interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    let item = facts.hands[match hand {
        Hand::Main => 0,
        Hand::Off => 1,
    }];
    // Only the villager spawn egg goes to the ageable interaction (the source checks that
    // one item, not every spawn egg).
    let spawn_egg = plank_items::ItemId::from_name("minecraft:villager_spawn_egg") == Some(item);
    let (alive, trading, baby, empty_offers) = {
        let alive = cx.is_alive();
        let state = data(cx);
        (
            alive,
            state.is_some_and(TraderState::is_trading),
            cx.mob().is_baby(),
            state
                .and_then(|state| state.offers.as_ref())
                .is_none_or(MerchantOffers::is_empty),
        )
    };
    if !spawn_egg && alive && !trading && !baby {
        // `WanderingTrader.mobInteract` counts the talk on the main hand.
        if hand == Hand::Main {
            cx.world
                .context()
                .award
                .award_stat(player, crate::award::stat::TALKED_TO_VILLAGER, 1);
        }
        if empty_offers {
            return InteractionResult::Consume;
        }
        let _ = with_data(cx, |state| state.trading_player = Some(player));
        // The merchant screen itself is ME's (`openTradingScreen`).
        return InteractionResult::Success(crate::interaction::use_on::SwingSource::Server);
    }
    super::super::breeding::interact(cx, player, hand)
}

/// `WanderingTrader`'s sound set (its ambient sound depends on trading).
fn trader_sounds(mob: &Mob, _type_id: i32) -> super::super::sounds::MobSoundSet {
    use super::super::sounds::{MobSoundSet, sound_id};
    let trading = data_of(mob).is_some_and(TraderState::is_trading);
    MobSoundSet {
        ambient: sound_id(if trading {
            "minecraft:entity.wandering_trader.trade"
        } else {
            "minecraft:entity.wandering_trader.ambient"
        }),
        hurt: sound_id("minecraft:entity.wandering_trader.hurt"),
        death: sound_id("minecraft:entity.wandering_trader.death"),
        step: None,
    }
}

/// `Mob.checkMobSpawnRules`: a spawner reason, or a valid floor under the position.
fn check_spawn_rules(
    world: &dyn BlockWorld,
    _type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    _l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    if matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner) {
        return true;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    super::zombie::valid_spawn_floor(world.state(below))
}
