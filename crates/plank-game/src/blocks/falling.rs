//! The block side of falling blocks (M10 design D17): which blocks fall
//! ([`crate::blocks::reactor::FallingKind`]), the free-below test, the fall delays, the
//! landing's replacement test, `on_land` (anvil level event 1031, concrete powder hardening),
//! `on_broken_after_fall` (anvil 1029, brushable 2001 at the entity's centre, speleothems
//! 1045), the falling stalactite column and the dragon egg's teleport on use and attack. The
//! fall tick itself stays in [`crate::blocks::families::ticked::falling`]; the entity is
//! [`crate::entity::falling_block`].
//!
//! Level events go to the entity outbox ([`EntityEvent::LevelEvent`]), so they follow the
//! landing's `add_transient_block` and `remove_entities` in vanilla's order; a silent falling
//! block sends none.

use plank_types::{BlockPos, Vec3};

use super::families::state::{self, get, get_dir, in_static_tag};
use crate::entity::events::EntityEvent;
use crate::entity::falling_block::{self, FallingBlockEntity};
use crate::entity::{Entity, EntityKind, EntityRef};
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource, UseContext, UseOutcome};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, Direction, relative, remove_block};

/// `FallingBlock.getDelayAfterPlace`.
pub const FALL_DELAY: i32 = 2;
/// `DragonEggBlock.getDelayAfterPlace`.
pub const DRAGON_EGG_FALL_DELAY: i32 = 5;
/// The anvil's `FallHurtAmount` when it falls (`AnvilBlock.falling`).
pub const ANVIL_FALL_DAMAGE: f32 = 2.0;
/// The anvil's `FallHurtMax`.
pub const ANVIL_FALL_DAMAGE_MAX: i32 = 40;
/// The stalactite tip's `FallHurtMax`.
pub const STALACTITE_FALL_DAMAGE_MAX: i32 = 40;
/// The block tag of every speleothem (pointed dripstone, sulfur spikes).
const SPELEOTHEMS: &str = "minecraft:speleothems";
/// Tries of the dragon egg's teleport.
const EGG_TRIES: usize = 1000;

/// `FallingBlock.isFree(state)`: air, `#fire`, a liquid or a replaceable block below.
pub fn is_free(state: u16) -> bool {
    state::is_air(state)
        || in_static_tag(state, "minecraft:fire")
        || plank_data::physics::block_of_state(state).is_some_and(|b| b.liquid)
        || state::replaceable(state)
}

/// `getDelayAfterPlace` of a falling block: 5 for the dragon egg, 2 otherwise.
pub fn fall_delay(state: u16) -> i32 {
    if state::name(state) == "minecraft:dragon_egg" {
        DRAGON_EGG_FALL_DELAY
    } else {
        FALL_DELAY
    }
}

/// Whether `state` is a speleothem (pointed dripstone or a sulfur spike).
pub fn is_speleothem(state: u16) -> bool {
    in_static_tag(state, SPELEOTHEMS)
}

/// The placer a `DirectionalPlaceContext` stands for: no player.
fn no_player() -> Placer {
    Placer {
        entity_id: -1,
        uuid: 0,
        mode: plank_types::GameMode::Survival,
        yaw: 0.0,
        pitch: 0.0,
        eyes: Vec3::new(0.0, 0.0, 0.0),
        feet: Vec3::new(0.0, 0.0, 0.0),
        secondary_use: false,
        op_level: 0,
    }
}

/// `state.canBeReplaced(new DirectionalPlaceContext(level, pos, DOWN, EMPTY, UP))`: the
/// landing cell's test (no held item, so a slab or a snow layer of more than one layer stays).
pub fn can_be_replaced_on_landing(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let placer = no_player();
    let item = plank_items::ItemStack::EMPTY;
    let hit = Hit {
        pos,
        face: Direction::Up,
        location: Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y),
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
    };
    let context = PlaceContext::new(world, &placer, Hand::Main, &item, hit);
    super::families::can_be_replaced(world, state, &context)
}

/// The block's fall when its tick finds it free (`FallingBlock.tick` and its overrides): the
/// entity from [`falling_block::fall`], then the block's `falling` hook (anvils hurt with 2
/// per block up to 40; brushable blocks never drop). Returns the entity's id.
pub fn start_falling(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> Option<i32> {
    let id = falling_block::fall(world, pos, state)?;
    let anvil = in_static_tag(state, "minecraft:anvil");
    let brushable = is_brushable(state);
    falling_block::with_falling(world, id, |_, block: &mut FallingBlockEntity| {
        if anvil {
            block.set_hurts_entities(ANVIL_FALL_DAMAGE, ANVIL_FALL_DAMAGE_MAX);
        }
        if brushable {
            block.disable_drop();
        }
    });
    Some(id)
}

/// Whether `state` is a brushable block (suspicious sand or gravel).
fn is_brushable(state: u16) -> bool {
    plank_data::physics::block_of_state(state).is_some_and(|b| b.class == "BrushableBlock")
}

/// Whether the speleothem `state` points down (`isStalactite`).
fn is_stalactite(state: u16) -> bool {
    is_speleothem(state) && get_dir(state, "vertical_direction") == Some(Direction::Down)
}

/// `isTip(state, true)`: a tip or a merged tip.
fn is_tip(state: u16) -> bool {
    matches!(get(state, "thickness"), Some("tip" | "tip_merge"))
}

/// `spawnFallingStalactite`: from `pos` down, every stalactite of the column falls; the tip
/// (the last one) hurts with `max(1 + pos.y − tip.y, 6)` per block, at most 40. Returns the
/// entities' ids, top first.
pub fn spawn_falling_stalactite(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> Vec<i32> {
    let mut ids = Vec::new();
    let mut at = pos;
    let mut current = state;
    while is_stalactite(current) {
        let Some(id) = falling_block::fall(world, at, current) else {
            break;
        };
        ids.push(id);
        if is_tip(current) {
            let size = (1 + pos.y - at.y).max(6);
            #[allow(clippy::cast_precision_loss, reason = "a small block count")]
            let damage = size as f32;
            falling_block::with_falling(world, id, |_, block| {
                block.set_hurts_entities(damage, STALACTITE_FALL_DAMAGE_MAX);
            });
            break;
        }
        at = relative(at, Direction::Down);
        current = world.state(at);
    }
    ids
}

/// `Fallable.onLand`: the falling entity `id` landed as `state` at `pos`, replacing
/// `replaced`. The entity is read from the store; once it is gone (vanilla discards it before
/// `onLand`), it counts as not silent. The entity's own landing uses [`landed`] with the
/// removed record.
pub fn on_land(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, replaced: u16, id: i32) {
    let silent = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| e.base.silent);
    land_effects(world, pos, state, replaced, silent);
}

/// `Fallable.onBrokenAfterFall`: the falling entity `id` of `state` broke at `pos` (the
/// entity's own break uses [`broken_after_fall`] with the removed record; a missing record
/// sends nothing for a brushable block, whose event needs the entity's box).
pub fn on_broken_after_fall(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, id: i32) {
    if let Some(entity) = world.context_ref().entities.get(id).cloned() {
        broken_after_fall(world, pos, state, &entity);
    } else if !is_brushable(state) {
        broken_effects(world, pos, state, None, false);
    }
}

/// `onLand` with the discarded record of the falling block.
pub fn landed(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    replaced: u16,
    entity: &Entity,
) {
    land_effects(world, pos, state, replaced, entity.base.silent);
}

/// `onBrokenAfterFall` with the discarded record of the falling block.
pub fn broken_after_fall(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, entity: &Entity) {
    let block_state = match &entity.kind {
        EntityKind::FallingBlock(block) => block.state,
        _ => state,
    };
    broken_effects(world, pos, block_state, Some(entity), entity.base.silent);
}

fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::LevelEvent { event, pos, data });
}

/// The `onLand` of each block: anvils send level event 1031 (unless silent), concrete
/// powder hardens when the replaced block held water or water touches it.
fn land_effects(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    replaced: u16,
    silent: bool,
) {
    if in_static_tag(state, "minecraft:anvil") {
        if !silent {
            level_event(world, 1031, pos, 0);
        }
    } else if state::name(state).ends_with("_concrete_powder")
        && (state::is_water(replaced) || touches_water(world.as_dyn(), pos))
        && let Some(concrete) = state::name(state)
            .strip_suffix("_powder")
            .and_then(state::default_of)
    {
        world.set_block_default(pos, concrete, UpdateFlags::ALL);
    }
}

/// `ConcretePowderBlock.touchesLiquid`: a neighbour holds water and does not seal the face
/// towards `pos` (the block below only counts when the position itself holds water).
fn touches_water(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let here = world.state(pos);
    Direction::ALL.iter().any(|&direction| {
        if direction == Direction::Down && !state::is_water(here) {
            return false;
        }
        let neighbour = world.state(relative(pos, direction));
        state::is_water(neighbour) && !state::sturdy(neighbour, direction.opposite())
    })
}

/// The `onBrokenAfterFall` of each block: anvils 1029, speleothems 1045 (unless silent);
/// brushable blocks 2001 with the state's id at the cell of the entity's box centre, then
/// `block_destroy` from the entity.
fn broken_effects(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    entity: Option<&Entity>,
    silent: bool,
) {
    if in_static_tag(state, "minecraft:anvil") {
        if !silent {
            level_event(world, 1029, pos, 0);
        }
    } else if is_speleothem(state) {
        if !silent {
            // `getStalactiteLandingSound`: pointed dripstone 1045, sulfur spike 1052,
            // icicle 1055.
            let event = match state::name(state) {
                "minecraft:sulfur_spike" => 1052,
                "minecraft:icicle" => 1055,
                _ => 1045,
            };
            level_event(world, event, pos, 0);
        }
    } else if is_brushable(state)
        && let Some(entity) = entity
    {
        let b = entity.bounding_box();
        let exact = Vec3::new(
            f64::midpoint(b[0], b[3]),
            f64::midpoint(b[1], b[4]),
            f64::midpoint(b[2], b[5]),
        );
        let centre = BlockPos::new(floor(exact.x), floor(exact.y), floor(exact.z));
        // `LevelEvent.playParticlesAndSoundDestroyBlock` in the entity outbox.
        let event = if silent && plank_data::game_data::current() == plank_data::GameVersion::V26_4
        {
            2014
        } else {
            2001
        };
        level_event(world, event, centre, i32::from(state));
        // At the box centre itself, not a block's.
        let context = GameEventContext::of(EntityRef::Stored(entity.id()));
        world.post_game_event(GameEvent::BLOCK_DESTROY, exact, &context);
    }
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Mth.floor"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

// =============================================================================================
// The dragon egg
// =============================================================================================

/// `DragonEggBlock.teleport`: up to 1000 tries of a random offset (±15 laterally, ±7
/// vertically, each the difference of two draws) for an air cell with a non-air block below,
/// inside the build height and the world border; the first one gets the egg (flags 2), with
/// level event 2015 at the old cell, and the egg's cell is removed. `next(world, bound)` is
/// the level random's `nextInt(bound)`. Returns the new position.
pub fn teleport_egg(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    next: &mut dyn FnMut(&mut dyn BlockWorld, i32) -> i32,
) -> Option<BlockPos> {
    let min_y = world.min_y();
    let max_y = min_y + world.height();
    for _ in 0..EGG_TRIES {
        let dx = next(world, 16) - next(world, 16);
        let dy = next(world, 8) - next(world, 8);
        let dz = next(world, 16) - next(world, 16);
        let target = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
        let below = BlockPos::new(target.x, target.y - 1, target.z);
        // `getBlockState(testPos).isAir() && !getBlockState(testPos.below()).isAir() &&
        // worldBorder.isWithinBounds(testPos) && level.isInsideBuildHeight(testPos)`.
        if target.y >= min_y
            && target.y < max_y
            && state::is_air(world.state(target))
            && !state::is_air(world.state(below))
            && world.world_border().is_within_bounds_block(target)
        {
            // `level.levelEvent(2015, pos, BlockUtil.packDifferenceInPosition(pos, testPos,
            // 16, 8, 16))`: the old cell and the displacement packed with its radii, before
            // the move.
            let packed = ((dx + 16) & 0xFF) << 16 | ((dy + 8) & 0xFF) << 8 | ((dz + 16) & 0xFF);
            level_event(world, 2015, pos, packed);
            world.set_block_default(target, state, UpdateFlags::CLIENTS);
            remove_block(world, pos, false);
            return Some(target);
        }
    }
    None
}

/// `DragonEggBlock.useWithoutItem`: the egg teleports (a success, swung by the client);
/// `None` for any other block.
pub fn dragon_egg_use(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    if state::name(state) != "minecraft:dragon_egg" {
        return None;
    }
    let random = &mut *context.random;
    teleport_egg(world, state, hit.pos, &mut |_, bound| {
        random.next_int_bounded(bound)
    });
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Client,
    )))
}

/// `DragonEggBlock.attack`: the egg teleports, drawing from the level random.
pub fn dragon_egg_attack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if state::name(state) != "minecraft:dragon_egg" {
        return;
    }
    teleport_egg(world, state, pos, &mut |world, bound| {
        crate::loot::random::RandomSource::next_int_bounded(&mut world.context().random, bound)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;
    use plank_types::BlockPos;

    /// The level events a speleothem's broken-after-fall sends.
    fn landing_events(block: &str) -> Vec<i32> {
        let mut world = MemoryWorld::new();
        let state = plank_data::blocks::default_state(&format!("minecraft:{block}")).unwrap();
        broken_effects(&mut world, BlockPos::new(0, 0, 0), state, None, false);
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|event| match event {
                EntityEvent::LevelEvent { event, .. } => Some(*event),
                _ => None,
            })
            .collect()
    }

    /// Every speleothem has its own landing sound: pointed dripstone 1045, sulfur spike 1052
    /// (both versions), icicle 1055 (26.4).
    #[test]
    fn speleothem_landing_sounds() {
        assert_eq!(landing_events("pointed_dripstone"), [1045]);
        assert_eq!(landing_events("sulfur_spike"), [1052]);
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(landing_events("icicle"), [1055]);
        });
    }

    /// `DragonEggBlock.teleport`: a target needs air, a non-air block below, the build
    /// height and the world border; the accepted one sends level event 2015 at the old cell
    /// with `BlockUtil.packDifferenceInPosition(pos, testPos, 16, 8, 16)` before the egg moves.
    #[test]
    fn dragon_egg_teleport_sends_the_directional_event() {
        let mut world = MemoryWorld::new();
        let egg = plank_data::blocks::default_state("minecraft:dragon_egg").unwrap();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let pos = BlockPos::new(0, 64, 0);
        world.set_block_default(pos, egg, UpdateFlags::CLIENTS);
        let mut border = crate::world::WorldBorder::new();
        let _ = border.set_size(8.0);
        world.set_border(border);
        // The first try's cell has nothing below it, the second's is outside the border
        // (it has a floor), the third is accepted.
        world.set_block_default(BlockPos::new(10, 63, 0), stone, UpdateFlags::CLIENTS);
        world.set_block_default(BlockPos::new(3, 63, 3), stone, UpdateFlags::CLIENTS);
        let mut draws = [2, 0, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0, 3, 0, 0, 0, 3, 0].into_iter();
        let target = teleport_egg(&mut world, egg, pos, &mut |_, _| draws.next().unwrap())
            .expect("the third try is accepted");
        assert_eq!(target, BlockPos::new(3, 64, 3));
        let events: Vec<(i32, BlockPos, i32)> = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|event| match event {
                EntityEvent::LevelEvent { event, pos, data } => Some((*event, *pos, *data)),
                _ => None,
            })
            .collect();
        let packed = ((3 + 16) << 16) | (8 << 8) | (3 + 16);
        assert_eq!(events, [(2015, pos, packed)]);
        assert_eq!(world.state(target), egg);
        assert_ne!(world.state(pos), egg);
    }
}
