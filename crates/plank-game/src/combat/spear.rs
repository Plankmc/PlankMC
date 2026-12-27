//! Spears (M10b design B45–B47; CB §1.10; X2 S12, S13): the jab (`player_action` STAB), the
//! kinetic charge while the spear is in use, and Lunge.
//!
//! * The jab ([`stab`], `PiercingWeapon.attack`): the ray from `eye + look × min` to
//!   `eye + look × (max + max(0, known movement · look))` of the item's `attack_range`
//!   (spears 2.0 / 4.5, creative 2.0 / 6.5, margin 0.125), stopped by the first collider
//!   block, hits every entity on it in the index's query order that is alive and pickable (not
//!   the attacker; [`can_hit`]); each is one [`AttackEffect::StabHit`] (`stabAttack`: the
//!   attack damage scaled by the strength unless the spear is in use, the magic boost, the
//!   item's damage type `minecraft:spear`, knockback 0.4 then the extra knockback). Then
//!   Lunge (`post_piercing_attack`, B47: durability, exhaustion 4 per level, the impulse
//!   `0.458 × level` along the look with grace 10, `item.spear.lunge_<level>`), the hit sound
//!   when anything was affected, the attack sound to all but the attacker and the STAB swing
//!   to the trackers. The handler (`game/combat/stab.rs`) checks spectators, the full charge
//!   (a punch or a previous jab resets it, X2 S12) and the `piercing_weapon`.
//! * The kinetic charge of players and mobs ([`Wielder`]): [`use_start`] plays the use sound to
//!   the others (a player's `Item.use`; a mob's `startUsingItem` plays none); each use tick past
//!   `delay_ticks` ([`kinetic_tick`]) marks the charge due, which runs through [`kinetic_hits`]
//!   (the application after a player's living tick, [`crate::entity::mob::stab`] after a mob's
//!   use tick): per target on the same ray not stabbed in the last `contact_cooldown_ticks`, the relative
//!   speed `max(0, attacker − target)` along the look in blocks per second decides dismount,
//!   knockback and damage by their conditions (a mob's speed thresholds are a fifth of a
//!   player's); damage `base attack_damage + ⌊relative × damage_multiplier⌋`; a stab without the hit sound or swing; entity event 2 when any
//!   target was affected (X2 S13).
//!
//! A stab that dismounts takes a passenger off its vehicle unless its type is in
//! `cannot_be_dismounted_by_item_usage` ([`can_be_dismounted`]).
//!
//! Not modelled: interaction entities, Paper's damage events (no plugins).

use plank_data::shapes::Aabb;
use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ComponentValue, ItemStack};
use plank_types::Vec3;

use super::attack::{
    AttackEffect, AttackerSnapshot, StabHit, extra_knockback, item_damage_source, sound_id,
    weapon_damage, yaw_direction,
};
use crate::combat::harm::may_harm_player;
use crate::enchant::condition::{EntityFacts, PlayerFactsPart};
use crate::enchant::effects::{PiercingEffect, post_piercing_attack};
use crate::enchant::location::facts_from_world;
use crate::entity::players::NoPlayers;
use crate::entity::projectile::hit::{AlongHit, hit_entities_along};
use crate::entity::projectile::{can_be_hit_by_projectile, entity_box};
use crate::entity::{EntityKind, EntityRef, riding};
use crate::living::{LivingCtx, LivingEvent, LivingState};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;

/// The stab's first knockback (`causeExtraKnockback(target, 0.4F, …)`).
pub const STAB_KNOCKBACK: f32 = 0.4;
/// A kinetic hit's entity event on the attacker.
pub const KINETIC_HIT_EVENT: i8 = 2;

/// Whose stab it is: a player (`Player.stabAttack`) or a mob (`LivingEntity.stabAttack`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wielder {
    /// A player.
    Player,
    /// A stored mob.
    Mob,
}

impl Wielder {
    /// `damageEntities`' action factor: what the condition's speed thresholds are multiplied
    /// by (`0.2F` for a mob).
    pub fn action_factor(self) -> f64 {
        match self {
            Self::Player => 1.0,
            Self::Mob => f64::from(0.2_f32),
        }
    }
}

/// What the stab reads about the attacker beyond the melee snapshot (B45).
#[derive(Debug, Clone, PartialEq)]
pub struct StabAttacker {
    /// The melee snapshot (weapon, damage, knockback, position, ...); its weapon is
    /// `getWeaponItem`, whose enchantments `stabAttack` reads for damage and knockback.
    pub attacker: AttackerSnapshot,
    /// `getItemBySlot` of the stabbing hand: the reach, the damage source, the durability
    /// and the `piercing_weapon` or `kinetic_weapon`. It is not the weapon during a Riptide
    /// spin or for an off-hand charge.
    pub stack: ItemStack,
    /// The eye position.
    pub eyes: Vec3,
    /// The look vector.
    pub look: Vec3,
    /// The known movement (the ray's extension along the look; the kinetic speed).
    pub known_movement: Vec3,
    /// `getKnownSpeed`, blocks per tick: what the kinetic charge's speed reads.
    pub known_speed: Vec3,
    /// A creative player (`attack_range`'s creative reach).
    pub creative: bool,
    /// Pitch (Lunge's impulse).
    pub pitch: f32,
    /// `entity_interaction_range` (the reach of an item without `attack_range`).
    pub interaction_range: f64,
    /// The main hand's item is in use (`stabAttack` then skips the strength scale).
    pub using_main_hand: bool,
    /// The food level (Lunge's requirement).
    pub food_level: i32,
    /// A player or a mob.
    pub wielder: Wielder,
}

/// The reach `(min, max, margin)` of `stack` (`getAttackRangeWith`): the item's
/// `attack_range` (its creative reach for a creative player, both reaches times `mob_factor`
/// for a mob), else `0`, `entity_interaction_range` and no margin.
pub fn reach(
    stack: &ItemStack,
    wielder: Wielder,
    creative: bool,
    interaction_range: f64,
) -> (f64, f64, f64) {
    match stack.get(ComponentType::ATTACK_RANGE) {
        Some(ComponentValue::AttackRange(range)) if wielder == Wielder::Mob => (
            f64::from(range.min_reach * range.mob_factor),
            f64::from(range.max_reach * range.mob_factor),
            f64::from(range.hitbox_margin),
        ),
        Some(ComponentValue::AttackRange(range)) if creative => (
            f64::from(range.min_creative_reach),
            f64::from(range.max_creative_reach),
            f64::from(range.hitbox_margin),
        ),
        Some(ComponentValue::AttackRange(range)) => (
            f64::from(range.min_reach),
            f64::from(range.max_reach),
            f64::from(range.hitbox_margin),
        ),
        _ => (0.0, interaction_range, 0.0),
    }
}

fn add(a: Vec3, b: Vec3, scale: f64) -> Vec3 {
    Vec3::new(a.x + b.x * scale, a.y + b.y * scale, a.z + b.z * scale)
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

/// `PiercingWeapon.canHitEntity` for the jabbing player `attacker`: not invulnerable to the
/// piercing weapon (`invulnerable_to_piercing_weapon`); then any live interaction, else
/// alive, pickable (players not
/// spectating, primed TNT, falling blocks, redirectable projectiles), never the attacker;
/// no player whom a jabbing player may not harm ([`may_harm_player`]); nothing sharing the attacker's root vehicle (26.3,
/// `isPassengerOfSameVehicle`) or entity graph (26.4, `isPartOfSameEntityGraph`: a dragon
/// part's graph root is its parent's).
pub fn can_hit(world: &dyn BlockWorld, attacker: i32, target: EntityRef) -> bool {
    if invulnerable_to_piercing_weapon(world, target) {
        return false;
    }
    if let EntityRef::Stored(id) = target
        && world.context_ref().entities.get(id).is_some_and(|entity| {
            entity.base.is_alive() && matches!(entity.kind, EntityKind::Interaction(_))
        })
    {
        return true;
    }
    let hit = match target {
        EntityRef::Player(id) => {
            id != attacker
                && world
                    .players()
                    .iter()
                    .any(|p| p.entity_id == id && p.alive && !p.spectator)
        }
        EntityRef::Stored(_) => {
            can_be_hit_by_projectile(world, &NoPlayers, target) && !dying(world, target)
        }
    };
    if let EntityRef::Player(id) = target
        && world.players().iter().any(|p| p.entity_id == attacker)
        && !may_harm_player(world, attacker, id)
    {
        return false;
    }
    hit && !same_stack(world, attacker, target.id())
}

/// The multipart mob a part belongs to, with its box; any other target unchanged.
fn parent_of_part(world: &dyn BlockWorld, hit: (EntityRef, Aabb)) -> (EntityRef, Aabb) {
    let store = &world.context_ref().entities;
    let parent = match hit.0 {
        EntityRef::Stored(id) => store.part(id).map(|part| part.parent),
        EntityRef::Player(_) => None,
    };
    parent
        .and_then(|id| Some((EntityRef::Stored(id), store.get(id)?.bounding_box())))
        .unwrap_or(hit)
}

/// `!LivingEntity.isAlive`: a mob (or the parent of a part) with no health left, which stays
/// in the level for its death animation.
fn dying(world: &dyn BlockWorld, target: EntityRef) -> bool {
    let store = &world.context_ref().entities;
    store
        .resolve(target.id())
        .and_then(|record| store.get(record))
        .is_some_and(
            |entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health <= 0.0),
        )
}

/// `Entity.isInvulnerableToPiercingWeapon`: `isInvulnerable` (the `Invulnerable` flag or the
/// temporary invulnerability window), with the sulfur cube's override (a primed cube is not
/// invulnerable to it). Both versions share it.
fn invulnerable_to_piercing_weapon(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|facts| facts.entity_id == id)
            .is_some_and(|facts| facts.invulnerable || facts.invulnerable_time > 0),
        // A part's own flag and window are never set (`EnderDragonPart`).
        EntityRef::Stored(id) if world.context_ref().entities.is_part(id) => false,
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            let Some(entity) = store.resolve(id).and_then(|record| store.get(record)) else {
                return false;
            };
            let invulnerable = entity.base.invulnerable || entity.base.invulnerable_time > 0;
            let primed = match &entity.kind {
                EntityKind::Mob(mob) => matches!(
                    &mob.species,
                    crate::entity::mob::species::Species::SulfurCube(data) if data.is_primed()
                ),
                _ => false,
            };
            invulnerable && !primed
        }
    }
}

/// Whether `target` shares the attacker's root vehicle (26.3, `isPassengerOfSameVehicle`) or
/// its entity graph (26.4, `isPartOfSameEntityGraph`).
fn same_stack(world: &dyn BlockWorld, attacker: i32, target: i32) -> bool {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        graph_root(world, attacker) == graph_root(world, target)
    } else {
        root_vehicle(world, attacker) == root_vehicle(world, target)
    }
}

/// `Entity.getRootVehicle` of `id` from the world: a player's vehicle from its facts, a stored
/// entity's from its record. It walks until nothing rides anything: no loop can exist because
/// mounting refuses one (`mount` and `mount_player` in `entity/mount.rs` reject a passenger
/// already in the vehicle's chain).
fn root_vehicle(world: &dyn BlockWorld, id: i32) -> i32 {
    let mut root = id;
    loop {
        let next = world
            .players()
            .iter()
            .find(|facts| facts.entity_id == root)
            .and_then(|facts| facts.vehicle)
            .or_else(|| {
                world
                    .context_ref()
                    .entities
                    .get(root)
                    .and_then(|entity| entity.base.vehicle)
            });
        match next {
            Some(vehicle) => root = vehicle,
            None => return root,
        }
    }
}

/// `Entity.getGraphRoot` in 26.4: a multipart entity's graph root is its parent's (only
/// `EnderDragonPart` overrides it); every other entity's is its root vehicle. The part links
/// are a forest, so this walk ends like `getRootVehicle`'s.
fn graph_root(world: &dyn BlockWorld, id: i32) -> i32 {
    let mut root = id;
    loop {
        match world.context_ref().entities.part(root) {
            Some(part) => root = part.parent,
            None => return root_vehicle(world, root),
        }
    }
}

/// `ProjectileUtil.getHitEntitiesAlong(attacker, range, canHitEntity, COLLIDER)` for the stab
/// of `attacker` with `stack`: the entities on the ray in query order with their boxes (none
/// when a block ends the ray first or nothing is on it).
pub fn targets(
    world: &dyn BlockWorld,
    attacker: &StabAttacker,
    stack: &ItemStack,
) -> Vec<(EntityRef, Aabb)> {
    let (min, max, margin) = reach(
        stack,
        attacker.wielder,
        attacker.creative,
        attacker.interaction_range,
    );
    let look = attacker.look;
    let from = add(attacker.eyes, look, min);
    let along = dot(attacker.known_movement, look);
    let to = add(attacker.eyes, look, max + along.max(0.0));
    let id = attacker.attacker.id;
    let predicate = |target: EntityRef| can_hit(world, id, target);
    match hit_entities_along(world, attacker.eyes, from, to, margin, &predicate) {
        AlongHit::Entities(hits) => hits
            .into_iter()
            .filter_map(|hit| entity_box(world, hit.entity).map(|b| (hit.entity, b)))
            .collect(),
        AlongHit::Block(_) => Vec::new(),
    }
}

/// `Entity.isAttackable` for a stab target: falling blocks are not (the stab skips them).
fn attackable(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Player(_) => true,
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            store
                .resolve(id)
                .and_then(|record| store.get(record))
                .is_some_and(|entity| !matches!(entity.kind, EntityKind::FallingBlock(_)))
        }
    }
}

/// Whether `target` is a player or a mob (`hurtEnemy` wears the weapon on a living target).
fn is_living(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Player(_) => true,
        // A part's hit is its parent's `hurtEnemy` (`Player.itemAttackInteraction`).
        EntityRef::Stored(id) => {
            let store = &world.context_ref().entities;
            store
                .resolve(id)
                .and_then(|record| store.get(record))
                .is_some_and(|entity| matches!(entity.kind, EntityKind::Mob(_)))
        }
    }
}

/// The enchantment facts of a stab's victim: a mob's type and flags (Smite, Bane of
/// Arthropods and Impaling read its type), a player's type otherwise.
fn victim_facts(world: &dyn BlockWorld, target: EntityRef) -> EntityFacts {
    let mut facts = EntityFacts::of_ref(target);
    // A part has its parent's type.
    if let EntityRef::Stored(id) = target
        && let store = &world.context_ref().entities
        && let Some(entity) = store.resolve(id).and_then(|record| store.get(record))
        && let EntityKind::Mob(mob) = &entity.kind
    {
        let base = &entity.base;
        facts.type_id = u32::try_from(base.type_id).ok();
        facts.pos = base.pos;
        facts.on_ground = base.on_ground;
        facts.on_fire = base.remaining_fire_ticks > 0;
        facts.in_water = base.physics.in_water;
        facts.baby = mob.is_baby();
    }
    facts
}

/// What one `stabAttack` deals.
struct StabDeal {
    /// The base damage before the strength scale.
    damage: f32,
    deals_damage: bool,
    deals_knockback: bool,
    dismounts: bool,
    slot: EquipmentSlot,
}

/// `stabAttack(slot, target, damage, dealsDamage, dealsKnockback, dismounts)` as a
/// [`StabHit`]; `None` when a player's target cannot be attacked or the stab neither
/// damages, knocks back nor dismounts. The damage context's draws use a scratch random: no
/// vanilla damage or knockback effect draws.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla reads the attributes as floats"
)]
fn stab_hit(
    world: &dyn BlockWorld,
    attacker: &StabAttacker,
    weapon: &ItemStack,
    (target, target_box): (EntityRef, Aabb),
    deal: &StabDeal,
) -> Option<StabHit> {
    if !(deal.deals_damage || deal.deals_knockback || deal.dismounts) {
        return None;
    }
    if attacker.wielder == Wielder::Mob {
        return Some(mob_stab_hit(
            world,
            attacker,
            weapon,
            (target, target_box),
            deal,
        ));
    }
    if !attackable(world, target) {
        return None;
    }
    let snapshot = &attacker.attacker;
    let mut random = JavaRandom::new(0);
    let source = item_damage_source(weapon, snapshot.id, false);
    let mut base = deal.damage;
    let victim = victim_facts(world, target);
    let enchanted = crate::enchant::modify_damage_filtered(
        "damage",
        &snapshot.weapon,
        Some(&victim),
        &source,
        base,
        &mut random,
    );
    let mut magic = enchanted - base;
    if !attacker.using_main_hand {
        let strength = snapshot.strength;
        magic *= strength;
        base *= 0.2 + strength * strength * 0.8;
    }
    let knockback = deal.deals_knockback.then(|| {
        f64::from(extra_knockback(
            snapshot,
            target,
            &source,
            false,
            &mut random,
        ))
    });
    Some(StabHit {
        target,
        target_box,
        source,
        damage: deal.deals_damage.then_some(base + magic),
        knockback,
        dismount: deal.dismounts,
        direction: yaw_direction(snapshot.yaw),
        magic: magic > 0.0,
        slot: deal.slot,
        weapon_damage: if is_living(world, target) {
            weapon_damage(weapon)
        } else {
            None
        },
    })
}

/// `LivingEntity.stabAttack` of a mob: the weapon's source (`mob_attack` without a
/// `damage_type`), the damage and `getKnockback` through the weapon's enchantments with the
/// attacker's facts, no strength scale and no durability (`hurtEnemy` alone wears nothing).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla reads the attributes as floats"
)]
fn mob_stab_hit(
    world: &dyn BlockWorld,
    attacker: &StabAttacker,
    weapon: &ItemStack,
    (target, target_box): (EntityRef, Aabb),
    deal: &StabDeal,
) -> StabHit {
    let me = EntityRef::Stored(attacker.attacker.id);
    let source = crate::entity::mob::attack::mob_damage_source(weapon, me);
    let mine = facts_from_world(world, me);
    let theirs = facts_from_world(world, target);
    let enchanted = |component: &str, value: f32| {
        crate::enchant::modify_damage_with(
            component,
            weapon,
            theirs.as_ref(),
            mine.as_ref(),
            mine.as_ref(),
            &source,
            value,
            &mut JavaRandom::new(0),
            Some(world),
        )
    };
    let damage = deal.deals_damage.then(|| enchanted("damage", deal.damage));
    let knockback = deal.deals_knockback.then(|| {
        let base = attacker.attacker.attack_knockback as f32;
        f64::from(enchanted("knockback", base) / 2.0)
    });
    StabHit {
        target,
        target_box,
        source,
        damage,
        knockback,
        dismount: deal.dismounts,
        direction: yaw_direction(attacker.attacker.yaw),
        magic: false,
        slot: deal.slot,
        weapon_damage: None,
    }
}

/// Whether a dismounting stab takes `target` off a vehicle: it rides one and its type is not
/// in `cannot_be_dismounted_by_item_usage`.
pub fn can_be_dismounted(world: &dyn BlockWorld, target: EntityRef) -> bool {
    match target {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .any(|p| p.entity_id == id && p.vehicle.is_some()),
        EntityRef::Stored(id) => world.context_ref().entities.get(id).is_some_and(|entity| {
            entity.base.vehicle.is_some()
                && !crate::entity::mob::tick::type_tagged(
                    entity.base.type_id,
                    "minecraft:cannot_be_dismounted_by_item_usage",
                )
        }),
    }
}

/// `KineticWeapon.getMotion` of a stab's target, blocks per tick: a player's known speed;
/// otherwise a passenger's root vehicle's, and a dragon part stands for its parent.
pub fn target_speed(world: &dyn BlockWorld, target: EntityRef) -> Vec3 {
    match target {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|p| p.entity_id == id)
            .map_or(Vec3::ZERO, |p| {
                riding::player_known_speed(world, id, p.vehicle, p.known_movement)
            }),
        EntityRef::Stored(id) => {
            let part = world.context_ref().entities.part(id);
            let id = part.map_or(id, |part| part.parent);
            riding::known_speed(world, root_vehicle(world, id))
        }
    }
}

/// The facts Lunge's requirements read of the jabbing player (B47): no vehicle, its gliding,
/// water, game mode and food.
fn user_facts(attacker: &StabAttacker) -> EntityFacts {
    let snapshot = &attacker.attacker;
    let mut facts = EntityFacts::at(EntityRef::Player(snapshot.id), snapshot.pos);
    facts.on_ground = snapshot.on_ground;
    facts.in_water = snapshot.in_water;
    facts.fall_flying = snapshot.fall_flying;
    facts.fall_distance = snapshot.fall_distance;
    facts.known_movement = attacker.known_movement;
    facts.player = Some(PlayerFactsPart {
        game_mode: if attacker.creative {
            plank_types::GameMode::Creative
        } else {
            plank_types::GameMode::Survival
        },
        food_level: attacker.food_level,
        saturation: 0.0,
        experience_level: 0,
        input: crate::entity::riding::RideInput::default(),
    });
    facts
}

/// The sound id of a component's sound holder.
fn holder_sound(holder: &plank_items::components::records::SoundHolder) -> Option<u32> {
    match holder {
        plank_items::registry::Holder::Reference(sound) => Some(sound.id()),
        plank_items::registry::Holder::Direct(direct) => {
            crate::interaction::consume::named_sound(&direct.sound_id.to_string())
        }
    }
}

/// The jab (`player_action` STAB after the handler's checks, B45; see the module
/// documentation): one [`AttackEffect::StabHit`] per target, Lunge's effects, the hit sound
/// ([`AttackEffect::StabHitSound`]), the attack sound to the others and the swing
/// ([`AttackEffect::StabSwing`]). Nothing without a `piercing_weapon` in the main hand.
/// Lunge is read from `getWeaponItem`, so a Riptide spin's trident has none.
pub fn stab(world: &dyn BlockWorld, attacker: &StabAttacker) -> Vec<AttackEffect> {
    let weapon = &attacker.stack;
    let Some(ComponentValue::PiercingWeapon(piercing)) = weapon.get(ComponentType::PIERCING_WEAPON)
    else {
        return Vec::new();
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla reads attack_damage as a float"
    )]
    let deal = StabDeal {
        damage: attacker.attacker.attack_damage as f32,
        deals_damage: true,
        deals_knockback: piercing.deals_knockback,
        dismounts: piercing.dismounts,
        slot: EquipmentSlot::Mainhand,
    };
    let mut out: Vec<AttackEffect> = targets(world, attacker, weapon)
        .into_iter()
        .filter_map(|target| stab_hit(world, attacker, weapon, target, &deal))
        .map(|hit| AttackEffect::StabHit(Box::new(hit)))
        .collect();
    // `onAttack` (the application resets the attack ticker), then `postPiercingAttack`.
    let mut random = JavaRandom::new(0);
    let rotation = (attacker.pitch, attacker.attacker.yaw);
    let lunging = &attacker.attacker.weapon;
    for effect in post_piercing_attack(lunging, &user_facts(attacker), rotation, &mut random) {
        out.push(match effect {
            PiercingEffect::ItemDamage(amount) => AttackEffect::WeaponDamage { amount },
            PiercingEffect::Exhaustion(amount) => AttackEffect::Exhaustion(amount),
            PiercingEffect::Impulse(impulse) => AttackEffect::Impulse(impulse),
            PiercingEffect::Sound {
                sound,
                volume,
                pitch,
            } => {
                let Some(sound) = sound_id(&sound) else {
                    continue;
                };
                AttackEffect::LevelSound {
                    sound,
                    except_attacker: false,
                    volume,
                    pitch,
                }
            }
        });
    }
    if let Some(sound) = piercing.hit_sound.as_ref().and_then(holder_sound) {
        out.push(AttackEffect::StabHitSound { sound });
    }
    if let Some(sound) = piercing.sound.as_ref().and_then(holder_sound) {
        out.push(AttackEffect::LevelSound {
            sound,
            except_attacker: true,
            volume: 1.0,
            pitch: 1.0,
        });
    }
    out.push(AttackEffect::StabSwing);
    out
}

/// The use start of a `kinetic_weapon` (B46, `KineticWeapon.makeSound`): its sound
/// (`item.spear.use`) at the entity to the others ([`LivingEvent::OthersSound`]).
pub fn use_start(ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let Some(ComponentValue::KineticWeapon(kinetic)) = stack.get(ComponentType::KINETIC_WEAPON)
    else {
        return;
    };
    let Some(sound) = kinetic.sound.as_ref().and_then(holder_sound) else {
        return;
    };
    let source = if ctx.is_player() {
        SoundSource::Players
    } else {
        SoundSource::Hostile
    };
    let pos = ctx.position();
    ctx.events().push(LivingEvent::OthersSound {
        sound,
        source,
        pos,
        volume: 1.0,
        pitch: 1.0,
        except_self: true,
    });
}

/// `recentKineticEnemies`: when each target was last stabbed by the current use (B46).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KineticMemory {
    /// The key of the current use (a new use forgets the contacts).
    use_start: Option<i64>,
    /// The targets and the game time of their last stab.
    contacts: Vec<(EntityRef, i64)>,
}

impl KineticMemory {
    /// The use with the key `use_start` (`startUsingItem` makes a new map).
    pub fn begin(&mut self, use_start: i64) {
        if self.use_start != Some(use_start) {
            self.use_start = Some(use_start);
            self.contacts.clear();
        }
    }

    /// The remembered stab contacts (`stabbedEntities`' source list).
    pub fn contacts(&self) -> &[(EntityRef, i64)] {
        &self.contacts
    }

    /// `wasRecentlyStabbed(target, cooldown)` at game time `now`.
    pub fn was_recently_stabbed(&self, target: EntityRef, now: i64, cooldown: i32) -> bool {
        self.contacts
            .iter()
            .find(|(entity, _)| *entity == target)
            .is_some_and(|(_, at)| now - at < i64::from(cooldown))
    }

    /// `rememberStabbedEntity(target)` at game time `now`.
    pub fn remember(&mut self, target: EntityRef, now: i64) {
        match self
            .contacts
            .iter_mut()
            .find(|(entity, _)| *entity == target)
        {
            Some(contact) => contact.1 = now,
            None => self.contacts.push((target, now)),
        }
    }
}

/// One use tick of a `kinetic_weapon` (B46, `ItemStack.onUseTick` → `damageEntities`): once
/// `delay_ticks` have passed, the charge is due this tick
/// ([`super::attack::WeaponMemory::kinetic_due`] = the ticks used); the application runs
/// [`kinetic_hits`] after the living tick. `remaining` is the use's remaining ticks before
/// this tick's countdown.
pub fn kinetic_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: &ItemStack,
    remaining: i32,
) {
    let _ = ctx;
    let Some(ComponentValue::KineticWeapon(kinetic)) = stack.get(ComponentType::KINETIC_WEAPON)
    else {
        return;
    };
    let duration = crate::interaction::item_use::use_duration(stack).unwrap_or(remaining);
    let used = duration - remaining;
    if used >= kinetic.delay_ticks {
        state.weapons.kinetic_due = Some(used);
    }
}

/// `KineticWeapon.Condition.test(ticksUsed, attackerSpeed, relativeSpeed, actionFactor)`.
fn condition_holds(
    condition: Option<&plank_items::components::deep::KineticCondition>,
    ticks: i32,
    attacker_speed: f64,
    relative_speed: f64,
    factor: f64,
) -> bool {
    condition.is_some_and(|c| {
        ticks <= c.max_duration_ticks
            && attacker_speed >= f64::from(c.min_speed) * factor
            && relative_speed >= f64::from(c.min_relative_speed) * factor
    })
}

/// The kinetic damage of a stab at `relative_speed` blocks per second: the base attack damage
/// plus `⌊relative × damage_multiplier⌋` (X2 S13: 6 b/s → 6, 10 b/s → 10 with an iron spear).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's (float) attribute and Mth.floor"
)]
pub fn kinetic_damage(base_attack_damage: f64, relative_speed: f64, multiplier: f32) -> f32 {
    let bonus = (relative_speed * f64::from(multiplier)).floor() as i32;
    #[allow(clippy::cast_precision_loss, reason = "a small int added to a float")]
    let bonus = bonus as f32;
    base_attack_damage as f32 + bonus
}

/// What the kinetic charge reads beyond the jab's facts (B46).
#[derive(Debug, Clone, PartialEq)]
pub struct KineticAttacker {
    /// The ray and stab facts (the used stack is the weapon; `using_main_hand` true when it
    /// is used in the main hand).
    pub stab: StabAttacker,
    /// The slot of the used stack.
    pub slot: EquipmentSlot,
    /// `getAttributeBaseValue(attack_damage)` (1 for players).
    pub base_attack_damage: f64,
    /// `getLookAngle`, the body's: the direction the speeds are projected on (the ray follows
    /// the head, [`StabAttacker::look`]; they differ for a mob).
    pub heading: Vec3,
    /// What tells this use from the next: another value forgets the contacts
    /// (`startUsingItem` makes a new map).
    pub use_key: i64,
}

/// `KineticWeapon.damageEntities` for the charge due after `ticks_used` ticks of use (B46):
/// per target on the ray (the used stack's reach) not stabbed in the last
/// `contact_cooldown_ticks` (remembered at game time `now`), the relative speed along the
/// look (blocks per second from the known movements; `target_speed` gives a target's) decides
/// the stab; [`AttackEffect::KineticHitEvent`] closes the list when a stab was made.
pub fn kinetic_hits(
    world: &dyn BlockWorld,
    attacker: &KineticAttacker,
    memory: &mut KineticMemory,
    ticks_used: i32,
    now: i64,
    target_speed: &dyn Fn(EntityRef) -> Vec3,
) -> Vec<AttackEffect> {
    let stack = &attacker.stab.stack;
    let Some(ComponentValue::KineticWeapon(kinetic)) = stack.get(ComponentType::KINETIC_WEAPON)
    else {
        return Vec::new();
    };
    memory.begin(attacker.use_key);
    if ticks_used < kinetic.delay_ticks {
        return Vec::new();
    }
    let ticks = ticks_used - kinetic.delay_ticks;
    let look = attacker.heading;
    let factor = attacker.stab.wielder.action_factor();
    let speed = |movement: Vec3| {
        dot(
            look,
            Vec3::new(movement.x * 20.0, movement.y * 20.0, movement.z * 20.0),
        )
    };
    let attacker_speed = speed(attacker.stab.known_speed);
    let mut out = Vec::new();
    for hit in targets(world, &attacker.stab, stack) {
        // `KineticWeapon.damageEntities` takes a dragon part's parent before its memory.
        let (target, target_box) = parent_of_part(world, hit);
        if memory.was_recently_stabbed(target, now, kinetic.contact_cooldown_ticks) {
            continue;
        }
        memory.remember(target, now);
        let relative = (attacker_speed - speed(target_speed(target))).max(0.0);
        let dismount = condition_holds(
            kinetic.dismount_conditions.as_ref(),
            ticks,
            attacker_speed,
            relative,
            factor,
        );
        let knockback = condition_holds(
            kinetic.knockback_conditions.as_ref(),
            ticks,
            attacker_speed,
            relative,
            factor,
        );
        let damage = condition_holds(
            kinetic.damage_conditions.as_ref(),
            ticks,
            attacker_speed,
            relative,
            factor,
        );
        if !(dismount || knockback || damage) {
            continue;
        }
        let deal = StabDeal {
            damage: kinetic_damage(
                attacker.base_attack_damage,
                relative,
                kinetic.damage_multiplier,
            ),
            deals_damage: damage,
            deals_knockback: knockback,
            dismounts: dismount,
            slot: attacker.slot,
        };
        if let Some(hit) = stab_hit(world, &attacker.stab, stack, (target, target_box), &deal) {
            out.push(AttackEffect::StabHit(Box::new(hit)));
        }
    }
    if !out.is_empty() {
        out.push(AttackEffect::KineticHitEvent);
    }
    out
}

#[cfg(test)]
mod tests;
