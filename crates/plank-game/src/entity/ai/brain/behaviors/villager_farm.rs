//! BF-owned village farm behaviors: `HarvestFarmland`, `UseBonemeal`, `WorkAtComposter`, and
//! the villager's item mechanics (inventory pickup, sharing and throwing).
//!
//! Each stateful behavior keeps vanilla's instance fields in its own state struct, carried by
//! its [`VillagerBehavior`] variant (the lead's ruling: the dispatch enum carries per-instance
//! state the way the other behavior kinds do).
//!
//! The source behaviors are `HarvestFarmland`, `UseBonemeal`, `WorkAtComposter` (with the
//! inherited `WorkAtPoi` lifecycle), the villager override of `InventoryCarrier.pickUpItem`,
//! `BehaviorUtils.throwItem` and `TradeWithVillager.throwHalfStack`. Random draws keep their
//! source stream: the level random (`L`) for the farmland pick, the bonemeal target pick and
//! the composter layers; the entity random (`E`) for spawned item entities.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemId, ItemStack};
use plank_types::{BlockPos, Vec3};

use super::villager::VillagerBehavior;
use crate::blocks::families::state::{get_int, is_air, name as block_name};
use crate::blocks::sign::play_block_sound;
use crate::entity::EntityRef;
use crate::entity::ai::AiCx;
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::mob::MobCtx;
use crate::entity::mob::kinds::villager::data::VillagerInventory;
use crate::entity::mob::kinds::villager::{self, VillagerState};
use crate::hooks::{
    Decision, EntityChangeBlock, EntityDropItem, EntityPickupItem, ItemRef, Observed,
};
use crate::loot::random::RandomSource;
use crate::util::uuid::insecure_uuid;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};
use crate::world::{Direction, fluid_block, relative};

#[cfg(test)]
mod tests;

// =============================================================================================
// Per-instance state
// =============================================================================================

/// The 3x3x3 scan offsets in the source's loop order (x outer, y, z inner).
const SCAN_OFFSETS: [(i32, i32, i32); 27] = {
    let mut offsets = [(0, 0, 0); 27];
    let mut index = 0;
    let mut x = -1;
    while x <= 1 {
        let mut y = -1;
        while y <= 1 {
            let mut z = -1;
            while z <= 1 {
                offsets[index] = (x, y, z);
                index += 1;
                z += 1;
            }
            y += 1;
        }
        x += 1;
    }
    offsets
};

/// `HarvestFarmland`'s instance fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HarvestFarmlandState {
    /// `aboveFarmlandPos`.
    pub above_farmland_pos: Option<BlockPos>,
    /// `nextOkStartTime`.
    pub next_ok_start_time: i64,
    /// `timeWorkedSoFar`.
    pub time_worked_so_far: i32,
    /// The block position the valid list was scanned around.
    origin: BlockPos,
    /// `validFarmlandAroundVillager` as bits of [`SCAN_OFFSETS`] (the source list order).
    valid_farmland: u32,
}

impl HarvestFarmlandState {
    /// A fresh instance: nothing scanned, no target, no cooldown.
    pub const INITIAL: Self = Self {
        above_farmland_pos: None,
        next_ok_start_time: 0,
        time_worked_so_far: 0,
        origin: BlockPos::new(0, 0, 0),
        valid_farmland: 0,
    };

    /// `validFarmlandAroundVillager`'s entries, in list order.
    fn valid(&self) -> impl Iterator<Item = BlockPos> + '_ {
        (0..SCAN_OFFSETS.len())
            .filter(|index| self.valid_farmland & (1 << index) != 0)
            .map(|index| {
                let (x, y, z) = SCAN_OFFSETS[index];
                offset(self.origin, x, y, z)
            })
    }

    /// The number of valid entries.
    fn valid_count(&self) -> u32 {
        self.valid_farmland.count_ones()
    }

    /// `List.remove(Object)`: the first equal entry.
    fn remove_valid(&mut self, pos: BlockPos) {
        let index = self.valid().position(|entry| entry == pos);
        if let Some(index) = index {
            self.valid_farmland &= !(1 << index);
        }
    }
}

impl Default for HarvestFarmlandState {
    fn default() -> Self {
        Self::INITIAL
    }
}

/// `UseBonemeal`'s instance fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UseBonemealState {
    /// `nextWorkCycleTime`.
    pub next_work_cycle_time: i64,
    /// `lastBonemealingSession`.
    pub last_bonemealing_session: i64,
    /// `timeWorkedSoFar`.
    pub time_worked_so_far: i32,
    /// `cropPos`.
    pub crop_pos: Option<BlockPos>,
}

impl UseBonemealState {
    /// A fresh instance: no target, no session, no work.
    pub const INITIAL: Self = Self {
        next_work_cycle_time: 0,
        last_bonemealing_session: 0,
        time_worked_so_far: 0,
        crop_pos: None,
    };
}

/// `WorkAtComposter`'s instance fields (the inherited `WorkAtPoi` ones).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WorkAtComposterState {
    /// `WorkAtPoi.lastCheck`.
    pub last_check: i64,
}

impl WorkAtComposterState {
    /// A fresh instance: no check yet.
    pub const INITIAL: Self = Self { last_check: 0 };
}

// =============================================================================================
// Dispatch
// =============================================================================================

/// A one-shot of the farm behaviors: none of them is one, so nothing runs.
pub fn trigger(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) -> bool {
    let _ = (kind, cx, memories, time);
    false
}

/// The timed `checkExtraStartConditions` of the farm behaviors.
pub fn check_extra(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
) -> bool {
    match kind {
        VillagerBehavior::HarvestFarmland(state) => harvest_check_extra(state, cx),
        VillagerBehavior::UseBonemeal(state) => bonemeal_check_extra(state, cx),
        VillagerBehavior::WorkAtComposter(state) => composter_check_extra(state, cx, memories),
        _ => false,
    }
}

/// The timed `start` of the farm behaviors.
pub fn start(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    match kind {
        VillagerBehavior::HarvestFarmland(state) => harvest_start(state, memories, time),
        VillagerBehavior::UseBonemeal(state) => bonemeal_start(state, cx, memories, time),
        VillagerBehavior::WorkAtComposter(state) => composter_start(state, cx, memories, time),
        _ => {}
    }
}

/// The timed `canStillUse` of the farm behaviors.
pub fn can_still_use(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    _time: i64,
) -> bool {
    match kind {
        VillagerBehavior::HarvestFarmland(state) => state.time_worked_so_far < 200,
        VillagerBehavior::UseBonemeal(state) => {
            state.time_worked_so_far < 80 && state.crop_pos.is_some()
        }
        VillagerBehavior::WorkAtComposter(_) => composter_can_still_use(cx, memories),
        _ => false,
    }
}

/// The timed `tick` of the farm behaviors.
pub fn tick(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    match kind {
        VillagerBehavior::HarvestFarmland(state) => harvest_tick(state, cx, memories, time),
        VillagerBehavior::UseBonemeal(state) => bonemeal_tick(state, cx, memories, time),
        // `WorkAtPoi` (the composter included) has no tick.
        _ => {}
    }
}

/// The timed `stop` of the farm behaviors.
pub fn stop(
    kind: &mut VillagerBehavior,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    match kind {
        VillagerBehavior::HarvestFarmland(state) => harvest_stop(state, memories, time),
        VillagerBehavior::UseBonemeal(state) => bonemeal_stop(state, cx),
        // `WorkAtPoi` (the composter included) has no stop.
        _ => {}
    }
}

// =============================================================================================
// Shared helpers
// =============================================================================================

/// `BlockPos.closerToCenterThan(Vec3, double)`: the squared distance from the block's centre.
fn closer_to_center(pos: BlockPos, point: Vec3, distance: f64) -> bool {
    let center = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    );
    center.distance_squared(point) < distance * distance
}

/// The block position offset by `(dx, dy, dz)`.
fn offset(base: BlockPos, dx: i32, dy: i32, dz: i32) -> BlockPos {
    BlockPos::new(base.x + dx, base.y + dy, base.z + dz)
}

/// Whether `stack` is in item tag `tag`.
fn item_tagged(stack: &ItemStack, tag: &str) -> bool {
    plank_data::tags::registry_tag("minecraft:item", tag)
        .is_some_and(|t| t.contains(u32::from(stack.item().raw())))
}

/// The villager record of the mob in `cx`.
fn villager_state<'a>(cx: &'a AiCx<'_, '_>) -> Option<&'a VillagerState> {
    villager::state(cx.mob.mob())
}

/// The villager record of the mob in `cx`, mutable.
fn villager_state_mut<'a>(cx: &'a mut AiCx<'_, '_>) -> Option<&'a mut VillagerState> {
    villager::state_mut(cx.mob.mob_mut())
}

/// The villager record of `mob`.
fn state_of(mob: &crate::entity::mob::Mob) -> Option<&VillagerState> {
    villager::state(mob)
}

/// The villager record of `mob`, mutable.
fn state_of_mut(mob: &mut crate::entity::mob::Mob) -> Option<&mut VillagerState> {
    villager::state_mut(mob)
}

/// The profession id of `minecraft:farmer`.
fn farmer_profession() -> Option<u32> {
    villager::data::profession_id("farmer")
}

/// `Villager.getVillagerData().profession().is(FARMER)`.
fn is_farmer(cx: &AiCx<'_, '_>) -> bool {
    let Some(state) = villager_state(cx) else {
        return false;
    };
    farmer_profession() == Some(state.data.profession)
}

/// The item id of a registry name that must exist in the generated item registry.
fn item(name: &str) -> Option<ItemId> {
    ItemId::from_name(name)
}

/// Sets the look and walk targets at `pos` (`BehaviorUtils.setWalkAndLookTargetMemories`).
fn set_walk_and_look(memories: &mut Memories, pos: BlockPos, speed: f32, close_enough: i32) {
    let target = PositionTracker::Block(pos);
    memories.set(MemoryId::LookTarget, MemoryValue::Look(target));
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target,
            speed,
            close_enough,
        }),
    );
}

/// The `(dimension, pos)` of a `GlobalPos` memory.
fn global_pos(memories: &Memories, id: MemoryId) -> Option<(String, BlockPos)> {
    match memories.get(id) {
        Some(MemoryValue::GlobalPos { dimension, pos }) => Some((dimension.clone(), *pos)),
        _ => None,
    }
}

/// Queues level event `event` at `pos`.
fn level_event(cx: &mut AiCx<'_, '_>, event: i32, pos: BlockPos, data: i32) {
    cx.mob.world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data,
        global: false,
        except: None,
    });
}

/// Paper's `EntityChangeBlockEvent`: whether the change goes ahead.
fn change_block(cx: &mut AiCx<'_, '_>, pos: BlockPos, to: u16) -> bool {
    let event = EntityChangeBlock {
        entity: cx.mob.id,
        pos,
        to,
        cancelled: false,
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    match hooks.ask(|hooks| hooks.entity_change_block(scope, &event)) {
        Decision::Allow => true,
        Decision::Cancel => false,
        Decision::Modify(allowed) => allowed,
    }
}

/// `countItem(item)` over the villager inventory.
fn count_item(inventory: &VillagerInventory, item: ItemId) -> i32 {
    let mut count = 0;
    for slot in 0..VillagerInventory::SLOTS {
        let stack = inventory.get_item(slot);
        if stack.item() == item {
            count += stack.count();
        }
    }
    count
}

/// `removeItemType(item, count)` over the villager inventory.
fn remove_item_type(inventory: &mut VillagerInventory, item: ItemId, mut count: i32) {
    for slot in 0..VillagerInventory::SLOTS {
        if count <= 0 {
            return;
        }
        let stack = inventory.get_item(slot);
        if stack.item() != item {
            continue;
        }
        let removed = count.min(stack.count());
        inventory.remove_item(slot, removed);
        count -= removed;
    }
}

// =============================================================================================
// HarvestFarmland
// =============================================================================================

/// `CropBlock.getMaxAge` of a crop block, `None` for a block that is not a `CropBlock`.
fn crop_max_age(state: u16) -> Option<i32> {
    use crate::growth::crops::{BEETROOT_MAX_AGE, CROP_MAX_AGE, TORCHFLOWER_MAX_AGE};
    match block_name(state) {
        "minecraft:wheat" | "minecraft:carrots" | "minecraft:potatoes" => Some(CROP_MAX_AGE),
        "minecraft:beetroots" => Some(BEETROOT_MAX_AGE),
        "minecraft:torchflower_crop" => Some(TORCHFLOWER_MAX_AGE),
        _ => None,
    }
}

/// Whether `state` is a crop block at its maximum age (`CropBlock.isMaxAge`).
fn is_max_age_crop(state: u16) -> bool {
    crop_max_age(state).is_some_and(|max| get_int(state, "age").unwrap_or(0) == max)
}

/// Whether `state` is a crop block (`block instanceof CropBlock`).
fn is_crop(state: u16) -> bool {
    crop_max_age(state).is_some()
}

/// `blockBelow instanceof FarmlandBlock`.
fn is_farmland(state: u16) -> bool {
    block_name(state) == "minecraft:farmland"
}

/// `HarvestFarmland.validPos` at `pos`.
fn valid_farmland_pos(cx: &AiCx<'_, '_>, pos: BlockPos) -> bool {
    let block = cx.mob.world.state(pos);
    let below = cx.mob.world.state(relative(pos, Direction::Down));
    (is_crop(block) && is_max_age_crop(block)) || (is_air(block) && is_farmland(below))
}

/// `HarvestFarmland.getValidFarmland`: one `L.nextInt(size)` when the list is not empty.
fn pick_valid_farmland(cx: &mut AiCx<'_, '_>, state: &HarvestFarmlandState) -> Option<BlockPos> {
    let count = state.valid_count();
    if count == 0 {
        return None;
    }
    let bound = i32::try_from(count).unwrap_or(i32::MAX);
    let index = u32::try_from(cx.mob.l().next_int_bounded(bound)).unwrap_or(0);
    state.valid().nth(usize::try_from(index).unwrap_or(0))
}

fn harvest_check_extra(state: &mut HarvestFarmlandState, cx: &mut AiCx<'_, '_>) -> bool {
    if !cx.mob.rules().mob_griefing || !is_farmer(cx) {
        return false;
    }
    let base = cx.mob.base().block_pos();
    state.origin = base;
    state.valid_farmland = 0;
    for (index, &(x, y, z)) in SCAN_OFFSETS.iter().enumerate() {
        let pos = offset(base, x, y, z);
        if valid_farmland_pos(cx, pos) {
            state.valid_farmland |= 1 << index;
        }
    }
    let picked = pick_valid_farmland(cx, state);
    state.above_farmland_pos = picked;
    state.above_farmland_pos.is_some()
}

fn harvest_start(state: &mut HarvestFarmlandState, memories: &mut Memories, time: i64) {
    if time > state.next_ok_start_time
        && let Some(pos) = state.above_farmland_pos
    {
        set_walk_and_look(memories, pos, 0.5, 1);
    }
}

fn harvest_tick(
    state: &mut HarvestFarmlandState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let body_pos = cx.mob.base().pos;
    let near = state
        .above_farmland_pos
        .is_none_or(|above| closer_to_center(above, body_pos, 1.0));
    if !near {
        return;
    }
    if let Some(above) = state.above_farmland_pos
        && time > state.next_ok_start_time
    {
        let block_state = cx.mob.world.state(above);
        let block_below = cx.mob.world.state(relative(above, Direction::Down));
        if is_crop(block_state) && is_max_age_crop(block_state) {
            let to = fluid_block(block_state);
            if change_block(cx, above, to) {
                crate::world::destroy_block(
                    cx.mob.world,
                    above,
                    true,
                    Some(cx.mob.id),
                    crate::world::flags::UPDATE_LIMIT,
                );
            }
        }
        if is_air(block_state) && is_farmland(block_below) && has_farm_seeds(cx) {
            plant_seed(cx, above);
        }
        if is_crop(block_state) && !is_max_age_crop(block_state) {
            state.remove_valid(above);
            let picked = pick_valid_farmland(cx, state);
            state.above_farmland_pos = picked;
            if let Some(next) = state.above_farmland_pos {
                state.next_ok_start_time = time + 20;
                set_walk_and_look(memories, next, 0.5, 1);
            }
        }
    }
    state.time_worked_so_far += 1;
}

/// `Villager.hasFarmSeeds`.
fn has_farm_seeds(cx: &AiCx<'_, '_>) -> bool {
    villager_state(cx).is_some_and(VillagerState::has_farm_seeds)
}

/// The planting half of `HarvestFarmland.tick`: the first plantable seed stack places its
/// block item's default state (Paper's block event first), plays the sound and shrinks.
fn plant_seed(cx: &mut AiCx<'_, '_>, pos: BlockPos) {
    let candidates: Vec<(usize, ItemStack, u16)> = {
        let Some(state) = villager_state(cx) else {
            return;
        };
        (0..VillagerInventory::SLOTS)
            .filter_map(|slot| {
                let stack = state.inventory.get_item(slot);
                if stack.is_empty() || !item_tagged(&stack, "minecraft:villager_plantable_seeds") {
                    return None;
                }
                let place = crate::interaction::place::block_of_item(&stack)?;
                Some((slot, stack, place))
            })
            .collect()
    };
    for (slot, mut stack, place) in candidates {
        if !change_block(cx, pos, place) {
            continue;
        }
        cx.mob.world.set_block_default(pos, place, UpdateFlags::ALL);
        let context = GameEventContext::of_entity_and_state(EntityRef::Stored(cx.mob.id), place);
        cx.mob
            .world
            .post_game_event(GameEvent::BLOCK_PLACE, block_center(pos), &context);
        play_block_sound(cx.mob.world, pos, "minecraft:block.crop.planted");
        stack.shrink(1);
        if let Some(state) = villager_state_mut(cx) {
            state.inventory.set_item(slot, stack);
        }
        break;
    }
}

fn harvest_stop(state: &mut HarvestFarmlandState, memories: &mut Memories, time: i64) {
    memories.erase(MemoryId::LookTarget);
    memories.erase(MemoryId::WalkTarget);
    state.time_worked_so_far = 0;
    state.next_ok_start_time = time + 40;
}

// =============================================================================================
// UseBonemeal
// =============================================================================================

/// `UseBonemeal.pickNextTarget`: reservoir sampling over the 3x3x3 immature crops, one
/// `L.nextInt(++count)` per valid position.
fn pick_bonemeal_target(cx: &mut AiCx<'_, '_>) -> Option<BlockPos> {
    let base = cx.mob.base().block_pos();
    let mut result = None;
    let mut count = 0;
    for x in -1..=1 {
        for y in -1..=1 {
            for z in -1..=1 {
                let pos = offset(base, x, y, z);
                let block = cx.mob.world.state(pos);
                if is_crop(block) && !is_max_age_crop(block) {
                    count += 1;
                    if cx.mob.l().next_int_bounded(count) == 0 {
                        result = Some(pos);
                    }
                }
            }
        }
    }
    result
}

fn bonemeal_check_extra(state: &mut UseBonemealState, cx: &mut AiCx<'_, '_>) -> bool {
    let tick_count = i64::from(cx.mob.base().tick_count);
    if cx.mob.base().tick_count % 10 != 0
        || (state.last_bonemealing_session != 0
            && state.last_bonemealing_session + 160 > tick_count)
    {
        return false;
    }
    let has_bone_meal = item("minecraft:bone_meal").is_some_and(|bone_meal| {
        villager_state(cx).is_some_and(|state| count_item(&state.inventory, bone_meal) > 0)
    });
    if !has_bone_meal {
        return false;
    }
    state.crop_pos = pick_bonemeal_target(cx);
    state.crop_pos.is_some()
}

/// Sets the memories at the current crop (`UseBonemeal.setCurrentCropAsTarget`).
fn set_crop_target(state: &UseBonemealState, memories: &mut Memories) {
    if let Some(pos) = state.crop_pos {
        set_walk_and_look(memories, pos, 0.5, 1);
    }
}

fn bonemeal_start(
    state: &mut UseBonemealState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    set_crop_target(state, memories);
    if let Some(bone_meal) = item("minecraft:bone_meal") {
        let one = ItemStack::of(bone_meal, 1);
        crate::entity::mob::pickup::replace_item_slot(cx.mob, EquipmentSlot::Mainhand, one);
    }
    state.next_work_cycle_time = time;
    state.time_worked_so_far = 0;
}

fn bonemeal_tick(
    state: &mut UseBonemealState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    let Some(target) = state.crop_pos else {
        return;
    };
    if time < state.next_work_cycle_time || !closer_to_center(target, cx.mob.base().pos, 1.0) {
        return;
    }
    let Some(bone_meal) = item("minecraft:bone_meal") else {
        return;
    };
    let first_slot = {
        let Some(state) = villager_state(cx) else {
            return;
        };
        (0..VillagerInventory::SLOTS)
            .find(|slot| state.inventory.get_item(*slot).item() == bone_meal)
    };
    if let Some(slot) = first_slot {
        let mut stack =
            villager_state(cx).map_or(ItemStack::EMPTY, |state| state.inventory.get_item(slot));
        let grew = crate::interaction::bone_meal::grow_crop(cx.mob.world, &mut stack, target);
        if let Some(state) = villager_state_mut(cx) {
            state.inventory.set_item(slot, stack);
        }
        if grew {
            level_event(
                cx,
                crate::interaction::bone_meal::GROWTH_EVENT,
                target,
                crate::interaction::bone_meal::GROWTH_EVENT_DATA,
            );
            state.crop_pos = pick_bonemeal_target(cx);
            set_crop_target(state, memories);
            state.next_work_cycle_time = time + 40;
        }
    }
    state.time_worked_so_far += 1;
}

fn bonemeal_stop(state: &mut UseBonemealState, cx: &mut AiCx<'_, '_>) {
    crate::entity::mob::pickup::replace_item_slot(
        cx.mob,
        EquipmentSlot::Mainhand,
        ItemStack::EMPTY,
    );
    state.last_bonemealing_session = i64::from(cx.mob.base().tick_count);
}

// =============================================================================================
// WorkAtComposter
// =============================================================================================

/// `WorkAtPoi.checkExtraStartConditions`: a 300-tick check cooldown, a `L.nextInt(2)` gate,
/// then the job site in this dimension and within 1.73.
fn composter_check_extra(
    state: &mut WorkAtComposterState,
    cx: &mut AiCx<'_, '_>,
    memories: &Memories,
) -> bool {
    let game_time = cx.mob.game_time();
    if game_time - state.last_check < 300 {
        return false;
    }
    if cx.mob.l().next_int_bounded(2) != 0 {
        return false;
    }
    state.last_check = game_time;
    let Some((dimension, pos)) = global_pos(memories, MemoryId::JobSite) else {
        return false;
    };
    dimension == cx.mob.environment().dimension && closer_to_center(pos, cx.mob.base().pos, 1.73)
}

/// `WorkAtPoi.canStillUse`: the job site in this dimension and within 1.73.
fn composter_can_still_use(cx: &mut AiCx<'_, '_>, memories: &Memories) -> bool {
    let Some((dimension, pos)) = global_pos(memories, MemoryId::JobSite) else {
        return false;
    };
    dimension == cx.mob.environment().dimension && closer_to_center(pos, cx.mob.base().pos, 1.73)
}

fn composter_start(
    _state: &mut WorkAtComposterState,
    cx: &mut AiCx<'_, '_>,
    memories: &mut Memories,
    time: i64,
) {
    memories.set(MemoryId::LastWorkedAtPoi, MemoryValue::Long(time));
    let Some((_, pos)) = global_pos(memories, MemoryId::JobSite) else {
        return;
    };
    memories.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Block(pos)),
    );
    // `Villager.playWorkSound`: the profession's work sound is not in Plank's registry data
    // yet, so nothing plays.
    use_workstation(cx, pos);
    // `Villager.shouldRestock`/`restock` is TR's (offers and restock counters).
}

/// `WorkAtComposter.useWorkstation`: on a composter, bread first, then composting.
fn use_workstation(cx: &mut AiCx<'_, '_>, pos: BlockPos) {
    let block_state = cx.mob.world.state(pos);
    if block_name(block_state) != "minecraft:composter" {
        return;
    }
    make_bread(cx);
    compost_items(cx, pos, block_state);
}

/// `ComposterBlock.insertItem(entity, ...)`: below level 7 a layer is added and one item used.
fn insert_item(cx: &mut AiCx<'_, '_>, state: u16, pos: BlockPos, stack: &mut ItemStack) -> u16 {
    if crate::blocks::composter::level(state) >= crate::blocks::composter::READY_LEVEL
        || !stack.has(ComponentType::COMPOSTABLE)
    {
        return state;
    }
    let new_state = crate::blocks::composter::add_layer(cx.mob.world, pos, state, stack);
    stack.shrink(1);
    new_state
}

/// `WorkAtComposter.compostItems`: the wheat and beetroot seeds from the last slot backwards,
/// keeping 10 of each, at most 20 items, up to a full composter.
fn compost_items(cx: &mut AiCx<'_, '_>, pos: BlockPos, block_state: u16) {
    use crate::blocks::composter;

    let mut state = block_state;
    if composter::level(state) == composter::FULL_LEVEL {
        state = composter::extract_produce(cx.mob.world, state, pos);
    }
    let initial = state;
    let mut temp = state;
    let mut total_items_to_use = 20;
    let mut items_seen = [0_i32; 2];
    let compostable: [Option<ItemId>; 2] = [
        item("minecraft:wheat_seeds"),
        item("minecraft:beetroot_seeds"),
    ];
    let mut slot = VillagerInventory::SLOTS;
    while slot > 0 && total_items_to_use > 0 {
        slot -= 1;
        let Some(mut stack) = villager_state(cx).map(|state| state.inventory.get_item(slot)) else {
            return;
        };
        let Some(index) = compostable
            .iter()
            .position(|entry| *entry == Some(stack.item()))
        else {
            continue;
        };
        let stack_size = stack.count();
        items_seen[index] += stack_size;
        let items_to_use = (items_seen[index] - 10)
            .min(total_items_to_use)
            .min(stack_size);
        if items_to_use > 0 {
            total_items_to_use -= items_to_use;
            for _ in 0..items_to_use {
                temp = insert_item(cx, temp, pos, &mut stack);
                if composter::level(temp) == composter::READY_LEVEL {
                    fill_effects(cx, initial, pos, temp);
                    if let Some(state) = villager_state_mut(cx) {
                        state.inventory.set_item(slot, stack);
                    }
                    return;
                }
            }
        }
        if let Some(state) = villager_state_mut(cx) {
            state.inventory.set_item(slot, stack);
        }
    }
    fill_effects(cx, initial, pos, temp);
}

/// `WorkAtComposter.spawnComposterFillEffects`: level event 1500, data 1 when the level
/// changed.
fn fill_effects(cx: &mut AiCx<'_, '_>, old: u16, pos: BlockPos, new: u16) {
    level_event(
        cx,
        crate::blocks::composter::FILL_EVENT,
        pos,
        i32::from(new != old),
    );
}

/// `WorkAtComposter.makeBread`: at most 36 bread, three wheat per bread (at most three), the
/// bread that does not fit dropped.
fn make_bread(cx: &mut AiCx<'_, '_>) {
    let (Some(bread), Some(wheat)) = (item("minecraft:bread"), item("minecraft:wheat")) else {
        return;
    };
    let (bread_count, wheat_count) = {
        let Some(state) = villager_state(cx) else {
            return;
        };
        (
            count_item(&state.inventory, bread),
            count_item(&state.inventory, wheat),
        )
    };
    if bread_count > 36 {
        return;
    }
    let bread_to_make = 3.min(wheat_count / 3);
    if bread_to_make == 0 {
        return;
    }
    if let Some(state) = villager_state_mut(cx) {
        remove_item_type(&mut state.inventory, wheat, bread_to_make * 3);
    }
    let leftover = villager_state_mut(cx).map_or(ItemStack::EMPTY, |state| {
        state
            .inventory
            .add_item(ItemStack::of(bread, bread_to_make))
    });
    if !leftover.is_empty() {
        spawn_at_location(cx, leftover, 0.5);
    }
}

/// `Mob.spawnAtLocation(level, stack, offsetY)` with Paper's `entity.drop_item` hook: a new
/// item entity (its id, then the constructor's `E` draws: UUID, yaw, default motion) with the
/// default pickup delay; a cancel adds nothing and keeps the draws.
fn spawn_at_location(cx: &mut AiCx<'_, '_>, stack: ItemStack, y_offset: f64) -> Option<i32> {
    use crate::entity::item;
    if stack.is_empty() {
        return None;
    }
    let base = cx.mob.base().pos;
    let (item_id, uuid, yaw, motion) = {
        let context = cx.mob.world.context();
        let item_id = context.entity_ids.next();
        let random = &mut context.entity_random;
        (
            item_id,
            insecure_uuid(random),
            item::constructor_yaw(random),
            item::default_motion(random),
        )
    };
    let spec = item::SpawnSpec {
        pos: [base.x, base.y + y_offset, base.z],
        motion,
        pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    let me = cx.mob.id;
    let event = EntityDropItem {
        entity: me,
        item_entity: item_id,
        item: ItemRef::of(&stack),
    };
    let hooks = cx.mob.hooks();
    let scope = cx.mob.world.context_ref().hook_scope();
    if matches!(
        hooks.ask(|hooks| hooks.entity_drop_item(scope, &event)),
        Decision::Cancel
    ) {
        return None;
    }
    let observed = ItemRef::of(&stack);
    let added = crate::entity::add_fresh_entity(
        cx.mob.world,
        item::new_entity(item_id, uuid, stack, &spec, yaw),
    );
    cx.mob
        .world
        .context()
        .observe(|| Observed::ItemDroppedByEntity {
            entity: me,
            item_entity: added,
            item: observed,
        });
    Some(added)
}

// =============================================================================================
// Items: pickup, sharing, throwing
// =============================================================================================

/// `Villager.wantsToPickUp`: a wanted item the inventory can hold.
pub fn wants_to_pick_up(cx: &MobCtx<'_>, stack: &ItemStack) -> bool {
    let Some(state) = state_of(cx.mob()) else {
        return false;
    };
    (item_tagged(stack, "minecraft:villager_picks_up")
        || VillagerInventory::food_nutrition(stack).is_some()
        || VillagerInventory::profession_wants(state.data.profession, stack.item()))
        && state.inventory.can_add_item(stack)
}

/// The stack of the item entity `id`.
fn item_stack(cx: &MobCtx<'_>, id: i32) -> Option<ItemStack> {
    match &cx.world.context_ref().entities.get(id)?.kind {
        crate::entity::EntityKind::Item(item) => Some(item.stack().clone()),
        _ => None,
    }
}

/// `InventoryCarrier.pickUpItem` for a villager (Paper's pickup event first): the inventory
/// takes what fits, and the item entity is shrunk (`take`) or discarded.
pub fn pick_up_item(cx: &mut MobCtx<'_>, item_entity: i32) {
    let Some(stack) = item_stack(cx, item_entity) else {
        return;
    };
    if !wants_to_pick_up(cx, &stack) {
        return;
    }
    let remaining = {
        let Some(state) = state_of(cx.mob()) else {
            return;
        };
        let mut copy = state.inventory.clone();
        copy.add_item(stack.clone()).count()
    };
    let me = cx.id;
    let event = EntityPickupItem {
        entity: me,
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
    let count = stack.count();
    let remainder = match state_of_mut(cx.mob_mut()) {
        Some(state) => state.inventory.add_item(stack.clone()),
        None => return,
    };
    crate::entity::mob::pickup::finish_take(cx, item_entity, &stack, count - remainder.count());
}

/// `BehaviorUtils.throwItem`: an item entity at the hand thrown at `target_pos` with motion
/// `normalize(target - position) * (0.3, 0.3, 0.3)` and the default pickup delay.
pub fn throw_item(cx: &mut MobCtx<'_>, stack: ItemStack, target_pos: Vec3) {
    use crate::entity::item;
    if stack.is_empty() {
        return;
    }
    let body = cx.base().pos;
    let eye = cx.eye_pos();
    let hand_y = eye.y - 0.3;
    let (dx, dy, dz) = (
        target_pos.x - body.x,
        target_pos.y - body.y,
        target_pos.z - body.z,
    );
    let length = (dx * dx + dy * dy + dz * dz).sqrt();
    // `Vec3.normalize` gives the zero vector below 1e-4.
    let motion = if length < 1.0e-4 {
        [0.0; 3]
    } else {
        [dx / length * 0.3, dy / length * 0.3, dz / length * 0.3]
    };
    let thrower = cx.base().uuid;
    let (item_id, uuid, yaw) = {
        let context = cx.world.context();
        let item_id = context.entity_ids.next();
        let random = &mut context.entity_random;
        let uuid = insecure_uuid(random);
        let yaw = crate::entity::item::constructor_yaw(random);
        // The constructor's default motion is drawn and then replaced.
        let _ = item::default_motion(random);
        (item_id, uuid, yaw)
    };
    let spec = item::SpawnSpec {
        pos: [body.x, hand_y, body.z],
        motion,
        pickup_delay: crate::entity::item::DEFAULT_PICKUP_DELAY,
        thrower: Some(thrower),
    };
    crate::entity::add_fresh_entity(cx.world, item::new_entity(item_id, uuid, stack, &spec, yaw));
}

/// `TradeWithVillager.throwHalfStack`: from the first matching stack, half when it is above
/// half a stack, else the part above 24, thrown at the target.
pub fn throw_half_stack(
    cx: &mut MobCtx<'_>,
    mut is_shareable: impl FnMut(&ItemStack) -> bool,
    recipient_pos: Vec3,
) {
    for inventory_slot in 0..VillagerInventory::SLOTS {
        let Some(candidate) =
            state_of(cx.mob()).map(|record| record.inventory.get_item(inventory_slot))
        else {
            return;
        };
        if candidate.is_empty() || !is_shareable(&candidate) {
            continue;
        }
        let share_amount = if candidate.count() > candidate.max_stack_size() / 2 {
            candidate.count() / 2
        } else if candidate.count() > 24 {
            candidate.count() - 24
        } else {
            continue;
        };
        let mut remainder = candidate;
        let parcel = remainder.split(share_amount);
        if let Some(record) = state_of_mut(cx.mob_mut()) {
            record.inventory.set_item(inventory_slot, remainder);
        }
        if !parcel.is_empty() {
            throw_item(cx, parcel, recipient_pos);
        }
        return;
    }
}
