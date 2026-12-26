use std::cell::RefCell;
use std::sync::Arc;

use plank_data::entities::MobCategory;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::mob::spawn;
use crate::entity::types::type_id;
use crate::hooks::{GameHooks, PreEntitySpawn, PreSpawnDecision, Scope};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

#[derive(Default)]
struct Nearby {
    owners: Vec<usize>,
    existing: RefCell<Vec<(usize, MobCategory)>>,
    backoff: i32,
}

impl NearbyPlayerAccess for Nearby {
    fn owners(&self, _chunk: ChunkPos) -> &[usize] {
        &self.owners
    }

    fn allowance(&self, _chunk: ChunkPos, _category: MobCategory) -> i32 {
        70
    }

    fn record_existing(&self, owner: usize, category: MobCategory) {
        self.existing.borrow_mut().push((owner, category));
    }

    fn record_spawn(&mut self, _chunk: ChunkPos, _category: MobCategory) {}

    fn record_backoff(&mut self, _chunk: ChunkPos, _category: MobCategory) {
        self.backoff += 1;
    }
}

#[derive(Debug)]
struct PreHooks(PreSpawnDecision);

impl GameHooks for PreHooks {
    fn active(&self) -> bool {
        true
    }

    fn pre_entity_spawn(&self, _scope: Scope, _event: &PreEntitySpawn) -> PreSpawnDecision {
        self.0
    }
}

fn add(world: &mut MemoryWorld, name: &str, x: f64) -> i32 {
    let ty = type_id(&format!("minecraft:{name}")).unwrap();
    let entity = spawn::create(world, ty, Vec3::new(x, 64.0, 0.5));
    spawn::add_mob(world, entity, crate::hooks::SpawnReason::Natural).unwrap()
}

fn add_with_reason(
    world: &mut MemoryWorld,
    name: &str,
    x: f64,
    reason: crate::hooks::SpawnReason,
) -> i32 {
    let ty = type_id(&format!("minecraft:{name}")).unwrap();
    let entity = spawn::create(world, ty, Vec3::new(x, 64.0, 0.5));
    spawn::add_mob(world, entity, reason).unwrap()
}

#[test]
fn m11b_spawn_state_build_counts_the_store_once_and_seeds_every_owner() {
    let mut world = MemoryWorld::new();
    let zombie = add(&mut world, "zombie", 0.5);
    let cow = add(&mut world, "cow", 16.5);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(cow).unwrap().kind {
        mob.mob.persistence_required = true;
    }
    assert!(world.context_ref().entities.get(zombie).is_some());

    let nearby = Nearby {
        owners: vec![0, 1],
        ..Nearby::default()
    };
    let state = SpawnState::build(
        &mut world,
        &[ChunkPos::new(0, 0), ChunkPos::new(1, 0)],
        &nearby,
    );

    assert_eq!(state.category_counts[0], 1);
    assert_eq!(state.category_counts[1], 0);
    assert_eq!(
        *nearby.existing.borrow(),
        vec![(0, MobCategory::Monster), (1, MobCategory::Monster),]
    );
}

/// Paper's `count-all-mobs-for-spawning` defaults to false: only natural and chunk-generation
/// spawns fill the caps (and the spawn-cost potential); spawner, split, bred, egg and default
/// spawns are invisible to them.
#[test]
fn spawn_state_counts_only_natural_and_chunk_generation_spawns() {
    use crate::hooks::SpawnReason;
    let mut world = MemoryWorld::new();
    add_with_reason(&mut world, "zombie", 0.5, SpawnReason::Natural);
    add_with_reason(&mut world, "zombie", 1.5, SpawnReason::Spawner);
    add_with_reason(&mut world, "slime", 2.5, SpawnReason::SlimeSplit);
    add_with_reason(&mut world, "pig", 16.5, SpawnReason::ChunkGen);
    add_with_reason(&mut world, "cow", 17.5, SpawnReason::Breeding);
    add_with_reason(&mut world, "chicken", 18.5, SpawnReason::Egg);
    add_with_reason(&mut world, "zombie", 3.5, SpawnReason::Default);

    let nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let state = SpawnState::build(
        &mut world,
        &[ChunkPos::new(0, 0), ChunkPos::new(1, 0)],
        &nearby,
    );

    assert_eq!(
        state.category_counts[0], 1,
        "only the natural zombie counts"
    );
    assert_eq!(state.category_counts[1], 1, "only the chunk-gen pig counts");
    assert_eq!(
        *nearby.existing.borrow(),
        vec![(0, MobCategory::Monster), (0, MobCategory::Creature)]
    );
}

/// A naturally spawned pillager that has joined a raid counts nowhere (`Raider`'s
/// `requiresCustomPersistence`); the same pillager without a raid counts.
#[test]
fn spawn_state_skips_a_raider_in_an_active_raid() {
    use crate::hooks::SpawnReason;
    let mut world = MemoryWorld::new();
    let in_raid = add_with_reason(&mut world, "pillager", 0.5, SpawnReason::Natural);
    let free = add_with_reason(&mut world, "pillager", 1.5, SpawnReason::Natural);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(in_raid).unwrap().kind
        && let Some(data) = mob.species.raider_mut()
    {
        data.raid = Some(1);
    }
    assert!(world.context_ref().entities.get(free).is_some());

    let nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let state = SpawnState::build(&mut world, &[ChunkPos::new(0, 0)], &nearby);

    assert_eq!(
        state.category_counts[0], 1,
        "only the raidless pillager counts"
    );
    assert_eq!(*nearby.existing.borrow(), vec![(0, MobCategory::Monster)]);
}

/// `requiresCustomPersistence` mobs do not count toward the caps even when naturally
/// spawned: passengers, leashed mobs, bucket fish and block-carrying endermen.
#[test]
fn spawn_state_skips_custom_persistence_mobs() {
    use crate::hooks::SpawnReason;
    let mut world = MemoryWorld::new();
    add_with_reason(&mut world, "zombie", 0.5, SpawnReason::Natural);
    let rider = add_with_reason(&mut world, "zombie", 1.5, SpawnReason::Natural);
    world
        .context()
        .entities
        .get_mut(rider)
        .unwrap()
        .base
        .vehicle = Some(999);
    let cow = add_with_reason(&mut world, "cow", 16.5, SpawnReason::Natural);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(cow).unwrap().kind {
        mob.mob.leash = Some(crate::entity::leash::LeashData::new(
            crate::entity::leash::Holder::Entity(1000),
        ));
    }
    let cod = add_with_reason(&mut world, "cod", 2.5, SpawnReason::Natural);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(cod).unwrap().kind
        && let crate::entity::mob::species::Species::Cod(data) = &mut mob.species
    {
        data.from_bucket = true;
    }
    let enderman = add_with_reason(&mut world, "enderman", 3.5, SpawnReason::Natural);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(enderman).unwrap().kind
        && let crate::entity::mob::species::Species::Enderman(data) = &mut mob.species
    {
        data.carried = Some(1);
    }

    let nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let state = SpawnState::build(&mut world, &[ChunkPos::new(0, 0)], &nearby);

    assert_eq!(state.category_counts[0], 1, "only the plain zombie counts");
    assert_eq!(
        state.category_counts[1], 0,
        "the leashed cow does not count"
    );
    assert_eq!(state.category_counts[6], 0, "the bucket cod does not count");
    assert_eq!(*nearby.existing.borrow(), vec![(0, MobCategory::Monster)]);
}

#[test]
fn m11b_spawn_state_build_does_not_seed_caps_for_unowned_chunks() {
    let mut world = MemoryWorld::new();
    add(&mut world, "zombie", 0.5);

    let nearby = Nearby::default();
    let state = SpawnState::build(&mut world, &[ChunkPos::new(0, 0)], &nearby);
    assert_eq!(state.category_counts[0], 1);
    assert!(nearby.existing.borrow().is_empty());
}

/// A pack candidate outside the start chunk must be in an entity-ticking chunk
/// (`canSpawnEntitiesInChunk`); loaded but non-ticking neighbour chunks refuse the attempt
/// before any selection draw, while the start chunk itself always qualifies.
#[test]
fn pack_candidates_stay_in_the_start_or_an_entity_ticking_chunk() {
    let mut total_tested = 0_usize;
    for seed in 0..20 {
        let mut world = pack_world(PreSpawnDecision::Allow);
        for cx in -2..=2 {
            for cz in -2..=2 {
                if (cx, cz) != (0, 0) {
                    world.set_ticking(ChunkPos::new(cx, cz), false);
                }
            }
        }
        trace::TESTED.with(|tested| tested.borrow_mut().clear());
        trace::SPAWNED.with(|spawned| spawned.borrow_mut().clear());
        let mut state = SpawnState::default();
        let mut nearby = Nearby::default();
        let mut random = LegacyRandom::new(seed);
        spawn_packs_for_entries(
            &mut world,
            BlockPos::new(15, 0, 8),
            MobCategory::Monster,
            Some(&[one("zombie")]),
            &mut state,
            &mut nearby,
            Some(BlockPos::new(1000, 0, 0)),
            &mut random,
        );
        let tested: Vec<BlockPos> = trace::TESTED.with(|tested| {
            tested
                .borrow()
                .iter()
                .map(|(_, candidate)| *candidate)
                .collect()
        });
        total_tested += tested.len();
        assert!(
            tested
                .iter()
                .all(|candidate| candidate.chunk() == ChunkPos::new(0, 0)),
            "seed {seed}: candidates outside the start chunk passed: {tested:?}"
        );
    }
    assert!(total_tested > 0, "some candidate passed the type checks");
}

fn pack_world(decision: PreSpawnDecision) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -32..=32 {
        for z in -32..=32 {
            world.put(BlockPos::new(x, -1, z), stone);
        }
    }
    world.set_players(vec![PlayerFacts::standing(100, Vec3::new(40.0, 0.0, 8.0))]);
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.context().environment.sky_darken = 11;
    world.context().hooks = Arc::new(PreHooks(decision));
    world
}

fn one(name: &str) -> SpawnEntry {
    SpawnEntry {
        type_id: type_id(&format!("minecraft:{name}")).unwrap(),
        weight: 1,
        min_count: 1,
        max_count: 1,
    }
}

fn replay_three_aborted_packs(random: &mut dyn RandomSource) {
    for _ in 0..3 {
        let _ = random.next_float();
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(1);
    }
}

/// The single-position loop without a Paper cap (`maxSpawns` unbounded).
#[allow(clippy::too_many_arguments, reason = "the loop's inputs")]
fn spawn_packs_for_entries(
    world: &mut MemoryWorld,
    start: BlockPos,
    category: MobCategory,
    entries: Option<&[SpawnEntry]>,
    state: &mut SpawnState,
    nearby: &mut Nearby,
    level_spawn: Option<BlockPos>,
    random: &mut LegacyRandom,
) -> SpawnOutcome {
    spawn_category_for_position(
        world,
        start,
        category,
        entries,
        state,
        nearby,
        level_spawn,
        i32::MAX,
        random,
    )
}

mod structures {
    use plank_nbt::{Compound, Tag};

    use super::*;
    use crate::entity::mob::spawn_data::{biome_spawns, structure_override};

    fn piece(bounds: [i32; 6]) -> Tag {
        Tag::Compound(Compound::new().with("BB", Tag::IntArray(bounds.to_vec())))
    }

    fn start(name: &str, pieces: &[[i32; 6]]) -> Compound {
        Compound::new().with("id", name).with(
            "Children",
            Tag::List(pieces.iter().copied().map(piece).collect()),
        )
    }

    /// The 26.4 saved form: no structure id inside the start (the `starts` map key names it).
    fn start_without_id(pieces: &[[i32; 6]]) -> Compound {
        Compound::new().with(
            "Children",
            Tag::List(pieces.iter().copied().map(piece).collect()),
        )
    }

    /// Saves `start` in the chunk of `origin` and a reference to it there and in the chunks
    /// of `holders`.
    fn place(
        world: &mut MemoryWorld,
        name: &str,
        origin: BlockPos,
        start: Compound,
        holders: &[BlockPos],
    ) {
        let packed = origin.chunk().pack();
        let references = || Compound::new().with(name, Tag::LongArray(vec![packed]));
        world.put_structures(
            origin,
            Compound::new()
                .with("starts", Compound::new().with(name, start))
                .with("References", references()),
        );
        for holder in holders {
            if holder.chunk() != origin.chunk() {
                world.put_structures(*holder, Compound::new().with("References", references()));
            }
        }
    }

    fn list(name: &str, category: MobCategory) -> &'static [SpawnEntry] {
        &structure_override(name, category).unwrap().spawns
    }

    fn only(name: &str) -> i32 {
        type_id(&format!("minecraft:{name}")).unwrap()
    }

    fn biome(world: &MemoryWorld, pos: BlockPos, category: MobCategory) -> &'static [SpawnEntry] {
        biome_spawns(
            crate::environment::biome_zoom::biome_at(world, pos),
            category,
        )
    }

    fn world_in(biome: &str) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let id = plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .and_then(|registry| registry.id_of(biome))
            .unwrap();
        world.fill_biome(id);
        // Creates the origin chunk with that biome.
        world.put_structures(BlockPos::new(0, 0, 0), Compound::new());
        world
    }

    fn plains() -> MemoryWorld {
        world_in("minecraft:plains")
    }

    #[test]
    fn m11b_structure_swamp_hut_overrides_monsters_and_creatures_inside_pieces_only() {
        let mut world = plains();
        let name = "minecraft:swamp_hut";
        let hut = start(name, &[[0, 64, 0, 3, 68, 3], [9, 64, 0, 12, 68, 3]]);
        place(&mut world, name, BlockPos::new(0, 64, 0), hut, &[]);
        let witch = list(name, MobCategory::Monster);
        assert_eq!(witch.len(), 1);
        assert_eq!(witch[0].type_id, only("witch"));
        assert_eq!(list(name, MobCategory::Creature)[0].type_id, only("cat"));
        let inside = BlockPos::new(2, 65, 2);
        let between = BlockPos::new(6, 65, 2);
        assert_eq!(spawn_list_at(&world, inside, MobCategory::Monster), witch);
        assert_eq!(
            spawn_list_at(&world, inside, MobCategory::Creature),
            list(name, MobCategory::Creature)
        );
        assert_eq!(
            spawn_list_at(&world, between, MobCategory::Monster),
            biome(&world, between, MobCategory::Monster)
        );
        // No ambient override: the biome list.
        assert_eq!(
            spawn_list_at(&world, inside, MobCategory::Ambient),
            biome(&world, inside, MobCategory::Ambient)
        );
    }

    #[test]
    fn m11b_structure_monument_uses_its_whole_box_and_empties_axolotls() {
        let mut world = plains();
        let name = "minecraft:monument";
        let monument = start(name, &[[0, 40, 0, 3, 60, 3], [9, 40, 0, 12, 60, 3]]);
        place(&mut world, name, BlockPos::new(0, 40, 0), monument, &[]);
        let between = BlockPos::new(6, 50, 2);
        let guardian = list(name, MobCategory::Monster);
        assert_eq!(guardian[0].type_id, only("guardian"));
        assert_eq!(
            spawn_list_at(&world, between, MobCategory::Monster),
            guardian
        );
        assert!(spawn_list_at(&world, between, MobCategory::Axolotls).is_empty());
        // No terrain adaptation: the box does not grow.
        assert_eq!(
            structure_override(name, MobCategory::Monster)
                .unwrap()
                .margin,
            0
        );
        let outside = BlockPos::new(13, 50, 2);
        assert_eq!(
            spawn_list_at(&world, outside, MobCategory::Monster),
            biome(&world, outside, MobCategory::Monster)
        );
    }

    #[test]
    fn m11b_structure_outpost_box_grows_by_its_terrain_adaptation() {
        let mut world = plains();
        let name = "minecraft:pillager_outpost";
        let near = BlockPos::new(23, 64, 2);
        let beyond = BlockPos::new(24, 64, 2);
        let outpost = start(name, &[[0, 64, 0, 11, 80, 11]]);
        place(&mut world, name, BlockPos::new(0, 64, 0), outpost, &[near]);
        let pillager = list(name, MobCategory::Monster);
        assert_eq!(pillager[0].type_id, only("pillager"));
        assert_eq!(
            structure_override(name, MobCategory::Monster)
                .unwrap()
                .margin,
            12
        );
        assert_eq!(spawn_list_at(&world, near, MobCategory::Monster), pillager);
        assert_eq!(
            spawn_list_at(&world, beyond, MobCategory::Monster),
            biome(&world, beyond, MobCategory::Monster)
        );
    }

    #[test]
    fn m11b_structure_bastion_keeps_the_biome_list() {
        let mut world = plains();
        let name = "minecraft:bastion_remnant";
        assert!(structure_override(name, MobCategory::Monster).is_none());
        let bastion = start(name, &[[0, 30, 0, 15, 60, 15]]);
        place(&mut world, name, BlockPos::new(0, 40, 0), bastion, &[]);
        let inside = BlockPos::new(4, 40, 4);
        assert_eq!(
            spawn_list_at(&world, inside, MobCategory::Monster),
            biome(&world, inside, MobCategory::Monster)
        );
    }

    #[test]
    fn m11b_structure_ancient_city_empties_creatures() {
        let mut world = plains();
        let name = "minecraft:ancient_city";
        let city = start(name, &[[0, -50, 0, 15, -30, 15]]);
        place(&mut world, name, BlockPos::new(0, -40, 0), city, &[]);
        let inside = BlockPos::new(4, -40, 4);
        assert!(spawn_list_at(&world, inside, MobCategory::Creature).is_empty());
    }

    #[test]
    fn m11b_structure_invalid_malformed_unloaded_and_far_starts_are_ignored() {
        let name = "minecraft:monument";
        let pos = BlockPos::new(2, 50, 2);
        let biome_only = |world: &MemoryWorld| {
            assert_eq!(
                spawn_list_at(world, pos, MobCategory::Monster),
                biome(world, pos, MobCategory::Monster)
            );
        };
        let short_box = Tag::Compound(Compound::new().with("BB", Tag::IntArray(vec![0, 0, 0])));
        for bad in [
            Compound::new().with("id", "INVALID"),
            Compound::new().with("id", name),
            Compound::new()
                .with("id", name)
                .with("Children", Tag::List(vec![short_box.clone()])),
        ] {
            let mut world = plains();
            place(&mut world, name, BlockPos::new(0, 50, 0), bad, &[]);
            biome_only(&world);
        }
        // A reference whose start chunk is not loaded reads nothing and loads nothing.
        let mut world = plains();
        let origin = BlockPos::new(-16, 50, 0);
        let monument = start(name, &[[-16, 40, 0, 15, 60, 15]]);
        place(&mut world, name, origin, monument, &[pos]);
        assert_eq!(
            spawn_list_at(&world, pos, MobCategory::Monster),
            list(name, MobCategory::Monster)
        );
        world.unload(origin.chunk());
        biome_only(&world);
        assert!(world.chunk(origin.chunk()).is_none());
        // A reference more than 8 chunks away is discarded.
        let mut world = plains();
        let far = BlockPos::new(16 * 9, 50, 0);
        let wide = start(name, &[[0, 40, 0, 16 * 9 + 15, 60, 15]]);
        place(&mut world, name, far, wide, &[pos]);
        biome_only(&world);
    }

    /// 26.4 saved starts carry no id inside the start (the `starts` map key names the
    /// structure), so the spawn override still applies. 26.3 needs the id and stays on the
    /// biome list.
    #[test]
    fn m11b_structure_26_4_start_without_id_still_overrides() {
        use plank_data::GameVersion;

        let cases: [(&str, MobCategory, [i32; 6], BlockPos); 3] = [
            (
                "minecraft:swamp_hut",
                MobCategory::Monster,
                [0, 64, 0, 3, 68, 3],
                BlockPos::new(2, 65, 2),
            ),
            (
                "minecraft:fortress",
                MobCategory::Monster,
                [0, 64, 0, 3, 66, 3],
                BlockPos::new(2, 64, 2),
            ),
            (
                "minecraft:monument",
                MobCategory::Monster,
                [0, 40, 0, 3, 60, 3],
                BlockPos::new(2, 50, 2),
            ),
        ];
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            plank_data::game_data::with_version(version, || {
                for (name, category, piece, inside) in cases {
                    let mut world = plains();
                    let origin = BlockPos::new(0, piece[1], 0);
                    place(&mut world, name, origin, start_without_id(&[piece]), &[]);
                    let expected = if version == GameVersion::V26_4 {
                        list(name, category)
                    } else {
                        biome(&world, inside, category)
                    };
                    assert_eq!(
                        spawn_list_at(&world, inside, category),
                        expected,
                        "{version} {name}"
                    );
                }
            });
        }
    }

    #[test]
    fn m11b_structure_fortress_floor_uses_the_whole_box_and_pieces_otherwise() {
        let mut world = plains();
        let name = "minecraft:fortress";
        let origin = BlockPos::new(-16, 64, 0);
        let candidate = BlockPos::new(1, 64, 1);
        let fortress_start = start(name, &[[-16, 62, 0, 0, 66, 3], [3, 62, 0, 5, 66, 3]]);
        place(&mut world, name, origin, fortress_start, &[candidate]);
        let fortress = list(name, MobCategory::Monster);
        assert_eq!(fortress.len(), 5);
        assert_eq!(fortress[0].type_id, only("blaze"));
        // Between the pieces and not above nether bricks: the biome list.
        assert_eq!(
            spawn_list_at(&world, candidate, MobCategory::Monster),
            biome(&world, candidate, MobCategory::Monster)
        );
        // Above nether bricks inside the whole box: the fortress list.
        world.put(
            BlockPos::new(1, 63, 1),
            plank_data::blocks::default_state("minecraft:nether_bricks").unwrap(),
        );
        assert_eq!(
            spawn_list_at(&world, candidate, MobCategory::Monster),
            fortress
        );
        // Never for another category.
        assert_eq!(
            spawn_list_at(&world, candidate, MobCategory::Creature),
            biome(&world, candidate, MobCategory::Creature)
        );
        // Inside a piece without nether bricks: the piece override.
        let piece_pos = BlockPos::new(4, 64, 1);
        assert_eq!(
            spawn_list_at(&world, piece_pos, MobCategory::Monster),
            fortress
        );
        // Above nether bricks outside the whole box: the biome list.
        let outside = BlockPos::new(1, 70, 1);
        world.put(
            BlockPos::new(1, 69, 1),
            plank_data::blocks::default_state("minecraft:nether_bricks").unwrap(),
        );
        assert_eq!(
            spawn_list_at(&world, outside, MobCategory::Monster),
            biome(&world, outside, MobCategory::Monster)
        );
    }

    #[derive(Debug, Default)]
    struct Seen(std::sync::Mutex<Vec<String>>);

    impl GameHooks for Seen {
        fn active(&self) -> bool {
            true
        }

        fn pre_entity_spawn(&self, _scope: Scope, event: &PreEntitySpawn) -> PreSpawnDecision {
            self.0.lock().unwrap().push(event.entity_type.to_owned());
            PreSpawnDecision::Cancel
        }
    }

    #[test]
    fn m11b_structure_pack_selects_from_the_candidates_structure_list() {
        // Inside a monument the pack's entry is drawn from the guardian list at the first
        // candidate. M11c1 GS: guardians are simulated, so every candidate reaches the
        // pre-spawn hook, which cancels it: each pack draws its walk, the selection and the
        // count, then one walk per further candidate.
        let mut world = pack_world(PreSpawnDecision::Allow);
        world.set_players(vec![PlayerFacts::standing(100, Vec3::new(90.0, 0.0, 8.0))]);
        let seen = Arc::new(Seen::default());
        world.context().hooks = seen.clone();
        let name = "minecraft:monument";
        let monument = start(name, &[[-64, -4, -64, 64, 4, 64]]);
        place(&mut world, name, BlockPos::new(0, 0, 0), monument, &[]);
        let mut random = LegacyRandom::new(11);
        let mut state = SpawnState::default();
        let mut nearby = Nearby::default();
        let mut select = random.clone();
        let outcome = spawn_packs_for_entries(
            &mut world,
            BlockPos::new(8, 0, 8),
            MobCategory::Monster,
            None,
            &mut state,
            &mut nearby,
            Some(BlockPos::new(1_000, 0, 1_000)),
            &mut select,
        );
        assert_eq!(outcome.spawned, 0);
        let seen = seen.0.lock().unwrap().clone();
        assert!(!seen.is_empty());
        assert!(
            seen.iter().all(|name| name == "minecraft:guardian"),
            "{seen:?}"
        );
        assert_eq!(usize::try_from(outcome.cancelled).unwrap(), seen.len());
        let guardian = list(name, MobCategory::Monster)[0];
        let mut candidates = 0;
        for _ in 0..3 {
            let _ = random.next_float();
            for _ in 0..4 {
                let _ = random.next_int_bounded(6);
            }
            let _ = random.next_int_bounded(guardian.weight);
            let count = random.next_int_in_range(guardian.min_count, guardian.max_count);
            candidates += count;
            for _ in 1..count {
                for _ in 0..4 {
                    let _ = random.next_int_bounded(6);
                }
            }
        }
        assert_eq!(usize::try_from(candidates).unwrap(), seen.len());
        assert_eq!(select.next_long(), random.next_long());
    }

    #[test]
    fn m11b_structure_can_spawn_at_compares_type_and_counts() {
        // Mushroom fields list no monsters, so outside the hut nothing matches.
        let mut world = world_in("minecraft:mushroom_fields");
        let name = "minecraft:swamp_hut";
        let hut = start(name, &[[0, 64, 0, 3, 68, 3]]);
        place(&mut world, name, BlockPos::new(0, 64, 0), hut, &[]);
        let witch = list(name, MobCategory::Monster)[0];
        let inside = BlockPos::new(1, 65, 1);
        assert!(can_spawn_at(&world, inside, MobCategory::Monster, witch));
        let heavier = SpawnEntry {
            weight: 99,
            ..witch
        };
        assert!(can_spawn_at(&world, inside, MobCategory::Monster, heavier));
        let bigger = SpawnEntry {
            max_count: 2,
            ..witch
        };
        assert!(!can_spawn_at(&world, inside, MobCategory::Monster, bigger));
        let outside = BlockPos::new(8, 65, 8);
        assert!(!can_spawn_at(&world, outside, MobCategory::Monster, witch));
    }

    #[test]
    fn m11b_structure_empty_list_ends_the_pack_without_a_selection_draw() {
        let mut world = plains();
        let mut random = LegacyRandom::new(3);
        let origin = BlockPos::new(0, 0, 0);
        let none = random_spawn_entry(&world, origin, MobCategory::Monster, Some(&[]), &mut random);
        assert_eq!(none, None);
        let name = "minecraft:ancient_city";
        let city = start(name, &[[0, -8, 0, 15, 8, 15]]);
        place(&mut world, name, origin, city, &[]);
        let inside = BlockPos::new(2, 0, 2);
        let none = random_spawn_entry(&world, inside, MobCategory::Creature, None, &mut random);
        assert_eq!(none, None);
        assert_eq!(random.next_long(), LegacyRandom::new(3).next_long());
    }

    #[test]
    fn m11b_structure_reduced_water_ambient_biomes_draw_the_gate_first() {
        let world = world_in("minecraft:river");
        let pos = BlockPos::new(1, 60, 1);
        let entries = biome(&world, pos, MobCategory::WaterAmbient);
        assert!(!entries.is_empty());
        let total: i32 = entries.iter().map(|entry| entry.weight).sum();
        let (mut rejected, mut picked) = (false, false);
        // Neighbouring seeds start alike, so draw the seeds themselves.
        let mut seeds = LegacyRandom::new(1);
        for _ in 0..1000 {
            let seed = seeds.next_long();
            let mut random = LegacyRandom::new(seed);
            let result =
                random_spawn_entry(&world, pos, MobCategory::WaterAmbient, None, &mut random);
            let mut replay = LegacyRandom::new(seed);
            if replay.next_float() < 0.98 {
                assert_eq!(result, None);
                rejected = true;
            } else {
                let _ = replay.next_int_bounded(total);
                assert!(result.is_some());
                picked = true;
            }
            assert_eq!(random.next_long(), replay.next_long());
        }
        assert!(rejected && picked);
        // Plains is not a reduced biome: no gate.
        let world = plains();
        let entries = biome(&world, pos, MobCategory::WaterAmbient);
        let mut random = LegacyRandom::new(5);
        let result = random_spawn_entry(&world, pos, MobCategory::WaterAmbient, None, &mut random);
        let mut replay = LegacyRandom::new(5);
        if entries.is_empty() {
            assert_eq!(result, None);
        } else {
            let total: i32 = entries.iter().map(|entry| entry.weight).sum();
            let _ = replay.next_int_bounded(total);
            assert!(result.is_some());
        }
        assert_eq!(random.next_long(), replay.next_long());
    }
}

/// Paper: an aborted pre-spawn ends the whole position (not only its pack) and charges the
/// owners' backoff once.
#[test]
fn m11b_natural_abort_ends_the_position_and_records_backoff() {
    let mut world = pack_world(PreSpawnDecision::Abort);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        Some(&[one("zombie")]),
        &mut state,
        &mut nearby,
        Some(BlockPos::new(1_000, 0, 1_000)),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    let _ = expected.next_float();
    for _ in 0..4 {
        let _ = expected.next_int_bounded(6);
    }
    let _ = expected.next_int_bounded(1);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(
        outcome,
        SpawnOutcome {
            spawned: 0,
            cancelled: 1,
            attempted: 1,
        }
    );
    assert_eq!(nearby.backoff, 1);
}

#[test]
fn m11b_natural_unsupported_selection_consumes_selection_and_group_draws() {
    let mut world = pack_world(PreSpawnDecision::Allow);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        Some(&[one("drowned")]),
        &mut state,
        &mut nearby,
        Some(BlockPos::new(1_000, 0, 1_000)),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    replay_three_aborted_packs(&mut expected);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(outcome.spawned, 0);
    assert_eq!(outcome.attempted, 3);
    assert_eq!(world.context_ref().entities.len(), 0);
}

#[test]
fn m11b_natural_pre_spawn_cancel_continues_each_pack_and_records_backoff() {
    let mut world = pack_world(PreSpawnDecision::Cancel);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        Some(&[one("zombie")]),
        &mut state,
        &mut nearby,
        Some(BlockPos::new(1_000, 0, 1_000)),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    replay_three_aborted_packs(&mut expected);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(outcome.cancelled, 3);
    assert_eq!(outcome.attempted, 3);
    assert_eq!(nearby.backoff, 3);
}

#[test]
fn m11b_natural_pre_spawn_allow_constructs_and_counts_supported_mobs() {
    let mut world = pack_world(PreSpawnDecision::Allow);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut random = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        Some(&[one("zombie")]),
        &mut state,
        &mut nearby,
        Some(BlockPos::new(1_000, 0, 1_000)),
        &mut random,
    );

    assert!(outcome.spawned > 0, "{outcome:?}");
    assert_eq!(
        usize::try_from(outcome.spawned).unwrap(),
        world.context_ref().entities.len()
    );
    assert_eq!(state.category_counts[0], outcome.spawned);
}

/// `EntityType.create` answers null for a `notInPeaceful` type in peaceful: the natural
/// spawner's attempt ends at the first candidate that passes the type checks.
#[test]
fn a_type_not_allowed_in_peaceful_ends_the_natural_attempt() {
    for name in ["blaze", "hoglin", "pillager"] {
        let mut world = pack_world(PreSpawnDecision::Allow);
        world.context().environment.difficulty = 0;
        let mut state = SpawnState::default();
        let mut nearby = Nearby {
            owners: vec![0],
            ..Nearby::default()
        };
        let mut random = LegacyRandom::new(0);
        trace::TESTED.with(|tested| tested.borrow_mut().clear());
        let outcome = spawn_packs_for_entries(
            &mut world,
            BlockPos::new(8, 0, 8),
            MobCategory::Monster,
            Some(&[one(name)]),
            &mut state,
            &mut nearby,
            Some(BlockPos::new(1_000, 0, 1_000)),
            &mut random,
        );
        assert_eq!(outcome.spawned, 0, "{name}");
        assert_eq!(world.context_ref().entities.len(), 0, "{name}");
        let tested = trace::TESTED.with(|tested| tested.borrow().len());
        assert_eq!(tested, 1, "{name}: the attempt ends there");
    }
}

/// The 24-block world-spawn exclusion applies only in the spawn point's own dimension:
/// with the spawn in another dimension (`None` here) candidates beside its coordinates
/// spawn, and in its dimension (`Some`) none within 24 blocks of its centre passes.
#[test]
fn the_spawn_exclusion_applies_only_in_the_spawn_dimension() {
    fn run(level_spawn: Option<BlockPos>) -> (SpawnOutcome, Vec<BlockPos>) {
        let mut world = pack_world(PreSpawnDecision::Allow);
        let mut state = SpawnState::default();
        let mut nearby = Nearby::default();
        let mut random = LegacyRandom::new(0);
        trace::TESTED.with(|tested| tested.borrow_mut().clear());
        let outcome = spawn_packs_for_entries(
            &mut world,
            BlockPos::new(8, 0, 8),
            MobCategory::Monster,
            Some(&[one("zombie")]),
            &mut state,
            &mut nearby,
            level_spawn,
            &mut random,
        );
        let tested: Vec<BlockPos> = trace::TESTED.with(|tested| {
            tested
                .borrow()
                .iter()
                .map(|(_, candidate)| *candidate)
                .collect()
        });
        (outcome, tested)
    }
    let near_spawn = |candidate: BlockPos| {
        let dx = f64::from(candidate.x - 8);
        let dy = f64::from(candidate.y) - 0.5;
        let dz = f64::from(candidate.z - 8);
        dx * dx + dy * dy + dz * dz < 24.0 * 24.0
    };

    let (outcome, tested) = run(None);
    assert!(outcome.spawned > 0, "{outcome:?}");
    assert!(
        tested.iter().any(|candidate| near_spawn(*candidate)),
        "a candidate beside the other dimension's spawn point passes: {tested:?}"
    );

    let (outcome, tested) = run(Some(BlockPos::new(8, 0, 8)));
    assert!(
        tested.iter().all(|candidate| !near_spawn(*candidate)),
        "no candidate near the spawn point passes in its dimension: {tested:?} ({outcome:?})"
    );
}

/// M11b FI: a natural salmon pack spawns as schools (each group's first fish leads the rest)
/// and stops at the salmon's cluster size of 5.
#[test]
fn m11b_natural_fish_packs_school_and_stop_at_the_cluster_size() {
    let pool = || {
        let mut world = pack_world(PreSpawnDecision::Allow);
        let sea = world.context_ref().environment.sea_level;
        let water = plank_data::blocks::default_state("minecraft:water").unwrap();
        for x in -32..=32 {
            for z in -32..=32 {
                for y in sea - 6..=sea {
                    world.put(BlockPos::new(x, y, z), water);
                }
            }
        }
        // Water ambient mobs spawn within 64 blocks of the nearest player only.
        world.set_players(vec![PlayerFacts::standing(
            100,
            Vec3::new(40.0, f64::from(sea - 2), 8.0),
        )]);
        (world, sea)
    };
    let salmon = SpawnEntry {
        type_id: type_id("minecraft:salmon").unwrap(),
        weight: 1,
        min_count: 8,
        max_count: 8,
    };
    let mut spawned_any = false;
    for seed in 0..8 {
        let (mut fresh, sea) = pool();
        let mut state = SpawnState::default();
        let mut nearby = Nearby {
            owners: vec![0],
            ..Nearby::default()
        };
        let mut random = LegacyRandom::new(seed);
        let outcome = spawn_packs_for_entries(
            &mut fresh,
            BlockPos::new(8, sea - 2, 8),
            MobCategory::WaterAmbient,
            Some(std::slice::from_ref(&salmon)),
            &mut state,
            &mut nearby,
            Some(BlockPos::new(1_000, 0, 1_000)),
            &mut random,
        );
        assert!(outcome.spawned <= 5, "seed {seed}: {outcome:?}");
        spawned_any |= outcome.spawned > 1;
        let schools: Vec<_> = fresh
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob.species.school().map(|s| (entity.base.id, *s)),
                _ => None,
            })
            .collect();
        let leaders: i32 = schools
            .iter()
            .filter(|(_, school)| school.leader.is_none())
            .map(|(_, school)| school.size)
            .sum();
        assert_eq!(
            usize::try_from(leaders).unwrap(),
            schools.len(),
            "seed {seed}"
        );
        for (_, school) in &schools {
            if let Some(leader) = school.leader {
                assert!(schools.iter().any(|(id, _)| *id == leader));
            }
        }
    }
    assert!(spawned_any, "no seed spawned a school");
}

/// Paper's `maxSpawns`: the chunk's allowance ends the position once that many mobs joined.
#[test]
fn m11b_natural_paper_max_spawns_ends_the_position() {
    let mut world = pack_world(PreSpawnDecision::Allow);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut random = LegacyRandom::new(0);
    let outcome = spawn_category_for_position(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        Some(&[one("zombie")]),
        &mut state,
        &mut nearby,
        Some(BlockPos::new(1_000, 0, 1_000)),
        1,
        &mut random,
    );
    assert_eq!(outcome.spawned, 1, "{outcome:?}");
    assert_eq!(world.context_ref().entities.len(), 1);
}

/// The spawn oracle's `C` lines: vanilla's single-position loop on the fixture columns (plains,
/// night, normal difficulty), with one real player or none. Each line lists the candidates
/// that passed the type checks, the mobs added (position and yaw bits) and the level random's
/// next long, so positions, packs, picks, budgets and caps are all compared.
mod oracle {
    use super::*;
    use crate::entity::mob::tests::digest;

    const SPAWN_DIGEST: &str = include_str!("../../ai/testdata/spawn.digest");
    /// The fixture origin (`MobSupport.OX/OY/OZ`).
    const O: i32 = 64;

    /// One `C` case: fixture, index, category, seed, start and player (fixture frame).
    type Case = (
        &'static str,
        i32,
        MobCategory,
        i64,
        [i32; 3],
        Option<[i32; 3]>,
    );

    /// Every `C` case, in oracle order.
    #[allow(clippy::too_many_lines, reason = "one table of oracle cases")]
    fn cases() -> Vec<Case> {
        use MobCategory as C;
        let mut cases = vec![
            (
                "spawn_ground",
                0,
                C::Monster,
                0,
                [8, 0, 8],
                Some([40, 0, 8]),
            ),
            (
                "spawn_ground",
                1,
                C::Creature,
                1,
                [8, 0, 8],
                Some([40, 0, 8]),
            ),
            (
                "spawn_ground",
                2,
                C::Ambient,
                2,
                [8, 0, 8],
                Some([40, 0, 8]),
            ),
        ];
        let far = Some([56, 0, 16]);
        let near = Some([36, 0, 16]);
        let start = [24, 0, 16];
        for seed in 3..15 {
            cases.push((
                "spawn_ground",
                seed,
                C::Monster,
                i64::from(seed),
                start,
                far,
            ));
        }
        for seed in 15..21 {
            cases.push((
                "spawn_ground",
                seed,
                C::Monster,
                i64::from(seed),
                start,
                near,
            ));
        }
        for seed in [21, 22] {
            cases.push((
                "spawn_ground",
                seed,
                C::Monster,
                i64::from(seed),
                start,
                None,
            ));
        }
        cases.push((
            "spawn_water",
            0,
            C::WaterCreature,
            3,
            [8, 1, 8],
            Some([40, 1, 8]),
        ));
        cases.push((
            "spawn_water",
            1,
            C::WaterAmbient,
            4,
            [8, 1, 8],
            Some([40, 1, 8]),
        ));
        for seed in 0..12 {
            cases.push((
                "spawn_grass",
                seed,
                C::Creature,
                i64::from(seed),
                start,
                far,
            ));
        }
        for seed in 12..16 {
            cases.push((
                "spawn_grass",
                seed,
                C::Creature,
                i64::from(seed),
                start,
                near,
            ));
        }
        cases.push(("spawn_grass", 16, C::Creature, 16, start, None));
        for seed in 17..21 {
            cases.push(("spawn_grass", seed, C::Monster, i64::from(seed), start, far));
        }
        cases
    }

    fn category_name(category: MobCategory) -> &'static str {
        match category {
            MobCategory::Monster => "monster",
            MobCategory::Creature => "creature",
            MobCategory::Ambient => "ambient",
            MobCategory::WaterCreature => "water_creature",
            MobCategory::WaterAmbient => "water_ambient",
            _ => "other",
        }
    }

    /// The oracle level: the flat world's plains and sea level, time 18000, normal difficulty,
    /// the fixture's base layer and air elsewhere.
    fn fixture_world(fixture: &str) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap_or(0);
        world.fill_biome(plains);
        world.set_sea_level(-63);
        let (base, sx, sz) = match fixture {
            "spawn_grass" => ("grass_block", 64, 32),
            "spawn_water" => ("stone", 32, 32),
            _ => ("stone", 64, 32),
        };
        let base = plank_data::blocks::default_state(&format!("minecraft:{base}")).unwrap();
        for x in 0..sx {
            for z in 0..sz {
                world.put(BlockPos::new(O + x, O - 1, O + z), base);
            }
        }
        if fixture == "spawn_water" {
            let water = plank_data::blocks::default_state("minecraft:water").unwrap();
            for x in 4..=12 {
                for y in 0..=3 {
                    for z in 4..=12 {
                        world.put(BlockPos::new(O + x, O + y, O + z), water);
                    }
                }
            }
        }
        // The biome zoom may read the neighbouring chunks' cells.
        for x in (32..=160).step_by(16) {
            for z in (32..=128).step_by(16) {
                let pos = BlockPos::new(x, 0, z);
                if world.state(pos) == 0 {
                    world.put(pos, 0);
                }
            }
        }
        let context = world.context();
        context.environment.difficulty = 2;
        context.environment.day_time = 18_000;
        context.environment.sky_darken = 11;
        world
    }

    fn name(type_id: i32) -> &'static str {
        crate::entity::types::type_name(type_id)
            .unwrap_or("?")
            .trim_start_matches("minecraft:")
    }

    /// Plank's `C` line of one case.
    fn line((fixture, index, category, seed, start, player): Case) -> String {
        let mut world = fixture_world(fixture);
        if let Some([x, y, z]) = player {
            world.set_players(vec![PlayerFacts::standing(
                1,
                Vec3::new(
                    f64::from(O + x) + 0.5,
                    f64::from(O + y),
                    f64::from(O + z) + 0.5,
                ),
            )]);
        }
        trace::TESTED.with(|tested| tested.borrow_mut().clear());
        trace::SPAWNED.with(|spawned| spawned.borrow_mut().clear());
        let mut random = LegacyRandom::new(seed);
        let mut state = SpawnState::default();
        let mut nearby = Nearby::default();
        let outcome = spawn_category_for_position(
            &mut world,
            BlockPos::new(O + start[0], O + start[1], O + start[2]),
            category,
            None,
            &mut state,
            &mut nearby,
            Some(BlockPos::new(0, -60, 0)),
            i32::MAX,
            &mut random,
        );
        let tested: Vec<String> = trace::TESTED.with(|tested| {
            tested
                .borrow()
                .iter()
                .map(|(ty, pos)| format!("{}@{},{},{}", name(*ty), pos.x - O, pos.y - O, pos.z - O))
                .collect()
        });
        let mobs: Vec<String> = trace::SPAWNED.with(|spawned| {
            spawned
                .borrow()
                .iter()
                .map(|(ty, pos, yaw)| {
                    format!(
                        "{}@{:?},{:?},{:?},{:x}",
                        name(*ty),
                        pos.x - f64::from(O),
                        pos.y - f64::from(O),
                        pos.z - f64::from(O),
                        yaw.to_bits()
                    )
                })
                .collect()
        });
        assert_eq!(usize::try_from(outcome.spawned).unwrap(), mobs.len());
        let player = player.map_or_else(|| "none".to_owned(), |[x, y, z]| format!("{x},{y},{z}"));
        format!(
            "C {fixture} {index} {} {seed} start={},{},{} player={player} spawn=-64,-124,-64 n={} tests={} mobs={} lr={:x}",
            category_name(category),
            start[0],
            start[1],
            start[2],
            mobs.len(),
            tested.join(";"),
            mobs.join(";"),
            random.next_long()
        )
    }

    /// Cases whose pick is a kind Plank does not simulate (design D4: the pack stops after its
    /// selection and count, so the rest of the position diverges): a donkey (grass 0). (M11c1
    /// ZF: the zombie villager of grass 18 is simulated now.)
    const KNOWN_DIFFERENCES: [&str; 1] = ["C spawn_grass 0 creature 0"];

    #[test]
    fn m11b_natural_single_position_matches_the_spawn_oracle() {
        let expected: std::collections::HashMap<&str, &str> = SPAWN_DIGEST
            .lines()
            .filter(|line| line.starts_with("C "))
            .filter_map(|line| line.rsplit_once(' '))
            .collect();
        let mut failures = Vec::new();
        let mut checked = 0;
        for case in cases() {
            let line = line(case);
            let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
            let Some(hash) = expected.get(key.as_str()) else {
                failures.push(format!("no oracle line for {key}"));
                continue;
            };
            if KNOWN_DIFFERENCES.contains(&key.as_str()) {
                continue;
            }
            checked += 1;
            if digest(&line) != *hash {
                failures.push(line);
            }
        }
        assert_eq!(
            expected.len(),
            cases().len(),
            "every oracle C line has a case"
        );
        assert!(
            failures.is_empty(),
            "{checked} checked, mismatches:\n{}",
            failures.join("\n")
        );
    }
}

/// M11b: the natural spawn box is `EntityType.getSpawnAABB`, which scales a slime's box by 4
/// (2.08 blocks wide and tall): a slime that passes its slime-chunk rule needs room for its
/// largest size, so a two-block-high cave refuses it and a three-block-high one takes it.
#[test]
fn m11b_natural_slime_spawn_box_fits_its_largest_size() {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for (gap, fits) in [(2, false), (3, true)] {
        let mut world = MemoryWorld::new();
        world.context().environment.difficulty = 2;
        let seed = world.context_ref().loot_sequences.world_seed();
        let chunk = (0..64)
            .flat_map(|x| (0..64).map(move |z| ChunkPos::new(x, z)))
            .find(|&c| crate::entity::mob::kinds::slime::is_slime_chunk(seed, c))
            .unwrap();
        let (cx, cz) = (chunk.x * 16 + 8, chunk.z * 16 + 8);
        for x in cx - 4..=cx + 4 {
            for z in cz - 4..=cz + 4 {
                world.put(BlockPos::new(x, 9, z), stone);
                world.put(BlockPos::new(x, 10 + gap, z), stone);
            }
        }
        let entry = one("slime");
        let candidate = BlockPos::new(cx, 10, cz);
        let at = Vec3::new(f64::from(cx) + 0.5, 10.0, f64::from(cz) + 0.5);
        // A level random whose first `nextInt(10)` (the slime-chunk roll) is 0.
        let mut random = (0..10_000)
            .map(LegacyRandom::new)
            .find(|r| r.clone().next_int_bounded(10) == 0)
            .unwrap();
        assert_eq!(
            valid_spawn_position_for_type(
                &world,
                MobCategory::Monster,
                Some(&[entry]),
                entry,
                candidate,
                at,
                40.0 * 40.0,
                &mut random,
            ),
            fits,
            "a {gap}-block-high cave"
        );
    }
}

/// Natural spawning of a parrot on jungle leaves: the leaves take parrots.
#[test]
fn natural_spawning_places_a_parrot_on_leaves() {
    let spawned: i32 = (0..64)
        .map(|seed| {
            let mut world = pack_world(PreSpawnDecision::Allow);
            let leaves = plank_data::blocks::default_state("minecraft:jungle_leaves").unwrap();
            for x in -32..=32 {
                for z in -32..=32 {
                    world.put(BlockPos::new(x, -1, z), leaves);
                }
            }
            world.light_all();
            world.context().environment.day_time = 6_000;
            world.context().environment.sky_darken = 0;
            let mut state = SpawnState::default();
            let mut nearby = Nearby {
                owners: vec![0],
                ..Nearby::default()
            };
            let mut random = LegacyRandom::new(seed);
            spawn_category_for_position(
                &mut world,
                BlockPos::new(8, 0, 8),
                MobCategory::Creature,
                Some(&[one("parrot")]),
                &mut state,
                &mut nearby,
                Some(BlockPos::new(1_000, 0, 1_000)),
                i32::MAX,
                &mut random,
            )
            .spawned
        })
        .sum();
    assert!(spawned > 0, "no parrot spawned on leaves");
}
