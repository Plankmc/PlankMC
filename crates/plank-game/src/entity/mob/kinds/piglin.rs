//! `minecraft:piglin` (M11c1 PG): its brain (`PiglinAi`), bartering, the gold rule, the
//! inventory, babies riding hoglins and zombification.
//!
//! **Brain.** Sensors, in order: nearest living entities, nearest players, nearest items, hurt
//! by, the piglin sensor ([`crate::entity::ai::brain::sensors::piglin`]); also registered:
//! `universal_anger`, `ate_recently` and the spear memories. CORE (0..8): look at the target
//! (45..90), move to the walk target, open doors, a baby copies its nemesis into its avoid
//! target (5..7 s), a piglin near (6 blocks) a zombified piglin or zoglin avoids it (5..7 s),
//! stop holding an item no longer admired, start admiring a seen loved item (119 ticks),
//! celebrate a dead target (300 ticks), stop being angry at a dead target. IDLE (10..17): look
//! at a player holding a loved item (14), an adult attacks the nearest valid target
//! ([`find_nearest_valid_attack_target`]), hunt hoglins (when it may), walk away from a
//! repellent (1.0, 8), a baby sometimes copies a seen baby hoglin into its ride target (every
//! 10..40 s, for 10..30 s), one of the look one-shots (player, piglin, any within 8) or nothing
//! (30..60), one of stroll (0.6), walk to a piglin (8, 0.6, 2), walk to the look target unless a
//! player holds a loved item (0.6, 3) or nothing (30..60), look at and interact with a player
//! within 4. `ADMIRE_ITEM` (`admiring_item`): walk to the wanted item (1.0, 9) unless a loved item
//! is in the off hand, stop admiring an item further than 9, stop after 200 ticks of trying.
//! FIGHT (an attack target): stop attacking a target that is no longer the nearest valid one,
//! back off below 5 blocks with a crossbow (0.75), walk to the target (1.0), the spear
//! behaviors, melee every 20 ticks, the crossbow attack, remember a killed hoglin, forget the
//! target near a zombified. CELEBRATE (`celebrate_location`): avoid repellents, look at a player
//! holding a loved item, attack, go to the location (2 blocks at 1.0, or 4 at 0.6 while
//! dancing), one of look at a piglin, stroll (0.6, 2, 1) or nothing (10..20). AVOID (an avoid
//! target): walk away (1.0, 12), the idle look and movement, stop fleeing
//! (`wantsToStopFleeing`). RIDE (a ride target): mount it (0.8), look at a player holding
//! a loved item (8), while riding one of the look one-shots or nothing, dismount
//! (`wantsToStopRiding`, 8 blocks). After each brain tick the activity is the first valid
//! of `ADMIRE_ITEM`, FIGHT, AVOID, CELEBRATE, RIDE and IDLE; a change plays its sound; the target
//! follows the attack target; a baby riding a baby without a ride target dismounts; dancing
//! ends with the celebration.
//!
//! **Items.** A piglin picks items up through [`pick_up_item`] (Paper's pickup hook first): a
//! gold nugget stack whole, anything else one at a time. A `#piglin_loved` item goes to the off
//! hand (an item there drops) and is admired for 119 ticks; food (`#piglin_food`) is eaten
//! (`ate_recently` 200 ticks); anything else is equipped (the piglin prefers loved items and,
//! an adult, `#piglin_preferred_weapons`) or kept in its 8-slot inventory (what does not fit is
//! thrown at a random nearby position). When the admiring ends
//! ([`stop_holding_off_hand_item`]) an adult barters a gold ingot (`gameplay/piglin_bartering`
//! from the level's sequence, through Paper's `entity.piglin_barter`) and throws the results at
//! the nearest visible player (else a random nearby position, `LandRandomPos(4, 2)`); a baby
//! keeps what it took. A player gives an adult a gold ingot by hand ([`interact`]).
//!
//! **The gold rule.** A player wearing a `#piglin_safe_armor` piece is never the piglin's
//! default target; opening or breaking a `#guarded_by_piglins` block angers the idle piglins
//! within 16 blocks that see the player ([`anger_nearby_piglins`]).
//!
//! **Hurt** (`wasHurtBy`, by a living entity that is not a piglin): the off-hand item is
//! dropped (no barter), the celebration and the admiring end, a player disables admiring for
//! 400 ticks; a baby avoids the attacker for 100 ticks and tells the others; an adult hurt by a
//! hoglin while hoglins outnumber the piglins retreats with the others; else it retaliates
//! ([`super::piglin_ai::maybe_retaliate`]).
//!
//! **Spawning.** Not on a nether wart block. `finalizeSpawn`: unless from a structure (Plank's
//! chunk-generation reason) a fifth
//! are babies (`L`), the others hold a crossbow (`E`, half) or a golden sword (a golden spear
//! one time in ten); `hunted_recently` for 30 to 120 seconds (`L`); an adult wears each golden
//! armour piece one time in ten (`L`); the enchantment rolls; then `Mob`'s part. Babies ride
//! hoglins: a baby mounting a hoglin rides the top of up to three stacked passengers.
//!
//! **Zombification** as the hoglin's (outside the nether, 300 ticks): the admired item and the
//! inventory drop, then the zombified piglin (`PIGLIN_ZOMBIFIED`, keeping the equipment and
//! `CanPickUpLoot`, nausea 200); Paper resets the time when the conversion fails.
//!
//! Known differences: the barter outcome cannot be replaced through the hook; Paper's custom
//! barter and interest item lists are kept as unknown keys only; the throw has no hand swing;
//! the gold ingot given by hand is the plain item.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::super::sounds::{MobSoundSet, sound_id};
use super::super::spawn::{Finalize, SpawnGroupData};
use super::super::species::Species;
use super::super::{Mob, MobCtx};
use super::piglin_ai::{self as ai, Mem};
use crate::attribute::definitions::names;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior, OneShotKind};
use crate::entity::ai::brain::behaviors::anger::StopBeingAngryIfTargetDead;
use crate::entity::ai::brain::behaviors::avoid::SetWalkTargetAwayFrom;
use crate::entity::ai::brain::behaviors::back_up::BackUpIfTooClose;
use crate::entity::ai::brain::behaviors::combat::{
    MeleeAttack, SetWalkTargetFromAttackTargetIfTargetOutOfReach, StartAttacking, StartCondition,
    StopAttackingIfTargetInvalid, StopCondition, TargetFinder,
};
use crate::entity::ai::brain::behaviors::crossbow_attack::CrossbowAttack;
use crate::entity::ai::brain::behaviors::distance_sqr;
use crate::entity::ai::brain::behaviors::door::InteractWithDoor;
use crate::entity::ai::brain::behaviors::interact::{
    EntityFilter, InteractWith, SetEntityLookTarget, SetLookAndInteract,
};
use crate::entity::ai::brain::behaviors::items::GoToWantedItem;
use crate::entity::ai::brain::behaviors::look::LookAtTargetSink;
use crate::entity::ai::brain::behaviors::memory_ops::{
    CopyMemoryWithExpiry, EraseMemoryIf, MobPredicate, is_baby, nearest_target,
};
use crate::entity::ai::brain::behaviors::ride::{DismountOrSkipMounting, DontRideIf, Mount};
use crate::entity::ai::brain::behaviors::spear::{SpearApproach, SpearAttack, SpearRetreat};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryStatus, MemoryValue};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::sensors::piglin::item_in_tag;
use crate::entity::ai::brain::sensors::players::is_entity_attackable;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::control::{JumpControl, MoveControl};
use crate::entity::ai::{AiCx, LivingFacts, MobAi};
use crate::entity::data::{DataValue, SynchedData, index};
use crate::entity::lightning::ThunderOutcome;
use crate::entity::physics::movement::Landing;
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{Decision, ItemRef, PiglinBarter, TransformReason};
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `Piglin`'s and `AbstractPiglin`'s fields (the mirrors are not saved).
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "vanilla's independent flags")]
pub struct PiglinData {
    /// `DATA_IMMUNE_TO_ZOMBIFICATION` (saved `IsImmuneToZombification`).
    pub immune_to_zombification: bool,
    /// `timeInOverworld` (saved `TimeInOverworld`).
    pub time_in_overworld: i32,
    /// `DATA_BABY_ID` (saved `IsBaby`).
    pub baby: bool,
    /// `cannotHunt` (saved `CannotHunt`).
    pub cannot_hunt: bool,
    /// The 8-slot inventory (saved `Inventory`, the non-empty stacks).
    pub inventory: Vec<ItemStack>,
    /// `DATA_IS_DANCING`.
    pub dancing: bool,
    /// `babySometimesRideBabyHoglin`'s ticker (`ticksUntilNextStart`).
    pub ride_ticker: i32,
    /// Mirror: the brain's active non-core activity after the last activity update.
    pub activity: Option<Activity>,
}

impl PiglinData {
    /// `readAdditionalSaveData`'s species part.
    pub fn load(&mut self, nbt: &Compound) {
        self.immune_to_zombification = nbt.boolean("IsImmuneToZombification").unwrap_or(false);
        self.time_in_overworld = nbt.int("TimeInOverworld").unwrap_or(0);
        self.baby = nbt.boolean("IsBaby").unwrap_or(false);
        self.cannot_hunt = nbt.boolean("CannotHunt").unwrap_or(false);
        self.inventory = vec![ItemStack::EMPTY; INVENTORY_SIZE];
        if let Some(list) = nbt.list("Inventory") {
            for tag in list {
                if let Tag::Compound(compound) = tag
                    && let Ok(stack) = ItemStack::from_nbt(compound)
                {
                    let _ = add_to(&mut self.inventory, stack);
                }
            }
        }
    }

    /// `addAdditionalSaveData`'s species part.
    pub fn save(&self, out: &mut Compound) {
        out.insert("IsImmuneToZombification", self.immune_to_zombification);
        out.insert("TimeInOverworld", self.time_in_overworld);
        out.insert("IsBaby", self.baby);
        out.insert("CannotHunt", self.cannot_hunt);
        let items: Vec<Tag> = self
            .inventory
            .iter()
            .filter(|stack| !stack.is_empty())
            .filter_map(|stack| stack.to_nbt().ok().map(Tag::Compound))
            .collect();
        out.insert("Inventory", Tag::List(items));
    }
}

/// The NBT keys the kind's codec owns (not unknown keys of a loaded mob).
pub const KEYS: &[&str] = &[
    "IsImmuneToZombification",
    "TimeInOverworld",
    "IsBaby",
    "CannotHunt",
    "Inventory",
];

/// `Piglin.INVENTORY_SIZE`.
pub const INVENTORY_SIZE: usize = 8;
/// `AbstractPiglin.CONVERSION_TIME`.
pub const CONVERSION_TIME: i32 = 300;
/// `Piglin.PROBABILITY_OF_SPAWNING_AS_BABY`.
const BABY_CHANCE: f32 = 0.2;
/// `Piglin.CHANCE_OF_WEARING_EACH_ARMOUR_ITEM`.
const ARMOUR_CHANCE: f32 = 0.1;
/// `Piglin.MAX_PASSENGERS_ON_ONE_HOGLIN`.
const MAX_PASSENGERS_ON_ONE_HOGLIN: i32 = 3;
/// The baby's transient speed bonus (`SPEED_MODIFIER_BABY`).
const BABY_SPEED: &str = "minecraft:baby";
/// `PiglinAi.EAT_COOLDOWN`.
const EAT_COOLDOWN: i64 = 200;
/// `PiglinAi.BABY_FLEE_DURATION_AFTER_GETTING_HIT`.
const BABY_FLEE_DURATION: i64 = 100;
/// `PiglinAi.HIT_BY_PLAYER_MEMORY_TIMEOUT`.
const HIT_BY_PLAYER_TIMEOUT: i64 = 400;
/// `PiglinAi.RETREAT_DURATION` (5 to 20 seconds).
const RETREAT_DURATION: (i32, i32) = (100, 400);
/// `PiglinAi.AVOID_ZOMBIFIED_DURATION` and `BABY_AVOID_NEMESIS_DURATION` (5 to 7 seconds).
const AVOID_DURATION: (i32, i32) = (100, 140);
/// `PiglinAi.RIDE_START_INTERVAL` (10 to 40 seconds).
const RIDE_START_INTERVAL: (i32, i32) = (200, 800);
/// `PiglinAi.RIDE_DURATION` (10 to 30 seconds).
const RIDE_DURATION: (i32, i32) = (200, 600);
/// `PiglinAi.PLAYER_ANGER_RANGE`.
const PLAYER_ANGER_RANGE: f64 = 16.0;
/// `PiglinAi.DESIRED_DISTANCE_FROM_ZOMBIFIED`.
const DESIRED_DISTANCE_FROM_ZOMBIFIED: f64 = 6.0;
/// `PiglinAi.DESIRED_DISTANCE_FROM_ENTITY_WHEN_AVOIDING`.
const AVOID_DISTANCE: f64 = 12.0;
/// The sensors, in list order.
const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::NearestItems,
    SensorKind::HurtBy,
    SensorKind::PiglinSpecific,
];
/// The provider's extra memories.
const MEMORIES: &[MemoryId] = &[
    MemoryId::UniversalAnger,
    MemoryId::AteRecently,
    MemoryId::SpearFleeingTime,
    MemoryId::SpearFleeingPosition,
    MemoryId::SpearChargePosition,
    MemoryId::SpearEngageTime,
];

// =============================================================================================
// The brain
// =============================================================================================

fn trigger_if(
    predicate: fn(&mut AiCx<'_, '_>, &mut Memories) -> bool,
    kind: OneShotKind,
) -> BehaviorNode {
    BehaviorNode::OneShot(OneShotKind::TriggerIf(
        MobPredicate(predicate),
        Box::new(kind),
    ))
}

/// The look one-shots (`createLookBehaviors`): a player, a piglin, anyone within 8.
fn look_behaviors() -> Vec<(OneShotKind, i32)> {
    vec![
        (
            SetEntityLookTarget::kind(EntityFilter::Type("minecraft:player"), 8.0),
            1,
        ),
        (
            SetEntityLookTarget::kind(EntityFilter::Type("minecraft:piglin"), 8.0),
            1,
        ),
        (SetEntityLookTarget::kind(EntityFilter::Any, 8.0), 1),
    ]
}

/// `createIdleLookBehaviors`.
fn idle_look() -> BehaviorNode {
    let mut children: Vec<(BehaviorNode, i32)> = look_behaviors()
        .into_iter()
        .map(|(kind, weight)| (BehaviorNode::OneShot(kind), weight))
        .collect();
    children.push((BehaviorNode::do_nothing(30, 60), 1));
    BehaviorNode::Gate(GateBehavior::run_one(Vec::new(), children))
}

/// `createIdleMovementBehaviors`.
fn idle_movement() -> BehaviorNode {
    BehaviorNode::Gate(GateBehavior::run_one(
        Vec::new(),
        vec![
            (RandomStroll::node(0.6), 2),
            (InteractWith::node("minecraft:piglin", 8, 0.6, 2), 2),
            (
                trigger_if(
                    doesnt_see_player_holding_loved_item,
                    OneShotKind::SetWalkTargetFromLookTarget(SetWalkTargetFromLookTarget::new(
                        0.6, 3,
                    )),
                ),
                2,
            ),
            (BehaviorNode::do_nothing(30, 60), 1),
        ],
    ))
}

fn avoid_repellent() -> BehaviorNode {
    SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::pos(
        MemoryId::NearestRepellent,
        1.0,
        8,
        false,
    ))
}

fn look_at_loved_item_holder(max: f32) -> BehaviorNode {
    SetEntityLookTarget::node(EntityFilter::PlayerHoldingLovedItem, max)
}

fn start_attacking() -> BehaviorNode {
    StartAttacking::node_if(
        StartCondition(adult),
        TargetFinder(find_nearest_valid_attack_target),
    )
}

fn requiring(spec: ActivitySpec, memory: MemoryId) -> ActivitySpec {
    spec.with_requirements(vec![(memory, MemoryStatus::ValuePresent)])
        .with_erase_on_stop(vec![memory])
}

/// The brain spec of a piglin (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one block per activity")]
pub fn brain_spec() -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            InteractWithDoor::node(),
            CopyMemoryWithExpiry::node(
                MobPredicate(is_baby),
                MemoryId::NearestVisibleNemesis,
                MemoryId::AvoidTarget,
                AVOID_DURATION,
            ),
            CopyMemoryWithExpiry::node(
                MobPredicate(is_near_zombified),
                MemoryId::NearestVisibleZombified,
                MemoryId::AvoidTarget,
                AVOID_DURATION,
            ),
            ai::StopHoldingItemIfNoLongerAdmiring::node(),
            ai::StartAdmiringItemIfSeen::node(ai::ADMIRE_DURATION),
            ai::StartCelebratingIfTargetDead::node(ai::CELEBRATION_TIME),
            StopBeingAngryIfTargetDead::node(),
        ],
    );
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        10,
        vec![
            look_at_loved_item_holder(14.0),
            start_attacking(),
            trigger_if(
                can_hunt,
                OneShotKind::StartHuntingHoglin(ai::StartHuntingHoglin),
            ),
            avoid_repellent(),
            CopyMemoryWithExpiry::node(
                MobPredicate(baby_sometimes_rides),
                MemoryId::NearestVisibleBabyHoglin,
                MemoryId::RideTarget,
                RIDE_DURATION,
            ),
            idle_look(),
            idle_movement(),
            SetLookAndInteract::node("minecraft:player", 4),
        ],
    );
    let admire = requiring(
        ActivitySpec::from_priority(
            Activity::AdmireItem,
            10,
            vec![
                GoToWantedItem::node(
                    Some(MobPredicate(not_holding_loved_item_in_off_hand)),
                    1.0,
                    true,
                    9,
                ),
                ai::StopAdmiringIfItemTooFarAway::node(9),
                ai::StopAdmiringIfTiredOfTryingToReachItem::node(200, 200),
            ],
        ),
        MemoryId::AdmiringItem,
    );
    let fight = requiring(
        ActivitySpec::from_priority(
            Activity::Fight,
            10,
            vec![
                StopAttackingIfTargetInvalid::node_with(StopAttackingIfTargetInvalid {
                    stop_when: Some(StopCondition(not_nearest_valid_attack_target)),
                    ..StopAttackingIfTargetInvalid::default()
                }),
                trigger_if(has_crossbow, BackUpIfTooClose::kind(5, 0.75)),
                SetWalkTargetFromAttackTargetIfTargetOutOfReach::node(1.0),
                SpearApproach::node(1.0, 10.0),
                SpearAttack::node(1.0, 1.0, 2.0),
                SpearRetreat::node(1.0),
                MeleeAttack::node(20),
                CrossbowAttack::node(),
                ai::RememberIfHoglinWasKilled::node(),
                EraseMemoryIf::node(MobPredicate(is_near_zombified), MemoryId::AttackTarget),
            ],
        ),
        MemoryId::AttackTarget,
    );
    let celebrate = requiring(
        ActivitySpec::from_priority(
            Activity::Celebrate,
            10,
            vec![
                avoid_repellent(),
                look_at_loved_item_holder(14.0),
                start_attacking(),
                trigger_if(
                    not_dancing,
                    ai::GoToTargetLocation::kind(MemoryId::CelebrateLocation, 2, 1.0),
                ),
                trigger_if(
                    dancing,
                    ai::GoToTargetLocation::kind(MemoryId::CelebrateLocation, 4, 0.6),
                ),
                BehaviorNode::Gate(GateBehavior::run_one(
                    Vec::new(),
                    vec![
                        (
                            SetEntityLookTarget::node(EntityFilter::Type("minecraft:piglin"), 8.0),
                            1,
                        ),
                        (
                            RandomStroll::node_with(RandomStroll {
                                horizontal: 2,
                                vertical: 1,
                                ..RandomStroll::new(0.6)
                            }),
                            1,
                        ),
                        (BehaviorNode::do_nothing(10, 20), 1),
                    ],
                )),
            ],
        ),
        MemoryId::CelebrateLocation,
    );
    let avoid = requiring(
        ActivitySpec::from_priority(
            Activity::Avoid,
            10,
            vec![
                SetWalkTargetAwayFrom::node(SetWalkTargetAwayFrom::entity(
                    MemoryId::AvoidTarget,
                    1.0,
                    12,
                    true,
                )),
                idle_look(),
                idle_movement(),
                EraseMemoryIf::node(MobPredicate(wants_to_stop_fleeing), MemoryId::AvoidTarget),
            ],
        ),
        MemoryId::AvoidTarget,
    );
    let mut riding_look = look_behaviors();
    riding_look.push((OneShotKind::Always, 1));
    let ride = requiring(
        ActivitySpec::from_priority(
            Activity::Ride,
            10,
            vec![
                Mount::node(0.8),
                look_at_loved_item_holder(8.0),
                trigger_if(is_passenger, OneShotKind::TriggerOneShuffled(riding_look)),
                DismountOrSkipMounting::node(8, Some(DontRideIf(wants_to_stop_riding))),
            ],
        ),
        MemoryId::RideTarget,
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle, admire, fight, celebrate, avoid, ride],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

fn adult(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    !cx.mob.mob().is_baby()
}

fn can_hunt(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    ai::can_hunt(cx.mob)
}

fn is_passenger(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    cx.mob.base().vehicle.is_some()
}

fn has_crossbow(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    crate::entity::mob::crossbow::holds_crossbow(cx.mob.mob())
}

fn dancing(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    data(cx.mob.mob()).is_some_and(|d| d.dancing)
}

fn not_dancing(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    !dancing(cx, memories)
}

fn doesnt_see_player_holding_loved_item(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    !memories.has(MemoryId::NearestPlayerHoldingWantedItem)
}

fn not_holding_loved_item_in_off_hand(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    not_holding_loved_in_off_hand(cx.mob.mob())
}

/// `isNotHoldingLovedItemInOffHand`.
fn not_holding_loved_in_off_hand(mob: &Mob) -> bool {
    let off = mob.mob.equipment.get(EquipmentSlot::Offhand);
    off.is_empty() || !is_loved_item(off)
}

/// `babySometimesRideBabyHoglin`'s predicate: a baby whose ticker (`L`) fires.
fn baby_sometimes_rides(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    if !cx.mob.mob().is_baby() {
        return false;
    }
    let ticks = data(cx.mob.mob()).map_or(0, |d| d.ride_ticker);
    let (fired, next) = if ticks == 0 {
        let (min, max) = RIDE_START_INTERVAL;
        (false, cx.mob.l().next_int_between_inclusive(min, max) - 1)
    } else {
        (ticks - 1 == 0, ticks - 1)
    };
    if let Some(data) = data_mut(cx.mob) {
        data.ride_ticker = next;
    }
    fired
}

/// `PiglinAi.isNearZombified`: the nearest visible zombified within 6 blocks.
fn is_near_zombified(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    near_zombified(cx.mob, memories)
}

fn near_zombified(cx: &MobCtx<'_>, memories: &Memories) -> bool {
    memories
        .entity(MemoryId::NearestVisibleZombified)
        .and_then(|z| cx.living(z))
        .is_some_and(|facts| {
            distance_sqr(facts.pos, cx.base().pos)
                < DESIRED_DISTANCE_FROM_ZOMBIFIED * DESIRED_DISTANCE_FROM_ZOMBIFIED
        })
}

/// `PiglinAi.findNearestValidAttackTarget`: none near a zombified; else the anger target the
/// piglin may attack; with universal anger the nearest visible targetable player; the nemesis;
/// the nearest targetable player not wearing gold the piglin may attack.
pub fn find_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<EntityRef> {
    if near_zombified(cx.mob, memories) {
        return None;
    }
    let mem = Mem::Brain(memories, None);
    if let Some(angry) = ai::angry_at(cx.mob, &mem)
        && ai::attackable_ignoring_sight(cx.mob, &mem, angry)
    {
        return Some(angry);
    }
    if memories.has(MemoryId::UniversalAnger)
        && let Some(player) = memories.entity(MemoryId::NearestVisibleAttackablePlayer)
    {
        return Some(player);
    }
    if let Some(nemesis) = memories.entity(MemoryId::NearestVisibleNemesis) {
        return Some(nemesis);
    }
    let player = memories.entity(MemoryId::NearestTargetablePlayerNotWearingGold)?;
    let facts = cx.mob.living(player)?;
    let attack_target = memories.entity(MemoryId::AttackTarget);
    is_entity_attackable(cx.mob, cx.sensing, attack_target, &facts).then_some(player)
}

/// `!isNearestValidAttackTarget(body, target)`.
fn not_nearest_valid_attack_target(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    target: &LivingFacts,
) -> bool {
    find_nearest_valid_attack_target(cx, memories) != Some(target.entity)
}

/// `hoglinsOutnumberPiglins`: more visible adult hoglins than visible adult piglins plus one.
fn hoglins_outnumber_piglins(memories: Option<&Memories>) -> bool {
    let Some(memories) = memories else {
        return false;
    };
    let piglins = memories.int(MemoryId::VisibleAdultPiglinCount).unwrap_or(0) + 1;
    let hoglins = memories.int(MemoryId::VisibleAdultHoglinCount).unwrap_or(0);
    hoglins > piglins
}

/// `PiglinAi.wantsToStopFleeing`: no avoid target; a hoglin once the piglins are not
/// outnumbered; a zombified one no longer the nearest visible.
fn wants_to_stop_fleeing(cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    let Some(avoided) = memories.entity(MemoryId::AvoidTarget) else {
        return true;
    };
    let name = cx
        .mob
        .living(avoided)
        .and_then(|f| crate::entity::types::type_name(f.type_id))
        .unwrap_or("");
    if name == "minecraft:hoglin" {
        return !hoglins_outnumber_piglins(Some(memories));
    }
    if crate::entity::ai::brain::sensors::piglin::is_zombified(name) {
        return memories.entity(MemoryId::NearestVisibleZombified) != Some(avoided);
    }
    false
}

/// `PiglinAi.wantsToStopRiding(body, vehicle)`: a mob vehicle that is no baby, not alive, or
/// was hurt recently (the body or the vehicle), or a piglin that rides nothing itself.
fn wants_to_stop_riding(cx: &mut AiCx<'_, '_>, memories: &mut Memories, vehicle: i32) -> bool {
    let store = &cx.mob.world.context_ref().entities;
    let Some(entity) = store.get(vehicle) else {
        return false;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return false;
    };
    let vehicle_hurt = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .is_some_and(|brain| brain.memories.has(MemoryId::HurtBy));
    !mob.is_baby()
        || !entity.base.is_alive()
        || mob.living.is_dead_or_dying()
        || memories.has(MemoryId::HurtBy)
        || vehicle_hurt
        || (matches!(mob.species, Species::Piglin(_)) && entity.base.vehicle.is_none())
}

/// `registerGoals` of a fresh piglin: its brain (built without drawing) and `AbstractPiglin`'s
/// navigation (doors, fire maluses).
pub fn register_goals(ai: &mut MobAi, type_id: i32) {
    let _ = type_id;
    let mut brain = Brain::new(&brain_spec(), &mut JavaRandom::new(0));
    for &memory in MEMORIES {
        brain.memories.register(memory);
    }
    ai.brain = Some(Box::new(brain));
    abstract_piglin_navigation(ai);
}

/// `AbstractPiglin`'s constructor: it opens doors and avoids fire.
pub fn abstract_piglin_navigation(ai: &mut MobAi) {
    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;
    ai.navigation.set_can_open_doors(true);
    ai.navigation.set_malus(PathType::FireInNeighbor, 16.0);
    ai.navigation.set_malus(PathType::Fire, -1.0);
}

/// The constructor's species draws from `E` after the goals: none.
pub fn constructor_draws(ai: &mut MobAi, e: &mut JavaRandom) {
    let _ = (ai, e);
}

// =============================================================================================
// State helpers
// =============================================================================================

fn data(mob: &Mob) -> Option<&PiglinData> {
    match &mob.species {
        Species::Piglin(data) => Some(data),
        _ => None,
    }
}

fn data_mut<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut PiglinData> {
    match &mut cx.mob_mut().species {
        Species::Piglin(data) => Some(data),
        _ => None,
    }
}

/// `PiglinAi.isLovedItem`: `#piglin_loved`.
pub fn is_loved_item(stack: &ItemStack) -> bool {
    item_in_tag(stack.item(), "minecraft:piglin_loved")
}

/// `PiglinAi.isBarterCurrency`: a gold ingot.
pub fn is_barter_currency(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:gold_ingot"
}

/// `PiglinAi.isFood`: `#piglin_food`.
pub fn is_food_stack(stack: &ItemStack) -> bool {
    item_in_tag(stack.item(), "minecraft:piglin_food")
}

/// `AbstractPiglin.isConverting`: not immune, with AI, where piglins zombify.
pub fn is_converting(cx: &MobCtx<'_>, immune: bool) -> bool {
    !immune && !cx.mob().mob.no_ai && cx.environment().piglins_zombify
}

/// `setBaby(baby)` of a piglin entity: the flag, the baby speed bonus, the box and the synched
/// value.
pub fn set_baby(entity: &mut crate::entity::Entity, baby: bool) {
    let base = &mut entity.base;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    if let Species::Piglin(data) = &mut mob.species {
        data.baby = baby;
    } else {
        return;
    }
    apply_baby_speed(mob, baby);
    let type_id = base.type_id;
    let (width, height, _) =
        super::super::scaled_dimensions(type_id, &mob.species, baby, super::super::scale_of(mob));
    base.width = width;
    base.height = height;
    if let Some(slot) = index(type_id, "DATA_BABY_ID") {
        base.data.set_typed(type_id, slot, DataValue::Boolean(baby));
    }
}

fn apply_baby_speed(mob: &mut Mob, baby: bool) {
    use crate::attribute::{AttributeModifier, Operation};
    let attributes = &mut mob.living.attributes;
    attributes.remove_modifier(names::MOVEMENT_SPEED, BABY_SPEED);
    if baby {
        attributes.add_modifier(
            names::MOVEMENT_SPEED,
            AttributeModifier::new(BABY_SPEED, 0.2, Operation::AddMultipliedBase),
            false,
        );
    }
}

/// The load's tail of a piglin (`readAdditionalSaveData`): `setBaby(IsBaby)` (the speed
/// bonus) and `CanPickUpLoot` defaulting to true. Other mobs are left alone.
pub fn after_load(mob: &mut Mob, nbt: &Compound) {
    let baby = match &mob.species {
        Species::Piglin(data) => data.baby,
        Species::PiglinBrute(_) => false,
        _ => return,
    };
    mob.mob.can_pick_up_loot = nbt.boolean("CanPickUpLoot").unwrap_or(true);
    if matches!(mob.species, Species::Piglin(_)) {
        apply_baby_speed(mob, baby);
    }
}

/// `Piglin.xpReward` (`getBaseExperienceReward` returns it, no equipment bonus); `None` for
/// other mobs.
pub fn xp_reward(mob: &Mob) -> Option<i32> {
    matches!(mob.species, Species::Piglin(_)).then_some(5)
}

// =============================================================================================
// The inventory
// =============================================================================================

/// `SimpleContainer.addItem` on `slots`: into stacks of the same item and components first,
/// then the first empty slot; what is left.
fn add_to(slots: &mut Vec<ItemStack>, mut stack: ItemStack) -> ItemStack {
    if slots.len() < INVENTORY_SIZE {
        slots.resize(INVENTORY_SIZE, ItemStack::EMPTY);
    }
    if stack.is_empty() {
        return ItemStack::EMPTY;
    }
    for slot in slots.iter_mut() {
        if !slot.is_empty() && slot.is_same_item_same_components(&stack) {
            let max = slot.max_stack_size().min(99);
            let moved = stack.count().min(max - slot.count());
            if moved > 0 {
                slot.grow(moved);
                stack.shrink(moved);
            }
            if stack.is_empty() {
                return ItemStack::EMPTY;
            }
        }
    }
    if let Some(slot) = slots.iter_mut().find(|slot| slot.is_empty()) {
        *slot = std::mem::replace(&mut stack, ItemStack::EMPTY);
    }
    stack
}

/// `SimpleContainer.canAddItem`.
fn can_add(slots: &[ItemStack], stack: &ItemStack) -> bool {
    slots.len() < INVENTORY_SIZE
        || slots.iter().any(|slot| {
            slot.is_empty()
                || (slot.is_same_item_same_components(stack)
                    && slot.count() < slot.max_stack_size())
        })
}

/// `Piglin.dropCustomDeathLoot`'s inventory: every stack, after the equipment (the inventory is
/// emptied at once).
pub fn capture_inventory_drops(world: &mut dyn BlockWorld, id: i32, out: &mut Vec<ItemStack>) {
    if let Some(EntityKind::Mob(mob)) = world.context().entities.get_mut(id).map(|e| &mut e.kind)
        && let Species::Piglin(data) = &mut mob.species
    {
        out.extend(
            std::mem::take(&mut data.inventory)
                .into_iter()
                .filter(|stack| !stack.is_empty()),
        );
    }
}

fn put_in_inventory(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, stack: ItemStack) {
    let left = match data_mut(cx) {
        Some(data) => add_to(&mut data.inventory, stack),
        None => stack,
    };
    if !left.is_empty() {
        throw_toward_random_pos(cx, mem, vec![left]);
    }
}

// =============================================================================================
// Pickup, admiring and bartering
// =============================================================================================

/// `Piglin.wantsToPickUp`: `mob_griefing`, `CanPickUpLoot`, then `PiglinAi.wantsToPickup` (see
/// the module documentation).
pub fn wants_to_pick_up(cx: &MobCtx<'_>, memories: &Memories, stack: &ItemStack) -> bool {
    let mob = cx.mob();
    if !cx.rules().mob_griefing || !mob.mob.can_pick_up_loot {
        return false;
    }
    if mob.is_baby() && item_in_tag(stack.item(), "minecraft:ignored_by_piglin_babies") {
        return false;
    }
    if item_in_tag(stack.item(), "minecraft:piglin_repellents") {
        return false;
    }
    if memories.has(MemoryId::AdmiringDisabled) && memories.has(MemoryId::AttackTarget) {
        return false;
    }
    if is_barter_currency(stack) {
        return not_holding_loved_in_off_hand(mob);
    }
    let space = data(mob).is_some_and(|d| can_add(&d.inventory, stack));
    if stack.item().name() == "minecraft:gold_nugget" {
        return space;
    }
    if is_food_stack(stack) {
        return !memories.has(MemoryId::AteRecently) && space;
    }
    if is_loved_item(stack) {
        return not_holding_loved_in_off_hand(mob) && space;
    }
    super::super::pickup::can_replace_current_item(cx, stack)
}

/// `Piglin.canReplaceCurrentItem(new, current, slot)`'s own part: `None` defers to `Mob`'s.
pub fn can_replace(cx: &MobCtx<'_>, new: &ItemStack, current: &ItemStack) -> Option<bool> {
    let mob = cx.mob();
    if !matches!(mob.species, Species::Piglin(_)) {
        return None;
    }
    if crate::enchant::prevents_armor_change(current) {
        return Some(false);
    }
    let preferred = !mob.is_baby();
    let wanted = |stack: &ItemStack| {
        is_loved_item(stack)
            || (preferred && item_in_tag(stack.item(), "minecraft:piglin_preferred_weapons"))
    };
    match (wanted(new), wanted(current)) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

/// `stopWalking`.
fn stop_walking(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>) {
    mem.erase(cx, MemoryId::WalkTarget);
    mem.stop_navigation(cx);
}

/// `PiglinAi.pickUpItem` with Paper's pickup hook (see the module documentation).
pub fn pick_up_item(cx: &mut MobCtx<'_>, ai: Option<&mut MobAi>, item_entity: i32) {
    let Some(stack) = (match cx
        .world
        .context_ref()
        .entities
        .get(item_entity)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Item(item)) => Some(item.stack().clone()),
        _ => None,
    }) else {
        return;
    };
    let mut mem = match ai {
        Some(ai) => {
            let MobAi {
                brain, navigation, ..
            } = ai;
            match brain.as_deref_mut() {
                Some(brain) => Mem::Brain(
                    &mut brain.memories,
                    Some(navigation as &mut dyn crate::entity::ai::Navigator),
                ),
                None => Mem::Inbox,
            }
        }
        None => Mem::Inbox,
    };
    stop_walking(cx, &mut mem);
    let nugget = stack.item().name() == "minecraft:gold_nugget";
    let remaining = if nugget { 0 } else { stack.count() - 1 };
    let event = crate::hooks::EntityPickupItem {
        entity: cx.id,
        item_entity,
        item: ItemRef::of(&stack),
        remaining,
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_pickup_item(scope, &event)),
        Decision::Cancel
    ) {
        return;
    }
    let count = if nugget { stack.count() } else { 1 };
    let mut taken = stack.clone();
    taken.set_count(count);
    super::super::pickup::finish_take(cx, item_entity, &stack, count);
    if is_loved_item(&taken) {
        mem.erase(cx, MemoryId::TimeTryingToReachAdmireItem);
        hold_in_off_hand(cx, taken);
        admire(cx, &mut mem);
    } else if is_food_stack(&taken) && !mem.has(MemoryId::AteRecently) {
        mem.set(
            cx,
            MemoryId::AteRecently,
            MemoryValue::Bool(true),
            Some(EAT_COOLDOWN),
        );
    } else if super::super::pickup::equip_stack(cx, taken.clone()).is_empty() {
        put_in_inventory(cx, &mut mem, taken);
    }
}

/// `admireGoldItem`.
fn admire(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>) {
    mem.set(
        cx,
        MemoryId::AdmiringItem,
        MemoryValue::Bool(true),
        Some(ai::ADMIRE_DURATION),
    );
}

/// `PiglinAi.holdInOffhand`: an item already in the off hand drops, then `holdInOffHand`
/// (a guaranteed drop; anything but a gold ingot makes the piglin persistent).
fn hold_in_off_hand(cx: &mut MobCtx<'_>, stack: ItemStack) {
    let old = cx.mob().mob.equipment.get(EquipmentSlot::Offhand).clone();
    if !old.is_empty() {
        super::super::pickup::drop_at_mob(cx, old);
    }
    let currency = is_barter_currency(&stack);
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Offhand, stack);
    let mob = cx.mob_mut();
    mob.mob.drop_chances.set(EquipmentSlot::Offhand, 2.0);
    if !currency {
        mob.mob.persistence_required = true;
    }
}

/// `holdInMainHand`: a guaranteed drop and persistence.
fn hold_in_main_hand(cx: &mut MobCtx<'_>, stack: ItemStack) {
    super::super::pickup::replace_item_slot(cx, EquipmentSlot::Mainhand, stack);
    let mob = cx.mob_mut();
    mob.mob.drop_chances.set(EquipmentSlot::Mainhand, 2.0);
    mob.mob.persistence_required = true;
}

/// `PiglinAi.stopHoldingOffHandItem(body, barteringEnabled)` with Paper's barter hook (see the
/// module documentation).
pub fn stop_holding_off_hand_item(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, bartering: bool) {
    let stack =
        super::super::pickup::replace_item_slot(cx, EquipmentSlot::Offhand, ItemStack::EMPTY);
    if !cx.mob().is_baby() {
        let currency = is_barter_currency(&stack);
        if bartering && currency {
            let items = barter_response(cx);
            let event = PiglinBarter {
                entity: cx.id,
                input: ItemRef::of(&stack),
                outcome: items.iter().map(ItemRef::of).collect(),
            };
            let hooks = cx.hooks();
            let scope = cx.world.context_ref().hook_scope();
            if !matches!(
                hooks.ask(|hooks| hooks.piglin_barter(scope, &event)),
                Decision::Cancel
            ) {
                throw_items(cx, mem, items);
            }
        } else if !currency && super::super::pickup::equip_stack(cx, stack.clone()).is_empty() {
            put_in_inventory(cx, mem, stack);
        }
    } else if super::super::pickup::equip_stack(cx, stack.clone()).is_empty() {
        let main = cx.mob().mob.equipment.get(EquipmentSlot::Mainhand).clone();
        if is_loved_item(&main) {
            put_in_inventory(cx, mem, main);
        } else {
            throw_items(cx, mem, vec![main]);
        }
        hold_in_main_hand(cx, stack);
    }
}

/// `PiglinAi.cancelAdmiring`: an admired off-hand item drops.
fn cancel_admiring(cx: &mut MobCtx<'_>, admiring: bool) {
    let off = cx.mob().mob.equipment.get(EquipmentSlot::Offhand).clone();
    if admiring && !off.is_empty() {
        super::super::pickup::drop_at_mob(cx, off);
        super::super::pickup::replace_item_slot(cx, EquipmentSlot::Offhand, ItemStack::EMPTY);
    }
}

/// The bartering loot table's id.
pub const BARTERING_TABLE: &str = "minecraft:gameplay/piglin_bartering";

/// `getBarterResponseItems`: the bartering table rolled from the level's sequence with the
/// piglin as `THIS_ENTITY`.
pub fn barter_response(cx: &mut MobCtx<'_>) -> Vec<ItemStack> {
    let Some(this) =
        crate::enchant::location::facts_from_world(cx.world.as_dyn(), EntityRef::Stored(cx.id))
    else {
        return Vec::new();
    };
    let params = crate::loot::eval::EntityRoll {
        this: &this,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    };
    let origin = cx.base().block_pos();
    crate::loot::entity::roll(cx.world, BARTERING_TABLE, 0, &params, origin, 0.0)
}

/// `throwItems`: toward the nearest visible player, else a random nearby position.
fn throw_items(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, stacks: Vec<ItemStack>) {
    let player = mem
        .entity(MemoryId::NearestVisiblePlayer)
        .and_then(|p| cx.living(p))
        .map(|facts| facts.pos);
    match player {
        Some(at) => throw_toward(cx, stacks, at),
        None => throw_toward_random_pos(cx, mem, stacks),
    }
}

/// `throwItemsTowardRandomPos`: `LandRandomPos.getPos(body, 4, 2)`, else the body.
fn throw_toward_random_pos(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, stacks: Vec<ItemStack>) {
    if stacks.iter().all(ItemStack::is_empty) {
        return;
    }
    let at = mem.land_pos(cx, 4, 2).unwrap_or(cx.base().pos);
    throw_toward(cx, stacks, at);
}

/// `throwItemsTowardPos`: each stack thrown at the position one block up.
fn throw_toward(cx: &mut MobCtx<'_>, stacks: Vec<ItemStack>, at: Vec3) {
    let target = Vec3::new(at.x, at.y + 1.0, at.z);
    for stack in stacks {
        throw_item(cx, stack, target);
    }
}

/// `BehaviorUtils.throwItem(body, stack, target)` with Paper's drop hook: a new item at the
/// body's eyes less 0.3 (its id, UUID, yaw and motion from `E` like `spawnAtLocation`), thrown
/// toward the target at 0.3 per axis, the thrower set, the default pickup delay.
pub fn throw_item(cx: &mut MobCtx<'_>, stack: ItemStack, target: Vec3) {
    use crate::entity::item::{self, DEFAULT_PICKUP_DELAY, SpawnSpec};
    if stack.is_empty() {
        return;
    }
    let body = cx.base().pos;
    let thrower = cx.base().uuid;
    let y = cx.eye_pos().y - f64::from(0.3_f32);
    let (dx, dy, dz) = (target.x - body.x, target.y - body.y, target.z - body.z);
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    let unit = if length < 1.0e-5 {
        Vec3::ZERO
    } else {
        Vec3::new(dx / length, dy / length, dz / length)
    };
    let speed = f64::from(0.3_f32);
    let context = cx.world.context();
    let id = context.entity_ids.next();
    let random = &mut context.entity_random;
    let uuid = crate::util::uuid::insecure_uuid(random);
    let yaw = crate::entity::item::constructor_yaw(random);
    let _ = item::default_motion(random);
    let spec = SpawnSpec {
        pos: [body.x, y, body.z],
        motion: [unit.x * speed, unit.y * speed, unit.z * speed],
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: Some(thrower),
    };
    let me = cx.id;
    let event = crate::hooks::EntityDropItem {
        entity: me,
        item_entity: id,
        item: ItemRef::of(&stack),
    };
    let hooks = cx.hooks();
    let scope = cx.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_drop_item(scope, &event)),
        Decision::Cancel
    ) {
        return;
    }
    crate::entity::add_fresh_entity(cx.world, item::new_entity(id, uuid, stack, &spec, yaw));
}

/// `Piglin.mobInteract`: an adult not admiring, with admiring not disabled, takes one gold
/// ingot from the player's hand, holds it in its off hand,
/// admires it and stops walking.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    let Some(facts) = cx
        .world
        .players()
        .iter()
        .find(|facts| facts.entity_id == player)
        .copied()
    else {
        return InteractionResult::Pass;
    };
    let item = facts.hands[match hand {
        Hand::Main => 0,
        Hand::Off => 1,
    }];
    if item.name() != "minecraft:gold_ingot" || cx.mob().is_baby() {
        return InteractionResult::Pass;
    }
    ai::with_own(cx, |cx, mem| {
        if mem.has(MemoryId::AdmiringDisabled) || mem.has(MemoryId::AdmiringItem) {
            return InteractionResult::Pass;
        }
        let taken = cx.take_held(player, hand);
        hold_in_off_hand(cx, taken);
        admire(cx, mem);
        stop_walking(cx, mem);
        InteractionResult::Success(SwingSource::Client)
    })
}

/// `Piglin.startRiding(vehicle)`: a baby mounting a hoglin rides the top of up to three
/// stacked first passengers.
pub fn start_riding(cx: &mut MobCtx<'_>, vehicle: i32) -> bool {
    let mut target = vehicle;
    let hoglin = cx
        .world
        .context_ref()
        .entities
        .get(vehicle)
        .and_then(|e| crate::entity::types::type_name(e.base.type_id))
        == Some("minecraft:hoglin");
    if cx.mob().is_baby() && hoglin {
        let mut counter = MAX_PASSENGERS_ON_ONE_HOGLIN;
        while counter != 1 {
            let Some(&first) = cx
                .world
                .context_ref()
                .entities
                .get(target)
                .and_then(|e| e.base.passenger_ids.first())
            else {
                break;
            };
            target = first;
            counter -= 1;
        }
    }
    let id = cx.id;
    crate::entity::mount::mount(cx.world, id, target)
}

// =============================================================================================
// Hurts and the gold rule
// =============================================================================================

/// `PiglinAi.wasHurtBy(attacker)` (see the module documentation).
fn was_hurt_by(cx: &mut MobCtx<'_>, attacker: EntityRef) {
    let Some(facts) = cx.living(attacker) else {
        return;
    };
    let attacker_type = crate::entity::types::type_name(facts.type_id).unwrap_or("");
    if attacker_type == "minecraft:piglin" {
        return;
    }
    let avoiding = data(cx.mob()).and_then(|d| d.activity) == Some(Activity::Avoid);
    ai::with_own(cx, |cx, mem| {
        if !cx
            .mob()
            .mob
            .equipment
            .get(EquipmentSlot::Offhand)
            .is_empty()
        {
            stop_holding_off_hand_item(cx, mem, false);
        }
        mem.erase(cx, MemoryId::CelebrateLocation);
        mem.erase(cx, MemoryId::Dancing);
        mem.erase(cx, MemoryId::AdmiringItem);
        if facts.is_player {
            mem.set(
                cx,
                MemoryId::AdmiringDisabled,
                MemoryValue::Bool(true),
                Some(HIT_BY_PLAYER_TIMEOUT),
            );
        }
        if let Some(avoid) = mem.entity(MemoryId::AvoidTarget)
            && cx.living(avoid).is_none_or(|f| f.type_id != facts.type_id)
        {
            mem.erase(cx, MemoryId::AvoidTarget);
        }
        if cx.mob().is_baby() {
            mem.set(
                cx,
                MemoryId::AvoidTarget,
                MemoryValue::Entity(attacker),
                Some(BABY_FLEE_DURATION),
            );
            if ai::attackable_ignoring_sight(cx, mem, attacker) {
                ai::broadcast_anger_target(cx, mem, attacker);
            }
        } else if attacker_type == "minecraft:hoglin" && hoglins_outnumber_piglins(mem.memories()) {
            set_avoid_target_and_dont_hunt(cx, mem, attacker);
            broadcast_retreat(cx, mem, attacker);
        } else {
            ai::maybe_retaliate(cx, mem, attacker, avoiding);
        }
    });
}

/// `setAvoidTargetAndDontHuntForAWhile`.
fn set_avoid_target_and_dont_hunt(cx: &mut MobCtx<'_>, mem: &mut Mem<'_>, target: EntityRef) {
    mem.erase(cx, MemoryId::AngryAt);
    mem.erase(cx, MemoryId::AttackTarget);
    mem.erase(cx, MemoryId::WalkTarget);
    let (min, max) = RETREAT_DURATION;
    let ttl = cx.l().next_int_between_inclusive(min, max);
    mem.set(
        cx,
        MemoryId::AvoidTarget,
        MemoryValue::Entity(target),
        Some(i64::from(ttl)),
    );
    ai::dont_kill_any_more_hoglins(cx, mem);
}

/// `broadcastRetreat`: every visible adult piglin (not a brute) retreats from the nearest of
/// its avoid target, its attack target and `target`.
fn broadcast_retreat(cx: &mut MobCtx<'_>, mem: &Mem<'_>, target: EntityRef) {
    for piglin in mem.entities(MemoryId::NearestVisibleAdultPiglins) {
        let is_piglin = cx
            .living(piglin)
            .and_then(|f| crate::entity::types::type_name(f.type_id))
            == Some("minecraft:piglin");
        if !is_piglin {
            continue;
        }
        ai::with_other(cx, piglin, |other, mem| {
            let body = other.base().pos;
            let avoid = mem.entity(MemoryId::AvoidTarget);
            let attack = mem.entity(MemoryId::AttackTarget);
            let nearest = nearest_target(other, body, avoid, target);
            let nearest = nearest_target(other, body, attack, nearest);
            set_avoid_target_and_dont_hunt(other, mem, nearest);
        });
    }
}

/// `PiglinAi.angerNearbyPiglins(level, player, onlyIfSeen)` (Paper's `piglins-guard-chests`
/// is on): the idle piglins whose box is within 16 blocks of the player's and that see it
/// (when `only_if_seen`) turn on it (with `universal_anger`: on the nearest targetable player).
pub fn anger_nearby_piglins(world: &mut dyn BlockWorld, player: i32, only_if_seen: bool) {
    let Some(facts) = world
        .players()
        .iter()
        .find(|p| p.entity_id == player)
        .copied()
    else {
        return;
    };
    let b = facts.bounding_box;
    let r = PLAYER_ANGER_RANGE;
    let aabb = [b[0] - r, b[1] - r, b[2] - r, b[3] + r, b[4] + r, b[5] + r];
    let piglin_type = crate::entity::types::type_id("minecraft:piglin").unwrap_or(-1);
    let store = &world.context_ref().entities;
    let piglins: Vec<i32> = store
        .query(&aabb, |_| true)
        .into_iter()
        .filter_map(|entry| match entry {
            crate::entity::index::IndexEntry::Entity(id) => Some(id),
            crate::entity::index::IndexEntry::Player(_) => None,
        })
        .filter(|&id| {
            store
                .get(id)
                .is_some_and(|e| e.base.type_id == piglin_type && e.base.is_alive())
        })
        .collect();
    let target = EntityRef::Player(player);
    let universal = world.context_ref().rules.universal_anger;
    let mut players = crate::entity::players::NoPlayers;
    for id in piglins {
        let mut cx = MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        let Some(mut mob_ai) = cx.mob_mut().ai.take() else {
            continue;
        };
        {
            let (_, _, brain, mut parts) = mob_ai.split();
            if let Some(brain) = brain {
                let idle = brain.is_active(Activity::Idle);
                let sees = !only_if_seen
                    || (brain.memories.has(MemoryId::NearestVisibleLivingEntities) && {
                        let mut aicx = parts.cx(&mut cx);
                        brain.memories.contains_visible(&mut aicx, target)
                    });
                if idle && sees {
                    let nav: &mut dyn crate::entity::ai::Navigator = &mut *parts.navigation;
                    let mem = &mut Mem::Brain(&mut brain.memories, Some(nav));
                    if universal {
                        ai::set_anger_target_to_nearest_player(&mut cx, mem, target);
                    } else {
                        ai::set_anger_target(&mut cx, mem, target);
                    }
                }
            }
        }
        if let Some(EntityKind::Mob(mob)) =
            cx.world.context().entities.get_mut(id).map(|e| &mut e.kind)
        {
            mob.ai = Some(mob_ai);
        }
    }
}

// =============================================================================================
// The species hooks
// =============================================================================================

/// `finalizeSpawn` (see the module documentation).
pub(crate) fn finalize(
    fin: &mut Finalize<'_, '_>,
    group: &mut SpawnGroupData,
    pos: Vec3,
    yaw: f32,
) {
    let _ = (pos, yaw);
    // Plank's chunk-generation reason stands for vanilla's `STRUCTURE` (no piglin spawns in
    // the chunk's creature pass).
    if fin.reason != crate::hooks::SpawnReason::ChunkGen {
        if fin.l().next_float() < BABY_CHANCE {
            if let Species::Piglin(data) = &mut fin.mob.species {
                data.baby = true;
            }
            apply_baby_speed(fin.mob, true);
        } else if !fin.mob.is_baby() {
            let weapon = if fin.e().next_float() < 0.5 {
                "minecraft:crossbow"
            } else if fin.e().next_int(10) == 0 {
                "minecraft:golden_spear"
            } else {
                "minecraft:golden_sword"
            };
            fin.equip(EquipmentSlot::Mainhand, weapon);
        }
    }
    let (min, max) = ai::TIME_BETWEEN_HUNTS;
    let ttl = fin.l().next_int_between_inclusive(min, max);
    if let Some(brain) = fin
        .mob
        .ai
        .as_deref_mut()
        .and_then(|ai| ai.brain.as_deref_mut())
    {
        brain.memories.set_with_expiry(
            MemoryId::HuntedRecently,
            MemoryValue::Bool(true),
            i64::from(ttl),
        );
    }
    if !fin.mob.is_baby() {
        for (slot, item) in [
            (EquipmentSlot::Head, "minecraft:golden_helmet"),
            (EquipmentSlot::Chest, "minecraft:golden_chestplate"),
            (EquipmentSlot::Legs, "minecraft:golden_leggings"),
            (EquipmentSlot::Feet, "minecraft:golden_boots"),
        ] {
            if fin.l().next_float() < ARMOUR_CHANCE {
                fin.equip(slot, item);
            }
        }
    }
    fin.enchantment_rolls();
    fin.generic(group);
}

/// The synched values the record decides: `DATA_IMMUNE_TO_ZOMBIFICATION` and
/// `DATA_IS_DANCING` (the baby flag is the shared one's).
pub fn sync_data(type_id: i32, data: &PiglinData, synched: &mut SynchedData) {
    for (name, value) in [
        ("DATA_IMMUNE_TO_ZOMBIFICATION", data.immune_to_zombification),
        ("DATA_IS_DANCING", data.dancing),
    ] {
        if let Some(slot) = index(type_id, name) {
            if value {
                synched.set(slot, DataValue::Boolean(true));
            } else {
                synched.reset(slot);
            }
        }
    }
}

/// `Piglin.checkPiglinSpawnRules`: not over a nether wart block.
pub fn check_spawn_rules(
    world: &dyn BlockWorld,
    type_id: i32,
    reason: crate::hooks::SpawnReason,
    pos: plank_types::BlockPos,
    l: &mut dyn crate::loot::random::RandomSource,
) -> bool {
    super::hoglin::check_spawn_rules(world, type_id, reason, pos, l)
}

/// `getSoundForActivity` (see the module documentation).
fn sound_for_activity(cx: &MobCtx<'_>, memories: &Memories, activity: Activity) -> &'static str {
    let immune = data(cx.mob()).is_some_and(|d| d.immune_to_zombification);
    let near_avoid = memories
        .entity(MemoryId::AvoidTarget)
        .and_then(|a| cx.living(a))
        .is_some_and(|f| distance_sqr(f.pos, cx.base().pos) < AVOID_DISTANCE * AVOID_DISTANCE);
    if activity == Activity::Fight {
        "minecraft:entity.piglin.angry"
    } else if is_converting(cx, immune) || (activity == Activity::Avoid && near_avoid) {
        "minecraft:entity.piglin.retreat"
    } else if activity == Activity::AdmireItem {
        "minecraft:entity.piglin.admiring_item"
    } else if activity == Activity::Celebrate {
        "minecraft:entity.piglin.celebrate"
    } else if memories.has(MemoryId::NearestPlayerHoldingWantedItem) {
        "minecraft:entity.piglin.jealous"
    } else if memories.has(MemoryId::NearestRepellent) {
        "minecraft:entity.piglin.retreat"
    } else {
        "minecraft:entity.piglin.ambient"
    }
}

/// `customServerAiStep`: the brain tick, the activity update, then the zombification.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>, brain: Option<&mut Brain>) {
    let Some(brain) = brain else {
        return;
    };
    brain.tick(cx);
    update_activity(cx.mob, brain);
    let immune = data(cx.mob.mob()).is_some_and(|d| d.immune_to_zombification);
    let converting = is_converting(cx.mob, immune);
    let time = data_mut(cx.mob).map_or(0, |data| {
        data.time_in_overworld = if converting {
            data.time_in_overworld + 1
        } else {
            0
        };
        data.time_in_overworld
    });
    if time > CONVERSION_TIME {
        if cx.mob.environment().difficulty != 0 {
            super::hoglin::make_sound(cx.mob, "minecraft:entity.piglin.converted_to_zombified");
        }
        let admiring = brain.memories.has(MemoryId::AdmiringItem);
        cancel_admiring(cx.mob, admiring);
        let inventory =
            data_mut(cx.mob).map_or_else(Vec::new, |d| std::mem::take(&mut d.inventory));
        for stack in inventory {
            if !stack.is_empty() {
                super::super::pickup::drop_at_mob(cx.mob, stack);
            }
        }
        finish_conversion(cx.mob, &brain.memories);
    }
}

/// `PiglinAi.updateActivity` (see the module documentation).
fn update_activity(cx: &mut MobCtx<'_>, brain: &mut Brain) {
    let old = brain.active_non_core();
    brain.set_active_activity_to_first_valid(&[
        Activity::AdmireItem,
        Activity::Fight,
        Activity::Avoid,
        Activity::Celebrate,
        Activity::Ride,
        Activity::Idle,
    ]);
    let new = brain.active_non_core();
    if let Some(data) = data_mut(cx) {
        data.activity = new;
    }
    if old != new
        && let Some(activity) = new
    {
        let sound = sound_for_activity(cx, &brain.memories, activity);
        super::hoglin::make_sound(cx, sound);
    }
    super::hoglin::sync_brain_target(cx, &brain.memories);
    if !brain.memories.has(MemoryId::RideTarget) && baby_riding_baby(cx) {
        let id = cx.id;
        crate::entity::mount::dismount(cx.world, id);
    }
    if !brain.memories.has(MemoryId::CelebrateLocation) {
        brain.memories.erase(MemoryId::Dancing);
    }
    let dancing = brain.memories.has(MemoryId::Dancing);
    set_dancing(cx, dancing);
}

/// `setDancing`.
fn set_dancing(cx: &mut MobCtx<'_>, dancing: bool) {
    let type_id = cx.type_id();
    if let Some(data) = data_mut(cx) {
        data.dancing = dancing;
    }
    if let Some(slot) = index(type_id, "DATA_IS_DANCING") {
        cx.base_mut()
            .data
            .set_typed(type_id, slot, DataValue::Boolean(dancing));
    }
}

/// `isBabyRidingBaby`: a baby on a baby piglin or a baby hoglin.
fn baby_riding_baby(cx: &MobCtx<'_>) -> bool {
    if !cx.mob().is_baby() {
        return false;
    }
    let Some(vehicle) = cx.base().vehicle else {
        return false;
    };
    match cx
        .world
        .context_ref()
        .entities
        .get(vehicle)
        .map(|e| &e.kind)
    {
        Some(EntityKind::Mob(mob)) => {
            matches!(mob.species, Species::Piglin(_) | Species::Hoglin(_)) && mob.is_baby()
        }
        _ => false,
    }
}

/// `AbstractPiglin.finishConversion` with Paper's reset when nothing converted; the old
/// brain's `angry_at` goes to the new one when it has that memory (`ConversionType`).
pub fn finish_conversion(cx: &mut MobCtx<'_>, memories: &Memories) {
    let Some(zombified) = crate::entity::types::type_id("minecraft:zombified_piglin") else {
        return;
    };
    let angry_at = memories.get(MemoryId::AngryAt).cloned();
    let converted = crate::entity::mob::convert::convert_to_with(
        cx,
        zombified,
        TransformReason::PiglinZombified,
        crate::entity::mob::convert::ConversionParams::single(true, true),
        |_, new| {
            if let EntityKind::Mob(mob) = &mut new.kind {
                crate::entity::mob::convert::copy_angry_at(mob, angry_at);
                if let Some(nausea) = plank_data::effects::mob_effect_id("minecraft:nausea") {
                    mob.living
                        .effects
                        .add(crate::living::effects::MobEffectInstance::new(
                            u32::from(nausea),
                            200,
                            0,
                        ));
                }
            }
        },
    );
    if converted.is_none() {
        match &mut cx.mob_mut().species {
            Species::Piglin(data) => data.time_in_overworld = 0,
            Species::PiglinBrute(data) => data.time_in_overworld = 0,
            _ => {}
        }
    }
}

/// The species part of `aiStep` before `LivingEntity.aiStep`.
pub fn pre_ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let _ = cx;
}

/// The species part of `tick` before the living tick: `true` when the mob left the level.
pub fn pre_tick(cx: &mut MobCtx<'_>) -> bool {
    let _ = cx;
    false
}

/// The species part of `tick` after the living tick: the using-item flags a spear charge
/// set.
pub fn post_tick(cx: &mut MobCtx<'_>) {
    if cx.entity().is_some() {
        super::skeleton::sync_living_flags(cx);
    }
}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    let _ = (cx, source, outcome);
}

/// `Piglin.hurtServer`'s part after the living one: a hurt by a living entity runs
/// `wasHurtBy`.
pub fn after_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {
    if !outcome.hurt {
        return;
    }
    let Some(attacker) = source.causing.filter(|&entity| cx.living(entity).is_some()) else {
        return;
    };
    was_hurt_by(cx, attacker);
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

/// The mob's sound events: the activity's ambient sound while idle (`playAmbientSound` plays
/// only then), the piglin's hurt, death and step sounds.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    let _ = type_id;
    let idle = data(mob)
        .and_then(|d| d.activity)
        .is_none_or(|a| a == Activity::Idle);
    let memories = mob
        .ai
        .as_deref()
        .and_then(|ai| ai.brain.as_deref())
        .map(|b| &b.memories);
    let ambient = if !idle {
        None
    } else if memories.is_some_and(|m| m.has(MemoryId::NearestPlayerHoldingWantedItem)) {
        sound_id("minecraft:entity.piglin.jealous")
    } else if memories.is_some_and(|m| m.has(MemoryId::NearestRepellent)) {
        sound_id("minecraft:entity.piglin.retreat")
    } else {
        sound_id("minecraft:entity.piglin.ambient")
    };
    MobSoundSet {
        ambient,
        hurt: sound_id("minecraft:entity.piglin.hurt"),
        death: sound_id("minecraft:entity.piglin.death"),
        step: sound_id("minecraft:entity.piglin.step"),
    }
}

/// `getBaseExperienceReward`: 5 (the death path reads [`xp_reward`]).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    xp_reward(cx.mob()).unwrap_or(0)
}

/// `getMaxHeadYRot`.
pub fn max_head_yaw(mob: &Mob) -> f32 {
    let _ = mob;
    super::DEFAULT_MAX_HEAD_YAW
}

/// `performRangedAttack(target, power)`: the crossbow shot at power 1.6.
pub fn perform_ranged_attack(cx: &mut AiCx<'_, '_>, target: EntityRef, power: f32) {
    let _ = power;
    crate::entity::mob::crossbow::perform_crossbow_attack(
        cx.mob,
        Some(target),
        crate::entity::mob::crossbow::MOB_CROSSBOW_POWER,
    );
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

/// `isFood`: none (piglins do not breed).
pub fn is_food(item: ItemId) -> bool {
    let _ = item;
    false
}

/// `canAttack(target)`.
pub fn can_attack(cx: &MobCtx<'_>, target: &LivingFacts) -> bool {
    crate::entity::ai::targeting::can_attack(cx, target)
}

/// `canUseNonMeleeWeapon(stack)`: a crossbow or a kinetic weapon.
pub fn can_use_non_melee_weapon(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:crossbow" || stack.has(ComponentType::KINETIC_WEAPON)
}

/// `thunderHit`: the base `Entity.thunderHit`.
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

/// `removeWhenFarAway`: the shared rule.
pub fn remove_when_far_away(
    species: &crate::entity::mob::species::Species,
    named: bool,
) -> Option<bool> {
    let _ = (species, named);
    None
}

/// The block tag of the blocks piglins guard.
pub const GUARDED_BY_PIGLINS: &str = "minecraft:guarded_by_piglins";

/// Whether `state` is in `#guarded_by_piglins` (chests, barrels, shulker boxes, gold blocks
/// and ores, ...).
pub fn is_guarded(state: u16) -> bool {
    crate::blocks::families::state::in_static_tag(state, GUARDED_BY_PIGLINS)
}

#[cfg(test)]
#[path = "piglin_tests.rs"]
mod tests;
