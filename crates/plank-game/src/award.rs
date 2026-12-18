//! Statistics and advancement triggers (M10 design D4): the [`AwardSink`] port.
//!
//! Vanilla awards statistics (`Player.awardStat`) and fires advancement criteria triggers at
//! many call sites of the damage pipeline, item use, pickup and death. Plank has neither
//! statistics nor advancements yet, so the rules call a no-op sink at vanilla's call sites
//! with the stat or trigger id as a named constant ([`stat`], [`trigger`]); a later milestone
//! fills one adapter. The sink lives in [`crate::world::WorldContext::award`].

/// Receives the statistics and advancement triggers the rules award (D4).
pub trait AwardSink: std::fmt::Debug + Send {
    /// `Player.awardStat(stat, amount)` for the player with entity id `player`.
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
        let _ = (player, stat, amount);
    }

    /// `Player.awardStat(stat, amount)` for a typed statistic (`mined`, `crafted`, ...).
    fn award(&mut self, player: i32, kind: crate::stat::StatKind, value: &str, amount: i32) {
        let _ = (player, kind, value, amount);
    }

    /// A criteria trigger (`CriteriaTriggers.<trigger>.trigger(player, ...)`) for the player
    /// with entity id `player`.
    fn trigger(&mut self, player: i32, trigger: &'static str) {
        let _ = (player, trigger);
    }

    /// `CriteriaTriggers.PLACED_BLOCK.trigger(player, pos, stack)`.
    fn placed_block(&mut self, player: i32, pos: plank_types::BlockPos, state: u16) {
        let _ = (player, pos, state);
    }

    /// `CriteriaTriggers.ITEM_USED_ON_BLOCK.trigger(player, pos, stack)`.
    fn item_used_on_block(
        &mut self,
        player: i32,
        pos: plank_types::BlockPos,
        state: u16,
        item: &plank_items::ItemStack,
    ) {
        let _ = (player, pos, state, item);
    }

    /// `CriteriaTriggers.CONSUME_ITEM.trigger(player, stack)` (the item is already consumed).
    fn consume_item(&mut self, player: i32, item: &plank_items::ItemStack) {
        let _ = (player, item);
    }

    /// A trigger whose condition reads the item involved (`fishing_rod_hooked`'s catch,
    /// `used_totem`, ...).
    fn trigger_item(&mut self, player: i32, trigger: &'static str, item: &plank_items::ItemStack) {
        let _ = (player, trigger, item);
    }

    /// A trigger whose condition reads the entity type involved (`fishing_rod_hooked`'s
    /// hooked entity, `summoned_entity`, ...).
    fn trigger_entity(&mut self, player: i32, trigger: &'static str, entity_type: &str) {
        let _ = (player, trigger, entity_type);
    }

    /// `CriteriaTriggers.GENERATE_LOOT.trigger(player, lootTable)`.
    fn trigger_loot(&mut self, player: i32, loot_table: &str) {
        let _ = (player, loot_table);
    }

    /// `CriteriaTriggers.CONSTRUCT_BEACON.trigger(player, beacon)`: the beacon's level.
    fn trigger_beacon(&mut self, player: i32, level: i32) {
        let _ = (player, level);
    }

    /// `CriteriaTriggers.BRED_ANIMALS.trigger(player, parent, partner, child)`.
    fn bred_animals(&mut self, player: i32, child: &str, parent: &str, partner: &str) {
        let _ = (player, child, parent, partner);
    }

    /// `CriteriaTriggers.TAME_ANIMAL.trigger(player, animal)`.
    fn tamed_animal(&mut self, player: i32, entity_type: &str) {
        let _ = (player, entity_type);
    }

    /// `CriteriaTriggers.VILLAGER_TRADE.trigger(player, villager, stack)`.
    fn villager_trade(&mut self, player: i32) {
        let _ = player;
    }
}

/// The sink of M10: every award is dropped.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAwards;

impl AwardSink for NoAwards {}

/// Custom statistic ids (`Stats.*`, `minecraft:custom` entries) the M10 rules award.
pub mod stat {
    /// `Stats.DAMAGE_DEALT` (tenths of a heart).
    pub const DAMAGE_DEALT: &str = "minecraft:damage_dealt";
    /// `Stats.DAMAGE_DEALT_ABSORBED`.
    pub const DAMAGE_DEALT_ABSORBED: &str = "minecraft:damage_dealt_absorbed";
    /// `Stats.DAMAGE_DEALT_RESISTED`.
    pub const DAMAGE_DEALT_RESISTED: &str = "minecraft:damage_dealt_resisted";
    /// `Stats.DAMAGE_TAKEN`.
    pub const DAMAGE_TAKEN: &str = "minecraft:damage_taken";
    /// `Stats.DAMAGE_ABSORBED`.
    pub const DAMAGE_ABSORBED: &str = "minecraft:damage_absorbed";
    /// `Stats.DAMAGE_RESISTED`.
    pub const DAMAGE_RESISTED: &str = "minecraft:damage_resisted";
    /// `Stats.DAMAGE_BLOCKED_BY_SHIELD`.
    pub const DAMAGE_BLOCKED_BY_SHIELD: &str = "minecraft:damage_blocked_by_shield";
    /// `Stats.ITEM_PICKED_UP` (per item).
    pub const PICKED_UP: &str = "minecraft:picked_up";
    /// `Stats.ITEM_USED` (per item).
    pub const ITEM_USED: &str = "minecraft:used";
    /// `Stats.DEATHS`.
    pub const DEATHS: &str = "minecraft:deaths";
    /// `Stats.PLAYER_KILLS`.
    pub const PLAYER_KILLS: &str = "minecraft:player_kills";
    /// `Stats.TIME_SINCE_DEATH` (reset on death).
    pub const TIME_SINCE_DEATH: &str = "minecraft:time_since_death";
    /// `Stats.EAT_CAKE_SLICE`.
    pub const EAT_CAKE_SLICE: &str = "minecraft:eat_cake_slice";
    /// `Stats.FALL_ONE_CM`.
    pub const FALL_ONE_CM: &str = "minecraft:fall_one_cm";
    /// `Stats.FISH_CAUGHT` (a fish a fishing hook brought up).
    pub const FISH_CAUGHT: &str = "minecraft:fish_caught";
}

/// Advancement criteria trigger ids (`CriteriaTriggers.*`) the M10 rules fire.
pub mod trigger {
    /// `CriteriaTriggers.ENTITY_HURT_PLAYER`.
    pub const ENTITY_HURT_PLAYER: &str = "minecraft:entity_hurt_player";
    /// `CriteriaTriggers.PLAYER_HURT_ENTITY`.
    pub const PLAYER_HURT_ENTITY: &str = "minecraft:player_hurt_entity";
    /// `CriteriaTriggers.CONSUME_ITEM`.
    pub const CONSUME_ITEM: &str = "minecraft:consume_item";
    /// `CriteriaTriggers.USED_TOTEM`.
    pub const USED_TOTEM: &str = "minecraft:used_totem";
    /// `CriteriaTriggers.ENTITY_KILLED_PLAYER`.
    pub const ENTITY_KILLED_PLAYER: &str = "minecraft:entity_killed_player";
    /// `CriteriaTriggers.PLAYER_KILLED_ENTITY`.
    pub const PLAYER_KILLED_ENTITY: &str = "minecraft:player_killed_entity";
    /// `CriteriaTriggers.EFFECTS_CHANGED`.
    pub const EFFECTS_CHANGED: &str = "minecraft:effects_changed";
    /// `CriteriaTriggers.FALL_FROM_HEIGHT`.
    pub const FALL_FROM_HEIGHT: &str = "minecraft:fall_from_height";
    /// `CriteriaTriggers.GENERATE_LOOT` (`player_generates_container_loot`): a player's opening
    /// unpacks the loot table of a container.
    pub const GENERATE_LOOT: &str = "minecraft:player_generates_container_loot";
    /// `CriteriaTriggers.ITEM_DURABILITY_CHANGED`.
    pub const ITEM_DURABILITY_CHANGED: &str = "minecraft:item_durability_changed";
    /// `CriteriaTriggers.FISHING_ROD_HOOKED` (a reeled-in catch or hooked entity).
    pub const FISHING_ROD_HOOKED: &str = "minecraft:fishing_rod_hooked";
    /// `CriteriaTriggers.CONSTRUCT_BEACON`.
    pub const CONSTRUCT_BEACON: &str = "minecraft:construct_beacon";
    /// `CriteriaTriggers.PLAYER_INTERACTED_WITH_ENTITY`.
    pub const PLAYER_INTERACTED_WITH_ENTITY: &str = "minecraft:player_interacted_with_entity";
}
