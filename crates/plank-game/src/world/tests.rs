//! `set_block` semantics over [`MemoryWorld`].

use std::sync::Mutex;

use plank_data::blocks::{block, default_state};
use plank_types::{BlockPos, Vec3};
use plank_world::BlockEntity;

use super::events::{LightWork, WorldEvent};
use super::flags::{UPDATE_LIMIT, UpdateFlags};
use super::memory::MemoryWorld;
use super::*;
use crate::blocks::{BlockBehaviour, ShapeUpdate};

thread_local! {
    pub(super) static SECTION_SELECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn chunk_state_selects_section_once_per_x_run() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pos = BlockPos::new(0, 0, 0);
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let chunk = Chunk::empty(pos.chunk(), dimension, 0);
    let mut visited = Vec::new();
    SECTION_SELECTIONS.with(|n| n.set(0));
    for_each_chunk_state(
        pos,
        BlockPos::new(15, 0, 0),
        |_| Some(Some(&chunk)),
        &mut |pos, block| visited.push((pos, block)),
    );
    assert_eq!(
        visited,
        (0..16)
            .map(|x| (BlockPos::new(x, 0, 0), 0))
            .collect::<Vec<_>>()
    );
    assert_eq!(SECTION_SELECTIONS.with(std::cell::Cell::get), 1);
}

#[test]
fn chunk_state_runs_match_scalar_order() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let mut terrain = Chunk::empty(ChunkPos::new(-2, 0), dimension, 0);
    let stone = state("minecraft:stone");
    terrain.set_block_state(15, -49, 0, stone).unwrap();
    terrain.set_block_state(15, -48, 1, stone).unwrap();
    let mut debug = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
    debug.set_debug_blocks(Some(|x, y, z| u16::from((x + y + z) & 1 == 0)));
    let chunk_of = |pos: ChunkPos| match pos.x {
        -2 => Some(Some(&terrain)),
        -1 => None,
        0 => Some(Some(&debug)),
        _ => Some(None),
    };
    let mut expected = Vec::new();
    for y in -65..=-47 {
        for z in 0..=1 {
            for x in -17..=16 {
                let pos = BlockPos::new(x, y, z);
                if let Some(chunk) = chunk_of(pos.chunk()) {
                    let state = chunk.map_or(0, |chunk| {
                        chunk.block(
                            usize::try_from(x & 15).unwrap(),
                            y,
                            usize::try_from(z).unwrap(),
                        )
                    });
                    expected.push((pos, state));
                }
            }
        }
    }
    let mut actual = Vec::new();
    for_each_chunk_state(
        BlockPos::new(-17, -65, 0),
        BlockPos::new(16, -47, 1),
        chunk_of,
        &mut |pos, state| actual.push((pos, state)),
    );
    assert_eq!(actual, expected);
}

#[test]
fn chunk_state_runs_handle_empty_and_max_x_bounds() {
    let mut positions = Vec::new();
    let max = BlockPos::new(i32::MAX, 0, 0);
    let min = BlockPos::new(i32::MAX - 1, 0, 0);
    for_each_chunk_state(max, min, |_| Some(None), &mut |p, _| positions.push(p));
    assert!(positions.is_empty());
    for_each_chunk_state(min, max, |_| Some(None), &mut |p, _| positions.push(p));
    assert_eq!(positions, [min, max]);
}

fn state(name: &str) -> u16 {
    default_state(name).unwrap()
}

fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
    block(name).unwrap().state_with(properties).unwrap()
}

fn kind(name: &str) -> u32 {
    plank_data::registry::static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of(name)
        .unwrap()
}

/// Records every hook call; optionally turns the block at `remove_at` into air on its shape
/// updates.
#[derive(Debug, Default)]
struct Recorder {
    trace: Mutex<Vec<String>>,
    remove_at: Option<BlockPos>,
}

impl Recorder {
    fn leak(remove_at: Option<BlockPos>) -> &'static Recorder {
        Box::leak(Box::new(Recorder {
            trace: Mutex::new(Vec::new()),
            remove_at,
        }))
    }

    fn log(&self, line: String) {
        self.trace.lock().unwrap().push(line);
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.trace.lock().unwrap())
    }
}

impl BlockBehaviour for Recorder {
    fn update_shape(&self, _world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        self.log(format!("shape {}", update.pos));
        if Some(update.pos) == self.remove_at {
            0
        } else {
            update.state
        }
    }

    fn on_place(&self, _: &mut dyn BlockWorld, state: u16, pos: BlockPos, old: u16, _: bool) {
        self.log(format!("place {pos} {state} over {old}"));
    }

    fn affect_neighbors_after_removal(
        &self,
        _: &mut dyn BlockWorld,
        old: u16,
        pos: BlockPos,
        _: bool,
    ) {
        self.log(format!("removed {pos} {old}"));
    }

    fn pre_remove_side_effects(
        &self,
        _: &mut dyn BlockWorld,
        pos: BlockPos,
        _: u16,
        entity: &BlockEntity,
    ) {
        self.log(format!("pre-remove {pos} {}", entity.kind));
    }
}

const P: BlockPos = BlockPos::new(5, 70, -3);

#[test]
fn set_block_writes_and_queues_client_update_light_and_poi() {
    let mut world = MemoryWorld::new();
    let stone = state("minecraft:stone");
    assert!(world.set_block_default(P, stone, UpdateFlags::ALL));
    assert_eq!(world.state(P), stone);
    assert_eq!(world.changed(), [P]);
    assert_eq!(
        world.context().events.light_work(),
        [
            LightWork::SectionEmptiness {
                section: P.section(),
                empty: false
            },
            LightWork::CheckBlock(P)
        ]
    );
    assert_eq!(world.context().events.poi_sections(), [P.section()]);
    // The same state again writes nothing.
    assert!(!world.set_block_default(P, stone, UpdateFlags::ALL));
    assert_eq!(world.changed().len(), 1);
}

#[test]
fn flags_select_side_effects() {
    let recorder = Recorder::leak(None);
    let mut world = MemoryWorld::with_behaviour(recorder);
    let stone = state("minecraft:stone");
    // No CLIENTS: no client update. KNOWN_SHAPE: no shape updates. SKIP_POI: no POI record.
    let flags = UpdateFlags::KNOWN_SHAPE | UpdateFlags::SKIP_POI;
    assert!(world.set_block_default(P, stone, flags));
    assert!(world.changed().is_empty());
    assert!(world.context().events.poi_sections().is_empty());
    assert_eq!(recorder.take(), [format!("place {P} {stone} over 0")]);
    // SKIP_ON_PLACE: no onPlace; without KNOWN_SHAPE the six neighbours get shape updates.
    let granite = state("minecraft:granite");
    assert!(world.set_block_default(P, granite, UpdateFlags::SKIP_ON_PLACE));
    let trace = recorder.take();
    assert_eq!(trace.len(), 6, "{trace:?}");
    assert_eq!(trace[0], format!("shape {}", relative(P, Direction::West)));
    assert_eq!(trace[5], format!("shape {}", relative(P, Direction::Up)));
    // Limit 0: the block is written but no neighbour shape is updated.
    assert!(world.set_block(P, stone, UpdateFlags::ALL, 0));
    assert!(
        recorder
            .take()
            .iter()
            .all(|line| !line.starts_with("shape"))
    );
}

#[test]
fn neighbour_removal_runs_only_with_neighbors_flag_or_piston() {
    let recorder = Recorder::leak(None);
    let mut world = MemoryWorld::with_behaviour(recorder);
    let stone = state("minecraft:stone");
    let dirt = state("minecraft:dirt");
    world.set_block_default(P, stone, UpdateFlags::KNOWN_SHAPE);
    recorder.take();
    world.set_block_default(P, dirt, UpdateFlags::CLIENTS | UpdateFlags::KNOWN_SHAPE);
    assert!(recorder.take().iter().all(|l| !l.starts_with("removed")));
    world.set_block_default(P, stone, UpdateFlags::ALL | UpdateFlags::KNOWN_SHAPE);
    assert!(recorder.take().contains(&format!("removed {P} {dirt}")));
    world.set_block_default(
        P,
        dirt,
        UpdateFlags::MOVE_BY_PISTON | UpdateFlags::KNOWN_SHAPE,
    );
    assert!(recorder.take().contains(&format!("removed {P} {stone}")));
    // A state change of the same block is not a removal.
    let slab = state_with("minecraft:stone_slab", &[("type", "bottom")]);
    let top = state_with("minecraft:stone_slab", &[("type", "top")]);
    world.set_block_default(P, slab, UpdateFlags::KNOWN_SHAPE);
    recorder.take();
    world.set_block_default(P, top, UpdateFlags::ALL | UpdateFlags::KNOWN_SHAPE);
    assert!(recorder.take().iter().all(|l| !l.starts_with("removed")));
}

#[test]
fn bounds_and_unloaded_chunks_refuse_writes() {
    let mut world = MemoryWorld::new();
    let stone = state("minecraft:stone");
    assert!(!world.set_block_default(BlockPos::new(0, 320, 0), stone, UpdateFlags::ALL));
    assert!(!world.set_block_default(BlockPos::new(0, -65, 0), stone, UpdateFlags::ALL));
    // `Level.setBlock` asks `isInValidBounds`: a chunk a level can hold (up to 2,097,061 on
    // either side), not the world border and not the 30,000,000 of `isInWorldBounds`.
    let chunk = 2_097_061;
    for x in [chunk * 16 + 16, -chunk * 16 - 1] {
        assert!(!world.set_block_default(BlockPos::new(x, 0, 0), stone, UpdateFlags::ALL));
    }
    for x in [
        chunk * 16 + 15,
        -chunk * 16,
        30_000_000,
        29_999_984,
        29_999_983,
    ] {
        assert!(world.set_block_default(BlockPos::new(x, 0, 0), stone, UpdateFlags::ALL));
    }
    world.unload(P.chunk());
    assert!(!world.set_block_default(P, stone, UpdateFlags::ALL));
    assert_eq!(world.state(P), 0);
}

#[test]
fn block_entities_are_created_kept_and_removed() {
    let recorder = Recorder::leak(None);
    let mut world = MemoryWorld::with_behaviour(recorder);
    let chest = state("minecraft:chest");
    world.set_block_default(P, chest, UpdateFlags::ALL);
    let entity = world.block_entity(P).unwrap();
    assert_eq!(entity.kind, kind("minecraft:chest"));
    assert_eq!(entity.nbt.int("y"), Some(70));
    // Created with the fields a fresh vanilla chest saves.
    assert_eq!(entity.nbt.list("Items"), Some(&[][..]));
    // A state change of the same block keeps the block entity (and its data).
    world
        .block_entity_mut(P)
        .unwrap()
        .nbt
        .insert("CustomName", "kept");
    let facing = state_with("minecraft:chest", &[("facing", "east")]);
    world.set_block_default(P, facing, UpdateFlags::ALL);
    assert!(
        world
            .block_entity(P)
            .unwrap()
            .nbt
            .get("CustomName")
            .is_some()
    );
    recorder.take();
    // Another block removes it, after its side effects.
    world.set_block_default(P, state("minecraft:stone"), UpdateFlags::ALL);
    assert!(world.block_entity(P).is_none());
    assert_eq!(
        recorder.take()[0],
        format!("pre-remove {P} {}", kind("minecraft:chest"))
    );
    // Flag 256 skips the side effects but still removes the block entity.
    world.set_block_default(P, chest, UpdateFlags::ALL);
    recorder.take();
    world.set_block_default(P, 0, UpdateFlags::NONE);
    assert!(world.block_entity(P).is_none());
    assert!(recorder.take().iter().all(|l| !l.starts_with("pre-remove")));
}

#[test]
fn mismatched_block_entities_are_replaced() {
    let mut world = MemoryWorld::new();
    let sign = BlockEntity::new_at(kind("minecraft:sign"), P.x, P.y, P.z).unwrap();
    world.put_block_entity(P, sign);
    world.set_block_default(P, state("minecraft:chest"), UpdateFlags::ALL);
    assert_eq!(world.block_entity(P).unwrap().kind, kind("minecraft:chest"));
    assert_eq!(
        world.context().events.events(),
        [WorldEvent::MismatchedBlockEntity {
            pos: P,
            kind: kind("minecraft:sign"),
            state: state("minecraft:chest"),
        }]
    );
}

#[test]
fn copper_chests_keep_their_block_entity_when_oxidising() {
    let mut world = MemoryWorld::new();
    world.set_block_default(P, state("minecraft:copper_chest"), UpdateFlags::ALL);
    world
        .block_entity_mut(P)
        .unwrap()
        .nbt
        .insert("CustomName", "box");
    world.set_block_default(P, state("minecraft:exposed_copper_chest"), UpdateFlags::ALL);
    assert!(
        world
            .block_entity(P)
            .unwrap()
            .nbt
            .get("CustomName")
            .is_some()
    );
}

#[test]
fn shape_update_to_air_destroys_with_particles_and_drops() {
    let above = relative(P, Direction::Up);
    let recorder = Recorder::leak(Some(above));
    let mut world = MemoryWorld::with_behaviour(recorder);
    let torch = state("minecraft:torch");
    world.put(above, torch);
    world.set_block_default(P, state("minecraft:stone"), UpdateFlags::ALL);
    assert_eq!(world.state(above), 0);
    let events = world.context().events.events().to_vec();
    assert_eq!(
        events,
        [
            WorldEvent::LevelEvent {
                event: 2001,
                pos: above,
                data: i32::from(torch),
                global: false,
                except: None,
            },
            WorldEvent::DropResources {
                pos: above,
                state: torch,
                block_entity: None,
                breaker: None,
                around: crate::loot::eval::Neighbours::at(&world, above),
            },
        ]
    );
    // A shape update carrying SUPPRESS_DROPS removes without drops. (`set_block` strips the
    // flag from the shape updates it starts, like vanilla.)
    world.context().events.drain();
    world.put(above, torch);
    update_or_destroy(
        &mut world,
        torch,
        0,
        above,
        UpdateFlags::CLIENTS | UpdateFlags::SUPPRESS_DROPS,
        UPDATE_LIMIT,
    );
    assert_eq!(world.state(above), 0);
    assert_eq!(world.context().events.events().len(), 1);
}

#[test]
fn removed_blocks_leave_their_fluid() {
    let mut world = MemoryWorld::new();
    let water = state("minecraft:water");
    let waterlogged = state_with("minecraft:oak_slab", &[("waterlogged", "true")]);
    world.set_block_default(P, waterlogged, UpdateFlags::ALL);
    assert!(remove_block(&mut world, P, false));
    assert_eq!(world.state(P), water);
    assert!(!destroy_block(
        &mut world,
        BlockPos::new(0, 100, 0),
        true,
        None,
        UPDATE_LIMIT
    ));
    world.set_block_default(P, state("minecraft:stone"), UpdateFlags::ALL);
    assert!(destroy_block(&mut world, P, false, Some(7), UPDATE_LIMIT));
    assert_eq!(world.state(P), 0);
    assert_eq!(fluid_block(state("minecraft:kelp")), water);
    let flowing = state_with("minecraft:lava", &[("level", "3")]);
    assert_eq!(fluid_block(flowing), flowing);
    assert_eq!(fluid_block(state("minecraft:stone")), 0);
}

/// M9b S6: `Level.destroyBlock` sends no break particles (2001) for fire and soul fire; any
/// other block still sends them to everyone.
#[test]
fn destroying_fire_sends_no_break_particles() {
    let level_events = |world: &mut MemoryWorld| -> Vec<i32> {
        world
            .context()
            .events
            .drain()
            .filter_map(|e| match e {
                WorldEvent::LevelEvent { event, .. } => Some(event),
                _ => None,
            })
            .collect()
    };
    let mut world = MemoryWorld::new();
    for name in ["minecraft:fire", "minecraft:soul_fire"] {
        world.put(P, state(name));
        level_events(&mut world);
        assert!(destroy_block(&mut world, P, true, None, UPDATE_LIMIT));
        assert_eq!(world.state(P), 0);
        assert!(level_events(&mut world).is_empty(), "{name}");
    }
    world.put(P, state("minecraft:stone"));
    assert!(destroy_block(&mut world, P, true, None, UPDATE_LIMIT));
    assert_eq!(level_events(&mut world), [2001]);
}

/// The default environment holds vanilla's attribute defaults (M9b D41).
#[test]
fn default_environment_uses_vanilla_defaults() {
    let environment = Environment::default();
    assert_eq!(environment.turtle_egg_hatch_chance, 0.002);
    assert_eq!(environment.eyeblossom_open, None);
    assert!(environment.has_skylight);
    assert_eq!(
        (environment.rain_level, environment.thunder_level),
        (0.0, 0.0)
    );
}

#[test]
fn obstruction_uses_the_given_boxes() {
    let mut world = MemoryWorld::new();
    world.add_obstacle([0.2, 64.0, 0.2, 0.8, 65.8, 0.8]);
    assert!(world.obstructing(&[0.0, 64.0, 0.0, 1.0, 65.0, 1.0]));
    assert!(!world.obstructing(&[1.0, 64.0, 0.0, 2.0, 65.0, 1.0]));
}

/// M9b D4: −1 everywhere, otherwise a player who is not a spectator strictly closer than the
/// radius to the block's lower corner (Euclidean, from the feet).
#[test]
fn fire_spread_gate_by_radius_and_players() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(10, 64, 10);
    let player = |entity_id, x: f64, spectator| PlayerFacts {
        team: None,
        spectator,
        ..PlayerFacts::standing(entity_id, Vec3::new(x, 64.0, 10.0))
    };
    // Nobody around: only −1 allows it.
    assert!(!can_spread_fire_around(&world, pos));
    world.context().rules.fire_spread_radius_around_player = -1;
    assert!(can_spread_fire_around(&world, pos));
    // 128 from the corner: 127.9 is inside, exactly 128 is not; spectators do not count.
    world.context().rules.fire_spread_radius_around_player = 128;
    world.set_players(vec![player(1, 10.0 + 128.0, false)]);
    assert!(!can_spread_fire_around(&world, pos));
    world.set_players(vec![player(1, 10.0 + 127.9, false)]);
    assert!(can_spread_fire_around(&world, pos));
    world.set_players(vec![player(1, 11.0, true), player(2, 10.0 + 200.0, false)]);
    assert!(!can_spread_fire_around(&world, pos));
    // Radius 0: never, even standing on the block.
    world.context().rules.fire_spread_radius_around_player = 0;
    world.set_players(vec![player(1, 10.0, false)]);
    assert!(!can_spread_fire_around(&world, pos));
}

/// M9b D23: the quiet mutator writes the block entity without dropping its live entry and
/// without making the chunk unsaved; the raw mutator does both.
#[test]
fn quiet_block_entity_mutator_keeps_live_entry_and_saved_state() {
    let mut world = MemoryWorld::new();
    world.set_block_default(P, state("minecraft:chest"), UpdateFlags::ALL);
    let generation = crate::block_entity::ensure(&mut world, P).unwrap();
    let chunk = P.chunk();
    world.mark_saved(chunk);
    world
        .block_entity_quiet_mut(P)
        .unwrap()
        .nbt
        .insert("TransferCooldown", 3);
    assert_eq!(
        world.block_entity(P).unwrap().nbt.int("TransferCooldown"),
        Some(3)
    );
    assert_eq!(
        world.context_ref().block_entities.generation(P),
        Some(generation)
    );
    assert!(!world.chunk(chunk).unwrap().is_unsaved());
    // Nothing to write where there is no block entity.
    assert!(
        world
            .block_entity_quiet_mut(BlockPos::new(6, 70, -3))
            .is_none()
    );
    assert!(!world.chunk(chunk).unwrap().is_unsaved());
    world.block_entity_mut(P).unwrap();
    assert_eq!(world.context_ref().block_entities.generation(P), None);
    assert!(world.chunk(chunk).unwrap().is_unsaved());
}

/// M9b D24: a state change that keeps the block entity asks the ticker predicate again
/// (`updateBlockEntityTicker`); the wrapper keeps its place in the list.
#[test]
fn kept_block_entities_rebind_their_ticker_on_state_changes() {
    let mut world = MemoryWorld::new();
    let crafter = state("minecraft:crafter");
    let other = BlockPos::new(3, 70, 0);
    world.set_block_default(P, crafter, UpdateFlags::ALL);
    world.set_block_default(other, crafter, UpdateFlags::ALL);
    let order = |world: &MemoryWorld| -> Vec<BlockPos> {
        world
            .context_ref()
            .tickers
            .tickers()
            .iter()
            .map(|t| t.pos)
            .collect()
    };
    assert_eq!(order(&world), [P, other]);
    // The ticker is dropped behind the rules' back; the next state change binds it again.
    world.context().tickers.remove(P);
    let triggered = state_with("minecraft:crafter", &[("triggered", "true")]);
    world.set_block_default(P, triggered, UpdateFlags::ALL);
    assert_eq!(order(&world), [other, P]);
    // A kept block entity that still ticks is rebound in place.
    world.set_block_default(other, crafter, UpdateFlags::ALL);
    let rebound = state_with("minecraft:crafter", &[("crafting", "true")]);
    world.set_block_default(other, rebound, UpdateFlags::ALL);
    assert_eq!(order(&world), [other, P]);
}

/// Two levels that started from different clock seeds draw the same brain shuffles once the
/// lockstep mode has seeded them (ADR 0029).
#[test]
fn lockstep_seeds_the_shuffle_random() {
    let mut a = crate::world::WorldContext::new(1000, 1);
    let mut b = crate::world::WorldContext::new(1000, 2);
    assert_ne!(a.shuffle_random.next_long(), b.shuffle_random.next_long());
    a.seed_lockstep(7);
    b.seed_lockstep(7);
    for _ in 0..16 {
        assert_eq!(a.shuffle_random.next_long(), b.shuffle_random.next_long());
    }
}

/// A level whose border is 16 blocks wide, around the origin.
fn small_border(world: &mut MemoryWorld) {
    let mut border = crate::world::WorldBorder::new();
    let _ = border.set_size(16.0);
    world.set_border(border);
}

/// `Level.setBlock` asks for the build height and the coordinate limit, not for the world
/// border: a block just outside it changes like any other.
#[test]
fn blocks_outside_the_border_change_like_any_other() {
    let mut world = MemoryWorld::new();
    let stone = state("minecraft:stone");
    let torch = plank_data::blocks::block("minecraft:wall_torch")
        .unwrap()
        .state_with(&[("facing", "east")])
        .unwrap();
    let (support, outside) = (BlockPos::new(7, 64, 0), BlockPos::new(8, 64, 0));
    world.set_block_default(support, stone, UpdateFlags::CLIENTS);
    world.set_block_default(outside, torch, UpdateFlags::CLIENTS);
    small_border(&mut world);
    world.context().events.drain().for_each(drop);
    world.set_block_default(support, 0, UpdateFlags::ALL);
    let drops = world
        .context()
        .events
        .drain()
        .filter(|e| matches!(e, WorldEvent::DropResources { pos, .. } if *pos == outside))
        .count();
    assert_eq!((drops, world.state(outside)), (1, 0));
}

/// The same for a block that starts to fall: it leaves its place.
#[test]
fn a_block_outside_the_border_leaves_its_place_when_it_falls() {
    let mut world = MemoryWorld::new();
    let sand = state("minecraft:sand");
    let outside = BlockPos::new(8, 64, 0);
    world.set_block_default(outside, sand, UpdateFlags::CLIENTS);
    small_border(&mut world);
    crate::entity::falling_block::fall(&mut world, outside, sand);
    assert_eq!(world.state(outside), 0);
}

/// Borders off centre and on the move change nothing for a write either.
#[test]
fn writes_ignore_borders_of_every_shape() {
    let stone = state("minecraft:stone");
    let mut off_centre = crate::world::WorldBorder::new();
    let _ = off_centre.set_center(1000.0, -1000.0);
    let _ = off_centre.set_size(16.0);
    let mut shrinking = crate::world::WorldBorder::new();
    let _ = shrinking.lerp_size_between(64.0, 2.0, 100, 0);
    for _ in 0..80 {
        shrinking.tick();
    }
    for (border, pos) in [
        (off_centre, BlockPos::new(0, 64, 0)),
        (shrinking, BlockPos::new(20, 64, 0)),
    ] {
        assert!(!border.is_within_bounds_block(pos));
        let mut world = MemoryWorld::new();
        world.set_border(border);
        assert!(world.set_block_default(pos, stone, UpdateFlags::ALL));
        assert_eq!(world.state(pos), stone);
    }
    // The default border ends before the coordinate limit does.
    let mut world = MemoryWorld::new();
    let beyond = BlockPos::new(29_999_990, 64, 0);
    assert!(world.set_block_default(beyond, stone, UpdateFlags::ALL));
}

#[test]
fn water_flows_outside_the_border() {
    let mut world = MemoryWorld::new();
    let water = state("minecraft:water");
    // A level floor wider than the water looks for a way down.
    for x in -4..=18 {
        for z in -11..=11 {
            world.put(BlockPos::new(x, 63, z), state("minecraft:stone"));
        }
    }
    small_border(&mut world);
    let source = BlockPos::new(7, 64, 0);
    world.put(source, water);
    crate::fluids::flow::tick(&mut world, source, water, crate::fluids::WATER);
    assert_ne!(world.state(BlockPos::new(8, 64, 0)), 0);
}

#[test]
fn an_explosion_destroys_blocks_outside_the_border() {
    use crate::world::explosion::{
        BlockInteraction, ExplosionDamage, ExplosionParams, ExplosionVisuals, explode,
    };
    let mut world = MemoryWorld::new();
    let outside = BlockPos::new(9, 64, 0);
    world.put(outside, state("minecraft:dirt"));
    small_border(&mut world);
    explode(
        &mut world,
        ExplosionParams {
            center: Vec3::new(10.5, 64.5, 0.5),
            radius: 4.0,
            fire: false,
            interaction: BlockInteraction::Destroy,
            source: None,
            damage_source: None,
            damage: ExplosionDamage::DEFAULT,
            particles: ExplosionVisuals::DEFAULT,
            sets_impulse: false,
            indirect_source: None,
        },
    );
    assert_eq!(world.state(outside), 0);
}

/// `LevelChunk.isTicking`: a block entity outside the border does not tick.
#[test]
fn block_entities_outside_the_border_do_not_tick() {
    let mut world = MemoryWorld::new();
    let furnace = state("minecraft:furnace");
    let (inside, outside) = (BlockPos::new(7, 64, 0), BlockPos::new(8, 64, 0));
    world.set_block_default(inside, furnace, UpdateFlags::ALL);
    world.set_block_default(outside, furnace, UpdateFlags::ALL);
    small_border(&mut world);
    let mut ticked = Vec::new();
    crate::world::be_tickers::run_with(&mut world, &mut |_, ticker| ticked.push(ticker.pos));
    assert_eq!(ticked, [inside]);
}

/// `Level.getHeight` gives the column's height up to the coordinate limit; snow and ice ask it.
#[test]
fn a_column_outside_the_border_keeps_its_height() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(20, 80, 0), state("minecraft:stone"));
    small_border(&mut world);
    assert_eq!(
        crate::world::weather::motion_blocking_height(&world, 20, 0),
        81
    );
}
