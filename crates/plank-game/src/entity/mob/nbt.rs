//! The mob disk codec (M11a design §5 MB, research M2.1): vanilla's key order with Paper's
//! keys kept, the `AgeableMob`, `Animal` and species keys, and `Brain` through the brain
//! codec.
//!
//! After the common keys: `LivingEntity` (`Health`, `HurtTime`, `DeathTime`,
//! `AbsorptionAmount`, the impulse context, `attributes`, `active_effects` when any,
//! `FallFlying`, `sleeping_pos` when sleeping, `Brain` always, `last_hurt_by_player` with its
//! memory time, `equipment` when any), `Mob` (`CanPickUpLoot`, `PersistenceRequired`,
//! `drop_chances` unless default, `leash`, `home_radius` and `home_pos`, `LeftHanded`,
//! `DeathLootTable` and `DeathLootTableSeed` when set, `NoAI` when true, Paper's
//! `Bukkit.Aware`), `AgeableMob` (`Age`, `ForcedAge`, `AgeLocked`), `Animal` (`InLove`,
//! `LoveCause`), then the species keys ([`super::species`]). Other keys (Paper's
//! `Paper.FrictionState` and `Paper.DespawnInPeacefulOverride`, `last_hurt_by_mob`, ...) stay
//! unknown keys of the base and are written back unchanged.
//!
//! Only the six reference species decode into records; every other mob type stays a static
//! entity, as before M11a.

use plank_data::registry::full_name;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::Mob;
use super::equipment::{DropChances, Equipment};
use super::species::{SPECIES_KEYS, Species};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::item::uuid_tag;
use crate::entity::{Entity, EntityBase, EntityKind};
use crate::living::impulse::ImpulseContext;
use crate::util::java_random::JavaRandom;

/// Paper's `Mth.square(16)` in `LivingEntity.readAdditionalSaveData`: the squared distance
/// within which a saved sleeping position is believed.
pub const MAX_SLEEPING_DISTANCE_SQR: f64 = 256.0;

/// The `LivingEntity`, `Mob`, `AgeableMob` and `Animal` keys the codec owns.
const MOB_KEYS: &[&str] = &[
    "Health",
    "HurtTime",
    "DeathTime",
    "AbsorptionAmount",
    "current_impulse_context_reset_grace_time",
    "current_explosion_impact_pos",
    "attributes",
    "active_effects",
    "FallFlying",
    "sleeping_pos",
    "Brain",
    "last_hurt_by_player",
    "last_hurt_by_player_memory_time",
    "equipment",
    "CanPickUpLoot",
    "PersistenceRequired",
    "drop_chances",
    "leash",
    "locator_bar_icon",
    "home_radius",
    "home_pos",
    "LeftHanded",
    "DeathLootTable",
    "DeathLootTableSeed",
    "NoAI",
    "Bukkit.Aware",
    "Age",
    "ForcedAge",
    "AgeLocked",
    "InLove",
    "LoveCause",
];

/// Decodes the stored mob `stored` of type `name` (`type_id`) into a record, `None` when it
/// is not a simulated mob (it then stays a static entity, as before M11a) or has no valid
/// `Pos`. The constructor's draws come from `e` first (design D5: they happen even though the
/// keys replace what they drew; a compound without `UUID` or `Rotation` keeps the drawn
/// ones). Its id is 0: the caller assigns one.
pub fn decode(
    stored: &Compound,
    name: &str,
    type_id: i32,
    e: &mut JavaRandom,
) -> Option<Box<Entity>> {
    let _ = name;
    let species = Species::for_type(type_id);
    if !species.has_runtime_codec() {
        return None;
    }
    let owned: Vec<&str> = MOB_KEYS
        .iter()
        .chain(SPECIES_KEYS)
        .chain(super::kinds::species_keys(&species))
        .copied()
        .collect();
    let mut base = crate::entity::nbt::decode_common(stored, type_id, &owned)?;
    crate::entity::data::sync_loaded_name(&mut base);
    let mut entity = super::spawn::construct(0, type_id, base.pos, e);
    // `LivingEntity`'s constructor calls `setHealth(maxHealth)`: where that leaves the synched
    // value dirty, it stays dirty when the load brings it back to the default (a size 1 cube),
    // and the first tracker pass sends it. The decoded base below replaces the constructor's.
    let health_slot = crate::entity::data::index(type_id, "DATA_HEALTH_ID")
        .filter(|&slot| entity.base.data.is_dirty_at(slot));
    if !stored.contains_key("UUID") {
        base.uuid = entity.base.uuid;
    }
    base.width = entity.base.width;
    base.height = entity.base.height;
    entity.base = base;
    // Paper's `Paper.SpawnReason` (the Bukkit enum name): owned by the record, no longer
    // an unknown key. A name Paper does not have leaves it unset for the load default.
    if let Some(name) = stored.string("Paper.SpawnReason") {
        entity.base.spawn_reason = crate::hooks::SpawnReason::from_paper_name(name);
        entity.base.unknown.remove("Paper.SpawnReason");
    }
    if let EntityKind::Mob(mob) = &mut entity.kind {
        load_live(&mut entity.base, mob, stored, type_id, e);
    }
    super::spawn::sync_data(&mut entity);
    if let Some(slot) = health_slot {
        entity.base.data.mark_dirty(slot);
    }
    // `Entity.load`'s default: without a saved (valid) reason the mob takes the mob-spawner,
    // animal/fish or `DEFAULT` reason Paper assigns, and saves it from then on.
    entity.base.spawn_reason = Some(super::despawn::paper_spawn_reason(&entity));
    if let EntityKind::Mob(mob) = &entity.kind
        && mob.mob.sleeping_pos.is_some()
    {
        super::sync_sleep_data(type_id, &mut entity.base.data, mob.mob.sleeping_pos);
    }
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    // A baby's box, or a species' scaled one (ES: the slime's size; FI: the salmon's size, the
    // pufferfish's puff), scaled by the loaded `minecraft:scale` (`getDimensions`).
    let (width, height) = super::box_dimensions(mob, type_id);
    entity.base.width = width;
    entity.base.height = height;
    Some(Box::new(entity))
}

/// `Entity.load`'s living, mob and species keys on a live mob: the body rotation first (the
/// loaded rotation is also the head's and the body's), then the keys. The constructor does
/// not run, so nothing is drawn for the UUID, the yaw or the species fields.
pub(crate) fn load_live(
    base: &mut EntityBase,
    mob: &mut Mob,
    stored: &Compound,
    type_id: i32,
    e: &mut JavaRandom,
) {
    let yaw = base.yaw;
    mob.mob.body.head_yaw = yaw;
    mob.mob.body.old_head_yaw = yaw;
    mob.mob.body.body_yaw = yaw;
    mob.mob.body.old_body_yaw = yaw;
    load(mob, stored, type_id, e);
    super::kinds::wolf::after_load(mob);
    // Paper reads a sleeping position only within 16 blocks of the loaded position. The bed
    // is checked by the first tick, or at once by a later load
    // ([`crate::entity::nbt::load_into`]).
    mob.mob.sleeping_pos = mob.mob.sleeping_pos.filter(|bed| {
        let (dx, dy, dz) = (
            base.pos.x - f64::from(bed.x),
            base.pos.y - f64::from(bed.y),
            base.pos.z - f64::from(bed.z),
        );
        dx * dx + dy * dy + dz * dz < MAX_SLEEPING_DISTANCE_SQR
    });
    // M11d TT: `Turtle.readAdditionalSaveData` falls back to the mob's block position
    // when the egg's home is missing (the species codec has no position).
    if let Species::Turtle(turtle) = &mut mob.species
        && !stored.contains_key("home_pos")
    {
        turtle.home_pos = crate::entity::ai::goal::target::block_of(base.pos);
    }
}

/// `readAdditionalSaveData` of the living, mob, ageable, animal and species keys. A `Brain`
/// key rebuilds the brain from scratch (new behaviors, new sensor delays drawn from `e`, design
/// D5 and research A6.1) before its memories are restored.
fn load(mob: &mut Mob, stored: &Compound, type_id: i32, e: &mut JavaRandom) {
    // ES: `AbstractCubeMob.readAdditionalSaveData` sets the size before the living keys.
    super::kinds::slime::read_size(mob, stored);
    let living = &mut mob.living;
    living.absorption = stored
        .float("AbsorptionAmount")
        .filter(|a| !a.is_nan())
        .unwrap_or(0.0)
        .max(0.0);
    living.attributes.load(stored);
    living.effects = living.effects.reloaded(stored);
    let max = living.max_health();
    let health = stored.float("Health").unwrap_or(max);
    living.health = if health.is_nan() {
        max
    } else {
        health.clamp(0.0, max)
    };
    living.hurt_time = i32::from(stored.short("HurtTime").unwrap_or(0));
    living.death_time = i32::from(stored.short("DeathTime").unwrap_or(0));
    living.fall_flying = stored.boolean("FallFlying").unwrap_or(false);
    load_waypoint_icon(living, stored);
    living.impulse = ImpulseContext::from_nbt(stored);
    // `LivingEntity.readAdditionalSaveData`: the sleeping position ([`load_live`] drops one
    // that is too far).
    mob.mob.sleeping_pos = stored
        .get("sleeping_pos")
        .and_then(crate::entity::nbt::block_pos);
    if let (Some(brain), Some(ai)) = (stored.compound("Brain"), mob.ai.as_deref_mut())
        && ai.brain.is_some()
    {
        let mut fresh = crate::entity::ai::MobAi::default();
        super::kinds::register_goals(&mob.species, &mut fresh, type_id);
        ai.brain = fresh.brain;
        if let Some(state) = ai.brain.as_deref_mut() {
            state.delay_sensors(e);
            crate::entity::ai::brain::nbt::decode(brain, state);
        }
    }
    let state = &mut mob.mob;
    state.last_hurt_by_player = read_uuid(stored, "last_hurt_by_player").map(|uuid| {
        (
            uuid,
            -1,
            stored.int("last_hurt_by_player_memory_time").unwrap_or(0),
        )
    });
    state.equipment = Equipment::from_nbt(stored);
    state.last_sent_equipment = Equipment::default();
    state.can_pick_up_loot = stored.boolean("CanPickUpLoot").unwrap_or(false);
    state.persistence_required = stored.boolean("PersistenceRequired").unwrap_or(false);
    state.drop_chances = DropChances::from_nbt(stored);
    state.leash = crate::entity::leash::LeashData::from_nbt(stored);
    let radius = stored.int("home_radius").unwrap_or(-1);
    state.home = (radius >= 0).then(|| {
        let pos = stored
            .get("home_pos")
            .and_then(crate::entity::nbt::block_pos)
            .unwrap_or(BlockPos::new(0, 0, 0));
        (pos, radius)
    });
    state.left_handed = stored.boolean("LeftHanded").unwrap_or(false);
    state.death_loot_table = stored.string("DeathLootTable").map(|table| {
        (
            full_name(table).into_owned(),
            stored.long("DeathLootTableSeed").unwrap_or(0),
        )
    });
    state.no_ai = stored.boolean("NoAI").unwrap_or(false);
    state.aware = stored.boolean("Bukkit.Aware").unwrap_or(true);
    // M11c1 MR: `canBeABaby` guards the age keys (the camel husk and the zombie nautilus).
    let can_be_a_baby = mob.species.can_be_a_baby();
    if let Some(ageable) = &mut state.ageable {
        if can_be_a_baby {
            // M11d FR: the tadpole's own `Age` shadows `AgeableMob`'s (its species codec
            // reads it); the shared age stays 0.
            if !matches!(mob.species, Species::Tadpole(_)) {
                ageable.age = stored.int("Age").unwrap_or(0);
            }
            ageable.forced_age = stored.int("ForcedAge").unwrap_or(0);
            ageable.age_locked = stored.boolean("AgeLocked").unwrap_or(false);
        }
        ageable.in_love = stored.int("InLove").unwrap_or(0);
        ageable.love_cause = read_uuid(stored, "LoveCause");
    }
    mob.species.load(stored);
    // M11d HA: the legacy `SaddleItem`/`ArmorItem` horse keys.
    super::kinds::horse::convert_legacy_equipment(mob, stored);
    // M11d LL: the legacy `DecorItem` llama carpet.
    super::kinds::llama::convert_legacy_equipment(mob, stored);
    // M11d FO: `Fox.readAdditionalSaveData` ends with `setTargetGoals` (the variant's prey).
    super::kinds::fox::after_load(mob);
    // M11c1 IP: `Pillager.readAdditionalSaveData` ends with `setCanPickUpLoot(true)`.
    if matches!(mob.species, Species::Pillager(_)) {
        mob.mob.can_pick_up_loot = true;
    }
    // M11c1 PG: the piglins' `CanPickUpLoot` default and the baby's speed bonus.
    super::kinds::piglin::after_load(mob, stored);
    // M11d RB: `setVariant`'s killer bunny side effects after a load.
    super::kinds::rabbit::after_load(mob);
    // M11c1 PH: `Phantom.readAdditionalSaveData`'s `setPhantomSize`.
    super::kinds::phantom::after_load(mob, stored);
    // `Zombie.readAdditionalSaveData` calls `setBaby(IsBaby)`, which looks the movement speed
    // up and removes the baby bonus before adding it back for a baby: an adult's speed instance
    // exists too, so its pairing sends it.
    if let Some(baby) = mob.species.zombie().map(|zombie| zombie.baby) {
        let attributes = &mut mob.living.attributes;
        attributes.remove_modifier("minecraft:movement_speed", "minecraft:baby");
        if baby {
            attributes.add_modifier(
                "minecraft:movement_speed",
                AttributeModifier::new("minecraft:baby", 0.5, Operation::AddMultipliedBase),
                false,
            );
        }
    }
}

/// `LivingEntity.readAdditionalSaveData`'s `locator_bar_icon`.
fn load_waypoint_icon(living: &mut crate::living::LivingState, stored: &Compound) {
    living.waypoint_icon =
        crate::living::WaypointIcon::from_compound(stored.compound("locator_bar_icon"));
}

/// Writes the mob's keys (`addAdditionalSaveData`) after the common keys of `base`.
pub fn encode(out: &mut Compound, base: &EntityBase, mob: &Mob) {
    // Paper's `Entity.saveWithoutId` stamp: the spawn reason's Bukkit name.
    if let Some(reason) = base.spawn_reason {
        out.insert("Paper.SpawnReason", reason.paper_name());
    }
    let living = &mob.living;
    out.insert("Health", Tag::Float(living.health));
    out.insert("HurtTime", Tag::Short(short(living.hurt_time)));
    out.insert("DeathTime", Tag::Short(short(living.death_time)));
    out.insert("AbsorptionAmount", Tag::Float(living.absorption));
    living.impulse.write_nbt(out);
    living.attributes.write_nbt(out);
    living.effects.write_nbt(out);
    out.insert("FallFlying", living.fall_flying);
    living.waypoint_icon.write_into(out);
    if let Some(pos) = mob.mob.sleeping_pos {
        out.insert("sleeping_pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
    }
    let mut brain =
        crate::entity::ai::brain::nbt::encode(mob.ai.as_deref().and_then(|ai| ai.brain.as_deref()));
    if !brain.contains_key("memories") {
        brain.insert("memories", Compound::new());
    }
    out.insert("Brain", brain);
    let state = &mob.mob;
    if let Some((uuid, _, memory)) = state.last_hurt_by_player
        && uuid != 0
    {
        out.insert("last_hurt_by_player", uuid_tag(uuid));
        out.insert("last_hurt_by_player_memory_time", memory);
    }
    state.equipment.write_nbt(out);
    out.insert("CanPickUpLoot", state.can_pick_up_loot);
    out.insert("PersistenceRequired", state.persistence_required);
    state.drop_chances.write_nbt(out);
    if let Some(leash) = &state.leash {
        leash.write_nbt(out);
    }
    if let Some((pos, radius)) = state.home {
        out.insert("home_radius", radius);
        out.insert("home_pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]));
    }
    out.insert("LeftHanded", state.left_handed);
    if let Some((table, seed)) = &state.death_loot_table {
        out.insert("DeathLootTable", table.as_str());
        if *seed != 0 {
            out.insert("DeathLootTableSeed", *seed);
        }
    }
    if state.no_ai {
        out.insert("NoAI", true);
    }
    out.insert("Bukkit.Aware", state.aware);
    if let Some(ageable) = &state.ageable {
        if mob.species.can_be_a_baby() {
            // M11d FR: the tadpole's species codec writes its own `Age`.
            if !matches!(mob.species, Species::Tadpole(_)) {
                out.insert("Age", ageable.age);
                out.insert("ForcedAge", ageable.forced_age);
            }
            out.insert("AgeLocked", ageable.age_locked);
        }

        // `Animal`'s keys: an `AgeableWaterCreature` has none (AQ), and neither has the
        // villager or the wandering trader (`AbstractVillager` is an `AgeableMob`, not an
        // `Animal`; Paper saves no `InLove` for them).
        if !mob.species.is_ageable_water_creature()
            && !matches!(
                mob.species,
                Species::SulfurCube(_) | Species::Villager(_) | Species::WanderingTrader(_)
            )
        {
            out.insert("InLove", ageable.in_love);
            if let Some(cause) = ageable.love_cause {
                out.insert("LoveCause", uuid_tag(cause));
            }
        }
    }
    mob.species.save(out);
}

/// A counter saved as a short, as vanilla narrows it.
fn short(value: i32) -> i16 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (short) cast")]
    let narrowed = value as i16;
    narrowed
}

/// A UUID stored as an int array of four.
fn read_uuid(stored: &Compound, key: &str) -> Option<u128> {
    match stored.int_array(key)? {
        parts @ [_, _, _, _] => Some(parts.iter().fold(0u128, |acc, part| {
            (acc << 32) | u128::from(part.cast_unsigned())
        })),
        _ => None,
    }
}
