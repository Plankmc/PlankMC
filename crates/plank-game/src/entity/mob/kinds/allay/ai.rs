//! The allay's brain (M11d AL): `AllayAi`'s sensors and activities, the deposit target
//! helpers and the note-block hearing.
//!
//! Sensors, in list order (the oracle's `H` line): nearest living entities, nearest players,
//! hurt by, nearest items.
//!
//! Activities:
//! - `CORE` (0..6): swim 0.8, panic 2.5, look at the target (45..90), move to the walk target
//!   (150..250), count down the liked-note-block cooldown and the item pickup cooldown.
//! - `IDLE` (0..5): go to a wanted item (1.75, interrupts walks, within 32), give items to the
//!   deposit target (2.25, 20-tick timeout, 60-tick pickup cooldown), stay close to the
//!   deposit target (4 close, 16 too far, 2.25) unless a wanted item is seen, look at a
//!   living entity sometimes (6, 30..60), then a shuffled run-one of a flying stroll (2),
//!   walk to the look target (2) and idling 30..60 (1).
//!
//! After each brain tick the active activity is the first valid of `IDLE`
//! (`updateActivity`).

use plank_types::{BlockPos, Vec3};

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::Brain;
use crate::entity::ai::brain::BrainSpec;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorNode, GateBehavior};
use crate::entity::ai::brain::behaviors::allay::{GoAndGiveItemsToTarget, StayCloseToTarget};
use crate::entity::ai::brain::behaviors::cooldown::CountDownCooldownTicks;
use crate::entity::ai::brain::behaviors::items::GoToWantedItem;
use crate::entity::ai::brain::behaviors::look::SetEntityLookTargetSometimes;
use crate::entity::ai::brain::behaviors::panic::{AnimalPanic, PanicCauses};
use crate::entity::ai::brain::behaviors::stroll::RandomStroll;
use crate::entity::ai::brain::behaviors::swim::Swim;
use crate::entity::ai::brain::behaviors::walk::{MoveToTargetSink, SetWalkTargetFromLookTarget};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue, PositionTracker};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::mob::MobCtx;
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;

/// The allay's sensors, in list order.
pub const SENSORS: &[SensorKind] = &[
    SensorKind::NearestLivingEntities,
    SensorKind::NearestPlayers,
    SensorKind::HurtBy,
    SensorKind::NearestItems,
];

/// `AllayAi.SPEED_MULTIPLIER_WHEN_IDLING`.
pub const SPEED_IDLING: f32 = 1.0;
/// `AllayAi.SPEED_MULTIPLIER_WHEN_FOLLOWING_DEPOSIT_TARGET`.
pub const SPEED_DEPOSIT: f32 = 2.25;
/// `AllayAi.SPEED_MULTIPLIER_WHEN_RETRIEVING_ITEM`.
pub const SPEED_RETRIEVING: f32 = 1.75;
/// `AllayAi.SPEED_MULTIPLIER_WHEN_PANICKING`.
pub const SPEED_PANICKING: f32 = 2.5;
/// `AllayAi.CLOSE_ENOUGH_TO_TARGET`.
pub const CLOSE_ENOUGH_TO_TARGET: i32 = 4;
/// `AllayAi.TOO_FAR_FROM_TARGET`.
pub const TOO_FAR_FROM_TARGET: i32 = 16;
/// `AllayAi.MAX_LOOK_DISTANCE`.
pub const MAX_LOOK_DISTANCE: f32 = 6.0;
/// `AllayAi.MIN_WAIT_DURATION` and `MAX_WAIT_DURATION`.
pub const WAIT_DURATION: (i32, i32) = (30, 60);
/// `AllayAi.TIME_TO_FORGET_NOTEBLOCK`.
pub const TIME_TO_FORGET_NOTEBLOCK: i32 = 600;
/// `AllayAi.DISTANCE_TO_WANTED_ITEM`.
pub const DISTANCE_TO_WANTED_ITEM: i32 = 32;
/// `AllayAi.GIVE_ITEM_TIMEOUT_DURATION`.
pub const GIVE_ITEM_TIMEOUT_DURATION: i32 = 20;
/// `AllayAi.THROW_VELOCITY`.
pub const THROW_VELOCITY: Vec3 = Vec3::new(0.2, 0.3, 0.2);
/// `AllayAi.ITEM_PICKUP_COOLDOWN_DURATION`.
pub const ITEM_PICKUP_COOLDOWN_DURATION: i32 = 60;
/// `Allay.MAX_NOTEBLOCK_DISTANCE`.
pub const MAX_NOTEBLOCK_DISTANCE: i32 = 1024;
/// `AllayAi`'s hand height below the eyes when an item is thrown.
pub const HAND_Y_DISTANCE_FROM_EYE: f32 = 0.2;

/// `AllayAi.getActivities`: the allay brain.
pub fn brain_spec(_type_id: i32) -> BrainSpec {
    let core = ActivitySpec::from_priority(
        Activity::Core,
        0,
        vec![
            Swim::node(0.8),
            AnimalPanic::node(SPEED_PANICKING, PanicCauses::All),
            crate::entity::ai::brain::behaviors::look::LookAtTargetSink::node(45, 90),
            MoveToTargetSink::node(150, 250),
            CountDownCooldownTicks::node(MemoryId::LikedNoteblockCooldownTicks),
            CountDownCooldownTicks::node(MemoryId::ItemPickupCooldownTicks),
        ],
    );
    // `ActivityData.create(Activity.IDLE, 0, ...)`: one priority per behavior, so the
    // core's move-to-target (3) runs before the stroll gate (4).
    let idle = ActivitySpec::from_priority(
        Activity::Idle,
        0,
        vec![
            GoToWantedItem::node(None, SPEED_RETRIEVING, true, DISTANCE_TO_WANTED_ITEM),
            GoAndGiveItemsToTarget::node(
                SPEED_DEPOSIT,
                GIVE_ITEM_TIMEOUT_DURATION,
                ITEM_PICKUP_COOLDOWN_DURATION,
            ),
            StayCloseToTarget::node(CLOSE_ENOUGH_TO_TARGET, TOO_FAR_FROM_TARGET, SPEED_DEPOSIT),
            SetEntityLookTargetSometimes::node(None, MAX_LOOK_DISTANCE, WAIT_DURATION),
            BehaviorNode::Gate(GateBehavior::run_one(
                Vec::new(),
                vec![
                    (RandomStroll::fly_node(SPEED_IDLING), 2),
                    (SetWalkTargetFromLookTarget::node(SPEED_IDLING, 3), 2),
                    (
                        BehaviorNode::do_nothing(WAIT_DURATION.0, WAIT_DURATION.1),
                        1,
                    ),
                ],
            )),
        ],
    );
    BrainSpec {
        sensors: SENSORS,
        activities: vec![core, idle],
        core: Activity::Core,
        default: Activity::Idle,
    }
}

/// `AllayAi.updateActivity`: the first valid of `IDLE`.
pub fn update_activity(brain: &mut Brain) {
    brain.set_active_activity_to_first_valid(&[Activity::Idle]);
}

/// `AllayAi.hearNoteblock`: remember the note block (with the 600-tick cooldown) or refresh
/// its cooldown.
pub fn hear_noteblock(cx: &MobCtx<'_>, memories: &mut Memories, pos: BlockPos) {
    let dimension = cx.environment().dimension.to_owned();
    let heard = MemoryValue::GlobalPos { dimension, pos };
    match memories.get(MemoryId::LikedNoteblockPosition) {
        None => {
            memories.set(MemoryId::LikedNoteblockPosition, heard);
            memories.set(
                MemoryId::LikedNoteblockCooldownTicks,
                MemoryValue::Int(TIME_TO_FORGET_NOTEBLOCK),
            );
        }
        Some(current) if *current == heard => {
            memories.set(
                MemoryId::LikedNoteblockCooldownTicks,
                MemoryValue::Int(TIME_TO_FORGET_NOTEBLOCK),
            );
        }
        Some(_) => {}
    }
}

/// `AllayAi.getItemDepositPosition`: the liked note block (above it) while it still qualifies,
/// else the liked player.
pub fn item_deposit_position(
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> Option<PositionTracker> {
    if let Some(MemoryValue::GlobalPos { dimension, pos }) =
        memories.get(MemoryId::LikedNoteblockPosition).cloned()
    {
        if should_deposit_at_noteblock(cx, memories, &dimension, pos) {
            return Some(PositionTracker::Block(BlockPos::new(
                pos.x,
                pos.y + 1,
                pos.z,
            )));
        }
        memories.erase(MemoryId::LikedNoteblockPosition);
    }
    liked_player_tracker(cx, memories)
}

/// `AllayAi.shouldDepositItemsAtLikedNoteblock`: the note block is in the same dimension within
/// 1024 blocks (Chebyshev distance), the block there is a note block and the cooldown memory is
/// present.
fn should_deposit_at_noteblock(
    cx: &mut AiCx<'_, '_>,
    memories: &Memories,
    dimension: &str,
    pos: BlockPos,
) -> bool {
    let here = cx.mob.base().block_pos();
    let dist = (here.x - pos.x)
        .abs()
        .max((here.y - pos.y).abs())
        .max((here.z - pos.z).abs());
    dimension == cx.mob.environment().dimension
        && dist <= MAX_NOTEBLOCK_DISTANCE
        && crate::blocks::families::state::name(cx.mob.world.state(pos)) == "minecraft:note_block"
        && memories.has(MemoryId::LikedNoteblockCooldownTicks)
}

/// `AllayAi.getLikedPlayerPositionTracker`: the liked player as an eye-tracking entity
/// tracker.
fn liked_player_tracker(cx: &mut AiCx<'_, '_>, memories: &Memories) -> Option<PositionTracker> {
    liked_player(cx, memories).map(|player| PositionTracker::Entity(player, true))
}

/// `AllayAi.getLikedPlayer`: the brain's liked player UUID resolved to a survival or creative
/// player within 64 blocks.
pub fn liked_player(
    cx: &mut AiCx<'_, '_>,
    memories: &Memories,
) -> Option<crate::entity::EntityRef> {
    let MemoryValue::Uuid(uuid) = memories.get(MemoryId::LikedPlayer)? else {
        return None;
    };
    let pos = cx.mob.base().pos;
    cx.mob
        .world
        .players()
        .iter()
        .find(|player| {
            player.uuid == *uuid
                && matches!(
                    player.game_mode,
                    plank_types::GameMode::Survival | plank_types::GameMode::Creative
                )
                && crate::entity::ai::brain::behaviors::closer_than(player.feet, pos, 64.0)
        })
        .map(|player| crate::entity::EntityRef::Player(player.entity_id))
}

/// `AllayAi.hasWantedItem`: the nearest visible wanted item is present.
pub fn has_wanted_item(_: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
    memories.has(MemoryId::NearestVisibleWantedItem)
}

/// `AllayAi.hasItemToThrow`: the allay's inventory is not empty.
pub fn has_item_to_throw(cx: &mut AiCx<'_, '_>, _: &mut Memories) -> bool {
    inventory(cx.mob).is_some()
}

/// The allay's one-slot inventory stack, if any.
pub fn inventory<'a>(mob: &'a MobCtx<'_>) -> Option<&'a plank_items::ItemStack> {
    let crate::entity::mob::species::Species::Allay(data) = &mob.mob().species else {
        return None;
    };
    data.inventory.as_ref().filter(|stack| !stack.is_empty())
}

/// Takes one item from the allay's inventory (`SimpleContainer.removeItem(0, 1)`).
fn remove_one_from_inventory(mob: &mut MobCtx<'_>) -> Option<plank_items::ItemStack> {
    let crate::entity::mob::species::Species::Allay(data) = &mut mob.mob_mut().species else {
        return None;
    };
    let stack = data.inventory.as_mut()?;
    let taken = stack.split(1);
    if stack.is_empty() {
        data.inventory = None;
    }
    (!taken.is_empty()).then_some(taken)
}

/// `AllayAi.throwItem`: one inventory item thrown at `target_pos` + (0, 1, 0) with the throw
/// velocity, the throw sound every 7th game tick, and the pickup cooldown is set by the
/// caller.
pub fn throw_item(cx: &mut AiCx<'_, '_>, memories: &Memories, target_pos: Vec3) {
    let Some(item) = remove_one_from_inventory(cx.mob) else {
        return;
    };
    let removed_item = Some(item.clone());
    let pos = cx.mob.base().pos;
    let eye = cx.mob.eye_pos();
    let hand = Vec3::new(pos.x, eye.y - f64::from(HAND_Y_DISTANCE_FROM_EYE), pos.z);
    let target = Vec3::new(target_pos.x, target_pos.y + 1.0, target_pos.z);
    let (dx, dy, dz) = (target.x - pos.x, target.y - pos.y, target.z - pos.z);
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    let motion = if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        Vec3::new(
            dx / length * THROW_VELOCITY.x,
            dy / length * THROW_VELOCITY.y,
            dz / length * THROW_VELOCITY.z,
        )
    };
    let thrower = cx.mob.base().uuid;
    let world = &mut *cx.mob.world;
    {
        let context = world.context();
        let id = context.entity_ids.next();
        let random = &mut context.entity_random;
        let uuid = crate::util::uuid::insecure_uuid(random);
        let yaw = crate::entity::item::constructor_yaw(random);
        // The item constructor's own motion, immediately replaced by `setDeltaMovement`.
        let _ = crate::entity::item::default_motion(random);
        let spec = crate::entity::item::SpawnSpec {
            pos: [hand.x, hand.y, hand.z],
            motion: [motion.x, motion.y, motion.z],
            pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
            thrower: Some(thrower),
        };
        let entity = crate::entity::item::new_entity(id, uuid, item, &spec, yaw);
        crate::entity::add_fresh_entity(world, entity);
    }
    // `AllayAi.throwItem`: the liked player gets the allay-drop trigger with the thrown
    // item at the block below the target (the deposit block).
    if let Some(crate::entity::EntityRef::Player(player)) = liked_player(cx, memories)
        && let Some(thrown) = removed_item.clone()
    {
        #[allow(clippy::cast_possible_truncation)]
        let (bx, by, bz) = (
            target_pos.x.floor() as i32,
            target_pos.y.floor() as i32 - 1,
            target_pos.z.floor() as i32,
        );
        let block = BlockPos::new(bx, by, bz);
        let state = cx.mob.world.state(block);
        cx.mob.world.context().award.trigger_facts(
            player,
            crate::award::trigger::ALLAY_DROP_ITEM_ON_BLOCK,
            crate::award::TriggerFacts {
                item: Some(thrown),
                position: Some(Vec3::new(
                    f64::from(block.x) + 0.5,
                    f64::from(block.y) + 0.5,
                    f64::from(block.z) + 0.5,
                )),
                block_state: Some(state),
                ..crate::award::TriggerFacts::default()
            },
        );
    }
    // `level.getGameTime() % 7 == 0 && level.getRandom().nextDouble() < 0.9`, then the pitch
    // drawn from the level random.
    if cx.mob.game_time() % 7 == 0 && cx.mob.l().next_double() < 0.9 {
        let count = i32::try_from(super::THROW_SOUND_PITCHES.len()).unwrap_or(1);
        #[allow(clippy::cast_sign_loss, reason = "nextInt(count) is in 0..count")]
        let pitch = super::THROW_SOUND_PITCHES[cx.mob.l().next_int_bounded(count) as usize];
        if let Some(sound) =
            crate::entity::mob::sounds::sound_id("minecraft:entity.allay.item_thrown")
        {
            cx.mob.sound(sound, 1.0, pitch);
        }
    }
}

/// The allay's brain: built without drawing (the sensor delays are drawn by the caller),
/// then the three memories its provider registers beyond the behaviors' own.
pub fn register_goals(ai: &mut crate::entity::ai::MobAi, type_id: i32) {
    let mut brain = Brain::new(&brain_spec(type_id), &mut JavaRandom::new(0));
    // `Brain.provider(List.of(LIKED_PLAYER, LIKED_NOTEBLOCK_POSITION,
    // LIKED_NOTEBLOCK_COOLDOWN_TICKS), ...)`: the memories no behavior registers.
    for memory in [
        MemoryId::LikedPlayer,
        MemoryId::LikedNoteblockPosition,
        MemoryId::LikedNoteblockCooldownTicks,
    ] {
        brain.memories.register(memory);
    }
    ai.brain = Some(Box::new(brain));
}
