//! `minecraft:bat` (M11b BJ): resting and flying, the wake-up checks, its sounds and spawn
//! rule.
//!
//! **State.** `DATA_ID_FLAGS` (synched byte, saved as `BatFlags`): bit 0 is resting. The
//! constructor sets it (a fresh bat rests); a loaded bat reads `BatFlags` (0 when missing).
//! `targetPosition` is not saved. A bat has no goals and no path navigation.
//!
//! **`customServerAiStep`** (entity random `E`): a resting bat under a redstone conductor first
//! draws `nextInt(200)` (on 0 its head yaw becomes `nextInt(360)`), then wakes when a player
//! is within 4 blocks (non-combat targeting); a resting bat with no conductor above wakes at
//! once. Waking plays level event 1025 at its block unless it is silent. A flying bat drops a
//! target that is no longer air (or at the level's bottom), then picks a new one when it has
//! none, on `nextInt(30) == 0` (drawn only with a target), or when within 2 blocks of the
//! target's centre: `x + nextInt(7) − nextInt(7)`, `y + nextInt(6) − 2`,
//! `z + nextInt(7) − nextInt(7)`. Its motion steers toward the target (`0.1 ×` the gap to
//! `signum × (0.5, 0.7, 0.5)`), its yaw turns to the new motion, and on `nextInt(100) == 0` under
//! a conductor it starts resting. Each toggle asks Paper's `entity.bat_toggle_sleep` hook
//! (`BatToggleSleepEvent`) first; a cancel keeps the bat as it is.
//!
//! **`tick`** (after the living tick): a resting bat stops and snaps its feet to
//! `floor(y) + 1 − height` (hanging from the block above); a flying bat keeps 0.6 of its
//! vertical motion. Its fall distance never accumulates (`checkFallDamage` does nothing).
//!
//! **Hurt:** a bat that can be hurt by the source wakes before the hurt (with the hook).
//! **Sounds:** volume 0.1, voice pitch × 0.95; a resting bat draws `E.nextInt(4)` for its
//! ambient sound and stays quiet unless it is 0. It is never pushed and pushes nothing.
//!
//! **Spawn rule** (`checkBatSpawnRules`, level random `L`): below the world-surface height,
//! then `nextBoolean` must be false, then the local brightness at most `nextInt(4)`, then the
//! block below in `#bats_spawnable_on`, then `checkMobSpawnRules` (a spawner, or a valid floor
//! below). Vanilla 26.3 has no Halloween branch here.
//!
//! Known differences: the block-trigger immunity (`isIgnoringBlockTriggers`: pressure plates,
//! tripwires) and the animation states (client side) are not modelled.

use plank_types::{BlockPos, Vec3};

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::species::{BatData, Species};
use super::super::{Mob, MobCtx};
use crate::entity::Entity;
use crate::entity::EntityKind;
use crate::entity::ai::AiCx;
use crate::entity::ai::control::wrap_degrees;
use crate::entity::ai::targeting::TargetingConditions;
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::events::EntityEvent;
use crate::hooks::{BatToggleSleep, Decision, SpawnReason};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;

/// `FLAG_RESTING`.
pub const FLAG_RESTING: u8 = 1;
/// `getSoundVolume`.
pub const SOUND_VOLUME: f32 = 0.1;
/// `getVoicePitch`'s factor.
pub const PITCH_FACTOR: f32 = 0.95;
/// `LevelEvent.SOUND_BAT_LIFTOFF`.
pub const LIFTOFF_EVENT: i32 = 1025;
/// `BAT_RESTING_TARGETING`'s range.
const WAKE_RANGE: f64 = 4.0;

/// Whether `data` rests.
pub const fn is_resting(data: &BatData) -> bool {
    data.flags & FLAG_RESTING != 0
}

/// `setResting(value)` on the bat's fields.
pub const fn set_resting(data: &mut BatData, value: bool) {
    if value {
        data.flags |= FLAG_RESTING;
    } else {
        data.flags &= !FLAG_RESTING;
    }
}

/// Writes the bat's flags into its synched data (`DATA_ID_FLAGS`).
pub fn sync_flags(type_id: i32, data: &BatData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_ID_FLAGS") {
        synched.set(slot, DataValue::Byte(data.flags));
    }
}

/// Whether the stored mob is a resting bat.
pub fn mob_resting(mob: &Mob) -> bool {
    matches!(&mob.species, Species::Bat(data) if is_resting(data))
}

/// Paper's `BatToggleSleepEvent` for the stored bat `id`: whether the toggle may happen.
fn toggle_allowed(world: &dyn BlockWorld, id: i32, awake: bool) -> bool {
    let context = world.context_ref();
    let decision = context.hooks.ask(|hooks| {
        hooks.bat_toggle_sleep(context.hook_scope(), &BatToggleSleep { entity: id, awake })
    });
    !matches!(decision, Decision::Cancel)
}

/// Sets the stored bat's resting flag and its synched value.
fn store_resting(cx: &mut MobCtx<'_>, value: bool) {
    let type_id = cx.base().type_id;
    let Some(entity) = cx.world.context().entities.get_mut(cx.id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let Species::Bat(data) = &mut mob.species {
        set_resting(data, value);
        sync_flags(type_id, data, &mut entity.base.data);
    }
}

/// Wakes the stored bat (the hook allowing) and plays the lift-off event unless it is silent.
fn wake(cx: &mut MobCtx<'_>, pos: BlockPos, silent: bool) {
    if !toggle_allowed(cx.world.as_dyn(), cx.id, true) {
        return;
    }
    store_resting(cx, false);
    if !silent {
        cx.world
            .context()
            .events
            .entities
            .push(EntityEvent::LevelEvent {
                event: LIFTOFF_EVENT,
                pos,
                data: 0,
            });
    }
}

/// `BlockState.isRedstoneConductor` of the block at `pos`.
fn conductor(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    crate::redstone::signal::is_conductor(world, world.state(pos), pos)
}

/// `BlockPos.containing`.
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor saturates")]
fn containing(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

/// `Vec3i.closerToCenterThan(pos, distance)`.
fn closer_to_center(block: BlockPos, pos: Vec3, distance: f64) -> bool {
    let dx = f64::from(block.x) + 0.5 - pos.x;
    let dy = f64::from(block.y) + 0.5 - pos.y;
    let dz = f64::from(block.z) + 0.5 - pos.z;
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// `Math.signum`.
const fn signum(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        value
    }
}

/// `Bat.customServerAiStep` (see the module documentation).
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>) {
    let Species::Bat(data) = &cx.mob.mob().species else {
        return;
    };
    let data = *data;
    let pos = cx.mob.base().block_pos();
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    if is_resting(&data) {
        let silent = cx.mob.base().silent;
        let world = cx.mob.world.as_dyn();
        // `getBlockState(above).isRedstoneConductor(level, pos)`.
        if crate::redstone::signal::is_conductor(world, world.state(above), pos) {
            if cx.mob.e().next_int(200) == 0 {
                #[allow(clippy::cast_precision_loss, reason = "below 360")]
                let yaw = cx.mob.e().next_int(360) as f32;
                cx.mob.mob_mut().mob.body.head_yaw = yaw;
            }
            let from = cx.mob.base().pos;
            let candidates = crate::entity::ai::goal::target::players(cx.mob);
            let conditions = TargetingConditions::non_combat().range(WAKE_RANGE);
            if crate::entity::ai::goal::target::nearest(cx, &candidates, &conditions, from)
                .is_some()
            {
                wake(cx.mob, pos, silent);
            }
        } else {
            wake(cx.mob, pos, silent);
        }
        return;
    }
    fly(cx.mob, data, above);
}

/// The flying branch of `customServerAiStep`.
fn fly(cx: &mut MobCtx<'_>, data: BatData, above: BlockPos) {
    let mut target = data.target;
    if let Some(block) = target {
        let min_y = cx.world.min_y();
        if !plank_data::blocks::is_air(cx.world.state(block)) || block.y <= min_y {
            target = None;
        }
    }
    let position = cx.base().pos;
    let repick = match target {
        None => true,
        Some(block) => cx.e().next_int(30) == 0 || closer_to_center(block, position, 2.0),
    };
    if repick {
        let e = cx.e();
        let x = position.x + f64::from(e.next_int(7)) - f64::from(e.next_int(7));
        let y = position.y + f64::from(e.next_int(6)) - 2.0;
        let z = position.z + f64::from(e.next_int(7)) - f64::from(e.next_int(7));
        target = Some(containing(x, y, z));
    }
    let Some(block) = target else {
        return;
    };
    let dx = f64::from(block.x) + 0.5 - position.x;
    let dy = f64::from(block.y) + 0.1 - position.y;
    let dz = f64::from(block.z) + 0.5 - position.z;
    let tenth = f64::from(0.1_f32);
    let m = cx.base().motion;
    let motion = Vec3::new(
        m.x + (signum(dx) * 0.5 - m.x) * tenth,
        m.y + (signum(dy) * f64::from(0.7_f32) - m.y) * tenth,
        m.z + (signum(dz) * 0.5 - m.z) * tenth,
    );
    #[allow(clippy::cast_possible_truncation, reason = "Java's (float) cast")]
    let wanted = (crate::util::mth::atan2(motion.z, motion.x) * 180.0
        / f64::from(std::f32::consts::PI)) as f32
        - 90.0;
    let base = cx.base_mut();
    base.motion = motion;
    let yaw = base.yaw;
    base.yaw = yaw + wrap_degrees(wanted - yaw);
    let mob = cx.mob_mut();
    mob.mob.body.zza = 0.5;
    if let Species::Bat(data) = &mut mob.species {
        data.target = target;
    }
    if cx.e().next_int(100) == 0
        && conductor(cx.world.as_dyn(), above)
        && toggle_allowed(cx.world.as_dyn(), cx.id, false)
    {
        store_resting(cx, true);
    }
}

/// `Bat.tick`'s part after the living tick of the stored mob `id` (see the module
/// documentation).
pub fn after_tick(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let Species::Bat(data) = &mob.species else {
        return;
    };
    let base = &mut entity.base;
    // `checkFallDamage` does nothing: the fall distance never builds up.
    base.fall_distance = 0.0;
    if is_resting(data) {
        base.motion = Vec3::default();
        base.pos = Vec3::new(
            base.pos.x,
            base.pos.y.floor() + 1.0 - f64::from(base.height),
            base.pos.z,
        );
    } else {
        base.motion = Vec3::new(base.motion.x, base.motion.y * 0.6, base.motion.z);
    }
}

/// `Bat.hurtServer`'s part before the living hurt: a resting bat the source can hurt wakes
/// (the hook allowing; no sound). `vulnerable` is `!isInvulnerableTo(source)`.
pub fn wake_on_hurt(world: &mut dyn BlockWorld, id: i32, vulnerable: bool) {
    if !vulnerable {
        return;
    }
    let resting = world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob_resting(mob)));
    if !resting || !toggle_allowed(world.as_dyn(), id, true) {
        return;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let EntityKind::Mob(mob) = &mut entity.kind
        && let Species::Bat(data) = &mut mob.species
    {
        set_resting(data, false);
        sync_flags(type_id, data, &mut entity.base.data);
    }
}

/// `getAmbientSound`'s draw: a resting bat draws `E.nextInt(4)` and is quiet unless it is 0.
/// Whether the ambient sound plays.
pub fn ambient_plays(entity: &Entity, e: &mut crate::util::java_random::JavaRandom) -> bool {
    match &entity.kind {
        EntityKind::Mob(mob) if mob_resting(mob) => e.next_int(4) == 0,
        _ => true,
    }
}

/// The bat's sound events (no step sound: its movement emits only game events).
pub fn sounds(_mob: &Mob, _type_id: i32) -> MobSoundSet {
    MobSoundSet {
        ambient: sound_id("minecraft:entity.bat.ambient"),
        hurt: sound_id("minecraft:entity.bat.hurt"),
        death: sound_id("minecraft:entity.bat.death"),
        step: None,
    }
}

/// `Bat.checkBatSpawnRules` at `pos` for `reason`, drawing from the level random `l` (see the
/// module documentation).
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: SpawnReason,
    pos: BlockPos,
    l: &mut dyn RandomSource,
) -> bool {
    if pos.y >= world_surface(world, pos.x, pos.z) {
        return false;
    }
    // `nextBoolean`: on the level's legacy random, `next(1)` is the bounded draw of 2.
    if l.next_int_bounded(2) != 0 {
        return false;
    }
    if crate::world::light::max_local_raw_brightness(world, pos) > l.next_int_bounded(4) {
        return false;
    }
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let floor = world.state(below);
    if !crate::blocks::families::state::in_static_tag(floor, "minecraft:bats_spawnable_on") {
        return false;
    }
    matches!(reason, SpawnReason::Spawner | SpawnReason::TrialSpawner)
        || super::zombie::valid_spawn_floor(floor, type_id)
}

/// `getHeightmapPos(WORLD_SURFACE, pos).getY()`: the column's first free block above the
/// surface, the level's bottom for an unloaded column.
fn world_surface(world: &dyn BlockWorld, x: i32, z: i32) -> i32 {
    use plank_types::ChunkPos;
    use plank_world::HeightmapKind;

    let Some(chunk) = world.chunk_at(ChunkPos::new(x >> 4, z >> 4)) else {
        return world.min_y();
    };
    #[allow(clippy::cast_sign_loss, reason = "masked to 0..16")]
    let index = ((x & 15) | ((z & 15) << 4)) as usize;
    let stored = match chunk.heightmaps().get(HeightmapKind::WorldSurface) {
        Some(map) if !chunk.heightmaps_stale() => map.get(index),
        _ => chunk
            .primed_heightmap(HeightmapKind::WorldSurface)
            .get(index),
    };
    chunk.min_y() + i32::try_from(stored).unwrap_or(0)
}

#[cfg(test)]
mod tests;
