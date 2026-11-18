//! Item entity physics, pickup, despawn and disk form (D26).

use plank_data::blocks::block;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::*;
use crate::world::memory::MemoryWorld;

fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(name).unwrap().state_with(properties).unwrap()
}

fn stone(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), count)
}

fn still(pos: [f64; 3], stack: ItemStack) -> ItemEntity {
    let spawn = SpawnSpec {
        pos,
        motion: [0.0; 3],
        pickup_delay: DEFAULT_PICKUP_DELAY,
        thrower: None,
    };
    ItemEntity::new(7, stack, &spawn, 0.0)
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

#[test]
fn java_random_matches_java_util_random() {
    // `new Random(0).nextDouble()` and `nextFloat()`, well-known values.
    let mut random = JavaRandom::new(0);
    assert!((random.next_double() - 0.730_967_787_376_657).abs() < 1e-15);
    let mut random = JavaRandom::new(0);
    assert!((random.next_float() - 0.730_967_76).abs() < 1e-7);
    let mut random = JavaRandom::new(42);
    for _ in 0..1000 {
        let v = random.next_int(21);
        assert!((0..21).contains(&v));
        let p = random.next_int(16);
        assert!((0..16).contains(&p));
    }
}

#[test]
fn mth_tables_match_the_unit_circle() {
    assert!(mth_sin(0.0).abs() < 1e-6);
    assert!((mth_cos(0.0) - 1.0).abs() < 1e-6);
    assert!((mth_sin(std::f32::consts::FRAC_PI_2) - 1.0).abs() < 1e-4);
}

#[test]
fn item_falls_and_rests_on_slab_top() {
    let mut world = MemoryWorld::new();
    let slab = state_with("minecraft:stone_slab", &[("type", "bottom")]);
    world.put(BlockPos::new(0, 64, 0), slab);
    let mut item = still([0.5, 67.0, 0.5], stone(1));
    let mut random = JavaRandom::new(1);
    for _ in 0..200 {
        assert_eq!(item.tick(3, &world, &mut random), TickResult::Alive);
    }
    assert!((item.pos[1] - 64.5).abs() < 1e-9, "rests at {:?}", item.pos);
    assert!(item.on_ground);
    assert_eq!(item.pos[0], 0.5);
    assert_eq!(item.pos[2], 0.5);
    // Resting items skip three ticks in four and keep their place.
    let before = item.pos;
    for _ in 0..8 {
        item.tick(3, &world, &mut random);
    }
    assert!((item.pos[1] - before[1]).abs() < 1e-9);
}

#[test]
fn sliding_item_stops_by_friction_and_walls() {
    let mut world = MemoryWorld::new();
    let stone_block = state_with("minecraft:stone", &[]);
    for x in -2..=3 {
        world.put(BlockPos::new(x, 63, 0), stone_block);
    }
    world.put(BlockPos::new(2, 64, 0), stone_block);
    let spawn = SpawnSpec {
        pos: [0.5, 64.0, 0.5],
        motion: [0.5, 0.0, 0.0],
        pickup_delay: 0,
        thrower: None,
    };
    let mut item = ItemEntity::new(1, stone(1), &spawn, 0.0);
    let mut random = JavaRandom::new(1);
    for _ in 0..100 {
        item.tick(1, &world, &mut random);
    }
    // Stopped by the wall at x = 2: the box (half width 0.125) touches it.
    assert!(item.pos[0] <= 2.0 - 0.125 + 1e-9, "{:?}", item.pos);
    assert!(item.motion[0].abs() < 1e-3);
    assert!((item.pos[1] - 64.0).abs() < 1e-9);
}

#[test]
fn stuck_item_is_pushed_out() {
    let mut world = MemoryWorld::new();
    let stone_block = state_with("minecraft:stone", &[]);
    world.put(BlockPos::new(0, 64, 0), stone_block);
    let mut item = still([0.5, 64.3, 0.5], stone(1));
    let mut random = JavaRandom::new(5);
    for _ in 0..40 {
        item.tick(1, &world, &mut random);
    }
    let inside = item.pos[1] < 65.0
        && (0.0..1.0).contains(&item.pos[0])
        && (0.0..1.0).contains(&item.pos[2]);
    assert!(!inside, "still inside the block: {:?}", item.pos);
}

#[test]
fn pickup_delay_40_when_thrown() {
    let world = MemoryWorld::new();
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
    let mut item = ItemEntity::new(1, stone(1), &spawn, 0.0);
    assert_eq!(item.thrower, Some(42));
    let mut room = Room {
        room: 64,
        taken: Vec::new(),
    };
    for _ in 0..39 {
        item.tick(1, &world, &mut random);
        assert_eq!(item.try_pickup(1, &mut room), None);
    }
    item.tick(1, &world, &mut random);
    assert_eq!(item.try_pickup(1, &mut room), Some(1));
    assert!(item.is_empty());

    // Block drops wait 10 ticks.
    let drop = pop_resource(BlockPos::new(0, 64, 0), &mut random);
    assert_eq!(drop.pickup_delay, DEFAULT_PICKUP_DELAY);
    assert!((drop.pos[1] - 64.0).abs() <= 0.5);
    assert!((drop.motion[1] - 0.2).abs() < 1e-12);
}

#[test]
fn partial_pickup_leaves_rest() {
    let mut item = still([0.0, 64.0, 0.0], stone(12));
    item.pickup_delay = 0;
    item.data_dirty = false;
    let mut room = Room {
        room: 5,
        taken: Vec::new(),
    };
    // The reported amount is the count before the pickup (vanilla).
    assert_eq!(item.try_pickup(1, &mut room), Some(12));
    assert_eq!(item.stack().count(), 7);
    assert!(!item.is_empty());
    assert_eq!(room.taken, vec![stone(5)]);
    // Shrunk in place: no synched data update.
    assert!(!item.data_dirty);
    // A full inventory takes nothing.
    assert_eq!(item.try_pickup(1, &mut room), None);
    assert_eq!(item.stack().count(), 7);
}

#[test]
fn owner_and_delay_rules() {
    let mut item = still([0.0, 64.0, 0.0], stone(3));
    let mut room = Room {
        room: 64,
        taken: Vec::new(),
    };
    assert_eq!(item.try_pickup(1, &mut room), None, "delay 10");
    item.pickup_delay = 0;
    item.owner = Some(2);
    assert_eq!(item.try_pickup(1, &mut room), None, "someone else's");
    assert_eq!(item.try_pickup(2, &mut room), Some(3));
}

#[test]
fn despawn_at_6000() {
    let world = MemoryWorld::new();
    let mut random = JavaRandom::new(3);
    let mut item = still([0.5, 100.0, 0.5], stone(1));
    item.age = LIFETIME - 2;
    assert_eq!(item.tick(1, &world, &mut random), TickResult::Alive);
    assert_eq!(item.age, LIFETIME - 1);
    assert_eq!(item.tick(1, &world, &mut random), TickResult::Discarded);
    assert_eq!(item.age, LIFETIME);

    let mut forever = still([0.5, 100.0, 0.5], stone(1));
    forever.age = INFINITE_LIFETIME;
    for _ in 0..10 {
        assert_eq!(forever.tick(1, &world, &mut random), TickResult::Alive);
    }
    assert_eq!(forever.age, INFINITE_LIFETIME);

    let mut empty = still([0.5, 100.0, 0.5], ItemStack::EMPTY);
    assert_eq!(empty.tick(1, &world, &mut random), TickResult::Discarded);
}

#[test]
fn new_item_saves_vanilla_keys_and_reloads() {
    let spawn = SpawnSpec {
        pos: [1.5, 64.0, -2.25],
        motion: [0.0, -0.04, 0.0],
        pickup_delay: 40,
        thrower: Some(0x0102_0304_0506_0708_090A_0B0C_0D0E_0F10),
    };
    let item = ItemEntity::new(0xAB, stone(5), &spawn, 90.0);
    let nbt = item.to_nbt().unwrap();
    let keys: Vec<&str> = nbt.iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys,
        [
            "id",
            "Pos",
            "Motion",
            "Rotation",
            "fall_distance",
            "Fire",
            "Air",
            "OnGround",
            "Invulnerable",
            "PortalCooldown",
            "UUID",
            "Health",
            "Age",
            "PickupDelay",
            "Thrower",
            "Item"
        ]
    );
    assert_eq!(
        nbt.int_array("Thrower"),
        Some(&[0x0102_0304, 0x0506_0708, 0x090A_0B0C, 0x0D0E_0F10][..])
    );
    let back = ItemEntity::from_nbt(&nbt).unwrap();
    assert_eq!(back.uuid, 0xAB);
    assert_eq!(back.pos, item.pos);
    assert_eq!(back.stack(), item.stack());
    assert_eq!(back.pickup_delay, 40);
    assert_eq!(back.thrower, item.thrower);
    assert!(!back.data_dirty);
    // Saving a loaded item keeps the loaded key set and order.
    assert_eq!(back.to_nbt().unwrap(), nbt);
}

#[test]
fn loaded_item_keeps_unknown_keys() {
    let stored = Compound::new()
        .with("id", "minecraft:item")
        .with("Paper.Origin", Tag::List(vec![Tag::Double(1.0); 3]))
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(70.0), Tag::Double(0.5)]),
        )
        .with("Age", 100_i16)
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:dirt")
                .with("count", 3_i32),
        )
        .with("Bukkit.updateLevel", 2_i32);
    let mut item = ItemEntity::from_nbt(&stored).unwrap();
    assert_eq!(item.age, 100);
    assert_eq!(item.uuid, 0);
    item.age = 101;
    let saved = item.to_nbt().unwrap();
    assert_eq!(saved.int("Bukkit.updateLevel"), Some(2));
    assert!(saved.contains_key("Paper.Origin"));
    assert_eq!(saved.short("Age"), Some(101));
    assert!(saved.contains_key("UUID"));
    let keys: Vec<&str> = saved.iter().map(|(k, _)| k).take(3).collect();
    assert_eq!(keys, ["id", "Paper.Origin", "Pos"]);
}

#[test]
fn undecodable_or_foreign_entities_stay_opaque() {
    let pig = Compound::new()
        .with("id", "minecraft:pig")
        .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]));
    assert!(ItemEntity::from_nbt(&pig).is_none());
    let bad_item = Compound::new()
        .with("id", "minecraft:item")
        .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]))
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:not_an_item")
                .with("count", 1_i32),
        );
    assert!(ItemEntity::from_nbt(&bad_item).is_none());
    let no_pos = Compound::new().with("id", "minecraft:item").with(
        "Item",
        Compound::new()
            .with("id", "minecraft:dirt")
            .with("count", 1_i32),
    );
    assert!(ItemEntity::from_nbt(&no_pos).is_none());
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
        assert!(spec.pos[1] >= 64.0 && spec.pos[1] < 64.75);
        assert_eq!(spec.pickup_delay, 0);
    }
    // Every piece but the last is 10–30.
    for (_, piece) in &pieces[..pieces.len() - 1] {
        assert!(piece.count() >= 10);
    }
}
