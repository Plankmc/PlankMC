//! `InteractWithDoor` (M11c1 PG): a brain mob walking a path opens the
//! `#mob_interactable_doors` doors on its previous and next nodes and closes the ones it opened
//! or passed once it is more than one node past them.
//!
//! The doors to close live in the behavior and are mirrored into the `doors_to_close` memory
//! (which `SleepInBed` closes from); the path is the navigation's (the `path` memory says one
//! is being walked). A
//! door's open or close (`DoorBlock.setOpen`) writes the state with flags 10 and plays the
//! door's sound with the level random's pitch; the game event is not sent. Each check draws the
//! pitch only. Paper's
//! `EntityInteractEvent` (`entity.interact`) comes before each opening; a cancel ends the check.

use plank_types::BlockPos;

use crate::entity::ai::AiCx;
use crate::entity::ai::brain::behavior::{BehaviorNode, OneShotKind};
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue};
use crate::entity::ai::path::path::PathNode;
use crate::entity::{EntityKind, EntityRef};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::flags::UpdateFlags;

/// `COOLDOWN_BEFORE_RERUNNING_IN_SAME_NODE`.
const COOLDOWN: i32 = 20;
/// `SKIP_CLOSING_DOOR_IF_FURTHER_AWAY_THAN`.
const SKIP_CLOSING_FURTHER_THAN: f64 = 3.0;
/// `MAX_DISTANCE_TO_HOLD_DOOR_OPEN_FOR_OTHER_MOBS`.
const HOLD_OPEN_DISTANCE: f64 = 2.0;

/// `InteractWithDoor.create()` (a one-shot with its node and cooldown state, see the module
/// documentation).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InteractWithDoor {
    /// `lastCheckedNode`.
    pub last_checked: Option<BlockPos>,
    /// `remainingCooldown`.
    pub remaining_cooldown: i32,
    /// The doors to close (`doors_to_close`).
    pub doors: Vec<BlockPos>,
}

fn node_pos(node: &PathNode) -> BlockPos {
    BlockPos::new(node.x, node.y, node.z)
}

/// `state.is(BlockTags.MOB_INTERACTABLE_DOORS, s -> s.getBlock() instanceof DoorBlock)`.
pub fn is_mob_interactable_door(state: u16) -> bool {
    crate::entity::ai::brain::sensors::hoglin::block_in_tag(
        state,
        "minecraft:mob_interactable_doors",
    ) && plank_data::physics::block_of_state(state)
        .is_some_and(|p| matches!(p.class, "DoorBlock" | "WeatheringCopperDoorBlock"))
}

/// `DoorBlock.setOpen(entity, level, state, pos, open)`: nothing when it already is.
pub fn set_door_open(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, open: bool) {
    use crate::blocks::families::state::{get_bool, with_bool};
    if get_bool(state, "open") == open {
        return;
    }
    world.set_block_default(pos, with_bool(state, "open", open), UpdateFlags(10));
    let pitch = world.context().random.next_float() * 0.1 + 0.9;
    let sound = crate::redstone::openable::toggle_sound(state, open);
    crate::redstone::interact::play_sound(
        world,
        pos,
        &sound,
        SoundSource::Blocks,
        1.0,
        pitch,
        None,
    );
}

fn is_open(state: u16) -> bool {
    crate::blocks::families::state::get_bool(state, "open")
}

impl InteractWithDoor {
    /// The memories its accessors read.
    pub const REQUIRED: &'static [MemoryId] = &[
        MemoryId::Path,
        MemoryId::DoorsToClose,
        MemoryId::NearestLivingEntities,
    ];

    /// The node.
    pub fn node() -> BehaviorNode {
        BehaviorNode::OneShot(OneShotKind::InteractWithDoor(Self::default()))
    }

    /// The one-shot's trigger: whether it ran.
    pub fn trigger(&mut self, cx: &mut AiCx<'_, '_>, memories: &mut Memories, _: i64) -> bool {
        if !memories.has(MemoryId::Path) {
            return false;
        }
        let Some(path) = cx.nav.path() else {
            return false;
        };
        if path.not_started() || path.is_done() {
            return false;
        }
        let (Some(from), Some(to)) = (path.previous_node(), path.next_node()) else {
            return false;
        };
        let (from, to) = (node_pos(from), node_pos(to));
        if self.last_checked == Some(to) {
            self.remaining_cooldown = COOLDOWN;
        } else {
            self.remaining_cooldown -= 1;
            if self.remaining_cooldown > 0 {
                return false;
            }
        }
        self.last_checked = Some(to);
        let from_state = cx.mob.world.state(from);
        if is_mob_interactable_door(from_state) {
            if !is_open(from_state) {
                if !may_interact(cx, from, from_state) {
                    return false;
                }
                set_door_open(cx.mob.world, from_state, from, true);
            }
            self.remember(from);
        }
        let to_state = cx.mob.world.state(to);
        if is_mob_interactable_door(to_state) && !is_open(to_state) {
            if !may_interact(cx, to, to_state) {
                return false;
            }
            set_door_open(cx.mob.world, to_state, to, true);
            self.remember(to);
        }
        self.close_doors(cx, memories, from, to);
        true
    }

    /// `closeDoorsThatIHaveOpenedOrPassedThrough`: closes the doors of `doors` that are near,
    /// still open doors and not being walked through by another mob of the same type; every
    /// door leaves the list (the source's iterator removes it), except the from and to nodes'.
    pub fn close_doors_list(
        cx: &mut AiCx<'_, '_>,
        memories: &Memories,
        from: Option<BlockPos>,
        to: Option<BlockPos>,
        doors: &mut Vec<BlockPos>,
    ) {
        let body = cx.mob.base().pos;
        let type_id = cx.mob.type_id();
        let nearby: Vec<EntityRef> = memories.entities(MemoryId::NearestLivingEntities).to_vec();
        doors.retain(|&door| {
            if Some(door) == from || Some(door) == to {
                return true;
            }
            if !closer_to_center(door, body, SKIP_CLOSING_FURTHER_THAN) {
                return false;
            }
            let state = cx.mob.world.state(door);
            if !is_mob_interactable_door(state) || !is_open(state) {
                return false;
            }
            if others_coming_through(cx, &nearby, type_id, door) {
                return true;
            }
            set_door_open(cx.mob.world, state, door, false);
            false
        });
    }

    /// [`InteractWithDoor::close_doors_list`] over the `DOORS_TO_CLOSE` memory (the source's
    /// static call from `SleepInBed.start`): other dimensions' doors are dropped, the rest
    /// checked, and the memory keeps the doors still in use.
    pub fn close_doors_in_memory(
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        from: Option<BlockPos>,
        to: Option<BlockPos>,
    ) {
        let Some(MemoryValue::GlobalPosList(stored)) = memories.get(MemoryId::DoorsToClose) else {
            return;
        };
        let stored = stored.clone();
        let dimension = cx.mob.world.context_ref().environment.dimension.to_owned();
        let mut doors: Vec<BlockPos> = stored
            .into_iter()
            .filter(|(door_dimension, _)| *door_dimension == dimension)
            .map(|(_, pos)| pos)
            .collect();
        Self::close_doors_list(cx, memories, from, to, &mut doors);
        if doors.is_empty() {
            memories.erase(MemoryId::DoorsToClose);
        } else {
            let list = doors
                .into_iter()
                .map(|pos| (dimension.clone(), pos))
                .collect();
            memories.set(MemoryId::DoorsToClose, MemoryValue::GlobalPosList(list));
        }
    }

    fn remember(&mut self, pos: BlockPos) {
        if !self.doors.contains(&pos) {
            self.doors.push(pos);
        }
    }

    /// `closeDoorsThatIHaveOpenedOrPassedThrough` on this behavior's doors, mirrored into the
    /// `DOORS_TO_CLOSE` memory (the source keeps one set there).
    fn close_doors(
        &mut self,
        cx: &mut AiCx<'_, '_>,
        memories: &mut Memories,
        from: BlockPos,
        to: BlockPos,
    ) {
        let mut doors = std::mem::take(&mut self.doors);
        Self::close_doors_list(cx, memories, Some(from), Some(to), &mut doors);
        self.doors = doors;
        let dimension = cx.mob.world.context_ref().environment.dimension.to_owned();
        if self.doors.is_empty() {
            memories.erase(MemoryId::DoorsToClose);
        } else {
            let list = self
                .doors
                .iter()
                .map(|&pos| (dimension.clone(), pos))
                .collect();
            memories.set(MemoryId::DoorsToClose, MemoryValue::GlobalPosList(list));
        }
    }
}

/// Paper's `EntityInteractEvent` before a mob opens a door (`entity.interact`).
fn may_interact(cx: &mut AiCx<'_, '_>, pos: BlockPos, state: u16) -> bool {
    let event = crate::hooks::EntityInteract {
        entity: cx.mob.id,
        pos,
        state,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    !matches!(
        hooks.ask(|hooks| hooks.entity_interact(scope, &event)),
        crate::hooks::Decision::Cancel
    )
}

/// `Vec3i.closerToCenterThan(pos, distance)`.
fn closer_to_center(block: BlockPos, pos: plank_types::Vec3, distance: f64) -> bool {
    let (dx, dy, dz) = (
        f64::from(block.x) + 0.5 - pos.x,
        f64::from(block.y) + 0.5 - pos.y,
        f64::from(block.z) + 0.5 - pos.z,
    );
    dx * dx + dy * dy + dz * dz < distance * distance
}

/// `areOtherMobsComingThroughDoor`: a nearby mob of the same type within 2 blocks of the door
/// whose path goes from or to it.
fn others_coming_through(
    cx: &mut AiCx<'_, '_>,
    nearby: &[EntityRef],
    type_id: i32,
    door: BlockPos,
) -> bool {
    nearby.iter().any(|&entity| {
        let EntityRef::Stored(id) = entity else {
            return false;
        };
        let Some(other) = cx.mob.world.context_ref().entities.get(id) else {
            return false;
        };
        if other.base.type_id != type_id
            || !closer_to_center(door, other.base.pos, HOLD_OPEN_DISTANCE)
        {
            return false;
        }
        let EntityKind::Mob(mob) = &other.kind else {
            return false;
        };
        let Some(ai) = mob.ai.as_deref() else {
            return false;
        };
        if !ai
            .brain
            .as_deref()
            .is_some_and(|b| b.memories.has(MemoryId::Path))
        {
            return false;
        }
        let Some(path) = crate::entity::ai::Navigator::path(&ai.navigation) else {
            return false;
        };
        if path.is_done() {
            return false;
        }
        let Some(previous) = path.previous_node() else {
            return false;
        };
        node_pos(previous) == door || path.next_node().is_some_and(|n| node_pos(n) == door)
    })
}
