//! Arrows and spectral arrows (M10b design B15–B18; PJ §1.5; X1 S1, S3, S4, X2 S15): the arrow
//! tick (`AbstractArrow.tick` with Paper's despawn rules), the move-and-hit loop over
//! [`super::hit::many_entity_hits`], hits on players through the [`PlayerPort`], piercing, the
//! bounce of a refused hurt, the block hit and its back-off, tipped and spectral effects, and
//! the pickup of B17 ([`player_touch`]).
//!
//! The trident ([`super::trident`]) shares the `AbstractArrow` part ([`abstract_tick`]) with its
//! own entity hit and despawn rule.
//!
//! # The tick, in vanilla's order
//!
//! 1. Physics on (not a returning trident): the arrow's position inside a collision box of the
//!    block at its block position stops it (motion 0, in ground).
//! 2. The shake counts down; water or rain clears the fire.
//! 3. **In ground**: a block state other than the one hit, with nothing colliding in the
//!    point box inflated by 0.06, makes it fall out (in ground off, motion × three
//!    `nextFloat × 0.2` draws, `life` **kept**: Paper's `max-arrow-despawn-invulnerability`);
//!    otherwise `life + 1` and the despawn at 1200 (Spigot's `arrow-despawn-rate`, Paper's
//!    `non-player-arrow-despawn-rate` and `creative-arrow-despawn-rate`, all 1200); then
//!    `in_ground_time + 1`, the inside-block effects and the on-fire flag. No base tick.
//! 4. **Flying**: Paper counts `life` once the arrow is older than 200 ticks (X1 S3), then
//!    `in_ground_time = 0`, the water inertia (last tick's in-water flag), the 20 % rotation
//!    lerp towards the motion, the left-owner check, the collider clip (world border included)
//!    and the move-and-hit loop, the air drag when not in water, gravity while flying, then
//!    `Projectile.tick` (has been shot) and the entity base tick (fluids, fire, the void).
//!
//! Tipped arrows then puff (entity event 0) and turn their pickup stack into a plain arrow
//! once they have been in ground for 600 ticks.
//!
//! # Hits
//!
//! The entities on the segment (sorted by their position's distance) come first; each is hit
//! in turn until the arrow dies; a piercing arrow goes on to the next segment. A hit on a
//! player goes through [`PlayerPort::hurt`] **at once**, with the arrow still in the store (the
//! shield's angle and the piercing check read it); a refused hurt (a creative player, a raised
//! shield, a record) restores the victim's fire ticks and bounces the arrow (REVERSE, power
//! 0.2: `−0.1 ×` its motion; X1 S4), silently, dropping its item only when it is left slower
//! than `1e-7` squared. Spawn protection is not a domain fact yet: the block hit's
//! `may_interact` is computed without it, and `may_break` with a survival default game mode.

use plank_data::shapes::Aabb;
use plank_items::components::potion::PotionContents;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::deflect::{Deflection, Deflector, REVERSE_POWER, deflect};
use super::hit::{EntityHit, many_entity_hits, margin, search_box, single_entity_hit};
use super::motion::{length_squared, scale};
use super::shoot::{degrees, lerp_rotation, set_pitch, set_yaw};
use super::{
    ArrowState, Pickup, Projectile, ProjectileKind, begin_tick, check_left_owner, end_tick,
    hurt_knockback, may_break, may_interact, owner,
};
use crate::blocks::ProjectileFacts;
use crate::enchant::condition::{EffectContext, EntityFacts, requirements_met};
use crate::enchant::effects::{PostAttackEffect, PostAttackTarget};
use crate::enchant::item_enchantments;
use crate::enchant::location::facts_from_world;
use crate::entity::events::EntityEvent;
use crate::entity::item::{DEFAULT_PICKUP_DELAY, PickupTarget, SpawnSpec, default_motion};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::fluid::update_body;
use crate::entity::physics::inside::{
    ContactBody, apply_effects_from_blocks, apply_recorded_effects, base_tick_stored,
    hurt_stored_with_players, is_in_rain, write_back,
};
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use crate::entity::static_entity::armor_stand;
use crate::entity::{EntityBase, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::interaction::clip::{ColliderHit, clip_collider_hit, view_vector};
use crate::living::damage::DamageSource;
use crate::living::effects::{MobEffectInstance, effect_id};
use crate::util::mth::atan2;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// Spigot's `arrow-despawn-rate` (default 1200): an `ALLOWED` arrow's `life` limit.
pub const ARROW_DESPAWN_RATE: i32 = 1200;
/// Spigot's `trident-despawn-rate` (default: the arrow rate).
pub const TRIDENT_DESPAWN_RATE: i32 = 1200;
/// Paper's `non-player-arrow-despawn-rate` (default: the arrow rate), for `DISALLOWED`.
pub const NON_PLAYER_ARROW_DESPAWN_RATE: i32 = 1200;
/// Paper's `creative-arrow-despawn-rate` (default: the arrow rate), for `CREATIVE_ONLY`.
pub const CREATIVE_ARROW_DESPAWN_RATE: i32 = 1200;
/// Paper's `max-arrow-despawn-invulnerability` (default 200): a flying arrow older than this
/// counts `life` every tick, and falling out of the ground keeps `life` (X1 S3).
pub const MAX_ARROW_DESPAWN_INVULNERABILITY: i32 = 200;
/// The wobble after a block hit (`shakeTime`): no pickup before it is back to 0.
pub const SHAKE_TIME: i32 = 7;
/// A tipped arrow loses its effects after this many ticks in ground.
pub const TIPPED_DECAY_TICKS: i32 = 600;
/// The landing back-off along the sign of each motion axis (`0.05F`).
pub const LANDING_BACK_OFF: f32 = 0.05;
/// A burning arrow sets its victim on fire for this many seconds.
pub const IGNITE_SECONDS: f32 = 5.0;
/// `ClientboundGameEventPacket.PLAY_ARROW_HIT_SOUND`.
pub const ARROW_HIT_PLAYER_EVENT: u8 = 6;
/// `Arrow.EVENT_POTION_PUFF`.
pub const POTION_PUFF_EVENT: i8 = 0;
/// A refused hurt leaving the arrow slower than this (squared) drops it.
const STOP_SPEED_SQUARED: f64 = 1.0e-7;
/// `SoundEvents.ARROW_HIT`: the hit sound every arrow takes back after a block hit.
pub const ARROW_HIT_SOUND: &str = "minecraft:entity.arrow.hit";
/// A trident's default hit-ground sound.
pub const TRIDENT_HIT_GROUND_SOUND: &str = "minecraft:item.trident.hit_ground";

/// The player touching an arrow (B17).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrowCollector {
    /// The player's entity id.
    pub entity_id: i32,
    /// The player's UUID (only the owner picks up a no-physics trident).
    pub uuid: u128,
    /// `hasInfiniteMaterials` (`CREATIVE_ONLY` pickups).
    pub infinite_materials: bool,
}

/// One arrow or spectral arrow tick (B15, `Arrow.tick` / `SpectralArrow.tick`): the
/// `AbstractArrow` tick ([`abstract_tick`]), then a tipped arrow's decay (B18).
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    abstract_tick(world, players, id);
    tipped_decay(world, id);
}

// =============================================================================================
// The record
// =============================================================================================

/// The base, projectile and arrow part of the live arrow record `id` (an arrow, spectral
/// arrow or trident).
pub(super) fn parts(
    world: &dyn BlockWorld,
    id: i32,
) -> Option<(&EntityBase, &Projectile, &ArrowState)> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return None;
    };
    let arrow = projectile.kind.arrow()?;
    entity
        .base
        .is_alive()
        .then_some((&entity.base, projectile.as_ref(), arrow))
}

/// The base and arrow part of record `id`, mutable.
pub(super) fn parts_mut(
    world: &mut dyn BlockWorld,
    id: i32,
) -> Option<(&mut EntityBase, &mut ArrowState)> {
    let entity = world.context().entities.get_mut(id)?;
    let EntityKind::Projectile(projectile) = &mut entity.kind else {
        return None;
    };
    let arrow = projectile.kind.arrow_mut()?;
    Some((&mut entity.base, arrow))
}

/// Whether record `id` is still in the level.
pub(super) fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    parts(world, id).is_some()
}

/// Whether the record `id`, of any kind, is still in the level.
fn record_alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// Whether record `id` is a trident.
fn is_trident(world: &dyn BlockWorld, id: i32) -> bool {
    parts(world, id).is_some_and(|(_, p, _)| matches!(p.kind, ProjectileKind::Trident(_)))
}

/// `discard()`.
pub(super) fn discard(world: &mut dyn BlockWorld, id: i32) {
    remove_entity(world, id, RemovalReason::Discarded);
}

// =============================================================================================
// AbstractArrow.tick
// =============================================================================================

/// `AbstractArrow.tick` of arrow record `id` (arrows, spectral arrows and the trident's part);
/// see the module documentation.
pub fn abstract_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some((base, _, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let physics = !arrow.no_physics;
    let movement = base.motion;
    let position = base.pos;
    let block_pos = base.block_pos();
    let state = world.state(block_pos);
    // 1. Stuck inside a collision box.
    if physics && !plank_data::blocks::is_air(state) {
        let shape =
            collision_shape_for(world.as_dyn(), state, block_pos, &CollisionContext::empty());
        let offset = [
            f64::from(block_pos.x),
            f64::from(block_pos.y),
            f64::from(block_pos.z),
        ];
        let inside = shape.iter().any(|b| contains(&moved(b, offset), position));
        if inside && let Some((base, arrow)) = parts_mut(world, id) {
            base.motion = Vec3::ZERO;
            arrow.in_ground = true;
        }
    }
    // 2. Shake, water and rain.
    let wet = {
        let Some(body) = ContactBody::of_stored(world.as_dyn(), id) else {
            return;
        };
        body.in_water || is_in_rain(world.as_dyn(), &body)
    };
    let Some((base, arrow)) = parts_mut(world, id) else {
        return;
    };
    if arrow.shake > 0 {
        arrow.shake -= 1;
    }
    if wet {
        base.remaining_fire_ticks = 0;
    }
    if arrow.in_ground && physics {
        ground_tick(world, id, state);
    } else {
        flight_tick(world, players, id, physics, movement);
    }
}

/// Step 3: the in-ground branch (`state`: the block at the arrow's block position).
fn ground_tick(world: &mut dyn BlockWorld, id: i32, state: u16) {
    let Some((base, _, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let changed = arrow.in_block_state != Some(state);
    if changed && should_fall(world.as_dyn(), base.pos) {
        start_falling(world, id);
    } else {
        tick_despawn(world, id);
        if !alive(world.as_dyn(), id) {
            return;
        }
    }
    if let Some((_, arrow)) = parts_mut(world, id) {
        arrow.in_ground_time = arrow.in_ground_time.saturating_add(1);
    }
    apply_recorded_effects(world, id);
    set_on_fire_flag(world, id);
}

/// Step 4: the flying branch (`movement`: the motion at the start of the tick).
fn flight_tick(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    physics: bool,
    movement: Vec3,
) {
    // Paper: flying arrows past 200 ticks count `life` too.
    let old = parts(world.as_dyn(), id)
        .is_some_and(|(base, _, _)| base.tick_count > MAX_ARROW_DESPAWN_INVULNERABILITY);
    if old {
        tick_despawn(world, id);
        if !alive(world.as_dyn(), id) {
            return;
        }
    }
    let trident = is_trident(world.as_dyn(), id);
    let Some((base, arrow)) = parts_mut(world, id) else {
        return;
    };
    arrow.in_ground_time = 0;
    let position = base.pos;
    if base.physics.in_water {
        let inertia = if trident {
            super::motion::TRIDENT_WATER_INERTIA
        } else {
            super::motion::ARROW_WATER_INERTIA
        };
        base.motion = scale(base.motion, f64::from(inertia));
    }
    let yaw = if physics {
        degrees(atan2(movement.x, movement.z))
    } else {
        degrees(atan2(-movement.x, -movement.z))
    };
    let pitch = degrees(atan2(
        movement.y,
        super::motion::horizontal_distance(movement),
    ));
    let (current_pitch, current_yaw) = (base.pitch, base.yaw);
    set_pitch(base, lerp_rotation(current_pitch, pitch));
    set_yaw(base, lerp_rotation(current_yaw, yaw));
    check_left_owner(world, &*players, id);
    if physics {
        let to = super::motion::add(position, movement);
        let block = clip_collider_hit(world.as_dyn(), position, to, true);
        step_move_and_hit(world, players, id, block, to);
        if !alive(world.as_dyn(), id) {
            return;
        }
    } else if let Some((base, _)) = parts_mut(world, id) {
        base.pos = super::motion::add(position, movement);
    }
    let Some((base, arrow)) = parts_mut(world, id) else {
        return;
    };
    if !base.physics.in_water {
        base.motion = scale(base.motion, f64::from(super::motion::AIR_DRAG));
    }
    if physics && !arrow.in_ground && !base.no_gravity {
        base.motion.y -= super::motion::ARROW_GRAVITY;
    }
    // `Projectile.tick`, then `Entity.baseTick`.
    begin_tick(world, &*players, id);
    base_tick(world, id);
    end_tick(world, id);
}

/// `AABB.contains(point)`: min inclusive, max exclusive.
fn contains(bounds: &Aabb, point: Vec3) -> bool {
    (bounds[0]..bounds[3]).contains(&point.x)
        && (bounds[1]..bounds[4]).contains(&point.y)
        && (bounds[2]..bounds[5]).contains(&point.z)
}

/// `AABB.move(offset)`.
fn moved(bounds: &Aabb, offset: [f64; 3]) -> Aabb {
    [
        bounds[0] + offset[0],
        bounds[1] + offset[1],
        bounds[2] + offset[2],
        bounds[3] + offset[0],
        bounds[4] + offset[1],
        bounds[5] + offset[2],
    ]
}

/// `shouldFall`: nothing collides with the point box at `pos` inflated by 0.06.
fn should_fall(world: &dyn BlockWorld, pos: Vec3) -> bool {
    let e = 0.06;
    let area = [
        pos.x - e,
        pos.y - e,
        pos.z - e,
        pos.x + e,
        pos.y + e,
        pos.z + e,
    ];
    no_collision(world, &area, &CollisionContext::empty())
}

/// `startFalling` (Paper: `life` kept): out of the ground, the motion scaled by three
/// `nextFloat × 0.2` draws (x, y, z; the entity random).
fn start_falling(world: &mut dyn BlockWorld, id: i32) {
    let random = &mut world.context().entity_random;
    let x = random.next_float() * 0.2;
    let y = random.next_float() * 0.2;
    let z = random.next_float() * 0.2;
    if let Some((base, arrow)) = parts_mut(world, id) {
        arrow.in_ground = false;
        base.motion = super::motion::multiply(
            base.motion,
            Vec3::new(f64::from(x), f64::from(y), f64::from(z)),
        );
    }
}

/// `tickDespawn` with Spigot's and Paper's rates (all 1200 by default); a trident with
/// Loyalty and `ALLOWED` pickup never despawns (B19).
fn tick_despawn(world: &mut dyn BlockWorld, id: i32) {
    let Some((_, projectile, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let trident = matches!(projectile.kind, ProjectileKind::Trident(_));
    if trident && arrow.pickup == Pickup::Allowed && super::trident::loyalty(&arrow.item) > 0 {
        return;
    }
    let rate = match arrow.pickup {
        Pickup::CreativeOnly => CREATIVE_ARROW_DESPAWN_RATE,
        Pickup::Disallowed => NON_PLAYER_ARROW_DESPAWN_RATE,
        Pickup::Allowed if trident => TRIDENT_DESPAWN_RATE,
        Pickup::Allowed => ARROW_DESPAWN_RATE,
    };
    let Some((_, arrow)) = parts_mut(world, id) else {
        return;
    };
    arrow.life = arrow.life.saturating_add(1);
    if arrow.life >= rate {
        discard(world, id);
    }
}

/// `setSharedFlagOnFire(remainingFireTicks > 0)`: bit 0 of the shared flags.
fn set_on_fire_flag(world: &mut dyn BlockWorld, id: i32) {
    let Some((base, _)) = parts_mut(world, id) else {
        return;
    };
    let Some(index) = crate::entity::data::index(base.type_id, "DATA_SHARED_FLAGS_ID") else {
        return;
    };
    let old = match base.data.get(index) {
        Some(crate::entity::data::DataValue::Byte(flags)) => Some(*flags),
        _ => None,
    };
    let flags = old.unwrap_or(0);
    let flags = if base.remaining_fire_ticks > 0 {
        flags | 1
    } else {
        flags & !1
    };
    if old.is_some() || flags != 0 {
        base.data
            .set(index, crate::entity::data::DataValue::Byte(flags));
    }
}

/// `Entity.baseTick` of a flying arrow: the fluid update (pushed by fluids only while not in
/// ground), then the fire, the void and the on-fire flag ([`base_tick_stored`]).
fn base_tick(world: &mut dyn BlockWorld, id: i32) {
    let in_ground = parts(world.as_dyn(), id).is_some_and(|(_, _, arrow)| arrow.in_ground);
    let Some(mut body) = ContactBody::of_stored(world.as_dyn(), id) else {
        return;
    };
    body.pushed_by_fluid = !in_ground;
    let first_tick = body.tick_count <= 1;
    let before = body.clone();
    let heights = update_body(world, &mut body, first_tick);
    write_back(world, &before, &body);
    base_tick_stored(world, id, heights.in_lava);
}

// =============================================================================================
// stepMoveAndHit
// =============================================================================================

/// `stepMoveAndHit` (B3, B12): see the module documentation. `block` is the collider clip's
/// hit (`None` for a miss, which ends at `miss_to`).
fn step_move_and_hit(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    block: Option<ColliderHit>,
    miss_to: Vec3,
) {
    let end = block.map_or(miss_to, |b| b.hit.location);
    loop {
        let (initial, hits, no_physics) = {
            let Some((base, projectile, arrow)) = parts(world.as_dyn(), id) else {
                return;
            };
            let initial = base.pos;
            let search = search_box(&base.bounding_box(), base.motion);
            let margin = margin(base.tick_count);
            let ports: &dyn PlayerPort = &*players;
            let w = world.as_dyn();
            let can_hit = |target: EntityRef| super::can_hit_entity(w, ports, id, target);
            let hits: Vec<EntityHit> = match &projectile.kind {
                // `ThrownTrident.findHitEntities`: the nearest only, none once it dealt damage.
                ProjectileKind::Trident(trident) if trident.dealt_damage => Vec::new(),
                ProjectileKind::Trident(_) => {
                    single_entity_hit(w, initial, end, &search, margin, &can_hit)
                        .into_iter()
                        .collect()
                }
                _ => many_entity_hits(w, initial, end, &search, margin, &can_hit),
            };
            (initial, hits, arrow.no_physics)
        };
        let next = hits.first().map_or(end, |hit| hit.location);
        if let Some((base, _)) = parts_mut(world, id) {
            base.pos = next;
        }
        apply_effects_from_blocks(world, EntityRef::Stored(id), &[(initial, next)]);
        if hits.is_empty() {
            if alive(world.as_dyn(), id)
                && let Some(block) = block
            {
                hit_block(world, players, id, &block);
                if let Some((base, _)) = parts_mut(world, id) {
                    base.needs_sync = true;
                }
            }
            return;
        }
        if !alive(world.as_dyn(), id) || no_physics {
            return;
        }
        for hit in &hits {
            hit_entity(world, players, id, hit);
            if !alive(world.as_dyn(), id) {
                break;
            }
        }
        let Some((base, arrow)) = parts_mut(world, id) else {
            return;
        };
        base.needs_sync = true;
        if arrow.pierce_level <= 0 {
            return;
        }
    }
}

// =============================================================================================
// Block hits
// =============================================================================================

/// `hitTargetOrDeflectSelf` of a block hit: the world border bounces the arrow (REVERSE,
/// power 0.2); air does nothing; any other block runs `onHitBlock` ([`on_hit_block`]).
fn hit_block(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &ColliderHit) {
    if hit.world_border {
        deflect(world, id, Deflection::reverse(REVERSE_POWER), None, false);
        return;
    }
    let state = world.state(hit.hit.pos);
    if plank_data::blocks::is_air(state) {
        return;
    }
    on_hit_block(world, players, id, hit, state);
    // `level.gameEvent(PROJECTILE_LAND, target, Context.of(this, state))` after the block.
    world.post_game_event(
        GameEvent::PROJECTILE_LAND,
        block_center(hit.hit.pos),
        &GameEventContext::of(EntityRef::Stored(id)).with_state(state),
    );
}

/// `AbstractArrow.onHitBlock` (B15): the state remembered, the block's `onProjectileHit`
/// (B38), the 0.05 back-off along the sign of each motion axis, motion 0, the hit-ground
/// sound, in ground, shake 7, no crit, no piercing, the sound back to `entity.arrow.hit` and
/// the pierced ids cleared. The weapon's `hit_block` enchantment effects (Channeling) run right
/// after the block's own reaction (M11c1 LT).
fn on_hit_block(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    hit: &ColliderHit,
    state: u16,
) {
    if let Some((_, arrow)) = parts_mut(world, id) {
        arrow.in_block_state = Some(state);
    }
    let facts = projectile_facts(world.as_dyn(), &*players, id, hit.hit.pos);
    super::block_hit(world, state, &hit.hit, &facts);
    // M11c1 LT: the weapon's `hit_block` effects (Channeling on a lightning rod); a trident's
    // weapon is its own stack.
    let weapon = super::get(world.as_dyn(), id).and_then(|projectile| match &projectile.kind {
        ProjectileKind::Trident(trident) => Some(trident.arrow.item.clone()),
        ProjectileKind::Arrow(arrow) | ProjectileKind::SpectralArrow(arrow) => arrow.weapon.clone(),
        _ => None,
    });
    if let Some(weapon) = weapon {
        crate::enchant::summon::hit_block(
            world,
            &weapon,
            facts.owner,
            id,
            hit.hit.pos,
            hit.hit.location,
        );
    }
    let back = f64::from(LANDING_BACK_OFF);
    {
        let Some((base, _)) = parts_mut(world, id) else {
            return;
        };
        let m = base.motion;
        base.pos = Vec3::new(
            base.pos.x - java_signum(m.x) * back,
            base.pos.y - java_signum(m.y) * back,
            base.pos.z - java_signum(m.z) * back,
        );
        base.motion = Vec3::ZERO;
    }
    let sound = hit_sound(world.as_dyn(), id);
    let pitch = hit_pitch(world);
    play_sound(world, id, &sound, 1.0, pitch);
    if let Some((_, arrow)) = parts_mut(world, id) {
        arrow.in_ground = true;
        arrow.shake = SHAKE_TIME;
        arrow.crit = false;
        arrow.pierce_level = 0;
        arrow.sound_event = Some(ARROW_HIT_SOUND.to_owned());
        arrow.pierced.clear();
    }
}

/// What a block's `onProjectileHit` reads about arrow `id` hitting the block at `pos`
/// (B38): spawn protection is not a domain fact yet (none applies) and the default game mode
/// is taken as survival.
fn projectile_facts(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    pos: BlockPos,
) -> ProjectileFacts {
    let resolved = owner(world, players, id);
    let (type_id, burning, speed) =
        world
            .context_ref()
            .entities
            .get(id)
            .map_or((0, false, 0.0), |entity| {
                (
                    entity.base.type_id,
                    entity.base.remaining_fire_ticks > 0,
                    super::motion::length(entity.base.motion),
                )
            });
    ProjectileFacts {
        id,
        type_id,
        owner: resolved,
        owner_is_player: resolved.is_some_and(EntityRef::is_player),
        burning,
        speed,
        may_interact: may_interact(world, resolved, None, pos),
        may_break: may_break(world, players, id, GameMode::Survival, pos),
        is_arrow: true,
    }
}

/// `Math.signum`: −1, 0 or 1 (a zero keeps its sign, NaN stays NaN).
fn java_signum(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        value
    }
}

/// The arrow's hit sound (`soundEvent`): the stored one, else the kind's default
/// (`entity.arrow.hit`; a trident's `item.trident.hit_ground`).
fn hit_sound(world: &dyn BlockWorld, id: i32) -> String {
    let Some((_, projectile, arrow)) = parts(world, id) else {
        return ARROW_HIT_SOUND.to_owned();
    };
    arrow.sound_event.clone().unwrap_or_else(|| {
        match projectile.kind {
            ProjectileKind::Trident(_) => TRIDENT_HIT_GROUND_SOUND,
            _ => ARROW_HIT_SOUND,
        }
        .to_owned()
    })
}

/// `1.2F / (nextFloat × 0.2F + 0.9F)` from the entity random (B7).
fn hit_pitch(world: &mut dyn BlockWorld) -> f32 {
    1.2 / (world.context().entity_random.next_float() * 0.2 + 0.9)
}

/// `Entity.playSound(sound, volume, pitch)` at record `id` (category `NEUTRAL`; nothing for a
/// silent arrow).
pub(super) fn play_sound(
    world: &mut dyn BlockWorld,
    id: i32,
    sound: &str,
    volume: f32,
    pitch: f32,
) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    if entity.base.silent {
        return;
    }
    let pos = entity.base.pos;
    let Some(sound) = crate::blocks::sign::sound_id(sound) else {
        return;
    };
    world.context().events.entities.push(EntityEvent::Sound {
        sound,
        source: SoundSource::Neutral,
        pos,
        volume,
        pitch,
        except: None,
    });
}

// =============================================================================================
// Entity hits
// =============================================================================================

/// `hitTargetOrDeflectSelf` of an entity hit (no entity deflects projectiles in M10b): a
/// redirectable projectile hit is redirected along the owner's look (`onRedirectProjectile`),
/// then the kind's `onHitEntity`.
fn hit_entity(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &EntityHit) {
    // M11c2 BR: a breeze deflects the projectile instead of being hurt.
    if crate::entity::mob::kinds::breeze::deflection(world, hit.entity, id) {
        return;
    }
    if let EntityRef::Stored(target) = hit.entity
        && super::get(world.as_dyn(), target).is_some_and(|p| p.kind.is_redirectable())
    {
        let by = owner(world.as_dyn(), &*players, id)
            .and_then(|o| deflector(world.as_dyn(), &*players, o));
        deflect(world, target, Deflection::Aim, by.as_ref(), true);
    }
    if is_trident(world.as_dyn(), id) {
        super::trident::on_hit_entity(world, players, id, hit.entity);
    } else {
        on_hit_entity(world, players, id, hit.entity);
    }
    // `level.gameEvent(PROJECTILE_LAND, location, Context.of(this, null))`.
    world.post_game_event(
        GameEvent::PROJECTILE_LAND,
        hit.location,
        &GameEventContext::of(EntityRef::Stored(id)),
    );
}

/// What a deflection reads about `entity` (a player from the port, a record from the store).
pub(super) fn deflector(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    entity: EntityRef,
) -> Option<Deflector> {
    match entity {
        EntityRef::Player(id) => players.living(id).map(|living| Deflector {
            entity,
            uuid: living.uuid,
            look: view_vector(living.pitch, living.yaw),
            motion: living.motion,
        }),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).map(|e| Deflector {
            entity,
            uuid: e.base.uuid,
            look: view_vector(e.base.pitch, e.base.yaw),
            motion: e.base.motion,
        }),
    }
}

/// The damage source of a projectile hit: `kind`, direct the projectile, causing its owner
/// or the projectile.
pub(super) fn projectile_source(kind: &str, id: i32, owner: Option<EntityRef>) -> DamageSource {
    let mut source = DamageSource::of(kind);
    source.direct = Some(EntityRef::Stored(id));
    source.causing = Some(owner.unwrap_or(EntityRef::Stored(id)));
    source
}

/// `EnchantmentHelper.modifyDamage` / `modifyKnockback` of `weapon` for a hit of projectile
/// `id` on `victim` (`component` `damage` or `knockback`): each enchantment's value effects
/// whose requirements hold with the victim as `this`, the source's causing entity as the
/// attacker and the projectile (with its type: Power and Punch require a direct attacker in
/// `#arrows`) as the direct attacker.
pub(super) fn weapon_value(
    world: &mut dyn BlockWorld,
    component: &str,
    weapon: &ItemStack,
    id: i32,
    victim: EntityRef,
    source: &DamageSource,
    value: f32,
) -> f32 {
    let enchantments = item_enchantments(weapon);
    if enchantments.is_empty() {
        return value;
    }
    let victim = facts_of(world.as_dyn(), victim);
    let attacker = source.causing.map(|e| facts_of(world.as_dyn(), e));
    let direct = facts_of(world.as_dyn(), EntityRef::Stored(id));
    let mut random = std::mem::replace(
        &mut world.context().entity_random,
        crate::util::java_random::JavaRandom::new(0),
    );
    let mut value = value;
    for (enchantment, level) in enchantments {
        let ctx = EffectContext {
            world: Some(world.as_dyn()),
            ..EffectContext::damage(
                level,
                Some(&victim),
                source,
                attacker.as_ref(),
                Some(&direct),
            )
        };
        for effect in enchantment.values(component) {
            if requirements_met(effect.requirements.as_ref(), &ctx, &mut random) {
                value = effect.effect.process(level, &mut random, value);
            }
        }
    }
    world.context().entity_random = random;
    value
}

/// The enchantment facts of `entity` (its type and position from the world).
pub(super) fn facts_of(world: &dyn BlockWorld, entity: EntityRef) -> EntityFacts {
    // A part: its parent's type at its own place (Channeling strikes there).
    if let EntityRef::Stored(id) = entity
        && let store = &world.context_ref().entities
        && let Some(part) = store.part(id)
        && let Some(parent) = store.get(part.parent)
    {
        let mut facts = EntityFacts::at(entity, part.pos);
        facts.type_id = u32::try_from(parent.base.type_id).ok();
        return facts;
    }
    facts_from_world(world, entity).unwrap_or_else(|| EntityFacts::of_ref(entity))
}

/// The fire ticks of `target` (`getRemainingFireTicks`).
pub(super) fn fire_ticks(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    target: EntityRef,
) -> i32 {
    match target {
        EntityRef::Player(id) => players.living(id).map_or(0, |l| l.fire_ticks),
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map_or(0, |e| e.base.remaining_fire_ticks),
    }
}

/// `setRemainingFireTicks(ticks)` of `target`.
pub(super) fn set_fire_ticks(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: EntityRef,
    ticks: i32,
) {
    match target {
        EntityRef::Player(id) => players.apply(world, id, PlayerChange::SetFireTicks(ticks)),
        EntityRef::Stored(id) => {
            if let Some(entity) = world.context().entities.get_mut(id) {
                entity.base.remaining_fire_ticks = ticks;
            }
        }
    }
}

/// `igniteForSeconds(seconds)` of `target` (a record burns at least `⌊seconds × 20⌋` ticks).
pub(super) fn ignite(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    target: EntityRef,
    seconds: f32,
) {
    match target {
        EntityRef::Player(id) => players.apply(world, id, PlayerChange::Ignite { seconds }),
        EntityRef::Stored(id) => {
            #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
            let ticks = (seconds * 20.0).floor() as i32;
            if let Some(entity) = world.context().entities.get_mut(id)
                && entity.base.remaining_fire_ticks < ticks
            {
                entity.base.remaining_fire_ticks = ticks;
            }
        }
    }
}

/// `hurtOrSimulate` of `target` by projectile `id`: a player through the port at once (the
/// projectile's lateral motion as the knockback direction, B16); a record through its own
/// rules (projectiles and falling blocks refuse but are marked hurt, primed TNT refuses).
pub(super) fn hurt_target(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    target: EntityRef,
    source: DamageSource,
    amount: f32,
) -> bool {
    match target {
        EntityRef::Player(player) => {
            let knockback = world
                .context_ref()
                .entities
                .get(id)
                .and_then(hurt_knockback)
                .map_or(HitKnockback::FromSource, |(x, z)| HitKnockback::Direction {
                    x,
                    z,
                });
            let hit = PlayerHit {
                source,
                amount,
                knockback,
            };
            players.hurt(world, player, &hit).hurt
        }
        EntityRef::Stored(record) => {
            let hurt = hurt_stored_with_players(world, players, record, &source, amount);
            if let Some(entity) = world.context().entities.get_mut(record)
                && matches!(
                    entity.kind,
                    EntityKind::FallingBlock(_) | EntityKind::Projectile(_)
                )
                && entity.base.is_alive()
                && !entity.base.invulnerable
            {
                // `markHurt`.
                entity.base.sync_velocity = true;
            }
            hurt
        }
    }
}

/// `AbstractArrow.doKnockback` (Punch, B16): the knockback value of the weapon the projectile
/// was fired from against `victim`; a positive one pushes the victim `knockback × 0.6 ×
/// (1 − resistance)` along the projectile's lateral motion and 0.1 up. A player's
/// resistance comes from the port's living facts, a record's own from its attributes.
pub(super) fn do_knockback(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    victim: EntityRef,
    source: &DamageSource,
) {
    if let EntityRef::Stored(record) = victim
        && !is_living_mob(world.as_dyn(), record)
    {
        return;
    }
    let Some((base, _, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let Some(weapon) = arrow.weapon.clone() else {
        return;
    };
    let motion = base.motion;
    let knockback = f64::from(weapon_value(
        world,
        "knockback",
        &weapon,
        id,
        victim,
        source,
        0.0,
    ));
    if knockback <= 0.0 {
        return;
    }
    // `max(0, 1 − knockback_resistance)`: a record's own, a player's from the port.
    let resistance = match victim {
        EntityRef::Stored(record) => {
            world
                .context_ref()
                .entities
                .get(record)
                .map_or(1.0, |e| match &e.kind {
                    EntityKind::Mob(mob) => (1.0
                        - mob
                            .living
                            .attributes
                            .value(crate::attribute::definitions::names::KNOCKBACK_RESISTANCE))
                    .max(0.0),
                    _ => 1.0,
                })
        }
        EntityRef::Player(player) => players
            .living(player)
            .map_or(1.0, |living| (1.0 - living.knockback_resistance).max(0.0)),
    };
    let lateral = super::motion::normalize(Vec3::new(motion.x, 0.0, motion.z));
    let push = scale(lateral, knockback * 0.6 * resistance);
    if length_squared(push) > 0.0 {
        let push = Vec3::new(push.x, 0.1, push.z);
        match victim {
            EntityRef::Player(player) => players.apply(world, player, PlayerChange::Push(push)),
            EntityRef::Stored(record) => {
                if let Some(entity) = world.context().entities.get_mut(record) {
                    let m = entity.base.motion;
                    entity.base.motion = Vec3::new(m.x + push.x, m.y + push.y, m.z + push.z);
                }
            }
        }
    }
}

/// Whether record `id` is a stored mob (a living victim with a living state).
pub(super) fn is_living_mob(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|e| matches!(e.kind, EntityKind::Mob(_)))
}

/// `setArrowCount(count + 1)` of the stored mob `id` and its synched value (living data
/// index 12).
fn add_arrow(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    mob.living.arrow_count += 1;
    let count = mob.living.arrow_count;
    if let Some(slot) = crate::entity::data::index(entity.base.type_id, "DATA_ARROW_COUNT_ID") {
        entity
            .base
            .data
            .set(slot, crate::entity::data::DataValue::Int(count));
    }
}

/// `EnchantmentHelper.doPostAttackEffectsWithItemSource` of a hit (a projectile's, or the
/// dragon's wing and head contact): the victim's equipment first (Thorns: damage to the
/// attacker, the armor's durability), then the weapon's effects (Fire Aspect). A player's
/// equipment comes through the port, a mob's from its record; with no weapon only the
/// victim's side runs.
pub(crate) fn post_attack_effects(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    weapon: Option<&ItemStack>,
    victim: EntityRef,
    source: &DamageSource,
) {
    post_attack_effects_on(world, players, weapon, victim, None, source);
}

/// [`post_attack_effects`] with the victim's facts read before its hurt (`before`), for a
/// victim the hurt may have removed from the store: the official entity keeps its position.
pub(super) fn post_attack_effects_on(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    weapon: Option<&ItemStack>,
    victim: EntityRef,
    before: Option<EntityFacts>,
    source: &DamageSource,
) {
    let victim_equipment = match victim {
        EntityRef::Player(player) => players.equipment(player),
        EntityRef::Stored(record) => world
            .context_ref()
            .entities
            .get(record)
            .and_then(|entity| match &entity.kind {
                EntityKind::Mob(mob) => Some(mob.mob.equipment.0.to_vec()),
                _ => None,
            })
            .unwrap_or_default(),
    };
    if victim_equipment.iter().all(ItemStack::is_empty) && weapon.is_none_or(ItemStack::is_empty) {
        return;
    }
    let facts = before.unwrap_or_else(|| facts_of(world.as_dyn(), victim));
    // The direct attacker's real facts (its type and position): Channeling's requirements
    // read the trident's entity type.
    let direct_facts = source.direct.map(|entity| facts_of(world.as_dyn(), entity));
    // The requirements draw from the level random, the effects from the entity
    // random, applied as they are drawn: the stream goes back into the world
    // around each application, so a hurt's own draws land between effects.
    let mut entity_random = std::mem::replace(
        &mut world.context().entity_random,
        crate::util::java_random::JavaRandom::new(0),
    );
    let mut level_random = world.context_ref().random.clone();
    let mut apply_effect = |effect: PostAttackEffect,
                            random: &mut crate::util::java_random::JavaRandom,
                            world: &mut Option<&mut dyn BlockWorld>| {
        // The level is lent for one effect and given back (see `post_attack_streaming`).
        let Some(level_world) = world.take() else {
            return;
        };
        level_world.context().entity_random =
            std::mem::replace(random, crate::util::java_random::JavaRandom::new(0));
        apply_post_attack_effect(level_world, players, victim, source, effect);
        *random = std::mem::replace(
            &mut level_world.context().entity_random,
            crate::util::java_random::JavaRandom::new(0),
        );
        *world = Some(level_world);
    };
    crate::enchant::post_attack_streaming(
        weapon.unwrap_or(&ItemStack::EMPTY),
        &victim_equipment,
        Some(&facts),
        direct_facts.as_ref(),
        source,
        &mut crate::enchant::value::SourceRandom(&mut level_random),
        Some(world),
        &mut entity_random,
        &mut apply_effect,
    );
    world.context().random = level_random;
    world.context().entity_random = entity_random;
}

/// One projectile post-attack effect applied: whom it names is resolved
/// through the source (the victim, its causing or its direct entity).
fn apply_post_attack_effect(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    victim: EntityRef,
    source: &DamageSource,
    effect: PostAttackEffect,
) {
    let resolve = |who: PostAttackTarget| match who {
        PostAttackTarget::Victim => Some(victim),
        PostAttackTarget::Attacker => source.causing,
        PostAttackTarget::DamagingEntity => source.direct,
    };
    match effect {
        PostAttackEffect::Ignite { target, seconds } => {
            if let Some(entity) = resolve(target) {
                ignite(world, players, entity, seconds);
            }
        }
        PostAttackEffect::DamageEntity {
            target,
            kind,
            amount,
            owner,
        } => {
            if let (Some(hurt), Some(owner_entity)) = (resolve(target), resolve(owner)) {
                let mut thorns = DamageSource::of(&kind);
                thorns.direct = Some(owner_entity);
                thorns.causing = Some(owner_entity);
                match hurt {
                    EntityRef::Player(player) => {
                        players.hurt(
                            world,
                            player,
                            &PlayerHit {
                                source: thorns,
                                amount,
                                knockback: HitKnockback::FromSource,
                            },
                        );
                    }
                    EntityRef::Stored(record) => {
                        let _ = hurt_stored_with_players(world, players, record, &thorns, amount);
                    }
                }
            }
        }
        PostAttackEffect::ChangeItemDamage {
            amount,
            owner,
            slot,
        } => {
            if let Some(entity) = resolve(owner) {
                damage_equipment(world, players, entity, slot, amount);
            }
        }
        PostAttackEffect::MobEffect {
            target,
            effect,
            duration,
            amplifier,
        } => {
            if let Some(entity) = resolve(target) {
                apply_mob_effect(
                    world,
                    players,
                    entity,
                    source.causing,
                    MobEffectInstance::new(effect, duration, amplifier),
                );
            }
        }
        // Wind Burst's burst belongs to the melee smash, never to a projectile.
        PostAttackEffect::Explode { .. } => {}
    }
}

/// `apply_mob_effect` of a projectile hit's post-attack effects on `entity`: a player's
/// through the port (the causing entity as the effect's source), a stored mob's through
/// `add_effect`.
fn apply_mob_effect(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    entity: EntityRef,
    source: Option<EntityRef>,
    instance: MobEffectInstance,
) {
    match entity {
        EntityRef::Player(player) => {
            players.apply(
                world,
                player,
                PlayerChange::AddEffect {
                    effect: instance,
                    source,
                },
            );
        }
        EntityRef::Stored(record) => {
            crate::entity::mob::living::with_living(world, record, |state, ctx| {
                crate::living::effects::add_effect(state, ctx, instance);
            });
        }
    }
}

/// `change_item_damage` of a projectile hit's post-attack effects on `entity`'s
/// `slot`: a player's through the port, a mob's own equipment through Unbreaking
/// (a broken piece leaves the slot).
fn damage_equipment(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    entity: EntityRef,
    slot: plank_items::components::equippable::EquipmentSlot,
    amount: i32,
) {
    match entity {
        EntityRef::Player(player) => {
            players.apply(
                world,
                player,
                PlayerChange::DamageEquipment { slot, amount },
            );
        }
        EntityRef::Stored(record) => {
            let Some(mut stack) =
                world
                    .context_ref()
                    .entities
                    .get(record)
                    .and_then(|entity| match &entity.kind {
                        EntityKind::Mob(mob) => Some(mob.mob.equipment.get(slot).clone()),
                        _ => None,
                    })
            else {
                return;
            };
            let mut random = world.context().random.clone();
            let outcome = crate::inventory::durability::hurt_and_break(
                &mut stack,
                amount,
                false,
                &mut random,
            );
            world.context().random = random;
            if outcome != crate::inventory::durability::Durability::Unchanged
                && let Some(EntityKind::Mob(mob)) = world
                    .context()
                    .entities
                    .get_mut(record)
                    .map(|entity| &mut entity.kind)
            {
                mob.mob.equipment.set(slot, stack);
            }
        }
    }
}

/// Whether `target` died of the hurt just applied (`!entity.isAlive()`).
fn target_died(
    world: &dyn BlockWorld,
    players: &dyn crate::entity::players::PlayerPort,
    target: EntityRef,
) -> bool {
    match target {
        EntityRef::Stored(id) => {
            world
                .context_ref()
                .entities
                .get(id)
                .is_some_and(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => mob.living.is_dead_or_dying(),
                    _ => false,
                })
        }
        EntityRef::Player(id) => players.living(id).is_some_and(|living| !living.alive),
    }
}

/// The type name of `target` (`minecraft:player` for a player).
fn victim_type_name(world: &dyn BlockWorld, target: EntityRef) -> String {
    match target {
        EntityRef::Player(_) => "minecraft:player".to_owned(),
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .and_then(|entity| crate::entity::types::type_name(entity.base.type_id))
            .unwrap_or("minecraft:unknown")
            .to_owned(),
    }
}

/// `AbstractArrow.onHitEntity` (B16): see the module documentation.
#[allow(
    clippy::too_many_lines,
    reason = "one hit resolution in vanilla order, with the kill trigger at its place"
)]
fn on_hit_entity(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    target: EntityRef,
) {
    let Some((base, projectile, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) length")]
    let pow = super::motion::length(base.motion) as f32;
    let spectral = matches!(projectile.kind, ProjectileKind::SpectralArrow(_));
    let weapon = arrow.weapon.clone();
    let (base_damage, pierce, crit) = (arrow.base_damage, arrow.pierce_level, arrow.crit);
    let (burning, silent) = (base.remaining_fire_ticks > 0, base.silent);
    let resolved = owner(world.as_dyn(), &*players, id);
    let source = projectile_source("minecraft:arrow", id, resolved);
    let mut damage = base_damage;
    if let Some(weapon) = &weapon {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) damage")]
        let value = weapon_value(world, "damage", weapon, id, target, &source, damage as f32);
        damage = f64::from(value);
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.ceil of a clamped double"
    )]
    let mut amount = (f64::from(pow) * damage).clamp(0.0, 2_147_483_647.0).ceil() as i32;
    if pierce > 0 {
        let Some((_, arrow)) = parts_mut(world, id) else {
            return;
        };
        if arrow.pierced.len() > usize::from(pierce.unsigned_abs()) {
            discard(world, id);
            return;
        }
        arrow.pierced.push(target.id());
    }
    if crit {
        let bonus = world.context().entity_random.next_int(amount / 2 + 2);
        amount = amount.saturating_add(bonus);
    }
    let fire_before = fire_ticks(world.as_dyn(), &*players, target);
    if burning {
        ignite(world, players, target, IGNITE_SECONDS);
    }
    // Read before the hurt, which removes a broken armor stand: it is a living entity too.
    let stand = matches!(target, EntityRef::Stored(record)
        if world.context_ref().entities.get(record).is_some_and(armor_stand::is_armor_stand));
    let living = target.is_player()
        || stand
        || matches!(target, EntityRef::Stored(record) if is_living_mob(world.as_dyn(), record));
    let victim_type = victim_type_name(world.as_dyn(), target);
    // `AbstractArrow.onHitEntity`: a living owner remembers the target before the hurt.
    if let Some(EntityRef::Player(owner)) = resolved {
        players.set_last_hurt_mob(world, owner, target);
    }
    #[allow(clippy::cast_precision_loss, reason = "vanilla's (float) damage")]
    let hurt = hurt_target(world, players, id, target, source.clone(), amount as f32);
    if hurt {
        if let EntityRef::Stored(record) = target
            && is_living_mob(world.as_dyn(), record)
        {
            if pierce <= 0 {
                add_arrow(world, record);
            }
            do_knockback(world, players, id, target, &source);
            post_attack_effects(world, players, weapon.as_ref(), target, &source);
            post_hurt_effects(world, players, id, target, spectral);
        }
        if let EntityRef::Player(victim) = target {
            if pierce <= 0 {
                players.apply(world, victim, PlayerChange::AddArrow);
            }
            do_knockback(world, players, id, target, &source);
            post_attack_effects(world, players, weapon.as_ref(), target, &source);
            post_hurt_effects(world, players, id, target, spectral);
            if let Some(EntityRef::Player(owner)) = resolved
                && !silent
                && owner != victim
            {
                world
                    .context()
                    .events
                    .entities
                    .push(EntityEvent::GameEventTo {
                        player: owner,
                        event: ARROW_HIT_PLAYER_EVENT,
                        value: 0.0,
                    });
            }
        }
        // `CriteriaTriggers.KILLED_BY_ARROW`: a player owner's arrow that killed a
        // living victim, accumulated over a piercing arrow's hits.
        if living && let Some(EntityRef::Player(owner)) = resolved {
            let died = target_died(world.as_dyn(), &*players, target)
                || (stand && !record_alive(world.as_dyn(), target.id()));
            let mut victims: Vec<crate::award::EntityFact> = Vec::new();
            let mut fire = false;
            if pierce > 0 {
                if died && let Some((_, arrow_state)) = parts_mut(world, id) {
                    arrow_state.killed_victims.push((target.id(), victim_type));
                }
                if let Some((_, _, arrow_state)) = parts(world.as_dyn(), id) {
                    victims = arrow_state
                        .killed_victims
                        .iter()
                        .map(|(_, entity_type)| crate::award::EntityFact::of(entity_type))
                        .collect();
                }
                fire = true;
            } else if died {
                victims.push(crate::award::EntityFact::of(&victim_type));
                fire = true;
            }
            if fire {
                let mut unique_types: Vec<&str> = victims
                    .iter()
                    .map(|victim| victim.entity_type.as_str())
                    .collect();
                unique_types.sort_unstable();
                unique_types.dedup();
                #[allow(clippy::cast_possible_truncation)]
                let unique = i32::try_from(unique_types.len()).unwrap_or(i32::MAX);
                world.context().award.trigger_facts(
                    owner,
                    crate::award::trigger::KILLED_BY_ARROW,
                    crate::award::TriggerFacts {
                        item: weapon.clone(),
                        tool: weapon.clone(),
                        victims,
                        unique_entity_types: Some(unique),
                        ..crate::award::TriggerFacts::default()
                    },
                );
            }
        }
        let sound = hit_sound(world.as_dyn(), id);
        let pitch = hit_pitch(world);
        play_sound(world, id, &sound, 1.0, pitch);
        if pierce <= 0 {
            discard(world, id);
        }
    } else {
        set_fire_ticks(world, players, target, fire_before);
        deflect(world, id, Deflection::reverse(REVERSE_POWER), None, false);
        let Some((base, _, arrow)) = parts(world.as_dyn(), id) else {
            return;
        };
        if length_squared(base.motion) < STOP_SPEED_SQUARED {
            if arrow.pickup == Pickup::Allowed {
                let (stack, pos) = (arrow.item.clone(), base.pos);
                spawn_at_location(world, stack, pos, 0.1);
            }
            discard(world, id);
        }
    }
}

/// `Entity.spawnAtLocation(stack, y_offset)`: an item at `pos` raised by `y_offset` with the
/// default motion and pickup delay.
pub(super) fn spawn_at_location(
    world: &mut dyn BlockWorld,
    stack: ItemStack,
    pos: Vec3,
    y_offset: f32,
) {
    let motion = default_motion(&mut world.context().entity_random);
    let spawn = SpawnSpec {
        pos: [pos.x, pos.y + f64::from(y_offset), pos.z],
        motion,
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    crate::entity::item::spawn(world, stack, &spawn);
}

/// `doPostHurtEffects` (B18): a tipped arrow's effects (`potion_contents` with
/// `potion_duration_scale`), a spectral arrow's Glowing for its `Duration`; the effect source
/// is the owner, else the arrow.
fn post_hurt_effects(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    victim: EntityRef,
    spectral: bool,
) {
    let Some((_, _, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    let effects = if spectral {
        vec![MobEffectInstance::new(
            effect_id("minecraft:glowing"),
            arrow.spectral_duration,
            0,
        )]
    } else {
        tipped_effects(&arrow.item)
    };
    if effects.is_empty() {
        return;
    }
    let source = Some(owner(world.as_dyn(), &*players, id).unwrap_or(EntityRef::Stored(id)));
    for effect in effects {
        match victim {
            EntityRef::Player(player) => {
                players.apply(world, player, PlayerChange::AddEffect { effect, source });
            }
            EntityRef::Stored(record) => {
                let _ = source;
                crate::entity::mob::living::with_living(world, record, |state, ctx| {
                    crate::living::effects::add_effect(state, ctx, effect);
                });
            }
        }
    }
}

/// The potion contents of a pickup stack (empty when it has none).
pub fn potion_contents(stack: &ItemStack) -> PotionContents {
    match stack.get(ComponentType::POTION_CONTENTS) {
        Some(ComponentValue::PotionContents(contents)) => (**contents).clone(),
        _ => PotionContents::default(),
    }
}

/// `PotionContents.forEachEffect(consumer, potion_duration_scale)` of a tipped arrow's stack:
/// the potion's effects then the custom ones, each with its duration scaled (`⌊d × scale⌋`, at
/// least 1; infinite and zero durations kept).
pub fn tipped_effects(stack: &ItemStack) -> Vec<MobEffectInstance> {
    let contents = potion_contents(stack);
    let scale = match stack.get(ComponentType::POTION_DURATION_SCALE) {
        Some(ComponentValue::Float(scale)) => *scale,
        _ => 1.0,
    };
    let mut out = Vec::new();
    if let Some(potion) = contents
        .potion
        .and_then(|p| u16::try_from(p.id()).ok())
        .and_then(plank_data::effects::potion)
    {
        for effect in potion.effects {
            out.push(MobEffectInstance {
                ambient: effect.ambient,
                visible: effect.visible,
                show_icon: effect.show_icon,
                ..MobEffectInstance::new(
                    u32::from(effect.effect),
                    effect.duration,
                    i32::from(effect.amplifier),
                )
            });
        }
    }
    for custom in &contents.custom_effects {
        out.push(instance_of(custom.effect.id(), &custom.details));
    }
    for instance in &mut out {
        instance.duration = scaled_duration(instance.duration, scale);
    }
    out
}

/// An item component's effect as a living instance.
fn instance_of(
    effect: u32,
    details: &plank_items::components::potion::EffectDetails,
) -> MobEffectInstance {
    MobEffectInstance {
        effect,
        duration: details.duration,
        amplifier: details.amplifier,
        ambient: details.ambient,
        visible: details.show_particles,
        show_icon: details.show_icon,
        // The copy constructor keeps only the details: no hidden chain.
        hidden: None,
    }
}

/// `MobEffectInstance.withScaledDuration(scale)`: `max(⌊d × scale⌋, 1)`, infinite (−1) and 0
/// kept.
pub fn scaled_duration(duration: i32, scale: f32) -> i32 {
    if duration == -1 || duration == 0 {
        return duration;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "Mth.floor of int × float"
    )]
    let scaled = (duration as f32 * scale).floor() as i32;
    scaled.max(1)
}

// =============================================================================================
// Tipped arrows (B18)
// =============================================================================================

/// `Arrow.tick`'s server part: an in-ground tipped arrow at `in_ground_time ≥ 600` puffs
/// (entity event 0) and its pickup stack becomes a plain arrow (which also clears the colour).
fn tipped_decay(world: &mut dyn BlockWorld, id: i32) {
    let Some((_, projectile, arrow)) = parts(world.as_dyn(), id) else {
        return;
    };
    if !matches!(projectile.kind, ProjectileKind::Arrow(_))
        || !arrow.in_ground
        || arrow.in_ground_time < TIPPED_DECAY_TICKS
        || potion_contents(&arrow.item) == PotionContents::default()
    {
        return;
    }
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: POTION_PUFF_EVENT,
        });
    if let Some((_, arrow)) = parts_mut(world, id) {
        arrow.item = ItemId::from_name("minecraft:arrow")
            .map_or(ItemStack::EMPTY, |item| ItemStack::of(item, 1));
    }
}

// =============================================================================================
// Pickup (B17)
// =============================================================================================

/// `AbstractArrow.playerTouch` (B17), from the player living tick's touch after items and
/// orbs (the application's `touch_projectiles`): in ground or no-physics, `shake ≤ 0`, the
/// pickup rule (`ALLOWED` adds the stack, `Inventory.add`; `CREATIVE_ONLY` only for infinite
/// materials, adding nothing; `DISALLOWED` never). A trident is touched only by its owner, or
/// by anyone when its owner is not in the level (`owner_present` tells whether a player or
/// record with that UUID is); a no-physics (returning) trident is also picked up by its owner
/// whatever its pickup rule. A pickup queues `take_item_entity` (count 1) and discards the
/// arrow (`remove_entities`), and returns the count (1).
pub fn player_touch(
    world: &mut dyn BlockWorld,
    arrow: i32,
    collector: &ArrowCollector,
    inventory: &mut dyn PickupTarget,
    owner_present: &dyn Fn(u128) -> bool,
) -> Option<i32> {
    let (_, projectile, state) = parts(world.as_dyn(), arrow)?;
    if !(state.in_ground || state.no_physics) || state.shake > 0 {
        return None;
    }
    let trident = matches!(projectile.kind, ProjectileKind::Trident(_));
    let owned = projectile.common.owner == Some(collector.uuid);
    if trident && !owned && projectile.common.owner.is_some_and(owner_present) {
        return None;
    }
    let (pickup, item, no_physics) = (state.pickup, state.item.clone(), state.no_physics);
    let picked = match pickup {
        Pickup::Disallowed => false,
        Pickup::Allowed => {
            let mut stack = item.clone();
            inventory.add_item(&mut stack)
        }
        Pickup::CreativeOnly => collector.infinite_materials,
    };
    let picked = picked
        || (trident && no_physics && owned && {
            let mut stack = item;
            inventory.add_item(&mut stack)
        });
    if !picked {
        return None;
    }
    world.context().events.entities.push(EntityEvent::TakeItem {
        item: arrow,
        collector: collector.entity_id,
        amount: 1,
    });
    discard(world, arrow);
    Some(1)
}

#[cfg(test)]
mod tests;
