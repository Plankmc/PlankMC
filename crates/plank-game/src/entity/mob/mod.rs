//! Mobs (M11a design §3.1): the mob record ([`Mob`]) of [`crate::entity::EntityKind::Mob`],
//! its context during its own tick ([`MobCtx`]) and the parts every mob rule shares.
//!
//! The record keeps what other rules read and write while this mob's AI is out (health and
//! damage, the target, equipment, the body, age and love, `noActionTime`); only the
//! [`crate::entity::ai::MobAi`] leaves it during the mob's own tick (the detach pattern,
//! design D16). Code outside the tick that must write to a detached AI pushes an
//! [`state::AiNote`] to [`state::MobState::ai_inbox`].
//!
//! Every removal of a mob goes through [`remove_mob`], which emits Paper's `EntityRemoveEvent`
//! post-event.
//!
//! Modules and owners (design §5): [`state`], [`species`], [`nbt`], [`living`], [`spawn`],
//! [`equipment`] (MB); [`tick`], [`death`], [`sounds`], [`push`] (LT); [`breeding`] (GL);
//! [`drops`], [`attack`] (DR); [`pickup`], [`convert`] (ZS); [`kinds`] (SK dispatch, one file
//! per species).

pub mod anger;
pub mod attack;
pub mod breeding;
pub mod bucket;
#[cfg(test)]
mod c1_seam_tests;
pub mod convert;
pub mod crossbow;
pub mod death;
pub mod despawn;
pub mod drops;
pub mod egg_config;
pub mod equipment;
pub mod equipment_shear;
pub mod held;
pub mod inventory;
pub mod kinds;
pub mod leash;
pub mod living;
#[cfg(test)]
mod look_override_tests;
pub mod natural;
pub mod nbt;
pub mod pickup;
pub mod placement;
pub mod push;
pub mod saddle;
pub mod shoulder;
#[cfg(test)]
mod sleep_tests;
pub mod sounds;
pub mod spawn;
pub mod spawn_data;
pub mod species;
pub mod stab;
pub mod state;
pub mod steer;
pub mod step_sounds;
pub mod tame;
#[cfg(test)]
mod tests;
pub mod tick;
#[cfg(test)]
pub(crate) mod trace;
pub mod variant;

use std::sync::Arc;

use plank_data::shapes::Aabb;
use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, GameMode, Vec3};

use crate::entity::ai::path::node::NodeArena;
use crate::entity::ai::{LivingFacts, MobAi};
use crate::entity::events::EntityEvent;
use crate::entity::index::IndexEntry;
use crate::entity::players::{HitKnockback, PlayerHit, PlayerPort};
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::hooks::{GameHooks, TargetReason};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::difficulty::DifficultyInstance;
use crate::world::events::SoundSource;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::{BlockWorld, Environment, PlayerFacts, Rules};
use species::Species;
use state::MobState;

/// One mob (`Mob` and its subclasses' fields): the record of
/// [`crate::entity::EntityKind::Mob`].
#[derive(Debug, Clone, PartialEq)]
pub struct Mob {
    /// `LivingEntity`'s state; stays in the record, always.
    pub living: crate::living::LivingState,
    /// `Mob`'s own state; stays in the record, always.
    pub mob: MobState,
    /// The species and its own fields; stays in the record, always.
    pub species: Species,
    /// The AI: `None` only while this mob's own tick runs (detached).
    pub ai: Option<Box<MobAi>>,
}

impl Mob {
    /// The tame owner's UUID for the ownable species (`TamableAnimal` and the abstract
    /// horse family, `OwnableEntity.getOwner`'s UUID), `None` for every other kind.
    pub fn owner_uuid(&self) -> Option<u128> {
        match &self.species {
            Species::Wolf(data) => data.tame.owner,
            Species::Cat(data) => data.tame.owner,
            Species::Parrot(data) => data.tame.owner,
            Species::Nautilus(data) => data.base.tame.owner,
            Species::ZombieNautilus(data) => data.base.tame.owner,
            // The camel family is `AbstractHorse` too (its own `Owner`, not the
            // `HorseData` the other horse kinds embed), and the vex is ownable.
            Species::Camel(data) => data.camel.owner(),
            Species::CamelHusk(data) => data.camel.owner(),
            Species::Vex(data) => data.owner,
            _ => kinds::abstract_horse::with_horse(self, |horse| horse.tame.owner).flatten(),
        }
    }

    /// The owner of a tamable animal (`TamableAnimal`: the wolf, the cat, the parrot and the
    /// two nautiluses; the horse family is ownable but no tamable animal).
    pub fn tamable_owner(&self) -> Option<u128> {
        match &self.species {
            Species::Wolf(data) => data.tame.owner,
            Species::Cat(data) => data.tame.owner,
            Species::Parrot(data) => data.tame.owner,
            Species::Nautilus(data) => data.base.tame.owner,
            Species::ZombieNautilus(data) => data.base.tame.owner,
            _ => None,
        }
    }

    /// `isBaby`: a zombie's baby flag, or an ageable mob's negative age.
    pub fn is_baby(&self) -> bool {
        match (&self.species, self.species.zombie()) {
            // ZF: every zombie kind.
            (_, Some(data)) => data.baby,
            (Species::Zoglin(data), None) => data.baby,
            // M11c1 PG: the piglin's own flag.
            (Species::Piglin(data), None) => data.baby,
            // M11c1 MR: `canBeABaby` is false for the camel husk and the zombie nautilus.
            (species, None) if !species.can_be_a_baby() => false,
            _ => self.mob.ageable.is_some_and(|ageable| ageable.age < 0),
        }
    }

    /// `getSoundSource`: hostile for every `Enemy`, neutral for every other mob.
    pub fn sound_source(&self) -> SoundSource {
        // M11d RB: the killer bunny is hostile (`Rabbit.getSoundSource`).
        if let Species::Rabbit(data) = &self.species
            && data.variant == crate::entity::mob::kinds::rabbit::RabbitVariant::Evil
        {
            return SoundSource::Hostile;
        }
        // `Mob.getSoundSource`: every `Enemy` is hostile, the ones that are not `Monster`s
        // too (the hoglin, the cubes, the ghast, the phantom and the shulker); the ender
        // dragon overrides it to hostile as well.
        if self.species.is_monster()
            || matches!(
                self.species,
                Species::Hoglin(_)
                    | Species::MagmaCube(_)
                    | Species::Ghast(_)
                    | Species::Phantom(_)
                    | Species::Shulker(_)
                    | Species::EnderDragon(_)
            )
        {
            SoundSource::Hostile
        } else {
            SoundSource::Neutral
        }
    }

    /// The item id in `slot`.
    pub fn item_id(&self, slot: EquipmentSlot) -> ItemId {
        self.mob.equipment.get(slot).item()
    }
}

/// `Pose.STANDING` and `Pose.SLEEPING`'s enum ids.
pub(crate) const POSE_STANDING: i32 = 0;
const POSE_SLEEPING: i32 = 2;

/// `LivingEntity.setPosToBed`'s extra height above the bed's sleep height.
const SLEEP_HEIGHT_OFFSET: f64 = 0.125;

/// `OptionalStreamCodec` of `BlockPos.STREAM_CODEC`: a present flag byte, then the packed
/// position as a big-endian long.
fn optional_block_pos(pos: Option<BlockPos>) -> Vec<u8> {
    let Some(pos) = pos else {
        return vec![0];
    };
    let packed = (i64::from(pos.x & 0x3FF_FFFF) << 38)
        | (i64::from(pos.z & 0x3FF_FFFF) << 12)
        | i64::from(pos.y & 0xFFF);
    let mut out = vec![1];
    out.extend_from_slice(&packed.to_be_bytes());
    out
}

/// `setPose(SLEEPING or STANDING)` and `setSleepingPos`: the two synched values the clients lie
/// the mob down by. A value that held another one is overwritten with the default's wire form,
/// not cleared, so the change is always packed and sent.
pub(crate) fn sync_sleep_data(
    type_id: i32,
    data: &mut crate::entity::data::SynchedData,
    bed: Option<BlockPos>,
) {
    use crate::entity::data::{DataValue, index};
    if let Some(slot) = index(type_id, "DATA_POSE") {
        let id = if bed.is_some() {
            POSE_SLEEPING
        } else {
            POSE_STANDING
        };
        if id != POSE_STANDING || data.get(slot).is_some() {
            data.set(slot, DataValue::Int(id));
        }
    }
    if let Some(slot) = index(type_id, "SLEEPING_POS_ID")
        && (bed.is_some() || data.get(slot).is_some())
    {
        data.set(slot, DataValue::Encoded(optional_block_pos(bed)));
    }
}

/// `LivingEntity.setPosToBed`'s point over the bed at `bed`.
fn lying_pos(bed: BlockPos, sleep_height: f64) -> Vec3 {
    Vec3::new(
        f64::from(bed.x) + 0.5,
        sleep_height + SLEEP_HEIGHT_OFFSET,
        f64::from(bed.z) + 0.5,
    )
}

/// `state` with the property `name` set to `value`, keeping every other property (unlike
/// [`plank_data::blocks::Block::state_with`], which starts from the block's default state).
fn with_property(state: u16, name: &str, value: &str) -> Option<u16> {
    let block = plank_data::blocks::block_of_state(state)?;
    let mut properties = block.property_values(state)?;
    for (key, current) in &mut properties {
        if *key == name {
            *current = value;
        }
    }
    block.state_with(&properties)
}

/// The box and eye height of a mob of type `type_id` (`getDefaultDimensions`): the type's/// dimensions, or the species' baby dimensions (zombie and husk 0.49 × 0.98, cow 0.45 × 0.7,
/// chicken 0.3 × 0.4, armadillo the adult's × 0.6, squids 0.5 × 0.5, pig 0.45 × 0.45, sheep
/// 0.45 × 0.65, turtle the adult's × 0.3; other ageable types the adult's × 0.5).
pub fn dimensions(type_id: i32, species: &Species, baby: bool) -> (f32, f32, f32) {
    let (width, height, eye) = crate::entity::types::info(type_id)
        .map_or((0.0, 0.0, 0.0), |info| {
            (info.width, info.height, info.eye_height)
        });
    // M11c1 GS: a shulker's eyes rise with its peek on the floor.
    if let Some(eye) = kinds::shulker::eye_height(species, eye) {
        return (width, height, eye);
    }
    // M11c1 PH: a phantom's box scales with its size.
    if let Some(scaled) = kinds::phantom::scaled(species, (width, height, eye)) {
        return scaled;
    }
    // ES, CU: a cube's dimensions scale with its size (`getDefaultDimensions`).
    if let Some(cube) = species.cube() {
        return kinds::slime::scaled(cube, (width, height, eye));
    }
    // A baby camel's standing and sitting boxes are explicit (`Camel`).
    if baby && let Species::Camel(data) = species {
        return if data.camel.sitting() {
            (0.95, 0.425, 0.41)
        } else {
            (0.95, 1.4, 1.38)
        };
    }
    // M11c1 MR: a sitting camel's box.
    if let Some(sitting) = kinds::camel::sitting_dimensions(species, width, height) {
        return sitting;
    }
    // M11c2 WD: the warden's digging box.
    if let Some(digging) = kinds::warden::pose_dimensions(species, (width, height, eye)) {
        return digging;
    }
    // M11d SN: a digging sniffer's shorter box (`DIGGING_DIMENSIONS`, scaled by age).
    if let Species::Sniffer(data) = species {
        return kinds::sniffer::dimensions(data.state, baby, (width, height, eye));
    }

    if !baby {
        // FI: the salmon's size and the pufferfish's puff scale the type's box.
        let scale = kinds::fish::dimension_scale(species);
        if (scale - 1.0).abs() > f32::EPSILON {
            return (width * scale, height * scale, eye * scale);
        }
        return (width, height, eye);
    }
    match species {
        // ZF: the drowned's too.
        Species::Zombie(_) | Species::Drowned(_) => (0.49, 0.98, 0.775),
        Species::Husk(_) => (0.49, 0.98, 0.825),
        Species::ZombieVillager(_) => (0.49, 0.98, 0.67),
        Species::ZombifiedPiglin(_) | Species::Piglin(_) => (0.49, 0.98, 0.78),
        // M11d DM: `MushroomCow.BABY_DIMENSIONS`, the same box as the cow's.
        Species::Cow(_) | Species::Mooshroom(_) => (0.45, 0.7, 0.69),
        // M11d DM: `Dolphin.BABY_DIMENSIONS` (the type's box scaled 0.65, eye 0.09375).
        Species::Dolphin(_) => (
            width * kinds::dolphin::BABY_SCALE,
            height * kinds::dolphin::BABY_SCALE,
            kinds::dolphin::BABY_EYE_HEIGHT,
        ),
        Species::Chicken(_) => (0.3, 0.4, 0.281_25),
        Species::Armadillo(_) => (width * 0.6, height * 0.6, 0.218_75),
        Species::Squid(_) | Species::GlowSquid(_) => (0.5, 0.5, 0.37),
        Species::Pig(_) => (0.45, 0.45, 0.406_25),
        Species::Sheep(_) => (0.45, 0.65, 0.656_25),
        Species::Hoglin(_) | Species::Zoglin(_) => (0.75, 0.85, 0.625),
        // M11c1 NF: `Strider.BABY_DIMENSIONS`.
        Species::Strider(_) => (0.45, 0.85, 0.4375),
        // M11d CT: `Cat.BABY_DIMENSIONS` and `Ocelot.BABY_DIMENSIONS`.
        Species::Cat(_) | Species::Ocelot(_) => (0.3, 0.35, 0.343_75),
        // M11d FR: a tadpole is always a baby but has its own small box, not a frog's half.
        Species::Tadpole(_) => (width, height, eye),
        // M11d FO: `Fox.BABY_DIMENSIONS` (the type's box scaled 0.6, eye 0.34375).
        Species::Fox(_) => (width * 0.6, height * 0.6, 0.343_75),
        // M11d TT: `Turtle.BABY_DIMENSIONS` (the type's box and eye scaled 0.3).
        Species::Turtle(_) => (
            width * kinds::turtle::BABY_SCALE,
            height * kinds::turtle::BABY_SCALE,
            eye * kinds::turtle::BABY_SCALE,
        ),
        // M11d RB: `Rabbit.BABY_DIMENSIONS`.
        Species::Rabbit(_) => (0.24, 0.4, 0.39),
        // M11e VC: `Villager.BABY_DIMENSIONS`.
        Species::Villager(_) => (0.49, 0.98, 0.63),
        // M11d PN: `Panda.BABY_DIMENSIONS` (the type's box scaled 0.5, eye 0.28125).
        Species::Panda(_) => (width * 0.5, height * 0.5, 0.281_25),
        // M11d GT: `Goat.BABY_DIMENSIONS` and `PolarBear.BABY_DIMENSIONS`.
        Species::Goat(_) => (0.45, 0.65, 0.593_75),
        Species::PolarBear(_) => (0.7, 0.7, 0.343_75),
        // `Axolotl.BABY_DIMENSIONS`.
        Species::Axolotl(_) => (0.375, 0.21, 0.09375),
        // The horse family's `BABY_DIMENSIONS` (the type's box scaled 0.7).
        Species::Horse(_) | Species::SkeletonHorse(_) | Species::ZombieHorse(_) => {
            (width * 0.7, height * 0.7, eye * 0.7)
        }
        // M11d HG: `HappyGhast.BABY_DIMENSIONS` (the type's box scaled 0.2375, eye 0.46875).
        Species::HappyGhast(_) => (
            width * kinds::happy_ghast::BABY_SCALE,
            height * kinds::happy_ghast::BABY_SCALE,
            kinds::happy_ghast::BABY_EYE_HEIGHT,
        ),
        _ => (width * 0.5, height * 0.5, eye * 0.5),
    }
}

/// `LivingEntity.getScale`: the mob's `minecraft:scale` value as a float (the attribute
/// map clamps it to the official 0.0625..=16 range; a supplier without the attribute
/// answers the attribute's default 1).
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla narrows the attribute value to a float"
)]
pub fn scale_of(mob: &Mob) -> f32 {
    mob.living
        .attributes
        .value(crate::attribute::definitions::names::SCALE) as f32
}

/// `LivingEntity.getDimensions(pose)`: [`dimensions`] (the mob's default dimensions for
/// its pose, baby state and species state) scaled by its `getScale` — box, eye height
/// and attachments all follow the scale.
pub fn scaled_dimensions(
    type_id: i32,
    species: &Species,
    baby: bool,
    scale: f32,
) -> (f32, f32, f32) {
    let (width, height, eye) = dimensions(type_id, species, baby);
    (width * scale, height * scale, eye * scale)
}

/// `LivingEntity.SLEEPING_DIMENSIONS`: the width, height and eye height of a sleeping body.
const SLEEPING_SIZE: f32 = 0.2;

/// `LivingEntity.getDimensions(pose).eyeHeight` of a mob record: a sleeping mob's
/// pose is `SLEEPING_DIMENSIONS` (fixed 0.2 × 0.2, eye 0.2, never scaled); every
/// other pose is [`scaled_dimensions`]' eye (species pose and baby dimensions,
/// times the `minecraft:scale` attribute).
pub fn mob_eye_height(mob: &Mob, type_id: i32) -> f32 {
    if mob.mob.sleeping_pos.is_some() {
        return SLEEPING_SIZE;
    }
    scaled_dimensions(type_id, &mob.species, mob.is_baby(), scale_of(mob)).2
}

/// `Entity.getEyeHeight` of a stored record: a mob's [`mob_eye_height`], an armor
/// stand's own dimensions, and every other kind's type eye height (a non-living
/// entity's dimensions are its type's, with no age or scale scaling).
pub fn eye_height_of(entity: &crate::entity::Entity) -> f32 {
    match &entity.kind {
        crate::entity::EntityKind::Mob(mob) => mob_eye_height(mob, entity.base.type_id),
        crate::entity::EntityKind::Static(stored)
            if stored.kind() == Some(crate::entity::static_entity::StaticKind::ArmorStand) =>
        {
            crate::entity::static_entity::armor_stand::eye_height(stored, entity.base.type_id)
        }
        crate::entity::EntityKind::Interaction(interaction) => interaction.eye_height(),
        _ => crate::entity::types::info(entity.base.type_id).map_or(0.0, |info| info.eye_height),
    }
}

/// The box (`width`, `height`) a mob record should have now: its scaled dimensions,
/// with a shulker's height following its peek, as its tick sets it.
pub fn box_dimensions(mob: &Mob, type_id: i32) -> (f32, f32) {
    box_dimensions_at(mob, type_id, scale_of(mob))
}

/// The box of `mob` when its `minecraft:scale` is `scale`: `LivingEntity.getDimensions`
/// (the default dimensions times the scale; a shulker's height follows its peek; a sleeping
/// body is [`SLEEPING_SIZE`], unscaled).
pub fn box_dimensions_at(mob: &Mob, type_id: i32, scale: f32) -> (f32, f32) {
    if mob.mob.sleeping_pos.is_some() {
        return (SLEEPING_SIZE, SLEEPING_SIZE);
    }
    let (width, mut height, _) = scaled_dimensions(type_id, &mob.species, mob.is_baby(), scale);
    if let Some(peek_height) = kinds::shulker::box_height(&mob.species, scale) {
        height = peek_height;
    }
    (width, height)
}

/// `Entity.refreshDimensions` of a mob record: its box becomes [`box_dimensions`].
pub fn refresh_dimensions(entity: &mut Entity) {
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let (width, height) = box_dimensions(mob, entity.base.type_id);
    entity.base.width = width;
    entity.base.height = height;
}

/// [`refresh_dimensions`] on the stored mob `id`, with its index entry updated.
pub fn refresh_dimensions_world(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    refresh_dimensions(entity);
    world.context().entities.moved(id);
}

/// A mob's eye height above its feet as the level reads it: the oracle traces show the eye
/// height as the double of its decimal (1.74 and 1.62, not the float's widening
/// 1.7400000095367432), which the look pitch shows in its last bit.
pub fn eye_offset(eye: f32) -> f64 {
    thread_local! {
        /// The conversions made so far, by the float's bits (a handful of distinct heights):
        /// the decimal round trip is far too slow for every AI query.
        static CACHE: std::cell::RefCell<rustc_hash::FxHashMap<u32, f64>> =
            std::cell::RefCell::default();
    }
    CACHE.with(|cache| {
        *cache
            .borrow_mut()
            .entry(eye.to_bits())
            .or_insert_with(|| eye.to_string().parse().unwrap_or(f64::from(eye)))
    })
}

/// The eye position of a mob at `pos` with eye height `eye` ([`eye_offset`]).
pub fn eye_at(pos: Vec3, eye: f32) -> Vec3 {
    Vec3::new(pos.x, pos.y + eye_offset(eye), pos.z)
}

/// `Entity.remove(reason)` of the mob `id` with Paper's `EntityRemoveEvent` post-event
/// ([`crate::hooks::Observed::EntityRemoved`], design §4): every removal of a mob goes through
/// here. Returns the removed record.
pub fn remove_mob(world: &mut dyn BlockWorld, id: i32, reason: RemovalReason) -> Option<Entity> {
    // ES: a dying slime splits first (`AbstractCubeMob.remove`).
    kinds::before_remove(world, id);
    // CU: `LivingEntity.remove`: for a killed mob every effect's `onMobRemoved` runs
    // (oozing's slimes, weaving's cobwebs, wind charged's burst).
    if reason == RemovalReason::Killed {
        death_effects_on_removed(world, id);
    }
    // M11d LD: a destroyed holder unleashes what it held (the HOLDER_GONE path); an unload
    // keeps the saved identity for the relink. The mob's own leash goes without a drop
    // (`removeLeash`), its knot notified.
    leash::leashed_removed(world, id);
    if reason.should_destroy() {
        leash::holder_removed(world, id);
    }
    let removed = remove_entity(world, id, reason)?;
    world
        .context()
        .observe(|| crate::hooks::Observed::EntityRemoved {
            entity: id,
            cause: reason,
        });
    Some(removed)
}

/// `triggerOnDeathMobEffects` of the stored mob `id`: every active effect's
/// `onMobRemoved` at the body (weaving's cobwebs, wind charged's burst, oozing's slimes;
/// oozing keeps its own call with the mob's real box). The caller is a removal as killed, or
/// a species' own death path that runs it before a discard (the creeper's explosion).
pub(crate) fn death_effects_on_removed(world: &mut dyn BlockWorld, id: i32) {
    oozing_on_removed(world, id);
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    if mob.living.effects.is_empty() {
        return;
    }
    let body = crate::living::effects::behaviour::Body {
        feet: entity.base.pos,
        height: f64::from(entity.base.height),
        player: false,
    };
    let oozing = plank_data::effects::mob_effect_id("minecraft:oozing").map_or(0, u32::from);
    let instances: Vec<_> = mob
        .living
        .effects
        .iter()
        .filter(|instance| instance.effect != oozing)
        .cloned()
        .collect();
    living::with_living(world, id, |_state, ctx| {
        for instance in &instances {
            crate::living::effects::behaviour::on_mob_removed(ctx, instance, body);
        }
    });
}

/// `OozingMobEffect.onMobRemoved` of the stored mob `id` when it has the effect.
fn oozing_on_removed(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let oozing = plank_data::effects::mob_effect_id("minecraft:oozing")
        .is_some_and(|effect| mob.living.effects.has(u32::from(effect)));
    if !oozing {
        return;
    }
    let (feet, bounds) = (entity.base.pos, entity.base.bounding_box());
    crate::living::effects::oozing::on_mob_removed(world, id, feet, bounds);
}

/// The `minecraft:invisibility` effect id (looked up once).
fn invisibility_id() -> Option<u16> {
    static ID: std::sync::OnceLock<Option<u16>> = std::sync::OnceLock::new();
    *ID.get_or_init(|| plank_data::effects::mob_effect_id("minecraft:invisibility"))
}

/// The AI's snapshot of the stored mob `entity` (design §3.1); `None` for another kind.
pub fn mob_facts(entity: &Entity) -> Option<LivingFacts> {
    let EntityKind::Mob(mob) = &entity.kind else {
        return None;
    };
    let base = &entity.base;
    let eye = mob_eye_height(mob, base.type_id);
    let invisible =
        invisibility_id().is_some_and(|effect| mob.living.effects.has(u32::from(effect)));
    Some(LivingFacts {
        entity: EntityRef::Stored(base.id),
        type_id: base.type_id,
        pos: base.pos,
        eye_pos: eye_at(base.pos, eye),
        bounding_box: base.bounding_box(),
        alive: base.is_alive() && mob.living.health > 0.0,
        spectator: false,
        creative: false,
        invulnerable: base.invulnerable,
        is_player: false,
        baby: mob.is_baby(),
        in_water: base.physics.in_water,
        sprinting: false,
        invisible,
        silent: base.silent,
        sneaking: false,
        head: mob.item_id(EquipmentSlot::Head),
        hands: [
            mob.item_id(EquipmentSlot::Mainhand),
            mob.item_id(EquipmentSlot::Offhand),
        ],
        in_love: mob.mob.ageable.is_some_and(|ageable| ageable.in_love > 0),
        last_hurt_by: mob.mob.last_hurt_by_mob.map(|(by, _)| by),
    })
}

/// The AI's snapshot of a player from its facts.
pub fn player_facts(player: &PlayerFacts) -> LivingFacts {
    LivingFacts {
        entity: EntityRef::Player(player.entity_id),
        type_id: crate::entity::store::player_type_id(),
        pos: player.feet,
        eye_pos: player.eyes,
        bounding_box: player.bounding_box,
        alive: player.alive,
        spectator: player.spectator,
        creative: player.game_mode == GameMode::Creative,
        invulnerable: player.invulnerable,
        is_player: true,
        baby: false,
        // PlayerFacts carries no water state; the turtle goals only target mobs.
        in_water: false,
        sprinting: player.sprinting,
        invisible: player.invisible,
        silent: player.silent,
        sneaking: player.sneaking,
        head: player.head,
        hands: player.hands,
        in_love: false,
        last_hurt_by: None,
    }
}

/// What the tick of one mob keeps aside in [`crate::world::WorldContext::mob_tick`] (design
/// §3.1): the detached mob, the block updates it must hear when its AI is back, and the path
/// node arena every search reuses.
#[derive(Debug, Default)]
pub struct MobTickScratch {
    /// The mob whose AI is detached, if any.
    pub detached: Option<i32>,
    /// Block updates the detached mob's navigation hears when its AI is back (rule 3).
    pub pending: Vec<BlockPos>,
    /// The node arena of the pathfinder (taken out for a search, put back after).
    pub arena: NodeArena,
    /// The main-hand stack of the player (entity id) whose hit is being applied to a
    /// mob: the world facts hold only item ids, so whoever applies the hurt (the
    /// application wrapper, or a game damage path holding the player port) sets it
    /// around the hurt and a death in that hurt reads it as the killer's weapon
    /// (Looting, `smelts_loot`), for any damage whose causing entity is that player.
    pub killer_weapon: Option<(i32, plank_items::ItemStack)>,
    /// M11b (design D11): riders a `finalizeSpawn` made for a vehicle that is not in the store
    /// yet (the spider's skeleton jockey), each linked to its vehicle; [`spawn::add_mob`] of
    /// the vehicle adds them after it (`addFreshEntityWithPassengers`) or drops them with it.
    pub jockey_riders: Vec<crate::entity::Entity>,
}

/// The context of a mob during its own tick (design §3.1): the world, the players and the
/// mob's id.
pub struct MobCtx<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The players of the level.
    pub players: &'w mut dyn PlayerPort,
    /// The mob's entity id.
    pub id: i32,
}

impl MobCtx<'_> {
    /// The mob's record, `None` once it left the store.
    pub fn entity(&self) -> Option<&Entity> {
        self.world.context_ref().entities.get(self.id)
    }

    /// The mob's common fields (panics only on a removed self).
    pub fn base(&self) -> &EntityBase {
        &self
            .entity()
            .unwrap_or_else(|| panic!("mob {} left the store during its tick", self.id))
            .base
    }

    /// The mob's common fields, mutable (panics only on a removed self).
    pub fn base_mut(&mut self) -> &mut EntityBase {
        let id = self.id;
        &mut self
            .world
            .context()
            .entities
            .get_mut(id)
            .unwrap_or_else(|| panic!("mob {id} left the store during its tick"))
            .base
    }

    /// The mob's record (panics only on a removed self or a record of another kind).
    pub fn mob(&self) -> &Mob {
        match self.entity().map(|entity| &entity.kind) {
            Some(EntityKind::Mob(mob)) => mob,
            _ => panic!("entity {} is not a mob in the store", self.id),
        }
    }

    /// The mob's record, mutable (panics only on a removed self or a record of another kind).
    pub fn mob_mut(&mut self) -> &mut Mob {
        let id = self.id;
        match self
            .world
            .context()
            .entities
            .get_mut(id)
            .map(|entity| &mut entity.kind)
        {
            Some(EntityKind::Mob(mob)) => mob,
            _ => panic!("entity {id} is not a mob in the store"),
        }
    }

    /// Whether the mob is still in the store and alive (`isAlive`: not removed, health above
    /// 0).
    pub fn is_alive(&self) -> bool {
        self.entity().is_some_and(|entity| {
            entity.base.is_alive()
                && matches!(&entity.kind, EntityKind::Mob(mob) if mob.living.health > 0.0)
        })
    }

    /// `Entity.gameEvent(event)`: posts `event` at the mob's position with the mob as its
    /// source. Nothing once the mob left the store.
    pub fn game_event(&mut self, event: GameEvent) {
        self.game_event_by(event, EntityRef::Stored(self.id));
    }

    /// `Entity.gameEvent(event, source)`: posts `event` at the mob's position, caused by
    /// `source` (the player who shears it). A player source carries its spectator and
    /// sneaking facts.
    pub fn game_event_by(&mut self, event: GameEvent, source: EntityRef) {
        let Some(position) = self.entity().map(|entity| entity.base.pos) else {
            return;
        };
        let mut context = GameEventContext::of(source);
        if let EntityRef::Player(id) = source
            && let Some(player) = self.world.players().iter().find(|p| p.entity_id == id)
        {
            context.source_flags.spectator = player.spectator;
            context.source_flags.stepping_carefully = player.sneaking;
        }
        self.world.post_game_event(event, position, &context);
    }

    /// `LivingEntity.isSleeping`: a sleeping position is set (M11e BA).
    pub fn is_sleeping(&self) -> bool {
        self.mob().mob.sleeping_pos.is_some()
    }

    /// `LivingEntity.getSleepingPos` (M11e BA).
    pub fn sleeping_pos(&self) -> Option<BlockPos> {
        self.mob().mob.sleeping_pos
    }

    /// `LivingEntity.startSleeping(pos)`: only a bed can be slept in (it has an `occupied`
    /// property and a shape to lie on). The position snaps onto the bed's sleep height, the
    /// bed becomes occupied and the motion stops.
    pub fn start_sleeping(&mut self, pos: BlockPos) -> bool {
        let state = self.world.state(pos);
        let Some(sleep_height) =
            crate::living::respawn::bed_sleep_height(self.world.as_dyn(), state, pos)
        else {
            return false;
        };
        let Some(asleep) = with_property(state, "occupied", "true") else {
            return false;
        };
        let base = self.base_mut();
        base.pos = lying_pos(pos, sleep_height);
        base.motion = Vec3::default();
        self.set_block(pos, asleep, UpdateFlags::ALL);
        self.mob_mut().mob.sleeping_pos = Some(pos);
        self.sync_sleep(Some(pos));
        // `onSyncedDataUpdated(DATA_POSE)`: the box follows the pose.
        refresh_dimensions_world(self.world, self.id);
        true
    }

    fn sync_sleep(&mut self, bed: Option<BlockPos>) {
        let type_id = self.type_id();
        sync_sleep_data(type_id, &mut self.base_mut().data, bed);
    }

    /// `LivingEntity.stopSleeping`: the bed is freed and the mob stands up beside it,
    /// looking at it; without a bed it gets up where it lies. The motion stays.
    /// `Villager.stopSleeping` then stamps `LAST_WOKEN`.
    pub fn stop_sleeping(&mut self) {
        let Some(bed) = self.mob().mob.sleeping_pos else {
            return;
        };
        self.leave_bed(bed);
        self.mob_mut().mob.sleeping_pos = None;
        self.sync_sleep(None);
        refresh_dimensions_world(self.world, self.id);
        if matches!(self.mob().species, Species::Villager(_)) {
            self.stamp_last_woken();
        }
    }

    /// The bed's part of [`Self::stop_sleeping`] for this mob
    /// ([`crate::living::respawn::leave_bed`]).
    fn leave_bed(&mut self, bed: BlockPos) {
        let type_id = self.type_id();
        let (width, height, _) = dimensions(type_id, &Species::for_type(type_id), false);
        let who = crate::living::respawn::Dismount {
            width: f64::from(width),
            height: f64::from(height),
            fire_immune: crate::entity::types::type_name(type_id)
                .and_then(plank_data::entities::entity_type_named)
                .is_some_and(|t| t.fire_immune),
            player: false,
        };
        let yaw = self.base().yaw;
        if let Some((stand, look)) = crate::living::respawn::leave_bed(self.world, bed, yaw, who) {
            let base = self.base_mut();
            base.pos = stand;
            base.yaw = look;
            base.pitch = 0.0;
        }
    }

    /// The `LAST_WOKEN` memory of a woken villager; while its AI is out (its own tick) the
    /// write waits in the inbox.
    fn stamp_last_woken(&mut self) {
        use crate::entity::ai::brain::memory::{MemoryId, MemoryValue};
        let value = MemoryValue::Long(self.game_time());
        let id = self.id;
        let written = self.with_other_ai(id, |ai, _| {
            if let Some(brain) = ai.brain.as_deref_mut() {
                brain.memories.set(MemoryId::LastWoken, value.clone());
            }
        });
        if written.is_none() {
            let note = state::AiNote::SetMemory(MemoryId::LastWoken, value, None);
            self.mob_mut().mob.ai_inbox.push(note);
        }
    }

    /// `LivingEntity.checkBedExists`: the sleeping position still holds a bed one can lie
    /// on.
    pub fn bed_exists(&self) -> bool {
        self.sleeping_pos().is_some_and(|bed| {
            let state = self.world.state(bed);
            crate::blocks::families::family(state) == crate::blocks::families::Family::Bed
                && crate::living::respawn::bed_sleep_height(self.world.as_dyn(), state, bed)
                    .is_some()
        })
    }

    /// `LivingEntity.setPosToBed`: onto the sleeping position's bed; `false` when there is
    /// none.
    pub fn set_pos_to_bed(&mut self) -> bool {
        let Some(bed) = self.sleeping_pos() else {
            return false;
        };
        let state = self.world.state(bed);
        let Some(sleep_height) =
            crate::living::respawn::bed_sleep_height(self.world.as_dyn(), state, bed).filter(
                |_| crate::blocks::families::family(state) == crate::blocks::families::Family::Bed,
            )
        else {
            return false;
        };
        self.base_mut().pos = lying_pos(bed, sleep_height);
        let id = self.id;
        self.world.context().entities.moved(id);
        true
    }

    /// The entity random (`E`, design D5).
    pub fn e(&mut self) -> &mut JavaRandom {
        &mut self.world.context().entity_random
    }

    /// The level random (`L`, design D5).
    pub fn l(&mut self) -> &mut LegacyRandom {
        &mut self.world.context().random
    }

    /// The brains' shuffle random (`G`, design D14).
    pub fn g(&mut self) -> &mut JavaRandom {
        &mut self.world.context().shuffle_random
    }

    /// The level's game time.
    pub fn game_time(&self) -> i64 {
        self.world.game_time()
    }

    /// The game rules.
    pub fn rules(&self) -> Rules {
        self.world.context_ref().rules
    }

    /// The level's environment.
    pub fn environment(&self) -> Environment {
        self.world.context_ref().environment
    }

    /// The plugin hooks.
    pub fn hooks(&self) -> Arc<dyn GameHooks> {
        Arc::clone(&self.world.context_ref().hooks)
    }

    /// The mob's `minecraft:entity_type` id.
    pub fn type_id(&self) -> i32 {
        self.base().type_id
    }

    /// The value of the mob's attribute `name` (`getAttributeValue`).
    pub fn attribute(&self, name: &str) -> f64 {
        self.mob().living.attributes.value(name)
    }

    /// The mob's eye position (`getEyePosition`).
    pub fn eye_pos(&self) -> Vec3 {
        let mob = self.mob();
        let base = self.base();
        let eye = mob_eye_height(mob, base.type_id);
        eye_at(base.pos, eye)
    }

    /// The local difficulty at the mob (design D9).
    pub fn difficulty(&self) -> DifficultyInstance {
        DifficultyInstance::at(&*self.world, self.base().block_pos())
    }

    /// `getTarget`: the raw target through `asValidTarget` (a creative or spectator player, a
    /// player in peaceful, an invulnerable, dead or missing entity is no target). The
    /// warden's target is its brain's attack target (`Warden.getTarget`).
    pub fn target(&self) -> Option<EntityRef> {
        let target = match &self.mob().species {
            crate::entity::mob::species::Species::Warden(_) => self
                .mob()
                .ai
                .as_deref()
                .and_then(|ai| ai.brain.as_deref())
                .and_then(|brain| {
                    brain
                        .memories
                        .entity(crate::entity::ai::brain::memory::MemoryId::AttackTarget)
                })?,
            _ => self.mob().mob.target?,
        };
        self.valid_target(target).then_some(target)
    }

    /// `asValidTarget` (with `canAttack`) of `target`.
    pub fn valid_target(&self, target: EntityRef) -> bool {
        let Some(facts) = self.living(target) else {
            return false;
        };
        if facts.is_player
            && (facts.creative || facts.spectator || self.environment().difficulty == 0)
        {
            return false;
        }
        !facts.invulnerable && !facts.spectator && facts.alive
    }

    /// `setTarget` with the `entity.target` hook (GS's `goal::set_target`); whether the
    /// target changed.
    pub fn set_target(&mut self, target: Option<EntityRef>, reason: TargetReason) -> bool {
        crate::entity::ai::goal::set_target(self, target, reason)
    }

    /// The AI's snapshot of the living entity `entity` (players and stored mobs).
    pub fn living(&self, entity: EntityRef) -> Option<LivingFacts> {
        match entity {
            EntityRef::Player(id) => self
                .world
                .players()
                .iter()
                .find(|player| player.entity_id == id)
                .map(player_facts),
            EntityRef::Stored(id) => self
                .world
                .context_ref()
                .entities
                .get(id)
                .and_then(mob_facts),
        }
    }

    /// The living entities whose box intersects `aabb` and that pass `pred`, in index order
    /// (players included; the mob itself too unless `pred` leaves it out).
    pub fn living_in(
        &self,
        aabb: &Aabb,
        pred: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Vec<LivingFacts> {
        self.living_in_of(aabb, &|_, _| true, pred)
    }

    /// [`MobCtx::living_in`] with a cheap filter on the entity type id and whether it is a
    /// player, applied before the snapshot is built: `pred` only sees the entities `of`
    /// accepts. Same result as folding `of` into `pred`, without the snapshots of the others.
    pub fn living_in_of(
        &self,
        aabb: &Aabb,
        of: &dyn Fn(i32, bool) -> bool,
        pred: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Vec<LivingFacts> {
        let mut out = Vec::new();
        self.world
            .context_ref()
            .entities
            .query_each_of(aabb, of, |entry, record| {
                let facts = match (entry, record) {
                    (IndexEntry::Entity(_), Some(entity)) => mob_facts(entity),
                    (IndexEntry::Player(id), _) => self.living(EntityRef::Player(id)),
                    (IndexEntry::Entity(_), None) => None,
                };
                if let Some(facts) = facts
                    && pred(&facts)
                {
                    out.push(facts);
                }
            });
        out
    }

    /// `getNearestPlayer`: the nearest player within `max_dist` of `from` (any distance when
    /// negative) that passes `pred`; the first in level join order wins a tie.
    pub fn nearest_player(
        &self,
        from: Vec3,
        max_dist: f64,
        pred: &mut dyn FnMut(&LivingFacts) -> bool,
    ) -> Option<LivingFacts> {
        let mut best: Option<(f64, LivingFacts)> = None;
        for player in self.world.players() {
            let facts = player_facts(player);
            if !pred(&facts) {
                continue;
            }
            let (dx, dy, dz) = (
                player.feet.x - from.x,
                player.feet.y - from.y,
                player.feet.z - from.z,
            );
            let dist = dx * dx + dy * dy + dz * dz;
            if (max_dist < 0.0 || dist < max_dist * max_dist)
                && best.as_ref().is_none_or(|(nearest, _)| dist < *nearest)
            {
                best = Some((dist, facts));
            }
        }
        best.map(|(_, facts)| facts)
    }

    /// `level.setBlock` from the mob's tick. The block updates the detached mob's own
    /// navigation must hear stay in [`MobTickScratch::pending`]; the holder of its AI flushes
    /// them right after this call (design §3.1 rule 3: the context has no AI to flush into).
    pub fn set_block(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) -> bool {
        crate::world::set_block(self.world, pos, state, flags, UPDATE_LIMIT)
    }

    /// Hurts `victim`: a player through the port (default knockback from the source), a
    /// stored mob through [`living::hurt_stored`], any other record through the entity
    /// damage rules (`hurt` is then whether it took the damage).
    pub fn hurt(&mut self, victim: EntityRef, source: &DamageSource, amount: f32) -> HurtOutcome {
        match victim {
            EntityRef::Player(player) => {
                let hit = PlayerHit {
                    source: source.clone(),
                    amount,
                    knockback: HitKnockback::FromSource,
                };
                self.players.hurt(self.world, player, &hit)
            }
            EntityRef::Stored(id) => {
                let is_mob = matches!(
                    self.world.context_ref().entities.get(id).map(|e| &e.kind),
                    Some(EntityKind::Mob(_))
                );
                if is_mob {
                    living::hurt_stored(self.world, id, source, amount)
                } else {
                    let hurt =
                        crate::entity::physics::inside::hurt_stored(self.world, id, source, amount);
                    HurtOutcome {
                        hurt,
                        dealt: if hurt { amount } else { 0.0 },
                        ..HurtOutcome::default()
                    }
                }
            }
        }
    }

    /// Runs `f` on the attached AI of the mob `id` (rule 4); `None` when it is not a mob or
    /// its AI is detached.
    pub fn with_other_ai<R>(
        &mut self,
        id: i32,
        f: impl FnOnce(&mut MobAi, &mut Mob) -> R,
    ) -> Option<R> {
        let entity = self.world.context().entities.get_mut(id)?;
        let EntityKind::Mob(mob) = &mut entity.kind else {
            return None;
        };
        let mut ai = mob.ai.take()?;
        let result = f(&mut ai, mob);
        mob.ai = Some(ai);
        Some(result)
    }

    /// `playSound(sound, volume, pitch)` at the mob in its sound category, heard by every
    /// player in range; a silent mob plays nothing (the pitch is the caller's draw).
    pub fn sound(&mut self, sound: u32, volume: f32, pitch: f32) {
        let Some(entity) = self.entity() else {
            return;
        };
        if entity.base.silent {
            return;
        }
        let source = match &entity.kind {
            EntityKind::Mob(mob) => mob.sound_source(),
            _ => SoundSource::Neutral,
        };
        let pos = entity.base.pos;
        self.world
            .context()
            .events
            .entities
            .push(EntityEvent::Sound {
                sound,
                source,
                pos,
                volume,
                pitch,
                except: None,
            });
    }

    /// Queues entity event `event` (`level.broadcastEntityEvent`).
    pub fn entity_event(&mut self, event: i8) {
        let id = self.id;
        self.world
            .context()
            .events
            .entities
            .push(EntityEvent::EntityEvent { id, event });
    }
}
