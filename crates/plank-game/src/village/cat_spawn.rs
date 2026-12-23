//! The cat spawner (M11e SP): `CatSpawner`'s tick, village and swamp-hut paths.
//!
//! Every 1200 ticks (the timer counts down each tick, `nextTick--`, reset to 1200 when it
//! reaches zero or below) the source picks an alive player from the level random, draws a
//! spawn offset 8 to 31 blocks on each axis (magnitude `8 + nextInt(24)`, then a
//! `nextBoolean` sign, X before Z), and requires every chunk within 10 of the position. A
//! position that passes the cat's placement type is then either in a village (a village
//! point within two sections: more than four occupied homes within 48 blocks and fewer than
//! five cats in the 48×8×48 box around it; the cat is not persistent) or in a structure of
//! the cat-spawning tag (`minecraft:swamp_hut`, no cat within 16×8×16; the cat is
//! persistent). The village test comes first, so a village position never takes the hut
//! path.
//!
//! `spawnCat` creates the cat, snaps it to the spawn position with yaw 0 (Paper moves the
//! snap before the finalize, `MC-147659`), finalizes it with the difficulty at the spawn
//! position (the variant and sound variant read the level random from there), makes it
//! persistent on the hut path and adds it (Paper's default spawn reason). No other draw
//! happens: the spawn's yaw is the constant, not `EntityType.spawn`'s `nextFloat`.
//!
//! The structure lookup reads the chunk's saved `structures` compound (M11b's
//! [`plank_world::structure_bounds`]): the starts referenced by the chunk of the position,
//! checked for a piece containing it. The structure tag is not synchronized to clients, so
//! its one entry is kept here.

use plank_types::{BlockPos, Vec3};
use plank_world::structure_bounds;

use crate::entity::mob::{placement, spawn};
use crate::entity::types::type_id;
use crate::entity::{EntityKind, index::IndexEntry};
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::village::poi::{Occupancy, PoiKind};
use crate::world::BlockWorld;
use crate::world::difficulty::DifficultyInstance;

/// `CatSpawner.TICK_DELAY`: ticks between two attempts.
pub const TICK_DELAY: i32 = 1200;
/// The chunk margin an attempt requires loaded around the spawn position.
pub const CHUNK_DELTA: i32 = 10;
/// The smallest spawn offset magnitude (`8 + nextInt(24)` is 8 to 31).
pub const MIN_OFFSET: i32 = 8;
/// The spread of the offset magnitude (`nextInt(24)`).
pub const OFFSET_SPREAD: i32 = 24;
/// The village search radius for occupied homes.
pub const VILLAGE_SEARCH_RADIUS: i32 = 48;
/// How many occupied homes a village needs (the source requires more than four).
pub const MIN_OCCUPIED_HOMES: i64 = 4;
/// How many cats a village may have (the source spawns below five).
pub const MAX_CATS: usize = 5;
/// The vertical inflation of the cat search boxes.
pub const CAT_SEARCH_Y: f64 = 8.0;
/// The hut search radius.
pub const HUT_SEARCH_RADIUS: i32 = 16;
/// The structures cats spawn in (`StructureTags.CATS_SPAWN_IN`): exactly the swamp hut in
/// 26.3 (the registry is not synchronized, so the server jar's resolved structure tags,
/// not the network tag tables, carry it).
pub const CATS_SPAWN_IN: [&str; 1] = ["minecraft:swamp_hut"];

/// `CatSpawner.tick`: the cats it spawned (0 or 1).
pub fn cat_spawner_tick(world: &mut dyn BlockWorld, next_tick: &mut i32) -> i32 {
    *next_tick -= 1;
    if *next_tick > 0 {
        return 0;
    }
    *next_tick = TICK_DELAY;
    let Some(player) = random_player(world) else {
        return 0;
    };
    let random = &mut world.context().random;
    let x = offset_draw(random);
    let z = offset_draw(random);
    let spawn_pos = offset(player_block(&player), x, z);
    if !has_chunks_at(world, spawn_pos) || !can_spawn_cat(world, spawn_pos) {
        return 0;
    }
    if is_close_to_village(world, spawn_pos, 2) {
        return i32::from(spawn_in_village(world, spawn_pos));
    }
    if structure_with_piece_at(world, spawn_pos) {
        return i32::from(spawn_in_hut(world, spawn_pos));
    }
    0
}

/// One axis' offset: `(8 + L.nextInt(24)) * (L.nextBoolean() ? -1 : 1)`.
fn offset_draw(random: &mut dyn RandomSource) -> i32 {
    let magnitude = MIN_OFFSET + random.next_int_bounded(OFFSET_SPREAD);
    // `nextBoolean()` is `next(1) != 0`, the same top bit `nextInt(2)` returns.
    let sign = if random.next_int_bounded(2) != 0 {
        -1
    } else {
        1
    };
    magnitude * sign
}

/// `ServerLevel.getRandomPlayer`: an alive player picked from the level random, `None` when
/// there is none (no draw then).
fn random_player(world: &mut dyn BlockWorld) -> Option<crate::world::PlayerFacts> {
    let alive: Vec<crate::world::PlayerFacts> = world
        .players()
        .iter()
        .copied()
        .filter(|player| player.alive)
        .collect();
    if alive.is_empty() {
        return None;
    }
    let count = i32::try_from(alive.len()).unwrap_or(i32::MAX);
    let pick = world.context().random.next_int_bounded(count);
    #[allow(clippy::cast_sign_loss, reason = "nextInt(size) is 0..size")]
    alive.get(pick as usize).copied()
}

/// The player's `blockPosition`.
fn player_block(player: &crate::world::PlayerFacts) -> BlockPos {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Mth.floor of the coordinate"
    )]
    BlockPos::new(
        player.feet.x.floor() as i32,
        player.feet.y.floor() as i32,
        player.feet.z.floor() as i32,
    )
}

/// `LevelReader.hasChunksAt(x0, z0, x1, z1)`: every chunk of the rectangle is loaded.
fn has_chunks_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let (x0, x1) = (pos.x - CHUNK_DELTA, pos.x + CHUNK_DELTA);
    let (z0, z1) = (pos.z - CHUNK_DELTA, pos.z + CHUNK_DELTA);
    for chunk_x in (x0 >> 4)..=(x1 >> 4) {
        for chunk_z in (z0 >> 4)..=(z1 >> 4) {
            if !world.is_loaded(BlockPos::new(chunk_x * 16, 0, chunk_z * 16)) {
                return false;
            }
        }
    }
    true
}

/// `SpawnPlacements.isSpawnPositionOk(CAT, level, pos)`: the cat's placement type.
fn can_spawn_cat(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let Some(cat) = type_id("minecraft:cat") else {
        return false;
    };
    placement::check_position(world, cat, placement::placement_for(cat), pos)
}

/// `ServerLevel.isCloseToVillage(pos, distance)`: a village point within `distance`
/// sections (the POI manager's distance tracker).
fn is_close_to_village(world: &mut dyn BlockWorld, pos: BlockPos, distance: i32) -> bool {
    world
        .poi_manager()
        .is_some_and(|poi| poi.is_close_to_village(pos, distance))
}

/// The cat type id, or `None` when the registry lacks it.
fn cat_type() -> Option<i32> {
    type_id("minecraft:cat")
}

/// The cats whose box intersects `aabb`, as `getEntitiesOfClass(Cat.class, aabb)` counts
/// them.
fn cats_in(world: &dyn BlockWorld, aabb: &plank_data::shapes::Aabb) -> usize {
    let Some(cat) = cat_type() else {
        return 0;
    };
    let entities = &world.context_ref().entities;
    entities
        .query(aabb, |entry| match entry {
            IndexEntry::Entity(id) => entities
                .get(id)
                .is_some_and(|entity| entity.base.type_id == cat),
            IndexEntry::Player(_) => false,
        })
        .len()
}

/// The box `AABB(spawnPos).inflate(rx, ry, rz)`: the block's box grown on every side.
fn inflated_box(pos: BlockPos, rx: f64, ry: f64, rz: f64) -> plank_data::shapes::Aabb {
    let (x, y, z) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    [
        x - rx,
        y - ry,
        z - rz,
        x + 1.0 + rx,
        y + 1.0 + ry,
        z + 1.0 + rz,
    ]
}

/// `CatSpawner.spawnInVillage`: more than four occupied homes within 48 blocks and fewer
/// than five cats in the inflated box; a non-persistent cat.
fn spawn_in_village(world: &mut dyn BlockWorld, spawn_pos: BlockPos) -> bool {
    let homes = world.poi_manager().map_or(0, |poi| {
        poi.count_in_range(
            |kind| kind == PoiKind::Home,
            spawn_pos,
            VILLAGE_SEARCH_RADIUS,
            Occupancy::IsOccupied,
        )
    });
    if i64::try_from(homes).unwrap_or(i64::MAX) <= MIN_OCCUPIED_HOMES {
        return false;
    }
    let aabb = inflated_box(
        spawn_pos,
        f64::from(VILLAGE_SEARCH_RADIUS),
        CAT_SEARCH_Y,
        f64::from(VILLAGE_SEARCH_RADIUS),
    );
    if cats_in(world, &aabb) >= MAX_CATS {
        return false;
    }
    spawn_cat(world, spawn_pos, false)
}

/// `CatSpawner.spawnInHut`: no cat in the 16×8×16 inflated box; a persistent cat.
fn spawn_in_hut(world: &mut dyn BlockWorld, spawn_pos: BlockPos) -> bool {
    let aabb = inflated_box(
        spawn_pos,
        f64::from(HUT_SEARCH_RADIUS),
        CAT_SEARCH_Y,
        f64::from(HUT_SEARCH_RADIUS),
    );
    if cats_in(world, &aabb) != 0 {
        return false;
    }
    spawn_cat(world, spawn_pos, true)
}

/// `StructureManager.getStructureWithPieceAt(pos, StructureTags.CATS_SPAWN_IN).isValid()`:
/// a start of a cat-spawning structure referenced by the position's chunk, with a piece
/// containing the position.
fn structure_with_piece_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let holder = pos.chunk();
    let Some(structures) = world.chunk_at(holder).and_then(|chunk| chunk.structures()) else {
        return false;
    };
    for id in CATS_SPAWN_IN {
        for start_chunk in structure_bounds::references(structures, id, holder) {
            let Some(start) = world
                .chunk_at(start_chunk)
                .and_then(|chunk| chunk.structures())
                .and_then(|structures| structure_bounds::start(structures, id))
            else {
                continue;
            };
            if structure_bounds::has_piece_at(start, pos) {
                return true;
            }
        }
    }
    false
}

/// `CatSpawner.spawnCat`: the cat at `spawn_pos`, finalized with the difficulty there, made
/// persistent for the hut path and added. Paper moves the snap before the finalize
/// (`MC-147659`), so the variant context reads the spawn position; the rotation is the
/// constant 0. Whether the level kept it (the spawn hook may cancel it).
fn spawn_cat(world: &mut dyn BlockWorld, spawn_pos: BlockPos, persistent: bool) -> bool {
    let Some(cat) = cat_type() else {
        return false;
    };
    // `EntityType.CAT.create(level, NATURAL)`, then Paper's `snapTo(spawnPos, 0, 0)`: the
    // block's bottom centre, yaw and pitch 0.
    let at = Vec3::new(
        f64::from(spawn_pos.x) + 0.5,
        f64::from(spawn_pos.y),
        f64::from(spawn_pos.z) + 0.5,
    );
    let mut entity = spawn::create(world, cat, at);
    entity.base.pos = at;
    entity.base.old_pos = at;
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    entity.base.pitch = 0.0;
    entity.base.old_pitch = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
    }
    let difficulty = DifficultyInstance::at(&*world, spawn_pos);
    spawn::finalize_with(
        world,
        &mut entity,
        SpawnReason::Natural,
        &mut spawn::SpawnGroupData::default(),
        difficulty,
    );
    if persistent && let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.persistence_required = true;
    }
    // `addFreshEntityWithPassengers(cat)`: Paper's default spawn reason.
    spawn::add_mob(world, entity, SpawnReason::Default).is_some()
}

/// The spawn position `pos` offset by a drawn magnitude and sign, as the source builds it
/// (`pos.offset(x, 0, z)`).
pub fn offset(pos: BlockPos, x: i32, z: i32) -> BlockPos {
    BlockPos::new(pos.x + x, pos.y, pos.z + z)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::float_cmp,
        clippy::cast_possible_truncation,
        reason = "test data"
    )]

    use std::fmt::Write as _;
    use std::sync::Arc;

    use plank_types::Vec3;

    use super::*;
    use crate::hooks::HookId;
    use crate::hooks::recording::{Answer, Call, RecordingHooks};
    use crate::loot::random::LegacyRandom;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryWorld;

    fn stone() -> u16 {
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    }

    /// A stone floor at y 63 wide enough for the ±31 offset, one player at the origin and
    /// seeded randoms (the entity, level and shuffle seeds are `seed`, `seed + 1000`,
    /// `seed + 2000`).
    fn flat(seed: i64) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -40..=40 {
            for z in -40..=40 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        world.add_player(PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5)));
        world.seed_randoms(seed, seed + 1000, seed + 2000);
        world
    }

    fn cat_type_id() -> i32 {
        type_id("minecraft:cat").unwrap()
    }

    fn cat_ids(world: &MemoryWorld) -> Vec<i32> {
        let cat = cat_type_id();
        world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| entity.base.type_id == cat)
            .map(|entity| entity.base.id)
            .collect()
    }

    fn cat_count(world: &MemoryWorld) -> usize {
        cat_ids(world).len()
    }

    fn cat_pos(world: &MemoryWorld) -> Vec3 {
        let id = cat_ids(world)[0];
        world.context_ref().entities.get(id).unwrap().base.pos
    }

    fn cat_persistent(world: &MemoryWorld) -> bool {
        let id = cat_ids(world)[0];
        match &world.context_ref().entities.get(id).unwrap().kind {
            EntityKind::Mob(mob) => mob.mob.persistence_required,
            _ => panic!("not a mob"),
        }
    }

    /// Discards every cat (the oracle's `discardSpawned`).
    fn remove_cats(world: &mut MemoryWorld) {
        for id in cat_ids(world) {
            crate::entity::mob::remove_mob(world, id, crate::entity::RemovalReason::Discarded);
        }
    }

    /// Adds an occupied point of interest at `pos` (the oracle's `bed`/`bell` + `occupy`).
    fn occupy(world: &mut MemoryWorld, pos: BlockPos, kind: PoiKind) {
        world.poi_mut().add(pos, kind);
        let taken = world
            .poi_mut()
            .take(|poi| poi == kind, |_, _| true, pos, 2, 0);
        assert!(taken.is_some(), "no ticket at {pos:?}");
    }

    /// `count` occupied homes around the origin.
    fn homes(world: &mut MemoryWorld, count: i32) {
        for i in 0..count {
            occupy(world, BlockPos::new(1 + i, 64, 0), PoiKind::Home);
        }
    }

    fn village(seed: i64) -> MemoryWorld {
        let mut world = flat(seed);
        homes(&mut world, 5);
        occupy(&mut world, BlockPos::new(0, 64, 1), PoiKind::Meeting);
        world
    }

    /// The drawn spawn position from a level random at `seed`: the player pick, then X
    /// magnitude, X sign, Z magnitude, Z sign, as the source draws them.
    fn drawn_position(seed: i64, player: BlockPos) -> BlockPos {
        let mut random = LegacyRandom::new(seed);
        // `getRandomPlayer`: nextInt over the alive players (one here).
        let _ = random.next_int_bounded(1);
        let axis = |random: &mut LegacyRandom| {
            let magnitude = MIN_OFFSET + random.next_int_bounded(OFFSET_SPREAD);
            let sign = if random.next_int_bounded(2) != 0 {
                -1
            } else {
                1
            };
            magnitude * sign
        };
        let (x, z) = (axis(&mut random), axis(&mut random));
        offset(player, x, z)
    }

    #[test]
    fn m11e_sp_cat_spawner_counts_down_and_resets_the_timer() {
        let mut world = flat(1);
        world.set_players(Vec::new());
        let mut next_tick = 5;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(next_tick, 4);
        next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(next_tick, TICK_DELAY);
        // No player: getRandomPlayer draws nothing.
        assert_eq!(
            world.context().random.next_long(),
            LegacyRandom::new(1001).next_long()
        );
    }

    #[test]
    fn m11e_sp_cat_spawner_draws_magnitude_then_sign_per_axis() {
        let mut world = village(2);
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 1);
        let expected = drawn_position(1002, BlockPos::new(0, 64, 0));
        assert_eq!(
            cat_pos(&world),
            Vec3::new(
                f64::from(expected.x) + 0.5,
                64.0,
                f64::from(expected.z) + 0.5
            )
        );
        assert!(
            !cat_persistent(&world),
            "the village path is not persistent"
        );
    }

    #[test]
    fn m11e_sp_cat_spawner_village_requires_five_occupied_homes() {
        let mut world = flat(3);
        homes(&mut world, 4);
        occupy(&mut world, BlockPos::new(0, 64, 1), PoiKind::Meeting);
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(cat_count(&world), 0);
        // The fifth home makes it a village.
        occupy(&mut world, BlockPos::new(9, 64, 0), PoiKind::Home);
        next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 1);
        assert_eq!(cat_count(&world), 1);
    }

    #[test]
    fn m11e_sp_cat_spawner_village_caps_at_five_cats() {
        let mut world = village(4);
        for i in 0..5 {
            world.add_mob("minecraft:cat", Vec3::new(0.5 + f64::from(i), 64.0, 0.5));
        }
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(cat_count(&world), 5);
        remove_cats(&mut world);
        // Four cats is below the cap.
        for i in 0..4 {
            world.add_mob("minecraft:cat", Vec3::new(0.5 + f64::from(i), 64.0, 0.5));
        }
        next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 1);
        assert_eq!(cat_count(&world), 5);
    }

    /// Registers a saved swamp-hut start with one piece of `piece` bounds, referenced by the
    /// chunk of `pos`, in the 26.3 form (with the start's `id`).
    fn swamp_hut(world: &mut MemoryWorld, pos: BlockPos, piece: [i32; 6]) {
        swamp_hut_form(world, pos, piece, true);
    }

    /// [`swamp_hut`] with or without the start's `id`: 26.4 saved starts have none (the
    /// `starts` map key names the structure).
    fn swamp_hut_form(world: &mut MemoryWorld, pos: BlockPos, piece: [i32; 6], with_id: bool) {
        use plank_nbt::{Compound, Tag};
        let chunk = pos.chunk();
        let children = Tag::List(vec![Tag::Compound(
            Compound::new().with("BB", Tag::IntArray(piece.to_vec())),
        )]);
        let start = if with_id {
            Compound::new()
                .with("id", "minecraft:swamp_hut")
                .with("Children", children)
        } else {
            Compound::new().with("Children", children)
        };
        let structures = Compound::new()
            .with("starts", Compound::new().with("minecraft:swamp_hut", start))
            .with(
                "References",
                Compound::new().with("minecraft:swamp_hut", Tag::LongArray(vec![chunk.pack()])),
            );
        world.put_structures(pos, structures);
    }

    #[test]
    fn m11e_sp_cat_spawner_hut_path_spawns_a_persistent_cat() {
        let mut world = flat(5);
        let spawn_pos = drawn_position(1005, BlockPos::new(0, 64, 0));
        swamp_hut(
            &mut world,
            spawn_pos,
            [
                spawn_pos.x - 2,
                spawn_pos.y,
                spawn_pos.z - 2,
                spawn_pos.x + 2,
                spawn_pos.y + 4,
                spawn_pos.z + 2,
            ],
        );
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 1);
        assert!(cat_persistent(&world), "the hut path is persistent");
        remove_cats(&mut world);
        // A cat within 16 blocks blocks the hut path.
        world.add_mob("minecraft:cat", Vec3::new(0.5, 64.0, 0.5));
        next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
    }

    /// 26.4 saved starts carry no id (the `starts` map key names the structure), so the hut
    /// path still finds the piece; 26.3 needs the id.
    #[test]
    fn m11e_sp_cat_spawner_hut_path_reads_the_26_4_start_form() {
        use plank_data::GameVersion;

        for (version, with_id, expected) in [
            (GameVersion::V26_3, false, 0),
            (GameVersion::V26_4, false, 1),
            (GameVersion::V26_4, true, 1),
        ] {
            plank_data::game_data::with_version(version, || {
                let mut world = flat(5);
                let spawn_pos = drawn_position(1005, BlockPos::new(0, 64, 0));
                swamp_hut_form(
                    &mut world,
                    spawn_pos,
                    [
                        spawn_pos.x - 2,
                        spawn_pos.y,
                        spawn_pos.z - 2,
                        spawn_pos.x + 2,
                        spawn_pos.y + 4,
                        spawn_pos.z + 2,
                    ],
                    with_id,
                );
                let mut next_tick = 1;
                assert_eq!(
                    cat_spawner_tick(&mut world, &mut next_tick),
                    expected,
                    "{version} with_id={with_id}"
                );
                assert_eq!(cat_count(&world), usize::try_from(expected).unwrap());
            });
        }
    }

    #[test]
    fn m11e_sp_cat_spawner_village_wins_over_the_hut() {
        let mut world = village(6);
        for i in 0..5 {
            world.add_mob("minecraft:cat", Vec3::new(0.5 + f64::from(i), 64.0, 0.5));
        }
        let spawn_pos = drawn_position(1006, BlockPos::new(0, 64, 0));
        swamp_hut(
            &mut world,
            spawn_pos,
            [
                spawn_pos.x - 2,
                spawn_pos.y,
                spawn_pos.z - 2,
                spawn_pos.x + 2,
                spawn_pos.y + 4,
                spawn_pos.z + 2,
            ],
        );
        // The village path is chosen and capped; the hut would have spawned.
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(cat_count(&world), 5);
    }

    #[test]
    fn m11e_sp_cat_spawner_requires_loaded_chunks() {
        let mut world = village(7);
        let spawn_pos = drawn_position(1007, BlockPos::new(0, 64, 0));
        let corner = BlockPos::new(spawn_pos.x + CHUNK_DELTA, 0, spawn_pos.z + CHUNK_DELTA);
        world.unload(corner.chunk());
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(cat_count(&world), 0);
        assert_eq!(next_tick, TICK_DELAY, "the timer still reset");
    }

    #[test]
    fn m11e_sp_cat_spawner_spawn_cancelled_leaves_nothing() {
        let mut world = village(8);
        let hooks = Arc::new(RecordingHooks::new());
        hooks.answer(HookId::EntitySpawn, Answer::Cancel);
        world.context().hooks = hooks.clone();
        let mut next_tick = 1;
        assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
        assert_eq!(cat_count(&world), 0);
        let calls = hooks.calls_of(HookId::EntitySpawn);
        assert_eq!(calls.len(), 1);
        match calls[0] {
            Call::EntitySpawn(_, event) => {
                assert_eq!(event.entity_type, "minecraft:cat");
                assert_eq!(event.reason, SpawnReason::Default);
            }
            ref other => panic!("unexpected {other:?}"),
        }
    }

    // --- the oracle -------------------------------------------------------------------------

    /// The oracle fixture (`SpawnerGolden`, fixture `e3_spawner`) as a `MemoryWorld`: the real
    /// flat terrain stands at fixture y -124 (absolute -60, solid at -61), the player and
    /// points of interest at their relative positions plus the origin 64, and the cat
    /// spawner's level random at `seed`.
    fn oracle_world(homes_count: i32, cats: i32, seed: i64) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in 20..=120 {
            for z in 20..=120 {
                world.put(BlockPos::new(x, -61, z), stone());
            }
        }
        world.add_player(PlayerFacts::standing(1, Vec3::new(72.5, -60.0, 72.5)));
        for i in 0..homes_count.max(0) {
            occupy(
                &mut world,
                BlockPos::new(66 + (i % 8) * 3, -60, 66 + (i / 8) * 3),
                PoiKind::Home,
            );
        }
        occupy(&mut world, BlockPos::new(80, -60, 68), PoiKind::Meeting);
        place_oracle_cats(&mut world, cats);
        world.seed_randoms(0, seed, 0);
        world
    }

    /// The oracle's `placeExistingCats`: no-AI cats in a row at rel (4.5 + i, ground, 12.5).
    fn place_oracle_cats(world: &mut MemoryWorld, cats: i32) {
        for i in 0..cats.max(0) {
            let id = world.add_mob("minecraft:cat", Vec3::new(68.5 + f64::from(i), -60.0, 76.5));
            if let Some(entity) = world.context().entities.get_mut(id)
                && let EntityKind::Mob(mob) = &mut entity.kind
            {
                mob.mob.no_ai = true;
            }
        }
    }

    /// One oracle attempt: discard the cats, re-place `cats`, reset the timer to 1, seed the
    /// level random with `seed` and tick once.
    fn oracle_attempt(world: &mut MemoryWorld, cats: i32, seed: i64) -> usize {
        remove_cats(world);
        place_oracle_cats(world, cats);
        let mut next_tick = 1;
        world.context().random = LegacyRandom::new(seed);
        cat_spawner_tick(world, &mut next_tick);
        cat_count(world)
    }

    /// The oracle's seed search: attempts, first seed that raises the cat count, trace.
    fn oracle_search(homes_count: i32, cats: i32, attempts: i32) -> (i64, String) {
        let mut world = oracle_world(homes_count, cats, 0);
        let existing = cat_count(&world);
        let mut trace = String::new();
        let mut found = -1;
        for i in 0..attempts {
            let n = oracle_attempt(&mut world, cats, i64::from(i));
            let _ = write!(trace, "{i}:{n} ");
            if n > existing {
                found = i64::from(i);
                break;
            }
        }
        (found, trace)
    }

    #[test]
    fn m11e_sp_cat_spawner_matches_the_oracle_village_search() {
        assert_eq!(oracle_search(8, 0, 300), (0, "0:1 ".to_owned()));
        assert_eq!(
            oracle_search(8, 5, 5),
            (-1, "0:5 1:5 2:5 3:5 4:5 ".to_owned())
        );
        assert_eq!(
            oracle_search(0, -1, 5),
            (-1, "0:0 1:0 2:0 3:0 4:0 ".to_owned())
        );
    }

    #[test]
    fn m11e_sp_cat_spawner_matches_the_oracle_village_replay() {
        let mut world = oracle_world(8, 0, 0);
        let n = oracle_attempt(&mut world, 0, 0);
        assert_eq!(n, 1);
        // The oracle's `C cat_village pos=20,-124,-23 persistent=false`: relative to the
        // origin 64, so absolute (84, -60, 41).
        assert_eq!(
            cat_pos(&world),
            Vec3::new(84.5, -60.0, 41.5),
            "the cat's position"
        );
        assert!(!cat_persistent(&world));
        // `K cat_village replay seed=0 lr=629bc2229cefe94d`: every level-random draw of the
        // tick (the offset, the variant, the sound variant, the generic finalize) matches.
        assert_eq!(
            format!("{:x}", world.context().random.next_long().cast_unsigned()),
            "629bc2229cefe94d"
        );
    }

    #[test]
    fn m11e_sp_cat_spawner_matches_the_oracle_hut_search() {
        // The hut case stands on the fixture's stone platform (y 63) at rel y 0 (absolute
        // 64), a swamp biome, and a saved swamp-hut start whose piece holds the spawn.
        let mut world = MemoryWorld::new();
        for x in 64..=95 {
            for z in 64..=95 {
                world.put(BlockPos::new(x, 63, z), stone());
            }
        }
        let swamp = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|registry| registry.id_of("minecraft:swamp"))
            .unwrap_or(0);
        world.fill_biome(swamp);
        world.add_player(PlayerFacts::standing(1, Vec3::new(72.5, 64.0, 72.5)));
        world.seed_randoms(0, 0, 0);
        // The oracle's start box (rel 16..22 x, 0..6 y, 16..24 z) as one piece.
        swamp_hut(
            &mut world,
            BlockPos::new(80, 64, 80),
            [80, 64, 80, 86, 70, 88],
        );
        let mut trace = String::new();
        let mut found = -1;
        for i in 0..8 {
            remove_cats(&mut world);
            let mut next_tick = 1;
            world.context().random = LegacyRandom::new(i);
            cat_spawner_tick(&mut world, &mut next_tick);
            let n = cat_count(&world);
            let _ = write!(trace, "{i}:{n} ");
            if n > 0 {
                found = i;
                break;
            }
        }
        // `K cat_hut seed=0 found=5 trace=0:0 1:0 2:0 3:0 4:0 5:1 `.
        assert_eq!(found, 5, "trace {trace}");
        assert_eq!(trace, "0:0 1:0 2:0 3:0 4:0 5:1 ");
        assert_eq!(cat_pos(&world), Vec3::new(84.5, 64.0, 88.5));
        assert!(cat_persistent(&world));
    }
}
