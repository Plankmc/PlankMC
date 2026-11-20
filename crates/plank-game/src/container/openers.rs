//! Opener counting, lid block events, open/close sounds and the barrel's `open` state.
//!
//! Chests, trapped chests, copper chests, barrels and ender chests count their viewers with
//! vanilla's `ContainerOpenersCounter` ([`OpenersCounter`]): the first opener plays the open
//! sound (barrels also set `open=true`), the last one to leave the close sound, and every
//! change of the count, as well as every recheck, sends `block_event` (1, count) for the lid
//! of chests and ender chests. While the count is positive a recheck runs every
//! [`RECHECK_DELAY`] ticks: it recounts the players that still have the container open within
//! `max interaction range + 4` blocks (spike S4: the `block_event` repeats every 5 ticks).
//!
//! Shulker boxes keep their own simpler count ([`ShulkerLid`]): a `block_event` on every open
//! and close, the sound on the first open and the last close, no recheck. Dispensers, droppers
//! and hoppers have no viewers count.
//!
//! The domain only computes [`ContainerEffect`]s, in vanilla's order; the application plays
//! the sounds at once (vanilla sends them before `open_screen`), queues the block events in the
//! world outbox and writes the barrel state through the block world.

use plank_types::BlockPos;

use super::{ContainerKind, connected_direction, facing_step};
use crate::loot::random::RandomSource;
use crate::world::{BlockWorld, block_id};

/// Ticks between two rechecks of the openers (`ContainerOpenersCounter.CHECK_TICK_DELAY`).
pub const RECHECK_DELAY: u64 = 5;
/// The range added to the largest opener interaction range when rechecking.
pub const SEARCH_BUFFER: f64 = 4.0;
/// Ticks a closing shulker box lid needs before it counts as closed (10 steps of 0.1).
pub const SHULKER_CLOSE_TICKS: u64 = 10;
/// Event type of the lid `block_event` (`EVENT_SET_OPEN_COUNT`).
pub const EVENT_SET_OPEN_COUNT: u8 = 1;

/// What a change of the viewer count did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OpenerChange {
    /// The count before.
    pub previous: i32,
    /// The count after.
    pub current: i32,
    /// The container went from closed to open (`onOpen`).
    pub opened: bool,
    /// The container went from open to closed (`onClose`).
    pub closed: bool,
}

/// `ContainerOpenersCounter`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct OpenersCounter {
    open_count: i32,
    max_interaction_range: f64,
}

impl OpenersCounter {
    /// The current count.
    pub const fn count(&self) -> i32 {
        self.open_count
    }

    /// `incrementOpeners`: a player with block interaction range `range` opened it. The caller
    /// schedules a recheck when [`OpenerChange::opened`].
    pub fn increment(&mut self, range: f64) -> OpenerChange {
        let previous = self.open_count;
        self.open_count += 1;
        self.max_interaction_range = self.max_interaction_range.max(range);
        OpenerChange {
            previous,
            current: self.open_count,
            opened: previous == 0,
            closed: false,
        }
    }

    /// `decrementOpeners`.
    pub fn decrement(&mut self) -> OpenerChange {
        let previous = self.open_count;
        self.open_count -= 1;
        let closed = self.open_count == 0;
        if closed {
            self.max_interaction_range = 0.0;
        }
        OpenerChange {
            previous,
            current: self.open_count,
            opened: false,
            closed,
        }
    }

    /// The half-size of the box searched by a recheck (`maxInteractionRange + 4`).
    pub fn search_range(&self) -> f64 {
        self.max_interaction_range + SEARCH_BUFFER
    }

    /// `recheckOpeners`: `ranges` are the interaction ranges of the players found with the
    /// container open. The caller schedules the next recheck while the count is positive.
    pub fn recheck(&mut self, ranges: &[f64]) -> OpenerChange {
        self.max_interaction_range = ranges.iter().copied().fold(0.0, f64::max);
        let current = i32::try_from(ranges.len()).unwrap_or(i32::MAX);
        let previous = self.open_count;
        let mut change = OpenerChange {
            previous,
            current,
            opened: false,
            closed: false,
        };
        if previous != current {
            change.opened = current != 0 && previous == 0;
            change.closed = current == 0;
            self.open_count = current;
        }
        change
    }
}

/// The shulker box's own count and lid animation (`ShulkerBoxBlockEntity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShulkerLid {
    open_count: i32,
    /// Game time at which the lid started closing.
    closing_since: Option<i64>,
}

impl ShulkerLid {
    /// The current count.
    pub const fn count(&self) -> i32 {
        self.open_count
    }

    /// `startOpen`.
    pub fn start_open(&mut self) -> OpenerChange {
        let previous = self.open_count.max(0);
        self.open_count = previous + 1;
        self.closing_since = None;
        OpenerChange {
            previous,
            current: self.open_count,
            opened: self.open_count == 1,
            closed: false,
        }
    }

    /// `stopOpen` at game time `now`.
    pub fn stop_open(&mut self, now: i64) -> OpenerChange {
        let previous = self.open_count;
        self.open_count -= 1;
        let closed = self.open_count <= 0;
        if closed {
            self.closing_since = Some(now);
        }
        OpenerChange {
            previous,
            current: self.open_count,
            opened: false,
            closed,
        }
    }

    /// Whether the lid is fully closed at game time `now` (`AnimationStatus.CLOSED`): nobody
    /// has it open and the closing animation (10 ticks) is over.
    pub fn is_closed(&self, now: i64) -> bool {
        self.open_count <= 0
            && self.closing_since.is_none_or(|since| {
                now.saturating_sub(since) >= i64::try_from(SHULKER_CLOSE_TICKS).unwrap_or(0)
            })
    }
}

/// A side effect of a viewer count change, in the order vanilla performs them.
#[derive(Debug, Clone, PartialEq)]
pub enum ContainerEffect {
    /// `level.playSound(null, ...)`: to every player in range, the opener included.
    Sound {
        /// `minecraft:sound_event` name.
        sound: &'static str,
        /// Position.
        pos: [f64; 3],
        /// Volume.
        volume: f32,
        /// Pitch.
        pitch: f32,
    },
    /// `level.blockEvent`: the lid animation.
    BlockEvent {
        /// The block.
        pos: BlockPos,
        /// `minecraft:block` id.
        block: u32,
        /// Event type.
        b0: u8,
        /// Event parameter (the count, clamped to a byte).
        b1: u8,
    },
    /// `BarrelBlockEntity.updateBlockState`: set the barrel's `open` property (flags 3).
    SetOpen {
        /// The barrel.
        pos: BlockPos,
        /// The new value.
        open: bool,
    },
    /// The trapped chest's neighbour updates at the chest and below it (redstone power, M9).
    NeighbourUpdates {
        /// The chest.
        pos: BlockPos,
    },
}

/// Open/close sound volume of every container (`0.5`).
const SOUND_VOLUME: f32 = 0.5;

/// The pitch vanilla draws: `nextFloat() * 0.1 + 0.9`.
fn pitch(random: &mut dyn RandomSource) -> f32 {
    random.next_float() * 0.1 + 0.9
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// The open or close sound of a container, with its position: chests play it only from the
/// single or the `right` half (between the halves for a double chest), barrels from their
/// front face, the others from the block centre.
fn sound(
    kind: ContainerKind,
    pos: BlockPos,
    state: u16,
    open: bool,
    random: &mut dyn RandomSource,
) -> Option<ContainerEffect> {
    let (open_sound, close_sound) = kind.sounds()?;
    let mut at = centre(pos);
    if kind.is_chest() {
        match plank_data::blocks::property_of(state, "type") {
            Some("left") => return None,
            Some("right") => {
                let (dx, _, dz) = facing_step(connected_direction(state)?);
                at[0] += f64::from(dx) * 0.5;
                at[2] += f64::from(dz) * 0.5;
            }
            _ => {}
        }
    } else if kind == ContainerKind::Barrel {
        let (dx, dy, dz) = facing_step(plank_data::blocks::property_of(state, "facing")?);
        at[0] += f64::from(dx) / 2.0;
        at[1] += f64::from(dy) / 2.0;
        at[2] += f64::from(dz) / 2.0;
    }
    Some(ContainerEffect::Sound {
        sound: if open { open_sound } else { close_sound },
        pos: at,
        volume: SOUND_VOLUME,
        pitch: pitch(random),
    })
}

fn lid_event(pos: BlockPos, state: u16, count: i32) -> ContainerEffect {
    ContainerEffect::BlockEvent {
        pos,
        block: block_id(state),
        b0: EVENT_SET_OPEN_COUNT,
        // `blockEvent` takes an int; the packet carries a byte.
        b1: u8::try_from(count.clamp(0, 255)).unwrap_or(0),
    }
}

/// The effects of an [`OpenersCounter`] change of the container `kind` at `pos` (`state`):
/// `onOpen` / `onClose`, then `openerCountChanged` (which a recheck runs even when the count
/// did not change).
pub fn counter_effects(
    kind: ContainerKind,
    pos: BlockPos,
    state: u16,
    change: OpenerChange,
    random: &mut dyn RandomSource,
) -> Vec<ContainerEffect> {
    let mut effects = Vec::new();
    if change.opened || change.closed {
        let open = change.opened;
        effects.extend(sound(kind, pos, state, open, random));
        if kind == ContainerKind::Barrel {
            effects.push(ContainerEffect::SetOpen { pos, open });
        }
    }
    if kind.is_chest() || kind == ContainerKind::EnderChest {
        effects.push(lid_event(pos, state, change.current));
    }
    if kind == ContainerKind::TrappedChest && change.previous != change.current {
        effects.push(ContainerEffect::NeighbourUpdates { pos });
    }
    effects
}

/// The effects of a [`ShulkerLid`] change: the `block_event`, then the sound on the first open
/// or the last close.
pub fn shulker_effects(
    pos: BlockPos,
    state: u16,
    change: OpenerChange,
    random: &mut dyn RandomSource,
) -> Vec<ContainerEffect> {
    let mut effects = vec![lid_event(pos, state, change.current)];
    if change.opened || change.closed {
        effects.extend(sound(
            ContainerKind::ShulkerBox,
            pos,
            state,
            change.opened,
            random,
        ));
    }
    effects
}

/// The block tick of chests, trapped chests, barrels and ender chests: `recheckOpeners` over
/// [`BlockWorld::container_viewers`] (M9 design D17). W0 stub (package C): nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `triggerEvent` of the containers with a lid (chests, ender chests, shulker boxes): the lid
/// count event ([`EVENT_SET_OPEN_COUNT`]) is sent, any other is not.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (world, state, pos, b1);
    b0 == i32::from(EVENT_SET_OPEN_COUNT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::random::LegacyRandom;

    fn state(name: &str, props: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(props)
            .unwrap()
    }

    #[test]
    fn counter_opens_once_and_closes_at_zero() {
        let mut counter = OpenersCounter::default();
        let first = counter.increment(4.5);
        assert!(first.opened);
        let second = counter.increment(5.0);
        assert!(!second.opened);
        assert_eq!(second.current, 2);
        assert!((counter.search_range() - 9.0).abs() < 1e-9);
        assert!(!counter.decrement().closed);
        let last = counter.decrement();
        assert!(last.closed);
        assert_eq!(last.current, 0);
    }

    #[test]
    fn recheck_reports_unchanged_counts_and_closes_when_empty() {
        let mut counter = OpenersCounter::default();
        counter.increment(4.5);
        let same = counter.recheck(&[4.5]);
        assert_eq!((same.previous, same.current), (1, 1));
        assert!(!same.opened && !same.closed);
        let gone = counter.recheck(&[]);
        assert!(gone.closed);
        assert_eq!(counter.count(), 0);
    }

    #[test]
    fn chest_effects_sound_then_lid_event() {
        let mut random = LegacyRandom::new(1);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[("type", "single")]);
        let effects = counter_effects(
            ContainerKind::Chest,
            pos,
            chest,
            OpenerChange {
                previous: 0,
                current: 1,
                opened: true,
                closed: false,
            },
            &mut random,
        );
        assert_eq!(effects.len(), 2);
        assert!(matches!(
            effects[0],
            ContainerEffect::Sound {
                sound: "minecraft:block.chest.open",
                pos: [1.5, 64.5, 2.5],
                ..
            }
        ));
        assert_eq!(
            effects[1],
            ContainerEffect::BlockEvent {
                pos,
                block: block_id(chest),
                b0: 1,
                b1: 1
            }
        );
        // The left half of a double chest is silent; the right half sounds between both.
        let left = state("minecraft:chest", &[("type", "left"), ("facing", "north")]);
        let change = OpenerChange {
            previous: 0,
            current: 1,
            opened: true,
            closed: false,
        };
        let effects = counter_effects(ContainerKind::Chest, pos, left, change, &mut random);
        assert_eq!(effects.len(), 1);
        let right = state("minecraft:chest", &[("type", "right"), ("facing", "north")]);
        let effects = counter_effects(ContainerKind::Chest, pos, right, change, &mut random);
        // Facing north, the right half's partner is to the west.
        assert!(matches!(
            effects[0],
            ContainerEffect::Sound {
                pos: [1.0, 64.5, 2.5],
                ..
            }
        ));
    }

    #[test]
    fn barrel_sets_open_state_and_has_no_lid_event() {
        let mut random = LegacyRandom::new(1);
        let pos = BlockPos::new(0, 0, 0);
        let barrel = state("minecraft:barrel", &[("facing", "up")]);
        let effects = counter_effects(
            ContainerKind::Barrel,
            pos,
            barrel,
            OpenerChange {
                previous: 1,
                current: 0,
                opened: false,
                closed: true,
            },
            &mut random,
        );
        assert!(matches!(
            effects[0],
            ContainerEffect::Sound {
                sound: "minecraft:block.barrel.close",
                pos: [0.5, 1.0, 0.5],
                ..
            }
        ));
        assert_eq!(effects[1], ContainerEffect::SetOpen { pos, open: false });
        assert_eq!(effects.len(), 2);
    }

    #[test]
    fn shulker_lid_closes_after_ten_ticks() {
        let mut lid = ShulkerLid::default();
        assert!(lid.is_closed(0));
        assert!(lid.start_open().opened);
        assert!(!lid.is_closed(1));
        assert!(lid.stop_open(5).closed);
        assert!(!lid.is_closed(14));
        assert!(lid.is_closed(15));
    }
}
