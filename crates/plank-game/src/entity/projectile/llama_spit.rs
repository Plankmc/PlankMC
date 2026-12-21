//! `minecraft:llama_spit` (M11d LL): the llama's spit projectile.
//!
//! No saved keys of its own: `Projectile`'s codec covers it (`Owner`, `LeftOwner`,
//! `HasBeenShot`, `can_break`).
//!
//! **Tick** ([`tick`]): `Projectile.tick` (the has-been-shot latch, the left-owner check, the
//! base tick), then the hit test along the **old** motion; the hit's reaction (an entity is
//! hurt for 1.0 by `minecraft:spit` when the owner is living, and the spit flies on; a block
//! ends it); the move by the old motion; the rotation toward it; and finally the discard when
//! the box touches no air or the spit is in water, else the air drag 0.99 and the gravity
//! 0.06 for the next tick.
//!
//! Paper adds remove causes only: the block hit is a hit, the air/water discards are
//! despawns.

use plank_types::Vec3;

use super::hit::{self, MoveHit};
use super::motion::{add, scale};
use super::shoot::update_rotation;
use super::{ProjectileKind, begin_tick, can_hit_entity, end_tick, get};
use crate::entity::physics::{fluid, inside};
use crate::entity::players::PlayerPort;
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// `LlamaSpit.getDefaultGravity`.
pub const GRAVITY: f64 = 0.06;
/// `LlamaSpit.getAirDrag`.
pub const AIR_DRAG: f32 = 0.99;
/// The damage of a spit hit (`hurtServer(..., 1.0F)`).
pub const DAMAGE: f32 = 1.0;
/// The damage type of a spit (`DamageTypes.SPIT`).
pub const DAMAGE_TYPE: &str = "minecraft:spit";

/// Whether record `id` is a llama spit.
pub fn is_spit(world: &dyn BlockWorld, id: i32) -> bool {
    get(world, id).is_some_and(|projectile| matches!(projectile.kind, ProjectileKind::LlamaSpit))
}

/// Whether record `id` is still in the level.
fn alive(world: &dyn BlockWorld, id: i32) -> bool {
    world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.is_alive())
}

/// One spit tick (`LlamaSpit.tick`); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    if !is_spit(world.as_dyn(), id) {
        return;
    }
    // `super.tick()`: the projectile latch and the entity base tick.
    begin_tick(world, players, id);
    let heights = fluid::update_fluid_state(world, EntityRef::Stored(id));
    inside::base_tick_stored(world, id, heights.in_lava);
    end_tick(world, id);
    if !alive(world.as_dyn(), id) {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let (pos, motion, bounds, margin) = (
        entity.base.pos,
        entity.base.motion,
        entity.bounding_box(),
        hit::margin(entity.base.tick_count),
    );
    let found = {
        let level = world.as_dyn();
        let port: &dyn PlayerPort = players;
        hit::hit_on_move_vector(level, pos, motion, &bounds, margin, &|target| {
            can_hit_entity(level, port, id, target)
        })
    };
    if let Some(found) = found {
        react(world, players, id, &found);
    }
    if !alive(world.as_dyn(), id) {
        return;
    }
    // The rotation still reads the old motion (`updateRotation` runs before the new one is set).
    if let Some(entity) = world.context().entities.get_mut(id) {
        update_rotation(&mut entity.base);
    }
    // `findBlocksIn(boundingBox)` touches no air, or in water: discarded before the move.
    let (no_air, in_water) = {
        let entity = world.context_ref().entities.get(id);
        let in_water = entity.is_some_and(|entity| entity.base.physics.in_water);
        let no_air = entity.is_some_and(|entity| {
            let bounds = entity.bounding_box();
            crate::entity::physics::inside::between_closed(&bounds)
                .into_iter()
                .all(|pos| !crate::blocks::families::state::is_air(world.state(pos)))
        });
        (no_air, in_water)
    };
    if no_air || in_water {
        remove_entity(world, id, RemovalReason::Despawn);
        return;
    }
    if let Some(entity) = world.context().entities.get_mut(id) {
        let new_pos = found.map_or_else(|| add(pos, motion), |hit| hit.location());
        entity.base.pos = new_pos;
        entity.base.motion = scale(motion, f64::from(AIR_DRAG));
        if !entity.base.no_gravity {
            entity.base.motion = Vec3::new(
                entity.base.motion.x,
                entity.base.motion.y - GRAVITY,
                entity.base.motion.z,
            );
        }
    }
    world.context().entities.moved(id);
}

/// The hit's reaction: an entity hit deflects a redirectable projectile and hurts the target
/// when the owner is living (the spit flies on); a block hit runs the block's reaction and
/// discards the spit (`LlamaSpit.onHitEntity`/`onHitBlock`).
fn react(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32, found: &MoveHit) {
    match found {
        MoveHit::Entity(entity_hit) => {
            // A redirectable projectile is deflected instead of hit (`deflection`).
            let deflects = matches!(entity_hit.entity, EntityRef::Stored(target)
                if get(world.as_dyn(), target)
                    .is_some_and(|projectile| projectile.kind.is_redirectable()));
            super::throwable::hit_target(world, players, id, found, false);
            if !deflects
                && let Some(owner) = living_owner(world.as_dyn(), players, id)
                && super::throwable::hurt(
                    world,
                    players,
                    id,
                    entity_hit.entity,
                    DAMAGE_TYPE,
                    DAMAGE,
                )
            {
                // `LlamaSpit.onHitEntity`: a hurt victim runs the post-attack effects.
                let source = DamageSource {
                    kind: DAMAGE_TYPE.to_owned(),
                    direct: Some(EntityRef::Stored(id)),
                    causing: Some(owner),
                    position: None,
                };
                super::arrow::post_attack_effects(world, players, None, entity_hit.entity, &source);
            }
        }
        MoveHit::Block(_) => {
            if super::throwable::hit_target(world, players, id, found, false) {
                remove_entity(world, id, RemovalReason::Discarded);
            }
        }
    }
    // The base `Projectile.onHit` landing post, after the spit's reaction.
    super::hurting::land_event(world, id, found);
}

/// `getOwner() instanceof LivingEntity`: the resolved owner when it is a living entity.
pub fn living_owner(
    world: &dyn BlockWorld,
    players: &dyn PlayerPort,
    id: i32,
) -> Option<EntityRef> {
    let owner = super::owner(world, players, id)?;
    match owner {
        EntityRef::Player(player) => players.living(player).map(|_| owner),
        EntityRef::Stored(record) => world
            .context_ref()
            .entities
            .get(record)
            .filter(|entity| matches!(entity.kind, EntityKind::Mob(_)) && entity.base.is_alive())
            .map(|_| owner),
    }
}

#[cfg(test)]
mod tests {
    use plank_types::Vec3;

    use super::*;
    use crate::entity::players::NoPlayers;
    use crate::entity::{Entity, EntityBase, add_fresh_entity, types};
    use crate::world::BlockWorld;
    use crate::world::memory::MemoryWorld;

    fn test_world() -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let (min_y, height) = (world.min_y(), world.height());
        world.context().entities.set_height(min_y, height);
        world
    }

    fn spawn_spit(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
        let type_id = types::type_id("minecraft:llama_spit").unwrap();
        let info = types::info(type_id).unwrap();
        let id = world.context().entity_ids.next();
        let mut base = EntityBase::new(
            id,
            0x7000 + u128::from(id.unsigned_abs()),
            type_id,
            pos,
            info.width,
            info.height,
        );
        base.motion = motion;
        add_fresh_entity(
            world,
            Entity {
                base,
                kind: EntityKind::Projectile(Box::new(
                    crate::entity::projectile::Projectile::for_type("minecraft:llama_spit")
                        .unwrap(),
                )),
            },
        )
    }

    /// One spit owned by a llama hitting the chest cow: the cow's chestplate damage
    /// and the llama's health afterwards.
    fn spit_hit(seed: i64, thorns: bool) -> (i32, f32) {
        let mut world = test_world();
        world.seed_randoms(0, seed, 0);
        let llama = world.add_mob("minecraft:llama", Vec3::new(-10.5, 64.0, 0.5));
        let owner_uuid = world.context_ref().entities.get(llama).unwrap().base.uuid;
        let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
        let chest = if thorns {
            crate::loot::tests::tool("minecraft:diamond_chestplate", &[("thorns", 3)])
        } else {
            crate::loot::tests::tool("minecraft:diamond_chestplate", &[])
        };
        match &mut world.context().entities.get_mut(cow).unwrap().kind {
            EntityKind::Mob(mob) => {
                mob.mob.equipment.set(
                    plank_items::components::equippable::EquipmentSlot::Chest,
                    chest,
                );
            }
            _ => unreachable!(),
        }
        let id = spawn_spit(
            &mut world,
            Vec3::new(-2.5, 65.0, 0.5),
            Vec3::new(1.0, 0.0, 0.0),
        );
        crate::entity::projectile::get_mut(&mut world, id)
            .unwrap()
            .common
            .owner = Some(owner_uuid);
        let hit = MoveHit::Entity(crate::entity::projectile::hit::EntityHit {
            entity: EntityRef::Stored(cow),
            location: Vec3::new(0.0, 65.0, 0.5),
        });
        let mut players = NoPlayers;
        react(&mut world, &mut players, id, &hit);
        let wear = match &world.context_ref().entities.get(cow).unwrap().kind {
            EntityKind::Mob(mob) => mob
                .mob
                .equipment
                .get(plank_items::components::equippable::EquipmentSlot::Chest)
                .damage(),
            _ => unreachable!(),
        };
        let health = match &world.context_ref().entities.get(llama).unwrap().kind {
            EntityKind::Mob(mob) => mob.living.health,
            _ => unreachable!(),
        };
        (wear, health)
    }

    /// `LlamaSpit.onHitEntity` runs the victim's post-attack effects: Thorns wears the
    /// cow's chestplate by 2 more and damages the spitting llama when it triggers.
    #[test]
    fn llama_spit_hit_triggers_thorns() {
        let mut triggered = false;
        for i in 0..200 {
            let seed = i * 7_919 + 3;
            let (thorns_wear, thorns_owner) = spit_hit(seed, true);
            let (plain_wear, plain_owner) = spit_hit(seed, false);
            if thorns_wear > plain_wear {
                assert_eq!(thorns_wear - plain_wear, 2, "seed {seed}");
                assert!(thorns_owner < plain_owner, "Thorns damages the llama");
                triggered = true;
                break;
            }
        }
        assert!(triggered, "Thorns triggers within 200 seeds");
    }
}
