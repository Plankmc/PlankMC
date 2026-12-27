//! `minecraft:wither_skull` (M11c2 WS): the wither's skull, a hurting projectile.
//!
//! Saved keys after `Projectile`'s (`AbstractHurtingProjectile` then `WitherSkull`):
//! `acceleration_power` (double, 0.1 when absent) and `dangerous` (boolean, the synched
//! `DATA_DANGEROUS` value).
//!
//! **Flight** (`tick`): the hurting-projectile tick (`super::hurting::fly`) with inertia
//! 0.95 (0.73 for a dangerous blue skull), 0.8 in water like every hurting projectile (the
//! skull overrides only `getInertia`), never burning.
//!
//! **Hits**: an entity hit takes `wither_skull` 8 (direct the skull, causing its owner); a
//! victim that survives the hurt runs the post-attack effects, a killed one heals the living
//! owner 5. A hurt living victim then gets Wither (amplifier 1: 10 seconds on normal, 40 on hard). Any
//! hit explodes at the skull's position, power 1, no fire, the mob block interaction, then
//! discards the skull; the explosion's damage source is `minecraft:player_explosion` with the
//! skull direct and its owner causing when there is an owner (vanilla's
//! `damageSources().explosion(explosion)` names it so for any causing entity), else
//! `minecraft:explosion`.
//!
//! Not modelled: the blue skull's 0.8 block-resistance cap (`WitherSkull
//! .getBlockExplosionResistance`; the M10b explosion seam has no per-block override), the
//! particles.

use plank_nbt::Compound;
use plank_types::Vec3;

use super::hit::MoveHit;
use super::hurting;
use super::motion::{FIREBALL_LIQUID_INERTIA, normalize, scale};
use super::{DEFAULT_ACCELERATION_POWER, ProjectileKind, get, get_mut, owner};
use crate::entity::data::{DataValue, index};
use crate::entity::players::{HitKnockback, PlayerChange, PlayerHit, PlayerPort};
use crate::entity::{EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::living::damage::DamageSource;
use crate::living::effects::MobEffectInstance;
use crate::world::explosion::{self, ExplosionDamage, ExplosionParams, ExplosionVisuals};
use crate::world::{BlockWorld, Rules};

/// The keys the skull's codec owns after `Projectile`'s.
pub const KEYS: &[&str] = &["acceleration_power", "dangerous"];

/// Whether stored and summoned skulls become records.
pub const SIMULATED: bool = true;

/// The direct-hit damage.
pub const DAMAGE: f32 = 8.0;
/// The health the owner gets back when the skull kills its victim.
pub const OWNER_HEAL: f32 = 5.0;
/// The explosion power.
pub const EXPLOSION_POWER: f32 = 1.0;
/// The inertia of a normal skull (`AbstractHurtingProjectile.getInertia`).
pub const INERTIA: f32 = 0.95;
/// The inertia of a dangerous (blue) skull.
pub const DANGEROUS_INERTIA: f32 = 0.73;
/// The Wither ticks a hit gives on normal difficulty (40 seconds on hard).
pub const WITHER_TICKS_NORMAL: i32 = 200;
/// The Wither ticks a hit gives on hard difficulty.
pub const WITHER_TICKS_HARD: i32 = 800;
/// The Wither amplifier of a skull hit.
pub const WITHER_AMPLIFIER: i32 = 1;

/// The skull's fields (`WitherSkull`).
#[derive(Debug, Clone, PartialEq)]
pub struct WitherSkullState {
    /// `acceleration_power`.
    pub acceleration_power: f64,
    /// `dangerous` (synched `DATA_DANGEROUS`): the blue skull.
    pub dangerous: bool,
}

impl Default for WitherSkullState {
    fn default() -> Self {
        Self {
            acceleration_power: DEFAULT_ACCELERATION_POWER,
            dangerous: false,
        }
    }
}

/// The skull's fields of the projectile `id`.
pub fn state(world: &dyn BlockWorld, id: i32) -> Option<&WitherSkullState> {
    match &get(world, id)?.kind {
        ProjectileKind::WitherSkull(skull) => Some(skull),
        _ => None,
    }
}

/// The skull's fields of the projectile `id`, mutable.
pub fn state_mut(world: &mut dyn BlockWorld, id: i32) -> Option<&mut WitherSkullState> {
    match &mut get_mut(world, id)?.kind {
        ProjectileKind::WitherSkull(skull) => Some(skull),
        _ => None,
    }
}

/// Whether the projectile `id` is a wither skull.
pub fn is_skull(world: &dyn BlockWorld, id: i32) -> bool {
    state(world, id).is_some()
}

/// `setDangerous(value)`: the field and the synched `DATA_DANGEROUS` value.
pub fn set_dangerous(world: &mut dyn BlockWorld, id: i32, dangerous: bool) {
    if let Some(skull) = state_mut(world, id) {
        skull.dangerous = dangerous;
    }
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    if let Some(slot) = index(entity.base.type_id, "DATA_DANGEROUS") {
        entity.base.data.set(slot, DataValue::Boolean(dangerous));
    }
}

/// Writes the record's `dangerous` field into its synched data (after a load, before a spawn).
pub fn sync_dangerous(entity: &mut crate::entity::Entity) {
    let dangerous = match &entity.kind {
        EntityKind::Projectile(projectile) => match &projectile.kind {
            ProjectileKind::WitherSkull(skull) => skull.dangerous,
            _ => return,
        },
        _ => return,
    };
    if let Some(slot) = index(entity.base.type_id, "DATA_DANGEROUS") {
        entity.base.data.set(slot, DataValue::Boolean(dangerous));
    }
}

/// `new WitherSkull(level, owner, direction)` at `pos` (the owner's head): owned by the wither
/// `owner_id`, its motion the normalized direction times the acceleration power, its rotation
/// the owner's. `None` when the owner is gone or the launch hook cancels it.
pub fn launch(
    world: &mut dyn BlockWorld,
    owner_id: i32,
    pos: Vec3,
    direction: Vec3,
    dangerous: bool,
) -> Option<i32> {
    let (uuid, yaw, pitch) = {
        let base = &world.context_ref().entities.get(owner_id)?.base;
        (base.uuid, base.yaw, base.pitch)
    };
    let mut entity =
        crate::interaction::shoot::fresh_projectile(world, "minecraft:wither_skull", pos, uuid)?;
    entity.base.pos = pos;
    entity.base.old_pos = pos;
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = pitch;
    entity.base.old_pitch = pitch;
    let acceleration = match &mut entity.kind {
        EntityKind::Projectile(projectile) => match &mut projectile.kind {
            ProjectileKind::WitherSkull(skull) => {
                skull.dangerous = dangerous;
                skull.acceleration_power
            }
            _ => DEFAULT_ACCELERATION_POWER,
        },
        _ => DEFAULT_ACCELERATION_POWER,
    };
    entity.base.motion = scale(normalize(direction), acceleration);
    entity.base.needs_sync = true;
    sync_dangerous(&mut entity);
    let hooks = world.context_ref().hooks.clone();
    let scope = world.context_ref().hook_scope();
    let id = entity.base.id;
    let launch = crate::hooks::ProjectileLaunch {
        projectile: id,
        projectile_type: "minecraft:wither_skull",
        shooter: Some(EntityRef::Stored(owner_id)),
    };
    if matches!(
        hooks.ask(|hooks| hooks.projectile_launch(scope, &launch)),
        crate::hooks::Decision::Cancel
    ) {
        return None;
    }
    Some(crate::entity::add_fresh_entity(world, entity))
}

/// One skull tick (`WitherSkull.tick`): the flight, then the hit's hurt and explosion.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {
    let Some(skull) = state(world.as_dyn(), id) else {
        return;
    };
    let (acceleration, dangerous) = (skull.acceleration_power, skull.dangerous);
    // `getLiquidInertia` is 0.8 in water for every hurting projectile: a skull overrides
    // only `getInertia`, so its dangerous 0.73 is the air value too.
    let inertia = if world
        .context_ref()
        .entities
        .get(id)
        .is_some_and(|entity| entity.base.physics.in_water)
    {
        FIREBALL_LIQUID_INERTIA
    } else if dangerous {
        DANGEROUS_INERTIA
    } else {
        INERTIA
    };
    let found = match hurting::fly(
        world,
        players,
        id,
        acceleration,
        inertia,
        false,
        never_refused,
    ) {
        hurting::Flight::Hit(found) => found,
        // 26.4 `WitherSkull.killFromHeight`: explode where it is, then discard.
        hurting::Flight::TooHigh => {
            explode(world, players, id);
            remove_entity(world, id, RemovalReason::Discarded);
            return;
        }
        hurting::Flight::Gone | hurting::Flight::Miss => return,
    };
    if !hurting::alive(world.as_dyn(), id) || !hurting::counts_as_hit(world.as_dyn(), &found) {
        return;
    }
    match &found {
        MoveHit::Entity(entity) => on_hit_entity(world, players, id, entity.entity),
        MoveHit::Block(block) => hurting::hit_block(world, &*players, id, block),
    }
    explode(world, players, id);
    // The base `Projectile.onHit` landing post, after the skull's reaction and burst.
    hurting::land_event(world, id, &found);
    remove_entity(world, id, RemovalReason::Discarded);
}

/// No extra `canHitEntity` refusal.
fn never_refused(_: &dyn BlockWorld, _: EntityRef) -> bool {
    false
}

/// `WitherSkull.onHitEntity`: the hurt with the skull source, the owner's heal on a kill, then
/// the wither effect of a hurt living victim.
fn on_hit_entity(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    victim: EntityRef,
) {
    let owner = owner(world.as_dyn(), &*players, id);
    let source = wither_skull_source(id, owner);
    let hurt = hurt_victim(world, players, id, victim, &source);
    if !hurt {
        return;
    }
    let alive = victim_alive(world.as_dyn(), players, victim);
    if alive {
        // `WitherSkull.onHitEntity`: a surviving victim of a living owner's skull runs
        // the post-attack effects.
        if owner.is_some_and(|owner| is_living(world.as_dyn(), owner)) {
            super::arrow::post_attack_effects(world, players, None, victim, &source);
        }
    } else {
        heal_owner(world, owner);
    }
    if is_living(world.as_dyn(), victim) {
        apply_wither(world, players, victim, id);
    }
}

/// The damage source of a skull hit: `wither_skull`, direct the skull, causing the owner.
pub fn wither_skull_source(id: i32, owner: Option<EntityRef>) -> DamageSource {
    DamageSource {
        kind: "minecraft:wither_skull".to_owned(),
        direct: Some(EntityRef::Stored(id)),
        causing: owner,
        position: None,
    }
}

/// `hurtServer` of the skull's victim: a player through the port with the projectile's
/// knockback direction; a stored record through [`crate::entity::physics::inside::hurt_stored`]
/// (a mob's living pipeline, a firework's or item's own rules). Whether the hurt went through.
fn hurt_victim(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    id: i32,
    victim: EntityRef,
    source: &DamageSource,
) -> bool {
    match victim {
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
                source: source.clone(),
                amount: DAMAGE,
                knockback,
            };
            players.hurt(world, player, &hit).hurt
        }
        EntityRef::Stored(record) => crate::entity::physics::inside::hurt_stored_with_players(
            world, players, record, source, DAMAGE,
        ),
    }
}

/// Whether the victim is still in the level and alive after the hurt.
fn victim_alive(world: &dyn BlockWorld, players: &dyn PlayerPort, victim: EntityRef) -> bool {
    match victim {
        EntityRef::Player(player) => players.living(player).is_some_and(|living| living.alive),
        // A part lives as long as it is in the level.
        EntityRef::Stored(id) => {
            let entities = &world.context_ref().entities;
            entities.is_part(id)
                || entities
                    .get(id)
                    .is_some_and(|entity| entity.base.is_alive())
        }
    }
}

/// Whether the victim is a living entity (a player or a mob).
fn is_living(world: &dyn BlockWorld, victim: EntityRef) -> bool {
    match victim {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => matches!(
            world.context_ref().entities.get(id).map(|e| &e.kind),
            Some(EntityKind::Mob(_))
        ),
    }
}

/// `livingOwner.heal(5)`: a stored wither's living state.
fn heal_owner(world: &mut dyn BlockWorld, owner: Option<EntityRef>) {
    let Some(EntityRef::Stored(id)) = owner else {
        return;
    };
    crate::entity::mob::living::with_living(world, id, |state, ctx| {
        crate::living::damage::heal(state, ctx, OWNER_HEAL);
    });
}

/// The Wither the skull gives a hurt living victim: 10 seconds on normal, 40 on hard,
/// amplifier 1, sourced by the skull.
fn apply_wither(
    world: &mut dyn BlockWorld,
    players: &mut dyn PlayerPort,
    victim: EntityRef,
    id: i32,
) {
    let Some(effect) = plank_data::effects::mob_effect_id("minecraft:wither") else {
        return;
    };
    let ticks = match world.context_ref().environment.difficulty {
        2 => WITHER_TICKS_NORMAL,
        3 => WITHER_TICKS_HARD,
        _ => return,
    };
    let instance = MobEffectInstance::new(u32::from(effect), ticks, WITHER_AMPLIFIER);
    match victim {
        EntityRef::Player(player) => {
            players.apply(
                world,
                player,
                PlayerChange::AddEffect {
                    effect: instance,
                    source: Some(EntityRef::Stored(id)),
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

/// `WitherSkull.onHit`: the explosion at the skull's position (power 1, no fire, the mob block
/// interaction), with the skull's source.
fn explode(world: &mut dyn BlockWorld, players: &dyn PlayerPort, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let center = entity.base.pos;
    let owner = owner(world.as_dyn(), players, id);
    let damage_source = explosion_source(id, owner);
    let rules: Rules = world.context_ref().rules;
    explosion::explode(
        world,
        ExplosionParams {
            center,
            radius: EXPLOSION_POWER,
            fire: false,
            interaction: explosion::mob_interaction(&rules),
            source: Some(EntityRef::Stored(id)),
            damage_source: Some(damage_source),
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: owner,
        },
    );
}

/// The explosion's damage source: `player_explosion` with the skull direct and the owner
/// causing when there is an owner (`DamageSources.explosion(entity, cause)`), else
/// `explosion`.
pub fn explosion_source(id: i32, owner: Option<EntityRef>) -> DamageSource {
    DamageSource {
        kind: if owner.is_some() {
            "minecraft:player_explosion".to_owned()
        } else {
            "minecraft:explosion".to_owned()
        },
        direct: Some(EntityRef::Stored(id)),
        causing: owner,
        position: None,
    }
}

/// `AbstractHurtingProjectile.readAdditionalSaveData` then `WitherSkull`'s.
pub fn decode(stored: &Compound, skull: &mut WitherSkullState) {
    skull.acceleration_power = stored
        .double("acceleration_power")
        .unwrap_or(DEFAULT_ACCELERATION_POWER);
    skull.dangerous = stored.boolean("dangerous").unwrap_or(false);
}

/// `AbstractHurtingProjectile.addAdditionalSaveData` then `WitherSkull`'s.
pub fn encode(out: &mut Compound, skull: &WitherSkullState) {
    out.insert("acceleration_power", skull.acceleration_power);
    out.insert("dangerous", skull.dangerous);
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

    fn spawn_skull(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
        let type_id = types::type_id("minecraft:wither_skull").unwrap();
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
                    crate::entity::projectile::Projectile::for_type("minecraft:wither_skull")
                        .unwrap(),
                )),
            },
        )
    }

    /// One skull owned by a blaze hitting the chest cow: the cow's chestplate damage
    /// and the blaze's health afterwards.
    fn skull_hit(seed: i64, thorns: bool) -> (i32, f32) {
        let mut world = test_world();
        world.seed_randoms(0, seed, 0);
        let blaze = world.add_mob("minecraft:blaze", Vec3::new(-10.5, 64.0, 0.5));
        let owner_uuid = world.context_ref().entities.get(blaze).unwrap().base.uuid;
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
        let id = spawn_skull(
            &mut world,
            Vec3::new(-2.5, 65.0, 0.5),
            Vec3::new(1.0, 0.0, 0.0),
        );
        get_mut(&mut world, id).unwrap().common.owner = Some(owner_uuid);
        let mut players = NoPlayers;
        on_hit_entity(&mut world, &mut players, id, EntityRef::Stored(cow));
        let wear = match &world.context_ref().entities.get(cow).unwrap().kind {
            EntityKind::Mob(mob) => mob
                .mob
                .equipment
                .get(plank_items::components::equippable::EquipmentSlot::Chest)
                .damage(),
            _ => unreachable!(),
        };
        let health = match &world.context_ref().entities.get(blaze).unwrap().kind {
            EntityKind::Mob(mob) => mob.living.health,
            _ => unreachable!(),
        };
        (wear, health)
    }

    /// `WitherSkull.onHitEntity` runs the surviving victim's post-attack effects:
    /// Thorns wears the cow's chestplate by 2 more and damages the owning blaze.
    #[test]
    fn wither_skull_hit_triggers_thorns() {
        let mut triggered = false;
        for i in 0..200 {
            let seed = i * 7_919 + 3;
            let (thorns_wear, thorns_owner) = skull_hit(seed, true);
            let (plain_wear, plain_owner) = skull_hit(seed, false);
            if thorns_wear > plain_wear {
                assert_eq!(thorns_wear - plain_wear, 2, "seed {seed}");
                assert!(thorns_owner < plain_owner, "Thorns damages the blaze");
                triggered = true;
                break;
            }
        }
        assert!(triggered, "Thorns triggers within 200 seeds");
    }
}
