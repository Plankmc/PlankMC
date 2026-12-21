//! Firework rockets (M10b design B30; PJ §1.9; X1 S1, S9, S10): the construction, the flight,
//! the launch sound on the first tick, the explosion and rockets attached to gliding players.
//!
//! # Construction (`new FireworkRocketEntity(level, x, y, z, stack)`, [`new_rocket`])
//!
//! A fresh id, the UUID from the entity random (Paper's shared entity random, as M10's
//! entities), `Life` 0, the position, a copy of the stack (`FireworksItem`), the flight
//! `1 + flight_duration` of its `fireworks` component, the motion
//! `(triangle(0, 0.002297), 0.05, triangle(0, 0.002297))` and `LifeTime = 10 × flight +
//! nextInt(6) + nextInt(7)` ([`lifetime`]), every draw on the entity random in that order.
//! A rocket used on a block ([`use_on_block`]) starts at the click plus 0.15 × the face normal
//! with the player as owner (and Paper's `SpawningEntity`), and the stack shrinks unless the
//! player has infinite materials (Paper); a rocket used while gliding ([`spawn_attached`])
//! starts at the holder's feet, attached to it.
//!
//! # The tick (`FireworkRocketEntity.tick`)
//!
//! 1. `Projectile.tick` first ([`super::hurting`]'s base tick: `hasBeenShot`, the left-owner
//!    check, the fluid update, burning, the on-fire flag).
//! 2. An attached rocket follows its holder (resolved through the port each tick): at the
//!    holder's feet, plus the hand offset `view(0, yaw + 80) × 0.5` while the holder glides
//!    (the main arm taken as the right one), with the holder's motion; the hit is looked for
//!    from there along that motion. A gliding holder is boosted first: its server-side motion
//!    `m` becomes `m + look × 0.1 + (look × 1.5 − m) × 0.5` (`PlayerChange::SetMotion`, no
//!    sync: the client applies the boost itself), and the rocket takes the boosted motion.
//! 3. A free rocket not shot at an angle accelerates ([`super::motion::firework_step`]: x and z
//!    × 1.15, × 1.0 after a sideways collision; y + 0.04); the hit is looked for along the
//!    motion **before** the move; then `move(SELF)` with block collisions (M10's
//!    `Entity.move`), the block effects, and the motion is restored to the one before the move.
//! 4. With a hit, `hitTargetOrDeflectSelf` (an entity hit explodes; a block hit explodes only a
//!    rocket with explosions, then the block's `onProjectileHit`), and `needsSync`.
//! 5. `updateRotation`; on the first tick (`Life` 0) the launch sound
//!    (`entity.firework_rocket.launch`, AMBIENT, volume 3, pitch 1) unless silent; `Life + 1`;
//!    past `LifeTime` the explosion.
//!
//! # The explosion (`explode`, [`explode`])
//!
//! Entity event 17 to the trackers, then the damage, then the discard. A rocket with `n > 0`
//! explosions deals `5 + 2n` (`fireworks`, direct the rocket, causing the owner) to an attached
//! holder, and `(5 + 2n) × sqrt((5 − d) / 5)` to every other living entity whose box
//! meets the rocket's box inflated by 5, within 5 blocks of the rocket's position (`d` as a
//! float) and seen by one of two collider clips from the rocket's position (to the target's
//! feet, then to its mid-height). The knockback of these hurts goes away from the rocket
//! (the rocket's own hurt knockback direction: the victim minus the rocket, the pipeline's
//! default).
//!
//! # Not modelled
//!
//! The block's `entityInside` on a block hit (no M10b block reacts to a rocket inside it), the
//! `explode` game event, Paper's `FireworkExplodeEvent` (no listener).

use plank_data::shapes::Aabb;
use plank_items::ItemStack;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::Vec3;

use super::hit::{self, MoveHit};
use super::hurting::{Flight, alive, base_tick, counts_as_hit, face_normal, hit_block};
use super::motion::{add, firework_step, scale};
use super::shoot::update_rotation;
use super::{FireworkState, Projectile, ProjectileCommon, ProjectileKind, can_hit_entity, owner};
use crate::entity::events::EntityEvent;
use crate::entity::physics::{inside, movement};
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use crate::entity::{
    Entity, EntityBase, EntityKind, EntityRef, RemovalReason, remove_entity, types,
};
use crate::interaction::clip::{clip_collider, view_vector};
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, Direction};

/// The entity event of a rocket's explosion (`FIREWORKS_EXPLODE`).
pub const EXPLODE_EVENT: i8 = 17;
/// The launch sound.
pub const LAUNCH_SOUND: &str = "minecraft:entity.firework_rocket.launch";
/// The launch sound's volume.
pub const LAUNCH_VOLUME: f32 = 3.0;
/// The deviation of a new rocket's lateral launch triangles.
pub const LAUNCH_DEVIATION: f64 = 0.002_297;
/// A new rocket's vertical launch speed.
pub const LAUNCH_SPEED: f64 = 0.05;
/// The reach of a rocket's explosion damage.
pub const DAMAGE_RADIUS: f64 = 5.0;
/// How far out of the clicked face a rocket used on a block starts.
pub const USE_ON_OFFSET: f64 = 0.15;
/// The yaw offset of the hand holding a rocket (`getHandHoldingItemAngle`, the right arm).
const HAND_YAW: f32 = 80.0;

/// `LifeTime` of a new rocket with `flight` (`1 + flight_duration`): `10 × flight +
/// nextInt(6) + nextInt(7)`, drawn from `random` in that order.
pub fn lifetime(flight: i32, random: &mut JavaRandom) -> i32 {
    let first = random.next_int(6);
    let second = random.next_int(7);
    10 * flight + first + second
}

/// The explosion damage of a rocket with `explosions` explosions at distance `distance` (a
/// float, as `Entity.distanceTo`) from its victim: `(5 + 2n) × sqrt((5 − d) / 5)` in floats;
/// 0 without explosions. The caller skips victims beyond 5 blocks.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "vanilla's float arithmetic"
)]
pub fn explosion_damage(explosions: usize, distance: f32) -> f32 {
    if explosions == 0 {
        return 0.0;
    }
    let amount = base_damage(explosions);
    amount * ((DAMAGE_RADIUS - f64::from(distance)) / DAMAGE_RADIUS).sqrt() as f32
}

/// `5.0F + explosions.size() * 2`: the full amount an attached holder takes.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "a list of at most 256 explosions"
)]
fn base_damage(explosions: usize) -> f32 {
    5.0 + (explosions as i32 * 2) as f32
}

/// The `fireworks` component of `stack`: its flight duration and explosion count (0 and 0
/// without one).
pub fn fireworks_of(stack: &ItemStack) -> (i32, usize) {
    match stack.get(ComponentType::FIREWORKS) {
        Some(ComponentValue::Fireworks(fireworks)) => {
            (fireworks.flight_duration, fireworks.explosions.len())
        }
        _ => (0, 0),
    }
}

/// `new FireworkRocketEntity(level, x, y, z, stack)` (with `owner` and `shot_at_angle`): see the
/// module documentation. Not added yet.
pub fn new_rocket(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    stack: &ItemStack,
    owner: Option<u128>,
    shot_at_angle: bool,
) -> Entity {
    let id = world.context().entity_ids.next();
    let type_id = types::type_id("minecraft:firework_rocket").unwrap_or(-1);
    let (width, height) = types::info(type_id).map_or((0.25, 0.25), |i| (i.width, i.height));
    let random = &mut world.context().entity_random;
    let uuid = insecure_uuid(random);
    let x = random.triangle(0.0, LAUNCH_DEVIATION);
    let z = random.triangle(0.0, LAUNCH_DEVIATION);
    let (flight_duration, _) = fireworks_of(stack);
    let lifetime = lifetime(1 + flight_duration, random);
    let mut base = EntityBase::new(id, uuid, type_id, pos, width, height);
    base.motion = Vec3::new(x, LAUNCH_SPEED, z);
    let stack = if stack.is_empty() {
        plank_items::ItemId::from_name("minecraft:firework_rocket")
            .map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1))
    } else {
        stack.clone()
    };
    Entity {
        base,
        kind: EntityKind::Projectile(Box::new(Projectile {
            common: ProjectileCommon {
                owner,
                ..ProjectileCommon::default()
            },
            kind: ProjectileKind::FireworkRocket(FireworkState {
                life: 0,
                lifetime,
                stack,
                shot_at_angle,
                attached_to: None,
                spawning_entity: None,
            }),
        })),
    }
}

/// `FireworkRocketItem.useOn` (B30) for the player `owner` (UUID) with `stack` in hand, clicking
/// `click` on `face`: a rocket at the click plus 0.15 × the face normal, owned by the player
/// (Paper's `SpawningEntity` too), spawned (`Projectile.spawnProjectile`); the stack shrinks by
/// one unless the player has `infinite_materials` (Paper). The caller refuses while the player
/// glides. Returns the rocket's id.
pub fn use_on_block(
    world: &mut dyn BlockWorld,
    owner: u128,
    click: Vec3,
    face: Direction,
    stack: &mut ItemStack,
    infinite_materials: bool,
) -> Option<i32> {
    if stack.is_empty() {
        return None;
    }
    let pos = add(click, scale(face_normal(face), USE_ON_OFFSET));
    let mut entity = new_rocket(world, pos, stack, Some(owner), false);
    if let Some(state) = state_mut(&mut entity) {
        state.spawning_entity = Some(owner);
    }
    let id = super::shoot::spawn_projectile(world, entity, None, Some(&*stack));
    if !infinite_materials {
        stack.shrink(1);
    }
    Some(id)
}

/// The rocket's own fields of a fresh record.
fn state_mut(entity: &mut Entity) -> Option<&mut FireworkState> {
    match &mut entity.kind {
        EntityKind::Projectile(projectile) => match &mut projectile.kind {
            ProjectileKind::FireworkRocket(state) => Some(state),
            _ => None,
        },
        _ => None,
    }
}

/// The rocket of record `id`, if it is one.
fn rocket(world: &dyn BlockWorld, id: i32) -> Option<(&EntityBase, &FireworkState)> {
    let entity = world.context_ref().entities.get(id)?;
    match &entity.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::FireworkRocket(state) => Some((&entity.base, state)),
            _ => None,
        },
        _ => None,
    }
}

/// The rocket of record `id`, mutable.
fn rocket_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<(&mut EntityBase, &mut FireworkState)> {
    let entity = world.context().entities.get_mut(id)?;
    match &mut entity.kind {
        EntityKind::Projectile(projectile) => match &mut projectile.kind {
            ProjectileKind::FireworkRocket(state) => Some((&mut entity.base, state)),
            _ => None,
        },
        _ => None,
    }
}

/// One firework rocket tick (`FireworkRocketEntity.tick`); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if rocket(world.as_dyn(), id).is_none() {
        return;
    }
    base_tick(world, &*players, id);
    let Some((base, state)) = rocket(world.as_dyn(), id) else {
        return;
    };
    if !base.is_alive() {
        return;
    }
    let attached = state.attached_to;
    let found = match attached {
        Some(holder) => follow_holder(world, players, id, holder),
        None => free_flight(world, &*players, id),
    };
    let found = match found {
        Flight::Gone => return,
        // A rocket never flies the hurting flight, so `TooHigh` cannot arise here.
        Flight::Miss | Flight::TooHigh => None,
        Flight::Hit(hit) => Some(hit),
    };
    // The rest of the tick also runs for a rocket that exploded on a hit: its first tick
    // still plays the launch sound where it was.
    let Some((pos, silent, life, lifetime)) = rocket(world.as_dyn(), id)
        .map(|(base, state)| (base.pos, base.silent, state.life, state.lifetime))
    else {
        return;
    };
    if let Some(hit) = found
        && alive(world.as_dyn(), id)
    {
        if counts_as_hit(world.as_dyn(), &hit) {
            on_hit(world, players, id, &hit);
        }
        if let Some((base, _)) = rocket_mut(world, id) {
            base.needs_sync = true;
        }
    }
    if let Some((base, _)) = rocket_mut(world, id) {
        update_rotation(base);
    }
    if life == 0 && !silent {
        play_launch_sound(world, pos);
    }
    let Some((base, state)) = rocket_mut(world, id) else {
        return;
    };
    if !base.is_alive() {
        return;
    }
    state.life = life + 1;
    if state.life > lifetime {
        explode(world, players, id);
    }
}

/// An attached rocket's step: the gliding holder's boost, the rocket at the holder (see the
/// module documentation), then the hit along the holder's motion.
fn follow_holder(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    holder: i32,
) -> Flight {
    if let Some(living) = players.living(holder) {
        let (hand, motion) = if living.fall_flying {
            let boosted = boost(living.motion, view_vector(living.pitch, living.yaw));
            players.apply(world, holder, PlayerChange::SetMotion(boosted));
            (scale(view_vector(0.0, living.yaw + HAND_YAW), 0.5), boosted)
        } else {
            (Vec3::ZERO, living.motion)
        };
        let Some((base, _)) = rocket_mut(world, id) else {
            return Flight::Gone;
        };
        base.pos = add(living.feet, hand);
        base.motion = motion;
        world.context().entities.moved(id);
    }
    Flight::of(find_hit(world.as_dyn(), &*players, id))
}

/// A rocket's boost of its gliding holder: `motion + look × 0.1 + (look × 1.5 − motion) × 0.5`
/// per axis (`FireworkRocketEntity.tick`).
pub fn boost(motion: Vec3, look: Vec3) -> Vec3 {
    // 26.4 adds the push through `addDeltaMovement`, refusing a non-finite push whole.
    let axis = |m: f64, l: f64| l * 0.1 + (l * 1.5 - m) * 0.5;
    super::motion::add_delta_movement(
        motion,
        Vec3::new(
            axis(motion.x, look.x),
            axis(motion.y, look.y),
            axis(motion.z, look.z),
        ),
    )
}

/// A free rocket's step: the acceleration, the hit before the move, `move(SELF)`, the block
/// effects and the motion restored.
fn free_flight(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> Flight {
    let Some((base, state)) = rocket_mut(world, id) else {
        return Flight::Gone;
    };
    if !state.shot_at_angle {
        base.motion = firework_step(base.motion, false, base.horizontal_collision);
    }
    let movement = base.motion;
    let found = find_hit(world.as_dyn(), players, id);
    let Some(entity) = world.context().entities.get_mut(id) else {
        return Flight::Gone;
    };
    let facts = movement::MoveFacts::of(entity);
    let mut state = std::mem::take(&mut entity.base.physics);
    movement::move_with(
        world,
        id,
        &mut state,
        &facts,
        movement::MoverType::SelfMove,
        movement,
    );
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics = state;
    }
    inside::apply_recorded_effects(world, id);
    let Some((base, _)) = rocket_mut(world, id) else {
        return Flight::Gone;
    };
    base.motion = movement;
    Flight::of(found)
}

/// `getHitResultOnMoveVector(this, canHitEntity)` from the rocket's position along its motion.
fn find_hit(world: &dyn BlockWorld, players: &dyn PlayerPort, id: i32) -> Option<MoveHit> {
    let entity = world.context_ref().entities.get(id)?;
    let (pos, motion, bounds) = (entity.base.pos, entity.base.motion, entity.bounding_box());
    let margin = hit::margin(entity.base.tick_count);
    let predicate = |target: EntityRef| can_hit_entity(world, players, id, target);
    hit::hit_on_move_vector(world, pos, motion, &bounds, margin, &predicate)
}

/// `onHitEntity` (explode) or `onHitBlock` (explode when the rocket has explosions, then the
/// block's `onProjectileHit`).
fn on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    match hit {
        MoveHit::Entity(_) => explode(world, players, id),
        MoveHit::Block(block) => {
            let has_explosions = rocket(world.as_dyn(), id)
                .is_some_and(|(_, state)| fireworks_of(&state.stack).1 > 0);
            // The block reaction reads the rocket as it was before it left the level.
            let facts =
                super::hurting::projectile_facts(world.as_dyn(), &*players, id, block.hit.pos);
            if has_explosions {
                explode(world, players, id);
            }
            if alive(world.as_dyn(), id) {
                hit_block(world, &*players, id, block);
            } else if let Some(facts) = facts {
                let state = world.state(block.hit.pos);
                super::block_hit(world, state, &block.hit, &facts);
            }
        }
    }
    // The base `Projectile.onHit` posts the landing after the rocket's reaction (the
    // rocket itself may already have exploded and gone).
    super::hurting::land_event(world, id, hit);
}

/// The launch sound at `pos`.
fn play_launch_sound(world: &mut dyn BlockWorld, pos: Vec3) {
    if let Some(sound) = crate::blocks::sign::sound_id(LAUNCH_SOUND) {
        world.context().events.entities.push(EntityEvent::Sound {
            sound,
            source: SoundSource::Ambient,
            pos,
            volume: LAUNCH_VOLUME,
            pitch: 1.0,
            except: None,
        });
    }
}

/// `FireworkRocketEntity.explode` of rocket `id`: entity event 17, the `EXPLODE` game event at
/// the rocket (its owner the context), the explosion damage, then the discard; see the module
/// documentation.
pub fn explode(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(pos) = rocket(world.as_dyn(), id).map(|(base, _)| base.pos) else {
        return;
    };
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: EXPLODE_EVENT,
        });
    let context = owner(world.as_dyn(), &*players, id)
        .map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(GameEvent::EXPLODE, pos, &context);
    deal_explosion_damage(world, players, id);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `dealExplosionDamage`; see the module documentation.
fn deal_explosion_damage(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some((base, state)) = rocket(world.as_dyn(), id) else {
        return;
    };
    let (_, explosions) = fireworks_of(&state.stack);
    if explosions == 0 {
        return;
    }
    let (pos, bounds, attached) = (base.pos, base.bounding_box(), state.attached_to);
    let amount = base_damage(explosions);
    let source = DamageSource {
        kind: "minecraft:fireworks".to_owned(),
        direct: Some(EntityRef::Stored(id)),
        causing: owner(world.as_dyn(), &*players, id),
        position: None,
    };
    let holder = attached.filter(|holder| players.living(*holder).is_some());
    if let Some(holder) = holder {
        hurt_player(world, players, holder, &source, amount);
    }
    // `getEntitiesOfClass(LivingEntity.class, box.inflate(5))`: players and stored living
    // entities (mobs and armor stands) in query order, the attached holder already hurt.
    let area = inflate(&bounds, DAMAGE_RADIUS);
    let entries = world.context_ref().entities.query(&area, |_| true);
    for entry in entries {
        match entry {
            crate::entity::index::IndexEntry::Player(target) => {
                if Some(target) == holder {
                    continue;
                }
                let Some(living) = players.living(target) else {
                    continue;
                };
                let feet = living.feet;
                if pos.distance_squared(feet) > DAMAGE_RADIUS * DAMAGE_RADIUS {
                    continue;
                }
                let height = living.bounding_box[4] - living.bounding_box[1];
                if seen_from(world.as_dyn(), pos, feet, height) {
                    let damage = explosion_damage(explosions, distance_to(pos, feet));
                    hurt_player(world, players, target, &source, damage);
                }
            }
            crate::entity::index::IndexEntry::Entity(target) => {
                if Some(target) == attached {
                    continue;
                }
                let Some(entity) = world.context_ref().entities.get(target) else {
                    continue;
                };
                let living_entity = matches!(entity.kind, EntityKind::Mob(_))
                    || crate::entity::static_entity::armor_stand::is_armor_stand(entity);
                if !living_entity || !entity.base.is_alive() {
                    continue;
                }
                let feet = entity.base.pos;
                if pos.distance_squared(feet) > DAMAGE_RADIUS * DAMAGE_RADIUS {
                    continue;
                }
                let bounds = entity.bounding_box();
                let height = bounds[4] - bounds[1];
                if seen_from(world.as_dyn(), pos, feet, height) {
                    let damage = explosion_damage(explosions, distance_to(pos, feet));
                    crate::entity::physics::inside::hurt_stored_with_players(
                        world, players, target, &source, damage,
                    );
                }
            }
        }
    }
}

/// Whether the rocket at `pos` sees the point `feet` or its mid-height (`target.getY(0.5 *
/// testStep)`) without a collider between.
fn seen_from(world: &dyn BlockWorld, pos: Vec3, feet: Vec3, height: f64) -> bool {
    (0..2).any(|step| {
        let to = Vec3::new(feet.x, feet.y + height * 0.5 * f64::from(step), feet.z);
        clip_collider(world, pos, to, false).is_none()
    })
}

/// `distanceTo(target)` as a float.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Entity.distanceTo is a float"
)]
fn distance_to(pos: Vec3, feet: Vec3) -> f32 {
    pos.distance_squared(feet).sqrt() as f32
}

/// A rocket's hurt of player `target`: the knockback goes away from the rocket (the
/// pipeline's default for a source whose direct entity has no own direction).
fn hurt_player(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: i32,
    source: &DamageSource,
    amount: f32,
) {
    let hit = PlayerHit {
        source: source.clone(),
        amount,
        knockback: HitKnockback::FromSource,
    };
    players.hurt(world, target, &hit);
}

/// `AABB.inflate(amount)`.
fn inflate(bounds: &Aabb, amount: f64) -> Aabb {
    [
        bounds[0] - amount,
        bounds[1] - amount,
        bounds[2] - amount,
        bounds[3] + amount,
        bounds[4] + amount,
        bounds[5] + amount,
    ]
}

/// A rocket used by a gliding player (`FireworkRocketItem.use` while fall flying): a rocket
/// made from `stack` at the holder's feet, owned by `owner` (Paper's `SpawningEntity` too),
/// attached to the player `holder` (entity id), spawned (`Projectile.spawnProjectile`); returns
/// its entity id, `None` when the holder is not in the level. The caller consumes the stack
/// (unless the player has infinite materials, Paper) and checks that the player glides.
pub fn spawn_attached(
    world: &mut dyn BlockWorld,
    holder: i32,
    owner: u128,
    stack: &ItemStack,
) -> Option<i32> {
    let feet = world
        .players()
        .iter()
        .find(|player| player.entity_id == holder)?
        .feet;
    let mut entity = new_rocket(world, feet, stack, Some(owner), false);
    if let Some(state) = state_mut(&mut entity) {
        state.attached_to = Some(holder);
        state.spawning_entity = Some(owner);
    }
    Some(super::shoot::spawn_projectile(
        world,
        entity,
        None,
        Some(stack),
    ))
}

#[cfg(test)]
mod tests;
