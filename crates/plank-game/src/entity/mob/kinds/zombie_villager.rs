//! `minecraft:zombie_villager` (M11c1 ZF): a zombie with villager data. The cure is M11e ZC
//! ([`cure`]).
//!
//! **Data** ([`ZombieVillagerData`]): `VillagerData` (type, profession, level; synched
//! `DATA_VILLAGER_DATA`), `VillagerDataFinalized`, the opaque `Offers` and `Gossips` tags,
//! `Xp`, and the cure's [`cure::CureState`] (`ConversionTime`, -1 when not converting, and
//! `ConversionPlayer`). The
//! constructor draws the profession from `E` (`BuiltInRegistries.VILLAGER_PROFESSION.getRandom`,
//! in `Entity`'s constructor before the yaw: [`random_profession`]); `finalizeSpawn` first sets
//! the type from the biome at the mob's block unless the data is finalized
//! (`finalizeVillagerType`), then runs the zombie's.
//!
//! The goals, reinforcements, doors and babies are the zombie's ([`super::zombie`]); it does not
//! convert in water. A zombie villager with experience (or converting) never despawns far
//! away.
//!
//! Known differences (L12): a villager killed by a zombie is not infected yet in this base
//! (M11e VC has it); the baby's voice pitch is a zombie's; a loaded conversion keeps its
//! time but does not re-apply the strength effect or broadcast the cure event on load (the
//! load has no level); the cure's advancement trigger is not modelled.
pub mod cure;

#[cfg(test)]
mod tests;

use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::sounds::MobSoundSet;
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::ZombieData;
use super::super::{Mob, MobCtx};
use crate::entity::EntityRef;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

pub use super::villager::data::VillagerData;
use super::villager::data::{PROFESSIONS, TYPES, registry_id};

/// `ZombieVillager`'s fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ZombieVillagerData {
    /// The zombie fields.
    pub zombie: ZombieData,
    /// `DATA_VILLAGER_DATA` (`VillagerData`).
    pub villager: VillagerData,
    /// `DATA_VILLAGER_DATA_FINALIZED` (`VillagerDataFinalized`).
    pub finalized: bool,
    /// `tradeOffers` (`Offers`), opaque.
    pub offers: Option<Tag>,
    /// `gossips` (`Gossips`), opaque.
    pub gossips: Option<Tag>,
    /// The cure's saved fields (`ConversionTime`, `ConversionPlayer`).
    pub cure: cure::CureState,
    /// `villagerXp` (`Xp`).
    pub xp: i32,
}

impl ZombieVillagerData {
    /// Whether it is converting (`DATA_CONVERTING_ID`).
    pub const fn converting(&self) -> bool {
        self.cure.converting()
    }

    /// `readAdditionalSaveData`: the zombie's keys, then the villager's.
    pub fn load(&mut self, nbt: &Compound) {
        super::zombie::load_data_with(&mut self.zombie, nbt, false, false);
        let data = nbt.compound("VillagerData");
        if nbt.boolean("VillagerDataFinalized").unwrap_or(false) || data.is_some() {
            self.finalized = true;
            if let Some(data) = data {
                self.villager = VillagerData::read(data);
            }
        }
        self.offers = nbt.get("Offers").cloned();
        self.gossips = nbt.get("Gossips").cloned();
        self.cure.load(nbt);
        self.xp = nbt.int("Xp").unwrap_or(0);
    }

    /// `addAdditionalSaveData`: the zombie's keys, then the villager's.
    pub fn save(&self, out: &mut Compound) {
        super::zombie::save_data_with(&self.zombie, out, false, false);
        out.insert("VillagerData", Tag::Compound(self.villager.write()));
        out.insert("VillagerDataFinalized", self.finalized);
        if let Some(offers) = &self.offers {
            out.insert("Offers", offers.clone());
        }
        if let Some(gossips) = &self.gossips {
            out.insert("Gossips", gossips.clone());
        }
        self.cure.save(out);
        out.insert("Xp", self.xp);
    }
}

/// The NBT keys the kind's codec owns (the zombie's are in the species keys).
pub const KEYS: &[&str] = &[
    "VillagerData",
    "VillagerDataFinalized",
    "Offers",
    "Gossips",
    "ConversionTime",
    "ConversionPlayer",
    "Xp",
];

/// `BuiltInRegistries.VILLAGER_PROFESSION.getRandom(E)`: `E.nextInt(size)`.
pub fn random_profession(e: &mut JavaRandom) -> u32 {
    let size = plank_data::registry::static_registry(PROFESSIONS)
        .map_or(0, |registry| registry.entries.len());
    match i32::try_from(size) {
        Ok(size) if size > 0 => e.next_int(size).cast_unsigned(),
        _ => 0,
    }
}

/// `VillagerType.byBiome`: the villager type of the biome named `biome`.
pub fn type_for_biome(biome: &str) -> &'static str {
    match biome.strip_prefix("minecraft:").unwrap_or(biome) {
        "badlands" | "desert" | "eroded_badlands" | "wooded_badlands" => "minecraft:desert",
        "bamboo_jungle" | "jungle" | "sparse_jungle" => "minecraft:jungle",
        "savanna_plateau" | "savanna" | "windswept_savanna" => "minecraft:savanna",
        // 26.4 adds the ice caves; the biome does not exist in 26.3 mode.
        "ice_caves" if plank_data::game_data::current() == plank_data::GameVersion::V26_4 => {
            "minecraft:snow"
        }
        "deep_frozen_ocean" | "frozen_ocean" | "frozen_river" | "ice_spikes" | "snowy_beach"
        | "snowy_taiga" | "snowy_plains" | "grove" | "snowy_slopes" | "frozen_peaks"
        | "jagged_peaks" => "minecraft:snow",
        "swamp" | "mangrove_swamp" => "minecraft:swamp",
        "old_growth_spruce_taiga"
        | "old_growth_pine_taiga"
        | "windswept_gravelly_hills"
        | "windswept_hills"
        | "taiga"
        | "windswept_forest" => "minecraft:taiga",
        _ => "minecraft:plains",
    }
}

/// `registerGoals`: the zombie's.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    super::zombie::register_goals(ai, type_id);
}

/// The constructor's species draws from `E` after the goals.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

/// `finalizeSpawn`: `finalizeVillagerType` (the type from the biome at the mob's block, unless
/// finalized), then the zombie's.
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of the position")]
    let block = plank_types::BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    let biome = crate::environment::biome_zoom::biome_at(&*fin.world, block);
    let biome_name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome))
        .unwrap_or("minecraft:plains");
    if let super::super::species::Species::ZombieVillager(data) = &mut fin.mob.species
        && !data.finalized
    {
        data.villager.villager_type = registry_id(TYPES, type_for_biome(biome_name));
        data.finalized = true;
    }
    fin.zombie(group, pos, yaw);
}

/// The synched values the record decides: `DATA_CONVERTING_ID`, `DATA_VILLAGER_DATA` and
/// `DATA_VILLAGER_DATA_FINALIZED`.
pub fn sync_data(type_id: i32, data: &ZombieVillagerData, synched: &mut SynchedData) {
    if let Some(slot) = index(type_id, "DATA_CONVERTING_ID") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.converting()));
    }
    if let Some(slot) = index(type_id, "DATA_VILLAGER_DATA") {
        if data.villager == VillagerData::default() {
            synched.reset(slot);
        } else {
            synched.set(slot, DataValue::Encoded(data.villager.encode()));
        }
    }
    if let Some(slot) = index(type_id, "DATA_VILLAGER_DATA_FINALIZED") {
        synched.set_typed(type_id, slot, DataValue::Boolean(data.finalized));
    }
}

/// The type's spawn rule: `Monster.checkMonsterSpawnRules`.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::super::placement::monster_rule(world, type_id, reason, pos, l)
}

/// `customServerAiStep`.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let _ = (cx, brain);
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep` (`Zombie.tick`'s tail): no drowning conversion
/// (`convertsInWater` is false), the living flags.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    super::skeleton::sync_living_flags(cx);
}

/// The species part of `tick` before the living tick: the cure's countdown; `true` when the
/// mob left the level (it converted).
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    cure::tick_conversion(cx);
    cx.entity().is_none()
}

/// The species part of `tick` after the living tick.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// The species part of `hurtServer` after the living one: the zombie's reinforcements.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    super::zombie::on_hurt(cx, source, outcome);
}

/// The species part of `hurtServer` before the living one: `Some` answers the hurt.
pub fn before_hurt(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> Option<HurtOutcome> {
    let _ = (world, id, source, amount);
    None
}

/// `mobInteract`: a golden apple on a weakened zombie villager consumes one and starts the
/// cure, drawing the wait from `E`; without weakness it only consumes the action, and any
/// other item is the zombie's interaction.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if ItemId::from_name("minecraft:golden_apple") != Some(item) {
        return InteractionResult::Pass;
    }
    let weak = plank_data::effects::mob_effect_id("minecraft:weakness")
        .is_some_and(|effect| cx.mob().living.effects.has(u32::from(effect)));
    if !weak {
        return InteractionResult::Consume;
    }
    // `this.random.nextInt(2401) + 3600`, drawn before the effects change.
    let time = cx.e().next_int(2401) + cure::VILLAGER_CONVERSION_WAIT_MIN;
    let uuid = cx.players.living(player).map(|living| living.uuid);
    cure::start_converting(cx, uuid, time, true);
    InteractionResult::Success(SwingSource::Server)
}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = (mob, type_id);
    let sound = super::zombie::sound;
    MobSoundSet {
        ambient: sound("minecraft:entity.zombie_villager.ambient"),
        hurt: sound("minecraft:entity.zombie_villager.hurt"),
        death: sound("minecraft:entity.zombie_villager.death"),
        step: sound("minecraft:entity.zombie_villager.step"),
    }
}

/// `getBaseExperienceReward`: the zombie's.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::zombie::experience_reward(cx)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = (cx, target, power);
}

/// The species' own move control: whether it ran instead of the default one.
pub fn move_control_tick(
    cx: &mut MobCtx<'_>,
    moves: &mut MoveControl,
    jump: &mut JumpControl,
    nav_done: bool,
) -> bool {
    let _ = (cx, moves, jump, nav_done);
    false
}

/// `isFood`.
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `thunderHit`: the base `Entity.thunderHit` until the kind has its own.
pub fn thunder_hit(cx: &mut MobCtx<'_>, bolt: i32) -> ThunderOutcome {
    let _ = (cx, bolt);
    ThunderOutcome::Base
}

/// `killedEntity` with this mob as the killer: whether the victim's death drops go on.
pub fn killed_entity(cx: &mut MobCtx<'_>, victim: i32, source: &DamageSource) -> bool {
    let _ = (cx, victim, source);
    true
}

/// Whether the kind replaces the ground `travel` ([`travel`]).
pub fn overrides_travel(mob: &Mob) -> bool {
    let _ = mob;
    false
}

/// The kind's own `travel` of the stored mob `id`; the landing with a fall it made.
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let _ = (world, id);
    None
}

/// `canStandOnFluid(fluid)`.
pub fn can_stand_on_fluid(mob: &Mob, fluid_state: u16) -> bool {
    let _ = (mob, fluid_state);
    false
}

/// `isSensitiveToWater`'s damage at the tail of `aiStep`.
pub fn hurt_by_water(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `setTarget` once the target changed.
pub fn on_target_set(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The kind's part of `remove`, before the record leaves.
pub fn before_remove(world: &mut dyn BlockWorld, id: i32) {
    let _ = (world, id);
}

/// `removeWhenFarAway`: not while converting nor with experience.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = named;
    match species {
        crate::entity::mob::species::Species::ZombieVillager(data) => {
            Some(!data.converting() && data.xp == 0)
        }
        _ => None,
    }
}
