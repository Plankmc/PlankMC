//! The entity store, the spatial index, the tick list and visibility, the disk codecs and the
//! synched layouts (M10 design D5–D7, D9, D12; ES W1).

use std::collections::HashMap;

use plank_data::blocks::{block, default_state};
use plank_data::shapes::Aabb;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::index::{IndexEntry, Visibility};
use super::item::SpawnSpec;
use super::nbt::{Decoded, decode, encode, parse_state, read_state_tag, state_string, state_tag};
use super::orb::ExperienceOrb;
use super::store::{EntityStore, VisibilityChange};
use super::tnt::PrimedTnt;
use super::{Entity, EntityBase, EntityKind, RemovalReason, add_fresh_entity, data, types};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

fn type_of(name: &str) -> i32 {
    types::type_id(name).unwrap()
}

/// A pig record at the origin with `health`.
fn pig_with_health(health: f32) -> Entity {
    let stored = Compound::new().with("id", "minecraft:pig").with(
        "Pos",
        Tag::List(vec![Tag::Double(0.0), Tag::Double(64.0), Tag::Double(0.0)]),
    );
    let Decoded::Record(mut record) = decode(&stored) else {
        panic!("a pig decodes");
    };
    let EntityKind::Mob(mob) = &mut record.kind else {
        panic!("a pig is a mob");
    };
    mob.living.health = health;
    *record
}

/// A living record at zero health may not use a portal (`LivingEntity.isAlive` includes the
/// health part), while a living one above zero and a non-living one may.
#[test]
fn a_dying_mob_cannot_use_a_portal() {
    assert!(super::can_use_portal(&pig_with_health(10.0)));
    assert!(!super::can_use_portal(&pig_with_health(0.0)));
    assert!(super::can_use_portal(&tnt(1, at(0.0, 64.0, 0.0))));
}

fn tnt(id: i32, pos: Vec3) -> Entity {
    let state = default_state("minecraft:tnt").unwrap();
    Entity {
        base: EntityBase::new(
            id,
            0x1000 + u128::from(id.unsigned_abs()),
            type_of("minecraft:tnt"),
            pos,
            0.98,
            0.98,
        ),
        kind: EntityKind::PrimedTnt(PrimedTnt::new(state, None)),
    }
}

fn item(id: i32, pos: Vec3) -> Entity {
    let stack = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
    let spawn = SpawnSpec {
        pos: [pos.x, pos.y, pos.z],
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    };
    let uuid = 0x2000 + u128::from(id.unsigned_abs());
    super::item::new_entity(id, uuid, stack, &spawn, 0.0)
}

fn at(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

fn around(pos: Vec3, r: f64) -> Aabb {
    [
        pos.x - r,
        pos.y - r,
        pos.z - r,
        pos.x + r,
        pos.y + r,
        pos.z + r,
    ]
}

fn ids(entries: &[IndexEntry]) -> Vec<i32> {
    entries.iter().map(|e| e.id()).collect()
}

fn move_to(store: &mut EntityStore, id: i32, pos: Vec3) {
    store.get_mut(id).unwrap().base.pos = pos;
    store.moved(id);
}

/// A player's box with its feet at `pos`.
fn player_box(pos: Vec3) -> Aabb {
    [
        pos.x - 0.3,
        pos.y,
        pos.z - 0.3,
        pos.x + 0.3,
        pos.y + 1.8,
        pos.z + 0.3,
    ]
}

// =============================================================================================
// Index and query order (D6)
// =============================================================================================

#[test]
fn insertion_order_kept_on_removal() {
    let mut store = EntityStore::new();
    for id in 1..=5 {
        store.add(tnt(id, at(f64::from(id), 64.0, 3.0)));
    }
    store.remove(2, RemovalReason::Killed);
    let section = store.index().entries_in_section(ChunkPos::new(0, 0), 4);
    assert_eq!(ids(section), [1, 3, 4, 5]);
    assert_eq!(store.tick_list(), [1, 3, 4, 5]);
    let found = store.query(&around(at(3.0, 64.0, 3.0), 8.0), |_| true);
    assert_eq!(ids(&found), [1, 3, 4, 5]);
    // A move inside the section keeps the place; a move into another section appends.
    move_to(&mut store, 3, at(3.5, 65.0, 3.0));
    assert_eq!(
        ids(store.index().entries_in_section(ChunkPos::new(0, 0), 4)),
        [1, 3, 4, 5]
    );
    move_to(&mut store, 3, at(3.5, 80.0, 3.0));
    move_to(&mut store, 3, at(3.5, 64.0, 3.0));
    assert_eq!(
        ids(store.index().entries_in_section(ChunkPos::new(0, 0), 4)),
        [1, 4, 5, 3]
    );
    assert_eq!(
        store.tick_list(),
        [1, 3, 4, 5],
        "moving never reorders the tick list"
    );
}

/// The unordered record walk yields exactly the records of the id-ordered one: same set, no
/// lookup order promise.
#[test]
fn values_are_the_same_records_as_iter() {
    let mut store = EntityStore::new();
    for id in [7, 2, 9, 4] {
        store.add(tnt(id, at(f64::from(id), 64.0, 3.0)));
    }
    store.add_player(5, player_box(at(5.0, 64.0, 3.0)));
    store.remove(2, RemovalReason::Killed);
    let ordered: Vec<i32> = store.iter().map(Entity::id).collect();
    assert_eq!(ordered, [4, 7, 9]);
    let mut unordered: Vec<i32> = store.values().map(Entity::id).collect();
    unordered.sort_unstable();
    assert_eq!(unordered, ordered);
}

/// The brute-force model of Moonrise's query order: entries filed with a sequence number that
/// changes whenever their (clamped) section changes.
/// Chunk X, clamped section, chunk Z.
type Place = (i32, i32, i32);
/// Region Z, region X, chunk Z, chunk X, section, sequence.
type OrderKey = (i32, i32, i32, i32, i32, u64);

struct Model {
    filed: HashMap<IndexEntry, (Vec3, Place, u64)>,
    next: u64,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of test coordinates"
)]
impl Model {
    fn place(pos: Vec3) -> Place {
        let f = |v: f64| v.floor() as i32;
        (f(pos.x) >> 4, (f(pos.y) >> 4).clamp(-4, 19), f(pos.z) >> 4)
    }

    fn file(&mut self, entry: IndexEntry, pos: Vec3) {
        let place = Self::place(pos);
        let seq = match self.filed.get(&entry) {
            Some((_, old, seq)) if *old == place => *seq,
            _ => {
                self.next += 1;
                self.next
            }
        };
        self.filed.insert(entry, (pos, place, seq));
    }

    fn query(&self, aabb: &Aabb) -> Vec<IndexEntry> {
        let f = |v: f64| v.floor() as i32;
        let (min_cx, max_cx) = ((f(aabb[0]) - 2) >> 4, (f(aabb[3]) + 2) >> 4);
        let (min_cz, max_cz) = ((f(aabb[2]) - 2) >> 4, (f(aabb[5]) + 2) >> 4);
        let (min_s, max_s) = ((f(aabb[1] - 4.0) >> 4).max(-4), (f(aabb[4]) >> 4).min(19));
        let mut hits: Vec<(OrderKey, IndexEntry)> = self
            .filed
            .iter()
            .filter(|(entry, (pos, (cx, s, cz), _))| {
                let b = match entry {
                    IndexEntry::Player(_) => player_box(*pos),
                    IndexEntry::Entity(_) => {
                        let (half, height) = (f64::from(0.98_f32) / 2.0, f64::from(0.98_f32));
                        [
                            pos.x - half,
                            pos.y,
                            pos.z - half,
                            pos.x + half,
                            pos.y + height,
                            pos.z + half,
                        ]
                    }
                };
                let touches = b[0] < aabb[3]
                    && b[3] > aabb[0]
                    && b[1] < aabb[4]
                    && b[4] > aabb[1]
                    && b[2] < aabb[5]
                    && b[5] > aabb[2];
                touches
                    && (min_cx..=max_cx).contains(cx)
                    && (min_cz..=max_cz).contains(cz)
                    && (min_s..=max_s).contains(s)
            })
            .map(|(entry, (_, (cx, s, cz), seq))| ((cz >> 5, cx >> 5, *cz, *cx, *s, *seq), *entry))
            .collect();
        hits.sort_by_key(|(key, _)| *key);
        hits.into_iter().map(|(_, entry)| entry).collect()
    }
}

#[test]
fn query_order_matches_moonrise_model() {
    let mut random = JavaRandom::new(10);
    let mut store = EntityStore::new();
    let mut model = Model {
        filed: HashMap::new(),
        next: 0,
    };
    // Around the region corner at chunk (0, 0) / block (0, 0) and the one at block 512.
    let point = |random: &mut JavaRandom| {
        let centre = if random.next_boolean() { 0.0 } else { 512.0 };
        at(
            centre + random.next_double_between(-80.0, 80.0),
            random.next_double_between(-90.0, 340.0),
            centre + random.next_double_between(-80.0, 80.0),
        )
    };
    for id in 1..=400 {
        let pos = point(&mut random);
        if id % 7 == 0 {
            store.add_player(id, player_box(pos));
            model.file(IndexEntry::Player(id), pos);
        } else {
            store.add(tnt(id, pos));
            model.file(IndexEntry::Entity(id), pos);
        }
    }
    for _ in 0..300 {
        let id = random.next_int(400) + 1;
        // Mostly short moves, sometimes jumps.
        let pos = if random.next_int(4) == 0 {
            point(&mut random)
        } else {
            let (old, _, _) = model.filed[&if id % 7 == 0 {
                IndexEntry::Player(id)
            } else {
                IndexEntry::Entity(id)
            }];
            at(
                old.x + random.next_double_between(-20.0, 20.0),
                old.y + random.next_double_between(-20.0, 20.0),
                old.z + random.next_double_between(-20.0, 20.0),
            )
        };
        if id % 7 == 0 {
            store.move_player(id, player_box(pos));
            model.file(IndexEntry::Player(id), pos);
        } else {
            move_to(&mut store, id, pos);
            model.file(IndexEntry::Entity(id), pos);
        }
    }
    let mut non_empty = 0;
    for _ in 0..300 {
        let a = point(&mut random);
        let size = random.next_double_between(1.0, 70.0);
        let aabb = [a.x, a.y, a.z, a.x + size, a.y + size, a.z + size];
        let found = store.query(&aabb, |_| true);
        assert_eq!(found, model.query(&aabb), "box {aabb:?}");
        non_empty += usize::from(!found.is_empty());
    }
    assert!(
        non_empty > 50,
        "the boxes must find something ({non_empty})"
    );
}

#[test]
fn players_in_index_order() {
    let mut store = EntityStore::new();
    // Chunk (1, 0) is queried after chunk (0, 0); chunk (0, 1) after both.
    store.add_player(10, player_box(at(20.0, 64.0, 4.0)));
    store.add(tnt(1, at(4.0, 64.0, 4.0)));
    store.add_player(11, player_box(at(5.0, 64.0, 5.0)));
    store.add_player(12, player_box(at(4.0, 64.0, 18.0)));
    store.add(tnt(2, at(6.0, 64.0, 6.0)));
    store.add_player(13, player_box(at(6.0, 50.0, 6.0)));
    let aabb = [0.0, 40.0, 0.0, 24.0, 80.0, 24.0];
    let found = store.query(&aabb, |_| true);
    assert_eq!(
        found,
        [
            IndexEntry::Player(13),
            IndexEntry::Entity(1),
            IndexEntry::Player(11),
            IndexEntry::Entity(2),
            IndexEntry::Player(10),
            IndexEntry::Player(12),
        ]
    );
    assert_eq!(store.players_in(&aabb), [13, 11, 10, 12]);
    assert_eq!(store.entities_in(&aabb, |_| true), [1, 2]);
    // A player's move into another section appends them there.
    store.move_player(11, player_box(at(5.0, 50.0, 5.0)));
    assert_eq!(store.players_in(&aabb), [13, 11, 10, 12]);
    store.move_player(13, player_box(at(6.0, 64.0, 6.0)));
    assert_eq!(store.players_in(&aabb), [11, 13, 10, 12]);
    store.remove_player(10);
    assert_eq!(store.players_in(&aabb), [11, 13, 12]);
    assert!(
        store.tick_list().iter().all(|id| *id < 10),
        "players never tick here"
    );
}

// =============================================================================================
// Tick list and visibility (D7)
// =============================================================================================

const A: ChunkPos = ChunkPos::new(0, 0);
const B: ChunkPos = ChunkPos::new(1, 0);
const C: ChunkPos = ChunkPos::new(2, 0);

#[test]
fn tick_list_append_on_ticking() {
    let mut store = EntityStore::new();
    store.set_chunk_level(A, Visibility::Ticking);
    store.set_chunk_level(B, Visibility::Tracked);
    store.add(tnt(1, at(1.0, 64.0, 1.0)));
    store.add(tnt(2, at(17.0, 64.0, 1.0)));
    store.add(tnt(4, at(18.0, 64.0, 1.0)));
    store.add(tnt(3, at(2.0, 64.0, 1.0)));
    assert_eq!(store.tick_list(), [1, 3]);
    assert_eq!(store.visibility(2), Some(Visibility::Tracked));
    assert_eq!(
        store
            .query(&around(at(17.0, 64.0, 1.0), 0.3), |_| true)
            .len(),
        1
    );
    store.set_chunk_level(B, Visibility::Ticking);
    assert_eq!(
        store.tick_list(),
        [1, 3, 2, 4],
        "B's entities in its insertion order"
    );
    assert_eq!(
        store.take_visibility_changes(),
        [
            VisibilityChange {
                id: 2,
                from: Visibility::Tracked,
                to: Visibility::Ticking
            },
            VisibilityChange {
                id: 4,
                from: Visibility::Tracked,
                to: Visibility::Ticking
            },
        ]
    );
    store.add(tnt(5, at(3.0, 64.0, 1.0)));
    assert_eq!(store.tick_list(), [1, 3, 2, 4, 5]);
}

#[test]
fn reentry_appends_at_end() {
    let mut store = EntityStore::new();
    store.set_chunk_level(A, Visibility::Ticking);
    store.set_chunk_level(B, Visibility::Ticking);
    store.set_chunk_level(C, Visibility::Tracked);
    store.add(tnt(1, at(1.0, 64.0, 1.0)));
    store.add(tnt(2, at(2.0, 64.0, 1.0)));
    store.add(tnt(3, at(17.0, 64.0, 1.0)));
    move_to(&mut store, 1, at(33.0, 64.0, 1.0));
    assert_eq!(store.tick_list(), [2, 3]);
    assert!(store.is_ticking(2) && !store.is_ticking(1));
    move_to(&mut store, 1, at(1.0, 64.0, 1.0));
    assert_eq!(store.tick_list(), [2, 3, 1]);
    // The chunk leaving and re-entering the ticking area: in place, then appended in the
    // chunk's insertion order (1 re-entered chunk A after 2).
    store.set_chunk_level(A, Visibility::Tracked);
    assert_eq!(store.tick_list(), [3]);
    store.set_chunk_level(A, Visibility::Ticking);
    assert_eq!(store.tick_list(), [3, 2, 1]);
}

#[test]
fn hidden_in_unloaded_chunk() {
    let mut store = EntityStore::new();
    store.set_chunk_level(A, Visibility::Ticking);
    store.add(tnt(1, at(1.0, 64.0, 1.0)));
    store.add(tnt(2, at(2.0, 64.0, 1.0)));
    // A single move longer than the loaded ring, into a chunk with no loaded slices.
    let far = at(400.5, 64.0, 1.0);
    move_to(&mut store, 1, far);
    let hidden = ChunkPos::new(25, 0);
    assert_eq!(store.visibility(1), Some(Visibility::Hidden));
    assert_eq!(store.tick_list(), [2]);
    assert!(store.query(&around(far, 2.0), |_| true).is_empty());
    assert_eq!(store.hidden_chunks(), [hidden]);
    assert_eq!(store.entities_in_chunk(hidden), [1]);
    // The chunk loads: the entity is visible again where it stopped.
    store.set_chunk_level(hidden, Visibility::Ticking);
    assert_eq!(store.tick_list(), [2, 1]);
    assert_eq!(ids(&store.query(&around(far, 2.0), |_| true)), [1]);
    assert!(store.hidden_chunks().is_empty());
    // Or it is saved with that chunk when it unloads.
    let saved = store.unload_chunk(hidden);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].base.removal, Some(RemovalReason::UnloadedToChunk));
    assert_eq!(saved[0].base.pos, far);
    assert!(store.get(1).is_none());
    assert_eq!(store.tick_list(), [2]);

    // In process (pull mode): an entity in a chunk the world unloads stops ticking and is
    // hidden at the next entity phase.
    let mut world = MemoryWorld::new();
    let first = add_fresh_entity(&mut world, tnt(7, at(40.5, 64.0, 0.5)));
    world.step(1);
    assert_eq!(
        world
            .context_ref()
            .entities
            .get(first)
            .unwrap()
            .base
            .tick_count,
        1
    );
    world.unload(ChunkPos::new(2, 0));
    world.step(3);
    let entities = &world.context_ref().entities;
    assert_eq!(entities.visibility(first), Some(Visibility::Hidden));
    assert_eq!(entities.get(first).unwrap().base.tick_count, 1);
    assert!(entities.tick_list().is_empty());
    assert_eq!(entities.hidden_chunks(), [ChunkPos::new(2, 0)]);
}

/// Adds a record per `(id, chunk, vehicle)`, the vehicles before their riders.
fn stack_of(records: &[(i32, ChunkPos, Option<i32>)]) -> EntityStore {
    let mut store = EntityStore::new();
    for &(id, chunk, vehicle) in records {
        store.set_chunk_level(chunk, Visibility::Ticking);
        let x = f64::from(chunk.x) * 16.0 + 8.0;
        let mut record = tnt(id, at(x, 64.0, 1.0));
        if let Some(vehicle) = vehicle {
            super::mount::link(&mut record, store.get_mut(vehicle).unwrap());
        }
        store.add(record);
    }
    store
}

/// The ids that leave with `chunk`, sorted, and those that stay.
fn unloaded(store: &mut EntityStore, chunk: ChunkPos) -> (Vec<i32>, Vec<i32>) {
    let sorted = |entities: &mut dyn Iterator<Item = i32>| {
        let mut ids: Vec<i32> = entities.collect();
        ids.sort_unstable();
        ids
    };
    let left = store.unload_chunk(chunk);
    assert!(
        left.iter()
            .all(|entity| entity.base.removal == Some(RemovalReason::UnloadedToChunk))
    );
    (
        sorted(&mut left.iter().map(Entity::id)),
        sorted(&mut store.iter().map(Entity::id)),
    )
}

/// `ChunkEntitySlices.unload`: a rider is saved in its vehicle, so it stays with a vehicle
/// that stays, even when the rider's own chunk leaves.
#[test]
fn a_rider_stays_with_a_vehicle_in_another_chunk() {
    // 2 rides 1 across the border, 3 rides 2, 4 stands beside them on its own.
    let mut store = stack_of(&[(1, B, None), (2, A, Some(1)), (3, A, Some(2)), (4, A, None)]);
    assert_eq!(unloaded(&mut store, A), (vec![4], vec![1, 2, 3]));
    assert_eq!(store.get(1).unwrap().base.passenger_ids, [2]);
    // Then the vehicle's chunk leaves too, and everyone with it.
    assert_eq!(unloaded(&mut store, B), (vec![1, 2, 3], vec![]));
}

/// A vehicle that leaves takes every rider, riders of riders included, wherever they stand:
/// they were saved in it.
#[test]
fn a_vehicle_takes_its_riders_from_other_chunks() {
    let mut store = stack_of(&[
        (1, A, None),
        (2, B, Some(1)),
        (3, C, Some(2)),
        (4, B, None),
        (5, A, Some(1)),
    ]);
    assert_eq!(unloaded(&mut store, A), (vec![1, 2, 3, 5], vec![4]));
    assert_eq!(unloaded(&mut store, B), (vec![4], vec![]));
}

// =============================================================================================
// Disk codecs (D9)
// =============================================================================================

fn keys(compound: &Compound) -> Vec<&str> {
    compound.iter().map(|(k, _)| k).collect()
}

#[test]
fn common_keys_vanilla_order() {
    let mut entity = tnt(1, at(1.5, 64.0, 2.5));
    entity.base.no_gravity = true;
    entity.base.tags = vec!["boom".to_owned()];
    entity.base.motion = at(0.0, 0.2, 0.0);
    let out = encode(&entity).unwrap();
    assert_eq!(
        keys(&out),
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
            "NoGravity",
            "Tags",
            "fuse",
            "block_state",
        ]
    );
    assert_eq!(out.string("id"), Some("minecraft:tnt"));
    assert_eq!(out.get("Air"), Some(&Tag::Short(300)));
    assert_eq!(out.get("Fire"), Some(&Tag::Short(0)));
    assert_eq!(out.get("fall_distance"), Some(&Tag::Double(0.0)));
    assert_eq!(out.get("fuse"), Some(&Tag::Short(80)));
    assert_eq!(out.string("block_state"), Some("minecraft:tnt"));

    let orb = Entity {
        base: EntityBase::new(
            2,
            9,
            type_of("minecraft:experience_orb"),
            at(0.5, 64.0, 0.5),
            0.5,
            0.5,
        ),
        kind: EntityKind::ExperienceOrb(ExperienceOrb::new(7)),
    };
    let out = encode(&orb).unwrap();
    assert_eq!(
        &keys(&out)[10..],
        ["UUID", "Health", "Age", "Value", "Count"]
    );
    assert_eq!(out.get("Value"), Some(&Tag::Int(7)));

    let falling = Entity {
        base: EntityBase::new(
            3,
            9,
            type_of("minecraft:falling_block"),
            at(0.5, 70.0, 0.5),
            0.98,
            0.98,
        ),
        kind: EntityKind::FallingBlock(super::falling_block::FallingBlockEntity::new(
            default_state("minecraft:red_sand").unwrap(),
            BlockPos::new(0, 70, 0),
        )),
    };
    let out = encode(&falling).unwrap();
    assert_eq!(
        &keys(&out)[11..],
        [
            "BlockState",
            "Time",
            "DropItem",
            "HurtEntities",
            "FallHurtAmount",
            "FallHurtMax",
            "CancelDrop",
        ]
    );
    assert_eq!(out.string("BlockState"), Some("minecraft:red_sand"));
    assert_eq!(out.get("FallHurtAmount"), Some(&Tag::Float(0.0)));
    assert_eq!(out.get("FallHurtMax"), Some(&Tag::Int(40)));

    // Players never serialise.
    let player = Entity {
        base: EntityBase::new(
            4,
            9,
            type_of("minecraft:player"),
            at(0.5, 64.0, 0.5),
            0.6,
            1.8,
        ),
        kind: EntityKind::ExperienceOrb(ExperienceOrb::new(1)),
    };
    assert!(encode(&player).is_none());
}

/// A primed TNT as Paper saves it (hash order, its own keys mixed in).
fn paper_tnt() -> Compound {
    let doubles = |v: [f64; 3]| Tag::List(v.iter().map(|&c| Tag::Double(c)).collect());
    Compound::new()
        .with("Paper.SpawnReason", "COMMAND")
        .with("Motion", doubles([0.0, -0.04, 0.0]))
        .with("Bukkit.updateLevel", 2_i32)
        .with("fuse", 195_i16)
        .with("Invulnerable", false)
        .with("Air", 300_i16)
        .with("OnGround", true)
        .with("Paper.OriginWorld", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("PortalCooldown", 0_i32)
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(0.0), Tag::Float(0.0)]),
        )
        .with("WorldUUIDMost", 5_i64)
        .with("fall_distance", 0.0_f64)
        .with("block_state", "minecraft:tnt")
        .with("Spigot.ticksLived", 5_i32)
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("Fire", 0_i16)
        .with("Paper.Origin", doubles([136.5, -60.0, 136.5]))
        .with("Pos", doubles([138.5, -60.0, 136.5]))
        .with("WorldUUIDLeast", 6_i64)
        .with("id", "minecraft:tnt")
}

#[test]
fn unknown_keys_kept() {
    let stored = paper_tnt();
    let Decoded::Record(entity) = decode(&stored) else {
        panic!("a primed TNT decodes into a record");
    };
    let EntityKind::PrimedTnt(primed) = &entity.kind else {
        panic!("not a TNT");
    };
    assert_eq!(primed.fuse, 195);
    assert_eq!(primed.block_state, default_state("minecraft:tnt").unwrap());
    assert_eq!(entity.base.pos, at(138.5, -60.0, 136.5));
    assert_eq!(entity.base.uuid, (1 << 96) | (2 << 64) | (3 << 32) | 4);
    assert_eq!(
        keys(&entity.base.unknown),
        [
            "Paper.SpawnReason",
            "Bukkit.updateLevel",
            "Paper.OriginWorld",
            "WorldUUIDMost",
            "Spigot.ticksLived",
            "Paper.Origin",
            "WorldUUIDLeast",
        ]
    );
    let out = encode(&entity).unwrap();
    // Every stored key comes back with its value; Plank writes vanilla's order, then Paper's.
    for (key, value) in stored.iter() {
        assert_eq!(out.get(key), Some(value), "key {key}");
    }
    assert_eq!(out.len(), stored.len());
    assert_eq!(&keys(&out)[..2], ["id", "Pos"]);
    assert_eq!(&keys(&out)[13..], keys(&entity.base.unknown));
    // And it decodes again into the same record.
    assert_eq!(decode(&out), Decoded::Record(entity.clone()));

    // Orbs: `Value` as an int and Paper's `Paper.ExpData`.
    let orb = Compound::new()
        .with("id", "minecraft:experience_orb")
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0), Tag::Double(3.0)]),
        )
        .with("Value", 70_000_i32)
        .with("Count", 3_i32)
        .with("Age", 12_i16)
        .with("Health", 5_i16)
        .with("Paper.ExpData", Compound::new());
    let Decoded::Record(entity) = decode(&orb) else {
        panic!("an orb decodes into a record");
    };
    assert_eq!(
        entity.kind,
        EntityKind::ExperienceOrb(ExperienceOrb {
            value: 70_000,
            count: 3,
            age: 12,
            health: 5,
            following: None,
        })
    );
    assert_eq!(keys(&entity.base.unknown), ["Paper.ExpData"]);
    let out = encode(&entity).unwrap();
    assert_eq!(out.get("Value"), Some(&Tag::Int(70_000)));
    assert!(out.contains_key("Paper.ExpData"));
}

#[test]
fn falling_block_and_tnt_states_are_strings() {
    let falling = |state: Tag| {
        let stored = Compound::new()
            .with("id", "minecraft:falling_block")
            .with(
                "Pos",
                Tag::List(vec![Tag::Double(1.0), Tag::Double(2.0), Tag::Double(3.0)]),
            )
            .with("BlockState", state);
        match decode(&stored) {
            Decoded::Record(entity) => match entity.kind {
                EntityKind::FallingBlock(falling) => falling,
                other => panic!("{other:?}"),
            },
            Decoded::Opaque(_) => panic!("a falling block decodes"),
        }
    };
    let red_sand = falling(Tag::String("minecraft:red_sand".to_owned()));
    assert_eq!(red_sand.state, default_state("minecraft:red_sand").unwrap());
    assert!(!red_sand.hurt_entities && red_sand.drop_item);
    assert_eq!(
        (red_sand.fall_damage_per_distance, red_sand.fall_damage_max),
        (0.0, 40)
    );
    // Paper ignores a compound: the block becomes sand.
    let compound = Compound::new().with("Name", "minecraft:red_sand");
    assert_eq!(
        falling(Tag::Compound(compound)).state,
        default_state("minecraft:sand").unwrap()
    );
    // An anvil without `HurtEntities` hurts (vanilla's load).
    assert!(falling(Tag::String("minecraft:anvil".to_owned())).hurt_entities);

    let anvil = block("minecraft:anvil").unwrap();
    let east = anvil.state_with(&[("facing", "east")]).unwrap();
    assert_eq!(state_string(east), "minecraft:anvil[facing=east]");
    assert_eq!(state_string(anvil.default_state), "minecraft:anvil");
    assert_eq!(parse_state("minecraft:anvil[facing=east]"), Some(east));
    assert_eq!(
        parse_state("anvil[facing=up,bogus=1]"),
        Some(anvil.default_state)
    );
    assert_eq!(parse_state("minecraft:nothing"), None);
    let unstable = block("minecraft:tnt")
        .unwrap()
        .state_with(&[("unstable", "true")])
        .unwrap();
    assert_eq!(state_string(unstable), "minecraft:tnt[unstable=true]");

    // `BlockState.CODEC`: the default state as its name, any other as `{id, properties}` with
    // every property; both read back (the compound's properties leniently).
    assert_eq!(
        state_tag(anvil.default_state),
        Tag::String("minecraft:anvil".to_owned())
    );
    let Tag::Compound(saved) = state_tag(east) else {
        panic!("a non-default state saves as a compound");
    };
    assert_eq!(saved.string("id"), Some("minecraft:anvil"));
    assert_eq!(
        saved
            .compound("properties")
            .and_then(|p| p.string("facing")),
        Some("east")
    );
    assert_eq!(read_state_tag(&Tag::Compound(saved)), Some(east));
    let lenient = Compound::new()
        .with("id", "minecraft:anvil")
        .with("properties", Compound::new().with("facing", "up"));
    assert_eq!(
        read_state_tag(&Tag::Compound(lenient)),
        Some(anvil.default_state)
    );
    assert_eq!(
        read_state_tag(&Tag::Compound(
            Compound::new().with("id", "minecraft:red_sand")
        )),
        default_state("minecraft:red_sand")
    );
    assert_eq!(read_state_tag(&state_tag(unstable)), Some(unstable));
}

#[test]
fn static_record_byte_for_byte() {
    // A painting as stored (odd order, mixed numeric types): an opaque record is written back
    // byte for byte; a decoded static record keeps its kind keys and the keys Plank does not
    // own (its common keys are the live entity's, see `static_entity::tests`).
    let painting = Compound::new()
        .with("Motion", Tag::List(vec![Tag::Double(0.0); 3]))
        .with("id", "minecraft:painting")
        .with("facing", 3_i8)
        .with("variant", "minecraft:kebab")
        .with(
            "Pos",
            Tag::List(vec![Tag::Float(1.5), Tag::Float(65.0), Tag::Float(0.03)]),
        )
        .with("block_pos", Tag::IntArray(vec![1, 65, 0]))
        .with("Paper.SpawnReason", "DEFAULT");
    let mannequin = Compound::new()
        .with("id", "minecraft:mannequin")
        .with("data", Compound::new().with("x", 1_i32))
        .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]));
    let unknown = Compound::new().with("id", "plank:nothing").with("a", 1_i8);
    let broken_item = Compound::new()
        .with("id", "minecraft:item")
        .with("Pos", Tag::List(vec![Tag::Double(0.0); 3]))
        .with("Item", Compound::new().with("id", "minecraft:nothing"));
    for stored in [painting, mannequin, unknown, broken_item] {
        let bytes = plank_nbt::to_network_bytes(&Tag::Compound(stored.clone())).unwrap();
        let back = match decode(&stored) {
            Decoded::Opaque(raw) => raw,
            Decoded::Record(entity) => {
                assert!(matches!(entity.kind, EntityKind::Static(_)));
                let back = encode(&entity).unwrap();
                for key in [
                    "facing",
                    "variant",
                    "block_pos",
                    "Paper.SpawnReason",
                    "data",
                ] {
                    assert_eq!(back.get(key), stored.get(key), "{key}");
                }
                back
            }
        };
        let again = plank_nbt::to_network_bytes(&Tag::Compound(back)).unwrap();
        if matches!(decode(&stored), Decoded::Opaque(_)) {
            assert_eq!(again, bytes);
        }
    }
}

// =============================================================================================
// Types and synched data (D12)
// =============================================================================================

#[test]
fn synched_layout_from_data() {
    let item = type_of("minecraft:item");
    assert_eq!(data::index(item, "DATA_ITEM"), Some(8));
    let slot = data::slot(item, 8).unwrap();
    assert_eq!(slot.serializer_name(), "item_stack");
    assert_eq!(slot.serializer, 7);
    let layout = data::layout(item).unwrap();
    assert_eq!(layout.len(), 9);
    assert!(layout.windows(2).all(|w| w[0].index < w[1].index));
    assert_eq!(layout[0].name, "DATA_SHARED_FLAGS_ID");

    let tnt = type_of("minecraft:tnt");
    assert_eq!(data::index(tnt, "DATA_FUSE_ID"), Some(8));
    let fuse = data::slot(tnt, 8).unwrap();
    assert_eq!(fuse.serializer_name(), "int");
    assert_eq!(fuse.default, plank_data::entities::DataDefault::Int(80));
    assert_eq!(data::slot(tnt, 9).unwrap().serializer_name(), "block_state");

    let falling = type_of("minecraft:falling_block");
    assert_eq!(data::index(falling, "DATA_START_POS"), Some(8));
    assert_eq!(
        data::slot(falling, 8).unwrap().serializer_name(),
        "block_pos"
    );

    let orb = type_of("minecraft:experience_orb");
    assert_eq!(data::index(orb, "DATA_VALUE"), Some(8));

    let player = type_of("minecraft:player");
    assert_eq!(data::index(player, "DATA_LIVING_ENTITY_FLAGS"), Some(8));
    assert_eq!(data::index(player, "DATA_HEALTH_ID"), Some(9));
    assert!(data::layout(-1).is_none());

    // The per-type facts (D12).
    let info = types::info(item).unwrap();
    assert_eq!(
        (info.width, info.height, info.update_interval),
        (0.25, 0.25, 20)
    );
    assert_eq!(info.tracking, types::TrackingClass::Misc);
    assert!(info.serializable && !info.living);
    let info = types::info(tnt).unwrap();
    assert_eq!(
        (info.update_interval, info.tracking),
        (10, types::TrackingClass::Other)
    );
    assert!(info.fire_immune);
    assert!(types::info(player).unwrap().living && !types::info(player).unwrap().serializable);
    let painting = types::info(type_of("minecraft:painting")).unwrap();
    assert_eq!(painting.update_interval, u32::MAX);
    assert_eq!(
        types::info(type_of("minecraft:marker"))
            .unwrap()
            .tracking
            .range(),
        0
    );
    assert_eq!(types::type_name(item), Some("minecraft:item"));
}

// =============================================================================================
// The entity phase on MemoryWorld (D8)
// =============================================================================================

#[test]
fn memory_world_steps_entities() {
    let mut world = MemoryWorld::new();
    let stone = default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let dropped = add_fresh_entity(&mut world, item(1, at(0.5, 66.0, 0.5)));
    // A TNT in a chunk that is loaded but not entity ticking.
    let parked = add_fresh_entity(&mut world, tnt(2, at(40.5, 64.0, 0.5)));
    world.set_ticking(ChunkPos::new(2, 0), false);
    let spawned: Vec<_> = world.context_ref().events.entities.events().to_vec();
    assert_eq!(
        spawned,
        [
            super::events::EntityEvent::Spawned { id: dropped },
            super::events::EntityEvent::Spawned { id: parked },
        ]
    );

    world.step(1);
    {
        let entities = &world.context_ref().entities;
        let entity = entities.get(dropped).unwrap();
        assert_eq!(entity.base.tick_count, 1);
        assert_eq!(entity.base.old_pos, at(0.5, 66.0, 0.5));
        assert!(entity.base.pos.y < 66.0, "gravity moved the item");
        let EntityKind::Item(item) = &entity.kind else {
            panic!("not an item");
        };
        assert_eq!(item.pickup_delay, 9);
        assert_eq!(entities.visibility(parked), Some(Visibility::Tracked));
        assert_eq!(entities.get(parked).unwrap().base.tick_count, 0);
        assert_eq!(entities.tick_list(), [dropped]);
    }
    world.step(40);
    {
        let entity = world.context_ref().entities.get(dropped).unwrap();
        assert!(entity.base.on_ground);
        assert!(
            (entity.base.pos.y - 64.0).abs() < 1e-9,
            "resting on the stone"
        );
        // The index followed the fall into the section below.
        let found = world
            .context_ref()
            .entities
            .entities_in(&around(at(0.5, 64.0, 0.5), 0.5), |_| true);
        assert_eq!(found, [dropped]);
    }
    // The parked chunk starts ticking: the TNT joins the end of the list.
    world.set_ticking(ChunkPos::new(2, 0), true);
    world.step(1);
    let entities = &world.context_ref().entities;
    assert_eq!(entities.tick_list(), [dropped, parked]);
    assert_eq!(entities.get(parked).unwrap().base.tick_count, 1);
    assert_eq!(entities.get(dropped).unwrap().base.tick_count, 42);
}

/// `DoubleTag.valueOf` / `FloatTag.valueOf`: a negative zero saves as the positive zero (a
/// collided axis, a grounded TNT's vertical motion; M10 W5).
#[test]
fn negative_zero_saved_positive() {
    let mut entity = tnt(7, Vec3::new(0.5, -0.0, 0.5));
    entity.base.motion = Vec3::new(-0.0, -0.0, 0.25);
    entity.base.yaw = -0.0;
    entity.base.fall_distance = -0.0;
    let out = encode(&entity).unwrap();
    let bits = |key: &str| -> Vec<u64> {
        out.list(key)
            .unwrap()
            .iter()
            .map(|tag| match tag {
                Tag::Double(v) => v.to_bits(),
                Tag::Float(v) => u64::from(v.to_bits()),
                other => panic!("{other:?}"),
            })
            .collect()
    };
    assert_eq!(bits("Motion"), [0, 0, 0.25_f64.to_bits()]);
    assert_eq!(bits("Pos")[1], 0);
    assert_eq!(bits("Rotation"), [0, 0]);
    assert_eq!(out.get("fall_distance"), Some(&Tag::Double(0.0)));
    assert!(matches!(out.get("fall_distance"), Some(Tag::Double(v)) if v.to_bits() == 0));
}

/// `Entity.load`'s setters synch the flags it reads: a summoned `NoGravity:1b` falling block
/// pairs with `[5=true]` (dirty, like vanilla's), `Silent` with index 4 (M10 W5).
#[test]
fn loaded_flags_are_synched() {
    let stored = Compound::new()
        .with("id", "minecraft:falling_block")
        .with("Pos", Tag::List(vec![Tag::Double(0.5); 3]))
        .with("BlockState", "minecraft:sand")
        .with("NoGravity", true)
        .with("Silent", true);
    let Decoded::Record(entity) = decode(&stored) else {
        panic!("a falling block decodes");
    };
    let falling = type_of("minecraft:falling_block");
    let no_gravity = data::index(falling, "DATA_NO_GRAVITY").unwrap();
    let silent = data::index(falling, "DATA_SILENT").unwrap();
    assert_eq!(no_gravity, 5);
    assert_eq!(
        entity.base.data.get(no_gravity),
        Some(&data::DataValue::Boolean(true))
    );
    assert_eq!(
        entity.base.data.get(silent),
        Some(&data::DataValue::Boolean(true))
    );
    assert!(entity.base.data.is_dirty_at(no_gravity));
    // Without the keys nothing is set.
    let mut plain = stored;
    plain.remove("NoGravity");
    plain.remove("Silent");
    let Decoded::Record(entity) = decode(&plain) else {
        panic!("a falling block decodes");
    };
    assert!(entity.base.data.values().is_empty());
}

/// Setting a slot to its default leaves it out and clean (vanilla's `set` ignores an unchanged
/// value, so the spawn and the first update never carry it); leaving a set value for the
/// default clears it and marks it dirty.
#[test]
fn set_typed_keeps_defaults_out_of_the_synched_data() {
    let phantom = types::type_id("minecraft:phantom").unwrap();
    let size = data::index(phantom, "ID_SIZE").unwrap();
    let mut synched = data::SynchedData::default();
    synched.set_typed(phantom, size, data::DataValue::Int(0));
    assert!(synched.values().is_empty());
    assert!(!synched.is_dirty());
    synched.set_typed(phantom, size, data::DataValue::Int(3));
    assert_eq!(synched.pack_dirty(), vec![(size, data::DataValue::Int(3))]);
    synched.set_typed(phantom, size, data::DataValue::Int(0));
    assert!(synched.values().is_empty());
    assert!(synched.is_dirty_at(size));

    let piglin = types::type_id("minecraft:piglin").unwrap();
    let baby = data::index(piglin, "DATA_BABY_ID").unwrap();
    let mut synched = data::SynchedData::default();
    synched.set_typed(piglin, baby, data::DataValue::Boolean(false));
    assert!(!synched.is_dirty());
}

/// A slot reset to its default is resent with that default by the typed pack.
#[test]
fn pack_dirty_typed_resends_reset_slots_with_their_default() {
    let horse = types::type_id("minecraft:horse").unwrap();
    let flags = data::index(horse, "DATA_ID_FLAGS").unwrap();
    let mut synched = data::SynchedData::default();
    synched.set(flags, data::DataValue::Byte(32));
    assert_eq!(
        synched.pack_dirty_typed(horse),
        vec![(flags, data::DataValue::Byte(32))]
    );
    assert!(synched.pack_dirty_typed(horse).is_empty());
    synched.reset(flags);
    assert_eq!(
        synched.pack_dirty_typed(horse),
        vec![(flags, data::DataValue::Byte(0))]
    );
    assert!(synched.pack_dirty_typed(horse).is_empty());
}

/// A value set to true and then back to its default produces two updates: the false is sent
/// too, so a client never keeps a stale animation flag (the wolf's begging head tilt).
#[test]
fn set_true_then_false_produces_two_updates() {
    let wolf = types::type_id("minecraft:wolf").unwrap();
    let interested = data::index(wolf, "DATA_INTERESTED_ID").unwrap();
    let mut synched = data::SynchedData::default();
    synched.set_typed(wolf, interested, data::DataValue::Boolean(true));
    assert_eq!(
        synched.pack_dirty_typed(wolf),
        vec![(interested, data::DataValue::Boolean(true))]
    );
    synched.set_typed(wolf, interested, data::DataValue::Boolean(false));
    assert_eq!(
        synched.pack_dirty_typed(wolf),
        vec![(interested, data::DataValue::Boolean(false))]
    );
    assert!(synched.pack_dirty_typed(wolf).is_empty());
}

/// The camel's pose and pose-change tick (a `pose` and a `long` slot) are resent too when a
/// sit ends.
#[test]
fn pack_dirty_typed_resends_pose_and_long_defaults() {
    let camel = types::type_id("minecraft:camel").unwrap();
    let pose = data::index(camel, "DATA_POSE").unwrap();
    let tick = data::index(camel, "LAST_POSE_CHANGE_TICK").unwrap();
    let mut synched = data::SynchedData::default();
    synched.set(pose, data::DataValue::Int(10));
    synched.set(tick, data::DataValue::Encoded(vec![0x96, 0x01]));
    synched.pack_dirty_typed(camel);
    synched.reset(pose);
    synched.reset(tick);
    assert_eq!(
        synched.pack_dirty_typed(camel),
        vec![
            (pose, data::DataValue::Int(0)),
            (tick, data::DataValue::Encoded(vec![0]))
        ]
    );
}

/// Every slot of every entity type: a value cleared back to its default goes out once with
/// that default, and a default the client already has does not go out again.
#[test]
fn every_reset_slot_sends_its_default_once() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for type_id in 0..plank_data::entities::ENTITY_TYPES.len() {
        let type_id = i32::try_from(type_id).unwrap();
        for slot in data::layout(type_id).unwrap() {
            let what = format!("type {type_id} {} ({:?})", slot.name, slot.default);
            let mut synched = data::SynchedData::default();
            synched.set(slot.index, data::DataValue::Encoded(vec![0x7f, 0x7f]));
            synched.pack_dirty_typed(type_id);
            synched.reset(slot.index);
            let packed = synched.pack_dirty_typed(type_id);
            assert_eq!(packed.len(), 1, "{what}");
            let default = packed[0].1.clone();
            synched.set_typed(type_id, slot.index, default.clone());
            synched.reset(slot.index);
            assert!(synched.pack_dirty_typed(type_id).is_empty(), "{what}");
            let mut fresh = data::SynchedData::default();
            fresh.set_typed(type_id, slot.index, default);
            assert!(!fresh.is_dirty(), "{what}");
        }
    }
}

/// `computeSpeed`: the position change between two base ticks, zero after a teleport
/// (`reapplyPosition`) and after a change of the box or the pose (`refreshDimensions`).
#[test]
fn the_known_speed_is_the_position_change_between_base_ticks() {
    let mut base = pig_with_health(10.0).base;
    let zero = Vec3::new(0.0, 0.0, 0.0);
    base.motion = Vec3::new(5.0, 0.0, 0.0);
    base.compute_speed();
    assert_eq!(base.last_known_speed(), zero);
    base.pos.x += 0.25;
    base.compute_speed();
    assert_eq!(base.last_known_speed(), Vec3::new(0.25, 0.0, 0.0));
    base.compute_speed();
    assert_eq!(base.last_known_speed(), zero);

    base.pos.x += 8.0;
    base.forget_known_position();
    base.compute_speed();
    assert_eq!(base.last_known_speed(), zero, "a teleport");

    base.pos.z += 0.5;
    base.height *= 0.5;
    base.compute_speed();
    assert_eq!(base.last_known_speed(), zero, "a new box");

    base.pos.z += 0.5;
    let pose = data::index(base.type_id, "DATA_POSE").unwrap();
    base.data.set(pose, data::DataValue::Int(5));
    base.compute_speed();
    assert_eq!(base.last_known_speed(), zero, "a new pose");
    base.pos.z += 0.5;
    base.compute_speed();
    assert_eq!(base.last_known_speed(), Vec3::new(0.0, 0.0, 0.5));
}

// =============================================================================================
// Displays, interactions and markers
// =============================================================================================

const STANDING: [&str; 5] = [
    "minecraft:block_display",
    "minecraft:item_display",
    "minecraft:text_display",
    "minecraft:interaction",
    "minecraft:marker",
];

/// The record a stored `name` at `pos` with the keys of `extra` decodes into, added to
/// `world`.
fn add_stored(world: &mut MemoryWorld, name: &str, pos: Vec3, extra: &Compound) -> i32 {
    let mut stored = Compound::new().with("id", name).with(
        "Pos",
        Tag::List(vec![
            Tag::Double(pos.x),
            Tag::Double(pos.y),
            Tag::Double(pos.z),
        ]),
    );
    for (key, value) in extra.iter() {
        stored.insert(key, value.clone());
    }
    let Decoded::Record(mut record) = decode(&stored) else {
        panic!("{name} decodes into a record");
    };
    record.base.id = world.context().entity_ids.next();
    add_fresh_entity(world, *record)
}

/// None of them falls, moves, burns out or is moved by a piston; a tick only counts.
#[test]
fn displays_interactions_and_markers_only_stand_there() {
    let mut world = MemoryWorld::new();
    let stone = default_state("minecraft:stone").unwrap();
    world.put(BlockPos::new(0, 60, 0), stone);
    let burning = Compound::new().with("Fire", 40_i16).with(
        "Motion",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(0.0), Tag::Double(0.0)]),
    );
    let start = at(0.5, 66.0, 0.5);
    let ids: Vec<i32> = STANDING
        .iter()
        .map(|name| add_stored(&mut world, name, start, &burning))
        .collect();
    let falling = add_fresh_entity(&mut world, item(900, start));
    world.step(3);
    let entities = &world.context_ref().entities;
    assert!(entities.get(falling).unwrap().base.pos.y < start.y);
    assert!(!crate::piston::entities::ignores_push(
        &world,
        IndexEntry::Entity(falling)
    ));
    for (&id, name) in ids.iter().zip(STANDING) {
        let base = &entities.get(id).unwrap().base;
        assert_eq!(base.pos, start, "{name}");
        assert_eq!(base.remaining_fire_ticks, 40, "{name}");
        assert_eq!(base.tick_count, 3, "{name}");
        assert!(
            crate::piston::entities::ignores_push(&world, IndexEntry::Entity(id)),
            "{name}"
        );
    }
}

/// Only an interaction is picked by a ray, and no projectile hits any of them; its eyes are
/// at 0.85 of its height.
#[test]
fn only_an_interaction_is_picked_and_no_projectile_hits_it() {
    use super::players::NoPlayers;
    use super::projectile::{can_be_hit_by_projectile, is_pickable};

    let mut world = MemoryWorld::new();
    let tall = Compound::new().with("height", 2.0_f32);
    for name in STANDING {
        let id = add_stored(&mut world, name, at(0.5, 64.0, 0.5), &tall);
        let target = super::EntityRef::Stored(id);
        let interaction = name == "minecraft:interaction";
        assert_eq!(
            is_pickable(&world, &NoPlayers, target),
            interaction,
            "{name}"
        );
        assert!(
            !can_be_hit_by_projectile(&world, &NoPlayers, target),
            "{name}"
        );
        let record = world.context_ref().entities.get(id).unwrap();
        let eyes = if interaction { 1.7_f32 } else { 0.0 };
        assert!(
            (super::mob::eye_height_of(record) - eyes).abs() < 1e-6,
            "{name}"
        );
    }
    let primed = add_fresh_entity(&mut world, tnt(900, at(0.5, 64.0, 0.5)));
    assert!(can_be_hit_by_projectile(
        &world,
        &NoPlayers,
        super::EntityRef::Stored(primed)
    ));
}

/// An explosion takes no harm to them but pushes them: the motion grows, they stay.
#[test]
fn explosions_push_them_without_harm() {
    use crate::world::explosion::{
        BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals, explode,
    };

    let mut world = MemoryWorld::new();
    let none = Compound::new();
    let ids: Vec<i32> = STANDING
        .iter()
        .map(|name| add_stored(&mut world, name, at(11.5, 64.0, 8.5), &none))
        .collect();
    explode(
        &mut world,
        ExplosionParams {
            center: at(8.5, 64.5, 8.5),
            radius: 4.0,
            fire: false,
            interaction: BlockInteraction::Keep,
            source: None,
            damage_source: None,
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        },
    );
    for (&id, name) in ids.iter().zip(STANDING) {
        let record = world.context_ref().entities.get(id).expect(name);
        assert!(
            record.base.motion.x > 0.0,
            "{name}: {:?}",
            record.base.motion
        );
        assert!(record.base.needs_sync, "{name}");
    }
}

/// `getDimensionChangingDelay`, as a portal restarts the cooldown with it: a projectile 2, a
/// vehicle 10 whoever sits in it, any other entity 10 while its first passenger is a player,
/// else 300.
#[test]
fn a_portal_restarts_the_cooldown_of_each_kind_and_rider() {
    enum Rider {
        Nobody,
        Player,
        Pig,
    }
    for (name, rider, delay) in [
        ("minecraft:oak_boat", Rider::Nobody, 10),
        ("minecraft:minecart", Rider::Pig, 10),
        ("minecraft:horse", Rider::Player, 10),
        ("minecraft:horse", Rider::Pig, 300),
        ("minecraft:zombie", Rider::Nobody, 300),
        ("minecraft:arrow", Rider::Nobody, 2),
    ] {
        let mut world = MemoryWorld::new();
        let portal = default_state("minecraft:nether_portal").unwrap();
        for x in -1..=1 {
            for y in 62..=67 {
                for z in -1..=1 {
                    world.put(BlockPos::new(x, y, z), portal);
                }
            }
        }
        let cooling = Compound::new().with("PortalCooldown", 5);
        let id = add_stored(&mut world, name, at(0.5, 64.0, 0.5), &cooling);
        match rider {
            Rider::Nobody => {}
            Rider::Player => {
                let facts = crate::world::PlayerFacts::standing(100_000, at(0.5, 65.0, 0.5));
                world.add_player(facts);
                let entity = world.context().entities.get_mut(id).unwrap();
                entity.base.passenger_ids.push(100_000);
            }
            Rider::Pig => {
                let pig = world.add_mob("minecraft:pig", at(0.5, 64.0, 0.5));
                assert!(crate::entity::mount::mount(&mut world, pig, id), "{name}");
            }
        }
        world.step(1);
        let base = &world.context_ref().entities.get(id).unwrap().base;
        assert_eq!(base.portal_cooldown, delay - 1, "{name}");
    }
}
