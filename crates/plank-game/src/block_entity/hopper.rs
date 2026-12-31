//! Hoppers (M9b design D23, D29; structs and codecs package BE, the tick package HO): the
//! live state (`TransferCooldown` and the game time of the last tick) and the ticker (push,
//! then pull, Paper's cooldown rules).
//!
//! # Keys and types (spike S1)
//!
//! `TransferCooldown` is an Int, −1 for a fresh hopper and for a compound without it; the
//! game time of the hopper's last tick (`tickedGameTime`) is not saved. The five slots
//! (`Items`) belong to the store's container part, whose `setItem` and `removeItem` count no
//! `setChanged` for hoppers.
//!
//! # The ticker (`pushItemsTick` with Paper's "Optimize Hoppers", spike S1)
//!
//! Each tick the cooldown drops by one and the game time is recorded. A hopper whose cooldown
//! is then not positive sets it to 0 and, while its state is `enabled`, moves items:
//!
//! 1. **Push** (unless the hopper is empty): to the container in front ([`insert::receiver_at`]
//!    at `pos + facing`) through the opposite face. When every slot that face exposes is full
//!    ([`insert::is_full`]) the push stops there: no cooldown, retried every tick. Otherwise
//!    slots 0 → 4 offer one item each ([`HOPPER_AMOUNT`]); the first that goes in shrinks its
//!    slot (no `setChanged` of the hopper), the destination is marked changed once more
//!    ([`insert::set_changed`]: two comparator updates per push) and the push succeeds. A push
//!    that found items and moved none waits [`HOPPER_TRANSFER`] ticks ([`COOLDOWN_WHEN_FULL`]).
//! 2. **Pull** (after a successful push, or unless the hopper was full before it): from the
//!    container above ([`insert::source_at`]) through its bottom face, slot by slot in the
//!    face's order: the first takeable item that fits in the hopper is moved (the hopper's
//!    insertion counts its `setChanged`, then the source's slot shrinks and the source counts
//!    one, [`insert::take`]). Each takeable item that does not fit marks its container changed
//!    ([`insert::mark_changed`]: comparators hear a failed pull) and sets the cooldown to
//!    [`HOPPER_TRANSFER`], and the next slot is tried. With no container above, unless the
//!    block above is a full collision block outside `#does_not_block_hoppers`, the item
//!    entities in the suck area (the hopper's top 5/16 and the block above, in query order)
//!    are offered whole: the first whose stack goes in entirely ends the pull (M10 D14).
//! 3. A move sets the cooldown to [`HOPPER_TRANSFER`] and counts the hopper's own `setChanged`.
//!
//! A hopper that receives an item while empty gets its cooldown from the sender
//! ([`HopperLive::receive`], through [`insert::insert_from`]): 8, or 7 when the sender is a
//! hopper that ticked no later than the receiver in this game tick.
//!
//! **The passive pull** ([`entity_inside`], M10 D14 and S5): an item entity's contact pass
//! touching the hopper block, whose box meets the suck area, runs the same move (push, then
//! this item as the pull) when the hopper's cooldown is not running, outside the hopper's
//! own tick: a pull there leaves cooldown 8, which the hopper's next tick counts to 7. A full
//! block above does not stop it. Hopper pickups send no sound and no `take_item_entity`.
//!
//! The Paper and Spigot settings are hard-wired to their defaults (D2): [`HOPPER_TRANSFER`],
//! [`HOPPER_CHECK`], [`HOPPER_AMOUNT`], [`COOLDOWN_WHEN_FULL`]; `hopper.ignore-occluding-blocks`
//! (false) only matters to the container-entity search, which is M10's.
//!
//! **The store and the dirty rule.** The hopper's live entry stays in the store while it ticks
//! (instead of being lent out as `with_live_ticking` does), so a comparator that a move
//! updates reads the hopper's current slots, and the pull's insertion and every `setChanged`
//! are committed when they happen, in Paper's order (destination twice, hopper, source,
//! hopper). The dirty rule is the same: a tick that counted a `setChanged` writes through and
//! leaves the chunk unsaved; a tick that only moved the cooldown writes it through quietly
//! ([`super::quiet_write_through`]), so the saved `TransferCooldown` is always the live one.

use plank_data::shapes::Aabb;
use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::{LiveState, numeric_int};
use crate::blocks::families::state::{get_bool, get_dir, in_static_tag};
use crate::container::block_entity::ContainerContents;
use crate::container::insert::{self, Receiver, ReceiverKind, Sender};
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason, remove_entity};
use crate::world::{BlockWorld, Direction, relative};

/// Number of slots.
pub const SLOTS: usize = 5;
/// `TransferCooldown`.
pub const TRANSFER_COOLDOWN: &str = "TransferCooldown";
/// The cooldown of a fresh hopper and of a compound without the key.
pub const DEFAULT_COOLDOWN: i32 = -1;
/// Spigot `ticks-per.hopper-transfer` (default 8): the cooldown after a move, after Paper's
/// failed push or pull, and the one an empty receiving hopper gets.
pub const HOPPER_TRANSFER: i32 = 8;
/// Spigot `ticks-per.hopper-check` (default 1): a tick that moved nothing sets the cooldown to
/// it only when it is above 1.
pub const HOPPER_CHECK: i32 = 1;
/// Spigot `hopper-amount` (default 1): the items one push or pull moves.
pub const HOPPER_AMOUNT: i32 = 1;
/// Paper `hopper.cooldown-when-full` (default true): a push that found items but moved none,
/// and a pull whose item did not fit, wait [`HOPPER_TRANSFER`] ticks.
pub const COOLDOWN_WHEN_FULL: bool = true;
/// Above this cooldown a receiving hopper keeps its own (`isOnCustomCooldown`).
const CUSTOM_COOLDOWN: i32 = 8;
/// `Hopper.SUCK_AABB` relative to the hopper's block: its top 5/16 and the block above.
pub const SUCK_AREA: Aabb = [0.0, 11.0 / 16.0, 0.0, 1.0, 2.0, 1.0];

/// What a move pulls from (`tryMoveItems`' supplier).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pull {
    /// `suckInItems`: the container above, or the item entities over an open top.
    Above,
    /// `addItem(hopper, item)`: one item entity touching the hopper (the passive pull).
    Item(i32),
}

/// A hopper's own live keys (the store's [`super::LiveState::Hopper`] keeps them beside the
/// five slots).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopperLive {
    /// `TransferCooldown` (vanilla's `cooldownTime`).
    pub cooldown: i32,
    /// The game time of the hopper's last tick (`tickedGameTime`, not saved).
    pub ticked_game_time: i64,
}

impl Default for HopperLive {
    /// A fresh hopper: cooldown −1, never ticked.
    fn default() -> Self {
        Self {
            cooldown: DEFAULT_COOLDOWN,
            ticked_game_time: 0,
        }
    }
}

impl HopperLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`).
    pub fn decode(nbt: &Compound) -> Self {
        Self {
            cooldown: numeric_int(nbt, TRANSFER_COOLDOWN).unwrap_or(DEFAULT_COOLDOWN),
            ticked_game_time: 0,
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`, without `Items`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(TRANSFER_COOLDOWN, Tag::Int(self.cooldown));
    }

    /// `tryMoveInItem`'s hand-off to this hopper, which was empty and just received an item
    /// from `sender`: unless its cooldown is above 8, it becomes [`HOPPER_TRANSFER`], one less
    /// when the sender is a hopper and this one's last tick is not before the sender's (it
    /// already ticked in this game tick).
    pub fn receive(&mut self, sender: Sender) {
        if self.cooldown > CUSTOM_COOLDOWN {
            return;
        }
        let skip = matches!(
            sender,
            Sender::Hopper { ticked_game_time } if self.ticked_game_time >= ticked_game_time
        );
        self.cooldown = HOPPER_TRANSFER - i32::from(skip);
    }
}

/// The ticker of hoppers (see the module documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if super::ensure(world, pos).is_none() {
        return;
    }
    let Some(mut tick) = Tick::start(world, pos) else {
        return;
    };
    let now = world.game_time();
    let ready = tick.keys(world, |keys| {
        keys.cooldown = keys.cooldown.wrapping_sub(1);
        keys.ticked_game_time = now;
        let ready = keys.cooldown <= 0;
        if ready {
            keys.cooldown = 0;
        }
        ready
    });
    if ready == Some(true) {
        let moved = try_move_items(world, &mut tick, Pull::Above);
        if !moved && HOPPER_CHECK > 1 {
            tick.keys(world, |keys| keys.cooldown = HOPPER_CHECK);
        }
    }
    tick.finish(world);
}

/// How full a hopper is before it moves (Paper's `getFullState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fill {
    /// Every slot empty.
    Empty,
    /// Some item, and some slot empty or below its maximum (a locked slot counts here).
    Some,
    /// Every slot a full stack.
    Full,
}

fn fill(contents: &ContainerContents) -> Fill {
    if contents.is_empty() {
        Fill::Empty
    } else if contents.slots().iter().all(|slot| {
        slot.stack()
            .is_some_and(|s| s.count() == s.max_stack_size())
    }) {
        Fill::Full
    } else {
        Fill::Some
    }
}

/// `tryMoveItems` with Paper's fill check; whether anything moved.
fn try_move_items(world: &mut dyn BlockWorld, tick: &mut Tick, pull: Pull) -> bool {
    let state = world.state(tick.pos);
    if !get_bool(state, "enabled") {
        return false;
    }
    let Some(fill) = tick.contents(world).map(fill) else {
        return false;
    };
    let mut changed = false;
    if fill != Fill::Empty {
        changed = eject(world, tick, state);
    }
    if changed || fill != Fill::Full {
        changed |= match pull {
            Pull::Above => suck_in(world, tick),
            Pull::Item(id) => add_item_entity(world, tick, id),
        };
    }
    if changed {
        tick.keys(world, |keys| keys.cooldown = HOPPER_TRANSFER);
        tick.set_changed(world);
    }
    changed
}

/// `ejectItems` with Paper's `hopperPush`; whether an item moved.
fn eject(world: &mut dyn BlockWorld, tick: &mut Tick, state: u16) -> bool {
    let Some(facing) = get_dir(state, "facing") else {
        return false;
    };
    let Some(target) = insert::receiver_at(world, relative(tick.pos, facing)) else {
        return false;
    };
    let face = facing.opposite();
    if insert::is_full(world.as_dyn(), target, face) {
        return false;
    }
    let Some(ticked_game_time) = tick.keys(world, |keys| keys.ticked_game_time) else {
        return false;
    };
    let sender = Sender::Hopper { ticked_game_time };
    let mut found = false;
    for index in 0..SLOTS {
        let ItemSlot::Stack(stack) = tick.slot(world, index) else {
            continue;
        };
        found = true;
        let moving = stack.count().min(HOPPER_AMOUNT);
        let left = insert::insert_from(world, sender, target, face, stack.copy_with_count(moving));
        if left.count() != moving {
            let rest = stack.copy_with_count(stack.count() - moving + left.count());
            tick.set_slot_quietly(world, index, ItemSlot::from_stack(rest));
            insert::set_changed(world, target);
            return true;
        }
    }
    if found && COOLDOWN_WHEN_FULL {
        tick.keys(world, |keys| keys.cooldown = HOPPER_TRANSFER);
    }
    false
}

/// `suckInItems` from the container above with Paper's `hopperPull`; whether an item moved.
fn suck_in(world: &mut dyn BlockWorld, tick: &mut Tick) -> bool {
    let above = relative(tick.pos, Direction::Up);
    let Some(source) = insert::source_at(world, above) else {
        return suck_in_entities(world, tick, above);
    };
    let own = Receiver::Single {
        pos: tick.pos,
        kind: ReceiverKind::Plain,
    };
    for index in insert::exposed_slots(world.as_dyn(), source, Direction::Down) {
        let ItemSlot::Stack(stack) = insert::slot(world.as_dyn(), source, index) else {
            continue;
        };
        if !insert::can_take(world.as_dyn(), source, own, index, &stack, Direction::Down) {
            continue;
        }
        let moving = stack.count().min(HOPPER_AMOUNT);
        // The hopper's own insertion (every slot in order, its `setChanged` committed now);
        // the receiving-hopper cooldown it may set is replaced by the move's below.
        let left = insert::insert_from(
            world,
            Sender::Other,
            own,
            Direction::Down,
            stack.copy_with_count(moving),
        );
        let moved = moving - left.count();
        if moved > 0 {
            tick.committed(world);
            insert::take(world, source, index, moved);
            return true;
        }
        insert::mark_changed(world, source, index);
        if COOLDOWN_WHEN_FULL {
            tick.keys(world, |keys| keys.cooldown = HOPPER_TRANSFER);
        }
    }
    false
}

/// `suckInItems` with no container above: unless the block above is a full collision block
/// outside `#does_not_block_hoppers`, the first alive item entity in the suck area (query
/// order) whose stack goes in entirely ends the pull; partial insertions shrink the item and
/// go on.
fn suck_in_entities(world: &mut dyn BlockWorld, tick: &mut Tick, above: BlockPos) -> bool {
    let state = world.state(above);
    let full = plank_data::physics::state(state).is_some_and(|p| p.full_collision);
    if full && !in_static_tag(state, "minecraft:does_not_block_hoppers") {
        return false;
    }
    let area = suck_area(tick.pos);
    let items = world.context_ref().entities.entities_in(&area, |entity| {
        entity.base.is_alive() && matches!(entity.kind, EntityKind::Item(_))
    });
    items.into_iter().any(|id| add_item_entity(world, tick, id))
}

/// [`SUCK_AREA`] of the hopper at `pos`, in world coordinates.
pub fn suck_area(pos: BlockPos) -> Aabb {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let a = SUCK_AREA;
    [a[0] + x, a[1] + y, a[2] + z, a[3] + x, a[4] + y, a[5] + z]
}

/// `HopperBlockEntity.addItem(hopper, item)`: the item's whole stack offered to the hopper's
/// slots in order; an emptied item is discarded (its `remove_entities` only, no sound and no
/// `take_item_entity`, S5), a partly taken one keeps the rest. Whether it went in entirely.
fn add_item_entity(world: &mut dyn BlockWorld, tick: &mut Tick, id: i32) -> bool {
    let Some(stack) = item_stack(world.as_dyn(), id) else {
        return false;
    };
    let own = Receiver::Single {
        pos: tick.pos,
        kind: ReceiverKind::Plain,
    };
    let left = insert::insert_from(world, Sender::Other, own, Direction::Down, stack);
    tick.committed(world.as_dyn());
    let emptied = left.is_empty();
    if let Some(Entity {
        kind: EntityKind::Item(item),
        ..
    }) = world.context().entities.get_mut(id)
    {
        item.set_stack(left);
    }
    if emptied {
        remove_entity(world, id, RemovalReason::Discarded);
    }
    emptied
}

/// The stack of the alive item entity `id`.
fn item_stack(world: &dyn BlockWorld, id: i32) -> Option<ItemStack> {
    match world.context_ref().entities.get(id)? {
        Entity {
            base,
            kind: EntityKind::Item(item),
        } if base.is_alive() && !item.is_empty() => Some(item.stack().clone()),
        _ => None,
    }
}

/// `HopperBlock.entityInside` then `HopperBlockEntity.entityInside` (the passive pull, M10
/// D14): an item entity with a stack whose box meets the suck area of the hopper at `pos` is
/// pulled through the hopper's move (push first) when its cooldown is not running and it is
/// enabled. Called by the block contact pass during the item's tick.
pub fn entity_inside(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
    let _ = state;
    let EntityRef::Stored(id) = entity else {
        return;
    };
    let Some(Entity {
        base,
        kind: EntityKind::Item(item),
    }) = world.context_ref().entities.get(id)
    else {
        return;
    };
    let (b, a) = (base.bounding_box(), suck_area(pos));
    let meets =
        b[0] < a[3] && b[3] > a[0] && b[1] < a[4] && b[4] > a[1] && b[2] < a[5] && b[5] > a[2];
    if item.is_empty() || !meets || super::ensure(world, pos).is_none() {
        return;
    }
    let Some(mut tick) = Tick::start(world.as_dyn(), pos) else {
        return;
    };
    if tick.keys(world, |keys| keys.cooldown <= 0) == Some(true) {
        try_move_items(world, &mut tick, Pull::Item(id));
    }
    tick.finish(world);
}

/// One hopper tick's access to its live entry, which stays in the store, and what its NBT
/// holds (for the dirty rule).
struct Tick {
    pos: BlockPos,
    /// The live state the NBT was last written from.
    written: LiveState,
}

impl Tick {
    fn start(world: &dyn BlockWorld, pos: BlockPos) -> Option<Self> {
        let live = world.context_ref().block_entities.get(pos)?;
        matches!(live.state, LiveState::Hopper(..)).then(|| Self {
            pos,
            written: live.state.clone(),
        })
    }

    fn state<'w>(&self, world: &'w dyn BlockWorld) -> Option<&'w LiveState> {
        world
            .context_ref()
            .block_entities
            .get(self.pos)
            .map(|live| &live.state)
    }

    /// `f` on the hopper's keys; `None` once the entry is gone.
    fn keys<R>(
        &self,
        world: &mut dyn BlockWorld,
        f: impl FnOnce(&mut HopperLive) -> R,
    ) -> Option<R> {
        match &mut world.context().block_entities.get_mut(self.pos)?.state {
            LiveState::Hopper(_, keys) => Some(f(keys)),
            _ => None,
        }
    }

    fn contents<'w>(&self, world: &'w dyn BlockWorld) -> Option<&'w ContainerContents> {
        match self.state(world)? {
            LiveState::Hopper(container, _) => Some(&container.contents),
            _ => None,
        }
    }

    fn slot(&self, world: &dyn BlockWorld, index: usize) -> ItemSlot {
        self.contents(world)
            .and_then(|contents| contents.slots().get(index).cloned())
            .unwrap_or_default()
    }

    /// `HopperBlockEntity.setItem`: no `setChanged`.
    fn set_slot_quietly(&self, world: &mut dyn BlockWorld, index: usize, slot: ItemSlot) {
        if let Some(LiveState::Hopper(container, _)) = world
            .context()
            .block_entities
            .get_mut(self.pos)
            .map(|live| &mut live.state)
        {
            insert::set_quietly(&mut container.contents, index, slot);
        }
    }

    /// The entry was just committed (written through): remember what the NBT holds.
    fn committed(&mut self, world: &dyn BlockWorld) {
        if let Some(state) = self.state(world) {
            self.written = state.clone();
        }
    }

    /// The hopper's `setChanged`, committed at once: written through (the chunk becomes
    /// unsaved) and heard by the comparators.
    fn set_changed(&mut self, world: &mut dyn BlockWorld) {
        if let Some(LiveState::Hopper(container, _)) = world
            .context()
            .block_entities
            .get_mut(self.pos)
            .map(|live| &mut live.state)
        {
            crate::menu::Storage::set_changed(&mut container.contents);
        }
        super::commit(world, self.pos);
        self.committed(world.as_dyn());
    }

    /// The end of the tick: anything changed since the last write is written through quietly.
    fn finish(self, world: &mut dyn BlockWorld) {
        let Some(state) = self.state(world.as_dyn()) else {
            return;
        };
        let counted =
            matches!(state, LiveState::Hopper(container, _) if container.contents.is_changed());
        if counted {
            super::commit(world, self.pos);
        } else if *state != self.written {
            super::quiet_write_through(world, self.pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_items::ItemStack;
    use plank_types::ChunkPos;

    use super::*;
    use crate::container::insert::testing::{container, stack, summary, sw};
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::updater::UpdateListener;

    const fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn hopper(world: &mut MemoryWorld, pos: BlockPos, facing: &str, contents: &[(i8, ItemStack)]) {
        let state = sw("hopper", &[("facing", facing), ("enabled", "true")]);
        container(world, pos, state, "hopper", contents);
    }

    fn chest(world: &mut MemoryWorld, pos: BlockPos, contents: &[(i8, ItemStack)]) {
        container(
            world,
            pos,
            sw("chest", &[("facing", "south")]),
            "chest",
            contents,
        );
    }

    /// A comparator on a stone block (a diode without support would break when updated).
    fn comparator(world: &mut MemoryWorld, pos: BlockPos, facing: &str) {
        let state = sw(
            "comparator",
            &[
                ("facing", facing),
                ("mode", "compare"),
                ("powered", "false"),
            ],
        );
        world.put(pos, state);
        world.put(relative(pos, Direction::Down), sw("stone", &[]));
    }

    /// Full stacks of `name` in every slot of a container of `size`.
    fn filled(name: &str, count: i32, size: i8) -> Vec<(i8, ItemStack)> {
        (0..size).map(|slot| (slot, stack(name, count))).collect()
    }

    fn keys(world: &mut MemoryWorld, pos: BlockPos) -> HopperLive {
        super::super::ensure(world, pos).unwrap();
        match &world.context_ref().block_entities.get(pos).unwrap().state {
            LiveState::Hopper(_, keys) => keys.clone(),
            _ => panic!("not a hopper"),
        }
    }

    fn cooldown(world: &mut MemoryWorld, pos: BlockPos) -> i32 {
        keys(world, pos).cooldown
    }

    fn set_keys(world: &mut MemoryWorld, pos: BlockPos, cooldown: i32, ticked_game_time: i64) {
        super::super::ensure(world, pos).unwrap();
        if let Some(LiveState::Hopper(_, keys)) = world
            .context()
            .block_entities
            .get_mut(pos)
            .map(|live| &mut live.state)
        {
            *keys = HopperLive {
                cooldown,
                ticked_game_time,
            };
        }
    }

    fn saved_cooldown(world: &MemoryWorld, pos: BlockPos) -> Option<i32> {
        world.block_entity(pos).unwrap().nbt.int(TRANSFER_COOLDOWN)
    }

    fn unsaved(world: &MemoryWorld, pos: BlockPos) -> bool {
        world.chunk(pos.chunk()).unwrap().is_unsaved()
    }

    /// The count of `name` over the container at `pos`.
    fn count(world: &mut MemoryWorld, pos: BlockPos, name: &str) -> i32 {
        summary(world, pos)
            .iter()
            .filter(|(_, item, _)| item == name)
            .map(|(_, _, count)| count)
            .sum()
    }

    fn listen(world: &mut MemoryWorld) {
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
    }

    /// The positions the neighbour updater reported since the last call that are in `watch`.
    fn heard(world: &mut MemoryWorld, watch: &[BlockPos]) -> Vec<BlockPos> {
        world
            .context()
            .updater
            .take_trace()
            .into_iter()
            .filter(|pos| watch.contains(pos))
            .collect()
    }

    /// Runs `ticks` steps, collecting `f` after each.
    fn run<T>(
        world: &mut MemoryWorld,
        ticks: u32,
        mut f: impl FnMut(&mut MemoryWorld) -> T,
    ) -> Vec<T> {
        (0..ticks)
            .map(|_| {
                world.step(1);
                f(world)
            })
            .collect()
    }

    /// Spike S1: a hopper pushes before it pulls in the same tick: H1 hands its item to H2
    /// and takes the next from the source chest at t = 9; a full hopper that pushed one item
    /// pulls in the same tick (it would not otherwise); the comparators hear the destination
    /// twice, then the hopper, the source and the hopper again.
    #[test]
    fn push_then_pull() {
        let mut world = MemoryWorld::new();
        let (source, h1, h2, dest) = (p(2, -59, 4), p(2, -60, 4), p(3, -60, 4), p(4, -60, 4));
        chest(&mut world, source, &[(0, stack("cobblestone", 64))]);
        chest(&mut world, dest, &[]);
        hopper(&mut world, h1, "east", &[]);
        hopper(&mut world, h2, "east", &[]);
        world.step(1);
        assert_eq!(count(&mut world, h1, "cobblestone"), 1);
        assert_eq!(count(&mut world, source, "cobblestone"), 63);
        world.step(8);
        assert_eq!(summary(&mut world, h1), vec![(0, "cobblestone".into(), 1)]);
        assert_eq!(summary(&mut world, h2), vec![(0, "cobblestone".into(), 1)]);
        assert_eq!(count(&mut world, source, "cobblestone"), 62);

        // A full hopper pushes one stone and refills from the chest above in the same tick.
        let (full, above, front) = (p(2, -60, 8), p(2, -59, 8), p(3, -60, 8));
        chest(&mut world, above, &[(0, stack("stone", 10))]);
        chest(&mut world, front, &[]);
        hopper(&mut world, full, "east", &filled("stone", 64, 5));
        world.step(1);
        assert_eq!(count(&mut world, front, "stone"), 1);
        assert_eq!(count(&mut world, above, "stone"), 9);
        assert_eq!(count(&mut world, full, "stone"), 5 * 64);
        assert_eq!(cooldown(&mut world, full), 8);

        // The comparators' order in one push-and-pull tick.
        let mut world = MemoryWorld::new();
        let (hop, dest, source) = (p(0, 64, 0), p(1, 64, 0), p(0, 65, 0));
        let (cmp_dest, cmp_source, cmp_hopper) = (p(1, 64, 1), p(0, 65, -1), p(-1, 64, 0));
        chest(&mut world, dest, &[]);
        chest(&mut world, source, &[(0, stack("stone", 1))]);
        hopper(&mut world, hop, "east", &[(0, stack("dirt", 1))]);
        comparator(&mut world, cmp_dest, "north");
        comparator(&mut world, cmp_source, "south");
        comparator(&mut world, cmp_hopper, "east");
        listen(&mut world);
        world.step(1);
        assert_eq!(
            heard(&mut world, &[cmp_dest, cmp_source, cmp_hopper]),
            [cmp_dest, cmp_dest, cmp_hopper, cmp_source, cmp_hopper]
        );
        assert_eq!(summary(&mut world, dest), vec![(0, "dirt".into(), 1)]);
        assert_eq!(summary(&mut world, hop), vec![(0, "stone".into(), 1)]);
    }

    /// A move sets the cooldown to 8: a hopper under a chest of three dirt pulls at t = 1, 9
    /// and 17 and then finds nothing; a fresh hopper's −1 becomes 0 at its first tick.
    #[test]
    fn cooldown_8_after_move() {
        let mut world = MemoryWorld::new();
        let (hop, source) = (p(0, 64, 0), p(0, 65, 0));
        chest(&mut world, source, &[(0, stack("dirt", 3))]);
        hopper(&mut world, hop, "down", &[]);
        assert_eq!(cooldown(&mut world, hop), -1);
        let cooldowns = run(&mut world, 26, |world| cooldown(world, hop));
        let expected: Vec<i32> = (1..=24).map(|t| 8 - (t - 1) % 8).chain([0, 0]).collect();
        assert_eq!(cooldowns, expected);
        assert_eq!(count(&mut world, hop, "dirt"), 3);
        assert!(summary(&mut world, source).is_empty());

        // A fresh hopper with nothing to do: 0 after its first tick, then nothing changes.
        let idle = p(8, 64, 0);
        hopper(&mut world, idle, "down", &[]);
        world.step(1);
        assert_eq!(cooldown(&mut world, idle), 0);
        assert_eq!(saved_cooldown(&world, idle), Some(0));
    }

    /// The 7/8 hand-off (spike S1 item 3): the receiving hopper reads 7 at the end of the
    /// transfer tick whichever of the two ticks first; the rule itself per sender and state.
    #[test]
    fn receiver_cooldown_7_or_8() {
        let mut world = MemoryWorld::new();
        // Chain A: H1 placed (and ticking) first; chain B: H2 first.
        let (sa, h1a, h2a, da) = (p(2, -59, 4), p(2, -60, 4), p(3, -60, 4), p(4, -60, 4));
        let (sb, h1b, h2b, db) = (p(2, -59, 6), p(2, -60, 6), p(3, -60, 6), p(4, -60, 6));
        chest(&mut world, sa, &[(0, stack("cobblestone", 64))]);
        chest(&mut world, da, &[]);
        hopper(&mut world, h1a, "east", &[]);
        hopper(&mut world, h2a, "east", &[]);
        chest(&mut world, sb, &[(0, stack("cobblestone", 64))]);
        chest(&mut world, db, &[]);
        hopper(&mut world, h2b, "east", &[]);
        hopper(&mut world, h1b, "east", &[]);
        let both = run(&mut world, 24, |world| {
            (cooldown(world, h2a), cooldown(world, h2b))
        });
        let a: Vec<i32> = both.iter().map(|c| c.0).collect();
        let b: Vec<i32> = both.iter().map(|c| c.1).collect();
        assert_eq!(a, b);
        assert_eq!(a[8], 7, "t = 9");
        assert_eq!(a[15], 8, "t = 16: H2 pushed");
        assert_eq!(a[16], 7, "t = 17: received again");

        // The rule.
        let mut world = MemoryWorld::new();
        let target = p(0, 64, 0);
        let receiver = Receiver::Single {
            pos: target,
            kind: ReceiverKind::Plain,
        };
        let give = |world: &mut MemoryWorld, sender| {
            let left =
                insert::insert_from(world, sender, receiver, Direction::Up, stack("dirt", 1));
            assert!(left.is_empty());
        };
        let from_hopper = |t| Sender::Hopper {
            ticked_game_time: t,
        };
        for (sender, ticked, expected) in [
            (from_hopper(10), 10, 7),
            (from_hopper(10), 11, 7),
            (from_hopper(10), 9, 8),
            (Sender::Other, 10, 8),
        ] {
            world.take_block_entity(target);
            hopper(&mut world, target, "down", &[]);
            set_keys(&mut world, target, 0, ticked);
            give(&mut world, sender);
            assert_eq!(
                cooldown(&mut world, target),
                expected,
                "{sender:?} {ticked}"
            );
            assert_eq!(saved_cooldown(&world, target), Some(expected));
        }
        // Not empty before: the cooldown stays; a custom cooldown above 8 stays.
        for (contents, before) in [(vec![(2, stack("stone", 1))], 3), (vec![], 9)] {
            world.take_block_entity(target);
            hopper(&mut world, target, "down", &contents);
            set_keys(&mut world, target, before, 10);
            give(&mut world, from_hopper(10));
            assert_eq!(cooldown(&mut world, target), before);
        }
    }

    /// Paper's `cooldown-when-full` (spike S1 items 6 and 7): a target full on that face is
    /// retried every tick without a cooldown; a target with room where nothing fits makes the
    /// hopper wait 8; a furnace's side refusing cobblestone too.
    #[test]
    fn paper_cooldown_when_full() {
        let mut world = MemoryWorld::new();
        let (h3, full) = (p(6, -60, 8), p(7, -60, 8));
        let (h3b, singles) = (p(10, -60, 8), p(11, -60, 8));
        let (h2s, furnace) = (p(5, -60, 16), p(6, -60, 16));
        chest(&mut world, full, &filled("dirt", 64, 27));
        hopper(&mut world, h3, "east", &[(0, stack("cobblestone", 1))]);
        chest(&mut world, singles, &filled("dirt", 1, 27));
        hopper(&mut world, h3b, "east", &[(0, stack("cobblestone", 1))]);
        container(
            &mut world,
            furnace,
            sw("furnace", &[("facing", "north")]),
            "furnace",
            &[(1, stack("coal", 1))],
        );
        hopper(&mut world, h2s, "east", &[(0, stack("cobblestone", 1))]);
        let seen = run(&mut world, 17, |world| {
            (
                cooldown(world, h3),
                cooldown(world, h3b),
                cooldown(world, h2s),
            )
        });
        let waits: Vec<i32> = (1..=17).map(|t| 8 - (t - 1) % 8).collect();
        assert!(seen.iter().all(|c| c.0 == 0), "{seen:?}");
        assert_eq!(seen.iter().map(|c| c.1).collect::<Vec<_>>(), waits);
        assert_eq!(seen.iter().map(|c| c.2).collect::<Vec<_>>(), waits);
        for hop in [h3, h3b, h2s] {
            assert_eq!(summary(&mut world, hop), vec![(0, "cobblestone".into(), 1)]);
        }
        assert_eq!(summary(&mut world, furnace), vec![(1, "coal".into(), 1)]);
        assert_eq!(saved_cooldown(&world, h3), Some(0));
    }

    /// A pull whose item does not fit marks its container changed each attempt (spike S1 item
    /// 9: the comparator hears it every 8 ticks); a full hopper does not pull and marks
    /// nothing (item 8); a double chest's failed slots mark their own half.
    #[test]
    fn failed_pull_marks_source() {
        let mut world = MemoryWorld::new();
        let (h4, sc4, cmp4) = (p(2, -60, 12), p(2, -59, 12), p(3, -59, 12));
        let (h5, sc5, cmp5) = (p(6, -60, 12), p(6, -59, 12), p(7, -59, 12));
        let singles: Vec<(i8, ItemStack)> = ["dirt", "stone", "sand", "gravel", "granite"]
            .iter()
            .zip(0..)
            .map(|(name, slot)| (slot, stack(name, 1)))
            .collect();
        chest(&mut world, sc4, &[(0, stack("cobblestone", 64))]);
        world.put(p(3, -60, 12), sw("stone", &[]));
        comparator(&mut world, cmp4, "west");
        hopper(&mut world, h4, "down", &filled("stone", 64, 5));
        chest(&mut world, sc5, &[(0, stack("cobblestone", 64))]);
        world.put(p(7, -60, 12), sw("stone", &[]));
        comparator(&mut world, cmp5, "west");
        hopper(&mut world, h5, "down", &singles);
        listen(&mut world);
        let seen = run(&mut world, 25, |world| {
            let heard = heard(world, &[cmp4, cmp5]);
            (cooldown(world, h4), cooldown(world, h5), heard)
        });
        let ticks_heard: Vec<usize> = seen
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.2.is_empty())
            .map(|(i, s)| {
                assert_eq!(s.2, [cmp5], "one update per attempt, from the source only");
                i + 1
            })
            .collect();
        assert_eq!(ticks_heard, [1, 9, 17, 25]);
        assert!(seen.iter().all(|s| s.0 == 0));
        let waits: Vec<i32> = (1..=25).map(|t| 8 - (t - 1) % 8).collect();
        assert_eq!(seen.iter().map(|s| s.1).collect::<Vec<_>>(), waits);
        assert_eq!(count(&mut world, sc5, "cobblestone"), 64);
        assert_eq!(summary(&mut world, h5).len(), 5);

        // A double chest above: each takeable slot that does not fit marks its own half.
        let mut world = MemoryWorld::new();
        let (right, left) = (p(1, 64, 0), p(0, 64, 0));
        let (cmp_right, cmp_left) = (p(2, 64, 0), p(-1, 64, 0));
        container(
            &mut world,
            right,
            sw("chest", &[("facing", "north"), ("type", "right")]),
            "chest",
            &[(0, stack("cobblestone", 1))],
        );
        container(
            &mut world,
            left,
            sw("chest", &[("facing", "north"), ("type", "left")]),
            "chest",
            &[(4, stack("cobblestone", 1))],
        );
        comparator(&mut world, cmp_right, "west");
        comparator(&mut world, cmp_left, "east");
        hopper(&mut world, p(0, 63, 0), "down", &singles);
        listen(&mut world);
        world.step(1);
        assert_eq!(
            heard(&mut world, &[cmp_right, cmp_left]),
            [cmp_right, cmp_left]
        );
        assert_eq!(cooldown(&mut world, p(0, 63, 0)), 8);
    }

    /// Paper's merge rule: a stack merges only while below its maximum, so a slot at 64 is
    /// passed over for the next one, pushing and pulling.
    #[test]
    fn merge_below_max() {
        let mut world = MemoryWorld::new();
        let (hop, dest) = (p(0, 64, 0), p(1, 64, 0));
        chest(&mut world, dest, &[(0, stack("stone", 63))]);
        hopper(&mut world, hop, "east", &[(0, stack("stone", 2))]);
        world.step(1);
        assert_eq!(summary(&mut world, dest), vec![(0, "stone".into(), 64)]);
        world.step(8);
        assert_eq!(
            summary(&mut world, dest),
            vec![(0, "stone".into(), 64), (1, "stone".into(), 1)]
        );
        assert!(summary(&mut world, hop).is_empty());

        // Pulling: the hopper's slot 0 at 63 takes one more, then slot 1 gets the next.
        let (puller, source) = (p(8, 64, 0), p(8, 65, 0));
        chest(&mut world, source, &[(0, stack("dirt", 2))]);
        hopper(&mut world, puller, "down", &[(0, stack("dirt", 63))]);
        world.step(1);
        assert_eq!(summary(&mut world, puller), vec![(0, "dirt".into(), 64)]);
        world.step(8);
        assert_eq!(
            summary(&mut world, puller),
            vec![(0, "dirt".into(), 64), (1, "dirt".into(), 1)]
        );
    }

    /// A double chest is one container of 54 slots (the right half first) for pushes and
    /// pulls; a push marks both halves twice (right, left, right, left), a pull both once.
    #[test]
    fn double_chest_combined() {
        let mut world = MemoryWorld::new();
        let (right, left) = (p(1, 64, 0), p(0, 64, 0));
        let (cmp_right, cmp_left) = (p(2, 64, 0), p(0, 64, 1));
        container(
            &mut world,
            right,
            sw("chest", &[("facing", "north"), ("type", "right")]),
            "chest",
            &[(5, stack("dirt", 2))],
        );
        container(
            &mut world,
            left,
            sw("chest", &[("facing", "north"), ("type", "left")]),
            "chest",
            &[(0, stack("stone", 2))],
        );
        comparator(&mut world, cmp_right, "west");
        comparator(&mut world, cmp_left, "north");
        // A block above the right half does not block the hoppers (`ignoreBlocked`).
        world.put(p(1, 65, 0), sw("stone", &[]));
        let pusher = p(-1, 64, 0);
        hopper(&mut world, pusher, "east", &[(0, stack("granite", 1))]);
        listen(&mut world);
        world.step(1);
        assert_eq!(
            heard(&mut world, &[cmp_right, cmp_left]),
            [cmp_right, cmp_left, cmp_right, cmp_left]
        );
        assert_eq!(
            summary(&mut world, right),
            vec![(0, "granite".into(), 1), (5, "dirt".into(), 2)]
        );

        // A hopper under the left half pulls from the right half's slots first.
        let puller = p(0, 63, 0);
        hopper(&mut world, puller, "down", &[]);
        world.step(1);
        assert_eq!(summary(&mut world, puller), vec![(0, "granite".into(), 1)]);
        assert_eq!(
            heard(&mut world, &[cmp_right, cmp_left]),
            [cmp_right, cmp_left]
        );
        world.step(8);
        assert_eq!(
            summary(&mut world, puller),
            vec![(0, "granite".into(), 1), (1, "dirt".into(), 1)]
        );
        assert_eq!(summary(&mut world, left), vec![(0, "stone".into(), 2)]);
        assert_eq!(
            world
                .block_entity(right)
                .unwrap()
                .nbt
                .list("Items")
                .unwrap()
                .len(),
            1
        );
    }

    /// Furnace and brewing stand faces (D25, spike S1 item 10): the top feeds a furnace's
    /// input (with the slot-0 rule's total) and a stand's reagent, the sides the fuel and the
    /// bottles; the bottom gives up a furnace's result and buckets only, a stand's bottles.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scene per face")]
    fn furnace_and_brewing_faces() {
        let mut world = MemoryWorld::new();
        let furnace_at = |world: &mut MemoryWorld, pos, contents: &[(i8, ItemStack)]| {
            container(
                world,
                pos,
                sw("furnace", &[("facing", "north")]),
                "furnace",
                contents,
            );
        };
        // FUR1: ore from above, coal from the side, nothing out of the bottom yet.
        let fur1 = p(2, 64, 0);
        furnace_at(&mut world, fur1, &[]);
        hopper(
            &mut world,
            p(2, 65, 0),
            "down",
            &[(0, stack("iron_ore", 2))],
        );
        hopper(&mut world, p(1, 64, 0), "east", &[(0, stack("coal", 1))]);
        let below1 = p(2, 63, 0);
        hopper(&mut world, below1, "down", &[]);
        world.step(1);
        assert_eq!(
            summary(&mut world, fur1),
            vec![(0, "iron_ore".into(), 1), (1, "coal".into(), 1)]
        );
        let saved = world.block_entity(fur1).unwrap().nbt.clone();
        assert_eq!(saved.int("cooking_total_time"), Some(200));
        assert!(summary(&mut world, below1).is_empty());
        assert_eq!(cooldown(&mut world, below1), 0);

        // FUR3: the bottom takes the result first, then the bucket; coal stays.
        let fur3 = p(10, 64, 0);
        furnace_at(
            &mut world,
            fur3,
            &[(1, stack("bucket", 1)), (2, stack("iron_ingot", 2))],
        );
        let below3 = p(10, 63, 0);
        hopper(&mut world, below3, "down", &[]);
        let fur4 = p(14, 64, 0);
        furnace_at(&mut world, fur4, &[(1, stack("coal", 3))]);
        let below4 = p(14, 63, 0);
        hopper(&mut world, below4, "down", &[]);
        world.step(1);
        assert_eq!(
            summary(&mut world, below3),
            vec![(0, "iron_ingot".into(), 1)]
        );
        world.step(16);
        assert_eq!(
            summary(&mut world, below3),
            vec![(0, "iron_ingot".into(), 2), (1, "bucket".into(), 1)]
        );
        assert!(summary(&mut world, fur3).is_empty());
        assert!(summary(&mut world, below4).is_empty());
        assert_eq!(
            cooldown(&mut world, below4),
            0,
            "an untakeable item is no failed pull"
        );

        // Brewing stands: the top feeds the reagent only (cobblestone is passed over).
        let stand_at = |world: &mut MemoryWorld, pos, contents: &[(i8, ItemStack)]| {
            container(
                world,
                pos,
                sw("brewing_stand", &[]),
                "brewing_stand",
                contents,
            );
        };
        let b1 = p(2, 64, 8);
        stand_at(&mut world, b1, &[]);
        let top = p(2, 65, 8);
        hopper(
            &mut world,
            top,
            "down",
            &[(0, stack("cobblestone", 1)), (1, stack("nether_wart", 1))],
        );
        // The side: blaze powder to the fuel slot, then a potion to the first bottle slot.
        let b2 = p(6, 64, 8);
        stand_at(&mut world, b2, &[]);
        hopper(
            &mut world,
            p(5, 64, 8),
            "east",
            &[(0, stack("blaze_powder", 1)), (1, stack("potion", 1))],
        );
        // The bottom: the bottles and a glass bottle in the reagent slot, not the wart.
        let b3 = p(10, 64, 8);
        stand_at(
            &mut world,
            b3,
            &[(1, stack("potion", 1)), (3, stack("nether_wart", 1))],
        );
        let below_b3 = p(10, 63, 8);
        hopper(&mut world, below_b3, "down", &[]);
        world.step(1);
        assert_eq!(summary(&mut world, b1), vec![(3, "nether_wart".into(), 1)]);
        assert_eq!(summary(&mut world, top), vec![(0, "cobblestone".into(), 1)]);
        assert_eq!(summary(&mut world, b2), vec![(4, "blaze_powder".into(), 1)]);
        assert_eq!(summary(&mut world, below_b3), vec![(0, "potion".into(), 1)]);
        world.step(8);
        assert!(summary(&mut world, b2).contains(&(0, "potion".into(), 1)));
        assert_eq!(summary(&mut world, b3), vec![(3, "nether_wart".into(), 1)]);
        assert_eq!(cooldown(&mut world, below_b3), 0);
    }

    /// The composter as a hopper's container (D25): pies go in through the top, one layer
    /// each (level event 1500); at level 7 the top is full (no cooldown); the tick to 8 lets
    /// the hopper below take the bone meal, emptying it. Nothing compostable waits 8; a
    /// failed bone meal pull leaves the composter at 8; a side face is full.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one composter per case")]
    fn composter_hopper_in_out() {
        use crate::blocks::composter;
        use crate::container::insert::testing::level_events;

        let mut world = MemoryWorld::new();
        let (c1, top, bottom) = (p(0, 64, 0), p(0, 65, 0), p(0, 63, 0));
        world.put(c1, sw("composter", &[("level", "0")]));
        hopper(&mut world, top, "down", &[(0, stack("pumpkin_pie", 10))]);
        hopper(&mut world, bottom, "down", &[]);
        let levels = run(&mut world, 70, |world| {
            (composter::level(world.state(c1)), cooldown(world, top))
        });
        // A layer at t = 1, 9, … 49 (level 7), then nothing goes in and nothing waits.
        for (t, &(level, wait)) in (1..).zip(&levels) {
            match t {
                1..=48 => assert_eq!(level, (t - 1) / 8 + 1, "t = {t}"),
                49..=68 => {
                    assert_eq!(level, 7, "t = {t}");
                    if t > 56 {
                        assert_eq!(wait, 0, "t = {t}");
                    }
                }
                69 => assert_eq!(level, 0, "t = 69: ready, then emptied by the hopper below"),
                _ => assert_eq!(level, 1, "t = 70: the next pie"),
            }
        }
        assert_eq!(
            summary(&mut world, bottom),
            vec![(0, "bone_meal".into(), 1)]
        );
        assert_eq!(count(&mut world, top, "pumpkin_pie"), 2);
        let events = level_events(&world);
        assert_eq!(events.len(), 8);
        assert!(
            events
                .iter()
                .all(|&(event, pos, data)| (event, pos, data) == (1500, c1, 1))
        );

        // Nothing compostable: the hopper waits 8.
        let (c2, top2) = (p(8, 64, 0), p(8, 65, 0));
        world.put(c2, sw("composter", &[("level", "0")]));
        hopper(&mut world, top2, "down", &[(0, stack("cobblestone", 1))]);
        world.step(1);
        assert_eq!(cooldown(&mut world, top2), 8);
        assert_eq!(composter::level(world.state(c2)), 0);

        // Bone meal that does not fit: the composter stays at 8.
        let (c3, below3) = (p(12, 64, 0), p(12, 63, 0));
        world.put(c3, sw("composter", &[("level", "8")]));
        let singles: Vec<(i8, ItemStack)> = ["dirt", "stone", "sand", "gravel", "granite"]
            .iter()
            .zip(0..)
            .map(|(name, slot)| (slot, stack(name, 1)))
            .collect();
        hopper(&mut world, below3, "down", &singles);
        world.step(1);
        assert_eq!(composter::level(world.state(c3)), 8);
        assert_eq!(cooldown(&mut world, below3), 8);

        // A hopper facing a composter's side: no slot on that face, no cooldown.
        let (c4, side) = (p(16, 64, 0), p(15, 64, 0));
        world.put(c4, sw("composter", &[("level", "0")]));
        hopper(&mut world, side, "east", &[(0, stack("pumpkin_pie", 1))]);
        world.step(3);
        assert_eq!(cooldown(&mut world, side), 0);
        assert_eq!(composter::level(world.state(c4)), 0);
    }

    /// A disabled hopper moves nothing and writes nothing; enabled again, it moves.
    #[test]
    fn disabled_does_nothing() {
        let mut world = MemoryWorld::new();
        let (hop, dest, source) = (p(0, 64, 0), p(1, 64, 0), p(0, 65, 0));
        chest(&mut world, dest, &[]);
        chest(&mut world, source, &[(0, stack("stone", 4))]);
        let disabled = sw("hopper", &[("facing", "east"), ("enabled", "false")]);
        container(
            &mut world,
            hop,
            disabled,
            "hopper",
            &[(0, stack("dirt", 2))],
        );
        world.step(1);
        assert_eq!(cooldown(&mut world, hop), 0);
        world.mark_saved(hop.chunk());
        let nbt = world.block_entity(hop).unwrap().nbt.clone();
        world.step(20);
        assert_eq!(cooldown(&mut world, hop), 0);
        assert_eq!(world.block_entity(hop).unwrap().nbt, nbt);
        assert!(!unsaved(&world, hop));
        assert_eq!(summary(&mut world, hop), vec![(0, "dirt".into(), 2)]);
        assert!(summary(&mut world, dest).is_empty());
        assert_eq!(count(&mut world, source, "stone"), 4);

        // Enabled (by the block state, as `checkPoweredState` writes it): it moves at once.
        let enabled = crate::blocks::families::state::with_bool(disabled, "enabled", true);
        world.set_block_default(hop, enabled, UpdateFlags::CLIENTS);
        world.step(1);
        assert_eq!(summary(&mut world, dest), vec![(0, "dirt".into(), 1)]);
        assert_eq!(count(&mut world, hop, "stone"), 1);
        assert_eq!(cooldown(&mut world, hop), 8);
    }

    /// The saved `TransferCooldown` is always the live one (spike S1 item 5, D23's dirty
    /// rule): moves write through and leave the chunk unsaved, countdown ticks write quietly;
    /// a chain whose entries are decoded again from the NBT mid-way runs on exactly like an
    /// uninterrupted one.
    #[test]
    fn transfer_cooldown_saved() {
        let build = |world: &mut MemoryWorld| {
            chest(world, p(2, -59, 4), &[(0, stack("cobblestone", 64))]);
            chest(world, p(4, -60, 4), &[]);
            hopper(world, p(2, -60, 4), "east", &[]);
            hopper(world, p(3, -60, 4), "east", &[]);
        };
        let (h1, h2, dest) = (p(2, -60, 4), p(3, -60, 4), p(4, -60, 4));
        let observe = |world: &mut MemoryWorld| {
            (
                cooldown(world, h1),
                cooldown(world, h2),
                summary(world, h2),
                summary(world, dest),
            )
        };
        let mut plain = MemoryWorld::new();
        build(&mut plain);
        let expected = run(&mut plain, 40, observe);

        let mut world = MemoryWorld::new();
        build(&mut world);
        let mut seen = Vec::new();
        for t in 1..=40 {
            if t == 13 {
                // Unload the live entries: the next tick decodes them from the NBT.
                world
                    .context()
                    .block_entities
                    .unload_chunk(ChunkPos::new(0, 0));
            }
            if t == 3 {
                world.mark_saved(h1.chunk());
            }
            world.step(1);
            for hop in [h1, h2] {
                let live = cooldown(&mut world, hop);
                assert_eq!(saved_cooldown(&world, hop), Some(live), "t = {t}");
            }
            if (3..=8).contains(&t) {
                assert!(!unsaved(&world, h1), "t = {t}: only cooldowns changed");
            }
            if t == 9 {
                assert!(unsaved(&world, h1), "t = 9: a move");
            }
            seen.push(observe(&mut world));
        }
        assert_eq!(seen, expected);
    }

    /// A dropper's insertion into an empty hopper gives cooldown 8, and the hopper's own tick
    /// in the same game tick makes it 7 (spike S1 item 4); a hopper holding items keeps its
    /// cooldown.
    #[test]
    fn dropper_sets_empty_hopper_cooldown() {
        let mut world = MemoryWorld::new();
        let (dropper, hd, power) = (p(2, -60, 20), p(3, -60, 20), p(1, -60, 20));
        container(
            &mut world,
            dropper,
            sw("dropper", &[("facing", "east"), ("triggered", "false")]),
            "dropper",
            &[(0, stack("cobblestone", 3))],
        );
        hopper(&mut world, hd, "down", &[]);
        world.set_block_default(power, sw("redstone_block", &[]), UpdateFlags::ALL);
        let seen = run(&mut world, 12, |world| cooldown(world, hd));
        assert_eq!(seen, [0, 0, 0, 7, 6, 5, 4, 3, 2, 1, 0, 0]);
        assert_eq!(summary(&mut world, hd), vec![(0, "cobblestone".into(), 1)]);
        assert_eq!(count(&mut world, dropper, "cobblestone"), 2);

        // Not empty: the dropper's item leaves the cooldown alone.
        let busy = p(8, 64, 0);
        hopper(&mut world, busy, "down", &[(0, stack("dirt", 1))]);
        set_keys(&mut world, busy, 5, 0);
        let receiver = insert::receiver_at(&mut world, busy).unwrap();
        let left = insert::insert_into(&mut world, receiver, Direction::West, stack("dirt", 1));
        assert!(left.is_empty());
        assert_eq!(cooldown(&mut world, busy), 5);
    }

    /// Spike S1 in process: chains A and B, H3 (full target), H3b (nothing fits), H4 (full
    /// hopper), H5 (failed pull, its comparator), the furnace hoppers FUR1–FUR3 and the dropper
    /// into HD, built in S1's order and stepped 40 ticks; every per-tick figure the spike
    /// recorded, and the saved cooldowns of its mid-chain save at t = 40. FUR4 (a lava bucket
    /// burning) needs the furnace ticker and is left to the block-entity suite.
    #[test]
    #[allow(clippy::too_many_lines, reason = "the whole S1 scene")]
    fn chain_matches_s1() {
        let mut world = MemoryWorld::new();
        let (sc_a, h1_a, h2_a, dc_a) = (p(2, -59, 4), p(2, -60, 4), p(3, -60, 4), p(4, -60, 4));
        let (sc_b, h1_b, h2_b, dc_b) = (p(2, -59, 6), p(2, -60, 6), p(3, -60, 6), p(4, -60, 6));
        let (h3, full_chest) = (p(6, -60, 8), p(7, -60, 8));
        let (h3b, single_chest) = (p(10, -60, 8), p(11, -60, 8));
        let (h4, sc4, cmp4) = (p(2, -60, 12), p(2, -59, 12), p(3, -59, 12));
        let (h5, sc5, cmp5) = (p(6, -60, 12), p(6, -59, 12), p(7, -59, 12));
        let (fur1, hf_up, cf_up, hf_side, cf_side, hf_down) = (
            p(2, -60, 16),
            p(2, -59, 16),
            p(2, -58, 16),
            p(1, -60, 16),
            p(1, -59, 16),
            p(2, -61, 16),
        );
        let (fur2, hf2_side, hf2_down) = (p(6, -60, 16), p(5, -60, 16), p(6, -61, 16));
        let (fur3, hf3_down) = (p(10, -60, 16), p(10, -61, 16));
        let (dropper, hd, power) = (p(2, -60, 20), p(3, -60, 20), p(1, -60, 20));
        let cobble64 = [(0, stack("cobblestone", 64))];
        let cobble1 = [(0, stack("cobblestone", 1))];
        let singles: Vec<(i8, ItemStack)> = ["dirt", "stone", "sand", "gravel", "granite"]
            .iter()
            .zip(0..)
            .map(|(name, slot)| (slot, stack(name, 1)))
            .collect();
        let furnace = sw("furnace", &[("facing", "north")]);

        chest(&mut world, sc_a, &cobble64);
        chest(&mut world, dc_a, &[]);
        hopper(&mut world, h1_a, "east", &[]);
        hopper(&mut world, h2_a, "east", &[]);
        chest(&mut world, sc_b, &cobble64);
        chest(&mut world, dc_b, &[]);
        hopper(&mut world, h2_b, "east", &[]);
        hopper(&mut world, h1_b, "east", &[]);
        chest(&mut world, full_chest, &filled("dirt", 64, 27));
        hopper(&mut world, h3, "east", &cobble1);
        chest(&mut world, single_chest, &filled("dirt", 1, 27));
        hopper(&mut world, h3b, "east", &cobble1);
        chest(&mut world, sc4, &cobble64);
        world.put(p(3, -60, 12), sw("stone", &[]));
        comparator(&mut world, cmp4, "west");
        hopper(&mut world, h4, "down", &filled("stone", 64, 5));
        chest(&mut world, sc5, &cobble64);
        world.put(p(7, -60, 12), sw("stone", &[]));
        comparator(&mut world, cmp5, "west");
        hopper(&mut world, h5, "down", &singles);
        container(&mut world, fur1, furnace, "furnace", &[]);
        chest(&mut world, cf_up, &[(0, stack("iron_ore", 3))]);
        hopper(&mut world, hf_up, "down", &[]);
        chest(&mut world, cf_side, &[(0, stack("coal", 2))]);
        hopper(&mut world, hf_side, "east", &[]);
        hopper(&mut world, hf_down, "down", &[]);
        container(
            &mut world,
            fur2,
            furnace,
            "furnace",
            &[(1, stack("coal", 1))],
        );
        hopper(&mut world, hf2_side, "east", &cobble1);
        hopper(&mut world, hf2_down, "down", &[]);
        container(
            &mut world,
            fur3,
            furnace,
            "furnace",
            &[(1, stack("bucket", 1))],
        );
        hopper(&mut world, hf3_down, "down", &[]);
        container(
            &mut world,
            dropper,
            sw("dropper", &[("facing", "east"), ("triggered", "false")]),
            "dropper",
            &[(0, stack("cobblestone", 3))],
        );
        hopper(&mut world, hd, "down", &[]);
        listen(&mut world);
        // "dropper powered" at t = 0.
        world.set_block_default(power, sw("redstone_block", &[]), UpdateFlags::ALL);
        heard(&mut world, &[]);

        let every8 = |t: i32| 8 - (t - 1) % 8;
        let mut cmp5_heard = Vec::new();
        for t in 1..=40 {
            world.step(1);
            let heard = heard(&mut world, &[cmp4, cmp5]);
            assert!(!heard.contains(&cmp4), "t = {t}: CMP4");
            if heard.contains(&cmp5) {
                assert_eq!(heard, [cmp5]);
                cmp5_heard.push(t);
            }
            // Chains A and B, tick for tick.
            let h2_expected = match t {
                1..=8 => 0,
                _ if (t - 9) % 8 == 7 => 8,
                _ => 7 - (t - 9) % 8,
            };
            for (sc, h1, h2, dc) in [(sc_a, h1_a, h2_a, dc_a), (sc_b, h1_b, h2_b, dc_b)] {
                assert_eq!(cooldown(&mut world, h1), every8(t), "t = {t} H1");
                assert_eq!(cooldown(&mut world, h2), h2_expected, "t = {t} H2");
                assert_eq!(count(&mut world, h1, "cobblestone"), 1, "t = {t}");
                // Pulls at t = 1, 9, 17, …; deliveries at t = 16, 24, 32, 40.
                let pulls = (t + 7) / 8;
                assert_eq!(64 - count(&mut world, sc, "cobblestone"), pulls, "t = {t}");
                let delivered = if t >= 16 { (t - 8) / 8 } else { 0 };
                assert_eq!(count(&mut world, dc, "cobblestone"), delivered, "t = {t}");
                let holding = i32::from(t >= 9 && (t - 16) % 8 != 0);
                assert_eq!(
                    count(&mut world, h2, "cobblestone"),
                    holding,
                    "t = {t} H2 holds"
                );
            }
            assert_eq!(cooldown(&mut world, h3), 0, "t = {t} H3");
            assert_eq!(cooldown(&mut world, h3b), every8(t), "t = {t} H3b");
            assert_eq!(cooldown(&mut world, h4), 0, "t = {t} H4");
            assert_eq!(cooldown(&mut world, h5), every8(t), "t = {t} H5");
            assert_eq!(
                cooldown(&mut world, hf2_side),
                every8(t),
                "t = {t} FUR2's side"
            );
            let hd_expected = match t {
                1..=3 | 11.. => 0,
                _ => 11 - t,
            };
            assert_eq!(cooldown(&mut world, hd), hd_expected, "t = {t} HD");
            if t == 1 {
                assert_eq!(summary(&mut world, hf3_down), vec![(0, "bucket".into(), 1)]);
                assert_eq!(summary(&mut world, hf_up), vec![(0, "iron_ore".into(), 1)]);
                assert_eq!(summary(&mut world, hf_side), vec![(0, "coal".into(), 1)]);
            }
            if t == 9 {
                assert_eq!(
                    summary(&mut world, fur1),
                    vec![(0, "iron_ore".into(), 1), (1, "coal".into(), 1)]
                );
                let saved = world.block_entity(fur1).unwrap().nbt.clone();
                assert_eq!(saved.int("cooking_total_time"), Some(200));
            }
        }
        assert_eq!(cmp5_heard, [1, 9, 17, 25, 33]);
        assert_eq!(summary(&mut world, hd), vec![(0, "cobblestone".into(), 1)]);
        assert_eq!(count(&mut world, dropper, "cobblestone"), 2);
        assert!(
            summary(&mut world, hf2_down).is_empty(),
            "FUR2's coal stays"
        );
        assert!(summary(&mut world, hf_down).is_empty());
        // The mid-chain save.
        for (hop, expected) in [(h1_a, 1), (h2_a, 8), (h1_b, 1), (h2_b, 8), (h5, 1), (hd, 0)] {
            assert_eq!(saved_cooldown(&world, hop), Some(expected), "{hop:?}");
        }
        assert!(unsaved(&world, h1_a) && unsaved(&world, hd));
    }
}
