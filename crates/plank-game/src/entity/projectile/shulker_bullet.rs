//! `minecraft:shulker_bullet` (M11c1 GS): the shulker's homing bullet.
//!
//! Saved keys after `Projectile`'s (`addAdditionalSaveData`): `Target` (a UUID, omitted
//! without a target), `Dir` (the legacy 3D direction id as a byte, omitted without one),
//! `Steps`, `TXD`, `TYD`, `TZD`.
//!
//! **Creation** ([`shoot`]): at the centre of the shulker's box, owned by it, aimed at its
//! target, moving up, then a first direction choice that avoids the axis of the shulker's
//! attached face.
//!
//! **Direction choice** (`selectNextMoveDirection`, [`next_direction`]): the goal is the
//! block at half the target's height (the block below the bullet without a target). Unless the
//! bullet is within 2 blocks of the goal's centre, the candidates are, per axis not avoided
//! (x, y, z), the step toward the goal when that block is air; the choice is one of them
//! (`E.nextInt(size)`) after a first `E.nextInt(6)` direction, or that random direction
//! (redrawn up to 5 times while its block is not air) without candidates, and the goal becomes
//! one block that way. The wanted motion is 0.15 toward the goal, and the next choice comes in
//! `10 + E.nextInt(5) × 10` steps.
//!
//! **Tick** ([`tick`]): discarded in peaceful; `Projectile.tick` (the base tick); the target
//! resolved by UUID (forgotten when gone); without a live target (or with a spectator) the
//! bullet falls by 0.04, otherwise the wanted motion grows by 2.5% (clamped to ±1) and the
//! motion eases 20% toward it; the hit on the way (`canHitEntity`, no other bullet); the move
//! by the motion (no collision); the hit; the rotation toward the motion (0.5); with a target,
//! the steps count down to a new choice, which also comes when the block ahead can be stood on
//! or the bullet reached the target's block coordinate on its axis.
//!
//! **Hits**: an entity takes `mob_projectile` 4 (direct the bullet, causing its living owner),
//! and a living one that took it gets levitation for 200 ticks (the owner, else the bullet, as
//! the source); a block gets its `onProjectileHit` and the `shulker_bullet.hit` sound. Any hit
//! discards the bullet. Any hurt of the bullet destroys it with the `shulker_bullet.hurt`
//! sound ([`hurt_server`]).
//!
//! Not modelled: the redirect of a redirectable projectile it hits (`MOMENTUM_DEFLECT`)
//! and the particles. A hurt runs the victim's post-attack enchantment effects before
//! the levitation. A hit posts `projectile_land` (through the base `onHit`) and then
//! destroys the bullet with its `entity_damage` post; a hurt destroys it the same way.

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::hit::{self, MoveHit};
use super::hurting::{alive, base_tick, counts_as_hit, hit_block, hurt_entity};
use super::shoot::rotate_towards_movement;
use super::{ProjectileKind, can_hit_entity, get, get_mut, owner, resolve_uuid};
use crate::blocks::families::state::is_air;
use crate::entity::events::EntityEvent;
use crate::entity::mob::MobCtx;
use crate::entity::physics::inside;
use crate::entity::players::{PlayerChange, PlayerPort};
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::hooks::{Decision, ProjectileLaunch};
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::util::java_random::JavaRandom;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, Direction, relative};

/// The keys the bullet's codec owns after `Projectile`'s.
pub const KEYS: &[&str] = &["Target", "Dir", "Steps", "TXD", "TYD", "TZD"];

/// Whether stored and summoned bullets become records.
pub const SIMULATED: bool = true;

/// The bullet's entity damage.
pub const DAMAGE: f32 = 4.0;
/// The levitation a hit gives, in ticks.
pub const LEVITATION_TICKS: i32 = 200;
/// The wanted speed toward the goal.
const SPEED: f64 = 0.15;
/// `getDefaultGravity`.
const GRAVITY: f64 = 0.04;

/// The bullet's fields (`ShulkerBullet`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ShulkerBulletState {
    /// `finalTarget` (`Target`): the target's UUID.
    pub target: Option<u128>,
    /// `currentMoveDirection` (`Dir`): the legacy 3D direction id (0 down to 5 east).
    pub dir: Option<i32>,
    /// `flightSteps` (`Steps`).
    pub steps: i32,
    /// `targetDeltaX`, `targetDeltaY`, `targetDeltaZ` (`TXD`, `TYD`, `TZD`).
    pub target_delta: Vec3,
}

/// `readAdditionalSaveData`'s own part.
pub fn decode(stored: &Compound, state: &mut ShulkerBulletState) {
    state.steps = stored.int("Steps").unwrap_or(0);
    state.target_delta = Vec3::new(
        stored.double("TXD").unwrap_or(0.0),
        stored.double("TYD").unwrap_or(0.0),
        stored.double("TZD").unwrap_or(0.0),
    );
    // `Direction.LEGACY_ID_CODEC`: a byte, read through `from3DDataValue` (`abs(id % 6)`).
    state.dir = stored.byte("Dir").map(|id| (i32::from(id) % 6).abs());
    state.target = match stored.int_array("Target") {
        Some(parts @ [_, _, _, _]) => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    };
}

/// `addAdditionalSaveData`'s own part.
pub fn encode(out: &mut Compound, state: &ShulkerBulletState) {
    if let Some(target) = state.target {
        out.insert("Target", crate::entity::item::uuid_tag(target));
    }
    if let Some(dir) = state.dir {
        #[allow(clippy::cast_possible_truncation, reason = "a direction id, 0 to 5")]
        out.insert("Dir", Tag::Byte(dir as i8));
    }
    out.insert("Steps", state.steps);
    out.insert("TXD", state.target_delta.x);
    out.insert("TYD", state.target_delta.y);
    out.insert("TZD", state.target_delta.z);
}

// =============================================================================================
// Directions
// =============================================================================================

/// The direction of a legacy 3D id.
fn direction_of(id: i32) -> Direction {
    Direction::ALL[usize::try_from(id.rem_euclid(6)).unwrap_or(0)]
}

/// The axis of a direction: 0 for x, 1 for y, 2 for z.
pub const fn axis_of(direction: Direction) -> u8 {
    match direction {
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
        Direction::West | Direction::East => 0,
    }
}

/// The block step of a direction.
fn step_of(direction: Direction) -> BlockPos {
    relative(BlockPos::new(0, 0, 0), direction)
}

/// The block holding `pos` (`BlockPos.containing`).
fn block_at(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a coordinate")]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// What the bullet aims at: the target's position and box height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aim {
    /// The target's feet position.
    pub pos: Vec3,
    /// Its box height (`getBbHeight`).
    pub height: f64,
}

/// A direction choice: the direction, the wanted motion and the steps until the next one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    /// `currentMoveDirection` (a legacy 3D id).
    pub dir: Option<i32>,
    /// `targetDeltaX`, `targetDeltaY`, `targetDeltaZ`.
    pub delta: Vec3,
    /// `flightSteps`.
    pub steps: i32,
}

/// `selectNextMoveDirection(avoidAxis, target)` of a bullet at `pos` (see the module
/// documentation); `avoid` is an axis from [`axis_of`].
pub fn next_direction(
    world: &dyn BlockWorld,
    pos: Vec3,
    avoid: Option<u8>,
    aim: Option<Aim>,
    e: &mut JavaRandom,
) -> Choice {
    let current = block_at(pos);
    let (goal, y_offset) = match aim {
        None => (BlockPos::new(current.x, current.y - 1, current.z), 0.5),
        Some(aim) => {
            let offset = aim.height * 0.5;
            (
                block_at(Vec3::new(aim.pos.x, aim.pos.y + offset, aim.pos.z)),
                offset,
            )
        }
    };
    let mut wanted = Vec3::new(
        f64::from(goal.x) + 0.5,
        f64::from(goal.y) + y_offset,
        f64::from(goal.z) + 0.5,
    );
    let mut selection = None;
    let (cx, cy, cz) = (
        f64::from(goal.x) + 0.5 - pos.x,
        f64::from(goal.y) + 0.5 - pos.y,
        f64::from(goal.z) + 0.5 - pos.z,
    );
    if cx * cx + cy * cy + cz * cz >= 4.0 {
        let empty = |d: Direction| is_air(world.state(relative(current, d)));
        let mut options = Vec::new();
        if avoid != Some(0) {
            if current.x < goal.x && empty(Direction::East) {
                options.push(Direction::East);
            } else if current.x > goal.x && empty(Direction::West) {
                options.push(Direction::West);
            }
        }
        if avoid != Some(1) {
            if current.y < goal.y && empty(Direction::Up) {
                options.push(Direction::Up);
            } else if current.y > goal.y && empty(Direction::Down) {
                options.push(Direction::Down);
            }
        }
        if avoid != Some(2) {
            if current.z < goal.z && empty(Direction::South) {
                options.push(Direction::South);
            } else if current.z > goal.z && empty(Direction::North) {
                options.push(Direction::North);
            }
        }
        let mut chosen = direction_of(e.next_int(6));
        if options.is_empty() {
            let mut attempts = 5;
            while !empty(chosen) && attempts > 0 {
                chosen = direction_of(e.next_int(6));
                attempts -= 1;
            }
        } else {
            let size = i32::try_from(options.len()).unwrap_or(1);
            chosen = options[usize::try_from(e.next_int(size)).unwrap_or(0)];
        }
        let step = step_of(chosen);
        wanted = Vec3::new(
            pos.x + f64::from(step.x),
            pos.y + f64::from(step.y),
            pos.z + f64::from(step.z),
        );
        selection = Some(i32::try_from(chosen.ordinal()).unwrap_or(0));
    }
    let (xa, ya, za) = (wanted.x - pos.x, wanted.y - pos.y, wanted.z - pos.z);
    let distance = (xa * xa + ya * ya + za * za).sqrt();
    let delta = if distance == 0.0 {
        Vec3::ZERO
    } else {
        Vec3::new(
            xa / distance * SPEED,
            ya / distance * SPEED,
            za / distance * SPEED,
        )
    };
    Choice {
        dir: selection,
        delta,
        steps: 10 + e.next_int(5) * 10,
    }
}

/// The position and box height of `entity`, and whether it is alive and no spectator.
fn aim_of(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    entity: EntityRef,
) -> Option<(Aim, bool)> {
    match entity {
        EntityRef::Player(id) => players.living(id).map(|living| {
            let height = living.bounding_box[4] - living.bounding_box[1];
            (
                Aim {
                    pos: living.feet,
                    height,
                },
                living.alive && !living.spectator,
            )
        }),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|e| {
            let living = match &e.kind {
                EntityKind::Mob(mob) => !mob.living.is_dead_or_dying(),
                _ => true,
            };
            (
                Aim {
                    pos: e.base.pos,
                    height: f64::from(e.base.height),
                },
                e.base.is_alive() && living,
            )
        }),
    }
}

// =============================================================================================
// Creation
// =============================================================================================

/// `new ShulkerBullet(level, shulker, target, attachFace.axis)` (at `getBoundingBox().getCenter()`,
/// `lerp(0.5, min, max)` per axis) and its `addFreshEntity`
/// (Paper's `projectile.launch` first): the bullet's id, `None` when the hook cancelled it.
pub fn shoot(cx: &mut MobCtx<'_>, target: EntityRef, avoid: u8) -> Option<i32> {
    let bounds = cx.base().bounding_box();
    let center = Vec3::new(
        bounds[0] + 0.5 * (bounds[3] - bounds[0]),
        bounds[1] + 0.5 * (bounds[4] - bounds[1]),
        bounds[2] + 0.5 * (bounds[5] - bounds[2]),
    );
    let owner = cx.base().uuid;
    let target_uuid = match target {
        EntityRef::Player(id) => cx.players.living(id).map(|living| living.uuid),
        EntityRef::Stored(id) => cx.world.context_ref().entities.get(id).map(|e| e.base.uuid),
    }?;
    let aim = aim_of(cx.world.as_dyn(), &*cx.players, target).map(|(aim, _)| aim);
    let mut entity = crate::interaction::shoot::fresh_projectile(
        cx.world,
        "minecraft:shulker_bullet",
        center,
        owner,
    )?;
    let mut random = std::mem::replace(&mut cx.world.context().entity_random, JavaRandom::new(0));
    let choice = next_direction(cx.world.as_dyn(), center, Some(avoid), aim, &mut random);
    cx.world.context().entity_random = random;
    if let EntityKind::Projectile(projectile) = &mut entity.kind
        && let ProjectileKind::ShulkerBullet(bullet) = &mut projectile.kind
    {
        bullet.target = Some(target_uuid);
        bullet.dir = choice.dir;
        bullet.target_delta = choice.delta;
        bullet.steps = choice.steps;
    }
    entity.base.needs_sync = true;
    let id = entity.base.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let launch = ProjectileLaunch {
        projectile: id,
        projectile_type: "minecraft:shulker_bullet",
        shooter: Some(EntityRef::Stored(cx.id)),
    };
    if matches!(
        hooks.ask(|hooks| hooks.projectile_launch(scope, &launch)),
        Decision::Cancel
    ) {
        return None;
    }
    Some(crate::entity::add_fresh_entity(cx.world, entity))
}

// =============================================================================================
// Tick
// =============================================================================================

/// The bullet's fields of record `id`.
fn state(world: &dyn BlockWorld, id: i32) -> Option<&ShulkerBulletState> {
    match &get(world, id)?.kind {
        ProjectileKind::ShulkerBullet(bullet) => Some(bullet),
        _ => None,
    }
}

/// The bullet's fields of record `id`, mutable.
fn state_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut ShulkerBulletState> {
    match &mut get_mut(world, id)?.kind {
        ProjectileKind::ShulkerBullet(bullet) => Some(bullet),
        _ => None,
    }
}

/// Whether record `id` is a shulker bullet.
pub fn is_bullet(world: &dyn BlockWorld, id: i32) -> bool {
    state(world, id).is_some()
}

/// One bullet tick (see the module documentation).
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if state(world.as_dyn(), id).is_none() {
        return;
    }
    // `checkDespawn`.
    if world.context_ref().environment.difficulty == 0 {
        remove_entity(world, id, RemovalReason::Despawn);
        return;
    }
    base_tick(world, &*players, id);
    if !alive(world.as_dyn(), id) {
        return;
    }
    let target = state(world.as_dyn(), id)
        .and_then(|bullet| bullet.target)
        .and_then(|uuid| resolve_uuid(world.as_dyn(), &*players, uuid));
    let aimed = target.and_then(|t| aim_of(world.as_dyn(), &*players, t));
    if target.is_none()
        && let Some(bullet) = state_mut(world, id)
    {
        bullet.target = None;
    }
    let homing = aimed.is_some_and(|(_, live)| live);
    {
        let Some(entity) = world.context().entities.get_mut(id) else {
            return;
        };
        let no_gravity = entity.base.no_gravity;
        let motion = entity.base.motion;
        let EntityKind::Projectile(projectile) = &mut entity.kind else {
            return;
        };
        let ProjectileKind::ShulkerBullet(bullet) = &mut projectile.kind else {
            return;
        };
        if homing {
            let d = bullet.target_delta;
            let d = Vec3::new(
                (d.x * 1.025).clamp(-1.0, 1.0),
                (d.y * 1.025).clamp(-1.0, 1.0),
                (d.z * 1.025).clamp(-1.0, 1.0),
            );
            bullet.target_delta = d;
            entity.base.motion = super::motion::add_delta_movement(
                motion,
                Vec3::new(
                    (d.x - motion.x) * 0.2,
                    (d.y - motion.y) * 0.2,
                    (d.z - motion.z) * 0.2,
                ),
            );
        } else if !no_gravity {
            entity.base.motion = Vec3::new(motion.x, motion.y - GRAVITY, motion.z);
        }
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, motion) = (entity.base.pos, entity.base.motion);
    let bounds = entity.bounding_box();
    let margin = hit::margin(entity.base.tick_count);
    let found = {
        let level = world.as_dyn();
        let port: &dyn PlayerPort = &*players;
        let predicate = |other: EntityRef| {
            can_hit_entity(level, port, id, other)
                && !matches!(other, EntityRef::Stored(o) if is_bullet(level, o))
        };
        hit::hit_on_move_vector(level, pos, motion, &bounds, margin, &predicate)
    };
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.pos = Vec3::new(pos.x + motion.x, pos.y + motion.y, pos.z + motion.z);
    }
    world.context().entities.moved(id);
    inside::apply_recorded_effects(world, id);
    // The steering below runs on a copy: a bullet the hit removed still draws its choices.
    let snapshot = state(world.as_dyn(), id).cloned();
    let moved_to = Vec3::new(pos.x + motion.x, pos.y + motion.y, pos.z + motion.z);
    if let Some(found) = found
        && alive(world.as_dyn(), id)
        && counts_as_hit(world.as_dyn(), &found)
    {
        on_hit(world, players, id, &found);
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        rotate_towards_movement(&mut entity.base, 0.5);
    }
    let (Some(mut bullet), Some((aim, _))) = (snapshot, aimed) else {
        return;
    };
    let mut random = std::mem::replace(&mut world.context().entity_random, JavaRandom::new(0));
    let changed = steer(world.as_dyn(), moved_to, &mut bullet, aim, &mut random);
    world.context().entity_random = random;
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync |= changed;
    }
    if let Some(stored) = state_mut(world, id) {
        *stored = bullet;
    }
}

/// The step count and the direction checks of a tick with a target, on `bullet` at `pos`
/// (see the module documentation); whether a new direction was chosen.
fn steer(
    world: &dyn BlockWorld,
    pos: Vec3,
    bullet: &mut ShulkerBulletState,
    aim: Aim,
    e: &mut JavaRandom,
) -> bool {
    let mut changed = false;
    let mut choose = |bullet: &mut ShulkerBulletState, avoid: Option<u8>| {
        let choice = next_direction(world, pos, avoid, Some(aim), e);
        bullet.dir = choice.dir;
        bullet.target_delta = choice.delta;
        bullet.steps = choice.steps;
        changed = true;
    };
    if bullet.steps > 0 {
        bullet.steps -= 1;
        if bullet.steps == 0 {
            let avoid = bullet.dir.map(|d| axis_of(direction_of(d)));
            choose(bullet, avoid);
        }
    }
    if let Some(dir) = bullet.dir {
        let current = block_at(pos);
        let direction = direction_of(dir);
        let axis = axis_of(direction);
        let ahead = relative(current, direction);
        let blocked = world.is_loaded(ahead)
            && crate::blocks::support::is_face_full(
                crate::blocks::support::collision_shape(world.state(ahead)),
                Direction::Up,
            );
        let goal = block_at(aim.pos);
        let reached = match axis {
            0 => current.x == goal.x,
            2 => current.z == goal.z,
            _ => current.y == goal.y,
        };
        if blocked || reached {
            choose(bullet, Some(axis));
        }
    }
    changed
}

/// `onHit`: the entity's damage and levitation, or the block's reaction and sound; then the
/// bullet is destroyed.
fn on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, found: &MoveHit) {
    match found {
        MoveHit::Entity(hit) => {
            let owner = owner(world.as_dyn(), &*players, id);
            let living_owner = owner.filter(|o| is_living(world.as_dyn(), *o));
            let source = DamageSource {
                kind: "minecraft:mob_projectile".to_owned(),
                direct: Some(EntityRef::Stored(id)),
                causing: living_owner,
                position: None,
            };
            let hurt = match hit.entity {
                EntityRef::Player(_) => {
                    hurt_entity(world, players, id, hit.entity, source.clone(), DAMAGE)
                }
                EntityRef::Stored(record) => {
                    inside::hurt_stored_with_players(world, players, record, &source, DAMAGE)
                }
            };
            if hurt {
                // `ShulkerBullet.onHitEntity`: the victim's post-attack effects,
                // before the levitation.
                super::arrow::post_attack_effects(world, players, None, hit.entity, &source);
            }
            if hurt && is_living(world.as_dyn(), hit.entity) {
                levitate(
                    world,
                    players,
                    hit.entity,
                    owner.or(Some(EntityRef::Stored(id))),
                );
            }
        }
        MoveHit::Block(block) => {
            hit_block(world, &*players, id, block);
            play(world, id, "minecraft:entity.shulker_bullet.hit");
        }
    }
    // `ShulkerBullet.onHit` calls `super.onHit` first (the landing post), then destroys.
    super::hurting::land_event(world, id, found);
    destroy(world, id, RemovalReason::Discarded);
}

/// `ShulkerBullet.destroy`: discard, then `entity_damage` at the bullet with the bullet
/// itself as the source.
fn destroy(world: &mut dyn BlockWorld, id: i32, reason: RemovalReason) {
    let pos = world
        .context_ref()
        .entities
        .get(id)
        .map_or(Vec3::ZERO, |entity| entity.base.pos);
    remove_entity(world, id, reason);
    world.post_game_event(
        GameEvent::ENTITY_DAMAGE,
        pos,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
}

/// Whether `entity` is living (a player or a mob in the store).
fn is_living(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    match entity {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => matches!(
            world.context_ref().entities.get(id).map(|e| &e.kind),
            Some(EntityKind::Mob(_))
        ),
    }
}

/// `addEffect(levitation 200, source)` on the living `victim`.
fn levitate(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    victim: EntityRef,
    source: Option<EntityRef>,
) {
    let Some(levitation) = plank_data::effects::mob_effect_id("minecraft:levitation") else {
        return;
    };
    let effect = MobEffectInstance::new(u32::from(levitation), LEVITATION_TICKS, 0);
    match victim {
        EntityRef::Player(player) => {
            players.apply(world, player, PlayerChange::AddEffect { effect, source });
        }
        EntityRef::Stored(record) => {
            crate::entity::mob::living::with_living(world, record, |state, ctx| {
                crate::living::effects::add_effect(state, ctx, effect);
            });
        }
    }
}

/// `playSound(sound, 1, 1)` at bullet `id`, in the hostile category.
fn play(world: &mut dyn BlockWorld, id: i32, name: &str) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let pos = entity.base.pos;
    if let Some(sound) = crate::entity::mob::sounds::sound_id(name) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Hostile,
            pos,
            volume: 1.0,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `ShulkerBullet.hurtServer`: any hurt destroys the bullet with its hurt sound; whether it
/// took the hurt (always, while it is in the level).
pub fn hurt_server(world: &mut dyn BlockWorld, id: i32) -> bool {
    if !is_bullet(world.as_dyn(), id) || !alive(world.as_dyn(), id) {
        return false;
    }
    play(world, id, "minecraft:entity.shulker_bullet.hurt");
    destroy(world, id, RemovalReason::Killed);
    true
}

#[cfg(test)]
#[path = "shulker_bullet_tests.rs"]
mod tests;
