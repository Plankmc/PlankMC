//! The blocks' projectile reactions (M10b design B38, B38a; PJ §1.12; X1 S8): target blocks
//! (power from the hit point, held 20 ticks for arrows and 8 for the rest), TNT primed by a
//! burning projectile, campfires, candles and candle cakes lit, chorus flowers and decorated
//! pots broken (`may_interact` and `may_break`), pointed dripstone and sulfur spikes broken by
//! a fast trident, bells rung from the hit face, the amethyst family's chime and big dripleaf's
//! full tilt.
//!
//! [`crate::blocks::families::FamiliesBehaviour`] routes `on_projectile_hit` of those blocks
//! here (the routing is [`reacts`], by vanilla class: `TargetBlock`, `TntBlock`,
//! `CampfireBlock`, `CandleBlock`, `CandleCakeBlock`, `ChorusFlowerBlock`,
//! `DecoratedPotBlock`, the `SpeleothemBlock`s, `BellBlock`, the `AmethystBlock`s and
//! `BigDripleafBlock`), and the target block's own rules (its tick, placement and signal:
//! [`target_tick`], [`target_on_place`], [`target_signal`]).
//!
//! A projectile's block hit (`Projectile.onHitBlock`) runs [`hit_block`]: the facts the block
//! reads ([`facts`]) and the block behaviour's `on_projectile_hit`, before the projectile's
//! own reaction.
//!
//! The target block awards its `target_hit` statistic and trigger here; the bell's ring
//! statistic remains a no-op hook; game events have no listener in Plank.

use plank_items::ItemStack;
use plank_types::{BlockPos, GameMode, Vec3};

use super::ProjectileFacts;
use crate::blocks::families::state::{
    Axis, axis, get, get_bool, get_dir, get_int, is_horizontal, same_block, with, with_bool,
    with_int,
};
use crate::entity::players::PlayerPort;
use crate::entity::projectile;
use crate::entity::tnt::{self, Owner};
use crate::entity::{EntityKind, EntityRef, types};
use crate::interaction::place_context::Hit;
use crate::interaction::rules::{SpawnProtection, can_break_in_adventure};
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::world::events::SoundSource;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, destroy_block, remove_block};

/// How long a target block holds its power after an arrow's (`AbstractArrow`) hit.
pub const TARGET_ARROW_TICKS: i32 = 20;
/// How long a target block holds its power after any other projectile's hit.
pub const TARGET_OTHER_TICKS: i32 = 8;
/// A trident breaks pointed dripstone only faster than this (`getDeltaMovement().length()`).
pub const DRIPSTONE_BREAK_SPEED: f64 = 0.6;
/// `isProperHit` (bells): hits above this height of the block do not ring it (`0.8124F`).
const BELL_MAX_HIT_HEIGHT: f32 = 0.8124;
/// The big dripleaf's full tilt lasts this long before it resets
/// (`DELAY_UNTIL_NEXT_TILT_STATE`).
const DRIPLEAF_FULL_TICKS: i32 = 100;

/// A block's projectile reaction (its vanilla class's `onProjectileHit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reaction {
    Target,
    Tnt,
    Campfire,
    Candle,
    CandleCake,
    ChorusFlower,
    DecoratedPot,
    Speleothem,
    Bell,
    Amethyst,
    BigDripleaf,
}

/// The reaction of a vanilla block class.
fn reaction_of_class(class: &str) -> Option<Reaction> {
    Some(match class {
        "TargetBlock" => Reaction::Target,
        "TntBlock" => Reaction::Tnt,
        "CampfireBlock" => Reaction::Campfire,
        "CandleBlock" => Reaction::Candle,
        "CandleCakeBlock" => Reaction::CandleCake,
        "ChorusFlowerBlock" => Reaction::ChorusFlower,
        "DecoratedPotBlock" => Reaction::DecoratedPot,
        "PointedDripstoneBlock" | "SulfurSpikeBlock" | "IcicleBlock" => Reaction::Speleothem,
        "BellBlock" => Reaction::Bell,
        "AmethystBlock" | "BuddingAmethystBlock" | "AmethystClusterBlock" => Reaction::Amethyst,
        "BigDripleafBlock" => Reaction::BigDripleaf,
        _ => return None,
    })
}

/// The reaction of the block of `state`, from a table by block index.
fn reaction(state: u16) -> Option<Reaction> {
    static TABLE: std::sync::OnceLock<Vec<Option<Reaction>>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        (0..plank_data::blocks::BLOCKS.len())
            .map(|index| plank_data::physics::block(index).and_then(|p| reaction_of_class(p.class)))
            .collect()
    });
    plank_data::blocks::block_index(state).and_then(|index| table.get(index).copied().flatten())
}

/// Whether the block of `state` reacts to projectiles (B38): target, TNT, campfires, candles,
/// candle cakes, chorus flowers, decorated pots, pointed dripstone and sulfur spikes, bells,
/// the amethyst family (blocks, budding, buds, clusters) and big dripleaf.
pub fn reacts(state: u16) -> bool {
    reaction(state).is_some()
}

/// Whether `state` is a target block.
pub fn is_target(state: u16) -> bool {
    reaction(state) == Some(Reaction::Target)
}

/// `onProjectileHit` of the reacting blocks (B38), dispatched on the block of `state`.
pub fn on_projectile_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    hit: &Hit,
    projectile: &ProjectileFacts,
) {
    let Some(reaction) = reaction(state) else {
        return;
    };
    match reaction {
        Reaction::Target => target_hit(world, state, hit, projectile),
        Reaction::Tnt => tnt_hit(world, hit.pos, projectile),
        Reaction::Campfire => {
            if projectile.burning
                && projectile.may_interact
                && !get_bool(state, "lit")
                && !get_bool(state, "waterlogged")
            {
                light(world, state, hit.pos);
            }
        }
        Reaction::Candle => {
            // `CandleBlock.canBeLit`: not waterlogged and not lit.
            if projectile.burning && !get_bool(state, "lit") && !get_bool(state, "waterlogged") {
                light(world, state, hit.pos);
            }
        }
        Reaction::CandleCake => {
            if projectile.burning && !get_bool(state, "lit") {
                light(world, state, hit.pos);
            }
        }
        Reaction::ChorusFlower => {
            if projectile.may_interact && projectile.may_break {
                destroy_block(world, hit.pos, true, Some(projectile.id), UPDATE_LIMIT);
            }
        }
        Reaction::DecoratedPot => {
            if projectile.may_interact && projectile.may_break {
                let cracked = with_bool(state, "cracked", true);
                world.set_block_default(hit.pos, cracked, UpdateFlags::NONE);
                destroy_block(world, hit.pos, true, Some(projectile.id), UPDATE_LIMIT);
            }
        }
        Reaction::Speleothem => {
            if projectile.may_interact
                && projectile.may_break
                && Some(projectile.type_id) == types::type_id("minecraft:trident")
                && projectile.speed > DRIPSTONE_BREAK_SPEED
            {
                destroy_block(world, hit.pos, true, None, UPDATE_LIMIT);
            }
        }
        Reaction::Bell => {
            // `onHit(level, state, hit, player owner, true)`: the side check, then the ring
            // towards the hit face (the owner only feeds a statistic).
            let hit_y = hit.location.y - f64::from(hit.pos.y);
            if bell_proper_hit(state, hit.face, hit_y) {
                crate::redstone::bell::attempt_to_ring(
                    world,
                    hit.pos,
                    Some(hit.face),
                    projectile.owner.filter(|owner| owner.is_player()),
                );
            }
        }
        Reaction::Amethyst => {
            let pitch = 0.5 + world.context().random.next_float() * 1.2;
            play_sound(
                world,
                hit.pos,
                "minecraft:block.amethyst_block.chime",
                SoundSource::Blocks,
                1.0,
                pitch,
                None,
            );
        }
        Reaction::BigDripleaf => dripleaf_full_tilt(world, state, hit.pos),
    }
}

/// `AbstractCandleBlock.setLit` and the campfire's lighting: `lit` with flags 11.
fn light(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    world.set_block_default(
        pos,
        with_bool(state, "lit", true),
        UpdateFlags::ALL_IMMEDIATE,
    );
}

// =============================================================================================
// Target blocks (B38a; X1 S8)
// =============================================================================================

/// `TargetBlock.getRedstoneStrength`: `d` is the larger distance of the hit point from the
/// face centre over the two in-face axes (`|frac − 0.5|` of the hit location's coordinates,
/// float noise included), and the power is `max(1, ⌈15 × clamp((0.5 − d) / 0.5, 0, 1)⌉)`.
pub fn target_power(face: Direction, location: Vec3) -> i32 {
    let off_centre = |value: f64| (value - value.floor() - 0.5).abs();
    let (dx, dy, dz) = (
        off_centre(location.x),
        off_centre(location.y),
        off_centre(location.z),
    );
    let distance = match axis(face) {
        Axis::Y => dx.max(dz),
        Axis::Z => dx.max(dy),
        Axis::X => dy.max(dz),
    };
    let scaled = 15.0 * ((0.5 - distance) / 0.5).clamp(0.0, 1.0);
    mth_ceil(scaled).max(1)
}

/// `Mth.ceil(double)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.ceil's (int) cast of a value in [0, 15]"
)]
fn mth_ceil(value: f64) -> i32 {
    let truncated = value as i32;
    if value > f64::from(truncated) {
        truncated + 1
    } else {
        truncated
    }
}

/// `TargetBlock.onProjectileHit` → `updateRedstoneOutput`: when no tick of the target is
/// scheduled, the power ([`target_power`]) is written with `setBlockAndUpdate` and the reset
/// scheduled in 20 ticks for arrows, 8 for the rest; a second hit in the window changes
/// nothing (X1 S8).
fn target_hit(world: &mut dyn BlockWorld, state: u16, hit: &Hit, projectile: &ProjectileFacts) {
    let power = target_power(hit.face, hit.location);
    let duration = if projectile.is_arrow {
        TARGET_ARROW_TICKS
    } else {
        TARGET_OTHER_TICKS
    };
    if !has_scheduled_tick(world.as_dyn(), TickKind::Block, hit.pos, block_id(state)) {
        world.set_block_default(hit.pos, with_int(state, "power", power), UpdateFlags::ALL);
        schedule_block_tick(world, hit.pos, state, duration);
    }
    // `TargetBlock.onProjectileHit`: a player owner's TARGET_HIT statistic and trigger.
    if let Some(EntityRef::Player(owner)) = projectile.owner.filter(|_| projectile.owner_is_player)
    {
        let projectile_pos = world
            .context_ref()
            .entities
            .get(projectile.id)
            .map(|entity| entity.base.pos);
        let owner_pos = world
            .players()
            .iter()
            .find(|facts| facts.entity_id == owner)
            .map(|facts| facts.feet);
        let delta = match (projectile_pos, owner_pos) {
            (Some(at), Some(from)) => Some(Vec3::new(at.x - from.x, at.y - from.y, at.z - from.z)),
            _ => None,
        };
        let award = &mut world.context().award;
        award.award_stat(owner, crate::award::stat::TARGET_HIT, 1);
        award.trigger_facts(
            owner,
            crate::award::trigger::TARGET_HIT,
            crate::award::TriggerFacts {
                signal_strength: Some(power),
                position: Some(hit.location),
                projectile: Some(crate::award::EntityFact {
                    entity_type: types::type_name(projectile.type_id)
                        .unwrap_or("minecraft:unknown")
                        .to_owned(),
                    position: projectile_pos,
                    distance_delta: delta,
                    ..crate::award::EntityFact::default()
                }),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
}

/// `TargetBlock.tick`: a powered target goes back to 0 (`setBlockAndUpdate`).
pub fn target_tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if get_int(state, "power").unwrap_or(0) != 0 {
        world.set_block_default(pos, with_int(state, "power", 0), UpdateFlags::ALL);
    }
}

/// `TargetBlock.onPlace`: a target placed powered (another block before) with no tick
/// scheduled goes back to 0 with flags 18.
pub fn target_on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    if same_block(state, old_state) || get_int(state, "power").unwrap_or(0) <= 0 {
        return;
    }
    if !has_scheduled_tick(world.as_dyn(), TickKind::Block, pos, block_id(state)) {
        let flags = UpdateFlags::CLIENTS | UpdateFlags::KNOWN_SHAPE;
        world.set_block_default(pos, with_int(state, "power", 0), flags);
    }
}

/// `TargetBlock.getSignal` (`ownSignal`): the power to every side; a target is always a signal
/// source and gives no direct signal.
pub fn target_signal(state: u16) -> i32 {
    get_int(state, "power").unwrap_or(0)
}

// =============================================================================================
// TNT, bells, big dripleaf
// =============================================================================================

/// `TntBlock.onProjectileHit`: a burning projectile that may interact primes the TNT with its
/// owner when the owner is living (`prime(level, pos, owner, cause)`: refused when
/// `tnt_explodes` is off, or for an adventure player whose cause item, an arrow's pickup stack
/// and otherwise nothing, cannot break the block), then the block is removed.
fn tnt_hit(world: &mut dyn BlockWorld, pos: BlockPos, projectile: &ProjectileFacts) {
    if !projectile.burning || !projectile.may_interact {
        return;
    }
    let record = projectile::get(world.as_dyn(), projectile.id);
    let uuid = record.and_then(|record| record.common.owner);
    let cause = record
        .and_then(|record| record.kind.arrow())
        .map_or_else(ItemStack::default, |arrow| arrow.item.clone());
    let owner = projectile
        .owner
        .filter(|owner| is_living(world.as_dyn(), *owner));
    if let Some(EntityRef::Player(player)) = owner {
        let adventure = world
            .players()
            .iter()
            .any(|facts| facts.entity_id == player && facts.game_mode == GameMode::Adventure);
        if adventure && !can_break_in_adventure(&cause, world.as_dyn(), pos) {
            return;
        }
    }
    let owner = owner.map(|entity| Owner { entity, uuid });
    if tnt::prime_owned(world, pos, owner).is_some() {
        remove_block(world, pos, false);
    }
}

/// Whether `entity` is a `LivingEntity`: players, and records of a living type.
fn is_living(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .and_then(|record| types::info(record.base.type_id))
            .is_some_and(|info| info.living),
    }
}

/// `BellBlock.isProperHit`: a side face (not the top or bottom), at or below `0.8124` of the
/// block, on a side the attachment exposes: a floor bell along its facing axis, a wall bell
/// across it, a ceiling bell on any side.
fn bell_proper_hit(state: u16, face: Direction, hit_y: f64) -> bool {
    if !is_horizontal(face) || hit_y > f64::from(BELL_MAX_HIT_HEIGHT) {
        return false;
    }
    let Some(facing) = get_dir(state, "facing") else {
        return false;
    };
    match get(state, "attachment") {
        Some("floor") => axis(facing) == axis(face),
        Some("single_wall" | "double_wall") => axis(facing) != axis(face),
        Some("ceiling") => true,
        _ => false,
    }
}

/// `BigDripleafBlock.onProjectileHit` → `setTiltAndScheduleTick(FULL, tilt_down)`: `tilt`
/// full with flags 2, the tilt-down sound (volume 1, pitch `0.8 + 0.4 × nextFloat`, level
/// random), and the reset scheduled in 100 ticks.
fn dripleaf_full_tilt(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let tilted = with(state, "tilt", "full");
    world.set_block_default(pos, tilted, UpdateFlags::CLIENTS);
    let pitch = world.context().random.next_float() * (1.2 - 0.8) + 0.8;
    play_sound(
        world,
        pos,
        "minecraft:block.big_dripleaf.tilt_down",
        SoundSource::Blocks,
        1.0,
        pitch,
        None,
    );
    schedule_block_tick(world, pos, tilted, DRIPLEAF_FULL_TICKS);
}

// =============================================================================================
// The projectile's side: facts and the block hit
// =============================================================================================

/// The facts a block's `on_projectile_hit` reads about projectile `id` hitting the block at
/// `pos` (B38): its type, its owner resolved now, burning (`isOnFire`: fire ticks and not a
/// fire-immune type), its speed, `may_interact` (with `protection`, the player owner's spawn
/// protection, `None` when none applies) and `may_break` (with the server's
/// `default_game_mode`, which only matters without an owner). `None` when `id` is not a
/// projectile.
pub fn facts(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    pos: BlockPos,
    protection: Option<&SpawnProtection>,
    default_game_mode: GameMode,
) -> Option<ProjectileFacts> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Projectile(record) = &entity.kind else {
        return None;
    };
    let owner = projectile::owner(world, players, id);
    let fire_immune = types::info(entity.base.type_id).is_some_and(|info| info.fire_immune);
    let motion = entity.base.motion;
    Some(ProjectileFacts {
        id,
        type_id: entity.base.type_id,
        owner,
        owner_is_player: matches!(owner, Some(EntityRef::Player(_))),
        burning: !fire_immune && entity.base.remaining_fire_ticks > 0,
        speed: (motion.x * motion.x + motion.y * motion.y + motion.z * motion.z).sqrt(),
        may_interact: projectile::may_interact(world, owner, protection, pos),
        may_break: projectile::may_break(world, players, id, default_game_mode, pos),
        is_arrow: record.kind.is_arrow(),
    })
}

/// `Projectile.onHitBlock`'s block part for projectile `id`: the block at `hit.pos` reacts
/// through the behaviour's `on_projectile_hit` with [`facts`] (the caller then runs the
/// projectile's own reaction). Does nothing when `id` is not a projectile.
pub fn hit_block(
    world: &mut dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    hit: &Hit,
    protection: Option<&SpawnProtection>,
    default_game_mode: GameMode,
) {
    let Some(facts) = facts(
        world.as_dyn(),
        players,
        id,
        hit.pos,
        protection,
        default_game_mode,
    ) else {
        return;
    };
    let state = world.state(hit.pos);
    let behaviour = world.behaviour();
    behaviour.on_projectile_hit(world, state, hit, &facts);
}

#[cfg(test)]
mod tests;
