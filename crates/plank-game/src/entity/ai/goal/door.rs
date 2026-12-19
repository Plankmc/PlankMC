//! `BreakDoorGoal` (M11a design §5 GL, A5): `DoorInteractGoal`'s door search and the
//! break with Paper's `entity.break_door` hook.

use plank_types::BlockPos;

use super::Flags;
use crate::entity::ai::AiCx;
use crate::entity::mob::MobCtx;
use crate::hooks::{Decision, EntityBreakDoor};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;

/// `BreakDoorGoal.DEFAULT_DOOR_BREAK_TIME`.
const DOOR_BREAK_TIME: i32 = 240;

/// `DoorBlock.isWoodenDoor(level, pos)`: a door a hand can open (every door but iron).
pub(crate) fn is_wooden_door(state: u16) -> bool {
    is_door(state)
        && plank_data::blocks::block_of_state(state)
            .is_some_and(|b| b.name != "minecraft:iron_door")
}

/// Whether `state` is a `DoorBlock`.
fn is_door(state: u16) -> bool {
    plank_data::physics::block_of_state(state)
        .is_some_and(|physics| matches!(physics.class, "DoorBlock" | "WeatheringCopperDoorBlock"))
}

/// `BreakDoorGoal`: a zombie breaks the wooden door in its way (240 ticks) on the allowed
/// difficulties.
#[derive(Debug, Clone, PartialEq)]
pub struct BreakDoorGoal {
    /// The allowed difficulty ids, as a bit set (`1 << id`; Paper's
    /// `door-breaking-difficulty`, hard for zombies).
    pub difficulties: u8,
    /// `doorPos`.
    pub door_pos: BlockPos,
    /// `hasDoor`.
    pub has_door: bool,
    /// `passed`.
    pub passed: bool,
    /// `doorOpenDirX`, `doorOpenDirZ`.
    pub door_open_dir: (f32, f32),
    /// `breakTime`.
    pub break_time: i32,
    /// `lastBreakProgress`.
    pub last_break_progress: i32,
}

impl Default for BreakDoorGoal {
    fn default() -> Self {
        Self::new(1 << 3)
    }
}

impl BreakDoorGoal {
    /// `new BreakDoorGoal(mob, validDifficulties)`: the difficulty ids allowed, as a bit set.
    pub fn new(difficulties: u8) -> Self {
        Self {
            difficulties,
            door_pos: BlockPos::new(0, 0, 0),
            has_door: false,
            passed: false,
            door_open_dir: (0.0, 0.0),
            break_time: 0,
            last_break_progress: -1,
        }
    }

    /// The goal's flags.
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        "BreakDoorGoal"
    }

    fn valid_difficulty(&self, mob: &MobCtx<'_>) -> bool {
        u32::try_from(mob.environment().difficulty)
            .ok()
            .and_then(|id| 1_u8.checked_shl(id))
            .is_some_and(|bit| self.difficulties & bit != 0)
    }

    /// `isOpen`: the door's `open` property; a door that is gone clears `hasDoor`.
    fn is_open(&mut self, mob: &MobCtx<'_>) -> bool {
        if !self.has_door {
            return false;
        }
        let state = mob.world.state(self.door_pos);
        if !is_door(state) {
            self.has_door = false;
            return false;
        }
        plank_data::blocks::property_of(state, "open") == Some("true")
    }

    /// `DoorInteractGoal.canUse`: a ground navigation, a horizontal collision, and a wooden
    /// door one block above one of the next path nodes (up to the next index + 2) within 1.5
    /// blocks, or above the mob.
    fn door_ahead(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !cx.nav.is_ground() || !cx.mob.base().horizontal_collision {
            return false;
        }
        let Some(path) = cx.nav.path() else {
            return false;
        };
        if path.is_done() {
            return false;
        }
        let pos = cx.mob.base().pos;
        let end = (path.next + 2).min(path.nodes.len());
        let nodes: Vec<BlockPos> = path.nodes[..end]
            .iter()
            .map(|node| BlockPos::new(node.x, node.y + 1, node.z))
            .collect();
        for door in nodes {
            self.door_pos = door;
            let (dx, dz) = (f64::from(door.x) - pos.x, f64::from(door.z) - pos.z);
            if dx * dx + dz * dz <= 2.25 {
                self.has_door = is_wooden_door(cx.mob.world.state(door));
                if self.has_door {
                    return true;
                }
            }
        }
        let feet = cx.mob.base().block_pos();
        self.door_pos = BlockPos::new(feet.x, feet.y + 1, feet.z);
        self.has_door = is_wooden_door(cx.mob.world.state(self.door_pos));
        self.has_door
    }

    /// `canUse`: a door ahead, `mob_griefing`, an allowed difficulty, the door closed.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        if !self.door_ahead(cx) {
            return false;
        }
        cx.mob.rules().mob_griefing && self.valid_difficulty(cx.mob) && !self.is_open(cx.mob)
    }

    /// `canContinueToUse`: not broken yet, closed, the door's centre within 2 blocks, an
    /// allowed difficulty.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        let pos = cx.mob.base().pos;
        let centre = (
            f64::from(self.door_pos.x) + 0.5 - pos.x,
            f64::from(self.door_pos.y) + 0.5 - pos.y,
            f64::from(self.door_pos.z) + 0.5 - pos.z,
        );
        let close = centre.0 * centre.0 + centre.1 * centre.1 + centre.2 * centre.2 < 4.0;
        self.break_time <= DOOR_BREAK_TIME
            && !self.is_open(cx.mob)
            && close
            && self.valid_difficulty(cx.mob)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the opening direction remembered, the break time reset.
    pub fn start(&mut self, cx: &mut AiCx<'_, '_>) {
        self.passed = false;
        let pos = cx.mob.base().pos;
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) casts")]
        let dir = (
            (f64::from(self.door_pos.x) + 0.5 - pos.x) as f32,
            (f64::from(self.door_pos.z) + 0.5 - pos.z) as f32,
        );
        self.door_open_dir = dir;
        self.break_time = 0;
    }

    /// `stop`: the crack overlay removed.
    pub fn stop(&mut self, cx: &mut AiCx<'_, '_>) {
        let breaker = cx.mob.id;
        let pos = self.door_pos;
        cx.mob
            .world
            .context()
            .events
            .push(WorldEvent::BlockDestruction {
                breaker,
                pos,
                progress: -1,
            });
    }

    /// `tick`: the passed test; `E.nextInt(20) == 0` plays level event 1019 (the swing has
    /// no outbox event yet); the break time and the crack stage; at 240 the
    /// `entity.break_door` hook (a cancel restarts the goal), then the door is removed with
    /// level events 1021 and 2001 (the old state, Paper's fix).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        let pos = cx.mob.base().pos;
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) casts")]
        let now = (
            (f64::from(self.door_pos.x) + 0.5 - pos.x) as f32,
            (f64::from(self.door_pos.z) + 0.5 - pos.z) as f32,
        );
        if self.door_open_dir.0 * now.0 + self.door_open_dir.1 * now.1 < 0.0 {
            self.passed = true;
        }
        if cx.mob.e().next_int(20) == 0 {
            level_event(cx.mob, 1019, self.door_pos, 0);
        }
        self.break_time += 1;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_precision_loss,
            reason = "vanilla's float math and (int) cast"
        )]
        let progress = (self.break_time as f32 / DOOR_BREAK_TIME as f32 * 10.0) as i32;
        if progress != self.last_break_progress {
            let breaker = cx.mob.id;
            cx.mob
                .world
                .context()
                .events
                .push(WorldEvent::BlockDestruction {
                    breaker,
                    pos: self.door_pos,
                    progress,
                });
            self.last_break_progress = progress;
        }
        if self.break_time == DOOR_BREAK_TIME && self.valid_difficulty(cx.mob) {
            let old = cx.mob.world.state(self.door_pos);
            let replacement = crate::world::fluid_block(old);
            let event = EntityBreakDoor {
                entity: cx.mob.id,
                pos: self.door_pos,
                state: replacement,
            };
            let hooks = cx.mob.hooks();
            let scope = cx.mob.world.context_ref().hook_scope();
            if matches!(
                hooks.ask(|hooks| hooks.entity_break_door(scope, &event)),
                Decision::Cancel
            ) {
                self.start(cx);
                return;
            }
            cx.mob
                .set_block(self.door_pos, replacement, UpdateFlags::ALL);
            level_event(cx.mob, 1021, self.door_pos, 0);
            let silent = cx.mob.base().silent;
            crate::world::destroy_particles_event(cx.mob.world, silent, self.door_pos, old);
        }
    }

    /// `requiresUpdateEveryTick`.
    pub fn requires_update_every_tick(&self) -> bool {
        true
    }
}

/// `level.levelEvent(event, pos, data)` heard around `pos`.
pub(crate) fn level_event(mob: &mut MobCtx<'_>, event: i32, pos: BlockPos, data: i32) {
    mob.world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data,
        global: false,
        except: None,
    });
}

#[cfg(test)]
#[path = "door_tests.rs"]
mod tests;
