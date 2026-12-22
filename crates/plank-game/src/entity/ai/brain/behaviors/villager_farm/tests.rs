//! BF tests: the farmer's harvest/plant, bone meal, composter work, inventory pickup and the
//! item-sharing mechanics.

use std::sync::Arc;

use plank_data::blocks::{block, default_state};
use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use crate::entity::EntityKind;
use crate::entity::ai::brain::behaviors::villager::VillagerBehavior;
use crate::entity::ai::brain::memory::{Memories, MemoryId, MemoryValue, PositionTracker};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::kinds::villager;
use crate::entity::mob::kinds::villager::data::{VillagerInventory, profession_id};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::loot::random::RandomSource;
use crate::util::uuid::insecure_uuid;
use crate::world::BlockWorld;

const AT: Vec3 = Vec3::new(0.5, 64.0, 0.5);
const E_SEED: i64 = 11;
const L_SEED: i64 = 22;

fn harness() -> Harness {
    let mut h = Harness::new("minecraft:villager", AT);
    h.world.seed_randoms(E_SEED, L_SEED, 33);
    h
}

fn with_villager(h: &mut Harness, f: impl FnOnce(&mut villager::VillagerState)) {
    let EntityKind::Mob(mob) = &mut h.world.context().entities.get_mut(h.id).unwrap().kind else {
        panic!("not a mob");
    };
    f(villager::state_mut(mob).unwrap());
}

fn set_profession(h: &mut Harness, name: &str) {
    let id = profession_id(name).unwrap();
    with_villager(h, |state| state.data.profession = id);
}

fn give(h: &mut Harness, item: &str, count: i32) {
    let id = plank_items::ItemId::from_name(item).unwrap();
    with_villager(h, |state| {
        state.inventory.add_item(ItemStack::of(id, count));
    });
}

fn item_count(h: &Harness, item: &str) -> i32 {
    let id = plank_items::ItemId::from_name(item).unwrap();
    let EntityKind::Mob(mob) = &h.world.context_ref().entities.get(h.id).unwrap().kind else {
        panic!("not a mob");
    };
    let state = villager::state(mob).unwrap();
    let mut total = 0;
    for slot in 0..VillagerInventory::SLOTS {
        let stack = state.inventory.get_item(slot);
        if stack.item() == id {
            total += stack.count();
        }
    }
    total
}

fn mainhand(h: &Harness) -> ItemStack {
    let EntityKind::Mob(mob) = &h.world.context_ref().entities.get(h.id).unwrap().kind else {
        panic!("not a mob");
    };
    mob.mob.equipment.get(EquipmentSlot::Mainhand).clone()
}

fn memories() -> Memories {
    let mut memories = Memories::default();
    for id in [
        MemoryId::LookTarget,
        MemoryId::WalkTarget,
        MemoryId::SecondaryJobSite,
        MemoryId::JobSite,
        MemoryId::LastWorkedAtPoi,
    ] {
        memories.register(id);
    }
    memories
}

fn registry_name(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

fn state(name: &str) -> u16 {
    default_state(&registry_name(name)).unwrap()
}

fn aged(name: &str, age: i32) -> u16 {
    let age = age.to_string();
    block(&registry_name(name))
        .unwrap()
        .state_with(&[("age", age.as_str())])
        .unwrap()
}

fn age(h: &Harness, pos: BlockPos) -> i32 {
    crate::blocks::families::state::get_int(h.world.state(pos), "age").unwrap()
}

fn look_pos(memories: &Memories) -> Option<BlockPos> {
    match memories.get(MemoryId::LookTarget) {
        Some(MemoryValue::Look(PositionTracker::Block(pos))) => Some(*pos),
        _ => None,
    }
}

fn hooked(h: &mut Harness) -> Arc<RecordingHooks> {
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    hooks
}

fn set_tick_count(h: &mut Harness, count: i32) {
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .tick_count = count;
}

/// A dropped item entity at the villager (no pickup delay), its id.
fn spawn_item(h: &mut Harness, stack: ItemStack) -> i32 {
    use crate::entity::item;
    let (id, uuid, yaw, motion) = {
        let context = h.world.context();
        let id = context.entity_ids.next();
        let random = &mut context.entity_random;
        (
            id,
            insecure_uuid(random),
            item::constructor_yaw(random),
            item::default_motion(random),
        )
    };
    let spec = item::SpawnSpec {
        pos: [AT.x, AT.y, AT.z],
        motion,
        pickup_delay: 0,
        thrower: None,
    };
    crate::entity::add_fresh_entity(&mut h.world, item::new_entity(id, uuid, stack, &spec, yaw))
}

/// The stacks of the item entities in the level.
fn dropped(h: &Harness) -> Vec<ItemStack> {
    h.world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().clone()),
            _ => None,
        })
        .collect()
}

// =============================================================================================
// HarvestFarmland
// =============================================================================================

#[test]
fn m11e_bf_harvest_destroys_a_mature_crop() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    let crop = BlockPos::new(0, 63, 0);
    h.world.put(crop, aged("wheat", 7));
    let mut memories = memories();
    let mut kind = VillagerBehavior::HARVEST_FARMLAND;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.run(|cx| kind.start(cx, &mut memories, 100));
    assert_eq!(look_pos(&memories), Some(crop));
    h.run(|cx| kind.tick(cx, &mut memories, 101));
    assert_eq!(h.world.state(crop), state("minecraft:air"));
}

#[test]
fn m11e_bf_harvest_plants_a_seed() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    let farmland = BlockPos::new(0, 62, 0);
    let soil = BlockPos::new(0, 63, 0);
    h.world.put(farmland, state("minecraft:farmland"));
    give(&mut h, "minecraft:wheat_seeds", 2);
    let mut memories = memories();
    let mut kind = VillagerBehavior::HARVEST_FARMLAND;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.run(|cx| kind.start(cx, &mut memories, 100));
    h.run(|cx| kind.tick(cx, &mut memories, 101));
    assert_eq!(age(&h, soil), 0);
    assert_eq!(item_count(&h, "minecraft:wheat_seeds"), 1);
}

#[test]
fn m11e_bf_harvest_needs_griefing_and_the_farmer() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    h.world.put(BlockPos::new(0, 63, 0), aged("wheat", 7));
    h.world.context().rules.mob_griefing = false;
    let mut memories = memories();
    let mut kind = VillagerBehavior::HARVEST_FARMLAND;
    assert!(!h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.world.context().rules.mob_griefing = true;
    set_profession(&mut h, "none");
    assert!(!h.run(|cx| kind.check_extra(cx, &mut memories)));
}

#[test]
fn m11e_bf_harvest_respects_the_cancelled_block_event() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    let crop = BlockPos::new(0, 63, 0);
    h.world.put(crop, aged("wheat", 7));
    let hooks = hooked(&mut h);
    hooks.answer(HookId::EntityChangeBlock, Answer::Cancel);
    let mut memories = memories();
    let mut kind = VillagerBehavior::HARVEST_FARMLAND;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.run(|cx| kind.start(cx, &mut memories, 100));
    h.run(|cx| kind.tick(cx, &mut memories, 101));
    assert_eq!(h.world.state(crop), aged("wheat", 7));
}

// =============================================================================================
// UseBonemeal
// =============================================================================================

#[test]
fn m11e_bf_bonemeal_grows_a_crop() {
    let mut h = harness();
    let crop = BlockPos::new(0, 63, 0);
    h.world.put(crop, aged("wheat", 0));
    give(&mut h, "minecraft:bone_meal", 2);
    set_tick_count(&mut h, 10);
    let mut memories = memories();
    let mut kind = VillagerBehavior::USE_BONEMEAL;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.run(|cx| kind.start(cx, &mut memories, 50));
    assert_eq!(mainhand(&h).item().name(), "minecraft:bone_meal");
    h.run(|cx| kind.tick(cx, &mut memories, 50));
    assert!((2..=5).contains(&age(&h, crop)), "{}", age(&h, crop));
    assert_eq!(item_count(&h, "minecraft:bone_meal"), 1);
    h.run(|cx| kind.stop(cx, &mut memories, 51));
    assert!(mainhand(&h).is_empty());
}

// =============================================================================================
// WorkAtComposter
// =============================================================================================

#[test]
fn m11e_bf_composter_composts_and_makes_bread() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    h.world.set_game_time(1000);
    let composter = BlockPos::new(1, 64, 0);
    h.world.put(composter, state("minecraft:composter"));
    give(&mut h, "minecraft:wheat_seeds", 20);
    give(&mut h, "minecraft:wheat", 9);
    let mut memories = memories();
    memories.set(
        MemoryId::JobSite,
        MemoryValue::GlobalPos {
            dimension: "minecraft:overworld".to_owned(),
            pos: composter,
        },
    );
    let mut kind = VillagerBehavior::WORK_AT_COMPOSTER;
    h.run(|cx| kind.start(cx, &mut memories, 1000));
    assert!(crate::blocks::composter::level(h.world.state(composter)) > 0);
    assert!(item_count(&h, "minecraft:wheat_seeds") < 20);
    assert_eq!(item_count(&h, "minecraft:bread"), 3);
    assert_eq!(item_count(&h, "minecraft:wheat"), 0);
}

#[test]
fn m11e_bf_composter_check_gates() {
    let mut h = harness();
    set_profession(&mut h, "farmer");
    let composter = BlockPos::new(1, 64, 0);
    h.world.put(composter, state("minecraft:composter"));
    let mut memories = memories();
    memories.set(
        MemoryId::JobSite,
        MemoryValue::GlobalPos {
            dimension: "minecraft:overworld".to_owned(),
            pos: composter,
        },
    );
    let mut kind = VillagerBehavior::WORK_AT_COMPOSTER;
    h.world.set_game_time(100);
    assert!(
        !h.run(|cx| kind.check_extra(cx, &mut memories)),
        "300-tick cooldown"
    );
    h.world.set_game_time(300);
    // Leave the L stream right before a draw of 0 (the 1/2 gate).
    let mut random = h.world.context().random.clone();
    loop {
        let mut probe = random.clone();
        if probe.next_int_bounded(2) == 0 {
            break;
        }
        random = probe;
    }
    h.world.context().random = random;
    assert!(
        h.run(|cx| kind.check_extra(cx, &mut memories)),
        "the 1/2 gate"
    );
    // The successful gate recorded the time: another check waits 300 ticks.
    assert!(!h.run(|cx| kind.check_extra(cx, &mut memories)));
}

// =============================================================================================
// Items
// =============================================================================================

#[test]
fn m11e_bf_pickup_fills_the_inventory() {
    let mut h = harness();
    let id = spawn_item(
        &mut h,
        ItemStack::of(
            plank_items::ItemId::from_name("minecraft:bread").unwrap(),
            5,
        ),
    );
    h.mob(|cx| super::pick_up_item(cx, id));
    assert_eq!(item_count(&h, "minecraft:bread"), 5);
}

#[test]
fn m11e_bf_pickup_respects_the_cancelled_event() {
    let mut h = harness();
    let hooks = hooked(&mut h);
    hooks.answer(HookId::EntityPickupItem, Answer::Cancel);
    let id = spawn_item(
        &mut h,
        ItemStack::of(
            plank_items::ItemId::from_name("minecraft:bread").unwrap(),
            5,
        ),
    );
    h.mob(|cx| super::pick_up_item(cx, id));
    assert_eq!(item_count(&h, "minecraft:bread"), 0);
}

#[test]
fn m11e_bf_share_throws_half_a_stack() {
    let mut h = harness();
    give(&mut h, "minecraft:bread", 40);
    let target = Vec3::new(2.5, 64.0, 0.5);
    h.mob(|cx| super::throw_half_stack(cx, |stack| !stack.is_empty(), target));
    assert_eq!(item_count(&h, "minecraft:bread"), 20);
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 1);
    assert_eq!(thrown[0].count(), 20);
}

#[test]
fn m11e_bf_share_throws_only_the_excess_past_twenty_four() {
    let mut h = harness();
    let bread = plank_items::ItemId::from_name("minecraft:bread").unwrap();
    // Slot 0 stays empty, slot 1 holds a stack at the skip threshold and
    // slot 2 one above it, slot 3 is never reached.
    with_villager(&mut h, |state| {
        state.inventory.set_item(1, ItemStack::of(bread, 24));
        state.inventory.set_item(2, ItemStack::of(bread, 30));
        state.inventory.set_item(3, ItemStack::of(bread, 40));
    });
    let target = Vec3::new(2.5, 64.0, 0.5);
    let mut seen: Vec<i32> = Vec::new();
    h.mob(|cx| {
        super::throw_half_stack(
            cx,
            |stack| {
                seen.push(stack.count());
                stack.item() == bread
            },
            target,
        );
    });
    // The predicate only sees the non-empty stacks before the throw, in slot order.
    assert_eq!(seen, [24, 30]);
    assert_eq!(item_count(&h, "minecraft:bread"), 24 + 24 + 40);
    let thrown = dropped(&h);
    assert_eq!(thrown.len(), 1);
    assert_eq!(thrown[0].count(), 6, "only the part above twenty-four goes");
}

/// The farmer's hand changes are announced: bone meal is not equippable, so both taking it
/// and putting it away are `unequip` (`onEquipItem`).
#[test]
fn bone_meal_in_the_farmers_hand_is_announced() {
    use crate::world::game_event::GameEvent;

    fn hand_events(h: &mut Harness) -> Vec<GameEvent> {
        h.world
            .take_game_events()
            .into_iter()
            .map(|post| post.event)
            .filter(|event| [GameEvent::EQUIP, GameEvent::UNEQUIP].contains(event))
            .collect()
    }

    let mut h = harness();
    h.world.put(BlockPos::new(0, 63, 0), aged("wheat", 0));
    give(&mut h, "minecraft:bone_meal", 2);
    set_tick_count(&mut h, 10);
    h.world.listen(BlockPos::new(0, 67, 0), 16);
    let mut memories = memories();
    let mut kind = VillagerBehavior::USE_BONEMEAL;
    assert!(h.run(|cx| kind.check_extra(cx, &mut memories)));
    h.world.take_game_events();
    h.run(|cx| kind.start(cx, &mut memories, 50));
    assert_eq!(hand_events(&mut h), [GameEvent::UNEQUIP]);
    h.run(|cx| kind.stop(cx, &mut memories, 51));
    assert_eq!(hand_events(&mut h), [GameEvent::UNEQUIP]);
}
