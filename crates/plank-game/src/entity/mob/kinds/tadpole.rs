//! `minecraft:tadpole` (M11d FR): the species data, growth into a frog and the slime ball
//! feeding.
//!
//! **Record** ([`TadpoleData`]): the tadpole's own `age`, 0 to 24000 (vanilla's
//! `Tadpole.age`, saved as `Age` over the shared `AgeableMob` key). The age lock and the
//! synched `AgeLocked` stay in the shared ageable state, and `FromBucket` is always true
//! for a tadpole (its `fromBucket()` override), so the saved key is constant.
//!
//! **Growth** (`Hooks::ai_step`): while not age-locked, one tick per step; at 24000 it
//! converts to a frog (`convertTo`, reason UNKNOWN: Paper has no tadpole transform reason in
//! this enum); the conversion callback fudges the frog's position clear of whatever the
//! tadpole grew beside. The frog then takes the variant of the biome at the conversion position,
//! picked from the level random like a spawn.
//!
//! **Feeding** (`Hooks::interact`): frog food on a tadpole that is not age-locked advances
//! the age by a tenth of the remaining seconds (`ageUp(getSpeedUpSecondsWhenFeeding(ticksLeft))`).
//!
//! **Spawn** (`Hooks::finalize`): a fresh tadpole's age is 0 (it is always small: its own
//! dimensions do not depend on the age); `check_spawn_rules` is the registered floor rule.
//!
//! Out of scope here: the bucket item (AX owns the bucket module).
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
use crate::entity::data::SynchedData;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::util::java_random::JavaRandom;

/// `Tadpole.ticksToBeFrog`: the age of an adult tadpole.
pub const TICKS_TO_BE_FROG: i32 = 24_000;

/// `Tadpole`'s fields: its own age counter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TadpoleData {
    /// `Tadpole.age`: 0 to [`TICKS_TO_BE_FROG`], one per tick while not age-locked.
    pub age: i32,
}

impl TadpoleData {
    /// `readAdditionalSaveData`: its own `Age` (the `AgeLocked` is the shared ageable's).
    pub fn load(&mut self, nbt: &Compound) {
        self.age = nbt.int("Age").unwrap_or(0);
    }

    /// `addAdditionalSaveData`: its own `Age` and `FromBucket` (always true: the tadpole's
    /// `fromBucket()` override; `setFromBucket` is a no-op for it).
    pub fn save(&self, out: &mut Compound) {
        out.insert("Age", self.age);
        out.insert("FromBucket", true);
    }
}

/// The tadpole's own age of the stored mob `id`.
fn own_age(cx: &MobCtx<'_>) -> Option<i32> {
    match &cx.mob().species {
        super::super::species::Species::Tadpole(data) => Some(data.age),
        _ => None,
    }
}

/// The tadpole's own age, mutable.
fn own_age_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut TadpoleData> {
    match &mut cx.mob_mut().species {
        super::super::species::Species::Tadpole(data) => Some(data),
        _ => None,
    }
}

/// `Tadpole.setAge(age)`: stores it and grows up at once from [`TICKS_TO_BE_FROG`].
pub fn set_age(cx: &mut MobCtx<'_>, age: i32) -> bool {
    let Some(data) = own_age_mut(cx) else {
        return false;
    };
    data.age = age;
    if age >= TICKS_TO_BE_FROG {
        grow_up(cx)
    } else {
        false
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
        // Its own age starts at 0; the shared ageable part is `AgeableMob`'s.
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

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob): its own `Age`
/// (over the shared ageable key) and `FromBucket`; `AgeLocked` is the shared ageable codec's.
pub const KEYS: &[&str] = &["Age", "FromBucket"];

/// Writes a tadpole's synched values into `data`: none of its own. `FROM_BUCKET` stays at its
/// default (the tadpole's `setFromBucket` is a no-op) and the age lock is the shared spawn
/// sync's.
pub fn sync_data(_type_id: i32, _tadpole: &TadpoleData, _data: &mut SynchedData) {}

/// Resets a fresh entity's own age (the frogspawn hatch): 0, like a new tadpole.
pub fn set_baby(entity: &mut crate::entity::Entity) {
    if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind
        && let super::super::species::Species::Tadpole(data) = &mut mob.species
    {
        data.age = 0;
    }
}

/// `Tadpole.aiStep`'s growth: while not age-locked, one tick older, converting at
/// [`TICKS_TO_BE_FROG`]. Returns whether it converted (the mob left the store).
pub fn grow(cx: &mut MobCtx<'_>) -> bool {
    if !cx.is_alive() {
        return false;
    }
    if cx
        .mob()
        .mob
        .ageable
        .is_some_and(|ageable| ageable.age_locked)
    {
        return false;
    }
    let Some(age) = own_age(cx) else {
        return false;
    };
    set_age(cx, age + 1)
}

/// `Tadpole.ageUp`: the conversion to a frog with the biome's variant; the callback makes the
/// frog persistent, fudges it clear of whatever the tadpole grew beside (its larger box) and
/// plays the grow-up sound of the tadpole.
fn grow_up(cx: &mut MobCtx<'_>) -> bool {
    let Some(frog) = crate::entity::types::type_id("minecraft:frog") else {
        return false;
    };
    let pos = cx.base().pos;
    let (prev_width, prev_height) = (cx.base().width, cx.base().height);
    // The frog takes the variant of the biome it grew up in (the design: "keeps the
    // variant by biome"), picked from the level random like a spawn.
    let block = crate::entity::ai::goal::target::block_of(pos);
    let moon_brightness = cx.world.context_ref().environment.moon_brightness;
    let biome_id = crate::environment::biome_zoom::biome_at(cx.world.as_dyn(), block);
    let biome = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome_id))
        .unwrap_or("minecraft:plains");
    let variant = super::frog::pick_variant(biome, moon_brightness, &mut cx.world.context().random);
    // `ConversionParams.single(this, false, false)`.
    super::super::convert::convert_to_with(
        cx,
        frog,
        crate::hooks::TransformReason::Unknown,
        super::super::convert::ConversionParams::single(false, false),
        |cx, entity| {
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                if let super::super::species::Species::Frog(data) = &mut mob.species {
                    data.variant = variant;
                }
                mob.mob.persistence_required = true;
                super::super::spawn::sync_data(entity);
            }
            crate::entity::physics::collide::fudge_position_after_size_change(
                cx.world,
                entity,
                prev_width,
                prev_height,
            );
            if let Some(sound) = crate::blocks::sign::sound_id("minecraft:entity.tadpole.grow_up") {
                cx.sound(sound, 0.15, 1.0);
            }
        },
    )
    .is_some()
}

/// `Tadpole.mobInteract`: frog food on a tadpole that is not age-locked speeds its growth by
/// a tenth of the remaining seconds. `Pass` hands over to the bucket or the breeding core.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    // `Bucketable.bucketMobPickup` first, then the food of a tadpole.
    let bucket = super::super::bucket::mob_bucket_pickup(cx, player, hand);
    if bucket != InteractionResult::Pass {
        return bucket;
    }
    let Some(item) = super::cow::hand_item(cx, player, hand) else {
        return InteractionResult::Pass;
    };
    if !super::frog::is_food(item) {
        return InteractionResult::Pass;
    }
    let locked = cx
        .mob()
        .mob
        .ageable
        .is_some_and(|ageable| ageable.age_locked);
    let Some(age) = own_age(cx) else {
        return InteractionResult::Pass;
    };
    if locked || age >= TICKS_TO_BE_FROG {
        return InteractionResult::Pass;
    }
    let ticks_left = (TICKS_TO_BE_FROG - age).max(0);
    let seconds = super::super::breeding::speed_up_seconds_when_feeding(ticks_left);
    cx.consume_held();
    set_age(cx, age + seconds * 20);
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
