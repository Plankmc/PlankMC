//! Statistics and advancement triggers: the [`AwardSink`] port.
//!
//! Vanilla awards statistics (`Player.awardStat`) and fires advancement criteria triggers at
//! many call sites of the damage pipeline, item use, pickup and death. The rules call the sink
//! at vanilla's call sites with the stat or trigger id as a named constant ([`stat`],
//! [`trigger`]); the sink lives in [`crate::world::WorldContext::award`]. The trait has no
//! default bodies: every implementation writes each method out, so a new method cannot be
//! dropped silently by a sink that forwards awards to the application. A sink that ignores
//! awards on purpose says so in its name ([`NoAwards`]).

use plank_items::ItemStack;
use plank_types::Vec3;

/// What an entity involved in a trigger looks like to its conditions: the facts the
/// entity predicates of the vanilla advancements read (type, baby flag, variant
/// components, equipment, position, the block stepped on, the vehicle and its other
/// passenger, the entity looked at). A field the call site cannot supply stays unset and
/// a predicate that needs it does not match.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityFact {
    /// The entity type id (`minecraft:wolf`).
    pub entity_type: String,
    /// The baby flag (`EntityFlagsPredicate.is_baby`), when the entity has one.
    pub is_baby: Option<bool>,
    /// Entity data components the predicates name (`minecraft:cat/variant` ->
    /// `minecraft:tabby`).
    pub components: Vec<(String, String)>,
    /// Equipment by slot name (`mainhand`, `offhand`, `head`, `chest`, `legs`, `feet`,
    /// `body`).
    pub equipment: Vec<(String, ItemStack)>,
    /// The entity's position, for location predicates.
    pub position: Option<Vec3>,
    /// The entity minus the reference entity of the predicate (the player, or the
    /// bystander for a lightning bolt), for distance predicates.
    pub distance_delta: Option<Vec3>,
    /// The block state stepped on, for stepping-on predicates.
    pub stepping_on: Option<u16>,
    /// Whether the entity is on the ground (`Entity.onGround`), which the stepping-on
    /// predicate requires; `None` when the call site does not know.
    pub on_ground: Option<bool>,
    /// The vehicle this entity rides, for vehicle predicates.
    pub vehicle_type: Option<String>,
    /// Another passenger of that vehicle, for passenger predicates.
    pub passenger_type: Option<String>,
    /// The entity this entity (a player) is looking at, for looking-at predicates.
    pub looking_at_type: Option<String>,
    /// Fires set on the ground by a lightning bolt (`blocks_set_on_fire`).
    pub blocks_set_on_fire: Option<i32>,
}

impl EntityFact {
    /// A fact carrying only the type.
    pub fn of(entity_type: &str) -> Self {
        Self {
            entity_type: entity_type.to_owned(),
            ..Self::default()
        }
    }

    /// The equipment stack in `slot`, when the fact carries one.
    pub fn equipment(&self, slot: &str) -> Option<&ItemStack> {
        self.equipment
            .iter()
            .find(|(name, _)| name == slot)
            .map(|(_, stack)| stack)
    }
}

/// One active mob effect of the player a trigger fired for.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectFact {
    /// The effect id (`minecraft:fire_resistance`).
    pub effect: String,
    /// The amplifier (0 is level I).
    pub amplifier: i32,
    /// The remaining duration in ticks.
    pub duration: i32,
    /// Whether the effect is ambient.
    pub ambient: bool,
    /// Whether the effect shows particles.
    pub visible: bool,
}

/// A damage source as the damage predicates see it.
#[derive(Debug, Clone, PartialEq)]
pub struct DamageFact {
    /// The damage type id (`DamageSource.getType`).
    pub damage_type: String,
    /// The direct entity (the projectile or the attacker).
    pub direct: Option<EntityFact>,
    /// The causing entity (the shooter or the attacker).
    pub source: Option<EntityFact>,
    /// Whether the causing entity is the direct entity (`DamageSource.isDirect`).
    pub is_direct: bool,
    /// The damage before the shield blocking (`originalDamage`).
    pub dealt: f32,
    /// The damage after every reduction (`actualDamage`: health plus absorption).
    pub taken: f32,
    /// Whether a shield blocked the hit (`blocked`).
    pub blocked: bool,
}

/// The facts of one trigger whose conditions read more than a single item, entity type or
/// distance: the `trigger_facts` transport for the triggers without a dedicated sink
/// method. Unset fields stay unset; a predicate that needs one does not match.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TriggerFacts {
    /// The item involved (`item`): the used, eaten, filled, shot or picked-up stack.
    pub item: Option<ItemStack>,
    /// The tool involved, for `match_tool` terms where it differs from `item`.
    pub tool: Option<ItemStack>,
    /// The entity involved (`entity`): the interacted, tamed, summoned or killed entity.
    pub entity: Option<EntityFact>,
    /// The victims of an arrow volley or a channelled strike.
    pub victims: Vec<EntityFact>,
    /// The number of distinct victim entity types of such a volley.
    pub unique_entity_types: Option<i32>,
    /// The bystander of a lightning strike.
    pub bystander: Option<EntityFact>,
    /// The lightning bolt of a lightning strike.
    pub lightning: Option<EntityFact>,
    /// The projectile of a target hit or an arrow kill.
    pub projectile: Option<EntityFact>,
    /// The source entity of an effects change (the entity that applied the effect).
    pub source_entity: Option<EntityFact>,
    /// The zombie of a cured zombie villager.
    pub zombie: Option<EntityFact>,
    /// The villager a cure produced.
    pub villager: Option<EntityFact>,
    /// The cause of a fall after an explosion.
    pub cause: Option<EntityFact>,
    /// The damage of a hurt event.
    pub damage: Option<DamageFact>,
    /// The player's active effects at an effects change.
    pub effects: Vec<EffectFact>,
    /// The position the measured distance starts at (the fall's start, the nether entry).
    pub start_position: Option<Vec3>,
    /// The event position (the target hit, the destroyed nest, the drop block).
    pub position: Option<Vec3>,
    /// The start position's location predicate counterpart: the block state at `position`.
    pub block_state: Option<u16>,
    /// The duration in ticks (`LevitationTrigger.duration`).
    pub duration: Option<i32>,
    /// The mob count of a spear stab.
    pub count: Option<i32>,
    /// The redstone signal of a target hit.
    pub signal_strength: Option<i32>,
    /// The bees inside a destroyed nest.
    pub num_bees: Option<i32>,
    /// The beacon level (also carried by `trigger_beacon`).
    pub level: Option<i32>,
    /// The crafted recipe id of a crafter.
    pub recipe: Option<String>,
    /// The consumed ingredients of a crafter recipe.
    pub ingredients: Vec<ItemStack>,
    /// The brewed potion's effect id, for a potion predicate.
    pub potion: Option<String>,
    /// The levels paid for an enchantment.
    pub levels: Option<i32>,
    /// A measured squared distance (`used_ender_eye`'s horizontal distance to the
    /// feature, `UsedEnderEyeTrigger`).
    pub distance: Option<f64>,
}

/// Receives the statistics and advancement triggers the rules award.
pub trait AwardSink: std::fmt::Debug + Send {
    /// `Player.awardStat(stat, amount)` for the player with entity id `player`.
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32);

    /// `Player.awardStat(stat, amount)` for a typed statistic (`mined`, `crafted`, ...).
    fn award(&mut self, player: i32, kind: crate::stat::StatKind, value: &str, amount: i32);

    /// A criteria trigger (`CriteriaTriggers.<trigger>.trigger(player, ...)`) for the player
    /// with entity id `player`.
    fn trigger(&mut self, player: i32, trigger: &'static str);

    /// `CriteriaTriggers.PLACED_BLOCK.trigger(player, pos, stack)`.
    fn placed_block(&mut self, player: i32, pos: plank_types::BlockPos, state: u16);

    /// `CriteriaTriggers.ITEM_USED_ON_BLOCK.trigger(player, pos, stack)`.
    fn item_used_on_block(
        &mut self,
        player: i32,
        pos: plank_types::BlockPos,
        state: u16,
        item: &plank_items::ItemStack,
    );

    /// `CriteriaTriggers.CONSUME_ITEM.trigger(player, stack)` (the item is already consumed).
    fn consume_item(&mut self, player: i32, item: &plank_items::ItemStack);

    /// A trigger whose condition reads the item involved (`fishing_rod_hooked`'s catch,
    /// `used_totem`, ...).
    fn trigger_item(&mut self, player: i32, trigger: &'static str, item: &plank_items::ItemStack);

    /// A trigger whose condition reads the entity type involved (`fishing_rod_hooked`'s
    /// hooked entity, `summoned_entity`, ...).
    fn trigger_entity(&mut self, player: i32, trigger: &'static str, entity_type: &str);

    /// `CriteriaTriggers.GENERATE_LOOT.trigger(player, lootTable)`.
    fn trigger_loot(&mut self, player: i32, loot_table: &str);

    /// `CriteriaTriggers.CONSTRUCT_BEACON.trigger(player, beacon)`: the beacon's level.
    fn trigger_beacon(&mut self, player: i32, level: i32);

    /// `CriteriaTriggers.BRED_ANIMALS.trigger(player, parent, partner, child)`; the child is
    /// `None` when the breeding laid an egg or made the mother pregnant instead.
    fn bred_animals(&mut self, player: i32, child: Option<&str>, parent: &str, partner: &str);

    /// `CriteriaTriggers.TAME_ANIMAL.trigger(player, animal)`.
    fn tamed_animal(&mut self, player: i32, animal: &EntityFact);

    /// `CriteriaTriggers.VILLAGER_TRADE.trigger(player, villager, stack)`.
    fn villager_trade(&mut self, player: i32);

    /// A trigger whose conditions read entity, damage, distance or effect facts
    /// (`player_hurt_entity`, `killed_by_arrow`, `effects_changed`, ...).
    fn trigger_facts(&mut self, player: i32, trigger: &'static str, facts: TriggerFacts);
}

/// The sink that ignores every award, written out method by method: the world's default
/// for the rules that run without an application above them.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAwards;

impl AwardSink for NoAwards {
    fn award_stat(&mut self, _player: i32, _stat: &'static str, _amount: i32) {}

    fn award(&mut self, _player: i32, _kind: crate::stat::StatKind, _value: &str, _amount: i32) {}

    fn trigger(&mut self, _player: i32, _trigger: &'static str) {}

    fn placed_block(&mut self, _player: i32, _pos: plank_types::BlockPos, _state: u16) {}

    fn item_used_on_block(
        &mut self,
        _player: i32,
        _pos: plank_types::BlockPos,
        _state: u16,
        _item: &plank_items::ItemStack,
    ) {
    }

    fn consume_item(&mut self, _player: i32, _item: &plank_items::ItemStack) {}

    fn trigger_item(
        &mut self,
        _player: i32,
        _trigger: &'static str,
        _item: &plank_items::ItemStack,
    ) {
    }

    fn trigger_entity(&mut self, _player: i32, _trigger: &'static str, _entity_type: &str) {}

    fn trigger_loot(&mut self, _player: i32, _loot_table: &str) {}

    fn trigger_beacon(&mut self, _player: i32, _level: i32) {}

    fn bred_animals(&mut self, _player: i32, _child: Option<&str>, _parent: &str, _partner: &str) {}

    fn tamed_animal(&mut self, _player: i32, _animal: &EntityFact) {}

    fn villager_trade(&mut self, _player: i32) {}

    fn trigger_facts(&mut self, _player: i32, _trigger: &'static str, _facts: TriggerFacts) {}
}

/// Custom statistic ids (`Stats.*`, `minecraft:custom` entries) the rules award.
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
    /// `Stats.MOB_KILLS`.
    pub const MOB_KILLS: &str = "minecraft:mob_kills";
    /// `Stats.TIME_SINCE_DEATH` (reset on death).
    pub const TIME_SINCE_DEATH: &str = "minecraft:time_since_death";
    /// `Stats.EAT_CAKE_SLICE`.
    pub const EAT_CAKE_SLICE: &str = "minecraft:eat_cake_slice";
    /// `Stats.FALL_ONE_CM`.
    pub const FALL_ONE_CM: &str = "minecraft:fall_one_cm";
    /// `Stats.FISH_CAUGHT` (a fish a fishing hook brought up).
    pub const FISH_CAUGHT: &str = "minecraft:fish_caught";
    /// `Stats.ANIMALS_BRED`.
    pub const ANIMALS_BRED: &str = "minecraft:animals_bred";
    /// `Stats.TRADED_WITH_VILLAGER`.
    pub const TRADED_WITH_VILLAGER: &str = "minecraft:traded_with_villager";
    /// `Stats.TALKED_TO_VILLAGER`.
    pub const TALKED_TO_VILLAGER: &str = "minecraft:talked_to_villager";
    /// `Stats.TARGET_HIT`.
    pub const TARGET_HIT: &str = "minecraft:target_hit";
    /// `Stats.ENCHANT_ITEM`.
    pub const ENCHANT_ITEM: &str = "minecraft:enchant_item";
    /// `Stats.WALK_ONE_CM`.
    pub const WALK_ONE_CM: &str = "minecraft:walk_one_cm";
    /// `Stats.SPRINT_ONE_CM`.
    pub const SPRINT_ONE_CM: &str = "minecraft:sprint_one_cm";
    /// `Stats.CROUCH_ONE_CM`.
    pub const CROUCH_ONE_CM: &str = "minecraft:crouch_one_cm";
    /// `Stats.SWIM_ONE_CM`.
    pub const SWIM_ONE_CM: &str = "minecraft:swim_one_cm";
    /// `Stats.CLIMB_ONE_CM`.
    pub const CLIMB_ONE_CM: &str = "minecraft:climb_one_cm";
    /// `Stats.FLY_ONE_CM`.
    pub const FLY_ONE_CM: &str = "minecraft:fly_one_cm";
    /// `Stats.WALK_ON_WATER_ONE_CM`.
    pub const WALK_ON_WATER_ONE_CM: &str = "minecraft:walk_on_water_one_cm";
    /// `Stats.WALK_UNDER_WATER_ONE_CM`.
    pub const WALK_UNDER_WATER_ONE_CM: &str = "minecraft:walk_under_water_one_cm";
    /// `Stats.AVIATE_ONE_CM`.
    pub const AVIATE_ONE_CM: &str = "minecraft:aviate_one_cm";
    /// `Stats.MINECART_ONE_CM`.
    pub const MINECART_ONE_CM: &str = "minecraft:minecart_one_cm";
    /// `Stats.BOAT_ONE_CM`.
    pub const BOAT_ONE_CM: &str = "minecraft:boat_one_cm";
    /// `Stats.PIG_ONE_CM`.
    pub const PIG_ONE_CM: &str = "minecraft:pig_one_cm";
    /// `Stats.HORSE_ONE_CM`.
    pub const HORSE_ONE_CM: &str = "minecraft:horse_one_cm";
    /// `Stats.STRIDER_ONE_CM`.
    pub const STRIDER_ONE_CM: &str = "minecraft:strider_one_cm";
    /// `Stats.HAPPY_GHAST_ONE_CM`.
    pub const HAPPY_GHAST_ONE_CM: &str = "minecraft:happy_ghast_one_cm";
    /// `Stats.NAUTILUS_ONE_CM`.
    pub const NAUTILUS_ONE_CM: &str = "minecraft:nautilus_one_cm";
    /// `Stats.SNEAK_TIME` (`Stats.CROUCH_TIME`).
    pub const SNEAK_TIME: &str = "minecraft:sneak_time";
    /// `Stats.OPEN_CHEST`.
    pub const OPEN_CHEST: &str = "minecraft:open_chest";
    /// `Stats.OPEN_BARREL`.
    pub const OPEN_BARREL: &str = "minecraft:open_barrel";
    /// `Stats.OPEN_SHULKER_BOX`.
    pub const OPEN_SHULKER_BOX: &str = "minecraft:open_shulker_box";
    /// `Stats.OPEN_ENDERCHEST`.
    pub const OPEN_ENDERCHEST: &str = "minecraft:open_enderchest";
    /// `Stats.INSPECT_DISPENSER`.
    pub const INSPECT_DISPENSER: &str = "minecraft:inspect_dispenser";
    /// `Stats.INSPECT_DROPPER`.
    pub const INSPECT_DROPPER: &str = "minecraft:inspect_dropper";
    /// `Stats.INSPECT_HOPPER`.
    pub const INSPECT_HOPPER: &str = "minecraft:inspect_hopper";
    /// `Stats.INTERACT_WITH_ANVIL`.
    pub const INTERACT_WITH_ANVIL: &str = "minecraft:interact_with_anvil";
    /// `Stats.INTERACT_WITH_BEACON`.
    pub const INTERACT_WITH_BEACON: &str = "minecraft:interact_with_beacon";
    /// `Stats.INTERACT_WITH_BLAST_FURNACE`.
    pub const INTERACT_WITH_BLAST_FURNACE: &str = "minecraft:interact_with_blast_furnace";
    /// `Stats.INTERACT_WITH_BREWINGSTAND`.
    pub const INTERACT_WITH_BREWINGSTAND: &str = "minecraft:interact_with_brewingstand";
    /// `Stats.INTERACT_WITH_CAMPFIRE`.
    pub const INTERACT_WITH_CAMPFIRE: &str = "minecraft:interact_with_campfire";
    /// `Stats.INTERACT_WITH_CARTOGRAPHY_TABLE`.
    pub const INTERACT_WITH_CARTOGRAPHY_TABLE: &str = "minecraft:interact_with_cartography_table";
    /// `Stats.INTERACT_WITH_CRAFTING_TABLE`.
    pub const INTERACT_WITH_CRAFTING_TABLE: &str = "minecraft:interact_with_crafting_table";
    /// `Stats.INTERACT_WITH_FURNACE`.
    pub const INTERACT_WITH_FURNACE: &str = "minecraft:interact_with_furnace";
    /// `Stats.INTERACT_WITH_GRINDSTONE`.
    pub const INTERACT_WITH_GRINDSTONE: &str = "minecraft:interact_with_grindstone";
    /// `Stats.INTERACT_WITH_LECTERN`.
    pub const INTERACT_WITH_LECTERN: &str = "minecraft:interact_with_lectern";
    /// `Stats.INTERACT_WITH_LOOM`.
    pub const INTERACT_WITH_LOOM: &str = "minecraft:interact_with_loom";
    /// `Stats.INTERACT_WITH_SMITHING_TABLE`.
    pub const INTERACT_WITH_SMITHING_TABLE: &str = "minecraft:interact_with_smithing_table";
    /// `Stats.INTERACT_WITH_SMOKER`.
    pub const INTERACT_WITH_SMOKER: &str = "minecraft:interact_with_smoker";
    /// `Stats.INTERACT_WITH_STONECUTTER`.
    pub const INTERACT_WITH_STONECUTTER: &str = "minecraft:interact_with_stonecutter";
    /// `Stats.PLAY_NOTEBLOCK`.
    pub const PLAY_NOTEBLOCK: &str = "minecraft:play_noteblock";
    /// `Stats.TUNE_NOTEBLOCK`.
    pub const TUNE_NOTEBLOCK: &str = "minecraft:tune_noteblock";
    /// `Stats.POT_FLOWER`.
    pub const POT_FLOWER: &str = "minecraft:pot_flower";
    /// `Stats.TRIGGER_TRAPPED_CHEST`.
    pub const TRIGGER_TRAPPED_CHEST: &str = "minecraft:trigger_trapped_chest";
    /// `Stats.PLAY_RECORD`.
    pub const PLAY_RECORD: &str = "minecraft:play_record";
    /// `Stats.BELL_RING`.
    pub const BELL_RING: &str = "minecraft:bell_ring";
}

/// Advancement criteria trigger ids (`CriteriaTriggers.*`) the rules fire.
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
    /// `CriteriaTriggers.BRED_ANIMALS`.
    pub const BRED_ANIMALS: &str = "minecraft:bred_animals";
    /// `CriteriaTriggers.TAME_ANIMAL`.
    pub const TAME_ANIMAL: &str = "minecraft:tame_animal";
    /// `CriteriaTriggers.PLAYER_SHEARED_EQUIPMENT`.
    pub const PLAYER_SHEARED_EQUIPMENT: &str = "minecraft:player_sheared_equipment";
    /// `CriteriaTriggers.START_RIDING_TRIGGER` (`started_riding`).
    pub const STARTED_RIDING: &str = "minecraft:started_riding";
    /// `CriteriaTriggers.KILLED_BY_ARROW`.
    pub const KILLED_BY_ARROW: &str = "minecraft:killed_by_arrow";
    /// `CriteriaTriggers.CHANNELED_LIGHTNING`.
    pub const CHANNELED_LIGHTNING: &str = "minecraft:channeled_lightning";
    /// `CriteriaTriggers.SHOT_CROSSBOW`.
    pub const SHOT_CROSSBOW: &str = "minecraft:shot_crossbow";
    /// `CriteriaTriggers.SPEAR_MOBS_TRIGGER` (`spear_mobs`).
    pub const SPEAR_MOBS: &str = "minecraft:spear_mobs";
    /// `CriteriaTriggers.TARGET_BLOCK_HIT` (`target_hit`).
    pub const TARGET_HIT: &str = "minecraft:target_hit";
    /// `CriteriaTriggers.BREWED_POTION`.
    pub const BREWED_POTION: &str = "minecraft:brewed_potion";
    /// `CriteriaTriggers.ENCHANTED_ITEM`.
    pub const ENCHANTED_ITEM: &str = "minecraft:enchanted_item";
    /// `CriteriaTriggers.FILLED_BUCKET`.
    pub const FILLED_BUCKET: &str = "minecraft:filled_bucket";
    /// `CriteriaTriggers.USING_ITEM`.
    pub const USING_ITEM: &str = "minecraft:using_item";
    /// `CriteriaTriggers.CRAFTER_RECIPE_CRAFTED`.
    pub const CRAFTER_RECIPE_CRAFTED: &str = "minecraft:crafter_recipe_crafted";
    /// `CriteriaTriggers.THROWN_ITEM_PICKED_UP_BY_ENTITY`.
    pub const THROWN_ITEM_PICKED_UP_BY_ENTITY: &str = "minecraft:thrown_item_picked_up_by_entity";
    /// `CriteriaTriggers.THROWN_ITEM_PICKED_UP_BY_PLAYER`.
    pub const THROWN_ITEM_PICKED_UP_BY_PLAYER: &str = "minecraft:thrown_item_picked_up_by_player";
    /// `CriteriaTriggers.NETHER_TRAVEL`.
    pub const NETHER_TRAVEL: &str = "minecraft:nether_travel";
    /// `CriteriaTriggers.LEVITATION`.
    pub const LEVITATION: &str = "minecraft:levitation";
    /// `CriteriaTriggers.FALL_AFTER_EXPLOSION`.
    pub const FALL_AFTER_EXPLOSION: &str = "minecraft:fall_after_explosion";
    /// `CriteriaTriggers.HONEY_BLOCK_SLIDE` (`slide_down_block`).
    pub const SLIDE_DOWN_BLOCK: &str = "minecraft:slide_down_block";
    /// `CriteriaTriggers.LIGHTNING_STRIKE`.
    pub const LIGHTNING_STRIKE: &str = "minecraft:lightning_strike";
    /// `CriteriaTriggers.KILL_MOB_NEAR_SCULK_CATALYST`.
    pub const KILL_MOB_NEAR_SCULK_CATALYST: &str = "minecraft:kill_mob_near_sculk_catalyst";
    /// `CriteriaTriggers.BEE_NEST_DESTROYED`.
    pub const BEE_NEST_DESTROYED: &str = "minecraft:bee_nest_destroyed";
    /// `CriteriaTriggers.AVOID_VIBRATION`.
    pub const AVOID_VIBRATION: &str = "minecraft:avoid_vibration";
    /// `CriteriaTriggers.SUMMONED_ENTITY`.
    pub const SUMMONED_ENTITY: &str = "minecraft:summoned_entity";
    /// `CriteriaTriggers.CURED_ZOMBIE_VILLAGER`.
    pub const CURED_ZOMBIE_VILLAGER: &str = "minecraft:cured_zombie_villager";
    /// `CriteriaTriggers.RAID_WIN` (`hero_of_the_village`).
    pub const HERO_OF_THE_VILLAGE: &str = "minecraft:hero_of_the_village";
    /// `CriteriaTriggers.RIDE_ENTITY_IN_LAVA_TRIGGER` (`ride_entity_in_lava`).
    pub const RIDE_ENTITY_IN_LAVA: &str = "minecraft:ride_entity_in_lava";
    /// `CriteriaTriggers.ALLAY_DROP_ITEM_ON_BLOCK`.
    pub const ALLAY_DROP_ITEM_ON_BLOCK: &str = "minecraft:allay_drop_item_on_block";
    /// `CriteriaTriggers.RAID_OMEN` (no vanilla advancement listens to it).
    pub const RAID_OMEN: &str = "minecraft:raid_omen";
    /// `CriteriaTriggers.USED_ENDER_EYE` (no vanilla advancement listens to it; the
    /// condition is the squared horizontal distance to the located feature).
    pub const USED_ENDER_EYE: &str = "minecraft:used_ender_eye";
}

#[cfg(test)]
type FactRows = std::sync::Arc<std::sync::Mutex<Vec<(i32, &'static str, TriggerFacts)>>>;

#[cfg(test)]
type ItemRows = std::sync::Arc<std::sync::Mutex<Vec<(i32, &'static str, String)>>>;

/// A test sink recording every award: one log line per call, plus the structured facts
/// and item triggers. Nothing here is ignored silently.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct RecordingAwards {
    /// One line per call, in call order.
    pub log: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// `(player, trigger, facts)` of every `trigger_facts` call.
    pub facts: FactRows,
    /// `(player, trigger, item name)` of every `trigger_item` call.
    pub items: ItemRows,
}

#[cfg(test)]
impl RecordingAwards {
    fn line(&self, text: String) {
        if let Ok(mut log) = self.log.lock() {
            log.push(text);
        }
    }
}

#[cfg(test)]
impl AwardSink for RecordingAwards {
    fn award_stat(&mut self, player: i32, stat: &'static str, amount: i32) {
        self.line(format!("stat:{player}:{stat}:{amount}"));
    }

    fn award(&mut self, player: i32, kind: crate::stat::StatKind, value: &str, amount: i32) {
        self.line(format!("award:{player}:{kind:?}:{value}:{amount}"));
    }

    fn trigger(&mut self, player: i32, trigger: &'static str) {
        self.line(format!("trigger:{player}:{trigger}"));
    }

    fn placed_block(&mut self, player: i32, pos: plank_types::BlockPos, state: u16) {
        self.line(format!("placed_block:{player}:{pos:?}:{state}"));
    }

    fn item_used_on_block(
        &mut self,
        player: i32,
        pos: plank_types::BlockPos,
        state: u16,
        item: &plank_items::ItemStack,
    ) {
        self.line(format!(
            "item_used_on_block:{player}:{pos:?}:{state}:{}",
            item.item().name()
        ));
    }

    fn consume_item(&mut self, player: i32, item: &plank_items::ItemStack) {
        self.line(format!("consume_item:{player}:{}", item.item().name()));
    }

    fn trigger_item(&mut self, player: i32, trigger: &'static str, item: &plank_items::ItemStack) {
        if let Ok(mut items) = self.items.lock() {
            items.push((player, trigger, item.item().name().to_owned()));
        }
        self.line(format!("trigger_item:{player}:{trigger}"));
    }

    fn trigger_entity(&mut self, player: i32, trigger: &'static str, entity_type: &str) {
        self.line(format!("trigger_entity:{player}:{trigger}:{entity_type}"));
    }

    fn trigger_loot(&mut self, player: i32, loot_table: &str) {
        self.line(format!("trigger_loot:{player}:{loot_table}"));
    }

    fn trigger_beacon(&mut self, player: i32, level: i32) {
        self.line(format!("trigger_beacon:{player}:{level}"));
    }

    fn bred_animals(&mut self, player: i32, child: Option<&str>, parent: &str, partner: &str) {
        self.line(format!(
            "bred_animals:{player}:{}:{parent}:{partner}",
            child.unwrap_or("<none>")
        ));
    }

    fn tamed_animal(&mut self, player: i32, animal: &EntityFact) {
        self.line(format!("tamed_animal:{player}:{}", animal.entity_type));
    }

    fn villager_trade(&mut self, player: i32) {
        self.line(format!("villager_trade:{player}"));
    }

    fn trigger_facts(&mut self, player: i32, trigger: &'static str, facts: TriggerFacts) {
        if let Ok(mut recorded) = self.facts.lock() {
            recorded.push((player, trigger, facts));
        }
        self.line(format!("trigger_facts:{player}:{trigger}"));
    }
}
