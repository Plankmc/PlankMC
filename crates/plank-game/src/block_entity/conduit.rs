//! Conduits (`ConduitBlockEntity`): the prismarine frame, Conduit Power and the eye that
//! attacks.
//!
//! # Saved state
//!
//! A conduit saves only `Target`: the UUID of the hostile mob it is attacking (an int array of
//! four). The rest (the tick count, whether the frame is active, the effect blocks, the next
//! short ambient sound) is transient and lives in [`ConduitRuntime`], kept per position in
//! [`WorldContext::conduits`](crate::world::WorldContext::conduits).
//!
//! # The tick
//!
//! Every 40 ticks the frame is checked: the 3×3×3 blocks around the conduit must all be water,
//! then the 24 blocks two away along the axes are counted when in
//! `minecraft:conduit_effect_block` (the prismarine family). Sixteen activate it; 42 make it
//! hunt. Every activation change plays the activate or deactivate sound. An active conduit
//! gives Conduit Power (260 ticks, amplifier 0, ambient) to players in range (`size / 7 × 16`
//! blocks) who are in water or rain, attacks a hostile mob in water within eight blocks when
//! hunting (4 magic damage and the attack sound), and plays the ambient sounds every 80 ticks
//! and at random short intervals.

use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state;
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::living::effects::behaviour::effect_id;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The radius the hunting eye reaches.
pub const KILL_RANGE: i32 = 8;
/// Blocks counted for a fully built frame.
pub const MIN_KILL_SIZE: usize = 42;
/// Blocks counted for an active frame.
pub const MIN_ACTIVE_SIZE: usize = 16;
/// Duration of Conduit Power, in ticks.
pub const EFFECT_DURATION: i32 = 260;

/// The transient state of one conduit (vanilla's fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConduitRuntime {
    /// `tickCount`.
    pub tick_count: i32,
    /// `isActive`.
    pub active: bool,
    /// `isHunting`.
    pub hunting: bool,
    /// `effectBlocks`: the frame blocks counted by the last check.
    pub effect_blocks: Vec<BlockPos>,
    /// `nextAmbientSoundActivation`.
    pub next_ambient_sound_activation: i64,
}

/// The conduit tick: see the module documentation.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if state::name(world.state(pos)) != "minecraft:conduit" {
        return;
    }
    let Some(nbt) = world.block_entity(pos).map(|entity| entity.nbt.clone()) else {
        return;
    };
    let mut target = nbt.int_array("Target").and_then(uuid_of);
    let now = world.game_time();
    let mut runtime = world.context().conduits.remove(&pos).unwrap_or_default();
    runtime.tick_count = runtime.tick_count.wrapping_add(1);
    if now % 40 == 0 {
        let active = update_shape(world.as_dyn(), pos, &mut runtime.effect_blocks);
        if active != runtime.active {
            let sound = if active {
                "minecraft:block.conduit.activate"
            } else {
                "minecraft:block.conduit.deactivate"
            };
            play_sound(world, pos, sound);
        }
        runtime.active = active;
        runtime.hunting = runtime.effect_blocks.len() >= MIN_KILL_SIZE;
        if active {
            apply_effects(world, pos, &runtime.effect_blocks);
            let new_target = update_and_attack_target(world, pos, target, runtime.hunting);
            if new_target != target {
                target = new_target;
                if let Some(entity) = world.block_entity_quiet_mut(pos) {
                    match target {
                        Some(uuid) => {
                            entity.nbt.insert("Target", uuid_tag(uuid));
                        }
                        None => {
                            entity.nbt.remove("Target");
                        }
                    }
                }
                world.block_changed(pos);
            }
        }
    }
    if runtime.active {
        if now % 80 == 0 {
            play_sound(world, pos, "minecraft:block.conduit.ambient");
        }
        if now > runtime.next_ambient_sound_activation {
            let delay = 60 + i64::from(world.context().random.next_int_bounded(40));
            runtime.next_ambient_sound_activation = now + delay;
            play_sound(world, pos, "minecraft:block.conduit.ambient.short");
        }
    }
    world.context().conduits.insert(pos, runtime);
}

/// `ConduitBlockEntity.updateShape`: clears and refills `effect_blocks` from the frame, and
/// returns whether it is active.
pub fn update_shape(
    world: &dyn BlockWorld,
    pos: BlockPos,
    effect_blocks: &mut Vec<BlockPos>,
) -> bool {
    effect_blocks.clear();
    // Without the water around the conduit the frame is not read at all.
    let submerged = cube_offsets(1).all(|(x, y, z)| {
        state::is_water(world.state(BlockPos::new(pos.x + x, pos.y + y, pos.z + z)))
    });
    if !submerged {
        return false;
    }
    // The recorded frame blocks keep the walk's x, y, z order.
    effect_blocks.extend(
        cube_offsets(2)
            .filter(|&(x, y, z)| on_frame_ring(x, y, z))
            .map(|(x, y, z)| BlockPos::new(pos.x + x, pos.y + y, pos.z + z))
            .filter(|&cell| {
                state::in_static_tag(world.state(cell), "minecraft:conduit_effect_block")
            }),
    );
    effect_blocks.len() >= MIN_ACTIVE_SIZE
}

/// The offsets of the cube reaching `radius` blocks from its centre, x outermost, z innermost.
fn cube_offsets(radius: i32) -> impl Iterator<Item = (i32, i32, i32)> {
    let span = move || -radius..=radius;
    span().flat_map(move |x| span().flat_map(move |y| span().map(move |z| (x, y, z))))
}

/// Whether an offset from the conduit lies on one of the three square frame rings.
fn on_frame_ring(x: i32, y: i32, z: i32) -> bool {
    let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
    (ax > 1 || ay > 1 || az > 1)
        && (x == 0 && (ay == 2 || az == 2)
            || y == 0 && (ax == 2 || az == 2)
            || z == 0 && (ax == 2 || ay == 2))
}

/// `ConduitBlockEntity.applyEffects`: Conduit Power to the players in range and in water or
/// rain.
fn apply_effects(world: &mut dyn BlockWorld, pos: BlockPos, effect_blocks: &[BlockPos]) {
    let size = i32::try_from(effect_blocks.len()).unwrap_or(i32::MAX);
    let effect_range = size / 7 * 16;
    let box_ = conduit_box(world.as_dyn(), pos, effect_range);
    let power = effect_id("minecraft:conduit_power");
    let players: Vec<i32> = world
        .players()
        .iter()
        .filter(|player| !player.spectator)
        .filter(|player| super::beacon::intersects(&player.bounding_box, &box_))
        .filter(|player| closer_than(pos, containing(player.feet), effect_range))
        .filter(|player| in_water_or_rain(world.as_dyn(), player))
        .map(|player| player.entity_id)
        .collect();
    for player in players {
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::PlayerEffect {
                target: player,
                effect: MobEffectInstance::with_flags(power, EFFECT_DURATION, 0, true, true),
            });
    }
}

/// The box effects reach: `new AABB(pos 1×1×1).inflate(range).expandTowards(0, height, 0)`.
fn conduit_box(world: &dyn BlockWorld, pos: BlockPos, range: i32) -> [f64; 6] {
    let range = f64::from(range);
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [
        x - range,
        y - range,
        z - range,
        x + 1.0 + range,
        y + 1.0 + range + f64::from(world.height()),
        z + 1.0 + range,
    ]
}

/// `BlockPos.closerThan(other, distance)`: the squared distance between the block positions
/// (not their centres) is below `distance²`.
pub fn closer_than(a: BlockPos, b: BlockPos, distance: i32) -> bool {
    let (dx, dy, dz) = (
        i64::from(a.x - b.x),
        i64::from(a.y - b.y),
        i64::from(a.z - b.z),
    );
    dx * dx + dy * dy + dz * dz < i64::from(distance) * i64::from(distance)
}

/// The block of a position.
pub fn containing(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// `Entity.isInWaterOrRain`: `isInWater` (water of the fluid interaction box whose surface
/// reaches the box's bottom) or `isInRain` (rain at the feet cell or at the box's top).
fn in_water_or_rain(world: &dyn BlockWorld, player: &crate::world::PlayerFacts) -> bool {
    let block = containing(player.feet);
    let top = containing(Vec3::new(
        f64::from(block.x),
        player.bounding_box[4],
        f64::from(block.z),
    ));
    is_in_water(world, &player.bounding_box)
        || crate::world::weather::is_raining_at(world, block)
        || crate::world::weather::is_raining_at(world, top)
}

/// `Entity.isInWater`: the fluid interaction box (the bounding box deflated by 0.001) meets
/// water whose surface is not below its bottom (`EntityFluidInteraction.update`).
fn is_in_water(world: &dyn BlockWorld, bounding_box: &[f64; 6]) -> bool {
    let margin = 0.001;
    let min_y = bounding_box[1] + margin;
    let x0 = floor(bounding_box[0] + margin);
    let y0 = floor(min_y);
    let z0 = floor(bounding_box[2] + margin);
    let x1 = ceil(bounding_box[3] - margin) - 1;
    let y1 = ceil(bounding_box[4] - margin) - 1;
    let z1 = ceil(bounding_box[5] - margin) - 1;
    for y in y0..=y1 {
        for z in z0..=z1 {
            for x in x0..=x1 {
                let pos = BlockPos::new(x, y, z);
                let fluid = crate::fluids::state::fluid_state(world.state(pos));
                if fluid.is_empty() {
                    continue;
                }
                let surface = f64::from(y) + f64::from(fluid.height(world, pos));
                if surface >= min_y && fluid.is_water() {
                    return true;
                }
            }
        }
    }
    false
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's Mth.floor to int"
)]
fn floor(value: f64) -> i32 {
    value.floor() as i32
}

#[allow(clippy::cast_possible_truncation, reason = "vanilla's Mth.ceil to int")]
fn ceil(value: f64) -> i32 {
    value.ceil() as i32
}

/// `ConduitBlockEntity.updateAndAttackTarget`: keeps or finds the eye's target, hurts it and
/// plays the attack sound; returns the new saved target.
fn update_and_attack_target(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    target: Option<u128>,
    hunting: bool,
) -> Option<u128> {
    let new_target = update_destroy_target(world, pos, target, hunting);
    let hit = {
        let entities = &world.context_ref().entities;
        new_target.and_then(|uuid| {
            entities
                .iter()
                .find(|entity| entity.base.uuid == uuid && entity.base.is_alive())
                .map(|entity| (entity.id(), entity.base.pos))
        })
    };
    if let Some((id, at)) = hit {
        push_sound(world, at, "minecraft:block.conduit.attack.target");
        let source = DamageSource::of("minecraft:magic");
        let _ = crate::entity::mob::living::hurt_stored(world, id, &source, 4.0);
    }
    new_target
}

/// `ConduitBlockEntity.updateDestroyTarget`.
fn update_destroy_target(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    target: Option<u128>,
    hunting: bool,
) -> Option<u128> {
    if !hunting {
        return None;
    }
    let Some(target) = target else {
        return select_new_target(world, pos);
    };
    let kept = world
        .context_ref()
        .entities
        .iter()
        .find(|entity| entity.base.uuid == target)
        .is_some_and(|entity| {
            entity.base.is_alive() && closer_than(pos, entity.base.block_pos(), KILL_RANGE)
        });
    kept.then_some(target)
}

/// `ConduitBlockEntity.selectNewTarget`: a random hostile living entity in water or rain
/// within eight blocks.
fn select_new_target(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<u128> {
    let candidates = target_candidates(world.as_dyn(), pos);
    if candidates.is_empty() {
        return None;
    }
    let bound = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
    let index = world.context().random.next_int_bounded(bound);
    usize::try_from(index)
        .ok()
        .and_then(|index| candidates.get(index))
        .copied()
}

/// The `Enemy` living entities in water or rain within eight blocks, in the index's order.
fn target_candidates(world: &dyn BlockWorld, pos: BlockPos) -> Vec<u128> {
    let range = f64::from(KILL_RANGE);
    let area = [
        f64::from(pos.x) - range,
        f64::from(pos.y) - range,
        f64::from(pos.z) - range,
        f64::from(pos.x) + 1.0 + range,
        f64::from(pos.y) + 1.0 + range,
        f64::from(pos.z) + 1.0 + range,
    ];
    let mut candidates = Vec::new();
    world.context_ref().entities.query_each(&area, |_, entity| {
        let Some(entity) = entity else {
            return;
        };
        if !entity.base.is_alive()
            || !crate::entity::mob::species::Species::type_is_enemy(entity.base.type_id)
        {
            return;
        }
        let wet = entity.base.physics.in_water
            || crate::world::weather::is_raining_at(world, entity.base.block_pos());
        if wet {
            candidates.push(entity.base.uuid);
        }
    });
    candidates
}

/// A sound at an arbitrary position (`level.playSound(null, x, y, z, sound, BLOCKS, 1, 1)`),
/// queued in the entity outbox.
fn push_sound(world: &mut dyn BlockWorld, at: Vec3, sound: &str) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: Vec3::new(at.x, at.y, at.z),
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

/// `level.playSound(null, pos, sound, BLOCKS, 1, 1)`, queued in the entity outbox so it keeps
/// its order with the effects and the target the same tick handles.
pub fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, sound: &str) {
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ),
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
}

/// A UUID as the four-word int array (`UUIDUtil.CODEC`).
pub fn uuid_tag(uuid: u128) -> plank_nbt::Tag {
    #[allow(clippy::cast_possible_truncation, reason = "the four 32-bit words")]
    let word = |shift: u32| ((uuid >> shift) as u32).cast_signed();
    plank_nbt::Tag::IntArray(vec![word(96), word(64), word(32), word(0)])
}

/// Reads a UUID from the four-word int array.
pub fn uuid_of(words: &[i32]) -> Option<u128> {
    let [a, b, c, d] = words else {
        return None;
    };
    let word = |value: i32| u128::from(value.cast_unsigned());
    Some((word(*a) << 96) | (word(*b) << 64) | (word(*c) << 32) | word(*d))
}

#[cfg(test)]
mod tests;
