//! Creating and spawning mobs (M11a design §5 MB): the constructor draws, `finalizeSpawn`,
//! `EntityType.spawn` and the `entity.spawn` hook.
//!
//! **Constructor** ([`construct`], design D5): from the entity random `E`, in this order, the
//! UUID (two longs, `Mth.createInsecureUUID`), the yaw (`nextFloat × 2π`, a radians number
//! stored as degrees, copied to the head yaw), a brain mob's sensor delays, then the species
//! fields (chicken `eggTime`, armadillo `scuteTime`: `nextInt(6000) + 6000`). The goals are
//! registered between the yaw and the sensor delays ([`super::kinds::register_goals`]); the
//! navigation is the type's ([`PathNavigation::for_type`]). A loaded mob makes the same
//! draws before its keys are read ([`super::nbt::decode`]).
//!
//! **`finalizeSpawn`** ([`finalize_spawn`], research M2.2 and M3): from the level random `L`
//! except the zombie's `handleAttributes`, which uses `E`:
//!
//! * cow, chicken and pig: the variant (`nextInt` over the entries of the highest priority
//!   whose condition holds at the block: cold and warm need the biome tags
//!   `#spawns_cold_variant_farm_animals` and `#spawns_warm_variant_farm_animals`), then the
//!   sound variant (`nextInt` over the sound variants: 2, the pig's 3);
//! * sheep: the wool colour ([`super::kinds::sheep::random_color`]) before the ageable part;
//! * witch: `CanJoinRaid` (not for a natural spawn), then `PatrollingMonster`'s leader roll
//!   (`nextFloat() < 0.06`; a witch never leads), then the mob part;
//! * `AgeableMob`: a group (baby chance 0.05) whose first member never rolls the baby;
//! * `Mob`: the follow range's `random_spawn_bonus` (`triangle(0, 0.11485)`), then
//!   `LeftHanded` (`nextFloat < 0.05`);
//! * zombie and husk: `CanPickUpLoot` (`< 0.55 × special multiplier`, not for a conversion),
//!   the baby roll (no group: `< 0.05`), a baby's two jockey rolls (M11b design D11: the
//!   first, `< 0.05`, rides the first chicken within (5, 3, 5) of its baby box that carries and
//!   rides nothing; otherwise `< 0.05` creates a chicken at the zombie (its constructor draws,
//!   `finalizeSpawn(MOUNT)`), makes either chicken a jockey, links the pair and adds the new
//!   chicken with reason `MOUNT` before the zombie; a cancelled chicken discards the zombie,
//!   whose later add then does nothing), `CanBreakDoors`
//!   (`< multiplier × 0.1`), the armour by difficulty, the weapon (`< 0.05` on hard, 0.01
//!   otherwise, then `nextInt(6)`: iron sword, iron spear, else iron shovel), the
//!   enchantment rolls, then `handleAttributes` from `E`; the husk then rolls
//!   `CanPickUpLoot` again and, for a natural spawn with room for a camel husk, the camel
//!   husk roll (`< 0.1`: an iron spear; the camel husk and its rider are M11c kinds and are
//!   neither drawn for nor spawned);
//! * skeleton: the armour, a bow in the main hand, the enchantment rolls, then
//!   `CanPickUpLoot`;
//! * spider (M11b CS): `Mob`'s part, the skeleton jockey roll `nextInt(100) == 0` (a skeleton
//!   is created and finalized with the spider's reason, rides the spider and joins right after
//!   it in `add_mob`; a cancelled half discards the pair), then a group without data rolls on
//!   hard `nextFloat() < 0.1 × special multiplier` and `nextInt(5)` for an endless effect
//!   every spider of the group gets ([`super::kinds::spider`]); a cave spider draws nothing.
//!
//! The armour by difficulty: `nextFloat < 0.15 × multiplier`, a tier `nextInt(3)` plus three
//! `< 0.1087` upgrades (leather, copper, gold, chainmail, iron, diamond), then head, chest,
//! legs and feet where every slot after the first first rolls `< 0.1` on hard (0.25 otherwise)
//! to stop. The enchantment rolls: the main hand at `0.25 × multiplier`, each armour slot
//! (feet, legs, chest, head) at `0.5 ×`, drawn only for a non-empty slot; a hit runs the
//! `minecraft:mob_spawn_equipment` provider, whose selection draws from the same random.
//!
//! Known differences: the Halloween pumpkin rolls never run (the domain has no calendar).

use std::f32::consts::TAU;

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::species::{
    CHICKEN_SOUND_VARIANTS, COW_SOUND_VARIANTS, GlowSquidData, PIG_SOUND_VARIANTS, Species,
};
use super::state::{AgeableState, MobState};
use super::{Mob, MobCtx, dimensions};
use crate::attribute::{AttributeModifier, Operation};
use crate::entity::ai::MobAi;
use crate::entity::ai::navigation::{PathNavigation, base_follow_range};
use crate::entity::data::{DataValue, index};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::players::NoPlayers;
use crate::entity::{Entity, EntityBase, EntityKind};
use crate::hooks::{Decision, EntitySpawn, Observed, SpawnReason};
use crate::living::LivingState;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;

/// `AgeableMobGroupData`: the group's size so far, whether it may spawn babies and the baby
/// chance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgeableGroup {
    /// `groupSize`.
    pub size: i32,
    /// `shouldSpawnBaby`.
    pub should_spawn_baby: bool,
    /// `babySpawnChance`.
    pub baby_chance: f32,
}

impl Default for AgeableGroup {
    fn default() -> Self {
        Self {
            size: 0,
            should_spawn_baby: true,
            baby_chance: 0.05,
        }
    }
}

/// `ZombieGroupData` (with the husk's `triedToSpawnCamelHusk`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ZombieGroup {
    /// `isBaby`.
    pub baby: bool,
    /// `canSpawnJockey`.
    pub can_spawn_jockey: bool,
    /// `HuskGroupData.triedToSpawnCamelHusk`.
    pub tried_camel_husk: bool,
}

/// `SchoolSpawnGroupData` (and `TropicalFishGroupData`): the group's first fish leads the
/// others; a common tropical variant is shared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchoolGroup {
    /// The leader's entity id.
    pub leader: i32,
    /// The tropical fish group's packed variant.
    pub variant: Option<i32>,
}

/// `Horse.HorseGroupData`: the herd's shared coat colour (an `AgeableMobGroupData` with
/// `shouldSpawnBaby` true and the 0.05 baby chance).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HorseGroup {
    /// The shared colour id (`Variant`); each horse draws its own markings.
    pub variant: i32,
}

/// `SpawnGroupData`: what one group of a spawn shares. The default is vanilla's `null` (each
/// species makes its own).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpawnGroupData {
    /// An ageable mob's group.
    pub ageable: Option<AgeableGroup>,
    /// A zombie's group.
    pub zombie: Option<ZombieGroup>,
    /// A spider's group (`SpiderEffectsGroupData`): the effect its spiders get, if any.
    pub spider: Option<Option<&'static str>>,
    /// A schooling fish's group (FI).
    pub school: Option<SchoolGroup>,
    /// A horse's group (HA).
    pub horse: Option<HorseGroup>,
    /// A fox's group (`FoxGroupData`): the type every member of the pack shares (FO).
    pub fox: Option<super::kinds::fox::FoxType>,
    /// An axolotl's group (`AxolotlGroupData`): the two common variants its members pick
    /// from (AX).
    pub axolotl: Option<[plank_items::components::scalar::AxolotlVariant; 2]>,
}

impl SpawnGroupData {
    /// Whether the group holds no data yet (vanilla's `null`).
    pub const fn is_empty(&self) -> bool {
        self.ageable.is_none()
            && self.zombie.is_none()
            && self.spider.is_none()
            && self.school.is_none()
            && self.horse.is_none()
            && self.fox.is_none()
            && self.axolotl.is_none()
    }
}

/// `LivingEntity`'s constructor yaw from the drawn float: `nextFloat() * (float) (Math.PI * 2)`
/// in 26.3 (a radians number stored as the degrees field), `nextFloat() * 360.0F` in 26.4.
pub(crate) fn spawn_yaw(draw: f32) -> f32 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        draw * 360.0
    } else {
        draw * TAU
    }
}

/// The new mob `id` of type `type_id` at `pos` with its constructor draws from `e` (design
/// D5): see the module documentation. Not added to the level.
pub fn construct(id: i32, type_id: i32, pos: Vec3, e: &mut JavaRandom) -> Entity {
    let uuid = insecure_uuid(e);
    // ZF: `ZombieVillager.defineSynchedData` draws a profession in `Entity`'s constructor,
    // before `LivingEntity`'s yaw.
    let mut species = Species::for_type(type_id);
    if let Species::ZombieVillager(data) = &mut species {
        data.villager.profession = super::kinds::zombie_villager::random_profession(e);
    }
    let yaw = spawn_yaw(e.next_float());
    let (width, height, _) = dimensions(type_id, &species, false);
    let mut base = EntityBase::new(id, uuid, type_id, pos, width, height);
    base.yaw = yaw;
    let mut mob = MobState::default();
    mob.body.head_yaw = yaw;
    if species.has_ageable_state() {
        mob.ageable = Some(AgeableState::default());
    }
    // The type's navigation first (`Mob`'s constructor), so the goals' flags land on it.
    let mut ai = MobAi {
        navigation: PathNavigation::for_type(type_id, base_follow_range(type_id)),
        ..MobAi::default()
    };
    super::kinds::register_goals(&species, &mut ai, type_id);
    // A brain mob's sensor delays, in sensor list order (`makeBrain` in the constructor).
    if let Some(brain) = ai.brain.as_deref_mut() {
        brain.delay_sensors(e);
    }
    let mut record = Mob {
        living: LivingState::new_mob(type_id),
        mob,
        species,
        ai: Some(Box::new(ai)),
    };
    // A schooling fish's flock follow delay (its goal's constructor, FI).
    if let Some(ai) = record.ai.as_deref_mut() {
        super::kinds::constructor_draws(&record.species, ai, e);
    }
    match &mut record.species {
        Species::Chicken(chicken) => chicken.egg_time = e.next_int(6000) + 6000,
        Species::Armadillo(armadillo) => armadillo.scute_time = e.next_int(6000) + 6000,
        Species::Squid(squid) | Species::GlowSquid(GlowSquidData { squid, .. }) => {
            squid.tentacle_speed = super::kinds::squid::tentacle_speed(e);
        }
        // The bee's flower-locate wait: drawn after the validate goals' draws above, as
        // the official field initializer draws it after the goals are registered.
        Species::Bee(bee) => {
            bee.remaining_cooldown_before_locating_new_flower =
                super::kinds::bee::MIN_FIND_FLOWER_RETRY_COOLDOWN
                    + e.next_int(
                        super::kinds::bee::MAX_FIND_FLOWER_RETRY_COOLDOWN
                            - super::kinds::bee::MIN_FIND_FLOWER_RETRY_COOLDOWN
                            + 1,
                    );
        }
        _ => {}
    }
    // ES, CU: `CubeMobMoveControl`'s yaw from the constructor's (no draw), for every cube.
    if let Some(cube) = record.species.cube_mut() {
        super::kinds::slime::init_move_control(cube, yaw);
    }
    // M11c1 PG: `AbstractPiglin`'s constructor lets it pick up loot.
    if matches!(record.species, Species::Piglin(_) | Species::PiglinBrute(_)) {
        record.mob.can_pick_up_loot = true;
    }
    // M11d FO: `Fox`'s constructor lets it pick up loot.
    if matches!(record.species, Species::Fox(_)) {
        record.mob.can_pick_up_loot = true;
    }
    // M11e VC: `Villager`'s constructor lets it pick up loot.
    if matches!(record.species, Species::Villager(_)) {
        record.mob.can_pick_up_loot = true;
    }
    // M11d PN: `Panda`'s constructor lets an adult pick up loot (it is never a baby yet).
    if matches!(record.species, Species::Panda(_)) {
        record.mob.can_pick_up_loot = true;
    }
    // M11d DM: `Dolphin`'s constructor lets it pick up loot.
    if matches!(record.species, Species::Dolphin(_)) {
        record.mob.can_pick_up_loot = true;
    }
    // M11c1 GS: `ElderGuardian`'s constructor sets the persistence.
    if matches!(record.species, Species::ElderGuardian(_)) {
        record.mob.persistence_required = true;
    }
    // M11d CG: `CopperGolem`'s constructor sets the persistence too.
    if matches!(record.species, Species::CopperGolem(_)) {
        record.mob.persistence_required = true;
    }
    let mut entity = Entity {
        base,
        kind: EntityKind::Mob(Box::new(record)),
    };
    // AX: `Axolotl.getMaxAirSupply` is 6000, the constructor's air.
    if matches!(entity.kind, EntityKind::Mob(ref mob) if matches!(mob.species, Species::Axolotl(_)))
    {
        entity.base.air = super::kinds::axolotl::MAX_AIR;
    }
    // M11d DM: `Dolphin.getMaxAirSupply` is 4800 (its finalize sets the maximum too).
    if matches!(entity.kind, EntityKind::Mob(ref mob) if matches!(mob.species, Species::Dolphin(_)))
    {
        entity.base.air = super::kinds::dolphin::MAX_AIR;
    }
    sync_data(&mut entity);
    entity
}

/// The mob of type `type_id` at `pos` (its constructor: the draws of design D5 from the
/// level's entity random, the goals); not added to the level. Its id comes from the level's
/// allocator.
pub fn create(world: &mut dyn BlockWorld, type_id: i32, pos: Vec3) -> Entity {
    let id = world.context_ref().entity_ids.next();
    construct(id, type_id, pos, &mut world.context().entity_random)
}

/// Writes the synched values the record decides (health, the mob flags, the baby and age
/// lock flags) into the entity's synched data; unchanged values stay clean.
pub fn sync_data(entity: &mut Entity) {
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let type_id = entity.base.type_id;
    let data = &mut entity.base.data;
    if let Some(slot) = index(type_id, "DATA_HEALTH_ID") {
        data.set_float(type_id, slot, mob.living.health);
    }
    if let Some(slot) = index(type_id, "DATA_MOB_FLAGS_ID") {
        let flags = u8::from(mob.mob.no_ai)
            | u8::from(mob.mob.left_handed) << 1
            | u8::from(mob.mob.aggressive) << 2;
        // 0 is the definition's value: left unset, as vanilla sends only changed values.
        if flags == 0 {
            data.reset(slot);
        } else {
            data.set(slot, DataValue::Byte(flags));
        }
    }
    if let Some(slot) = index(type_id, "DATA_BABY_ID") {
        data.set_typed(type_id, slot, DataValue::Boolean(mob.is_baby()));
    }
    if let Some(ageable) = mob.mob.ageable
        && let Some(slot) = index(type_id, "DATA_AGE_LOCKED")
    {
        data.set_typed(type_id, slot, DataValue::Boolean(ageable.age_locked));
    }
    // The species' synched values (CC): farm animal variants, the armadillo's state.
    match &mob.species {
        Species::Cow(_) | Species::Chicken(_) => {
            super::kinds::cow::sync_variants(type_id, &mob.species, data);
        }
        Species::Armadillo(armadillo) => {
            super::kinds::armadillo::sync_state(type_id, armadillo.state, data);
        }
        // ES: the enderman's carried block and flags, the slime's size.
        Species::Enderman(enderman) => super::kinds::enderman::sync_data(type_id, enderman, data),
        Species::Slime(slime) => super::kinds::slime::sync_data(type_id, slime, data),
        Species::Creeper(creeper) => super::kinds::creeper::sync(type_id, creeper, data),
        Species::Spider(spider) | Species::CaveSpider(spider) => {
            super::kinds::spider::sync(type_id, spider.flags, data);
        }
        Species::Bat(bat) => super::kinds::bat::sync_flags(type_id, bat, data),
        Species::GlowSquid(glow) => {
            super::kinds::glow_squid::sync_dark_ticks(type_id, glow.dark_ticks, data);
        }
        Species::Witch(witch) => super::kinds::witch::sync_drinking(type_id, witch, data),
        Species::Pig(pig) => super::kinds::pig::sync_variants(type_id, pig, data),
        Species::Sheep(sheep) => super::kinds::sheep::sync_wool(type_id, *sheep, data),
        // M11c1/SK-M: each C1 or D1 kind's synched values in its kind file;
        // M11c2 adds its C2 kinds.
        species if super::kinds::has_species_sync_data(species) || super::kinds::is_c2(species) => {
            super::kinds::sync_data(type_id, species, data);
        }
        // FI: the fish's bucket flag, the salmon's size, the pufferfish's puff, the variant.
        species => super::kinds::fish::sync_data(type_id, species, data),
    }
}

/// `finalizeSpawn` of `entity` for `reason` in `group` (every species' rolls, see the module
/// documentation). Its local difficulty is the one at its block.
pub fn finalize_spawn(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    reason: SpawnReason,
    group: &mut SpawnGroupData,
) {
    let difficulty = DifficultyInstance::at(&*world, entity.base.block_pos());
    finalize_with(world, entity, reason, group, difficulty);
}

/// [`finalize_spawn`] with an explicit local difficulty.
pub fn finalize_with(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    reason: SpawnReason,
    group: &mut SpawnGroupData,
    difficulty: DifficultyInstance,
) {
    finalize_inner(world, entity, reason, group, difficulty, None);
}

/// [`finalize_with`] drawing the level random's values from `level` instead of the level's own
/// random: a generation region's random (`WorldGenRegion.getRandom`, the chunk-generation
/// creature pass).
pub fn finalize_with_random(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    reason: SpawnReason,
    group: &mut SpawnGroupData,
    difficulty: DifficultyInstance,
    level: &mut dyn RandomSource,
) {
    finalize_inner(world, entity, reason, group, difficulty, Some(level));
}

fn finalize_inner<'r>(
    world: &mut dyn BlockWorld,
    entity: &mut Entity,
    reason: SpawnReason,
    group: &mut SpawnGroupData,
    difficulty: DifficultyInstance,
    mut level: Option<&mut (dyn RandomSource + 'r)>,
) {
    let pos = entity.base.pos;
    let block = entity.base.block_pos();
    let yaw = entity.base.yaw;
    let id = entity.base.id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let mut fin = Finalize {
        world: &mut *world,
        mob,
        difficulty,
        hard: false,
        reason,
        id,
        vehicle: None,
        discarded: false,
        level: level.as_deref_mut(),
    };
    fin.hard = fin.world.context_ref().environment.difficulty == 3;
    match &fin.mob.species {
        Species::Cow(_) | Species::Chicken(_) | Species::Pig(_) => {
            fin.variants(block);
            fin.ageable(group);
            fin.mob_part();
        }
        Species::Sheep(_) => {
            fin.sheep_color(block);
            fin.ageable(group);
            fin.mob_part();
        }
        Species::Witch(_) => {
            fin.witch();
            fin.mob_part();
        }
        Species::Armadillo(_) => {
            fin.ageable(group);
            fin.mob_part();
        }
        Species::Zombie(_) | Species::Frostbite(_) => fin.zombie(group, pos, yaw),
        Species::Husk(_) => {
            fin.zombie(group, pos, yaw);
            fin.husk(group, block, pos, yaw);
        }
        Species::Skeleton(_) => fin.skeleton(),
        Species::Slime(_) => fin.slime(group),
        Species::Spider(_) => fin.spider(group, pos, yaw),
        // `CaveSpider.finalizeSpawn` returns the group without `Mob`'s part: no draws.
        Species::CaveSpider(_) => {}
        // FI: the salmon's size from `E` first; the schools and the tropical variant after.
        Species::Salmon(_) => fin.salmon(),
        Species::Cod(_) | Species::Pufferfish(_) | Species::TropicalFish(_) => fin.mob_part(),
        Species::Generic
        | Species::Creeper(_)
        | Species::Enderman(_)
        | Species::Squid(_)
        | Species::GlowSquid(_)
        | Species::Bat(_) => fin.generic(group),
        // M11c1 SK: each new kind's own `finalizeSpawn` in its kind file.
        _ => super::kinds::finalize(&mut fin, group, pos, yaw),
    }
    // M11b (design D11): the jockey's vehicle, or its discard by a cancelled vehicle.
    let (vehicle, discarded) = (fin.vehicle, fin.discarded);
    // M11c1 GS: `Shulker.finalizeSpawn` turns it to yaw 0 first.
    super::kinds::shulker::reset_rotation(entity);
    if let Some(vehicle) = vehicle {
        entity.base.vehicle = Some(vehicle);
    }
    if discarded {
        entity.base.removal = Some(crate::entity::RemovalReason::Discarded);
    }
    // M11b (design D11): the riders it now carries (the spider's skeleton jockey).
    let own = entity.base.id;
    for rider in &world.context_ref().mob_tick.jockey_riders {
        if rider.base.vehicle == Some(own) && !entity.base.passenger_ids.contains(&rider.base.id) {
            entity.base.passenger_ids.push(rider.base.id);
        }
    }
    // FI: the schools and the tropical variant.
    super::kinds::fish::finalize(world, entity, group, level);
    sync_data(entity);
    let (baby, type_id) = match &entity.kind {
        EntityKind::Mob(mob) => (mob.is_baby(), entity.base.type_id),
        _ => return,
    };
    if let EntityKind::Mob(mob) = &entity.kind
        && (baby
            || mob.species.cube().is_some()
            || super::scale_of(mob).to_bits() != 1.0_f32.to_bits())
    {
        let (width, height, _) =
            super::scaled_dimensions(type_id, &mob.species, baby, super::scale_of(mob));
        entity.base.width = width;
        entity.base.height = height;
    }
}

/// `Zombie.handleAttributes(specialMultiplier, reason)` of `entity` alone (a conversion's
/// post step, M11a design D11): the draws from `E` with the special multiplier at its block;
/// a leader is healed unless `reason` is a conversion.
pub fn handle_attributes(world: &mut dyn BlockWorld, entity: &mut Entity, reason: SpawnReason) {
    let difficulty = DifficultyInstance::at(&*world, entity.base.block_pos());
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    let mut fin = Finalize {
        world,
        mob,
        difficulty,
        hard: false,
        reason,
        id: 0,
        vehicle: None,
        discarded: false,
        level: None,
    };
    fin.handle_attributes(difficulty.special_multiplier());
    sync_data(entity);
}

/// The state of one `finalizeSpawn` call.
pub(crate) struct Finalize<'a, 'r> {
    pub(crate) world: &'a mut dyn BlockWorld,
    pub(crate) mob: &'a mut Mob,
    pub(crate) difficulty: DifficultyInstance,
    /// The level's difficulty is hard (`level.getDifficulty() == HARD`).
    pub(crate) hard: bool,
    pub(crate) reason: SpawnReason,
    /// The entity id of the mob being finalized.
    pub(crate) id: i32,
    /// M11b: the jockey chicken it now rides.
    pub(crate) vehicle: Option<i32>,
    /// M11b: its new jockey chicken was cancelled, which discards it too.
    pub(crate) discarded: bool,
    /// The random standing in for the level's (a generation region's), if any.
    pub(crate) level: Option<&'a mut (dyn RandomSource + 'r)>,
}

/// Paper's `SpawnReason` that vanilla's `EntitySpawnReason.CONVERSION` maps to.
const fn is_conversion(reason: SpawnReason) -> bool {
    matches!(
        reason,
        SpawnReason::Drowned
            | SpawnReason::Frozen
            | SpawnReason::Lightning
            | SpawnReason::PiglinZombified
            | SpawnReason::Infection
    )
}

impl Finalize<'_, '_> {
    pub(crate) fn l(&mut self) -> &mut dyn RandomSource {
        match &mut self.level {
            Some(level) => &mut **level,
            None => &mut self.world.context().random,
        }
    }

    /// ES: `Slime.finalizeSpawn`: a group that never spawns babies, then `Mob`'s part, then the
    /// spawn size from `L`.
    pub(crate) fn slime(&mut self, group: &mut SpawnGroupData) {
        group.ageable.get_or_insert(AgeableGroup {
            should_spawn_baby: false,
            ..AgeableGroup::default()
        });
        // CU: the attribute instances are created in the order Paper saves them (a hash order:
        // attack damage, follow range, movement speed, maximum health, armor).
        self.mob.living.attributes.touch("minecraft:attack_damage");
        self.ageable(group);
        self.mob_part();
        self.mob.living.attributes.touch("minecraft:movement_speed");
        let difficulty = self.difficulty;
        let (level, mob) = self.level_and_mob();
        super::kinds::slime::set_spawn_size(level, mob, difficulty);
    }

    /// FI: `Salmon.finalizeSpawn`: the size from `E`, then `Mob`'s part.
    pub(crate) fn salmon(&mut self) {
        let size = super::kinds::salmon::draw_size(self.e());
        if let Species::Salmon(salmon) = &mut self.mob.species {
            salmon.size = size;
        }
        self.mob_part();
    }

    /// The level random ([`Self::l`]) and the mob, borrowed together.
    pub(crate) fn level_and_mob(&mut self) -> (&mut dyn RandomSource, &mut Mob) {
        let random: &mut dyn RandomSource = match &mut self.level {
            Some(level) => &mut **level,
            None => &mut self.world.context().random,
        };
        (random, &mut *self.mob)
    }

    pub(crate) fn e(&mut self) -> &mut JavaRandom {
        &mut self.world.context().entity_random
    }

    /// The finalize of a mob without its own: `AgeableMob`'s part for an ageable mob, then
    /// `Mob`'s.
    pub(crate) fn generic(&mut self, group: &mut SpawnGroupData) {
        if self.mob.species.is_ageable() || self.mob.mob.ageable.is_some() {
            self.ageable(group);
        }
        self.mob_part();
    }

    /// `Mob.finalizeSpawn`.
    pub(crate) fn mob_part(&mut self) {
        let attributes = &mut self.mob.living.attributes;
        if !attributes.has_modifier(FOLLOW_RANGE, RANDOM_SPAWN_BONUS) {
            let amount = self.l().triangle(0.0, 0.114_850_000_000_000_01);
            self.mob.living.attributes.add_modifier(
                FOLLOW_RANGE,
                AttributeModifier::new(RANDOM_SPAWN_BONUS, amount, Operation::AddMultipliedBase),
                true,
            );
        }
        self.mob.mob.left_handed = self.l().next_float() < 0.05;
    }

    /// `AgeableMob.finalizeSpawn` (before `Mob`'s part).
    pub(crate) fn ageable(&mut self, group: &mut SpawnGroupData) {
        let data = group.ageable.get_or_insert_with(AgeableGroup::default);
        let (should, size, chance) = (data.should_spawn_baby, data.size, data.baby_chance);
        data.size += 1;
        if should
            && size > 0
            && self.l().next_float() <= chance
            && let Some(ageable) = &mut self.mob.mob.ageable
        {
            ageable.age = BABY_START_AGE;
        }
    }

    /// Whether the biome at `block` spawns the warm and the cold farm animal variants.
    pub(crate) fn farm_climate(&self, block: BlockPos) -> (bool, bool) {
        let biome = crate::environment::biome_zoom::biome_at(&*self.world, block);
        let in_tag = |tag: &str| {
            plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
                .is_some_and(|t| t.contains(biome))
        };
        (
            in_tag("minecraft:spawns_warm_variant_farm_animals"),
            in_tag("minecraft:spawns_cold_variant_farm_animals"),
        )
    }

    /// `Sheep.finalizeSpawn`'s colour (before the ageable part).
    pub(crate) fn sheep_color(&mut self, block: BlockPos) {
        let (warm, cold) = self.farm_climate(block);
        let color = super::kinds::sheep::random_color(warm, cold, self.l());
        if let Species::Sheep(sheep) = &mut self.mob.species {
            sheep.color = color;
        }
    }

    /// `Raider.finalizeSpawn` (`CanJoinRaid` unless natural) then `PatrollingMonster`'s
    /// leader roll (no patrol, event or structure reason exists in Plank, so it always draws;
    /// a witch cannot lead).
    pub(crate) fn witch(&mut self) {
        let natural = self.reason == SpawnReason::Natural;
        if let Species::Witch(witch) = &mut self.mob.species {
            witch.raider.can_join_raid = !natural;
        }
        // A raid's `EVENT` reason never rolls for a leader.
        if self.reason != SpawnReason::Raid {
            let _leader_roll = self.l().next_float() < 0.06;
        }
    }

    /// The cow's, chicken's or pig's variant and sound variant.
    pub(crate) fn variants(&mut self, block: BlockPos) {
        // The moon brightness is the level's; a structure context is not tracked at spawn
        // yet, so structure-gated variants fall back to their lower priorities.
        let moon_brightness = self.world.context_ref().environment.moon_brightness;
        let biome_id = crate::environment::biome_zoom::biome_at(&*self.world, block);
        let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|registry| registry.entry(biome_id))
            .unwrap_or("minecraft:plains");
        let context = super::variant::VariantContext {
            biome,
            structure: None,
            moon_brightness,
        };
        let (registry, sounds): (&str, &[&'static str]) = match &self.mob.species {
            Species::Cow(_) => ("minecraft:cow_variant", COW_SOUND_VARIANTS),
            Species::Pig(_) => ("minecraft:pig_variant", PIG_SOUND_VARIANTS),
            _ => ("minecraft:chicken_variant", CHICKEN_SOUND_VARIANTS),
        };
        let variant =
            super::variant::pick(registry, &context, self.l()).unwrap_or(super::species::TEMPERATE);
        let bound = i32::try_from(sounds.len()).unwrap_or(1);
        let sound = sounds[usize::try_from(self.l().next_int_bounded(bound)).unwrap_or(0)];
        match &mut self.mob.species {
            Species::Cow(cow) => {
                cow.variant = variant;
                cow.sound_variant = sound;
            }
            Species::Chicken(chicken) => {
                chicken.variant = variant;
                chicken.sound_variant = sound;
            }
            Species::Pig(pig) => {
                pig.variant = variant;
                pig.sound_variant = sound;
            }
            _ => {}
        }
    }

    /// `Zombie.finalizeSpawn` (also the husk's first part).
    pub(crate) fn zombie(&mut self, group: &mut SpawnGroupData, pos: Vec3, yaw: f32) {
        self.mob_part();
        let multiplier = self.difficulty.special_multiplier();
        if !is_conversion(self.reason) {
            self.mob.mob.can_pick_up_loot = self.l().next_float() < 0.55 * multiplier;
        }
        if group.zombie.is_none() {
            let baby = self.l().next_float() < 0.05;
            group.zombie = Some(ZombieGroup {
                baby,
                can_spawn_jockey: true,
                tried_camel_husk: false,
            });
        }
        let zombie_group = group.zombie.unwrap_or_default();
        if zombie_group.baby {
            self.set_zombie_baby();
            if zombie_group.can_spawn_jockey {
                self.jockey_rolls(pos, yaw);
            }
        }
        let doors = self.l().next_float() < multiplier * 0.1;
        if let Some(zombie) = self.mob.species.zombie_mut() {
            zombie.can_break_doors = doors;
        }
        if !is_conversion(self.reason) {
            match self.mob.species {
                // ZF: the drowned's and the zombified piglin's own
                // `populateDefaultEquipmentSlots` (no armour).
                Species::Drowned(_) => super::kinds::drowned::populate_equipment(self),
                Species::Frostbite(_) => {
                    // `Frostbite.populateDefaultEquipmentSlots`: only the ice ball, 25%.
                    if self.l().next_float() > 0.75 {
                        self.equip(EquipmentSlot::Mainhand, "minecraft:ice_ball");
                    }
                }
                Species::ZombifiedPiglin(_) => {
                    super::kinds::zombified_piglin::populate_equipment(self);
                }
                _ => {
                    self.armour();
                    let chance = if self.hard { 0.05 } else { 0.01 };
                    if self.l().next_float() < chance {
                        let weapon = match self.l().next_int_bounded(6) {
                            0 => "minecraft:iron_sword",
                            1 => "minecraft:iron_spear",
                            _ => "minecraft:iron_shovel",
                        };
                        self.equip(EquipmentSlot::Mainhand, weapon);
                    }
                }
            }
            self.enchantment_rolls();
        }
        self.handle_attributes(multiplier);
    }

    /// `setBaby(true)` of a zombie: the flag and the transient `baby` speed bonus.
    pub(crate) fn set_zombie_baby(&mut self) {
        if let Some(zombie) = self.mob.species.zombie_mut() {
            zombie.baby = true;
        }
        self.mob.living.attributes.add_modifier(
            "minecraft:movement_speed",
            AttributeModifier::new("minecraft:baby", 0.5, Operation::AddMultipliedBase),
            false,
        );
    }

    /// A baby zombie's jockey rolls (M11b design D11, see the module documentation).
    pub(crate) fn jockey_rolls(&mut self, pos: Vec3, yaw: f32) {
        if self.l().next_float() < 0.05 {
            if let Some(chicken) = self.free_chicken_near(pos) {
                set_chicken_jockey(self.world, chicken);
                self.ride_stored(chicken);
            }
            return;
        }
        if self.l().next_float() < 0.05 {
            let Some(chicken_type) = crate::entity::types::type_id("minecraft:chicken") else {
                return;
            };
            let mut chicken = create(self.world, chicken_type, pos);
            chicken.base.yaw = yaw;
            chicken.base.pitch = 0.0;
            let difficulty = self.difficulty;
            // The same level accessor (and so the same random) as the zombie's.
            finalize_inner(
                self.world,
                &mut chicken,
                SpawnReason::Mount,
                &mut SpawnGroupData::default(),
                difficulty,
                self.level.as_deref_mut(),
            );
            if let EntityKind::Mob(mob) = &mut chicken.kind
                && let Species::Chicken(data) = &mut mob.species
            {
                data.jockey = true;
            }
            chicken.base.passenger_ids.push(self.id);
            let chicken_id = chicken.base.id;
            self.vehicle = Some(chicken_id);
            if add_mob(self.world, chicken, SpawnReason::Mount).is_none() {
                // Paper: a cancelled vehicle discards its passengers.
                self.vehicle = None;
                self.discarded = true;
            }
        }
    }

    /// `getEntitiesOfClass(Chicken, box.inflate(5, 3, 5), ENTITY_NOT_BEING_RIDDEN)`'s first
    /// entry around the baby's box at `pos`.
    pub(crate) fn free_chicken_near(&self, pos: Vec3) -> Option<i32> {
        let (half, height) = (f64::from(0.49_f32) / 2.0, f64::from(0.98_f32));
        let area = [
            pos.x - half - 5.0,
            pos.y - 3.0,
            pos.z - half - 5.0,
            pos.x + half + 5.0,
            pos.y + height + 3.0,
            pos.z + half + 5.0,
        ];
        let entities = &self.world.context_ref().entities;
        entities
            .query(&area, |entry| match entry {
                crate::entity::index::IndexEntry::Entity(id) => entities.get(id).is_some_and(|e| {
                    matches!(&e.kind, EntityKind::Mob(mob)
                        if matches!(mob.species, Species::Chicken(_)) && mob.living.health > 0.0)
                        && e.base.is_alive()
                        && e.base.passenger_ids.is_empty()
                        && e.base.vehicle.is_none()
                }),
                crate::entity::index::IndexEntry::Player(_) => false,
            })
            .into_iter()
            .find_map(|entry| match entry {
                crate::entity::index::IndexEntry::Entity(id) => Some(id),
                crate::entity::index::IndexEntry::Player(_) => None,
            })
    }

    /// `startRiding(chicken)` of the mob being finalized (not in the store yet): the stored
    /// chicken carries it.
    pub(crate) fn ride_stored(&mut self, chicken: i32) {
        if let Some(entity) = self.world.context().entities.get_mut(chicken) {
            entity.base.passenger_ids.push(self.id);
            self.vehicle = Some(chicken);
        }
    }

    /// `Husk.finalizeSpawn` after the zombie's part (at `pos` facing `yaw`).
    pub(crate) fn husk(
        &mut self,
        group: &mut SpawnGroupData,
        block: BlockPos,
        pos: Vec3,
        yaw: f32,
    ) {
        let multiplier = self.difficulty.special_multiplier();
        if !is_conversion(self.reason) {
            self.mob.mob.can_pick_up_loot = self.l().next_float() < 0.55 * multiplier;
        }
        let Some(zombie_group) = &mut group.zombie else {
            return;
        };
        zombie_group.tried_camel_husk = self.reason != SpawnReason::Natural;
        if zombie_group.tried_camel_husk {
            return;
        }
        let Some((width, height)) = crate::entity::types::type_id("minecraft:camel_husk")
            .and_then(crate::entity::types::info)
            .map(|info| (f64::from(info.width), f64::from(info.height)))
        else {
            return;
        };
        let (x, y, z) = (
            f64::from(block.x) + 0.5,
            f64::from(block.y),
            f64::from(block.z) + 0.5,
        );
        let aabb = [
            x - width / 2.0,
            y,
            z - width / 2.0,
            x + width / 2.0,
            y + height,
            z + width / 2.0,
        ];
        if no_collision(&*self.world, &aabb, &CollisionContext::empty()) {
            zombie_group.tried_camel_husk = true;
            if self.l().next_float() < 0.1 {
                self.equip(EquipmentSlot::Mainhand, "minecraft:iron_spear");
                self.camel_husk_jockey(pos, yaw);
            }
        }
    }

    /// The husk's camel husk (M11c1 MR): a camel husk at the husk, finalized with the husk's
    /// reason and no group, carrying the husk (`startRiding(camel, force)`) and added with the
    /// reason `JOCKEY`; then a parched at the husk facing its yaw, finalized the same way,
    /// riding behind it and added with its passengers. A cancelled camel discards the husk
    /// (Paper: no half of a jockey stays).
    fn camel_husk_jockey(&mut self, pos: Vec3, yaw: f32) {
        let (Some(camel_type), Some(parched_type)) = (
            crate::entity::types::type_id("minecraft:camel_husk"),
            crate::entity::types::type_id("minecraft:parched"),
        ) else {
            return;
        };
        let (difficulty, reason) = (self.difficulty, self.reason);
        let mut camel = create(self.world, camel_type, pos);
        finalize_inner(
            self.world,
            &mut camel,
            reason,
            &mut SpawnGroupData::default(),
            difficulty,
            self.level.as_deref_mut(),
        );
        camel.base.passenger_ids.push(self.id);
        let camel_id = camel.base.id;
        self.vehicle = Some(camel_id);
        if add_mob(self.world, camel, SpawnReason::Jockey).is_none() {
            self.vehicle = None;
            self.discarded = true;
            return;
        }
        let mut parched = create(self.world, parched_type, pos);
        parched.base.yaw = yaw;
        parched.base.pitch = 0.0;
        finalize_inner(
            self.world,
            &mut parched,
            reason,
            &mut SpawnGroupData::default(),
            difficulty,
            self.level.as_deref_mut(),
        );
        let room = self
            .world
            .context_ref()
            .entities
            .get(camel_id)
            .is_some_and(|camel| {
                camel.base.passenger_ids.len() <= super::kinds::camel::MAX_PASSENGERS_BEFORE_ADD
            });
        if room && parched.base.removal.is_none() {
            parched.base.vehicle = Some(camel_id);
            if let Some(camel) = self.world.context().entities.get_mut(camel_id) {
                camel.base.passenger_ids.push(parched.base.id);
            }
        }
        add_mob(self.world, parched, SpawnReason::Jockey);
    }

    /// `AbstractSkeleton.finalizeSpawn` (the weapon goal is reassessed when the skeleton is
    /// added: [`on_added`]).
    pub(crate) fn skeleton(&mut self) {
        self.mob_part();
        self.armour();
        self.equip(EquipmentSlot::Mainhand, "minecraft:bow");
        self.enchantment_rolls();
        let multiplier = self.difficulty.special_multiplier();
        self.mob.mob.can_pick_up_loot = self.l().next_float() < 0.55 * multiplier;
    }

    /// `Spider.finalizeSpawn` (see the module documentation).
    pub(crate) fn spider(&mut self, group: &mut SpawnGroupData, pos: Vec3, yaw: f32) {
        self.mob_part();
        if self.l().next_int_bounded(100) == 0
            && let Some(skeleton_type) = crate::entity::types::type_id("minecraft:skeleton")
        {
            // The skeleton jockey: `snapTo(spider, yaw, 0)` and `finalizeSpawn` with the
            // spider's reason and no group, then `startRiding(spider)` (design D11): the rider
            // waits in the mob scratch until `add_mob` adds it after the spider.
            let mut skeleton = create(self.world, skeleton_type, pos);
            skeleton.base.yaw = yaw;
            skeleton.base.pitch = 0.0;
            let (difficulty, reason) = (self.difficulty, self.reason);
            // The same level accessor (and so the same random) as the spider's.
            finalize_inner(
                self.world,
                &mut skeleton,
                reason,
                &mut SpawnGroupData::default(),
                difficulty,
                self.level.as_deref_mut(),
            );
            if skeleton.base.removal.is_none() {
                skeleton.base.vehicle = Some(self.id);
                self.world.context().mob_tick.jockey_riders.push(skeleton);
            }
        }
        if group.is_empty() {
            let mut effect = None;
            if self.hard && self.l().next_float() < 0.1 * self.difficulty.special_multiplier() {
                let selection = self.l().next_int_bounded(5);
                effect = Some(super::kinds::spider::random_effect(selection));
            }
            group.spider = Some(effect);
        }
        if let Some(Some(name)) = group.spider
            && let Some(effect) = plank_data::effects::mob_effect_id(name)
        {
            // `addEffect(new MobEffectInstance(effect, -1))` (Paper's cause `SPIDER_SPAWN`);
            // its side effects run with the mob's first effect update.
            self.mob
                .living
                .effects
                .add(crate::living::effects::MobEffectInstance::new(
                    u32::from(effect),
                    crate::living::effects::INFINITE_DURATION,
                    0,
                ));
        }
    }

    /// `Strider.spawnJockey` (M11c1 NF): the rider `rider` (created, not added) is placed at
    /// `pos` facing `yaw` with pitch 0 and finalized with the reason `JOCKEY` and `group` on
    /// the same level accessor (and random) as the mount, then `startRiding(mount)`: it waits
    /// in the mob scratch until [`add_mob`] adds it after the mount, which it carries. The rider
    /// is handed to `configure` between the two (the equipment vanilla sets after riding).
    pub(crate) fn finalize_jockey(
        &mut self,
        mut rider: Entity,
        group: &mut SpawnGroupData,
        (pos, yaw): (Vec3, f32),
        configure: impl FnOnce(&mut Entity),
    ) {
        rider.base.pos = pos;
        rider.base.old_pos = pos;
        rider.base.yaw = yaw;
        rider.base.pitch = 0.0;
        let difficulty = self.difficulty;
        finalize_inner(
            self.world,
            &mut rider,
            SpawnReason::Jockey,
            group,
            difficulty,
            self.level.as_deref_mut(),
        );
        configure(&mut rider);
        if rider.base.removal.is_none() {
            rider.base.vehicle = Some(self.id);
            self.world.context().mob_tick.jockey_riders.push(rider);
        }
    }

    /// `Zombie.handleAttributes`, from the entity random.
    pub(crate) fn handle_attributes(&mut self, multiplier: f32) {
        // ZF: the zombified piglin's `randomizeReinforcementsChance` sets 0 without a draw.
        let reinforcements = if matches!(self.mob.species, Species::ZombifiedPiglin(_)) {
            0.0
        } else {
            self.e().next_double() * f64::from(0.1_f32)
        };
        let attributes = &mut self.mob.living.attributes;
        attributes.set_base(SPAWN_REINFORCEMENTS, reinforcements);
        let knockback = self.e().next_double() * f64::from(0.05_f32);
        add_or_replace(
            &mut self.mob.living.attributes,
            "minecraft:knockback_resistance",
            AttributeModifier::new(RANDOM_SPAWN_BONUS, knockback, Operation::AddValue),
        );
        let follow = self.e().next_double() * 1.5 * f64::from(multiplier);
        if follow > 1.0 {
            add_or_replace(
                &mut self.mob.living.attributes,
                FOLLOW_RANGE,
                AttributeModifier::new(
                    "minecraft:zombie_random_spawn_bonus",
                    follow,
                    Operation::AddMultipliedTotal,
                ),
            );
        }
        if self.e().next_float() < multiplier * 0.05 {
            let bonus = self.e().next_double() * 0.25 + 0.5;
            add_or_replace(
                &mut self.mob.living.attributes,
                SPAWN_REINFORCEMENTS,
                AttributeModifier::new(LEADER_BONUS, bonus, Operation::AddValue),
            );
            let health = self.e().next_double() * 3.0 + 1.0;
            add_or_replace(
                &mut self.mob.living.attributes,
                "minecraft:max_health",
                AttributeModifier::new(LEADER_BONUS, health, Operation::AddMultipliedTotal),
            );
            if !is_conversion(self.reason) {
                self.mob.living.health = self.mob.living.max_health();
            }
            if let Some(zombie) = self.mob.species.zombie_mut() {
                zombie.can_break_doors = true;
            }
        }
    }

    /// The material tier of spawn armour: one of the three lowest, then three chances of a
    /// step up, all drawn.
    fn armour_tier(&mut self) -> i32 {
        let mut tier = self.l().next_int_bounded(3);
        for _ in 0..3 {
            if self.l().next_float() < 0.1087 {
                tier += 1;
            }
        }
        tier
    }

    /// `Mob.populateDefaultEquipmentSlots`.
    pub(crate) fn armour(&mut self) {
        let gate = 0.15 * self.difficulty.special_multiplier();
        if self.l().next_float() >= gate {
            return;
        }
        let tier = self.armour_tier();
        let stop_chance = if self.hard { 0.1 } else { 0.25 };
        let pieces = [
            EquipmentSlot::Head,
            EquipmentSlot::Chest,
            EquipmentSlot::Legs,
            EquipmentSlot::Feet,
        ];
        for (index, slot) in pieces.into_iter().enumerate() {
            // Every piece after the first is preceded by a roll that may end the set, drawn
            // whether or not the slot is free.
            if index > 0 && self.l().next_float() < stop_chance {
                break;
            }
            if self.mob.mob.equipment.get(slot).is_empty()
                && let Some(item) = armour_item(slot, tier)
            {
                self.equip(slot, item);
            }
        }
    }

    /// `populateDefaultEquipmentEnchantments`: each non-empty slot rolls its chance and, on
    /// a hit, the spawn equipment provider enchants it (`enchantItemFromProvider`), whose
    /// selection draws from the same entity random right there.
    pub(crate) fn enchantment_rolls(&mut self) {
        let rolls = [
            (EquipmentSlot::Mainhand, 0.25),
            (EquipmentSlot::Feet, 0.5),
            (EquipmentSlot::Legs, 0.5),
            (EquipmentSlot::Chest, 0.5),
            (EquipmentSlot::Head, 0.5),
        ];
        for (slot, chance) in rolls {
            self.enchant_spawned_equipment(slot, chance);
        }
    }

    /// `Mob.enchantSpawnedEquipment(slot, chance, …)`: a non-empty stack rolls
    /// `nextFloat < chance × multiplier` and, on a hit, the spawn equipment provider
    /// enchants it, drawing from the same level random right there.
    pub(crate) fn enchant_spawned_equipment(&mut self, slot: EquipmentSlot, chance: f32) {
        if self.mob.mob.equipment.get(slot).is_empty() {
            return;
        }
        let multiplier = self.difficulty.special_multiplier();
        if self.l().next_float() < chance * multiplier {
            let mut stack = self.mob.mob.equipment.get(slot).clone();
            crate::enchant::provider::apply_with_difficulty(
                &mut stack,
                "minecraft:mob_spawn_equipment",
                self.l(),
                multiplier,
            );
            self.mob.mob.equipment.set(slot, stack);
        }
    }

    /// `setItemSlot(slot, new ItemStack(item))` (no equip sound: a mob being finalized is in
    /// its first tick).
    pub(crate) fn equip(&mut self, slot: EquipmentSlot, item: &str) {
        if let Some(item) = ItemId::from_name(item) {
            self.mob.mob.equipment.set(slot, ItemStack::of(item, 1));
        }
    }
}

/// `setChickenJockey(true)` of the stored chicken `id`.
fn set_chicken_jockey(world: &mut dyn BlockWorld, id: i32) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
        && let Species::Chicken(data) = &mut mob.species
    {
        data.jockey = true;
    }
}

/// `random_spawn_bonus`.
const RANDOM_SPAWN_BONUS: &str = "minecraft:random_spawn_bonus";
/// `leader_zombie_bonus`.
const LEADER_BONUS: &str = "minecraft:leader_zombie_bonus";
/// `minecraft:follow_range`.
const FOLLOW_RANGE: &str = "minecraft:follow_range";
/// `minecraft:spawn_reinforcements`.
const SPAWN_REINFORCEMENTS: &str = "minecraft:spawn_reinforcements";
/// `AgeableMob.getBabyStartAge` (−24000).
pub const BABY_START_AGE: i32 = -24000;

/// `addOrReplacePermanentModifier`: the old modifier with the id goes, the new one is
/// appended.
fn add_or_replace(
    attributes: &mut crate::attribute::map::AttributeMap,
    name: &str,
    modifier: AttributeModifier,
) {
    attributes.remove_modifier(name, &modifier.id);
    attributes.add_modifier(name, modifier, true);
}

/// `getEquipmentForSlot(slot, tier)`.
fn armour_item(slot: EquipmentSlot, tier: i32) -> Option<&'static str> {
    const TIERS: [&str; 6] = [
        "leather",
        "copper",
        "golden",
        "chainmail",
        "iron",
        "diamond",
    ];
    let piece = match slot {
        EquipmentSlot::Head => "helmet",
        EquipmentSlot::Chest => "chestplate",
        EquipmentSlot::Legs => "leggings",
        EquipmentSlot::Feet => "boots",
        _ => return None,
    };
    let material = TIERS.get(usize::try_from(tier).ok()?)?;
    ARMOUR
        .iter()
        .find(|(m, p, _)| m == material && *p == piece)
        .map(|(_, _, name)| *name)
}

/// The armour items by material and piece.
const ARMOUR: [(&str, &str, &str); 24] = [
    ("leather", "helmet", "minecraft:leather_helmet"),
    ("leather", "chestplate", "minecraft:leather_chestplate"),
    ("leather", "leggings", "minecraft:leather_leggings"),
    ("leather", "boots", "minecraft:leather_boots"),
    ("copper", "helmet", "minecraft:copper_helmet"),
    ("copper", "chestplate", "minecraft:copper_chestplate"),
    ("copper", "leggings", "minecraft:copper_leggings"),
    ("copper", "boots", "minecraft:copper_boots"),
    ("golden", "helmet", "minecraft:golden_helmet"),
    ("golden", "chestplate", "minecraft:golden_chestplate"),
    ("golden", "leggings", "minecraft:golden_leggings"),
    ("golden", "boots", "minecraft:golden_boots"),
    ("chainmail", "helmet", "minecraft:chainmail_helmet"),
    ("chainmail", "chestplate", "minecraft:chainmail_chestplate"),
    ("chainmail", "leggings", "minecraft:chainmail_leggings"),
    ("chainmail", "boots", "minecraft:chainmail_boots"),
    ("iron", "helmet", "minecraft:iron_helmet"),
    ("iron", "chestplate", "minecraft:iron_chestplate"),
    ("iron", "leggings", "minecraft:iron_leggings"),
    ("iron", "boots", "minecraft:iron_boots"),
    ("diamond", "helmet", "minecraft:diamond_helmet"),
    ("diamond", "chestplate", "minecraft:diamond_chestplate"),
    ("diamond", "leggings", "minecraft:diamond_leggings"),
    ("diamond", "boots", "minecraft:diamond_boots"),
];

/// `EntityType.spawn(level, pos, reason)`: creates a mob of type `type_id` at the centre of
/// `pos`, picks its yaw from the level random (`nextFloat × 360`, wrapped, copied to the head
/// and body), finalizes it, adds it (the `entity.spawn` hook), then plays its ambient sound
/// (`playAmbientSound`: a two-draw pitch from the entity random when it has one). Its id,
/// `None` when nothing was added.
pub fn spawn(
    world: &mut dyn BlockWorld,
    type_id: i32,
    pos: BlockPos,
    reason: SpawnReason,
) -> Option<i32> {
    spawn_with(world, type_id, pos, reason, &mut |_, _| {})
}

/// [`spawn`] with `configure` run after `finalizeSpawn` and before the entity is added: the
/// caller's last setup (Paper sets a wandering trader's despawn timer there, so plugins see it
/// on the spawn event and a cancel leaves nothing).
pub fn spawn_with(
    world: &mut dyn BlockWorld,
    type_id: i32,
    pos: BlockPos,
    reason: SpawnReason,
    configure: &mut dyn FnMut(&mut dyn BlockWorld, &mut Entity),
) -> Option<i32> {
    let at = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let mut entity = create(world, type_id, at);
    let yaw = wrap_degrees(world.context().random.next_float() * 360.0);
    entity.base.yaw = yaw;
    entity.base.old_yaw = yaw;
    entity.base.pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = yaw;
        mob.mob.body.body_yaw = yaw;
    }
    finalize_spawn(world, &mut entity, reason, &mut SpawnGroupData::default());
    configure(world, &mut entity);
    let id = add_mob(world, entity, reason)?;
    play_ambient_sound(world, id);
    Some(id)
}

/// `Mth.wrapDegrees` for a float.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// `Mob.playAmbientSound` of the stored mob `id`: nothing without an ambient sound; else the
/// voice pitch (two `nextFloat` of the entity random, also for a silent mob) and the sound.
pub fn play_ambient_sound(world: &mut dyn BlockWorld, id: i32) {
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let type_id = entity.base.type_id;
    // A closed shulker plays nothing (M11c1 GS: `Shulker.playAmbientSound`).
    if super::kinds::shulker::is_closed(mob) {
        return;
    }
    // A resting bat's `getAmbientSound` draws first (M11b BJ).
    let resting_bat = super::kinds::bat::mob_resting(mob);
    // M11d WF: `Wolf.getAmbientSound` (the anger branch, else one nextInt(3) draw).
    let wolf = super::kinds::wolf::ambient_facts(mob, world.game_time());
    // M11d FO: `Fox.getAmbientSound` (sleep, the night screech draw, ambient).
    let fox = super::kinds::fox::ambient_facts(mob, entity.base.bounding_box(), &*world);
    // M11d TT: `Turtle.getAmbientSound` (the land ambient on land, on ground and adult).
    let turtle = matches!(mob.species, super::species::Species::Turtle(_)).then(|| {
        super::kinds::turtle::ambient_override(
            entity.base.physics.in_water,
            entity.base.on_ground,
            mob.is_baby(),
        )
    });
    // `Axolotl.getAmbientSound` (the water idle in water).
    let axolotl = matches!(mob.species, super::species::Species::Axolotl(_))
        .then(|| super::kinds::axolotl::ambient_override(entity.base.physics.in_water));
    let species_sound = if wolf.is_none() && fox.is_none() {
        let base = super::living::species_sound(mob, type_id, SoundKind::Ambient);
        turtle.flatten().or(axolotl.flatten()).or(base)
    } else {
        None
    };
    let volume = super::living::mob_sound_volume(mob, type_id);
    let baby = mob.is_baby();
    // `Parrot.getAmbient` (one draw in 1,000 picks an imitation, not in peaceful).
    let parrot = matches!(mob.species, super::species::Species::Parrot(_));
    let peaceful = world.context_ref().environment.difficulty == 0;
    let random = &mut world.context().entity_random;
    let sound = if let Some(wolf) = wolf {
        super::kinds::wolf::ambient_sound(wolf, random)
    } else if let Some(fox) = fox {
        super::kinds::fox::ambient_sound(fox, random)
    } else {
        if resting_bat && random.next_int(4) != 0 {
            return;
        }
        if parrot {
            super::kinds::parrot::ambient_sound(random, peaceful)
        } else {
            species_sound
        }
    };
    let Some(sound) = sound else {
        return;
    };
    let pitch = super::living::voice_pitch_of(random, type_id, baby);
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    cx.sound(sound, volume, pitch);
}

/// Which of a mob's sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundKind {
    /// `getAmbientSound`.
    Ambient,
    /// `getHurtSound`.
    Hurt,
    /// `getDeathSound`.
    Death,
}

/// Adds the finalized mob `entity` for `reason` (`addFreshEntityWithPassengers`): the
/// `entity.spawn` hook first (a cancel discards it; its draws stay made), then the store and
/// the `EntitySpawned` post-event, then [`on_added`]. Its id, `None` when the hook cancelled
/// it.
///
/// M11b (design D11): a mob already discarded (its jockey chicken was cancelled) is not added
/// and asks nothing; a cancel also discards its stored vehicle and passengers (Paper), so no
/// half of a jockey stays.
pub fn add_mob(world: &mut dyn BlockWorld, mut entity: Entity, reason: SpawnReason) -> Option<i32> {
    if entity.base.removal.is_some() {
        return None;
    }
    // Paper's `addFreshEntityWithPassengers(entity, reason)` stamps the spawn reason on
    // the entity (saved as `Paper.SpawnReason`); the caps read it back.
    entity.base.spawn_reason = Some(reason);
    let context = world.context_ref();
    let type_name = crate::entity::types::type_name(entity.base.type_id).unwrap_or("");
    let decision = context.hooks.ask(|hooks| {
        let event = EntitySpawn {
            entity: entity.base.id,
            entity_type: type_name,
            pos: entity.base.pos,
            reason,
        };
        hooks.entity_spawn(context.hook_scope(), &event)
    });
    // M11b (design D11): the riders its `finalizeSpawn` made wait for it.
    let riders = take_jockey_riders(world, entity.base.id);
    if matches!(decision, Decision::Cancel) {
        // Paper: a cancelled vehicle discards its passengers (the waiting riders are dropped).
        let linked = entity
            .base
            .vehicle
            .into_iter()
            .chain(entity.base.passenger_ids);
        for other in linked.collect::<Vec<_>>() {
            if world.context_ref().entities.get(other).is_some() {
                super::remove_mob(world, other, crate::entity::RemovalReason::Discarded);
            }
        }
        return None;
    }
    let id = crate::entity::add_fresh_entity(world, entity);
    world.context().observe(|| Observed::EntitySpawned {
        entity: id,
        entity_type: type_name,
        reason,
    });
    on_added(world, id);
    // `addFreshEntityWithPassengers`: the riders after the vehicle, with its reason (a
    // cancelled rider discards the vehicle too).
    for rider in riders {
        add_mob(world, rider, reason);
    }
    world
        .context_ref()
        .entities
        .get(id)
        .filter(|entity| entity.base.is_alive())
        .map(|_| id)
}

/// The waiting riders of the vehicle `vehicle` (see [`super::MobTickScratch::jockey_riders`]).
fn take_jockey_riders(world: &mut dyn BlockWorld, vehicle: i32) -> Vec<Entity> {
    let waiting = &mut world.context().mob_tick.jockey_riders;
    if waiting.is_empty() {
        return Vec::new();
    }
    let (riders, others) = std::mem::take(waiting)
        .into_iter()
        .partition(|rider| rider.base.vehicle == Some(vehicle));
    *waiting = others;
    riders
}

/// `EntityType.spawn(level, stack, user, spawnPos, reason, tryMoveDown, movedUp)` of a spawn
/// egg's type `type_id` (the egg used on a block or in water, a dispensed egg): the mob at the
/// centre of `spawn_pos` (its constructor draws from `E`), moved down onto what it stands on
/// when `try_move_down` ([`egg_y_offset`]), a yaw from the level random, finalized for
/// `reason`, added through the `entity.spawn` hook, then its ambient sound. Its id, `None` when
/// nothing was added (a type that is not a simulated mob, a cancelled spawn).
pub fn spawn_from_egg(
    world: &mut dyn BlockWorld,
    type_id: i32,
    spawn_pos: BlockPos,
    try_move_down: bool,
    moved_up: bool,
    reason: SpawnReason,
) -> Option<i32> {
    spawn_from_egg_with_stack(
        world,
        type_id,
        spawn_pos,
        try_move_down,
        moved_up,
        reason,
        super::egg_config::Egg {
            stack: &ItemStack::EMPTY,
            may_place_nbt: false,
        },
    )
}

/// `EntityType.create`'s `canSpawn` refusal: `difficulty == PEACEFUL` for a type that is not
/// `isAllowedInPeaceful()`. The spawn paths that ask it make nothing, with no draws.
pub fn refused_in_peaceful(world: &dyn BlockWorld, type_id: i32) -> bool {
    world.context_ref().environment.difficulty == 0
        && Species::for_type(type_id).despawns_in_peaceful()
}

/// [`spawn_from_egg`] of `egg`: its components and `entity_data` configure the mob
/// after its `finalizeSpawn` ([`super::egg_config::apply_stack_config`]).
pub fn spawn_from_egg_with_stack(
    world: &mut dyn BlockWorld,
    type_id: i32,
    spawn_pos: BlockPos,
    try_move_down: bool,
    moved_up: bool,
    reason: SpawnReason,
    egg: super::egg_config::Egg<'_>,
) -> Option<i32> {
    // A monster is not made in peaceful, so a dispenser keeps its egg.
    if refused_in_peaceful(world, type_id) {
        return None;
    }
    let center = Vec3::new(
        f64::from(spawn_pos.x) + 0.5,
        f64::from(spawn_pos.y),
        f64::from(spawn_pos.z) + 0.5,
    );
    let mut entity = create(world, type_id, center);
    if !matches!(entity.kind, EntityKind::Mob(_)) {
        return None;
    }
    let y_offset = if try_move_down {
        egg_y_offset(
            world.as_dyn(),
            spawn_pos,
            moved_up,
            f64::from(entity.base.width) / 2.0,
        )
    } else {
        0.0
    };
    let at = Vec3::new(center.x, center.y + y_offset, center.z);
    entity.base.pos = at;
    entity.base.old_pos = at;
    let yaw = world.context().random.next_float() * 360.0;
    crate::block_entity::spawner::set_spawn_yaw(&mut entity, yaw);
    finalize_spawn(world, &mut entity, reason, &mut SpawnGroupData::default());
    super::egg_config::apply_stack_config(&mut entity, egg);
    let id = add_mob(world, entity, reason)?;
    play_ambient_sound(world, id);
    Some(id)
}

/// `EntityType.getYOffset`: with a box of half width `half` one block above `spawn_pos`,
/// `1 +` its move down (at most 1, or 2 when `moved_up`) onto the collision boxes of
/// `spawn_pos` (and the block below it when `moved_up`) under it.
pub fn egg_y_offset(world: &dyn BlockWorld, spawn_pos: BlockPos, moved_up: bool, half: f64) -> f64 {
    let (x, z) = (f64::from(spawn_pos.x) + 0.5, f64::from(spawn_pos.z) + 0.5);
    let bottom = f64::from(spawn_pos.y) + 1.0;
    let mut movement: f64 = if moved_up { -2.0 } else { -1.0 };
    let below = BlockPos::new(spawn_pos.x, spawn_pos.y - 1, spawn_pos.z);
    let blocks: &[BlockPos] = if moved_up {
        &[spawn_pos, below]
    } else {
        &[spawn_pos]
    };
    for &block in blocks {
        let (bx, by, bz) = (f64::from(block.x), f64::from(block.y), f64::from(block.z));
        for shape in crate::blocks::support::collision_shape(world.state(block)) {
            let overlaps = shape[0] + bx < x + half
                && shape[3] + bx > x - half
                && shape[2] + bz < z + half
                && shape[5] + bz > z - half;
            let top = shape[4] + by;
            if overlaps && top <= bottom + 1.0E-7 {
                movement = movement.max(top - bottom);
            }
        }
    }
    1.0 + movement
}

/// What a mob needs once it is in the store (a spawned one through [`add_mob`], a loaded one
/// from the application after `add_fresh_entity`): the skeleton's `reassessWeaponGoal`
/// (through [`super::kinds::on_equip`] of the main hand), which `finalizeSpawn` and
/// `readAdditionalSaveData` run, and a zombie's `setCanBreakDoors` goal and navigation part
/// ([`super::kinds::zombie::sync_door_goal`]: `finalizeSpawn`, a conversion and
/// `readAdditionalSaveData` set only the flag).
pub fn on_added(world: &mut dyn BlockWorld, id: i32) {
    // M11c2 WD: a warden joins the game event listeners under its entity key.
    let is_warden = matches!(
        world.context_ref().entities.get(id).map(|e| &e.kind),
        Some(EntityKind::Mob(mob)) if matches!(mob.species, Species::Warden(_))
    );
    if is_warden {
        super::kinds::warden::register_listener(world, id);
        return;
    }
    // The equipment's attribute modifiers wait for the first tick's `detectEquipmentUpdates`:
    // `addFreshEntity` pairs the mob before it (SD's summons: Paper's pairing has no armour
    // modifiers, its first update has them).
    let mut ai = match world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        Some(EntityKind::Mob(mob)) if mob.species.skeleton().is_some() => mob.ai.take(),
        Some(EntityKind::Mob(mob)) if mob.species.zombie().is_some() => {
            let mob = &mut **mob;
            if let Some(ai) = mob.ai.as_deref_mut() {
                super::kinds::zombie::sync_door_goal(ai, &mut mob.species);
            }
            return;
        }
        _ => return,
    };
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    super::kinds::on_equip(ai.as_deref_mut(), &mut cx, EquipmentSlot::Mainhand);
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind) {
        mob.ai = ai;
    }
}
