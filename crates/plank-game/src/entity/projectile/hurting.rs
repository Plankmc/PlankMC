//! Small and large fireballs (M10b design B26; PJ §1.7): the hurting-projectile tick, the small
//! fireball's ignition and fire placement, the large fireball's explosion with the mob rules.
//!
//! # The hurting-projectile tick (`AbstractHurtingProjectile.tick`, `fly`)
//!
//! 1. `applyInertia`: `motion = (motion + unit(motion) × acceleration_power) × inertia`
//!    ([`super::motion::hurting_motion`]; fireballs 0.95f, 0.8f in water as the previous tick's
//!    fluid update left it; wind charges 1.0).
//! 2. The discard: vanilla discards when the owner is removed or the chunk at the block
//!    position is not loaded. `getOwner` never returns a removed entity (an `EntityReference`
//!    resolves a removed entity again by UUID and reads none), so only the unloaded chunk
//!    discards: a fireball whose owner left flies on (design B26 reads "owner removed" as a
//!    rule of its own; the source has no such branch in effect). In 26.4, next, a block Y
//!    more than 30 above the level maximum kills the projectile where it is
//!    (`killIfTooHigh`, step before the hit test): discarded, except a large fireball and a
//!    wither skull, which explode there, and a wind charge, which bursts there.
//! 3. `getHitResultOnMoveVector` with the collider clip including the world border and the
//!    strictly nearest entity ([`super::hit::hit_on_move_vector`]; `canHitEntity` with the
//!    previous tick's left-owner latch); the new position is the hit's location, else
//!    `pos + motion`.
//! 4. `rotateTowardsMovement(0.2)`, `setPos`, `applyEffectsFromBlocks`.
//! 5. `Projectile.tick`'s part (`base_tick`): `hasBeenShot`, the left-owner check, the
//!    entity base tick (the fluid update, burning, the out-of-world discard, the on-fire flag).
//! 6. Fireballs burn: `igniteForSeconds(1)` (20 fire ticks at least).
//! 7. With a hit and still alive, `hitTargetOrDeflectSelf` (`counts_as_hit`: no entity of
//!    M10b deflects a projectile; a block hit on air inside the world border is no hit; a
//!    border hit is a block hit, only arrows bounce off the border), then the kind's `onHit`.
//!
//! # Small fireballs (`SmallFireball`)
//!
//! An entity hit ignites the victim for 5 seconds, then hurts it with `fireball` 5 (direct
//! the fireball, causing the owner; `unattributed_fireball` without an owner, the fireball
//! both direct and causing); a refused hurt restores the victim's fire ticks. A block hit runs
//! the block's `onProjectileHit`, then puts fire on the hit face's neighbour when it is empty
//! (`BaseFireBlock.getState`, flags 3) while Paper's `isIncendiary` allows it: a mob's shot
//! stores `mob_griefing` when it is created, a summoned or loaded fireball has no stored value
//! and reads the rule now (vanilla), as a fireball without a mob owner always sets fire. Any
//! hit discards it.
//!
//! # Large fireballs (`LargeFireball`, `/summon` only in M10b)
//!
//! An entity hit hurts the victim with `fireball` 6. Any hit then explodes at the fireball's
//! position with radius `ExplosionPower` (Paper's `bukkitYield`, read from the same key), the
//! fire part from Paper's `isIncendiary` (stored at creation; a loaded or summoned fireball
//! reads the rule now) and the mob interaction from the rule now (`mob_explosion_drop_decay`;
//! KEEP without `mob_griefing`), M10's visuals; then the fireball is discarded. A fireball
//! whose owner resolves to a player explodes with a resolved `player_explosion` source
//! ([`explosion_source`]: direct the fireball, causing the player), so the explosion's victims
//! and the projectiles it redirects see the player.
//!
//! Paper's constructors store the fire permission: `LargeFireball`'s always, `SmallFireball`'s
//! mob one only (its other ones stay true). Plank stores it on the mob launch; a fireball
//! restored from NBT or made by `/summon` keeps no value and reads the rule at its hit.
//!
//! # Not modelled
//!
//! `EnchantmentHelper.doPostAttackEffects` after a hurt (no `post_attack` effect a fireball
//! triggers exists in M10b's scope), the `projectile_land` game event and the trail particles
//! (client-side).

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, GameMode, Vec3};

use super::deflect::{self, Deflection, Deflector};
use super::hit::{self, MoveHit};
use super::motion::{FIREBALL_INERTIA, FIREBALL_LIQUID_INERTIA, add, hurting_motion};
use super::shoot::rotate_towards_movement;
use super::{ProjectileKind, begin_tick, can_hit_entity, end_tick, get, get_mut, owner};
use crate::blocks::ProjectileFacts;
use crate::blocks::families::state::is_air;
use crate::entity::physics::{fluid, inside};
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::interaction::clip::{ColliderHit, view_vector};
use crate::living::damage::DamageSource;
use crate::world::explosion::{self, ExplosionDamage, ExplosionParams, ExplosionVisuals};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{BlockWorld, Direction, relative};

/// The damage of a small fireball's entity hit.
pub const SMALL_FIREBALL_DAMAGE: f32 = 5.0;
/// The seconds a small fireball sets its victim on fire for.
pub const SMALL_FIREBALL_FIRE_SECONDS: f32 = 5.0;
/// The damage of a large fireball's entity hit.
pub const LARGE_FIREBALL_DAMAGE: f32 = 6.0;
/// The fire ticks a burning hurting projectile keeps at least (`igniteForSeconds(1.0F)`).
pub const BURN_TICKS: i32 = 20;
/// `rotateTowardsMovement`'s speed for hurting projectiles.
const ROTATION_SPEED: f32 = 0.2;

/// One small or large fireball tick (`AbstractHurtingProjectile.tick` and the kind's
/// `onHit`); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return;
    };
    let (acceleration, large) = match &projectile.kind {
        ProjectileKind::SmallFireball(fireball) => (fireball.acceleration_power, false),
        ProjectileKind::LargeFireball(fireball) => (fireball.acceleration_power, true),
        _ => return,
    };
    let inertia = if entity.base.physics.in_water {
        FIREBALL_LIQUID_INERTIA
    } else {
        FIREBALL_INERTIA
    };
    let found = match fly(world, players, id, acceleration, inertia, true, never) {
        Flight::Hit(found) => found,
        // 26.4 `LargeFireball.killFromHeight` explodes where it is; a small fireball is
        // simply discarded (`AbstractHurtingProjectile.killFromHeight`).
        Flight::TooHigh => {
            if large {
                large_explode(world, players, id);
            }
            remove_entity(world, id, RemovalReason::Discarded);
            return;
        }
        Flight::Gone | Flight::Miss => return,
    };
    if !alive(world.as_dyn(), id) || !counts_as_hit(world.as_dyn(), &found) {
        return;
    }
    // M11c2 BR: a breeze deflects the projectile instead of being hurt.
    if let MoveHit::Entity(entity) = &found
        && crate::entity::mob::kinds::breeze::deflection(world, entity.entity, id)
    {
        return;
    }
    if large {
        large_on_hit(world, players, id, &found);
    } else {
        small_on_hit(world, players, id, &found);
    }
}

/// `SmallFireball.onHit`: the entity or block reaction, then the discard.
fn small_on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    match hit {
        MoveHit::Entity(entity) => {
            redirect_if_redirectable(world, &*players, id, entity.entity);
            let owner = owner(world.as_dyn(), &*players, id);
            let source = fireball_source(id, owner);
            if let EntityRef::Player(player) = entity.entity {
                let before = players.living(player).map(|living| living.fire_ticks);
                players.apply(
                    world,
                    player,
                    PlayerChange::Ignite {
                        seconds: SMALL_FIREBALL_FIRE_SECONDS,
                    },
                );
                let hurt = hurt_entity(
                    world,
                    players,
                    id,
                    entity.entity,
                    source,
                    SMALL_FIREBALL_DAMAGE,
                );
                if !hurt && let Some(ticks) = before {
                    players.apply(world, player, PlayerChange::SetFireTicks(ticks));
                }
            } else {
                // A record's hurt never succeeds (TNT, falling blocks, redirectable
                // projectiles), so its ignition is undone at once.
                hurt_entity(
                    world,
                    players,
                    id,
                    entity.entity,
                    source,
                    SMALL_FIREBALL_DAMAGE,
                );
            }
        }
        MoveHit::Block(block) => {
            hit_block(world, &*players, id, block);
            let pos = relative(block.hit.pos, block.hit.face);
            // Paper's `isIncendiary` stored at creation, else vanilla's rule read now: a
            // mob's fireball sets fire only while `mob_griefing` is on.
            let griefing = incendiary(world.as_dyn(), id).unwrap_or_else(|| {
                let owner_is_mob = matches!(
                    owner(world.as_dyn(), &*players, id),
                    Some(EntityRef::Stored(owner)) if world.context_ref().entities.get(owner)
                        .is_some_and(|entity| matches!(entity.kind, EntityKind::Mob(_)))
                );
                !owner_is_mob || world.context_ref().rules.mob_griefing
            });
            if griefing && world.is_loaded(pos) && is_air(world.state(pos)) {
                let fire = crate::fire::place::get_state(world.as_dyn(), pos);
                world.set_block_default(pos, fire, UpdateFlags::ALL);
            }
        }
    }
    land_event(world, id, hit);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `Projectile.onHit`'s `projectile_land`: at the hit location for an entity, at the block
/// centre for a block, with the projectile as the source and the block's state for a block.
fn land_event(world: &mut dyn BlockWorld, id: i32, hit: &MoveHit) {
    let context = GameEventContext::of(EntityRef::Stored(id));
    match hit {
        MoveHit::Entity(entity) => {
            world.post_game_event(GameEvent::PROJECTILE_LAND, entity.location, &context);
        }
        MoveHit::Block(block) => {
            let state = world.state(block.hit.pos);
            world.post_game_event(
                GameEvent::PROJECTILE_LAND,
                block_center(block.hit.pos),
                &context.with_state(state),
            );
        }
    }
}

/// `LargeFireball.onHit`: the entity or block reaction, the explosion, the discard.
fn large_on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    let owner = owner(world.as_dyn(), &*players, id);
    match hit {
        MoveHit::Entity(entity) => {
            redirect_if_redirectable(world, &*players, id, entity.entity);
            let source = fireball_source(id, owner);
            hurt_entity(
                world,
                players,
                id,
                entity.entity,
                source,
                LARGE_FIREBALL_DAMAGE,
            );
        }
        MoveHit::Block(block) => hit_block(world, &*players, id, block),
    }
    land_event(world, id, hit);
    large_explode(world, players, id);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `LargeFireball.explode`: the explosion at the fireball's position with radius
/// `ExplosionPower`, fire while `mob_griefing` is on (the mob interaction), its owner naming
/// the source. Shared by a hit and by 26.4's `killFromHeight`.
fn large_explode(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    let owner = owner(world.as_dyn(), players, id);
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let power = match &entity.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::LargeFireball(fireball) => fireball.explosion_power,
            _ => 1,
        },
        _ => 1,
    };
    let center = entity.base.pos;
    let rules = world.context_ref().rules;
    // Paper's `isIncendiary` decides the fire part, the rule now the block interaction.
    let fire = incendiary(world.as_dyn(), id).unwrap_or(rules.mob_griefing);
    let interaction = explosion::mob_interaction(&rules);
    explosion::explode(
        world,
        ExplosionParams {
            center,
            radius: f32::from(power),
            fire,
            interaction,
            source: Some(EntityRef::Stored(id)),
            damage_source: explosion_source(id, owner),
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: owner,
        },
    );
}

/// Paper's `isIncendiary` of fireball `id` when its creating constructor stored it; `None`
/// for a loaded or summoned fireball, whose hit reads the rule like vanilla.
fn incendiary(world: &dyn BlockWorld, id: i32) -> Option<bool> {
    match world
        .context_ref()
        .entities
        .get(id)
        .map(|entity| &entity.kind)
    {
        Some(EntityKind::Projectile(projectile)) => match &projectile.kind {
            ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball) => {
                fireball.is_incendiary
            }
            _ => None,
        },
        _ => None,
    }
}

/// One dragon fireball tick (`DragonFireball`'s `AbstractHurtingProjectile.tick` and `onHit`).
pub fn dragon_fireball_tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return;
    };
    let ProjectileKind::DragonFireball(fireball) = &projectile.kind else {
        return;
    };
    let acceleration = fireball.acceleration_power;
    let inertia = if entity.base.physics.in_water {
        FIREBALL_LIQUID_INERTIA
    } else {
        FIREBALL_INERTIA
    };
    // `DragonFireball.shouldBurn` is false: it is never set on fire.
    let found = match fly(world, players, id, acceleration, inertia, false, never) {
        Flight::Hit(found) => found,
        // 26.4: above the limit a dragon fireball is discarded where it is (no override of
        // `killFromHeight`, no cloud).
        Flight::TooHigh => {
            remove_entity(world, id, RemovalReason::Discarded);
            return;
        }
        Flight::Gone | Flight::Miss => return,
    };
    if !alive(world.as_dyn(), id) || !counts_as_hit(world.as_dyn(), &found) {
        return;
    }
    if let MoveHit::Entity(entity) = &found
        && crate::entity::mob::kinds::breeze::deflection(world, entity.entity, id)
    {
        return;
    }
    dragon_on_hit(world, players, id, &found);
}

/// `DragonFireball.onHit`: the block reaction and the landing event, then the breath cloud
/// (26.3: unless it hit its owner, and the shot goes on; 26.4 leaves it on any hit). The
/// cloud is centred on the first living entity within four blocks when there is one, and the
/// level event 2006 shows its burst.
fn dragon_on_hit(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, hit: &MoveHit) {
    use crate::entity::index::IndexEntry;
    use crate::entity::static_entity::StaticKind;
    match hit {
        // `Projectile.onHit`'s entity part: the redirect, then `onHitEntity` (which
        // `DragonFireball` does not override).
        MoveHit::Entity(entity) => redirect_if_redirectable(world, &*players, id, entity.entity),
        MoveHit::Block(block) => hit_block(world, &*players, id, block),
    }
    land_event(world, id, hit);
    // 26.3 skips the cloud when the hit is the fireball's owner (the shot goes on); 26.4
    // removed that check, so the cloud is left on any hit.
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4
        && let MoveHit::Entity(entity) = hit
        && owner(world.as_dyn(), &*players, id) == Some(entity.entity)
    {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let center = entity.base.pos;
    let block = entity.base.block_pos();
    let silent = entity.base.silent;
    let mut area = entity.bounding_box();
    // `AABB.inflate(4.0, 2.0, 4.0)`: the min side grows outward too.
    area[0] -= 4.0;
    area[1] -= 2.0;
    area[2] -= 4.0;
    area[3] += 4.0;
    area[4] += 2.0;
    area[5] += 4.0;
    let owner_uuid = get(world.as_dyn(), id).and_then(|projectile| projectile.common.owner);
    // `getEntitiesOfClass(LivingEntity.class, box)` with `EntitySelector.NO_SPECTATORS`:
    // the first living entity within four blocks moves the cloud to it. Armor stands are
    // living entities here, and nothing filters on alive, so a dying mob counts too.
    let mut pos = center;
    let mut found = false;
    world.context_ref().entities.query_each_of(
        &area,
        |_, _| true,
        |entry, record| {
            if found {
                return;
            }
            let feet = match (entry, record) {
                (IndexEntry::Player(player_id), _) => players
                    .living(player_id)
                    .filter(|living| !living.spectator)
                    .map(|living| living.feet),
                (IndexEntry::Entity(_), Some(entity)) => match &entity.kind {
                    crate::entity::EntityKind::Mob(_) => Some(entity.base.pos),
                    crate::entity::EntityKind::Static(stored)
                        if stored.kind() == Some(StaticKind::ArmorStand) =>
                    {
                        Some(entity.base.pos)
                    }
                    _ => None,
                },
                _ => None,
            };
            if let Some(feet) = feet
                && feet.distance_squared(center) < 16.0
            {
                pos = feet;
                found = true;
            }
        },
    );
    // `levelEvent(2006, blockPosition(), isSilent ? -1 : 1)` before the cloud is added.
    world
        .context()
        .events
        .entities
        .push(crate::entity::events::EntityEvent::LevelEvent {
            event: 2006,
            pos: block,
            data: if silent { -1 } else { 1 },
        });
    crate::entity::cloud::spawn_dragon_breath(
        world,
        pos,
        owner_uuid,
        3.0,
        600,
        (7.0 - 3.0) / 600.0,
        crate::entity::cloud::BreathEffect {
            amplifier: 1,
            duration: 1,
        },
    );
    remove_entity(world, id, RemovalReason::Discarded);
}

/// The damage source of a large fireball's explosion: `player_explosion` (direct the
/// fireball, causing the player) when the owner is a player (`Explosion.getIndirectSourceEntity`
/// of a projectile is its living owner); `None` otherwise (the explosion's own `explosion`).
pub fn explosion_source(id: i32, owner: Option<EntityRef>) -> Option<DamageSource> {
    match owner {
        Some(player @ EntityRef::Player(_)) => Some(DamageSource {
            kind: "minecraft:player_explosion".to_owned(),
            direct: Some(EntityRef::Stored(id)),
            causing: Some(player),
            position: None,
        }),
        _ => None,
    }
}

/// A mob's fireball (M11c1 NF): `new SmallFireball(level, mob, direction)` (`name`
/// `minecraft:small_fireball`) or `new LargeFireball(level, mob, direction, power)`
/// (`minecraft:fireball`), moved to `pos`, with Paper's `projectile.launch` hook then
/// `addFreshEntity`. The fireball is created at the mob (its UUID from the entity random, the
/// mob's yaw and pitch) and its motion is `direction` normalized times the acceleration power.
/// Its id, `None` when the hook cancelled it.
pub fn launch_from_mob(
    cx: &mut crate::entity::mob::MobCtx<'_>,
    name: &'static str,
    pos: Vec3,
    direction: Vec3,
    explosion_power: i8,
) -> Option<i32> {
    let (owner, mob_pos, yaw, pitch) = {
        let base = cx.base();
        (base.uuid, base.pos, base.yaw, base.pitch)
    };
    // Paper's `isIncendiary` constructors read the rule when the fireball is created.
    let mob_griefing = cx.world.context_ref().rules.mob_griefing;
    let mut entity = crate::interaction::shoot::fresh_projectile(cx.world, name, mob_pos, owner)?;
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = pitch;
    entity.base.old_pitch = pitch;
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    let mut acceleration = super::DEFAULT_ACCELERATION_POWER;
    if let EntityKind::Projectile(projectile) = &mut entity.kind {
        match &mut projectile.kind {
            ProjectileKind::SmallFireball(fireball) => {
                acceleration = fireball.acceleration_power;
                // `SmallFireball(Level, LivingEntity mob, Vec3)`: a mob's shot stores it.
                fireball.is_incendiary = Some(mob_griefing);
            }
            ProjectileKind::LargeFireball(fireball) => {
                acceleration = fireball.acceleration_power;
                fireball.explosion_power = explosion_power;
                fireball.is_incendiary = Some(mob_griefing);
            }
            _ => {}
        }
    }
    entity.base.motion = super::motion::scale(super::motion::normalize(direction), acceleration);
    entity.base.needs_sync = true;
    let id = entity.base.id;
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    let launch = crate::hooks::ProjectileLaunch {
        projectile: id,
        projectile_type: name,
        shooter: Some(EntityRef::Stored(cx.id)),
    };
    if matches!(
        hooks.ask(|hooks| hooks.projectile_launch(scope, &launch)),
        crate::hooks::Decision::Cancel
    ) {
        return None;
    }
    Some(crate::entity::add_fresh_entity(cx.world, entity))
}

/// `damageSources().fireball(fireball, owner)`: `fireball` (direct the fireball, causing the
/// owner), or `unattributed_fireball` with the fireball as both without an owner.
pub fn fireball_source(id: i32, owner: Option<EntityRef>) -> DamageSource {
    let fireball = Some(EntityRef::Stored(id));
    match owner {
        Some(owner) => DamageSource {
            kind: "minecraft:fireball".to_owned(),
            direct: fireball,
            causing: Some(owner),
            position: None,
        },
        None => DamageSource {
            kind: "minecraft:unattributed_fireball".to_owned(),
            direct: fireball,
            causing: fireball,
            position: None,
        },
    }
}

// =============================================================================================
// Shared by the hurting projectiles and fireworks (PH)
// =============================================================================================

/// What a projectile's flight step found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Flight {
    /// The projectile left the level during the step.
    Gone,
    /// Nothing was hit.
    Miss,
    /// The hit found on the way.
    Hit(MoveHit),
    /// 26.4 only: the projectile's block Y is more than 30 above the level maximum
    /// (`killIfTooHigh` fired before the hit test; the caller runs its kind's
    /// `killFromHeight` and discards it).
    TooHigh,
}

impl Flight {
    /// A step that found `found`.
    pub(super) const fn of(found: Option<MoveHit>) -> Self {
        match found {
            Some(hit) => Self::Hit(hit),
            None => Self::Miss,
        }
    }
}

/// The hurting-projectile flight of record `id` (steps 1–6 of the module documentation):
/// [`Flight::Gone`] when the projectile left the level (discarded in an unloaded chunk, or
/// removed by its base tick), else the hit found on the way. `burns`: fireballs
/// ignite themselves; `refused` is the kind's extra `canHitEntity` refusal (wind charges).
pub(super) fn fly(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    acceleration: f64,
    inertia: f32,
    burns: bool,
    refused: fn(&dyn BlockWorld, EntityRef) -> bool,
) -> Flight {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return Flight::Gone;
    };
    // `AbstractHurtingProjectile.applyInertia`: in water the official code also emits four
    // BUBBLE particles at `pos − motion × 0.25` with the motion as their velocity (inline in
    // 26.3, `Projectile.addBubbleParticles` in 26.4), but `Level.addParticle` is empty on a
    // server (the client draws them): nothing is sent.
    entity.base.motion = hurting_motion(entity.base.motion, acceleration, inertia);
    let (pos, motion, block) = (entity.base.pos, entity.base.motion, entity.base.block_pos());
    let bounding_box = hurting_box(entity);
    let margin = hit::margin(entity.base.tick_count);
    if !world.is_loaded(block) {
        remove_entity(world, id, RemovalReason::Discarded);
        return Flight::Gone;
    }
    // 26.4 `killIfTooHigh`, between the unloaded-chunk discard and the hit test: a block Y
    // above `getMaxY() + 30` kills the projectile where it is.
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && block.y > world.min_y() + world.height() - 1 + super::wind_charge::ABOVE_LIMIT
    {
        return Flight::TooHigh;
    }
    let found = {
        let level = world.as_dyn();
        let port: &dyn PlayerPort = &*players;
        let predicate =
            |target: EntityRef| can_hit_entity(level, port, id, target) && !refused(level, target);
        hit::hit_on_move_vector(level, pos, motion, &bounding_box, margin, &predicate)
    };
    let to = found.map_or_else(|| add(pos, motion), |hit| hit.location());
    let Some(entity) = world.context().entities.get_mut(id) else {
        return Flight::Gone;
    };
    rotate_towards_movement(&mut entity.base, ROTATION_SPEED);
    entity.base.pos = to;
    world.context().entities.moved(id);
    inside::apply_recorded_effects(world, id);
    if !alive(world.as_dyn(), id) {
        return Flight::Gone;
    }
    base_tick(world, &*players, id);
    if !alive(world.as_dyn(), id) {
        return Flight::Gone;
    }
    if burns && let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.remaining_fire_ticks = entity.base.remaining_fire_ticks.max(BURN_TICKS);
    }
    Flight::of(found)
}

/// No extra refusal (fireballs).
fn never(_: &dyn BlockWorld, _: EntityRef) -> bool {
    false
}

/// The box a hurting projectile sweeps with: its own, except a wind charge's
/// (`AbstractWindCharge.makeBoundingBox`: 0.15 lower).
pub(super) fn hurting_box(entity: &Entity) -> Aabb {
    let mut bounds = entity.bounding_box();
    if let EntityKind::Projectile(projectile) = &entity.kind
        && matches!(projectile.kind, ProjectileKind::WindCharge(_))
    {
        let offset = f64::from(super::wind_charge::BOX_OFFSET);
        bounds[1] -= offset;
        bounds[4] -= offset;
    }
    bounds
}

/// `Projectile.tick`'s part around the entity base tick for record `id`: `hasBeenShot` and the
/// left-owner check ([`begin_tick`]), the fluid update, burning, the out-of-world discard and
/// the on-fire flag ([`inside::base_tick_stored`]), then [`end_tick`].
pub(super) fn base_tick(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    begin_tick(world, players, id);
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    if alive(world.as_dyn(), id) {
        inside::base_tick_stored(world, id, heights.lava > 0.0);
    }
    end_tick(world, id);
}

/// Whether record `id` is still in the level.
pub(super) fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// The filters of `hitTargetOrDeflectSelf` before `onHit` for a projectile that does not
/// bounce off the world border: an entity hit always counts (no entity of M10b has a
/// deflection: breezes are M11); a block hit counts unless the hit block is air (a border hit
/// always counts).
pub(super) fn counts_as_hit(world: &dyn BlockWorld, hit: &MoveHit) -> bool {
    match hit {
        MoveHit::Entity(_) => true,
        MoveHit::Block(block) => block.world_border || !is_air(world.state(block.hit.pos)),
    }
}

/// `Projectile.onHitBlock`: the hit block's `onProjectileHit` with the projectile's facts.
pub(super) fn hit_block(
    world: &mut dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    hit: &ColliderHit,
) {
    let state = world.state(hit.hit.pos);
    let Some(facts) = projectile_facts(world.as_dyn(), players, id, hit.hit.pos) else {
        return;
    };
    super::block_hit(world, state, &hit.hit, &facts);
}

/// What a block's `onProjectileHit` reads about projectile `id` hitting `pos`.
/// `mayInteract` is given no spawn protection and `mayBreak` the default game mode survival:
/// the entity phase knows neither (the application's settings; PC's seam).
pub(super) fn projectile_facts(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    pos: BlockPos,
) -> Option<ProjectileFacts> {
    let entity = world.context_ref().entities.get(id)?;
    let EntityKind::Projectile(projectile) = &entity.kind else {
        return None;
    };
    let owner = owner(world, players, id);
    let fire_immune = u16::try_from(entity.base.type_id)
        .ok()
        .and_then(plank_data::entities::entity_type)
        .is_some_and(|t| t.fire_immune);
    Some(ProjectileFacts {
        id,
        type_id: entity.base.type_id,
        owner,
        owner_is_player: matches!(owner, Some(EntityRef::Player(_))),
        burning: entity.base.remaining_fire_ticks > 0 && !fire_immune,
        speed: super::motion::length(entity.base.motion),
        may_interact: super::may_interact(world, owner, None, pos),
        may_break: super::may_break(world, players, id, GameMode::Survival, pos),
        is_arrow: projectile.kind.is_arrow(),
    })
}

/// `hurtServer` of the entity a hurting projectile or a firework hit: a player through the
/// port with the projectile's knockback direction ([`super::hurt_knockback`]: minus the
/// lateral motion; fireworks the source's default); a record never takes the hurt (TNT,
/// redirectable projectiles), a falling block only marks its motion for a sync (`markHurt`).
/// Returns whether the hurt went through.
pub(super) fn hurt_entity(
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
                .and_then(super::hurt_knockback)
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
        EntityRef::Stored(other) => {
            if let Some(entity) = world.context().entities.get_mut(other)
                && matches!(entity.kind, EntityKind::FallingBlock(_))
                && !entity.base.invulnerable
            {
                entity.base.sync_velocity = true;
            }
            // `hurtOrSimulate`: a mob takes the living pipeline (a ghast hit by a fireball a
            // player returned dies), the other records their own rules.
            let is_mob = matches!(
                world.context_ref().entities.get(other).map(|e| &e.kind),
                Some(EntityKind::Mob(_))
            );
            is_mob && inside::hurt_stored(world, other, &source, amount)
        }
    }
}

/// `Projectile.onHit`'s redirect: a hit entity in `#redirectable_projectile` (large fireballs,
/// wind charges) is deflected with `AIM_DEFLECT` along the look of projectile `id`'s owner
/// (its motion is untouched without a resolved owner) as an attack, and takes `id`'s owner
/// (its stored UUID, resolved or not).
pub(super) fn redirect_if_redirectable(
    world: &mut dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    target: EntityRef,
) {
    let EntityRef::Stored(target) = target else {
        return;
    };
    if !get(world.as_dyn(), target).is_some_and(|p| p.kind.is_redirectable()) {
        return;
    }
    let owner_uuid = get(world.as_dyn(), id).and_then(|p| p.common.owner);
    let deflector = owner(world.as_dyn(), players, id)
        .and_then(|owner| deflector_of(world.as_dyn(), players, owner));
    if deflect::deflect(world, target, Deflection::Aim, deflector.as_ref(), true)
        && let Some(projectile) = get_mut(world, target)
    {
        projectile.common.owner = owner_uuid;
    }
}

/// What a deflection reads about `entity`: a player from the port (its look from yaw and
/// pitch, its motion), a record from the store.
pub(super) fn deflector_of(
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

/// `Vec3.atLowerCornerOf(direction.getUnitVec3i())`: a face's unit normal.
pub(super) fn face_normal(face: Direction) -> Vec3 {
    let step = relative(BlockPos::new(0, 0, 0), face);
    Vec3::new(f64::from(step.x), f64::from(step.y), f64::from(step.z))
}

#[cfg(test)]
pub(super) mod tests;
