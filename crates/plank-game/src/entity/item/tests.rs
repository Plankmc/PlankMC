//! Item entities: spawning, the tick, merging, damage, despawn, pickup and hoppers (D13, D14).

use std::cell::Cell;
use std::sync::Arc;

use plank_data::blocks::default_state;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::Compound;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::block_entity::LiveState;
use crate::container::insert::testing::{container, stack, summary, sw};
use crate::entity::events::EntityEvent;
use crate::entity::tick_entities;
use crate::world::memory::MemoryWorld;

thread_local! {
    static FLUIDS: Cell<Option<FluidHeights>> = const { Cell::new(None) };
    static FLUID_CALLS: Cell<u32> = const { Cell::new(0) };
}

/// The test stand-in for CF's fluid pass, when set: counts the calls.
pub(super) fn fluid_override() -> Option<FluidHeights> {
    let heights = FLUIDS.with(Cell::get)?;
    FLUID_CALLS.with(|c| c.set(c.get() + 1));
    Some(heights)
}

fn set_fluids(heights: Option<FluidHeights>) {
    FLUIDS.with(|f| f.set(heights));
    FLUID_CALLS.with(|c| c.set(0));
}

fn fluid_calls() -> u32 {
    FLUID_CALLS.with(Cell::get)
}

fn st(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn named(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn stone(count: i32) -> ItemStack {
    named("minecraft:stone", count)
}

fn custom_named(mut stack: ItemStack) -> ItemStack {
    stack.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(plank_items::components::text::Text::literal("x"))),
    );
    stack
}

/// A grass floor at y = −61 over x, z in −2..=20.
fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -2..=20 {
        for z in -2..=20 {
            world.put(BlockPos::new(x, -61, z), st("minecraft:grass_block"));
        }
    }
    world
}

/// Adds an item with `stack` at `pos` and motion `motion`, pickup delay `delay`.
fn add(
    world: &mut MemoryWorld,
    pos: [f64; 3],
    motion: [f64; 3],
    stack: ItemStack,
    delay: i32,
) -> i32 {
    let id = world.context().entity_ids.next();
    let spawn = SpawnSpec {
        pos,
        motion,
        pickup_delay: delay,
        thrower: None,
    };
    let uuid = 0x1000 + u128::from(id.unsigned_abs());
    add_fresh_entity(world, new_entity(id, uuid, stack, &spawn, 0.0))
}

fn base(world: &MemoryWorld, id: i32) -> &EntityBase {
    &world.context_ref().entities.get(id).unwrap().base
}

fn base_mut(world: &mut MemoryWorld, id: i32) -> &mut EntityBase {
    &mut world.context().entities.get_mut(id).unwrap().base
}

fn item(world: &MemoryWorld, id: i32) -> &ItemEntity {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Item(item) => item,
        _ => panic!("not an item"),
    }
}

fn kind_mut(world: &mut MemoryWorld, id: i32) -> &mut ItemEntity {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Item(item) => item,
        _ => panic!("not an item"),
    }
}

fn exists(world: &MemoryWorld, id: i32) -> bool {
    world.context_ref().entities.get(id).is_some()
}

fn count(world: &MemoryWorld, id: i32) -> i32 {
    item(world, id).stack().count()
}

fn steps(world: &mut MemoryWorld, n: u32) {
    for _ in 0..n {
        tick_entities(world, &mut crate::entity::players::NoPlayers);
    }
}

/// An inventory with room for `room` more items of anything.
struct Room {
    room: i32,
    taken: Vec<ItemStack>,
}

impl PickupTarget for Room {
    fn add_item(&mut self, stack: &mut ItemStack) -> bool {
        let moved = stack.count().min(self.room);
        if moved == 0 {
            return false;
        }
        self.room -= moved;
        self.taken.push(stack.split(moved));
        true
    }
}

// =============================================================================================
// Spawning and pickup (kept from M7)
// =============================================================================================

#[test]
fn java_random_matches_java_util_random() {
    // `new Random(0).nextDouble()` and `nextFloat()`, well-known values.
    let mut random = JavaRandom::new(0);
    assert!((random.next_double() - 0.730_967_787_376_657).abs() < 1e-15);
    let mut random = JavaRandom::new(0);
    assert!((random.next_float() - 0.730_967_76).abs() < 1e-7);
}

#[test]
fn mth_tables_match_the_unit_circle() {
    for i in 0..64_u8 {
        let a = f32::from(i) * 0.1;
        assert!((crate::util::mth::sin(a) - a.sin()).abs() < 1e-3);
        assert!((crate::util::mth::cos(a) - a.cos()).abs() < 1e-3);
    }
}

#[test]
fn spawn_rules_delays_and_new_records() {
    let mut random = JavaRandom::new(9);
    let spawn = player_drop(
        [0.0, 64.0, 0.0],
        64.0 + 1.62,
        (0.0, 0.0),
        false,
        Some(42),
        &mut random,
    );
    assert_eq!(spawn.pickup_delay, THROWN_PICKUP_DELAY);
    assert!((spawn.pos[1] - (65.62 - f64::from(0.3_f32))).abs() < 1e-9);
    // Facing south (yaw 0): thrown towards +z, slightly up.
    assert!(spawn.motion[2] > 0.25 && spawn.motion[2] < 0.33);
    assert!(spawn.motion[0].abs() < 0.03);
    let drop = pop_resource(BlockPos::new(0, 64, 0), &mut random);
    assert_eq!(drop.pickup_delay, DEFAULT_PICKUP_DELAY);
    assert!((drop.pos[1] - 64.0).abs() <= 0.5);
    // The constructor draws the motion later, after the UUID and the yaw.
    assert!(drop.motion[0].is_nan());
    let entity = new_entity(3, 7, stone(2), &spawn, 45.0);
    assert_eq!(entity.base.type_id, item_type_id());
    assert_eq!((entity.base.width, entity.base.height), (0.25, 0.25));
    assert_eq!(entity.base.yaw, 45.0);
    let EntityKind::Item(item) = &entity.kind else {
        panic!("not an item");
    };
    assert_eq!(item.thrower, Some(42));
    assert_eq!(item.health, DEFAULT_HEALTH);
    // The stack goes out again with the first tracker update (D8).
    assert!(item.data_dirty);
}

#[test]
fn container_scatter_splits_into_pieces() {
    let mut random = JavaRandom::new(11);
    let pieces = container_scatter([3.0, 64.0, -5.0], stone(64), &mut random);
    let total: i32 = pieces.iter().map(|(_, s)| s.count()).sum();
    assert_eq!(total, 64);
    for (spec, piece) in &pieces {
        assert!((1..=30).contains(&piece.count()));
        assert!(spec.pos[0] >= 3.125 && spec.pos[0] <= 3.875);
        assert_eq!(spec.pickup_delay, 0);
    }
}

#[test]
fn player_drop_draws_stay_pinned() {
    // The constructor's motion draws come first, then the branch draws in their own order;
    // the exact seeded values and the total draw count are behaviour.
    for (seed, heading, tilt) in [
        (9_i64, 0.0_f32, 0.0_f32),
        (1234, 137.5, -42.25),
        (-77, -179.0, 89.0),
    ] {
        let mut random = JavaRandom::new(seed);
        let spawn = player_drop(
            [1.0, 64.0, -2.0],
            65.62,
            (heading, tilt),
            false,
            Some(42),
            &mut random,
        );
        let mut expect = JavaRandom::new(seed);
        let _ = expect.next_double();
        let _ = expect.next_double();
        let to_radians = std::f32::consts::PI / 180.0;
        let sin_x = crate::util::mth::sin(tilt * to_radians);
        let cos_x = crate::util::mth::cos(tilt * to_radians);
        let sin_y = crate::util::mth::sin(heading * to_radians);
        let cos_y = crate::util::mth::cos(heading * to_radians);
        let direction = expect.next_float() * std::f32::consts::TAU;
        let power = 0.02 * expect.next_float();
        let spread = (expect.next_float() - expect.next_float()) * 0.1;
        let motion = [
            f64::from(-sin_y * cos_x * 0.3) + f64::from(direction).cos() * f64::from(power),
            f64::from(-sin_x * 0.3 + 0.1 + spread),
            f64::from(cos_y * cos_x * 0.3) + f64::from(direction).sin() * f64::from(power),
        ];
        assert_eq!(spawn.motion, motion, "thrown seed {seed}");
        assert_eq!(spawn.pos, [1.0, 65.62 - f64::from(0.3_f32), -2.0]);
        assert_eq!(
            random.next_double().to_bits(),
            expect.next_double().to_bits(),
            "thrown draw count seed {seed}"
        );
        // The random scatter branch draws in its own order after the constructor's.
        let mut random = JavaRandom::new(seed);
        let spawn = player_drop(
            [1.0, 64.0, -2.0],
            65.62,
            (heading, tilt),
            true,
            None,
            &mut random,
        );
        let mut expect = JavaRandom::new(seed);
        let _ = expect.next_double();
        let _ = expect.next_double();
        let power = expect.next_float() * 0.5;
        let direction = expect.next_float() * std::f32::consts::TAU;
        let motion = [
            f64::from(-crate::util::mth::sin(direction) * power),
            f64::from(0.2_f32),
            f64::from(crate::util::mth::cos(direction) * power),
        ];
        assert_eq!(spawn.motion, motion, "random seed {seed}");
        assert_eq!(
            random.next_double().to_bits(),
            expect.next_double().to_bits(),
            "random draw count seed {seed}"
        );
    }
}

#[test]
fn pop_resource_draws_stay_pinned() {
    // Three jitter draws in x, y, z order around the block centre, the y one lowered by
    // half the item height last.
    for (seed, at) in [
        (5_i64, BlockPos::new(0, 64, 0)),
        (-3, BlockPos::new(-12, 70, 9)),
    ] {
        let mut random = JavaRandom::new(seed);
        let spawn = pop_resource(at, &mut random);
        let mut expect = JavaRandom::new(seed);
        let half_height = SIZE / 2.0;
        let x = f64::from(at.x) + 0.5 + expect.next_double_between(-0.25, 0.25);
        let y = f64::from(at.y) + 0.5 + expect.next_double_between(-0.25, 0.25) - half_height;
        let z = f64::from(at.z) + 0.5 + expect.next_double_between(-0.25, 0.25);
        assert_eq!(spawn.pos, [x, y, z], "seed {seed}");
        assert!(spawn.motion.iter().all(|v| v.is_nan()));
        assert_eq!(spawn.pickup_delay, DEFAULT_PICKUP_DELAY);
        assert_eq!(spawn.thrower, None);
        assert_eq!(
            random.next_double().to_bits(),
            expect.next_double().to_bits(),
            "draw count seed {seed}"
        );
    }
}

#[test]
fn shared_flag_byte_rules() {
    let mut world = MemoryWorld::new();
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], stone(1), 0);
    let base = base_mut(&mut world, id);
    // An absent slot reads as zero: clearing it stores nothing (the slot stays absent).
    set_shared_flag(base, 0, false);
    assert_eq!(base.data.get(DATA_SHARED_FLAGS), None);
    set_shared_flag(base, 2, true);
    assert_eq!(base.data.get(DATA_SHARED_FLAGS), Some(&DataValue::Byte(4)));
    // Setting an already-set bit stores nothing: no dirty bit after packing.
    let _packed = base.data.pack_dirty();
    set_shared_flag(base, 2, true);
    assert!(!base.data.is_dirty_at(DATA_SHARED_FLAGS));
    set_shared_flag(base, 5, true);
    assert_eq!(base.data.get(DATA_SHARED_FLAGS), Some(&DataValue::Byte(36)));
    set_shared_flag(base, 2, false);
    assert_eq!(base.data.get(DATA_SHARED_FLAGS), Some(&DataValue::Byte(32)));
    // A non-byte value reads as zero.
    base.data.set(DATA_SHARED_FLAGS, DataValue::Int(9));
    set_shared_flag(base, 1, true);
    assert_eq!(base.data.get(DATA_SHARED_FLAGS), Some(&DataValue::Byte(2)));
}

#[test]
fn pickup_owner_delay_and_partial() {
    let mut world = floor_world();
    let id = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], stone(12), 1);
    let mut room = Room {
        room: 5,
        taken: Vec::new(),
    };
    let record = world.context().entities.get_mut(id).unwrap();
    assert_eq!(try_pickup(record, 1, &mut room), None, "delay 1");
    if let EntityKind::Item(kind) = &mut record.kind {
        kind.pickup_delay = 0;
        kind.owner = Some(2);
        kind.data_dirty = false;
    }
    assert_eq!(try_pickup(record, 1, &mut room), None, "someone else's");
    // The reported amount is the count before the pickup (vanilla), shrunk in place.
    assert_eq!(try_pickup(record, 2, &mut room), Some(12));
    assert_eq!(room.taken, vec![stone(5)]);
    if let EntityKind::Item(kind) = &record.kind {
        assert_eq!(kind.stack().count(), 7);
        assert!(!kind.data_dirty);
    }
    assert_eq!(try_pickup(record, 2, &mut room), None, "full");
}

/// A target that takes part of the stack and then reports no progress, like `Inventory.add`
/// when the inventory fills up in the middle of a stack: the last round inserted nothing.
struct LastRoundNoProgress {
    room: i32,
    taken: Vec<ItemStack>,
}

impl PickupTarget for LastRoundNoProgress {
    fn add_item(&mut self, stack: &mut ItemStack) -> bool {
        let moved = stack.count().min(self.room);
        if moved == 0 {
            return false;
        }
        self.room -= moved;
        self.taken.push(stack.split(moved));
        false
    }
}

#[test]
fn pickup_keeps_the_remainder_when_the_last_round_makes_no_progress() {
    let mut world = floor_world();
    let id = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], stone(12), 0);
    let mut room = LastRoundNoProgress {
        room: 5,
        taken: Vec::new(),
    };
    let record = world.context().entities.get_mut(id).unwrap();
    // The source reports a pickup only when `add` returns true; the world stack keeps what
    // did not fit anyway (vanilla passes the live stack).
    assert_eq!(try_pickup(record, 1, &mut room), None);
    assert_eq!(room.taken, vec![stone(5)]);
    assert_eq!(count(&world, id), 7);
}

// =============================================================================================
// The tick
// =============================================================================================

#[test]
fn tick_steps_in_order() {
    let mut world = floor_world();
    let id = add(&mut world, [0.5, -55.0, 0.5], [0.0; 3], stone(1), 3);
    kind_mut(&mut world, id).data_dirty = false;
    base_mut(&mut world, id).remaining_fire_ticks = 40;
    steps(&mut world, 1);
    let b = base(&world, id);
    // The base tick first: 40 fire ticks hurt by `on_fire` (40 % 20 == 0), then one less.
    assert_eq!(b.remaining_fire_ticks, 39);
    assert_eq!(item(&world, id).health, 4);
    assert!(b.sync_velocity, "a hurt marks the motion for the viewers");
    assert_eq!(b.data.get(0), Some(&DataValue::Byte(1)), "on fire");
    // Then the delay, gravity, the move, drag; the age.
    assert_eq!(item(&world, id).pickup_delay, 2);
    assert_eq!(b.old_pos, Vec3::new(0.5, -55.0, 0.5));
    assert_eq!(b.pos.y, -55.04);
    assert_eq!(b.motion.y, -0.04 * f64::from(0.98_f32));
    assert_eq!(item(&world, id).age, 1);
    assert_eq!(b.tick_count, 1);
    // It falls to the floor and rests there; the fire burns out after 20 and 0... ticks.
    steps(&mut world, 60);
    let b = base(&world, id);
    assert!(b.on_ground);
    assert_eq!(b.pos.y, -60.0);
    assert_eq!(item(&world, id).pickup_delay, 0);
    assert_eq!(item(&world, id).health, 3, "hurt at 40 and 20 fire ticks");
    // Burnt out: 0 or the non-living -1 once the contact pass clears the fire (CF).
    assert!(b.remaining_fire_ticks <= 0, "{}", b.remaining_fire_ticks);
    assert_eq!(
        b.data.get(0),
        Some(&DataValue::Byte(0)),
        "no longer on fire"
    );
}

#[test]
fn double_fluid_update() {
    let mut world = floor_world();
    let id = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], stone(1), 0);
    steps(&mut world, 3);
    base_mut(&mut world, id).needs_sync = false;
    set_fluids(Some(FluidHeights {
        water: 0.05,
        lava: 0.0,
        in_water: 0.05 > 0.0,
        in_lava: 0.0 > 0.0,
    }));
    steps(&mut world, 1);
    // One update in the base tick, one after the age.
    assert_eq!(fluid_calls(), 2);
    // In a fluid: the second update asks the tracker for a sync.
    assert!(base(&world, id).needs_sync);
    set_fluids(None);
}

#[test]
fn float_in_water_and_lava() {
    let mut world = MemoryWorld::new();
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.2, -0.1, 0.1], stone(1), 0);
    let drag = f64::from(0.98_f32);
    set_fluids(Some(FluidHeights {
        water: 0.2,
        lava: 0.0,
        in_water: 0.2 > 0.0,
        in_lava: 0.0 > 0.0,
    }));
    steps(&mut world, 1);
    let m = base(&world, id).motion;
    let w = f64::from(0.99_f32);
    assert_eq!(m.x, 0.2 * w * drag);
    assert_eq!(m.y, (-0.1 + f64::from(5.0e-4_f32)) * drag);
    assert_eq!(m.z, 0.1 * w * drag);
    // Rising faster than 0.06: no lift, and no gravity in water.
    base_mut(&mut world, id).motion = Vec3::new(0.0, 0.1, 0.0);
    steps(&mut world, 1);
    assert_eq!(base(&world, id).motion.y, 0.1 * drag);
    // Lava (× 0.95, the same lift).
    set_fluids(Some(FluidHeights {
        water: 0.0,
        lava: 0.3,
        in_water: 0.0 > 0.0,
        in_lava: 0.3 > 0.0,
    }));
    base_mut(&mut world, id).motion = Vec3::new(0.2, 0.0, 0.0);
    steps(&mut world, 1);
    let m = base(&world, id).motion;
    assert_eq!(m.x, 0.2 * f64::from(0.95_f32) * drag);
    assert_eq!(m.y, f64::from(5.0e-4_f32) * drag);
    // Water no deeper than 0.1: gravity.
    set_fluids(Some(FluidHeights {
        water: 0.1,
        lava: 0.0,
        in_water: 0.1 > 0.0,
        in_lava: 0.0 > 0.0,
    }));
    base_mut(&mut world, id).motion = Vec3::ZERO;
    steps(&mut world, 1);
    assert_eq!(base(&world, id).motion.y, -0.04 * drag);
    set_fluids(None);
}

#[test]
fn rest_rule_mod_4() {
    for skip in 0..4 {
        let mut world = floor_world();
        for _ in 0..skip {
            world.context().entity_ids.next();
        }
        let id = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], stone(1), 0);
        steps(&mut world, 1);
        assert!(base(&world, id).on_ground);
        // S7: on the ground the motion runs 0, −0.04, −0.08, −0.12, 0 (gravity piles up while
        // resting; the move on `(tick_count + id) % 4 == 0` clears it).
        let mut seen = Vec::new();
        for _ in 0..8 {
            steps(&mut world, 1);
            let b = base(&world, id);
            seen.push(((b.tick_count + id) % 4 == 0, b.motion.y));
            assert_eq!(b.pos.y, -60.0);
        }
        for window in seen.windows(2) {
            let ((_, before), (moved, after)) = (window[0], window[1]);
            if moved {
                assert_eq!(after, 0.0, "{seen:?}");
            } else {
                assert!((after - (before - 0.04)).abs() < 1e-12, "{seen:?}");
            }
        }
    }
}

#[test]
fn despawn_6000_and_specials() {
    let mut world = MemoryWorld::new();
    let old = add(&mut world, [0.5, 100.0, 0.5], [0.0; 3], stone(1), 0);
    kind_mut(&mut world, old).age = LIFETIME - 2;
    let forever = add(
        &mut world,
        [4.5, 100.0, 0.5],
        [0.0; 3],
        stone(1),
        INFINITE_PICKUP_DELAY,
    );
    kind_mut(&mut world, forever).age = INFINITE_LIFETIME;
    let empty = add(&mut world, [8.5, 100.0, 0.5], [0.0; 3], stone(1), 0);
    *kind_mut(&mut world, empty).stack_mut() = ItemStack::EMPTY;
    world.context().events.entities.take();
    steps(&mut world, 1);
    assert_eq!(item(&world, old).age, LIFETIME - 1);
    assert!(!exists(&world, empty), "an empty stack is discarded");
    steps(&mut world, 1);
    assert!(!exists(&world, old), "discarded at 6000");
    let removed: Vec<i32> = world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|e| match e {
            EntityEvent::Removed { id, reason } => {
                assert_eq!(reason, RemovalReason::Discarded);
                Some(id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(removed, [empty, old]);
    steps(&mut world, 10);
    assert_eq!(item(&world, forever).age, INFINITE_LIFETIME);
    assert_eq!(item(&world, forever).pickup_delay, INFINITE_PICKUP_DELAY);
    // Paper's inactive tick counts and despawns too.
    kind_mut(&mut world, forever).age = LIFETIME - 1;
    inactive_tick(&mut world, forever);
    assert!(!exists(&world, forever));
    // 64 blocks below the world.
    let fallen = add(&mut world, [0.5, -200.0, 0.5], [0.0; 3], stone(1), 0);
    steps(&mut world, 1);
    assert!(!exists(&world, fallen));
}

// =============================================================================================
// Merging
// =============================================================================================

#[test]
fn merge_cadence_2_or_40() {
    // Resting pairs merge on tick count 40, never before.
    let mut world = floor_world();
    let a = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], stone(10), 0);
    let b = add(&mut world, [0.8, -60.0, 0.5], [0.0; 3], stone(10), 0);
    steps(&mut world, 39);
    assert_eq!((count(&world, a), count(&world, b)), (10, 10));
    steps(&mut world, 1);
    assert!(!exists(&world, a));
    assert_eq!(count(&world, b), 20);

    // A block crossing checks on the same tick only when its tick count is even (S3).
    for (tick_count, merges) in [(1, true), (2, false)] {
        let mut world = MemoryWorld::new();
        let mover = add(&mut world, [0.95, 70.0, 0.5], [0.1, 0.0, 0.0], stone(3), 0);
        let still = add(&mut world, [1.3, 70.0, 0.5], [0.0; 3], stone(5), 0);
        for id in [mover, still] {
            let b = base_mut(&mut world, id);
            b.no_gravity = true;
            b.tick_count = tick_count;
        }
        steps(&mut world, 1);
        assert_eq!(
            !exists(&world, mover),
            merges,
            "tick count {}",
            tick_count + 1
        );
        if merges {
            assert_eq!(count(&world, still), 8);
        }
    }
}

#[test]
fn merge_smaller_into_larger_ties() {
    let mut world = floor_world();
    let pairs = [(10, 10), (10, 20), (20, 10)];
    let mut ids = Vec::new();
    for (row, (first, second)) in pairs.into_iter().enumerate() {
        let z = 0.5 + 3.0 * f64::from(u8::try_from(row).unwrap());
        let a = add(&mut world, [0.5, -60.0, z], [0.0; 3], stone(first), 0);
        let b = add(&mut world, [0.8, -60.0, z], [0.0; 3], stone(second), 0);
        ids.push((a, b));
    }
    steps(&mut world, 40);
    // A tie: the ticking (first) item is absorbed into its partner.
    assert!(!exists(&world, ids[0].0));
    assert_eq!(count(&world, ids[0].1), 20);
    // The smaller is absorbed whichever ticks.
    assert!(!exists(&world, ids[1].0));
    assert_eq!(count(&world, ids[1].1), 30);
    assert!(!exists(&world, ids[2].1));
    assert_eq!(count(&world, ids[2].0), 30);
}

#[test]
fn merge_carries_delay_and_age() {
    let mut world = floor_world();
    let sand = |n| named("minecraft:sand", n);
    let a = add(&mut world, [0.5, -60.0, 0.5], [0.0; 3], sand(5), 200);
    kind_mut(&mut world, a).age = 100;
    let b = add(&mut world, [0.8, -60.0, 0.5], [0.0; 3], sand(5), 50);
    kind_mut(&mut world, b).age = 500;
    steps(&mut world, 40);
    assert!(!exists(&world, a));
    // The absorbed item's delay (200 − 40) and age (100 + 39: absorbed before its own count),
    // then the survivor's own tick.
    assert_eq!(item(&world, b).pickup_delay, 159);
    assert_eq!(item(&world, b).age, 140);
}

#[test]
fn merge_needs_same_components_owner() {
    let mut world = floor_world();
    let c1 = add(
        &mut world,
        [0.5, -60.0, 0.5],
        [0.0; 3],
        custom_named(stone(10)),
        0,
    );
    let c2 = add(&mut world, [0.8, -60.0, 0.5], [0.0; 3], stone(10), 0);
    let o1 = add(&mut world, [0.5, -60.0, 4.5], [0.0; 3], stone(10), 0);
    let o2 = add(&mut world, [0.8, -60.0, 4.5], [0.0; 3], stone(10), 0);
    kind_mut(&mut world, o1).owner = Some(9);
    let f1 = add(&mut world, [0.5, -60.0, 8.5], [0.0; 3], stone(60), 0);
    let f2 = add(&mut world, [0.8, -60.0, 8.5], [0.0; 3], stone(10), 0);
    let i1 = add(
        &mut world,
        [0.5, -60.0, 12.5],
        [0.0; 3],
        stone(10),
        INFINITE_PICKUP_DELAY,
    );
    let i2 = add(
        &mut world,
        [0.8, -60.0, 12.5],
        [0.0; 3],
        stone(10),
        INFINITE_PICKUP_DELAY,
    );
    steps(&mut world, 85);
    for id in [c1, c2, o1, o2, f1, f2, i1, i2] {
        assert!(exists(&world, id), "{id} merged");
    }
    assert!(!are_mergeable(&stone(60), &stone(10)), "over the maximum");
    assert!(are_mergeable(&stone(54), &stone(10)));
}

/// S3's second run: `eq` 10 + 10, `b` 10 then 20, `b2` 20 then 10, `c` named + plain, `inf`
/// with delay 32767, `e` 5 + 5 sand (`Age` 100 / delay 200, `Age` 500 / delay 50); 85 ticks.
#[test]
fn merge_matches_s3() {
    let mut world = floor_world();
    let mut row = 0.5;
    let mut pair = |world: &mut MemoryWorld, a: ItemStack, b: ItemStack, delay: i32| {
        let first = add(world, [0.5, -60.0, row], [0.0; 3], a, delay);
        let second = add(world, [0.8, -60.0, row], [0.0; 3], b, delay);
        row += 3.0;
        (first, second)
    };
    let dirt = |n| named("minecraft:dirt", n);
    let eq = pair(&mut world, dirt(10), dirt(10), 6000);
    let b = pair(&mut world, dirt(10), dirt(20), 6000);
    let b2 = pair(&mut world, dirt(20), dirt(10), 6000);
    let c = pair(&mut world, custom_named(dirt(10)), dirt(10), 6000);
    let inf = pair(&mut world, dirt(10), dirt(10), INFINITE_PICKUP_DELAY);
    let sand = |n| named("minecraft:sand", n);
    let e = pair(&mut world, sand(5), sand(5), 200);
    kind_mut(&mut world, e.0).age = 100;
    kind_mut(&mut world, e.1).age = 500;
    kind_mut(&mut world, e.1).pickup_delay = 50;
    steps(&mut world, 39);
    assert!(
        exists(&world, eq.0) && exists(&world, eq.1),
        "nothing before 40"
    );
    steps(&mut world, 46);
    assert!(!exists(&world, eq.0));
    assert_eq!(count(&world, eq.1), 20);
    assert!(!exists(&world, b.0));
    assert_eq!(count(&world, b.1), 30);
    assert!(!exists(&world, b2.1));
    assert_eq!(count(&world, b2.0), 30);
    assert!(exists(&world, c.0) && exists(&world, c.1));
    assert!(exists(&world, inf.0) && exists(&world, inf.1));
    assert!(!exists(&world, e.0));
    assert_eq!(item(&world, e.1).age, 185);
    assert_eq!(item(&world, e.1).pickup_delay, 114);
}

// =============================================================================================
// Damage
// =============================================================================================

#[test]
fn damage_health_5() {
    let mut world = MemoryWorld::new();
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], stone(1), 0);
    let fire = DamageSource::of("minecraft:in_fire");
    for health in [4, 3, 2, 1] {
        assert!(hurt(&mut world, id, &fire, 1.0));
        assert_eq!(item(&world, id).health, health);
    }
    assert!(base(&world, id).sync_velocity);
    assert!(hurt(&mut world, id, &fire, 1.0));
    assert!(!exists(&world, id), "discarded at 0");
    assert!(!hurt(&mut world, id, &fire, 1.0), "already removed");
    // The health is truncated.
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], stone(1), 0);
    assert!(hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:cactus"),
        1.5
    ));
    assert_eq!(item(&world, id).health, 3);
    // Invulnerable items refuse everything but sources that bypass it.
    base_mut(&mut world, id).invulnerable = true;
    assert!(!hurt(&mut world, id, &fire, 1.0));
    assert!(hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:generic_kill"),
        1.0
    ));
    assert_eq!(item(&world, id).health, 2);
}

/// `ItemEntity.hurtServer`: an accepted hurt posts `entity_damage` at the item with the
/// causing entity, between the health drop and the discard at 0; a refused hurt posts
/// nothing.
#[test]
fn hurt_posts_entity_damage() {
    use crate::entity::EntityRef;
    use crate::world::game_event::GameEvent;

    let mut world = MemoryWorld::new();
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], stone(1), 0);
    world.listen(plank_types::BlockPos::new(0, 70, 0), 16);
    let mut cactus = DamageSource::of("minecraft:cactus");
    cactus.causing = Some(EntityRef::Player(5));
    assert!(hurt(&mut world, id, &cactus, 1.0));
    let posts = world.take_game_events();
    assert_eq!(
        posts.iter().map(|post| post.event).collect::<Vec<_>>(),
        [GameEvent::ENTITY_DAMAGE]
    );
    assert_eq!(posts[0].origin, Vec3::new(0.5, 70.0, 0.5));
    assert_eq!(posts[0].context.source, Some(EntityRef::Player(5)));

    base_mut(&mut world, id).invulnerable = true;
    assert!(!hurt(&mut world, id, &cactus, 1.0));
    assert!(
        world.take_game_events().is_empty(),
        "a refused hurt is silent"
    );
    base_mut(&mut world, id).invulnerable = false;
    // The destroying hurt posts before the discard.
    assert!(hurt(&mut world, id, &cactus, 99.0));
    assert!(!exists(&world, id));
    assert_eq!(
        world
            .take_game_events()
            .iter()
            .map(|post| post.event)
            .collect::<Vec<_>>(),
        [GameEvent::ENTITY_DAMAGE]
    );
}

#[test]
fn damage_resistant_tags() {
    let mut world = MemoryWorld::new();
    let netherite = named("minecraft:netherite_ingot", 1);
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], netherite.clone(), 0);
    for kind in ["minecraft:in_fire", "minecraft:on_fire", "minecraft:lava"] {
        assert!(
            !hurt(&mut world, id, &DamageSource::of(kind), 4.0),
            "{kind}"
        );
    }
    assert_eq!(item(&world, id).health, 5);
    assert!(hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:cactus"),
        1.0
    ));
    assert!(!can_be_hurt_by(&netherite, "minecraft:in_fire"));
    assert!(can_be_hurt_by(&stone(1), "minecraft:in_fire"));
    // Fire immune: no lava hurt and no fire ticks.
    lava_hurt(&mut world, id);
    assert_eq!(item(&world, id).health, 4);
    assert_eq!(base(&world, id).remaining_fire_ticks, 0);
}

#[test]
fn shulker_box_spills() {
    let mut world = MemoryWorld::new();
    let slot = |slot: i32, id: &str, count: i32| {
        plank_nbt::Tag::Compound(
            Compound::new()
                .with("slot", slot)
                .with("item", Compound::new().with("id", id).with("count", count)),
        )
    };
    let nbt = Compound::new()
        .with("id", "minecraft:shulker_box")
        .with("count", 1_i32)
        .with(
            "components",
            Compound::new().with(
                "minecraft:container",
                plank_nbt::Tag::List(vec![
                    slot(0, "minecraft:dirt", 3),
                    slot(4, "minecraft:stone", 2),
                ]),
            ),
        );
    let shulker = ItemStack::from_nbt(&nbt).unwrap();
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], shulker, 0);
    world.context().events.entities.take();
    assert!(hurt(
        &mut world,
        id,
        &DamageSource::of("minecraft:cactus"),
        5.0
    ));
    assert!(!exists(&world, id));
    let events = world.context().events.entities.take();
    let spawned: Vec<i32> = events
        .iter()
        .filter_map(|e| match e {
            EntityEvent::Spawned { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(spawned.len(), 2);
    assert_eq!(
        events.last(),
        Some(&EntityEvent::Removed {
            id,
            reason: RemovalReason::Discarded
        })
    );
    let first = item(&world, spawned[0]);
    assert_eq!(first.stack().item().name(), "minecraft:dirt");
    assert_eq!(first.stack().count(), 3);
    assert_eq!(first.pickup_delay, 0);
    let second = item(&world, spawned[1]);
    assert_eq!(second.stack().item().name(), "minecraft:stone");
    assert_eq!(base(&world, spawned[1]).pos, Vec3::new(0.5, 70.0, 0.5));
}

#[test]
fn lava_burn_sound_cadence() {
    let burn = crate::blocks::sign::sound_id("minecraft:entity.generic.burn").unwrap();
    let sounds = |world: &mut MemoryWorld| {
        world
            .context()
            .events
            .entities
            .take()
            .into_iter()
            .filter(|e| match e {
                EntityEvent::Sound {
                    sound,
                    source,
                    volume,
                    pitch,
                    ..
                } if *sound == burn => {
                    assert_eq!(*source, SoundSource::Ambient);
                    assert_eq!(*volume, 0.4);
                    assert!((2.0..2.4).contains(pitch));
                    true
                }
                _ => false,
            })
            .count()
    };
    let mut world = MemoryWorld::new();
    let planks = || named("minecraft:oak_planks", 1);
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], planks(), 0);
    base_mut(&mut world, id).tick_count = 1;
    lava_hurt(&mut world, id);
    assert_eq!(item(&world, id).health, 1);
    assert_eq!(base(&world, id).remaining_fire_ticks, 300);
    assert_eq!(sounds(&mut world), 0, "S5: none on the first tick");
    base_mut(&mut world, id).tick_count = 2;
    lava_hurt(&mut world, id);
    assert!(!exists(&world, id));
    assert_eq!(sounds(&mut world), 1, "one on the killing tick");
    // Every tenth tick count otherwise.
    let id = add(&mut world, [0.5, 70.0, 0.5], [0.0; 3], planks(), 0);
    base_mut(&mut world, id).tick_count = 10;
    lava_hurt(&mut world, id);
    assert!(exists(&world, id));
    assert_eq!(sounds(&mut world), 1);
}

// =============================================================================================
// Hoppers
// =============================================================================================

fn hopper(world: &mut MemoryWorld, pos: BlockPos, contents: &[(i8, ItemStack)]) {
    let state = sw("hopper", &[("facing", "down"), ("enabled", "true")]);
    container(world, pos, state, "hopper", contents);
}

fn cooldown(world: &mut MemoryWorld, pos: BlockPos) -> i32 {
    crate::block_entity::ensure(world, pos).unwrap();
    match &world.context_ref().block_entities.get(pos).unwrap().state {
        LiveState::Hopper(_, keys) => keys.cooldown,
        _ => panic!("not a hopper"),
    }
}

fn set_cooldown(world: &mut MemoryWorld, pos: BlockPos, value: i32) {
    crate::block_entity::ensure(world, pos).unwrap();
    if let Some(LiveState::Hopper(_, keys)) = world
        .context()
        .block_entities
        .get_mut(pos)
        .map(|live| &mut live.state)
    {
        keys.cooldown = value;
    }
}

fn hopper_tick(world: &mut MemoryWorld, pos: BlockPos) {
    crate::block_entity::hopper::ticker(world, pos);
}

fn entity_inside(world: &mut MemoryWorld, pos: BlockPos, id: i32) {
    let state = world.state(pos);
    crate::block_entity::hopper::entity_inside(world, state, pos, EntityRef::Stored(id));
}

#[test]
fn hopper_active_pull_first_in_order() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 2);
    hopper(&mut world, pos, &[]);
    // Two items over the hopper inside the suck area (up to two blocks up), one above it.
    let first = add(&mut world, [2.5, 65.5, 2.5], [0.0; 3], stack("dirt", 3), 0);
    let second = add(&mut world, [2.3, 65.2, 2.4], [0.0; 3], stack("stone", 2), 0);
    let far = add(&mut world, [2.5, 66.1, 2.5], [0.0; 3], stack("stone", 2), 0);
    world.context().events.entities.take();
    hopper_tick(&mut world, pos);
    assert_eq!(summary(&mut world, pos), [(0, "dirt".to_owned(), 3)]);
    assert!(!exists(&world, first));
    assert!(exists(&world, second) && exists(&world, far));
    assert_eq!(cooldown(&mut world, pos), 8);
    // Only the removal: no sound, no `take_item_entity`.
    assert_eq!(
        world.context().events.entities.take(),
        [EntityEvent::Removed {
            id: first,
            reason: RemovalReason::Discarded
        }]
    );
    for _ in 0..8 {
        hopper_tick(&mut world, pos);
    }
    assert!(!exists(&world, second));
    assert!(exists(&world, far));
    assert_eq!(
        summary(&mut world, pos),
        [(0, "dirt".to_owned(), 3), (1, "stone".to_owned(), 2)]
    );
    // A partial fit shrinks the item (dirty) and the pull goes on.
    let full = BlockPos::new(8, 64, 2);
    hopper(
        &mut world,
        full,
        &[
            (0, stack("dirt", 64)),
            (1, stack("dirt", 64)),
            (2, stack("dirt", 64)),
            (3, stack("dirt", 64)),
            (4, stack("dirt", 60)),
        ],
    );
    let big = add(&mut world, [8.5, 65.0, 2.5], [0.0; 3], stack("dirt", 10), 0);
    kind_mut(&mut world, big).data_dirty = false;
    hopper_tick(&mut world, full);
    assert_eq!(count(&world, big), 6);
    assert!(item(&world, big).data_dirty);
}

#[test]
fn hopper_passive_on_entity_inside() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(2, 64, 2);
    hopper(&mut world, pos, &[]);
    // An item in the bowl.
    let id = add(&mut world, [2.5, 64.7, 2.5], [0.0; 3], stack("dirt", 3), 0);
    set_cooldown(&mut world, pos, 3);
    entity_inside(&mut world, pos, id);
    assert!(exists(&world, id), "refused while the cooldown runs");
    set_cooldown(&mut world, pos, 0);
    entity_inside(&mut world, pos, id);
    assert!(!exists(&world, id));
    assert_eq!(summary(&mut world, pos), [(0, "dirt".to_owned(), 3)]);
    assert_eq!(cooldown(&mut world, pos), 8);
    // The hopper's own tick then counts it to 7 (S5).
    hopper_tick(&mut world, pos);
    assert_eq!(cooldown(&mut world, pos), 7);
    // An item below the bowl's rim is outside the suck area.
    let low = add(&mut world, [2.5, 64.3, 2.5], [0.0; 3], stack("dirt", 3), 0);
    set_cooldown(&mut world, pos, 0);
    entity_inside(&mut world, pos, low);
    assert!(exists(&world, low));
}

#[test]
fn full_block_above_blocks_pull() {
    let mut world = MemoryWorld::new();
    let blocked = BlockPos::new(2, 64, 2);
    let open = BlockPos::new(6, 64, 2);
    let glass = BlockPos::new(10, 64, 2);
    for pos in [blocked, open, glass] {
        hopper(&mut world, pos, &[]);
    }
    world.put(BlockPos::new(2, 65, 2), st("minecraft:stone"));
    world.put(BlockPos::new(10, 65, 2), st("minecraft:glass"));
    let a = add(&mut world, [2.5, 64.7, 2.5], [0.0; 3], stack("dirt", 1), 0);
    let b = add(&mut world, [6.5, 64.7, 2.5], [0.0; 3], stack("dirt", 1), 0);
    let c = add(&mut world, [10.5, 64.7, 2.5], [0.0; 3], stack("dirt", 1), 0);
    for pos in [blocked, open, glass] {
        hopper_tick(&mut world, pos);
    }
    // The active pull stops under a full collision block (the passive pull of an item in the
    // bowl does not, S5; tested in `hopper_passive_on_entity_inside`).
    assert!(exists(&world, a));
    assert!(!exists(&world, b));
    assert!(exists(&world, c));
}

/// A resting item (on the ground, no lateral motion, between its 4-tick moves) still runs the
/// block contact pass every tick over its last moves (`applyEffectsFromBlocksForLastMovements`):
/// in fire (`in_fire` every tick, `on_fire` from its base tick) it is gone at the third tick; at
/// a cactus it loses 1 health every tick and is gone at the fifth (M10 W5, Paper's counts).
#[test]
fn resting_item_touches_blocks_every_tick() {
    for (block, x, ticks) in [("minecraft:fire", 2.5, 3), ("minecraft:cactus", 2.9, 5)] {
        let mut world = floor_world();
        let at = if block == "minecraft:fire" {
            BlockPos::new(2, -60, 2)
        } else {
            BlockPos::new(3, -60, 2)
        };
        world.put(at, st(block));
        let id = add(&mut world, [x, -60.0, 2.5], [0.0, 0.0, 0.0], stone(1), 10);
        let mut gone_at = None;
        for tick in 1..=10 {
            world.step(1);
            if world.context_ref().entities.get(id).is_none() {
                gone_at = Some(tick);
                break;
            }
        }
        assert_eq!(gone_at, Some(ticks), "{block}");
    }
}

/// A fire-resistant stack (netherite) in lava is neither set on fire nor hurt: its contact body
/// is fire immune (`ItemEntity.fireImmune`), so it saves `Fire` 0 (M10 W5).
#[test]
fn fire_resistant_item_not_ignited_in_lava() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, 0, 0), st("minecraft:lava"));
    let id = add(
        &mut world,
        [0.5, 0.2, 0.5],
        [0.0, 0.0, 0.0],
        named("minecraft:netherite_ingot", 1),
        10,
    );
    let pos = base(&world, id).pos;
    inside::apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert_eq!(base(&world, id).remaining_fire_ticks, 0);
    assert_eq!(item(&world, id).health, DEFAULT_HEALTH);
    // A plain stack burns.
    let id = add(&mut world, [0.5, 0.2, 0.5], [0.0, 0.0, 0.0], stone(1), 10);
    inside::apply_effects_from_blocks(&mut world, EntityRef::Stored(id), &[(pos, pos)]);
    assert_eq!(base(&world, id).remaining_fire_ticks, 300);
}
