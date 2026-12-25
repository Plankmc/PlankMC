//! Snowballs, eggs and experience bottles (M10b design B20, B23; PJ §1.8), and the throwable
//! tick every thrown item shares (ender pearls and potions use it too: [`super::pearl`],
//! [`super::potion`]).
//!
//! # The throwable tick (`ThrowableProjectile.tick`)
//!
//! 1. Gravity (snowballs, eggs and pearls 0.03, potions 0.05, experience bottles 0.07; none
//!    with `NoGravity`), then the drag (0.99f; 0.8f when last tick's fluid update left the
//!    projectile in water): [`super::motion::throwable_step`].
//! 2. The hit test along the new motion ([`super::hit::hit_on_move_vector`] with the
//!    tick-count margin and [`super::can_hit_entity`]); the projectile moves to the hit point,
//!    or by its motion.
//! 3. The rotation lerp ([`super::shoot::update_rotation`]) and the block contact pass over the
//!    tick's path.
//! 4. `Projectile.tick` ([`super::begin_tick`]: has-been-shot, the left-owner latch), the entity
//!    base tick (the fluid update, burning, the discard below the level), [`super::end_tick`].
//! 5. A hit while still in the level: `hitTargetOrDeflectSelf` (`hit_target`). No entity
//!    Plank simulates deflects a thrown item (breezes are M11); a block hit whose block is
//!    air by now does nothing (the projectile flies on next tick); otherwise `onHit`: an
//!    entity hit first redirects a redirectable projectile (`AIM_DEFLECT` along the thrower's
//!    look, the thrower its new owner) and runs the kind's entity hit (the snowball's, egg's
//!    and pearl's `thrown` hurt of 0, refused by players: M10 D23); a block hit runs the
//!    block's `on_projectile_hit` (B38). The kind's own reaction follows.
//!
//! # The kinds
//!
//! * Snowballs and eggs (B20): entity event 3, then the discard. Before that an egg hatches
//!   (`egg_hatch`, M11a design §5 CC): it draws `nextInt(8)` (hatching on 0) and always
//!   `nextInt(32)` (four chicks on 0, else one; none when not hatching); a player's egg asks
//!   Paper's `player.egg_throw` hook, which may change the hatching, the count and the type.
//!   Each chick is created (its constructor draws), made a baby, placed at the egg with the
//!   egg's yaw and pitch 0, given the egg's chicken variant (`egg` temperate, `brown_egg`
//!   warm, `blue_egg` cold), moved out of blocks (`fudgePositionAfterSizeChange` from a zero
//!   size: the first chick that does not fit ends the hatching) and added with spawn reason
//!   `EGG` (the `entity.spawn` hook). Paper's `ThrownEggHatchEvent` has no hook.
//! * Experience bottles (B23): `3 + nextInt(5) + nextInt(5)` experience, level event 2002
//!   (data −13083194) and 1053 (unless silent), the discard, then the orbs
//!   ([`crate::entity::orb::award_with_direction`]: along the hit face's normal, or against the
//!   bottle's motion for an entity hit). Paper awards the orbs before its two level events in
//!   code but pairs new entities with their viewers later, so their `add_entity` follows (X1
//!   S11 saw it for clouds); Plank spawns them last.
//!
//! Draws use the entity random (B7). Not modelled: the first tick's bubble-column push
//! (`handleFirstTickBubbleColumn`) and the projectile-land game events.

use plank_types::{BlockPos, GameMode, Vec3};

use super::deflect::{self, Deflection, Deflector};
use super::hit::{self, MoveHit};
use super::motion::{EXPERIENCE_BOTTLE_GRAVITY, THROWABLE_GRAVITY, add, length, scale};
use super::shoot::update_rotation;
use super::{ProjectileKind, begin_tick, can_hit_entity, end_tick, get, owner};
use crate::blocks::ProjectileFacts;
use crate::entity::events::EntityEvent;
use crate::entity::physics::{fluid, inside};
use crate::entity::players::{HitKnockback, PlayerHit, PlayerPort};
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::hooks::{EggThrow, PlayerRef, SpawnReason};
use crate::interaction::clip::view_vector;
use crate::living::damage::DamageSource;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::WorldEvent;

/// Entity event 3 (`EntityEvent.DEATH`): the snowball's and egg's break particles.
pub const BREAK_EVENT: i8 = 3;
/// Level event 2002 (`PARTICLES_SPELL_POTION_SPLASH`).
pub const SPLASH_EVENT: i32 = 2002;
/// Level event 1053 (`SOUND_SPELL_POTION_SPLASH`).
pub const SPLASH_SOUND_EVENT: i32 = 1053;
/// The colour of an experience bottle's splash (`PotionContents.BASE_POTION_COLOR`).
pub const BOTTLE_COLOR: i32 = -13_083_194;

/// One snowball, egg or experience bottle tick (`ThrowableProjectile.tick` and the kind's
/// `onHit`); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(kind) = kind_of(world.as_dyn(), id) else {
        return;
    };
    let gravity = match kind {
        Thrown::Bottle => EXPERIENCE_BOTTLE_GRAVITY,
        Thrown::Snowball | Thrown::IceBall | Thrown::Egg => THROWABLE_GRAVITY,
    };
    let Some(hit) = flight(world, players, id, gravity) else {
        return;
    };
    let thrown_damage = !matches!(kind, Thrown::Bottle);
    if !hit_target(world, players, id, &hit, thrown_damage) {
        return;
    }
    // The kinds' `onHit` calls `super.onHit` first: the landing post goes out between
    // the hit reaction above and each kind's own hit aftermath below.
    super::hurting::land_event(world, id, &hit);
    match kind {
        Thrown::Snowball => break_and_discard(world, id),
        Thrown::IceBall => ice_ball_hit(world, id, &hit),
        Thrown::Egg => {
            egg_hatch(world, players, id);
            break_and_discard(world, id);
        }
        Thrown::Bottle => bottle_hit(world, id, &hit),
    }
}

/// `ThrownEgg.onHit`'s hatching for egg `id` (see the module documentation).
fn egg_hatch(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let random = &mut world.context().entity_random;
    let mut hatching = random.next_int(8) == 0;
    let mut count = if random.next_int(32) == 0 { 4 } else { 1 };
    if !hatching {
        count = 0;
    }
    let Some(egg) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, yaw) = (egg.base.pos, egg.base.yaw);
    let variant = match &egg.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::Egg(thrown) => {
                crate::entity::mob::kinds::chicken::variant_of_egg(thrown.stack.item())
            }
            _ => None,
        },
        _ => None,
    };
    let mut entity_type = "minecraft:chicken";
    if let Some(EntityRef::Player(player)) = owner(world.as_dyn(), players, id) {
        let event = EggThrow {
            player: PlayerRef {
                entity_id: player,
                uuid: players.living(player).map_or(0, |living| living.uuid),
            },
            egg: id,
            hatching,
            count,
            entity_type,
        };
        let context = world.context_ref();
        let decision = context
            .hooks
            .ask(|hooks| hooks.egg_throw(context.hook_scope(), &event));
        if let Some(change) = decision.modification() {
            hatching = change.hatching;
            count = if hatching { change.count } else { 0 };
            entity_type = change.entity_type;
        }
    }
    let Some(type_id) = crate::entity::types::type_id(entity_type).filter(|&type_id| {
        crate::entity::types::info(type_id)
            .is_some_and(|info| info.category != plank_data::entities::MobCategory::Misc)
    }) else {
        return;
    };
    for _ in 0..count {
        let mut chick = crate::entity::mob::spawn::create(world, type_id, pos);
        if let EntityKind::Mob(mob) = &mut chick.kind
            && let Some(zombie) = mob.species.zombie_mut()
        {
            zombie.baby = true;
        }
        crate::entity::mob::breeding::set_age_of(
            &mut chick,
            crate::entity::mob::breeding::BABY_START_AGE,
        );
        if let EntityKind::Mob(mob) = &mut chick.kind {
            if let (Some(variant), crate::entity::mob::species::Species::Chicken(data)) =
                (variant, &mut mob.species)
            {
                data.variant = variant;
            }
            let (width, height, _) = crate::entity::mob::scaled_dimensions(
                type_id,
                &mob.species,
                mob.is_baby(),
                crate::entity::mob::scale_of(mob),
            );
            chick.base.width = width;
            chick.base.height = height;
        }
        crate::entity::mob::spawn::sync_data(&mut chick);
        chick.base.pos = pos;
        chick.base.old_pos = pos;
        chick.base.yaw = yaw;
        chick.base.old_yaw = yaw;
        chick.base.pitch = 0.0;
        if !fudge_from_zero_size(world.as_dyn(), &mut chick) {
            break;
        }
        crate::entity::mob::spawn::add_mob(world, chick, SpawnReason::Egg);
    }
}

/// `fudgePositionAfterSizeChange(ZERO_SIZED_DIMENSIONS)`: moves `entity` to the free position
/// nearest its feet within its own size; failing that (a box with width and height), the free
/// position at its feet' height within its width with a flat box. Whether one was found.
fn fudge_from_zero_size(world: &dyn BlockWorld, entity: &mut crate::entity::Entity) -> bool {
    use crate::entity::physics::collide::find_free_position;
    use crate::entity::physics::shapes::CollisionContext;
    let base = &entity.base;
    let (width, height) = (f64::from(base.width), f64::from(base.height));
    let centre = base.pos;
    let width_delta = f64::from(base.width.max(0.0)) + 1.0e-6;
    let height_delta = f64::from(base.height.max(0.0)) + 1.0e-6;
    let context = CollisionContext::of_entity(EntityRef::Stored(base.id), base, false);
    // The free place nearest the feet for a body `body_height` tall whose middle stays within
    // `reach` of them vertically.
    let search = |reach: f64, body_height: f64| {
        let allowed = [
            centre.x - width_delta / 2.0,
            centre.y - reach / 2.0,
            centre.z - width_delta / 2.0,
            centre.x + width_delta / 2.0,
            centre.y + reach / 2.0,
            centre.z + width_delta / 2.0,
        ];
        find_free_position(
            world,
            &context,
            &allowed,
            centre,
            [width, body_height, width],
        )
    };
    // The whole box first; the flat one only for a body that has both extents.
    let place = if let Some(free) = search(height_delta, height) {
        Vec3::new(free.x, free.y - height / 2.0, free.z)
    } else {
        if !(width > 0.0 && height > 0.0) {
            return false;
        }
        let Some(free) = search(1.0e-6, 0.0) else {
            return false;
        };
        Vec3::new(free.x, free.y + 1.0e-6, free.z)
    };
    entity.base.pos = place;
    true
}

/// The kinds this module ticks.
#[derive(Clone, Copy)]
enum Thrown {
    Snowball,
    IceBall,
    Egg,
    Bottle,
}

fn kind_of(world: &dyn BlockWorld, id: i32) -> Option<Thrown> {
    match get(world, id)?.kind {
        ProjectileKind::Snowball(_) => Some(Thrown::Snowball),
        ProjectileKind::IceBall(_) => Some(Thrown::IceBall),
        ProjectileKind::Egg(_) => Some(Thrown::Egg),
        ProjectileKind::ExperienceBottle(_) => Some(Thrown::Bottle),
        _ => None,
    }
}

/// Steps 1–4 of the throwable tick (see the module documentation) for projectile `id` with
/// `gravity`: the hit of this tick when there is one and the projectile is still in the
/// level, `None` otherwise.
pub(super) fn flight(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    gravity: f64,
) -> Option<MoveHit> {
    let base = &world.context_ref().entities.get(id)?.base;
    let gravity = if base.no_gravity { 0.0 } else { gravity };
    let (_, motion) =
        super::motion::throwable_step(base.pos, base.motion, base.physics.in_water, gravity);
    let (pos, bounding_box, margin) = (base.pos, base.bounding_box(), hit::margin(base.tick_count));
    let found = {
        let view = world.as_dyn();
        let port: &dyn PlayerPort = players;
        hit::hit_on_move_vector(view, pos, motion, &bounding_box, margin, &|target| {
            can_hit_entity(view, port, id, target)
        })
    };
    let target = found.map_or_else(|| add(pos, motion), |hit| hit.location());
    {
        let base = &mut world.context().entities.get_mut(id)?.base;
        base.motion = motion;
        base.pos = target;
        update_rotation(base);
    }
    world.context().entities.moved(id);
    inside::apply_recorded_effects(world, id);
    if !alive(world.as_dyn(), id) {
        return None;
    }
    begin_tick(world, players, id);
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    end_tick(world, id);
    if alive(world.as_dyn(), id) {
        found
    } else {
        None
    }
}

/// `hitTargetOrDeflectSelf` up to the kind's own reaction (see the module documentation):
/// `false` when nothing happened (a block hit on air), `true` when `onHit` ran. With
/// `thrown_damage`, an entity hit hurts the entity with `thrown` 0 (snowballs, eggs, pearls).
pub(super) fn hit_target(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    hit: &MoveHit,
    thrown_damage: bool,
) -> bool {
    match hit {
        MoveHit::Entity(entity_hit) => {
            let target = entity_hit.entity;
            // A deflected projectile is not discarded: the hit did not run the kind's onHit.
            if crate::entity::mob::kinds::breeze::deflection(world, target, id) {
                return false;
            }
            if let EntityRef::Stored(target_id) = target
                && redirectable(world.as_dyn(), target_id)
            {
                let thrower = owner(world.as_dyn(), players, id)
                    .and_then(|owner| deflector(world.as_dyn(), players, owner));
                deflect::deflect(world, target_id, Deflection::Aim, thrower.as_ref(), true);
            }
            if thrown_damage {
                let amount = thrown_amount(world.as_dyn(), id, target);
                let hurt = hurt(world, players, id, target, "minecraft:thrown", amount);
                // `ThrowableBallProjectile.onHitEntity`: the weapon's post-attack effects
                // only when the hit hurt and dealt damage (26.4; the ice ball is 26.4 only).
                if hurt && amount > 0.0 {
                    // `ThrowableBallProjectile.getWeaponItem`: the projectile's item (empty
                    // in 26.3, where the post-attack effects therefore never run).
                    let weapon = world
                        .context_ref()
                        .entities
                        .get(id)
                        .map_or(plank_items::ItemStack::EMPTY, super::weapon_of);
                    let source = DamageSource {
                        kind: "minecraft:thrown".to_owned(),
                        direct: Some(EntityRef::Stored(id)),
                        causing: owner(world.as_dyn(), players, id),
                        position: None,
                    };
                    super::arrow::post_attack_effects(
                        world,
                        players,
                        Some(&weapon),
                        target,
                        &source,
                    );
                }
            }
            true
        }
        MoveHit::Block(block) => {
            let pos = block.hit.pos;
            let state = world.state(pos);
            if !block.world_border && plank_data::blocks::is_air(state) {
                return false;
            }
            if let Some(facts) = projectile_facts(world.as_dyn(), players, id, pos) {
                super::block_hit(world, state, &block.hit, &facts);
            }
            true
        }
    }
}

/// The damage of a thrown entity hit: 0, but a snowball deals 3 to a blaze
/// (`Snowball.onHitEntity`, M11c1 NF), and an ice ball deals
/// `ceil(clamp(|motion| × 1.3, 0, i32::MAX))` (`IceBall.getDamage`, 26.4).
pub(crate) fn thrown_amount(world: &dyn BlockWorld, id: i32, target: EntityRef) -> f32 {
    let (snowball, ice_ball_speed) =
        world
            .context_ref()
            .entities
            .get(id)
            .map_or((false, None), |entity| match &entity.kind {
                EntityKind::Projectile(projectile) => match projectile.kind {
                    ProjectileKind::Snowball(_) => (true, None),
                    ProjectileKind::IceBall(_) => (false, Some(length(entity.base.motion))),
                    _ => (false, None),
                },
                _ => (false, None),
            });
    if let Some(speed) = ice_ball_speed {
        // Vanilla works in float: `(float) length`, times 1.3, clamped, then ceil.
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let speed = speed as f32;
        let damage = (speed * 1.3).clamp(0.0, 2.147_483_6e9_f32);
        return damage.ceil();
    }
    let blaze = matches!(target, EntityRef::Stored(victim)
    if world.context_ref().entities.get(victim).is_some_and(|entity| {
        matches!(&entity.kind, EntityKind::Mob(mob)
            if matches!(mob.species, crate::entity::mob::species::Species::Blaze(_)))
    }));
    if snowball && blaze { 3.0 } else { 0.0 }
}

/// Whether record `id` is a redirectable projectile (`#redirectable_projectile`).
fn redirectable(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| match &entity.kind {
            EntityKind::Projectile(projectile) => projectile.kind.is_redirectable(),
            _ => false,
        })
}

/// What a deflection reads about `entity` (the thrower of a projectile that redirects
/// another): a player's facts from the port, a record's from the store.
fn deflector(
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
        EntityRef::Stored(id) => world
            .context_ref()
            .entities
            .get(id)
            .map(|record| Deflector {
                entity,
                uuid: record.base.uuid,
                look: view_vector(record.base.pitch, record.base.yaw),
                motion: record.base.motion,
            }),
    }
}

/// `target.hurt(damageSources.<kind>(projectile, owner), amount)`: a player through the port
/// with the projectile's knockback direction, a record through its own `hurtServer`. Returns
/// whether it was hurt.
pub(super) fn hurt(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    target: EntityRef,
    kind: &str,
    amount: f32,
) -> bool {
    let source = DamageSource {
        kind: kind.to_owned(),
        direct: Some(EntityRef::Stored(id)),
        causing: owner(world.as_dyn(), players, id),
        position: None,
    };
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
        EntityRef::Stored(record) => {
            inside::hurt_stored_with_players(world, players, record, &source, amount)
        }
    }
}

/// What a block's `on_projectile_hit` reads about projectile `id` hitting `pos` (B38).
/// `mayInteract` and `mayBreak` need the owner's spawn protection and the server's default
/// game mode, which the entity phase does not know yet: Plank passes no protection and
/// survival.
fn projectile_facts(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
    pos: BlockPos,
) -> Option<ProjectileFacts> {
    let entity = world.context_ref().entities.get(id)?;
    let owner = owner(world, players, id);
    Some(ProjectileFacts {
        id,
        type_id: entity.base.type_id,
        owner,
        owner_is_player: owner.is_some_and(EntityRef::is_player),
        burning: entity.base.remaining_fire_ticks > 0,
        speed: length(entity.base.motion),
        may_interact: super::may_interact(world, owner, None, pos),
        may_break: super::may_break(world, players, id, GameMode::Survival, pos),
        is_arrow: false,
    })
}

/// Entity event 3 then the discard (`onHit` of snowballs and eggs).
fn break_and_discard(world: &mut dyn BlockWorld, id: i32) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: BREAK_EVENT,
        });
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `ThrowableBallProjectile.onHit` for an ice ball (26.4): the break particles, the hit
/// sound (when not silent) and the discard.
fn ice_ball_hit(world: &mut dyn BlockWorld, id: i32, hit: &MoveHit) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    // `ThrowableBallProjectile.onHit`: the sound is at `hitResult.getLocation()`.
    let (pos, silent) = (hit.location(), entity.base.silent);
    world
        .context()
        .events
        .entities
        .push(EntityEvent::EntityEvent {
            id,
            event: BREAK_EVENT,
        });
    if !silent && let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.ice_ball.break")
    {
        let pitch = 0.4 / (world.context().random.next_float() * 0.4 + 0.8);
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Neutral,
            pos: [pos.x, pos.y, pos.z],
            volume: 0.5,
            pitch,
            except: None,
        });
    }
    remove_entity(world, id, RemovalReason::Discarded);
}

/// `ThrownExperienceBottle.onHit` after `Projectile.onHit` (B23).
fn bottle_hit(world: &mut dyn BlockWorld, id: i32, hit: &MoveHit) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (block_pos, silent, motion) = (
        entity.base.block_pos(),
        entity.base.silent,
        entity.base.motion,
    );
    let random = &mut world.context().entity_random;
    let amount = 3 + random.next_int(5) + random.next_int(5);
    let (location, direction) = match hit {
        MoveHit::Block(block) => {
            let [x, y, z] = crate::blocks::families::state::step(block.hit.face);
            (
                block.hit.location,
                Vec3::new(f64::from(x), f64::from(y), f64::from(z)),
            )
        }
        MoveHit::Entity(entity_hit) => (entity_hit.location, scale(motion, -1.0)),
    };
    level_event(world, SPLASH_EVENT, block_pos, BOTTLE_COLOR);
    if !silent {
        level_event(world, SPLASH_SOUND_EVENT, block_pos, 0);
    }
    remove_entity(world, id, RemovalReason::Discarded);
    crate::entity::orb::award_with_direction(world, location, direction, amount);
}

/// `level.levelEvent(event, pos, data)` from the entity phase, in the outbox's order.
pub(super) fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos, data: i32) {
    world
        .context()
        .events
        .entities
        .push(EntityEvent::LevelEvent { event, pos, data });
}

/// Whether record `id` is still in the level.
pub(super) fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

#[cfg(test)]
mod tests;
