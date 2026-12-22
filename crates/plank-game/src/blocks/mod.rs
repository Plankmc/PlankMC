//! Block behaviour: the hooks, the reaction table, shape updates, support queries, placement
//! families and signs; and the M9b blocks whose rules are their own (composters, cauldrons,
//! corals, budding amethyst, weathering copper, pointed dripstone and sulfur spikes, shelves).
//!
//! [`BlockBehaviour`] is the dispatch hook through which `set_block`, the neighbour updater,
//! the tick runners, block events and redstone reach per-block behaviour (vanilla's
//! `BlockBehaviour` overrides). Every method defaults to vanilla's base behaviour, which for
//! these hooks is "do nothing" / "keep the state" / "no signal", so [`NoBehaviour`] is a
//! complete, inert implementation. The placement families and the M9 reaction table
//! ([`reactor`]) provide the real one; [`vanilla`] returns the implementation the server uses.
//!
//! M10 (design D46) adds the entity hooks (`entity_inside`, `step_on`, `fall_on`,
//! `update_entity_movement_after_fall_on`, `collision_shape_for`) and the explosion hooks
//! (`on_explosion_hit`, `drop_from_explosion`, `was_exploded`), and the modules their bodies
//! live in: [`contact`], [`falling`], [`tnt`], [`cake`], [`respawn_anchor`], [`bed_spawn`] and
//! [`dripleaf`].
//!
//! M10b (design B28, B38) adds `on_projectile_hit` with the facts a block reads about the
//! projectile ([`ProjectileFacts`]; the reactions live in [`projectile_hit`]) and the TRIGGER
//! explosion reactions ([`wind_trigger`]).

pub mod amethyst;
pub mod bed_spawn;
pub mod beehive;
pub mod bookshelf;
pub mod brittle_ice;
pub mod cake;
pub mod candle;
pub mod cauldron;
pub mod classes;
pub mod command_block;
pub mod composter;
pub mod contact;
pub mod coral;
pub mod creaking_heart;
pub mod decorated_pot;
pub mod dripleaf;
pub mod dripstone;
pub mod falling;
pub mod families;
pub mod flower_pot;
pub mod golem_pattern;
pub mod golem_statue;
pub mod infested;
pub mod jigsaw_block;
pub mod lightning_rod;
pub mod projectile_hit;
pub mod pumpkin;
pub mod reactor;
pub mod respawn_anchor;
pub mod sculk;
pub mod shape_update;
pub mod shelf;
pub mod sign;
pub mod structure_block;
pub mod support;
pub mod tnt;
pub mod weathering;
pub mod wind_trigger;
pub mod wither_build;

use std::borrow::Cow;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};
use plank_world::BlockEntity;

pub use shape_update::ShapeUpdate;

use crate::entity::EntityRef;
use crate::entity::physics::inside::InsideEffectCollector;
use crate::entity::physics::movement::FallDamage;
use crate::entity::physics::shapes::{CollisionContext, default_collision_shape};
use crate::interaction::place_context::{Hit, Placer};
use crate::world::explosion::{self, ExplosionDrops, ExplosionParams};
use crate::world::flags::UpdateFlags;
use crate::world::precipitation::Precipitation;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, Direction};

/// Per-block reactions to world changes. Implementations dispatch on the block of the state
/// they are given; the defaults are vanilla's base-class behaviour.
pub trait BlockBehaviour: Sync + std::fmt::Debug {
    /// `updateShape`: the new state of `update.state` at `update.pos` after its neighbour in
    /// `update.direction` became `update.neighbor_state`. Returning air removes the block.
    /// May schedule ticks (waterlogged blocks, falling blocks).
    fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        let _ = world;
        update.state
    }

    /// `neighborChanged`: the block at `pos` (in `state`) hears that its neighbour, a
    /// `source_block` (`minecraft:block` id), changed. Redstone and fluids react (M9).
    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        source_block: u32,
        moved_by_piston: bool,
    ) {
        let _ = (world, state, pos, source_block, moved_by_piston);
    }

    /// `onPlace`: `state` was just written at `pos` over `old_state`.
    fn on_place(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        old_state: u16,
        moved_by_piston: bool,
    ) {
        let _ = (world, state, pos, old_state, moved_by_piston);
    }

    /// `affectNeighborsAfterRemoval`: `old_state` at `pos` was replaced by another block.
    fn affect_neighbors_after_removal(
        &self,
        world: &mut dyn BlockWorld,
        old_state: u16,
        pos: BlockPos,
        moved_by_piston: bool,
    ) {
        let _ = (world, old_state, pos, moved_by_piston);
    }

    /// `preRemoveSideEffects`: the block entity of `old_state` at `pos` is about to be removed
    /// (containers drop their contents, jukeboxes their disc; the block entity's own hook,
    /// [`crate::loot::drops::pre_remove_side_effects`]).
    fn pre_remove_side_effects(
        &self,
        world: &mut dyn BlockWorld,
        pos: BlockPos,
        old_state: u16,
        block_entity: &BlockEntity,
    ) {
        crate::loot::drops::on_block_entity_removed(world, pos, old_state, block_entity);
    }

    /// `updateIndirectNeighbourShapes`: shape updates beyond the direct neighbours (only
    /// redstone wire overrides it, M9).
    fn update_indirect_neighbour_shapes(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        flags: UpdateFlags,
        limit: i32,
    ) {
        let _ = (world, state, pos, flags, limit);
    }

    /// `tick`: a scheduled block tick of the block of `state` at `pos` runs (D4; the runner
    /// only dispatches it while the block there is still the tick's block). The level random
    /// is `world.context().random`.
    fn tick(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
        let _ = (world, state, pos);
    }

    /// `randomTick`: the random tick of `state` at `pos` (D10), with the random-tick random.
    fn random_tick(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        random: &mut SimpleRandom,
    ) {
        let _ = (world, state, pos, random);
    }

    /// The fluid tick of `fluid` (a `minecraft:fluid` id) at `pos`, whose block state is
    /// `state` (D4; dispatched only when the position's fluid type is exactly `fluid`).
    fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
        let _ = (world, pos, state, fluid);
    }

    /// `triggerEvent`: a queued block event `(b0, b1)` runs for `state` at `pos` (D8);
    /// `true` sends the `block_event` packet.
    fn trigger_event(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        b0: i32,
        b1: i32,
    ) -> bool {
        let _ = (world, state, pos, b0, b1);
        false
    }

    /// `handlePrecipitation`: rain or snow fell on `state` at `pos` (D11). The default does
    /// nothing; cauldrons and the redstone components override it.
    fn handle_precipitation(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        kind: Precipitation,
    ) {
        let _ = (world, state, pos, kind);
    }

    /// `setPlacedBy`: `state` was just placed at `pos` by `placer` (`None`: a dispenser)
    /// with `item` (the stack placed, when the placer carries one).
    fn set_placed_by(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        placer: Option<&Placer>,
        item: Option<&plank_items::ItemStack>,
    ) {
        let _ = (world, state, pos, placer, item);
    }

    /// `attack`: the player with entity id `player` started digging `state` at `pos`.
    fn attack(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
        let _ = (world, state, pos, player);
    }

    /// `playerWillDestroy`'s block part: the player with entity id `player`, holding `tool` in
    /// the main hand, is about to break `state` at `pos` (fire's level event 1009, M9b D20).
    /// Digging calls it where it handles doors and beds, before the break particles. Returns
    /// the state the rest of the break uses (vanilla's `adjustedState`: a decorated pot cracked
    /// by a tool).
    fn player_will_destroy(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        player: i32,
        tool: &plank_items::ItemStack,
    ) -> u16 {
        let _ = (world, state, pos, player, tool);
        state
    }

    /// `isSignalSource`.
    fn is_signal_source(&self, state: u16) -> bool {
        let _ = state;
        false
    }

    /// `getSignal`: the weak power of `state` at `pos` towards the receiver at
    /// `pos - direction` (RS §1.4's direction convention), 0–15.
    fn signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        let _ = (world, state, pos, direction);
        0
    }

    /// `getDirectSignal`: the strong power of `state` at `pos` towards the receiver at
    /// `pos - direction`, 0–15.
    fn direct_signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        let _ = (world, state, pos, direction);
        0
    }

    /// `hasAnalogOutputSignal`.
    fn has_analog_output(&self, state: u16) -> bool {
        let _ = state;
        false
    }

    /// `getAnalogOutputSignal`, 0–15 (mutable: it may decode a container into the live store).
    fn analog_output(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
        let _ = (world, state, pos);
        0
    }

    /// `isRedstoneConductor` of `state` at `pos` (the probe's flag,
    /// [`crate::redstone::signal::is_conductor`]).
    fn is_conductor(&self, world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
        crate::redstone::signal::is_conductor(world, state, pos)
    }

    /// `RedStoneWireBlock.shouldConnectTo(state, direction)`: whether wire connects to
    /// `state` from `direction` (`None`: the step up or down a block). Vanilla's base: a
    /// signal source, for a horizontal direction.
    fn wire_connects(&self, state: u16, direction: Option<Direction>) -> bool {
        direction.is_some() && self.is_signal_source(state)
    }

    // M10 (design D46): entities and explosions.

    /// `entityInside`: `entity` is inside the block `state` at `pos` during the contact pass
    /// (D11); `precise` when the entity's box (not just its movement) intersects the shape.
    /// Effects that flush per step go to `collector`.
    fn entity_inside(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        entity: EntityRef,
        precise: bool,
        collector: &mut InsideEffectCollector,
    ) {
        let _ = (world, state, pos, entity, precise, collector);
    }

    /// `stepOn`: `entity` stands on `state` at `pos` (on ground, the legacy on-position).
    fn step_on(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
        let _ = (world, state, pos, entity);
    }

    /// `fallOn`: `entity` landed on `state` at `pos` after falling `fall_distance` blocks.
    /// Returns the `causeFallDamage` the block asks for; vanilla's base is the full fall
    /// with multiplier 1 and the `fall` damage type.
    fn fall_on(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        entity: EntityRef,
        fall_distance: f64,
    ) -> FallDamage {
        let _ = (world, state, pos, entity);
        FallDamage::plain(fall_distance)
    }

    /// `updateEntityMovementAfterFallOn`: the motion of an entity that landed on `state`
    /// (`living`: a living entity; `suppresses_bounce`: `#suppresses_bounce` or sneaking).
    /// Vanilla's base stops the vertical motion.
    fn update_entity_movement_after_fall_on(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        motion: Vec3,
        living: bool,
        suppresses_bounce: bool,
    ) -> Vec3 {
        let _ = (world, state, living, suppresses_bounce);
        Vec3::new(motion.x, 0.0, motion.z)
    }

    /// `getCollisionShape(level, pos, context)`: the block's collision boxes (relative to the
    /// block) as the entity of `context` sees them (D10).
    fn collision_shape_for(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        context: &CollisionContext,
    ) -> Cow<'static, [Aabb]> {
        let _ = (world, pos, context);
        Cow::Borrowed(default_collision_shape(state))
    }

    /// `onExplosionHit`: the explosion breaks `state` at `pos` (D19); the base drops the
    /// block's loot into `drops`, sets air and calls `was_exploded`.
    fn on_explosion_hit(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        explosion: &ExplosionParams,
        drops: &mut ExplosionDrops,
    ) {
        explosion::default_on_explosion_hit(world, state, pos, explosion, drops);
    }

    /// `dropFromExplosion`: whether `state` drops its loot when an explosion breaks it.
    fn drop_from_explosion(&self, state: u16, explosion: &ExplosionParams) -> bool {
        let _ = (state, explosion);
        true
    }

    /// `wasExploded`: an explosion removed `state` from `pos` (TNT chains).
    fn was_exploded(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        explosion: &ExplosionParams,
    ) {
        let _ = (world, state, pos, explosion);
    }

    // M10b (design B38).

    /// `onProjectileHit`: the projectile described by `projectile` hit `state` at `hit.pos`
    /// (called from the projectile's block hit before its own reaction). Vanilla's base does
    /// nothing.
    fn on_projectile_hit(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        hit: &Hit,
        projectile: &ProjectileFacts,
    ) {
        let _ = (world, state, hit, projectile);
    }
}

/// What a block's `on_projectile_hit` reads about the projectile (M10b design B38).
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the projectile"
)]
pub struct ProjectileFacts {
    /// The projectile's entity id.
    pub id: i32,
    /// Its `minecraft:entity_type` id.
    pub type_id: i32,
    /// Its owner, when it resolves.
    pub owner: Option<EntityRef>,
    /// The owner is a player.
    pub owner_is_player: bool,
    /// The projectile is on fire (`isOnFire`).
    pub burning: bool,
    /// Its speed (`getDeltaMovement().length()`).
    pub speed: f64,
    /// `Projectile.mayInteract(level, pos)` at the hit block.
    pub may_interact: bool,
    /// `Projectile.mayBreak(level)`.
    pub may_break: bool,
    /// An `AbstractArrow` (arrows, spectral arrows, tridents).
    pub is_arrow: bool,
}

/// Vanilla's base behaviour for every block: no block reacts to anything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoBehaviour;

impl BlockBehaviour for NoBehaviour {}

/// The behaviour the server runs: the placement families
/// ([`families::FamiliesBehaviour`]).
pub fn vanilla() -> &'static dyn BlockBehaviour {
    &families::FamiliesBehaviour
}

/// `BlockState.hasBlockEntity`: the block of `state` has a block entity.
pub fn has_block_entity(state: u16) -> bool {
    plank_world::expected_block_entity(state).is_some()
}

/// `shouldChangedStateKeepBlockEntity`: whether the block entity of `old_state` survives the
/// change to a different block `new_state` (copper chests and copper golem statues keep theirs
/// when they oxidise or are waxed).
pub fn keeps_block_entity(new_state: u16, old_state: u16) -> bool {
    let name = |state| plank_data::blocks::block_of_state(state).map_or("", |b| b.name);
    let (new, old) = (name(new_state), name(old_state));
    ["copper_chest", "copper_golem_statue"]
        .iter()
        .any(|family| new.ends_with(family) && old.ends_with(family))
}

/// `newBlock instanceof BaseRailBlock`: rails always notify their neighbours when replaced.
pub fn is_rail(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| {
        matches!(
            b.name,
            "minecraft:rail"
                | "minecraft:powered_rail"
                | "minecraft:detector_rail"
                | "minecraft:activator_rail"
        )
    })
}

#[cfg(test)]
mod game_event_block_tests;
#[cfg(test)]
mod game_event_hive_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::blocks::default_state;

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    #[test]
    fn block_entity_facts() {
        assert!(has_block_entity(state("minecraft:chest")));
        assert!(has_block_entity(state("minecraft:oak_sign")));
        assert!(!has_block_entity(state("minecraft:stone")));
        assert!(keeps_block_entity(
            state("minecraft:exposed_copper_chest"),
            state("minecraft:copper_chest")
        ));
        assert!(keeps_block_entity(
            state("minecraft:waxed_copper_chest"),
            state("minecraft:copper_chest")
        ));
        assert!(!keeps_block_entity(
            state("minecraft:chest"),
            state("minecraft:copper_chest")
        ));
        assert!(is_rail(state("minecraft:powered_rail")));
        assert!(!is_rail(state("minecraft:stone")));
    }
}
