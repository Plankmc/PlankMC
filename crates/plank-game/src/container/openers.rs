//! Opener counting, lid block events, open/close sounds, the barrel's `open` state and the
//! trapped chest's neighbour updates (M9 design D17).
//!
//! Chests, trapped chests, copper chests, barrels and ender chests count their viewers with
//! vanilla's `ContainerOpenersCounter` ([`OpenersCounter`]), kept in the live block-entity store
//! ([`crate::block_entity`]):
//!
//! * [`start_open`] (a player opens the menu): the first opener plays the open sound (barrels
//!   also set `open=true`) and schedules the recheck as a real block tick (`pos`, the block,
//!   [`RECHECK_DELAY`]); then every count change queues the lid `block_event` (1, count) on the
//!   level's block-event queue (chests and ender chests), and a trapped chest whose count
//!   changed sends six-neighbour updates from itself, then from the block below.
//! * [`stop_open`] (the menu closes): Paper's delayed close callback. Nothing is counted; a
//!   block tick (`pos`, the block, [`CLOSE_DELAY`]) is scheduled, which the chunk drops while
//!   the 5-tick recheck is pending, so the close is noticed by the pending recheck (spike S10).
//! * [`tick`] (the scheduled block tick): `recheckOpeners` over the container's users: the
//!   players (not spectators) whose open menu shows it
//!   ([`BlockWorld::container_viewers`]) and the copper golems that opened it, those whose box
//!   touches the block grown by the largest opener range + 4 are the new count. A change plays
//!   the sound (and sets the barrel state); every recheck queues the lid event, also when the
//!   count did not change (spikes S9, S10); a trapped chest updates its neighbours only on a
//!   change; a positive count schedules the next recheck.
//!
//! The rechecks are scheduled ticks, so they stop with `/tick freeze` and are saved in the
//! chunk's `block_ticks`; the lid events wait for the block-event phase.
//!
//! Shulker boxes keep their own simpler count ([`ShulkerLid`]): a lid event on every open and
//! close, the sound on the first open and the last close, no recheck. Their lid moves once
//! that event runs ([`trigger_event`]), with the shulker box's ticker
//! ([`crate::block_entity::shulker`], M9b design D35). Dispensers, droppers and hoppers have
//! no viewers count.
//!
//! Sounds go to the world outbox: the application sends the ones its open and close handlers
//! cause at once (vanilla plays them before `open_screen`).

use plank_types::{BlockPos, Vec3};

use super::{ContainerKind, connected_direction, facing_step, with_open};
use crate::block_entity::{self, Live};
use crate::entity::EntityRef;
use crate::entity::mob::kinds::copper_golem;
use crate::interaction::rules::STANDING_EYE_HEIGHT;
use crate::loot::random::RandomSource;
use crate::world::block_events::block_event;
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, updater};

/// Ticks between two rechecks of the openers (`ContainerOpenersCounter.CHECK_TICK_DELAY`).
pub const RECHECK_DELAY: i32 = 5;
/// The delay of Paper's delayed close callback (`decrementOpeners` schedules a recheck).
pub const CLOSE_DELAY: i32 = 1;
/// The range added to the largest opener interaction range when rechecking.
pub const SEARCH_BUFFER: f64 = 4.0;
/// Ticks a closing shulker box lid needs before it counts as closed (10 steps of 0.1).
pub const SHULKER_CLOSE_TICKS: u64 = 10;
/// Event type of the lid `block_event` (`EVENT_SET_OPEN_COUNT`).
pub const EVENT_SET_OPEN_COUNT: u8 = 1;

/// Half the width of a standing player's box.
const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
const PLAYER_HEIGHT: f64 = 1.8;
/// Open/close sound volume of every container (`0.5`).
const SOUND_VOLUME: f32 = 0.5;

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

/// A shulker box lid's animation (`ShulkerBoxBlockEntity.AnimationStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimationStatus {
    /// Closed (the box conducts redstone and needs room to open).
    #[default]
    Closed,
    /// Opening.
    Opening,
    /// Fully open.
    Opened,
    /// Closing.
    Closing,
}

/// The shulker box's own count and lid animation (`ShulkerBoxBlockEntity`, M9b design D35).
///
/// [`ShulkerLid::start_open`] and [`ShulkerLid::stop_open`] count the viewers; the lid moves
/// only once the lid block event they queue runs ([`ShulkerLid::set_open_count`], at the
/// block-event phase, on the server too), then with the shulker box's ticker
/// ([`ShulkerLid::advance`], [`ShulkerLid::settle`]): 0.1 per tick, in `float` like vanilla.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShulkerLid {
    open_count: i32,
    status: AnimationStatus,
    progress: f32,
    progress_old: f32,
}

impl ShulkerLid {
    /// The current count.
    pub const fn count(&self) -> i32 {
        self.open_count
    }

    /// The animation's status.
    pub const fn status(&self) -> AnimationStatus {
        self.status
    }

    /// The lid's opening, 0 (closed) to 1 (open).
    pub const fn progress(&self) -> f32 {
        self.progress
    }

    /// `startOpen`: the count goes up (from at least 0); the caller queues the lid event.
    pub fn start_open(&mut self) -> OpenerChange {
        let previous = self.open_count.max(0);
        self.open_count = previous + 1;
        OpenerChange {
            previous,
            current: self.open_count,
            opened: self.open_count == 1,
            closed: false,
        }
    }

    /// `stopOpen`: the count goes down; the caller queues the lid event. `now` is not read
    /// (the ticker moves the lid since M9b).
    pub fn stop_open(&mut self, now: i64) -> OpenerChange {
        let _ = now;
        let previous = self.open_count;
        self.open_count -= 1;
        OpenerChange {
            previous,
            current: self.open_count,
            opened: false,
            closed: self.open_count <= 0,
        }
    }

    /// `triggerEvent(1, count)`: the lid event runs: the count is `count`; 0 starts closing,
    /// 1 starts opening (also when fully open, as vanilla's does), any other count leaves the
    /// animation alone.
    pub fn set_open_count(&mut self, count: i32) {
        self.open_count = count;
        match count {
            0 => self.status = AnimationStatus::Closing,
            1 => self.status = AnimationStatus::Opening,
            _ => {}
        }
    }

    /// The first half of `updateAnimation`: the progress moves by 0.1 (opening or closing) or
    /// stays at its end. Returns whether the lid just started to open or to close (vanilla's
    /// neighbour updates).
    #[allow(
        clippy::float_cmp,
        reason = "vanilla compares the old progress with 0 and 1 exactly"
    )]
    pub fn advance(&mut self) -> bool {
        self.progress_old = self.progress;
        match self.status {
            AnimationStatus::Closed => {
                self.progress = 0.0;
                false
            }
            AnimationStatus::Opened => {
                self.progress = 1.0;
                false
            }
            AnimationStatus::Opening => {
                self.progress += 0.1;
                self.progress_old == 0.0
            }
            AnimationStatus::Closing => {
                self.progress -= 0.1;
                self.progress_old == 1.0
            }
        }
    }

    /// The second half of `updateAnimation`: an opening lid at 1 or more is open, a closing
    /// lid at 0 or less is closed. Returns whether it just got there (vanilla's neighbour
    /// updates).
    pub fn settle(&mut self) -> bool {
        match self.status {
            AnimationStatus::Opening if self.progress >= 1.0 => {
                self.status = AnimationStatus::Opened;
                self.progress = 1.0;
                true
            }
            AnimationStatus::Closing if self.progress <= 0.0 => {
                self.status = AnimationStatus::Closed;
                self.progress = 0.0;
                true
            }
            _ => false,
        }
    }

    /// `isClosed` (`AnimationStatus.CLOSED`): the box conducts redstone and needs room to
    /// open. `now` is not read (the ticker moves the lid since M9b; the parameter stays for
    /// M9's callers).
    pub fn is_closed(&self, now: i64) -> bool {
        let _ = now;
        self.status == AnimationStatus::Closed
    }
}

fn centre(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// The open or close sound of a container with its position: chests play it only from the
/// single or the `right` half (between the halves for a double chest), barrels from their
/// front face, the others from the block centre. The pitch (`nextFloat() * 0.1 + 0.9`) comes
/// from the level random, drawn only when the sound plays.
fn play_sound(
    world: &mut dyn BlockWorld,
    kind: ContainerKind,
    pos: BlockPos,
    state: u16,
    open: bool,
) {
    let Some((open_sound, close_sound)) = kind.sounds() else {
        return;
    };
    let mut at = centre(pos);
    if kind.is_chest() {
        match plank_data::blocks::property_of(state, "type") {
            Some("left") => return,
            Some("right") => {
                let Some(direction) = connected_direction(state) else {
                    return;
                };
                let (dx, _, dz) = facing_step(direction);
                at[0] += f64::from(dx) * 0.5;
                at[2] += f64::from(dz) * 0.5;
            }
            _ => {}
        }
    } else if kind == ContainerKind::Barrel {
        let Some(facing) = plank_data::blocks::property_of(state, "facing") else {
            return;
        };
        let (dx, dy, dz) = facing_step(facing);
        at[0] += f64::from(dx) / 2.0;
        at[1] += f64::from(dy) / 2.0;
        at[2] += f64::from(dz) / 2.0;
    }
    let name = if open { open_sound } else { close_sound };
    let Some(sound) = crate::blocks::sign::sound_id(name) else {
        return;
    };
    let pitch = world.context().random.next_float() * 0.1 + 0.9;
    world.context().events.push(WorldEvent::Sound {
        sound,
        source: SoundSource::Blocks,
        pos: at,
        volume: SOUND_VOLUME,
        pitch,
        except: None,
    });
}

/// `onOpen` / `onClose`: the sound, then (barrels) the `open` state with flags 3.
fn on_open_or_close(
    world: &mut dyn BlockWorld,
    kind: ContainerKind,
    pos: BlockPos,
    state: u16,
    open: bool,
) {
    play_sound(world, kind, pos, state, open);
    // Only the barrel shows its opening in the block state.
    if kind != ContainerKind::Barrel {
        return;
    }
    let Some(toggled) = with_open(state, open) else {
        return;
    };
    if toggled != state {
        world.set_block_default(pos, toggled, UpdateFlags::ALL);
    }
}

/// `openerCountChanged`: the lid event of chests and ender chests (every time), and the
/// trapped chest's neighbour updates when the count changed: the six neighbours of the chest,
/// then those of the block below (`TrappedChestBlockEntity.signalOpenCount`).
fn opener_count_changed(
    world: &mut dyn BlockWorld,
    kind: ContainerKind,
    pos: BlockPos,
    change: OpenerChange,
) {
    let state = world.state(pos);
    if kind.is_chest() || kind == ContainerKind::EnderChest {
        block_event(
            world,
            pos,
            state,
            i32::from(EVENT_SET_OPEN_COUNT),
            change.current,
        );
    }
    if kind == ContainerKind::TrappedChest && change.previous != change.current {
        let block = crate::world::block_id(state);
        updater::update_neighbors_at(world, pos, block, None);
        let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
        updater::update_neighbors_at(world, below, block, None);
    }
}

fn openers_mut(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<&mut OpenersCounter> {
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::openers_mut)
}

/// `level.gameEvent(entity, CONTAINER_OPEN/CLOSE, pos)` of the container at `pos`: the
/// opener is the open's source at the block centre; the counted containers' close is
/// posted by the recheck with no source (Paper delays their close callbacks to the
/// recheck, and `recheckOpeners` passes no entity), while a shulker box's close names
/// its user, as its `stopOpen` does.
fn container_event(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    open: bool,
    source: Option<EntityRef>,
) {
    let event = if open {
        GameEvent::CONTAINER_OPEN
    } else {
        GameEvent::CONTAINER_CLOSE
    };
    let context = match source {
        Some(source) => GameEventContext::of(source),
        None => GameEventContext::default(),
    };
    world.post_game_event(event, block_center(pos), &context);
}

fn lid_mut(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<&mut ShulkerLid> {
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::lid_mut)
}

/// `startOpen` of the container at `pos` by a player who is not a spectator, with block
/// interaction range `range` (see the module documentation). `opener` is the entity the
/// open event names when this opener opens it (`incrementOpeners`' entity). Nothing for a
/// block that is not a counted container with its block entity.
pub fn start_open(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    range: f64,
    opener: Option<EntityRef>,
) {
    let state = world.state(pos);
    let Some(kind) = ContainerKind::of_state(state) else {
        return;
    };
    if block_entity::ensure(world, pos).is_none() {
        return;
    }
    if kind == ContainerKind::ShulkerBox {
        let Some(lid) = lid_mut(world, pos) else {
            return;
        };
        let change = lid.start_open();
        block_event(
            world,
            pos,
            state,
            i32::from(EVENT_SET_OPEN_COUNT),
            change.current,
        );
        if change.opened {
            play_sound(world, kind, pos, state, true);
            container_event(world, pos, true, opener);
        }
        return;
    }
    if !kind.counts_openers() {
        return;
    }
    let Some(counter) = openers_mut(world, pos) else {
        return;
    };
    let change = counter.increment(range);
    if change.opened {
        on_open_or_close(world, kind, pos, state, true);
        container_event(world, pos, true, opener);
        let state = world.state(pos);
        schedule_block_tick(world, pos, state, RECHECK_DELAY);
    }
    opener_count_changed(world, kind, pos, change);
}

/// `stopOpen` of the container at `pos` by a counted player: Paper's delayed close for the
/// counted containers; the lid count, its event and the last close's sound for shulker boxes
/// (see the module documentation).
pub fn stop_open(world: &mut dyn BlockWorld, pos: BlockPos, opener: Option<EntityRef>) {
    let state = world.state(pos);
    let Some(kind) = ContainerKind::of_state(state) else {
        return;
    };
    if kind == ContainerKind::ShulkerBox {
        if block_entity::ensure(world, pos).is_none() {
            return;
        }
        let now = world.game_time();
        let Some(lid) = lid_mut(world, pos) else {
            return;
        };
        let change = lid.stop_open(now);
        block_event(
            world,
            pos,
            state,
            i32::from(EVENT_SET_OPEN_COUNT),
            change.current,
        );
        if change.closed {
            play_sound(world, kind, pos, state, false);
            container_event(world, pos, false, opener);
        }
    } else if kind.counts_openers() && world.block_entity(pos).is_some() {
        // Paper delays the counted close callbacks: `decrementOpeners` only schedules
        // the recheck, which posts the close with no entity (see the module docs).
        schedule_block_tick(world, pos, state, CLOSE_DELAY);
    }
}

/// The search box of a recheck: the block grown by `reach` on every side.
fn search_area(pos: BlockPos, reach: f64) -> [f64; 6] {
    [
        f64::from(pos.x) - reach,
        f64::from(pos.y) - reach,
        f64::from(pos.z) - reach,
        f64::from(pos.x) + 1.0 + reach,
        f64::from(pos.y) + 1.0 + reach,
        f64::from(pos.z) + 1.0 + reach,
    ]
}

/// Whether the box of a standing player whose eyes are at `eyes` intersects `area`.
fn touches(eyes: Vec3, area: &[f64; 6]) -> bool {
    let feet = eyes.y - STANDING_EYE_HEIGHT;
    let player = [
        eyes.x - PLAYER_HALF_WIDTH,
        feet,
        eyes.z - PLAYER_HALF_WIDTH,
        eyes.x + PLAYER_HALF_WIDTH,
        feet + PLAYER_HEIGHT,
        eyes.z + PLAYER_HALF_WIDTH,
    ];
    (0..3).all(|axis| player[axis] < area[axis + 3] && area[axis] < player[axis + 3])
}

/// `getEntitiesWithContainerOpen`: the interaction ranges of the container users that have
/// the container at `pos` open and touch the block grown by `reach`: the players whose menu
/// shows it, then the copper golems that opened it (or the other half of its double chest).
fn user_ranges(world: &dyn BlockWorld, pos: BlockPos, reach: f64) -> Vec<f64> {
    let area = search_area(pos, reach);
    let players = world
        .container_viewers()
        .iter()
        .filter(|viewer| viewer.target == pos || viewer.other_half == Some(pos))
        .filter(|viewer| touches(viewer.eyes, &area))
        .map(|viewer| viewer.interaction_range);
    let golems = world.context_ref().entities.entities_in(&area, |entity| {
        copper_golem::has_container_open(world, entity, pos)
    });
    players
        .chain(
            golems
                .iter()
                .map(|_| copper_golem::CONTAINER_INTERACTION_RANGE),
        )
        .collect()
}

/// Whether anybody has the container at `pos` open now (`getEntitiesWithContainerOpen`
/// is not empty).
pub fn in_use(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let reach = world
        .context_ref()
        .block_entities
        .get(pos)
        .and_then(Live::openers)
        .map_or(SEARCH_BUFFER, OpenersCounter::search_range);
    !user_ranges(world, pos, reach).is_empty()
}

/// The block tick of chests, trapped chests, barrels and ender chests: `recheckOpeners` (see
/// the module documentation).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    // The block entity's own state, as vanilla's `recheckOpen` reads it.
    let _ = state;
    let state = world.state(pos);
    let Some(kind) = ContainerKind::of_state(state).filter(|kind| kind.counts_openers()) else {
        return;
    };
    if block_entity::ensure(world, pos).is_none() {
        return;
    }
    let Some(reach) = openers_mut(world, pos).map(|counter| counter.search_range()) else {
        return;
    };
    let ranges = user_ranges(world.as_dyn(), pos, reach);
    let Some(counter) = openers_mut(world, pos) else {
        return;
    };
    let change = counter.recheck(&ranges);
    if change.opened || change.closed {
        on_open_or_close(world, kind, pos, state, change.opened);
        // `recheckOpeners` passes no entity for either transition (and Paper's delayed
        // close callbacks mean the counted close always arrives this way).
        container_event(world, pos, change.opened, None);
    }
    opener_count_changed(world, kind, pos, change);
    if change.current > 0 {
        let state = world.state(pos);
        schedule_block_tick(world, pos, state, RECHECK_DELAY);
    }
}

/// `triggerEvent` of the containers with a lid (chests, ender chests, shulker boxes): with
/// its block entity there, the lid count event ([`EVENT_SET_OPEN_COUNT`]) is sent, any other
/// is not. A shulker box's lid takes the count and starts opening or closing
/// ([`ShulkerLid::set_open_count`], M9b design D35).
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    if b0 != i32::from(EVENT_SET_OPEN_COUNT) || world.block_entity(pos).is_none() {
        return false;
    }
    if ContainerKind::of_state(state) == Some(ContainerKind::ShulkerBox)
        && block_entity::ensure(world, pos).is_some()
        && let Some(lid) = lid_mut(world, pos)
    {
        lid.set_open_count(b1);
    }
    true
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use plank_world::BlockEntity;

    use super::*;
    use crate::blocks::BlockBehaviour;
    use crate::entity::mob::species::Species;
    use crate::entity::{EntityKind, RemovalReason};
    use crate::world::ContainerViewer;
    use crate::world::block_events::BlockEventRecord;
    use crate::world::block_id;
    use crate::world::memory::MemoryWorld;

    fn state(name: &str, props: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(props)
            .unwrap()
    }

    fn kind_id(name: &str) -> u32 {
        plank_data::registry::static_registry("minecraft:block_entity_type")
            .and_then(|r| r.id_of(name))
            .unwrap()
    }

    /// Writes `state` and its block entity without side effects.
    fn place(world: &mut MemoryWorld, pos: BlockPos, state: u16, kind: &str) {
        world.put(pos, state);
        world.put_block_entity(
            pos,
            BlockEntity::new_at(kind_id(kind), pos.x, pos.y, pos.z).unwrap(),
        );
    }

    /// A player standing next to `pos` with its menu on `pos`.
    fn viewer(pos: BlockPos) -> ContainerViewer {
        ContainerViewer {
            entity_id: 7,
            target: pos,
            other_half: None,
            eyes: Vec3::new(
                f64::from(pos.x) + 1.5,
                f64::from(pos.y) + STANDING_EYE_HEIGHT,
                f64::from(pos.z) + 0.5,
            ),
            interaction_range: 4.5,
        }
    }

    /// The sound names pushed to the outbox (cleared).
    fn take_sounds(world: &mut MemoryWorld) -> Vec<&'static str> {
        let registry = plank_data::registry::static_registry("minecraft:sound_event").unwrap();
        let sounds = world
            .context()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, .. } => registry.entry(*sound),
                _ => None,
            })
            .collect();
        world.context().events.drain().for_each(drop);
        sounds
    }

    /// The queued lid events `(pos, b1)` (cleared).
    fn take_lids(world: &mut MemoryWorld) -> Vec<(BlockPos, i32)> {
        let lids = world
            .context()
            .block_events
            .records()
            .iter()
            .map(|r| (r.pos, r.b1))
            .collect();
        world.context().block_events = crate::world::block_events::BlockEvents::new();
        lids
    }

    /// The runner's part of a scheduled tick at `now`: due block ticks of `pos`'s chunk are
    /// polled, then dispatched to [`tick`] when the block is still theirs.
    fn run_due(world: &mut MemoryWorld, pos: BlockPos, now: i64) {
        world.set_game_time(now);
        loop {
            let ticks = &mut world.ticks_mut(pos).unwrap().blocks;
            if ticks.peek().is_none_or(|t| t.trigger_tick > now) {
                break;
            }
            let due = ticks.poll().unwrap();
            let current = world.state(due.pos);
            if block_id(current) == due.kind {
                tick(world, current, due.pos);
            }
        }
    }

    /// The saved block ticks of `pos`'s chunk at the world's game time: `(delay, kind)`.
    fn saved(world: &MemoryWorld, pos: BlockPos) -> Vec<(i32, u32)> {
        world
            .ticks(pos)
            .unwrap()
            .blocks
            .pack(world.game_time())
            .iter()
            .map(|t| (t.delay, t.kind))
            .collect()
    }

    /// GX: the first opener posts `container_open`; a second one posts nothing; the recheck
    /// that finds none left posts `container_close`.
    #[test]
    fn opener_count_posts_container_events() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[]);
        place(&mut world, pos, chest, "minecraft:chest");
        world.listen(pos, 16);
        let events = |world: &mut MemoryWorld| -> Vec<GameEvent> {
            world
                .take_game_events()
                .iter()
                .map(|post| post.event)
                .collect()
        };
        start_open(&mut world, pos, 4.5, None);
        assert_eq!(events(&mut world), [GameEvent::CONTAINER_OPEN]);
        start_open(&mut world, pos, 4.5, None);
        assert!(events(&mut world).is_empty());
        run_due(&mut world, pos, 105);
        assert_eq!(events(&mut world), [GameEvent::CONTAINER_CLOSE]);
    }

    /// The opener rides along on the open: the first opener's `container_open` names the
    /// player (`incrementOpeners` passes the entity). The counted close is only noticed
    /// by the recheck, which posts with no source (Paper delays chest, barrel and ender
    /// chest close callbacks to the recheck, and the recheck passes no entity). A shulker
    /// box's open and close name their container user at once.
    #[test]
    fn container_events_keep_the_opener() {
        use crate::entity::EntityRef;

        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[]);
        place(&mut world, pos, chest, "minecraft:chest");
        world.listen(pos, 16);
        start_open(&mut world, pos, 4.5, Some(EntityRef::Player(7)));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::CONTAINER_OPEN]
        );
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(7)));
        assert_eq!(posts[0].origin, block_center(pos));
        // A second opener posts nothing (the count was already positive).
        start_open(&mut world, pos, 4.5, Some(EntityRef::Player(8)));
        assert!(world.take_game_events().is_empty());
        // The close is noticed at the recheck, with no source (Paper's delayed close).
        world.set_container_viewers(Vec::new());
        stop_open(&mut world, pos, Some(EntityRef::Player(7)));
        run_due(&mut world, pos, 105);
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::CONTAINER_CLOSE]
        );
        assert_eq!(posts[0].context.source, None);

        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let shulker = state("minecraft:shulker_box", &[]);
        place(&mut world, pos, shulker, "minecraft:shulker_box");
        world.listen(pos, 16);
        start_open(&mut world, pos, 4.5, Some(EntityRef::Player(9)));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::CONTAINER_OPEN]
        );
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(9)));
        stop_open(&mut world, pos, Some(EntityRef::Player(9)));
        let posts = world.take_game_events();
        assert_eq!(
            posts.iter().map(|post| post.event).collect::<Vec<_>>(),
            [GameEvent::CONTAINER_CLOSE]
        );
        assert_eq!(posts[0].context.source, Some(EntityRef::Player(9)));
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
        let one = counter.recheck(&[5.0]);
        assert_eq!((one.previous, one.current), (2, 1));
        assert!(!one.closed);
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

    /// The lid moves 0.1 per tick in `float` once its event ran: the neighbour updates come
    /// when it starts to open (tick 1), is open (tick 10), starts to close and is closed (ten
    /// ticks later); a count back to 1 while open re-opens it in one tick (vanilla's
    /// `OPENING` from 1.0).
    #[test]
    fn shulker_lid_closes_after_ten_ticks() {
        let mut lid = ShulkerLid::default();
        assert!(lid.is_closed(0));
        assert!(lid.start_open().opened);
        assert!(lid.is_closed(0), "the event has not run");
        lid.set_open_count(1);
        assert!(!lid.is_closed(0));
        let mut updates = Vec::new();
        for tick in 1..=12 {
            if lid.advance() {
                updates.push(tick);
            }
            if lid.settle() {
                updates.push(tick);
            }
        }
        assert_eq!(updates, [1, 10]);
        assert_eq!(lid.status(), AnimationStatus::Opened);
        assert!(lid.stop_open(0).closed);
        lid.set_open_count(0);
        let mut updates = Vec::new();
        for tick in 1..=12 {
            if lid.advance() {
                updates.push(tick);
            }
            if lid.settle() {
                updates.push(tick);
            }
        }
        assert_eq!(updates, [1, 10]);
        assert!(lid.is_closed(0));
        // Two viewers, one leaves: the count event (1, 1) re-opens the open lid.
        lid.set_open_count(1);
        for _ in 0..10 {
            lid.advance();
            lid.settle();
        }
        lid.set_open_count(2);
        assert_eq!(lid.status(), AnimationStatus::Opened);
        lid.set_open_count(1);
        assert_eq!(lid.status(), AnimationStatus::Opening);
        assert!(!lid.advance());
        assert!(lid.settle());
        assert_eq!(lid.status(), AnimationStatus::Opened);
    }

    #[test]
    fn recheck_is_saved_block_tick() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[("type", "single")]);
        place(&mut world, pos, chest, "minecraft:chest");
        start_open(&mut world, pos, 4.5, None);
        // The open sound from the centre, the lid event on the block-event queue.
        assert!(world.context().events.events().iter().any(|e| matches!(
            e,
            WorldEvent::Sound {
                pos: [1.5, 64.5, 2.5],
                volume: 0.5,
                ..
            }
        )));
        assert_eq!(take_sounds(&mut world), ["minecraft:block.chest.open"]);
        assert_eq!(
            world.context().block_events.records(),
            [BlockEventRecord {
                pos,
                block: block_id(chest),
                b0: 1,
                b1: 1
            }]
        );
        // The recheck is a block tick of the chest, saved with the chunk.
        assert_eq!(saved(&world, pos), [(5, block_id(chest))]);
        assert_eq!(world.context().block_entities.opener_count(pos), 1);
        // A second opener neither sounds nor schedules again.
        start_open(&mut world, pos, 5.0, None);
        assert!(take_sounds(&mut world).is_empty());
        assert_eq!(take_lids(&mut world), [(pos, 1), (pos, 2)]);
        assert_eq!(saved(&world, pos).len(), 1);
    }

    #[test]
    fn every_recheck_queues_the_lid_event() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[]);
        place(&mut world, pos, chest, "minecraft:chest");
        world.set_container_viewers(vec![viewer(pos)]);
        start_open(&mut world, pos, 4.5, None);
        take_sounds(&mut world);
        take_lids(&mut world);
        // G+5: unchanged count: no sound, the lid event again, the next recheck at G+10.
        run_due(&mut world, pos, 104);
        assert!(take_lids(&mut world).is_empty());
        run_due(&mut world, pos, 105);
        assert!(take_sounds(&mut world).is_empty());
        assert_eq!(take_lids(&mut world), [(pos, 1)]);
        assert_eq!(saved(&world, pos), [(5, block_id(chest))]);
        // A viewer too far away (beyond 4.5 + 4 from the block) is not counted.
        let mut far = viewer(pos);
        far.eyes.x += 9.0;
        world.set_container_viewers(vec![far]);
        run_due(&mut world, pos, 110);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.chest.close"]);
        assert_eq!(take_lids(&mut world), [(pos, 0)]);
        assert!(saved(&world, pos).is_empty());
    }

    #[test]
    fn close_noticed_at_next_recheck() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:chest", &[]);
        place(&mut world, pos, chest, "minecraft:chest");
        world.set_container_viewers(vec![viewer(pos)]);
        start_open(&mut world, pos, 4.5, None);
        take_sounds(&mut world);
        take_lids(&mut world);
        // Closed at G+3: Paper's delayed close schedules a 1-tick recheck, which the chunk
        // drops while the 5-tick one is pending; nothing else happens.
        world.set_game_time(103);
        world.set_container_viewers(Vec::new());
        stop_open(&mut world, pos, None);
        assert!(take_sounds(&mut world).is_empty());
        assert!(take_lids(&mut world).is_empty());
        assert_eq!(saved(&world, pos), [(2, block_id(chest))]);
        run_due(&mut world, pos, 104);
        assert!(take_lids(&mut world).is_empty());
        // G+5: the close sound and `1 0`; no further recheck.
        run_due(&mut world, pos, 105);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.chest.close"]);
        assert_eq!(take_lids(&mut world), [(pos, 0)]);
        assert!(saved(&world, pos).is_empty());
        assert_eq!(world.context().block_entities.opener_count(pos), 0);
        // Without a pending recheck, a close is noticed one tick later (a counter whose
        // recheck was lost, e.g. a block tick removed by a command).
        start_open(&mut world, pos, 4.5, None);
        world.ticks_mut(pos).unwrap().blocks.poll();
        take_sounds(&mut world);
        take_lids(&mut world);
        stop_open(&mut world, pos, None);
        assert_eq!(saved(&world, pos), [(1, block_id(chest))]);
        run_due(&mut world, pos, 106);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.chest.close"]);
    }

    #[test]
    fn barrel_sets_open_state_and_has_no_lid_event() {
        let mut world = MemoryWorld::new();
        world.set_game_time(10);
        let pos = BlockPos::new(0, 64, 0);
        let barrel = state("minecraft:barrel", &[("facing", "up"), ("open", "false")]);
        place(&mut world, pos, barrel, "minecraft:barrel");
        start_open(&mut world, pos, 4.5, None);
        assert!(world.context().events.events().iter().any(|e| matches!(
            e,
            WorldEvent::Sound {
                pos: [0.5, 65.0, 0.5],
                ..
            }
        )));
        assert_eq!(take_sounds(&mut world), ["minecraft:block.barrel.open"]);
        assert_eq!(
            plank_data::blocks::property_of(world.state(pos), "open"),
            Some("true")
        );
        assert!(take_lids(&mut world).is_empty());
        // The live entry survives the barrel's own state change.
        assert_eq!(world.context().block_entities.opener_count(pos), 1);
        run_due(&mut world, pos, 15);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.barrel.close"]);
        assert_eq!(
            plank_data::blocks::property_of(world.state(pos), "open"),
            Some("false")
        );
        assert!(take_lids(&mut world).is_empty());
    }

    #[test]
    fn double_chest_halves_count_and_sound_once() {
        let mut world = MemoryWorld::new();
        // Facing north, the right half's partner is to the west.
        let right = BlockPos::new(1, 64, 0);
        let left = BlockPos::new(0, 64, 0);
        let right_state = state("minecraft:chest", &[("facing", "north"), ("type", "right")]);
        let left_state = state("minecraft:chest", &[("facing", "north"), ("type", "left")]);
        place(&mut world, right, right_state, "minecraft:chest");
        place(&mut world, left, left_state, "minecraft:chest");
        start_open(&mut world, right, 4.5, None);
        start_open(&mut world, left, 4.5, None);
        // Only the right half sounds, between both halves.
        assert!(world.context().events.events().iter().any(|e| matches!(
            e,
            WorldEvent::Sound {
                pos: [1.0, 64.5, 0.5],
                ..
            }
        )));
        assert_eq!(take_sounds(&mut world).len(), 1);
        assert_eq!(take_lids(&mut world), [(right, 1), (left, 1)]);
        // A viewer of the double chest counts on both halves.
        let mut both = viewer(right);
        both.other_half = Some(left);
        world.set_container_viewers(vec![both]);
        run_due(&mut world, right, 5);
        assert_eq!(take_lids(&mut world), [(right, 1), (left, 1)]);
        assert_eq!(world.context().block_entities.opener_count(left), 1);
    }

    #[test]
    fn shulker_box_lid_event_then_sound_without_recheck() {
        let mut world = MemoryWorld::new();
        world.set_game_time(20);
        let pos = BlockPos::new(0, 64, 0);
        let shulker = state("minecraft:shulker_box", &[("facing", "up")]);
        place(&mut world, pos, shulker, "minecraft:shulker_box");
        start_open(&mut world, pos, 4.5, None);
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shulker_box.open"]
        );
        assert_eq!(take_lids(&mut world), [(pos, 1)]);
        assert!(saved(&world, pos).is_empty());
        // The count changed; the lid itself waits for its event and the ticker (M9b D35).
        let lid = world.context().block_entities.shulker_lid(pos).copied();
        assert!(lid.is_some_and(|lid| lid.count() == 1 && lid.is_closed(20)));
        assert!(trigger_event(&mut world, shulker, pos, 1, 1));
        let lid = world.context().block_entities.shulker_lid(pos).copied();
        assert_eq!(lid.map(|lid| lid.status()), Some(AnimationStatus::Opening));
        stop_open(&mut world, pos, None);
        assert_eq!(
            take_sounds(&mut world),
            ["minecraft:block.shulker_box.close"]
        );
        assert_eq!(take_lids(&mut world), [(pos, 0)]);
        assert!(trigger_event(&mut world, shulker, pos, 1, 0));
        let lid = world.context().block_entities.shulker_lid(pos).copied();
        assert_eq!(lid.map(|lid| lid.status()), Some(AnimationStatus::Closing));
    }

    #[test]
    fn lid_events_need_the_block_entity() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let chest = state("minecraft:chest", &[]);
        world.put(pos, chest);
        assert!(!trigger_event(&mut world, chest, pos, 1, 1));
        place(&mut world, pos, chest, "minecraft:chest");
        assert!(trigger_event(&mut world, chest, pos, 1, 1));
        assert!(!trigger_event(&mut world, chest, pos, 2, 1));
    }

    /// Records the neighbour updates every block hears.
    #[derive(Debug, Default)]
    struct Heard(Mutex<Vec<(BlockPos, u32)>>);

    impl BlockBehaviour for Heard {
        fn neighbor_changed(
            &self,
            _: &mut dyn BlockWorld,
            _: u16,
            pos: BlockPos,
            source_block: u32,
            _: bool,
        ) {
            self.0.lock().unwrap().push((pos, source_block));
        }
    }

    #[test]
    fn trapped_chest_updates_self_and_below() {
        let heard: &'static Heard = Box::leak(Box::default());
        let mut world = MemoryWorld::with_behaviour(heard);
        world.set_game_time(50);
        let pos = BlockPos::new(4, 64, 4);
        let trapped = state("minecraft:trapped_chest", &[]);
        place(&mut world, pos, trapped, "minecraft:trapped_chest");
        let id = block_id(trapped);
        let at = |x: i32, y: i32, z: i32| (BlockPos::new(pos.x + x, pos.y + y, pos.z + z), id);
        // W E D U N S of the chest, then of the block below.
        let expected = vec![
            at(-1, 0, 0),
            at(1, 0, 0),
            at(0, -1, 0),
            at(0, 1, 0),
            at(0, 0, -1),
            at(0, 0, 1),
            at(-1, -1, 0),
            at(1, -1, 0),
            at(0, -2, 0),
            at(0, 0, 0),
            at(0, -1, -1),
            at(0, -1, 1),
        ];
        world.set_container_viewers(vec![viewer(pos)]);
        start_open(&mut world, pos, 4.5, None);
        assert_eq!(std::mem::take(&mut *heard.0.lock().unwrap()), expected);
        // The recheck that finds the count unchanged updates nobody but sends the lid event.
        take_lids(&mut world);
        run_due(&mut world, pos, 55);
        assert!(heard.0.lock().unwrap().is_empty());
        assert_eq!(take_lids(&mut world), [(pos, 1)]);
        // The close is noticed by the recheck, which sends the updates.
        world.set_container_viewers(Vec::new());
        stop_open(&mut world, pos, None);
        assert!(heard.0.lock().unwrap().is_empty());
        run_due(&mut world, pos, 60);
        assert_eq!(std::mem::take(&mut *heard.0.lock().unwrap()), expected);
    }

    /// A copper golem stored in `world` next to `pos` that has the chest there open, as the
    /// sorting behavior leaves it.
    fn golem_opening(world: &mut MemoryWorld, pos: BlockPos) -> i32 {
        let id = world.add_mob(
            "minecraft:copper_golem",
            Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 1.5,
            ),
        );
        set_opened(world, id, Some(pos));
        id
    }

    fn set_opened(world: &mut MemoryWorld, id: i32, opened: Option<BlockPos>) {
        let Some(entity) = world.context().entities.get_mut(id) else {
            panic!("no golem");
        };
        let EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        let Species::CopperGolem(data) = &mut mob.species else {
            panic!("not a copper golem");
        };
        data.opened_chest_pos = opened;
    }

    #[test]
    fn a_copper_golem_keeps_its_chest_open() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        let pos = BlockPos::new(1, 64, 2);
        let chest = state("minecraft:copper_chest", &[]);
        place(&mut world, pos, chest, "minecraft:chest");
        let golem = golem_opening(&mut world, pos);
        start_open(&mut world, pos, 3.0, Some(EntityRef::Stored(golem)));
        take_sounds(&mut world);
        take_lids(&mut world);
        run_due(&mut world, pos, 105);
        assert!(take_sounds(&mut world).is_empty());
        assert_eq!(take_lids(&mut world), [(pos, 1)]);
        assert_eq!(world.context().block_entities.opener_count(pos), 1);
        // The golem stops (the 60th tick, pushed away): the next recheck closes.
        set_opened(&mut world, golem, None);
        run_due(&mut world, pos, 110);
        assert_eq!(world.context().block_entities.opener_count(pos), 0);
        assert_eq!(take_lids(&mut world), [(pos, 0)]);
        assert!(saved(&world, pos).is_empty());
    }

    #[test]
    fn a_golem_counts_for_both_halves_and_beside_a_player() {
        let mut world = MemoryWorld::new();
        world.set_game_time(100);
        // Facing north, the right half's partner is to the west.
        let right = BlockPos::new(1, 64, 0);
        let left = BlockPos::new(0, 64, 0);
        for (pos, half) in [(right, "right"), (left, "left")] {
            let chest = state(
                "minecraft:trapped_chest",
                &[("facing", "north"), ("type", half)],
            );
            place(&mut world, pos, chest, "minecraft:trapped_chest");
        }
        let golem = golem_opening(&mut world, left);
        for pos in [right, left] {
            start_open(&mut world, pos, 3.0, Some(EntityRef::Stored(golem)));
        }
        world.set_container_viewers(vec![ContainerViewer {
            other_half: Some(left),
            ..viewer(right)
        }]);
        for pos in [right, left] {
            start_open(&mut world, pos, 4.5, None);
        }
        run_due(&mut world, right, 105);
        for pos in [right, left] {
            assert_eq!(world.context().block_entities.opener_count(pos), 2);
        }
        // The golem leaves the level (unloaded or removed): only the player remains.
        world
            .context()
            .entities
            .remove(golem, RemovalReason::Discarded);
        run_due(&mut world, right, 110);
        for pos in [right, left] {
            assert_eq!(world.context().block_entities.opener_count(pos), 1);
        }
    }
    #[test]
    fn barrel_state_is_written_only_when_the_open_value_changes() {
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let closed = state("minecraft:barrel", &[("facing", "up"), ("open", "false")]);
        let opened = state("minecraft:barrel", &[("facing", "up"), ("open", "true")]);
        place(&mut world, pos, closed, "minecraft:barrel");
        // The given state is already open: sound only, the block is left alone.
        on_open_or_close(&mut world, ContainerKind::Barrel, pos, opened, true);
        assert_eq!(world.state(pos), closed);
        assert_eq!(take_sounds(&mut world), ["minecraft:block.barrel.open"]);
        on_open_or_close(&mut world, ContainerKind::Barrel, pos, closed, true);
        assert_eq!(world.state(pos), opened);
    }
}
