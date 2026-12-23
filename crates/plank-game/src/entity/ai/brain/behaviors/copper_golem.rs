//! `TransportItemsBetweenContainers` (M11d CG): the copper golem sorts items between a
//! source container and a destination container.
//!
//! **Targets.** The source is any block of `#minecraft:copper_chests` (a copper chest of any
//! oxidation stage); the destination is a plain or trapped chest. A golem with an empty main
//! hand looks for a source, one holding an item for a destination. The closest chest block
//! entity inside the search box (32 horizontally, 8 vertically; 1 and 1 while riding) wins,
//! skipping positions already visited or known unreachable, blocked chests and locked
//! containers (a `lock` key).
//!
//! **Reach.** While travelling the target stays only while the end of the path reaches it
//! and sees one of its sides; else it goes to the unreachable positions.
//!
//! **Trip.** While travelling the golem walks to the target; within interaction range (1.0
//! when its path is done, else 0.5, the mob's box inflated by it against the chest's box) it
//! starts interacting: it opens the chest and chooses the interaction state (pickup item,
//! pickup no item, place item, place no item). Every tick it looks at the chest and stops in
//! place; at tick 1 the chest opens and the golem's synched state is set; at tick 9 the
//! matching sound plays; at tick 60 the chest closes, the transfer happens, and a new trip
//! starts. Picking up takes the first non-empty stack, at most 16, into the main hand (a
//! guaranteed drop); placing puts the hand stack into the first empty slot or merges it into a
//! same-item slot below its max size.
//!
//! **Visited positions** live in the `visited_block_positions` /
//! `unreachable_transport_block_positions` brain memories with a 6000-tick expiry, so they
//! survive a save and reload as they do in vanilla. When more than 10 positions are visited
//! or 50 unreachable, the transport cooldown (140 ticks) is set instead.
//!
//! **Queueing.** Within 3 of a chest that somebody has open (either half of a double chest),
//! the golem stops and waits until it closes.
//!
//! Known differences: the source's `getContainer` for a double chest reads the half at
//! the target position (the whole double chest is not combined).

use plank_items::{ItemSlot, ItemStack};
use plank_types::{BlockPos, Vec3};

use crate::block_entity;
use crate::blocks::support::collision_shape;
use crate::container::{ChestCombine, is_chest_blocked, openers, resolve_chest};
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryStatus, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::path::path::Path;
use crate::entity::mob::kinds::copper_golem::{self, CopperGolemState};
use crate::interaction::clip::clip_collider;
use crate::menu::Storage;
use crate::world::BlockWorld;

/// `TransportItemsBetweenContainers.TARGET_INTERACTION_TIME`.
pub const TARGET_INTERACTION_TIME: i32 = 60;
/// `VISITED_POSITIONS_MEMORY_TIME`.
pub const VISITED_POSITIONS_MEMORY_TIME: i64 = 6000;
/// `TRANSPORTED_ITEM_MAX_STACK_SIZE`.
pub const TRANSPORTED_ITEM_MAX_STACK_SIZE: i32 = 16;
/// `MAX_VISITED_POSITIONS`.
pub const MAX_VISITED_POSITIONS: usize = 10;
/// `MAX_UNREACHABLE_POSITIONS`.
pub const MAX_UNREACHABLE_POSITIONS: usize = 50;
/// `IDLE_COOLDOWN`.
pub const IDLE_COOLDOWN: i32 = 140;
/// `CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_PATH_END_DISTANCE`.
pub const CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_PATH_END_DISTANCE: f64 = 1.0;
/// `CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_DISTANCE`.
pub const CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_DISTANCE: f64 = 0.5;
/// `CLOSE_ENOUGH_TO_START_QUEUING_DISTANCE`.
pub const CLOSE_ENOUGH_TO_START_QUEUING_DISTANCE: f64 = 3.0;
/// `CLOSE_ENOUGH_TO_CONTINUE_INTERACTING_WITH_TARGET`.
pub const CLOSE_ENOUGH_TO_CONTINUE_INTERACTING_WITH_TARGET: f64 = 2.0;

/// `ContainerInteractionState`: which interaction the reached target runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerInteractionState {
    /// There is an item to take.
    PickupItem,
    /// The source is empty.
    PickupNoItem,
    /// The hand item fits.
    PlaceItem,
    /// The destination is full or holds another item.
    PlaceNoItem,
}

/// `TransportItemState`: the trip's phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransportItemState {
    /// Walking to the target.
    #[default]
    Travelling,
    /// Waiting for another mob to finish with the target.
    Queuing,
    /// Standing at the target, interacting.
    Interacting,
}

/// A transport target: the chest's block position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportTarget {
    /// The chest.
    pub pos: BlockPos,
}

/// `TransportItemsBetweenContainers`: the golem's sorting behavior and its trip state.
#[derive(Debug, Clone, PartialEq)]
pub struct TransportItemsBetweenContainers {
    /// The walk speed modifier.
    pub speed_modifier: f32,
    /// The horizontal search distance.
    pub horizontal_search_distance: i32,
    /// The vertical search distance.
    pub vertical_search_distance: i32,
    /// The trip's phase.
    pub state: TransportItemState,
    /// The current target.
    pub target: Option<TransportTarget>,
    /// The interaction state at the target.
    pub interaction_state: Option<ContainerInteractionState>,
    /// `ticksSinceReachingTarget`.
    pub ticks_since_reaching_target: i32,
}

impl Default for TransportItemsBetweenContainers {
    fn default() -> Self {
        Self {
            speed_modifier: 1.0,
            horizontal_search_distance: 32,
            vertical_search_distance: 8,
            state: TransportItemState::Travelling,
            target: None,
            interaction_state: None,
            ticks_since_reaching_target: 0,
        }
    }
}

impl TransportItemsBetweenContainers {
    /// `new TransportItemsBetweenContainers(1.0, source, destination, 32, 8, ...)` for the
    /// copper golem.
    pub fn copper_golem() -> Self {
        Self::default()
    }

    /// The node: a leaf lasting the default 60 ticks (its `timedOut` is always false, so it
    /// ends only when it stops; the start draws one `L` value like any leaf).
    pub fn node() -> crate::entity::ai::brain::behavior::BehaviorNode {
        crate::entity::ai::brain::behavior::BehaviorNode::leaf(
            crate::entity::ai::brain::behavior::BehaviorKind::CopperGolemTransport(
                Self::copper_golem(),
            ),
            crate::entity::ai::brain::behavior::DEFAULT_DURATION,
            crate::entity::ai::brain::behavior::DEFAULT_DURATION,
        )
    }

    /// `entryCondition`.
    pub fn entry_condition(&self) -> &'static [(MemoryId, MemoryStatus)] {
        &[
            (MemoryId::VisitedBlockPositions, MemoryStatus::Registered),
            (
                MemoryId::UnreachableTransportBlockPositions,
                MemoryStatus::Registered,
            ),
            (
                MemoryId::TransportItemsCooldownTicks,
                MemoryStatus::ValueAbsent,
            ),
            (MemoryId::IsPanicking, MemoryStatus::ValueAbsent),
        ]
    }

    /// `checkExtraStartConditions`: not leashed.
    pub fn check_extra_start_conditions(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        _memories: &mut Memories,
    ) -> bool {
        cx.mob.mob().mob.leash.is_none()
    }

    /// `start`: paths may end below the surface, so a chest under a block is walked to and
    /// not the top of its column.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>, _memories: &mut Memories, _time: i64) {
        cx.nav.set_can_path_below_surface(true);
    }

    /// `canStillUse`: no cooldown, not panicking, not leashed.
    pub fn can_still_use(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        _time: i64,
    ) -> bool {
        !memories.has(MemoryId::TransportItemsCooldownTicks)
            && !memories.has(MemoryId::IsPanicking)
            && cx.mob.mob().mob.leash.is_none()
    }

    /// `tick`: retarget when the target is gone or invalid, else run the phase.
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        if !self.has_valid_target(cx, memories) {
            self.stop_targeting_current_target(cx, memories);
            match self.find_target(cx, memories) {
                Some(pos) => {
                    self.target = Some(TransportTarget { pos });
                    self.set_visited(cx, memories, pos);
                    self.on_start_travelling(cx);
                    self.state = TransportItemState::Travelling;
                }
                None => self.enter_cooldown(cx, memories),
            }
            return;
        }
        match self.state {
            TransportItemState::Travelling => self.travel(cx, memories, time),
            TransportItemState::Queuing => self.queue(cx, memories),
            TransportItemState::Interacting => self.interact_step(cx, memories, time),
        }
    }

    /// `stop`: back to travelling.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>, _memories: &mut Memories, _time: i64) {
        self.on_start_travelling(cx);
        cx.nav.set_can_path_below_surface(false);
    }

    // ---- targets ----

    /// The main hand's stack is empty: the golem picks up.
    fn is_picking_up(cx: &AiCx<'_, '_>) -> bool {
        copper_golem::main_hand(cx.mob.mob()).is_empty()
    }

    /// `hasValidTarget`: still a wanted chest with its block entity and not blocked; while
    /// travelling, also still reachable, else it is marked unreachable.
    fn has_valid_target(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        let state = cx.mob.world.state(target.pos);
        let wanted = if Self::is_picking_up(cx) {
            is_source(state)
        } else {
            is_destination(state)
        };
        if !wanted
            || cx.mob.world.block_entity(target.pos).is_none()
            || is_chest_blocked(cx.mob.world.as_dyn(), target.pos)
        {
            return false;
        }
        if self.state != TransportItemState::Travelling
            || Self::has_valid_travelling_path(cx, target.pos)
        {
            return true;
        }
        self.set_unreachable(cx, memories, target.pos);
        false
    }

    /// `hasValidTravellingPath`: from the end of the current path (else of a new one) the
    /// golem reaches the chest and sees one of its sides. With no path at all it keeps the
    /// target only while it is out of reach.
    fn has_valid_travelling_path(cx: &mut AiCx<'_, '_>, pos: BlockPos) -> bool {
        let path = match cx.nav.path() {
            Some(path) => Some(path.clone()),
            None => cx.nav.create_path_to_pos(cx.mob, pos, 0),
        };
        // The bottom centre of the path's end node; the golem itself without one.
        let from = path
            .as_ref()
            .and_then(Path::end_node)
            .map_or(cx.mob.base().pos, |node| {
                Vec3::new(
                    f64::from(node.x) + 0.5,
                    f64::from(node.y),
                    f64::from(node.z) + 0.5,
                )
            });
        let range = Self::interaction_range(cx);
        let reaches = Self::is_within_target_distance(range, pos, from, cx);
        (path.is_none() && !reaches) || (reaches && Self::sees_a_side(cx, pos, from))
    }

    /// `canSeeAnyTargetSide` from the middle of the golem's height over `from`.
    fn sees_a_side(cx: &AiCx<'_, '_>, pos: BlockPos, from: Vec3) -> bool {
        let area = cx.mob.base().bounding_box();
        let eye = Vec3::new(from.x, from.y + (area[4] - area[1]) / 2.0, from.z);
        let centre = Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
        );
        [
            (0.0, -0.5, 0.0),
            (0.0, 0.5, 0.0),
            (0.0, 0.0, -0.5),
            (0.0, 0.0, 0.5),
            (-0.5, 0.0, 0.0),
            (0.5, 0.0, 0.0),
        ]
        .into_iter()
        .any(|(x, y, z)| {
            let side = Vec3::new(centre.x + x, centre.y + y, centre.z + z);
            clip_collider(cx.mob.world.as_dyn(), eye, side, false).is_some_and(|hit| hit.pos == pos)
        })
    }

    /// `getTransportTarget`: the closest wanted chest in the search box, skipping visited,
    /// unreachable and locked ones.
    fn find_target(&mut self, cx: &mut AiCx<'_, '_>, memories: &Memories) -> Option<BlockPos> {
        let center = cx.mob.base().block_pos();
        let picking = Self::is_picking_up(cx);
        let (h, v) = (
            self.horizontal_search_distance,
            self.vertical_search_distance,
        );
        let min = BlockPos::new(center.x - h, center.y - v, center.z - h);
        let max = BlockPos::new(center.x + h, center.y + v, center.z + h);
        let mut candidates: Vec<BlockPos> = Vec::new();
        cx.mob.world.for_each_state(min, max, &mut |pos, state| {
            let wanted = if picking {
                is_source(state)
            } else {
                is_destination(state)
            };
            if wanted {
                candidates.push(pos);
            }
        });
        let pos = cx.mob.base().pos;
        let mut best: Option<(f64, BlockPos)> = None;
        for candidate in candidates {
            let world = cx.mob.world.as_dyn();
            if chest_halves(world, candidate)
                .into_iter()
                .any(|half| Self::is_position_visited(memories, half))
            {
                continue;
            }
            if resolve_chest(world, candidate, world.state(candidate), false) == ChestCombine::None
            {
                continue;
            }
            if is_locked(&*cx.mob.world, candidate) {
                continue;
            }
            let dx = f64::from(candidate.x) + 0.5 - pos.x;
            let dy = f64::from(candidate.y) + 0.5 - pos.y;
            let dz = f64::from(candidate.z) + 0.5 - pos.z;
            let dist = dx * dx + dy * dy + dz * dz;
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, candidate));
            }
        }
        best.map(|(_, pos)| pos)
    }

    /// `isPositionAlreadyVisited`: in the visited or the unreachable positions memory.
    fn is_position_visited(memories: &Memories, pos: BlockPos) -> bool {
        [
            MemoryId::VisitedBlockPositions,
            MemoryId::UnreachableTransportBlockPositions,
        ]
        .into_iter()
        .any(|memory| match memories.get(memory) {
            Some(MemoryValue::GlobalPositions(list)) => list.iter().any(|(_, p)| *p == pos),
            _ => false,
        })
    }

    /// `setVisitedBlockPos` (`setMemoryWithExpiry`, 6000 ticks): adds the position to the
    /// visited memory and enters the cooldown when the set overflows.
    fn set_visited(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, pos: BlockPos) {
        let mut list = match memories.get(MemoryId::VisitedBlockPositions) {
            Some(MemoryValue::GlobalPositions(list)) => list.clone(),
            _ => Vec::new(),
        };
        let dimension = dimension_key(cx);
        if !list.iter().any(|(_, p)| *p == pos) {
            list.push((dimension, pos));
        }
        if list.len() > MAX_VISITED_POSITIONS {
            self.enter_cooldown(cx, memories);
        } else {
            memories.set_with_expiry(
                MemoryId::VisitedBlockPositions,
                MemoryValue::GlobalPositions(list),
                VISITED_POSITIONS_MEMORY_TIME,
            );
        }
    }

    /// `markVisitedBlockPosAsUnreachable`: from the visited memory to the unreachable one,
    /// with the cooldown when that set overflows.
    fn set_unreachable(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, pos: BlockPos) {
        let list_of = |memories: &Memories, id| match memories.get(id) {
            Some(MemoryValue::GlobalPositions(list)) => list.clone(),
            _ => Vec::new(),
        };
        let mut visited = list_of(memories, MemoryId::VisitedBlockPositions);
        visited.retain(|(_, p)| *p != pos);
        let mut unreachable = list_of(memories, MemoryId::UnreachableTransportBlockPositions);
        if !unreachable.iter().any(|(_, p)| *p == pos) {
            unreachable.push((dimension_key(cx), pos));
        }
        if unreachable.len() > MAX_UNREACHABLE_POSITIONS {
            self.enter_cooldown(cx, memories);
            return;
        }
        for (id, list) in [
            (MemoryId::VisitedBlockPositions, visited),
            (MemoryId::UnreachableTransportBlockPositions, unreachable),
        ] {
            memories.set_with_expiry(
                id,
                MemoryValue::GlobalPositions(list),
                VISITED_POSITIONS_MEMORY_TIME,
            );
        }
    }

    // ---- travelling ----

    /// `onTravelToTarget`.
    fn travel(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _time: i64) {
        let Some(target) = self.target else {
            return;
        };
        let pos = cx.mob.base().pos;
        if Self::is_within_target_distance(
            CLOSE_ENOUGH_TO_START_QUEUING_DISTANCE,
            target.pos,
            pos,
            cx,
        ) && Self::is_another_mob_interacting(cx, target.pos)
        {
            Self::stop_in_place(cx);
            self.state = TransportItemState::Queuing;
            return;
        }
        let range = Self::interaction_range(cx);
        let close = Self::is_within_target_distance(range, target.pos, pos, cx);
        if close {
            self.start_on_reached_target_interaction(cx, memories);
        } else {
            self.walk_towards_target(cx, memories);
        }
    }

    /// `onQueuingForTarget`: walk again once nobody has the target open.
    fn queue(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        if let Some(target) = self.target
            && !Self::is_another_mob_interacting(cx, target.pos)
        {
            self.resume_travelling(cx, memories);
        }
    }

    /// `isAnotherMobInteractingWithTarget`: somebody, a golem or a player, has the target
    /// chest or the other half of its double chest open.
    fn is_another_mob_interacting(cx: &AiCx<'_, '_>, pos: BlockPos) -> bool {
        let world = cx.mob.world.as_dyn();
        chest_halves(world, pos)
            .into_iter()
            .any(|half| openers::in_use(world, half))
    }

    /// `walkTowardsTarget`: a walk target at the chest.
    fn walk_towards_target(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        let Some(target) = self.target else {
            return;
        };
        memories.set(
            MemoryId::WalkTarget,
            MemoryValue::WalkTarget(WalkTarget {
                target: PositionTracker::Block(target.pos),
                speed: self.speed_modifier,
                close_enough: 0,
            }),
        );
        let _ = cx;
    }

    /// `resumeTravelling`.
    fn resume_travelling(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        self.state = TransportItemState::Travelling;
        self.walk_towards_target(cx, memories);
    }

    /// `getInteractionRange`: 1.0 once a path is finished, else (also without one) 0.5.
    fn interaction_range(cx: &mut AiCx<'_, '_>) -> f64 {
        let done = cx.nav.path().is_some_and(Path::is_done);
        if done {
            CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_PATH_END_DISTANCE
        } else {
            CLOSE_ENOUGH_TO_START_INTERACTING_WITH_TARGET_DISTANCE
        }
    }

    /// `isWithinTargetDistance`: the chest's box inflated by the distance against the
    /// golem's box moved to `from`.
    fn is_within_target_distance(
        distance: f64,
        pos: BlockPos,
        from: Vec3,
        cx: &AiCx<'_, '_>,
    ) -> bool {
        let box_of = cx.mob.base().bounding_box();
        let width = box_of[3] - box_of[0];
        let height = box_of[4] - box_of[1];
        let depth = box_of[5] - box_of[2];
        let moved = [
            from.x - width / 2.0,
            from.y,
            from.z - depth / 2.0,
            from.x + width / 2.0,
            from.y + height,
            from.z + depth / 2.0,
        ];
        // The bounds of the chest's collision shape, inflated by (distance, 0.5, distance).
        let bounds = collision_shape(cx.mob.world.state(pos))
            .iter()
            .copied()
            .reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].min(b[2]),
                    a[3].max(b[3]),
                    a[4].max(b[4]),
                    a[5].max(b[5]),
                ]
            })
            .unwrap_or([0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
        let target = [
            f64::from(pos.x) + bounds[0] - distance,
            f64::from(pos.y) + bounds[1] - 0.5,
            f64::from(pos.z) + bounds[2] - distance,
            f64::from(pos.x) + bounds[3] + distance,
            f64::from(pos.y) + bounds[4] + 0.5,
            f64::from(pos.z) + bounds[5] + distance,
        ];
        (0..3).all(|axis| target[axis] < moved[axis + 3] && target[axis + 3] > moved[axis])
    }

    // ---- interacting ----

    /// `startOnReachedTargetInteraction`: choose the interaction state and begin.
    fn start_on_reached_target_interaction(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) {
        let Some(target) = self.target else {
            return;
        };
        let picking = Self::is_picking_up(cx);
        let hand = copper_golem::main_hand(cx.mob.mob());
        let (has_item, fits) = block_entity::with_live(cx.mob.world, target.pos, |_world, live| {
            let Some(storage) = live.storage() else {
                return (false, false);
            };
            let has_item = (0..storage.size()).any(|slot| !storage.get(slot).is_empty());
            let fits = container_accepts(&storage, &hand);
            (has_item, fits)
        })
        .unwrap_or((false, false));
        self.interaction_state = Some(if picking {
            if has_item {
                ContainerInteractionState::PickupItem
            } else {
                ContainerInteractionState::PickupNoItem
            }
        } else if fits {
            ContainerInteractionState::PlaceItem
        } else {
            ContainerInteractionState::PlaceNoItem
        });
        self.state = TransportItemState::Interacting;
        self.ticks_since_reaching_target = 0;
        let _ = memories;
    }

    /// `onReachedTarget`.
    fn interact_step(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, time: i64) {
        let Some(target) = self.target else {
            return;
        };
        if !Self::is_within_target_distance(
            CLOSE_ENOUGH_TO_CONTINUE_INTERACTING_WITH_TARGET,
            target.pos,
            cx.mob.base().pos,
            cx,
        ) {
            self.on_start_travelling(cx);
            return;
        }
        self.ticks_since_reaching_target += 1;
        // Look at the chest and stop in place.
        memories.set(
            MemoryId::LookTarget,
            MemoryValue::Look(PositionTracker::Block(target.pos)),
        );
        Self::stop_in_place(cx);
        let ticks = self.ticks_since_reaching_target;
        if let Some(interaction) = self.interaction_state {
            Self::on_target_interaction(cx, target, interaction, ticks);
        }
        if ticks >= TARGET_INTERACTION_TIME {
            self.do_reached_target_interaction(cx, memories, target.pos);
            self.on_start_travelling(cx);
            let _ = time;
        }
    }

    /// The per-tick interaction of the reached chest: open and set the state at tick 1, the
    /// sound at 9, the close at 60.
    fn on_target_interaction(
        cx: &mut AiCx<'_, '_>,
        target: TransportTarget,
        interaction: ContainerInteractionState,
        ticks: i32,
    ) {
        let (golem_state, sound) = match interaction {
            ContainerInteractionState::PickupItem => (
                CopperGolemState::GettingItem,
                Some("minecraft:entity.copper_golem.item_get"),
            ),
            ContainerInteractionState::PickupNoItem => (
                CopperGolemState::GettingNoItem,
                Some("minecraft:entity.copper_golem.no_item_get"),
            ),
            ContainerInteractionState::PlaceItem => (
                CopperGolemState::DroppingItem,
                Some("minecraft:entity.copper_golem.item_drop"),
            ),
            ContainerInteractionState::PlaceNoItem => (
                CopperGolemState::DroppingNoItem,
                Some("minecraft:entity.copper_golem.no_item_no_drop"),
            ),
        };
        if ticks == 1 {
            for pos in chest_halves(cx.mob.world.as_dyn(), target.pos) {
                openers::start_open(
                    cx.mob.world,
                    pos,
                    copper_golem::CONTAINER_INTERACTION_RANGE,
                    Some(crate::entity::EntityRef::Stored(cx.mob.id)),
                );
            }
            copper_golem::set_opened_chest_pos(cx.mob, target.pos);
            copper_golem::set_state(cx.mob, golem_state);
        }
        if ticks == 9
            && let Some(sound) = sound.and_then(crate::entity::mob::sounds::sound_id)
        {
            cx.mob.sound(sound, 1.0, 1.0);
        }
        if ticks == TARGET_INTERACTION_TIME {
            for pos in chest_halves(cx.mob.world.as_dyn(), target.pos) {
                openers::stop_open(
                    cx.mob.world,
                    pos,
                    Some(crate::entity::EntityRef::Stored(cx.mob.id)),
                );
            }
            copper_golem::clear_opened_chest_pos(cx.mob);
        }
    }

    /// `doReachedTargetInteraction`: the transfer, then the trip bookkeeping.
    fn do_reached_target_interaction(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        pos: BlockPos,
    ) {
        if Self::is_picking_up(cx) {
            let picked = block_entity::with_live(cx.mob.world, pos, |_world, live| {
                let Some(mut storage) = live.storage() else {
                    return ItemStack::EMPTY;
                };
                if !(0..storage.size()).any(|slot| !storage.get(slot).is_empty()) {
                    return ItemStack::EMPTY;
                }
                pickup_item_from_container(&mut storage)
            })
            .unwrap_or(ItemStack::EMPTY);
            if picked.is_empty() {
                self.stop_targeting_current_target(cx, memories);
            } else {
                copper_golem::set_main_hand(cx.mob, picked);
                cx.mob.mob_mut().mob.drop_chances.set(
                    plank_items::components::equippable::EquipmentSlot::Mainhand,
                    2.0,
                );
                self.clear_memories_after_matching_target_found(cx, memories);
            }
        } else {
            let hand = copper_golem::main_hand(cx.mob.mob());
            // `matchesLeavingItemsRequirement` is checked again at the transfer: a chest that
            // changed while the golem walked to it (another item, no matching slot) is
            // refused, as `putDownItem` is not called.
            let accepted = block_entity::with_live(cx.mob.world, pos, |_world, live| {
                live.storage()
                    .is_some_and(|storage| container_accepts(&storage, &hand))
            })
            .unwrap_or(false);
            if !accepted {
                self.stop_targeting_current_target(cx, memories);
                return;
            }
            let leftover = block_entity::with_live(cx.mob.world, pos, |_world, live| {
                let Some(mut storage) = live.storage() else {
                    return hand.clone();
                };
                add_items_to_container(&mut storage, hand.clone())
            })
            .unwrap_or(hand);
            copper_golem::set_main_hand(cx.mob, leftover);
            if copper_golem::main_hand(cx.mob.mob()).is_empty() {
                self.clear_memories_after_matching_target_found(cx, memories);
            } else {
                self.stop_targeting_current_target(cx, memories);
            }
        }
    }

    /// `onStartTravelling`: the golem's chest and state back to idle.
    fn on_start_travelling(&mut self, cx: &mut AiCx<'_, '_>) {
        copper_golem::clear_opened_chest_pos(cx.mob);
        copper_golem::set_state(cx.mob, CopperGolemState::Idle);
        self.state = TransportItemState::Travelling;
        self.interaction_state = None;
        self.ticks_since_reaching_target = 0;
    }

    /// `stopTargetingCurrentTarget`.
    fn stop_targeting_current_target(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        self.ticks_since_reaching_target = 0;
        self.target = None;
        cx.nav.stop();
        memories.erase(MemoryId::WalkTarget);
    }

    /// `clearMemoriesAfterMatchingTargetFound`.
    fn clear_memories_after_matching_target_found(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
    ) {
        self.stop_targeting_current_target(cx, memories);
        memories.erase(MemoryId::VisitedBlockPositions);
        memories.erase(MemoryId::UnreachableTransportBlockPositions);
    }

    /// `enterCooldownAfterNoMatchingTargetFound`: the 140-tick cooldown, and both position
    /// memories erased.
    fn enter_cooldown(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories) {
        self.stop_targeting_current_target(cx, memories);
        memories.set(
            MemoryId::TransportItemsCooldownTicks,
            MemoryValue::Int(IDLE_COOLDOWN),
        );
        memories.erase(MemoryId::VisitedBlockPositions);
        memories.erase(MemoryId::UnreachableTransportBlockPositions);
    }

    /// `stopInPlace`: no navigation, no input, no speed, no horizontal motion.
    fn stop_in_place(cx: &mut AiCx<'_, '_>) {
        cx.nav.stop();
        let y = cx.mob.base().motion.y;
        let mob = cx.mob.mob_mut();
        mob.mob.body.xxa = 0.0;
        mob.mob.body.yya = 0.0;
        mob.mob.body.zza = 0.0;
        mob.mob.body.speed = 0.0;
        cx.mob.base_mut().motion = Vec3::new(0.0, y, 0.0);
    }
}

/// `TRANSPORT_ITEM_SOURCE_BLOCK`: any `#minecraft:copper_chests` block.
pub fn is_source(state: u16) -> bool {
    crate::blocks::families::state::in_tag(state, "minecraft:copper_chests")
}

/// `TRANSPORT_ITEM_DESTINATION_BLOCK`: a plain or trapped chest.
pub fn is_destination(state: u16) -> bool {
    matches!(
        plank_data::blocks::block_of_state(state).map(|block| block.name),
        Some("minecraft:chest" | "minecraft:trapped_chest")
    )
}

/// The blocks of the container a golem opens at `pos`: both halves of a double chest, the
/// right one first (`CompoundContainer.startOpen`), else `pos` alone.
fn chest_halves(world: &dyn BlockWorld, pos: BlockPos) -> Vec<BlockPos> {
    match resolve_chest(world, pos, world.state(pos), true) {
        ChestCombine::Double { first, second } => vec![first, second],
        _ => vec![pos],
    }
}

/// Whether the container at `pos` is locked (a `lock` key; vanilla refuses it whatever the
/// key matches).
fn is_locked(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world
        .block_entity(pos)
        .is_some_and(|entity| entity.nbt.contains_key("lock"))
}

/// The dimension key stored in the golem's position memories.
fn dimension_key(cx: &AiCx<'_, '_>) -> String {
    cx.mob.world.context_ref().environment.dimension.to_owned()
}

/// `pickupItemFromContainer`: the first non-empty stack, at most 16, removed.
pub fn pickup_item_from_container(storage: &mut impl Storage) -> ItemStack {
    for slot in 0..storage.size() {
        let Some(stack) = storage.get(slot).stack().cloned() else {
            continue;
        };
        let count = stack.count().min(TRANSPORTED_ITEM_MAX_STACK_SIZE);
        let taken = stack.copy_with_count(count);
        let mut rest = stack;
        rest.shrink(count);
        storage.remove_item(slot, ItemSlot::from_stack(rest));
        return taken;
    }
    ItemStack::EMPTY
}

/// Whether `storage` is empty or already holds `hand`'s item type.
pub fn container_accepts(storage: &impl Storage, hand: &ItemStack) -> bool {
    if hand.is_empty() {
        return false;
    }
    let mut empty = true;
    for slot in 0..storage.size() {
        let item = storage.get(slot);
        if item.is_empty() {
            continue;
        }
        empty = false;
        if item.stack().is_some_and(|stack| stack.is_same_item(hand)) {
            return true;
        }
    }
    empty
}

/// `addItemsToContainer`: the leftover of `stack` after filling the first empty slot or
/// merging into same-item slots.
pub fn add_items_to_container(storage: &mut impl Storage, mut stack: ItemStack) -> ItemStack {
    for slot in 0..storage.size() {
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let current = storage.get(slot).clone();
        if current.is_empty() {
            storage.set(slot, ItemSlot::from_stack(stack.clone()));
            return ItemStack::EMPTY;
        }
        let Some(existing) = current.stack() else {
            continue;
        };
        if !existing.is_same_item_same_components(&stack) {
            continue;
        }
        let max = existing.max_stack_size();
        if existing.count() >= max {
            continue;
        }
        let add = (max - existing.count()).min(stack.count());
        let mut merged = existing.clone();
        merged.grow(add);
        storage.set(slot, ItemSlot::from_stack(merged));
        stack.shrink(add);
    }
    stack
}
