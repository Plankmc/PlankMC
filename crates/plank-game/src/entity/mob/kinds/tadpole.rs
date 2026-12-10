//! `minecraft:tadpole` (M11d FR): the species data, growth into a frog and the slime ball
//! feeding.
//!
//! **Record** ([`TadpoleData`]): `FromBucket` (the `Bucketable` flag; the fish base's key).
//! The tadpole is an ageable water creature: `Age`, `ForcedAge` and `AgeLocked` live in the
//! shared ageable state. Its age runs from `BABY_START_AGE` (-24000) to 0, the 24000 ticks
//! the design names; at 0 it converts to `minecraft:frog`. (*Known difference*: vanilla's
//! counter is believed to run 0..24000, so the saved `Age` sign differs.)
//!
//! **Growth** (`Hooks::ai_step`): at age 0 the tadpole converts to a frog
//! (`convertTo`, reason UNKNOWN: Paper has no tadpole transform reason in this enum). The
//! frog then takes the variant of the biome at the conversion position, picked from the
//! level random like a spawn.
//!
//! **Feeding** (`Hooks::interact`): a slime ball on a baby advances the age by a tenth of
//! the remaining seconds (`ageUp(getSpeedUpSecondsWhenFeeding(-age), true)`), so the shark
//! particles and the forced age come from the breeding core.
//!
//! **Spawn** (`Hooks::finalize`): every tadpole is a baby, so its age is set to
//! `BABY_START_AGE` before the generic part; `check_spawn_rules` needs water.
//!
//! Out of scope here, left to the brain/AX halves: the tadpole brain, the bucket item
//! (AX owns the bucket module), and the panic/avoid behaviors.
use plank_nbt::Compound;
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::{Mob, MobCtx};
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior, OrderPolicy, RunningPolicy};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::frog::trigger_if_in_water;
use crate::entity::ai::brain::behaviors::look::{
    LookAtTargetSink, SetEntityLookTargetSometimes, player_type,
};
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::temptation::FollowTemptation;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{MemoryId, MemoryStatus};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::util::java_random::JavaRandom;

/// `BABY_START_AGE`: the age of a fresh tadpole.
pub const BABY_START_AGE: i32 = -24_000;

/// `Tadpole`'s fields: the bucket flag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TadpoleData {
    /// `FromBucket` (synched `FROM_BUCKET`).
    pub from_bucket: bool,
}

impl TadpoleData {
    /// `readAdditionalSaveData`: `FromBucket`.
    pub fn load(&mut self, nbt: &Compound) {
        self.from_bucket = nbt.boolean("FromBucket").unwrap_or(false);
    }

    /// `addAdditionalSaveData`: `FromBucket` (always written, as the fish base does).
    pub fn save(&self, out: &mut Compound) {
        out.insert("FromBucket", self.from_bucket);
    }
}

/// `Tadpole`'s hooks: FR overrides only the hooks it implements.
pub struct Hooks;

impl super::d1::Hooks for Hooks {
    fn finalize(
        &self,
        fin: &mut Finalize<'_, '_>,
        group: &mut SpawnGroupData,
        _pos: Vec3,
        _yaw: f32,
    ) {
        set_baby_mob(fin.mob);
        fin.generic(group);
    }

    fn check_spawn_rules(
        &self,
        world: &dyn crate::world::BlockWorld,
        _type_id: i32,
        _reason: crate::hooks::SpawnReason,
        pos: plank_types::BlockPos,
        _l: &mut dyn crate::loot::random::RandomSource,
    ) -> bool {
        check_spawn_rules(world, pos)
    }

    fn ai_step(&self, cx: &mut MobCtx<'_>) {
        grow(cx);
    }

    fn interact(&self, cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
        interact(cx, player, hand)
    }

    fn sounds(&self, mob: &Mob, _type_id: i32) -> MobSoundSet {
        sounds(mob)
    }

    fn register_goals(&self, ai: &mut crate::entity::ai::MobAi, _type_id: i32) {
        register_goals(ai);
    }

    fn custom_server_ai_step(
        &self,
        cx: &mut crate::entity::ai::AiCx<'_, '_>,
        brain: Option<&mut Brain>,
    ) {
        custom_server_ai_step(cx, brain);
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob): `Age`,
/// `ForcedAge` and `AgeLocked` are the shared ageable codec's.
pub const KEYS: &[&str] = &["FromBucket"];

/// Writes a tadpole's synched values into `data`: the bucket flag (`FROM_BUCKET`); the age
/// lock is the shared spawn sync's.
pub fn sync_data(type_id: i32, tadpole: &TadpoleData, data: &mut SynchedData) {
    let Some(slot) = index(type_id, "FROM_BUCKET") else {
        return;
    };
    if tadpole.from_bucket {
        data.set(slot, DataValue::Boolean(true));
    } else {
        data.reset(slot);
    }
}

/// Sets a fresh entity's age to [`BABY_START_AGE`]: a tadpole is always a baby.
fn set_baby_mob(mob: &mut super::super::Mob) {
    if let Some(ageable) = &mut mob.mob.ageable {
        ageable.age = BABY_START_AGE;
    }
}

/// [`set_baby_mob`] on a just created entity (the frogspawn hatch).
pub fn set_baby(entity: &mut crate::entity::Entity) {
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
        set_baby_mob(mob);
    }
}

/// `Tadpole.aiStep`'s growth: at age 0 the tadpole becomes a frog with the biome's variant.
/// Returns whether it converted (the mob left the store).
pub fn grow(cx: &mut MobCtx<'_>) -> bool {
    if !cx.is_alive() {
        return false;
    }
    let Some(ageable) = cx.mob().mob.ageable else {
        return false;
    };
    if ageable.age < 0 {
        return false;
    }
    let Some(frog) = crate::entity::types::type_id("minecraft:frog") else {
        return false;
    };
    let pos = cx.base().pos;
    let Some(id) =
        super::super::convert::convert_to(cx, frog, crate::hooks::TransformReason::Unknown)
    else {
        return false;
    };
    // The frog takes the variant of the biome it grew up in (the design: "keeps the
    // variant by biome"), picked from the level random like a spawn.
    let block = crate::entity::ai::goal::target::block_of(pos);
    let moon_brightness = cx.world.context_ref().environment.moon_brightness;
    let biome_id = crate::environment::biome_zoom::biome_at(cx.world.as_dyn(), block);
    let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome_id))
        .unwrap_or("minecraft:plains");
    let variant = super::frog::pick_variant(biome, moon_brightness, &mut cx.world.context().random);
    if let Some(entity) = cx.world.context().entities.get_mut(id)
        && let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let super::super::species::Species::Frog(data) = &mut mob.species
    {
        data.variant = variant;
    }
    if let Some(entity) = cx.world.context().entities.get_mut(id) {
        super::super::spawn::sync_data(entity);
    }
    true
}

/// `Tadpole.mobInteract`: a slime ball on a baby speeds its growth by a tenth of the
/// remaining seconds (forced). `Pass` hands over to the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if item.name() != "minecraft:slime_ball" {
        return InteractionResult::Pass;
    }
    let age = super::super::breeding::age(cx.mob());
    if age >= 0 {
        return InteractionResult::Pass;
    }
    let seconds = super::super::breeding::speed_up_seconds_when_feeding(-age);
    super::super::breeding::age_up(cx, seconds, true);
    InteractionResult::Success(SwingSource::Server)
}

/// The registered spawn rule of the tadpole: `Mob.checkMobSpawnRules`, the block below is a
/// valid spawn floor (the oracle's `R` line: true on grass, with no water rule).
pub fn check_spawn_rules(world: &dyn crate::world::BlockWorld, pos: plank_types::BlockPos) -> bool {
    let below = plank_types::BlockPos::new(pos.x, pos.y - 1, pos.z);
    super::zombie::valid_spawn_floor(world.state(below))
}

/// The mob's sound events: the tadpole's hurt and death (its ambient is none).
pub fn sounds(mob: &Mob) -> MobSoundSet {
    let _ = mob;
    MobSoundSet {
        ambient: None,
        hurt: sound_id("minecraft:entity.tadpole.hurt"),
        death: sound_id("minecraft:entity.tadpole.death"),
        step: None,
    }
}

/// The tadpole's sensors, in list order (the oracle's `H` line): nearest living entities,
/// nearest players, hurt by, frog temptations.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::HurtBy,
    SensorKind::FrogTemptations,
];

/// `TadpoleAi.getActivities`: the tadpole brain.
pub fn brain_spec() -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            AnimalPanic::node(2.0, PanicCauses::All),
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::TemptationCooldownTicks),
        ],
    );
    let idle = ActivitySpec::new(
        Activity::Idle,
        vec![
            (
                0,
                SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60)),
            ),
            (1, FollowTemptation::node(FollowTemptation::new(1.25, 2.0))),
            (
                2,
                BehaviorNode::Gate(GateBehavior::new(
                    vec![(MemoryId::WalkTarget, MemoryStatus::ValueAbsent)],
                    Vec::new(),
                    OrderPolicy::Ordered,
                    RunningPolicy::TryAll,
                    vec![
                        (RandomStroll::swim_node(0.5), 2),
                        (SetWalkTargetFromLookTarget::node(0.5, 3), 3),
                        (trigger_if_in_water(), 5),
                    ],
                )),
            ),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `TadpoleAi.updateActivity`: the first valid of IDLE (the only non-core activity).
pub fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Idle]);
}

/// `registerGoals` of a fresh tadpole: its brain (built without drawing: the constructor
/// draws the sensor delays from the entity random next).
pub fn register_goals(ai: &mut crate::entity::ai::MobAi) {
    ai.brain = Some(Box::new(Brain::new(&brain_spec(), &mut JavaRandom::new(0))));
}

/// `Tadpole.customServerAiStep`: the brain tick, then the activity update.
pub fn custom_server_ai_step(cx: &mut crate::entity::ai::AiCx<'_, '_>, brain: Option<&mut Brain>) {
    if let Some(brain) = brain {
        brain.tick(cx);
        update_activity(brain);
    }
}

#[cfg(test)]
#[path = "tadpole/tests.rs"]
mod tests;
