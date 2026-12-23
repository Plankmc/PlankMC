//! Potent sulfur geysers (`PotentSulfurBlockEntity`): the countdown between eruptions, the
//! launch of entities and the nausea of the gas.
//!
//! The block state says what the block does: `wet` gives nausea, `dormant` counts down to an
//! eruption and gives nausea, `erupting` launches and counts down back to rest, `continuous`
//! only launches, `dry` does nothing. A countdown lasts whole seconds and is drawn from the
//! world seed and the position, so it is the same every cycle. Only the countdown is saved;
//! changing it never marks the chunk unsaved.

use plank_data::blocks::{block_of_state, property_of};
use plank_nbt::Tag;
use plank_types::{BlockPos, Vec3};

use crate::block_entity::beacon::intersects;
use crate::block_entity::conduit::containing;
use crate::blocks::families::state;
use crate::entity::EntityKind;
use crate::entity::events::EntityEvent;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::interaction::clip::{clip_collider, position_seed};
use crate::living::effects::MobEffectInstance;
use crate::living::effects::behaviour::effect_id;
use crate::loot::random::{RandomSource, Seed128, Xoroshiro};
use crate::redstone::interact::play_sound;
use crate::world::BlockWorld;
use crate::world::block_events::block_event;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};

const BLOCK: &str = "minecraft:potent_sulfur";
const PROPERTY: &str = "potent_sulfur_state";
const COUNTDOWN: &str = "countdown";
/// Mixed into the world seed for a geyser's countdown.
const SALT: i64 = -904_011_478;
/// The most water a geyser can stand under.
const MAX_WATER_BLOCKS: i32 = 4;

/// The block entity tick of the geyser at `pos`, by the block's state.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    if state::name(state) != BLOCK {
        return;
    }
    match property_of(state, PROPERTY) {
        Some("wet") => nausea(world, pos),
        Some("dormant") => {
            countdown(world, pos, state, false);
            nausea(world, pos);
        }
        Some("erupting") => {
            launch(world, pos);
            countdown(world, pos, state, true);
        }
        Some("continuous") => launch(world, pos),
        _ => {}
    }
}

/// What a change to an erupting or continuous geyser does: the block event that restarts the
/// client's plume, the eruption sound and the activation game event. Other states do nothing.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let sound = match property_of(state, PROPERTY) {
        Some("erupting") => "minecraft:block.potent_sulfur.geyser_eruption",
        Some("continuous") => "minecraft:block.potent_sulfur.geyser_continuous_eruption",
        _ => return,
    };
    block_event(world, pos, state, 0, 0);
    play_sound(world, pos, sound, SoundSource::Blocks, 1.0, 1.0, None);
    world.post_game_event(
        GameEvent::BLOCK_ACTIVATE,
        centre(pos),
        &GameEventContext::of_state(state),
    );
}

/// Forgets the countdown of the geyser at `pos`, so the next one is drawn afresh.
pub fn reset_countdown(world: &mut dyn BlockWorld, pos: BlockPos) {
    write_countdown(world, pos, -1);
}

fn write_countdown(world: &mut dyn BlockWorld, pos: BlockPos, value: i32) {
    if let Some(entity) = world.block_entity_quiet_mut(pos) {
        entity.nbt.insert(COUNTDOWN, Tag::Int(value));
    }
}

fn centre(pos: BlockPos) -> Vec3 {
    Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    )
}

fn above(pos: BlockPos, by: i32) -> BlockPos {
    BlockPos::new(pos.x, pos.y + by, pos.z)
}

/// Whether the column and the gas pass through the block at `pos`: air, water or nothing to
/// collide with. The context sits below the block, so scaffolding and powder snow let it by.
fn passable(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let state = world.state(pos);
    let name = block_of_state(state).map_or("", |block| block.name);
    matches!(
        name,
        "minecraft:water" | "minecraft:scaffolding" | "minecraft:powder_snow"
    ) || collision_shape_for(world, state, pos, &CollisionContext::empty()).is_empty()
}

/// The block where the gas leaves the water column above the geyser at `pos`, if it can.
fn find_source(world: &dyn BlockWorld, pos: BlockPos) -> Option<BlockPos> {
    for by in 1..=MAX_WATER_BLOCKS + 1 {
        let cell = above(pos, by);
        let block = world.state(cell);
        let water = state::is_water_source(block);
        if water && (state::name(block) == "minecraft:water" || passable(world, cell)) {
            continue;
        }
        return passable(world, cell).then_some(cell);
    }
    None
}

/// The number of water blocks between the geyser and its source.
fn water_blocks(pos: BlockPos, source: BlockPos) -> i32 {
    source.y - pos.y - 1
}

/// The random a countdown at `pos` is drawn from, new every time.
fn geyser_random(world_seed: i64, pos: BlockPos) -> Xoroshiro {
    let mut factory = Xoroshiro::new(world_seed ^ SALT);
    let lo = factory.next_long().cast_unsigned();
    let hi = factory.next_long().cast_unsigned();
    let at = position_seed(pos.x, pos.y, pos.z).cast_unsigned();
    Xoroshiro::from_seed128(Seed128 { lo: at ^ lo, hi })
}

/// One second of the countdown, on every twentieth tick while the gas can leave: draw it when
/// none runs, count it down and switch between rest and eruption at zero.
fn countdown(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, erupting: bool) {
    if world.game_time() % 20 != 0 {
        return;
    }
    let Some(source) = find_source(world.as_dyn(), pos) else {
        return;
    };
    let Some(entity) = world.block_entity(pos) else {
        return;
    };
    let mut left = super::numeric_int(&entity.nbt, COUNTDOWN).unwrap_or(-1);
    if left <= 0 {
        let water = water_blocks(pos, source);
        let mut random = geyser_random(world.context_ref().loot_sequences.world_seed(), pos);
        left = if erupting {
            random.next_int();
            water - 1 + random.next_int_between_inclusive(1, 2)
        } else {
            10 * (water - 1) + random.next_int_between_inclusive(15, 30)
        };
    }
    if left > 0 {
        left -= 1;
    }
    write_countdown(world, pos, left);
    if left != 0 {
        return;
    }
    let next = if erupting { "dormant" } else { "erupting" };
    world.set_block_default(pos, state::with(state, PROPERTY, next), UpdateFlags::ALL);
    if erupting {
        world.post_game_event(
            GameEvent::BLOCK_DEACTIVATE,
            centre(pos),
            &GameEventContext::of_state(state),
        );
    }
}

/// Alive and not a spectator, for a stored entity: a living one also needs health.
fn is_alive(entity: &crate::entity::Entity) -> bool {
    crate::entity::mob::mob_facts(entity)
        .map_or_else(|| entity.base.is_alive(), |facts| facts.alive)
}

/// Lifts everything in the column above an erupting geyser.
fn launch(world: &mut dyn BlockWorld, pos: BlockPos) {
    let Some(source) = find_source(world.as_dyn(), pos) else {
        return;
    };
    let water = water_blocks(pos, source);
    let limit = 6 * water;
    let height = (0..limit)
        .find(|&i| !passable(world.as_dyn(), above(pos, 1 + i)))
        .unwrap_or(limit);
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    // A column of no height still covers the block below.
    let reach = f64::from(height) - 1.0;
    let column = [
        x,
        y + 1.0 + reach.min(0.0),
        z,
        x + 1.0,
        y + 2.0 + reach.max(0.0),
        z + 1.0,
    ];
    let max_motion_y = f64::from(0.3_f32) + f64::from(water) * 0.1;

    let players: Vec<(i32, bool)> = world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .filter(|player| intersects(&player.bounding_box, &column))
        .map(|player| {
            let launched = !player.creative_flying && player.vehicle.is_none();
            (player.entity_id, launched)
        })
        .collect();
    for (target, launch) in players {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::PlayerGeyser {
                target,
                launch,
                max_motion_y,
            });
    }

    let mut ids = Vec::new();
    world
        .context_ref()
        .entities
        .query_each(&column, |_, entity| {
            if let Some(entity) = entity
                && is_alive(entity)
            {
                ids.push(entity.id());
            }
        });
    let immune = plank_data::tags::registry_tag(
        "minecraft:entity_type",
        "minecraft:not_affected_by_geysers",
    );
    for id in ids {
        let ridden = crate::entity::riding::controlling_player_in(world.as_dyn(), id).is_some();
        let Some(entity) = world.context().entities.get_mut(id) else {
            continue;
        };
        let base = &mut entity.base;
        let motion_y = base.motion.y;
        if motion_y > -0.5 && base.fall_distance > 1.0 {
            base.fall_distance = 1.0;
        }
        let affected = u32::try_from(base.type_id)
            .is_ok_and(|kind| !immune.is_some_and(|tag| tag.contains(kind)));
        if !ridden && base.vehicle.is_none() && affected && motion_y < max_motion_y {
            base.motion.y += f64::from(0.2_f32);
        }
    }
}

/// Whether the gas leaving at `source` reaches an entity whose eyes are at `eyes`: close
/// enough, with water below the eyes and a clear line from the water under the source to it.
fn reached_by_gas(world: &dyn BlockWorld, source: BlockPos, eyes: Vec3) -> bool {
    if !passable(world, containing(eyes)) {
        return false;
    }
    let at = centre(source);
    let (dx, dy, dz) = (eyes.x - at.x, eyes.y - at.y, eyes.z - at.z);
    if dx * dx + dy * dy + dz * dz > 9.0 {
        return false;
    }
    let below_eyes = Vec3::new(eyes.x, eyes.y - 1.0, eyes.z);
    let cell = containing(below_eyes);
    state::is_water_source(world.state(cell))
        && clip_collider(world, centre(above(source, -1)), below_eyes, false).is_none()
}

/// Every tenth tick, four seconds of nausea for the living the gas reaches.
fn nausea(world: &mut dyn BlockWorld, pos: BlockPos) {
    if world.game_time() % 10 != 0 {
        return;
    }
    let Some(source) = find_source(world.as_dyn(), pos) else {
        return;
    };
    let (x, y, z) = (
        f64::from(source.x),
        f64::from(source.y),
        f64::from(source.z),
    );
    let area = [x - 2.5, y, z - 2.5, x + 3.5, y + 1.0, z + 3.5];
    let effect = MobEffectInstance::with_flags(effect_id("minecraft:nausea"), 80, 0, true, true);

    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| player.alive && !player.spectator)
        .filter(|player| intersects(&player.bounding_box, &area))
        .filter(|player| reached_by_gas(world.as_dyn(), source, player.eyes))
        .map(|player| player.entity_id)
        .collect();
    for target in players {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::PlayerEffect {
                target,
                effect: effect.clone(),
            });
    }

    let mut mobs = Vec::new();
    world.context_ref().entities.query_each(&area, |_, entity| {
        if let Some(entity) = entity
            && matches!(entity.kind, EntityKind::Mob(_))
            && let Some(facts) = crate::entity::mob::mob_facts(entity)
            && facts.alive
        {
            mobs.push((facts.eye_pos, entity.id()));
        }
    });
    for (eyes, id) in mobs {
        if reached_by_gas(world.as_dyn(), source, eyes) {
            crate::entity::mob::living::give_effect(world, id, effect.clone());
        }
    }
}

#[cfg(test)]
mod tests;
