//! `minecraft:eye_of_ender` (`EyeOfEnder`): the guide thrown by [`crate::interaction`]'s
//! ender-eye use.
//!
//! The eye is a plain `Entity` in vanilla, not a `Projectile`: it has no owner, no hit
//! test and no gravity. Its tick steers its motion toward the target `signalTo` set (the
//! feature itself within 12 blocks, else a waypoint 12 blocks toward it and 8 up), moves
//! by the old motion, and counts `life` up: past 80 ticks it plays the death sound and is
//! discarded, dropping its item when the survive roll (`nextInt(5) > 0`, drawn in
//! `signalTo`) held and shattering (level event 2003) otherwise. A summoned eye has no
//! target and does not survive its death. The death sound is the entity's own
//! (`playSound` at its position, `NEUTRAL`, volume and pitch 1), skipped when silent.
//!
//! Saved keys: `Item` only beside the entity's common keys (its own codec branch in
//! [`super::nbt`]: no `Projectile` common keys, as in vanilla). The target, life and
//! survive roll are not saved, as in vanilla: a loaded eye flies straight and shatters.

use plank_items::ItemStack;
use plank_types::{BlockPos, Vec3};

use super::motion::horizontal_distance;
use super::{ProjectileKind, get};
use crate::entity::events::EntityEvent;
use crate::entity::physics::{fluid, inside};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The death sound (`SoundEvents.ENDER_EYE_DEATH`).
pub const DEATH_SOUND: &str = "minecraft:entity.ender_eye.death";
/// Level event 2003: the eye shatters.
pub const SHATTER_EVENT: i32 = 2003;
/// Ticks after the throw at which the eye dies (`life > 80`).
pub const LIFE_LIMIT: i32 = 80;

/// The eye's fields (`EyeOfEnder`'s target, life and survive roll, and its item stack).
#[derive(Debug, Clone, PartialEq)]
pub struct EyeOfEnderState {
    /// `DATA_ITEM_STACK`: the stack shown (and dropped when the eye survives).
    pub stack: ItemStack,
    /// `target`: where the motion steers to; `None` for a summoned eye.
    pub target: Option<Vec3>,
    /// `life`: ticks since `signalTo`.
    pub life: i32,
    /// `surviveAfterDeath`: whether the eye drops its item instead of shattering.
    pub survive_after_death: bool,
}

impl EyeOfEnderState {
    /// A fresh eye holding `stack` (the type constructor's defaults: no target, the
    /// survive roll not held).
    pub const fn new(stack: ItemStack) -> Self {
        Self {
            stack,
            target: None,
            life: 0,
            survive_after_death: false,
        }
    }

    /// `signalTo(target)`: within 12 horizontal blocks the target is `target` itself;
    /// farther, a waypoint 12 blocks toward it and 8 above the eye. Resets `life` and
    /// draws the survive roll from `random` (the entity random).
    pub fn signal_to(&mut self, position: Vec3, target: Vec3, random: &mut JavaRandom) {
        self.target = Some(heading_point(position, target));
        self.life = 0;
        self.survive_after_death = random.next_int(5) > 0;
    }
}

/// The point an eye at `position` flies to for `target`: a target more than 12 blocks away
/// on the ground plane is replaced by a point 12 blocks along the way and 8 above the eye.
fn heading_point(position: Vec3, target: Vec3) -> Vec3 {
    let (east, south) = (target.x - position.x, target.z - position.z);
    let flat = horizontal_distance(Vec3::new(east, 0.0, south));
    if flat > 12.0 {
        let x = position.x + east / flat * 12.0;
        let z = position.z + south / flat * 12.0;
        Vec3::new(x, position.y + 8.0, z)
    } else {
        target
    }
}

/// `EyeOfEnder.updateDeltaMovement(old, position, target)`: the wanted horizontal speed
/// closes 0.25% of the gap to the remaining horizontal distance per tick (×0.8 within a
/// block, with the vertical speed ×0.8 too); the vertical speed closes 1.5% toward +1
/// while `position.y - old.y` is below the target's height and −1 above it.
pub fn update_delta_movement(old: Vec3, position: Vec3, target: Vec3) -> Vec3 {
    let delta = Vec3::new(target.x - position.x, 0.0, target.z - position.z);
    let length = horizontal_distance(delta);
    let mut wanted_speed = horizontal_distance(old) + 0.0025 * (length - horizontal_distance(old));
    let mut movement_y = old.y;
    if length < 1.0 {
        wanted_speed *= 0.8;
        movement_y *= 0.8;
    }
    let wanted_y = if position.y - old.y < target.y {
        1.0
    } else {
        -1.0
    };
    let scale = wanted_speed / length;
    Vec3::new(
        delta.x * scale,
        movement_y + (wanted_y - movement_y) * 0.015,
        delta.z * scale,
    )
}

/// One eye tick (`EyeOfEnder.tick` after the entity base tick, which the entity phase ran
/// as `common_tick` and the fluid/burn pass below): move by the old motion, steer for
/// the next, and die past [`LIFE_LIMIT`] ticks.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let _ = players;
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if !entity.base.is_alive() {
        return;
    }
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return;
    };
    let ProjectileKind::EyeOfEnder(state) = &projectile.kind else {
        return;
    };
    let (pos, motion, target, silent) = (
        entity.base.pos,
        entity.base.motion,
        state.target,
        entity.base.silent,
    );
    let new_pos = Vec3::new(pos.x + motion.x, pos.y + motion.y, pos.z + motion.z);
    let new_motion = target.map_or(motion, |target| {
        update_delta_movement(motion, new_pos, target)
    });
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.pos = new_pos;
    entity.base.motion = new_motion;
    let EntityKind::Projectile(projectile) = &mut entity.kind else {
        return;
    };
    let ProjectileKind::EyeOfEnder(state) = &mut projectile.kind else {
        return;
    };
    state.life += 1;
    let (life, survive, stack) = (state.life, state.survive_after_death, state.stack.clone());
    world.context().entities.moved(id);
    if life <= LIFE_LIMIT {
        return;
    }
    if !silent && let Some(sound) = crate::blocks::sign::sound_id(DEATH_SOUND) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Neutral,
            pos: new_pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
    remove_entity(world, id, RemovalReason::Discarded);
    if survive {
        crate::entity::item::spawn(
            world,
            stack,
            &crate::entity::item::SpawnSpec {
                pos: [new_pos.x, new_pos.y, new_pos.z],
                motion: [f64::NAN; 3],
                // The `ItemEntity` constructor's pickup delay is 0.
                pickup_delay: 0,
                thrower: None,
            },
        );
    } else {
        world
            .context()
            .events
            .entities
            .push(EntityEvent::LevelEvent {
                event: SHATTER_EVENT,
                pos: block_pos_of(new_pos),
                data: 0,
            });
    }
}

/// `Entity.blockPosition` of `pos`: the floored position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
fn block_pos_of(pos: Vec3) -> BlockPos {
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// Whether record `id` is an eye of ender.
pub fn is_eye(world: &dyn BlockWorld, id: i32) -> bool {
    get(world, id)
        .is_some_and(|projectile| matches!(projectile.kind, ProjectileKind::EyeOfEnder(_)))
}
