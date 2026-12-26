//! Navigation tests (M11a design §5 NV gate).

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::path::path::PathNode;
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;

fn st(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

/// The visited-nodes multiplier scales the path search cap and resets to 1 (the bee's
/// direct and random hive paths).
#[test]
fn visited_nodes_multiplier_scales_the_cap_and_resets() {
    use crate::entity::ai::Navigator as _;

    let mut nav = PathNavigation::for_type(type_id("bee"), 16.0);
    assert_eq!(nav.max_visited_nodes_multiplier, 1.0);
    nav.set_visited_nodes_multiplier(10.0);
    assert_eq!(nav.max_visited_nodes_multiplier, 10.0);
    nav.reset_visited_nodes_multiplier();
    assert_eq!(nav.max_visited_nodes_multiplier, 1.0);
}

fn type_id(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

/// A stone floor at y = 0 over x -8..32, z -8..8.
fn floor_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = st("stone");
    for x in -8..32 {
        for z in -8..8 {
            world.put(BlockPos::new(x, 0, z), stone);
        }
    }
    world
}

/// Adds a mob standing on the floor at `pos`.
fn add(world: &mut MemoryWorld, name: &str, pos: Vec3) -> i32 {
    let id = world.add_mob(&format!("minecraft:{name}"), pos);
    let base = &mut world.context().entities.get_mut(id).unwrap().base;
    base.on_ground = true;
    id
}

fn with_mob<R>(world: &mut MemoryWorld, id: i32, f: impl FnOnce(&mut MobCtx<'_>) -> R) -> R {
    let mut players = NoPlayers;
    let mut mob = MobCtx {
        world,
        players: &mut players,
        id,
    };
    f(&mut mob)
}

fn set_speed(world: &mut MemoryWorld, id: i32, speed: f32) {
    with_mob(world, id, |mob| mob.mob_mut().mob.body.speed = speed);
}

fn move_mob(world: &mut MemoryWorld, id: i32, pos: Vec3) {
    world.context().entities.get_mut(id).unwrap().base.pos = pos;
}

fn node(x: i32, y: i32, z: i32, ty: PathType) -> PathNode {
    PathNode {
        x,
        y,
        z,
        ty,
        ..PathNode::default()
    }
}

fn straight_path(len: i32) -> Path {
    let nodes = (0..len)
        .map(|x| node(x, 1, 0, PathType::Walkable))
        .collect();
    Path::new(nodes, BlockPos::new(len - 1, 1, 0), true)
}

#[test]
fn profiles_reach_the_navigation() {
    let zombie = PathNavigation::for_type(type_id("zombie"), 35.0);
    assert_eq!(zombie.max_visited_nodes(), 560);
    assert!(zombie.is_ground());
    let cow = PathNavigation::for_type(type_id("cow"), 16.0);
    assert_eq!(cow.max_visited_nodes(), 256);
    assert_eq!(cow.malus(PathType::Fire), -1.0);
    assert!(cow.can_float());
    let chicken = PathNavigation::for_type(type_id("chicken"), 16.0);
    assert_eq!(chicken.malus(PathType::Water), 0.0);
    let villager = PathNavigation::for_type(type_id("villager"), 16.0);
    assert_eq!(villager.max_visited_nodes(), 768);
    let spider = PathNavigation::for_type(type_id("spider"), 16.0);
    assert!(matches!(
        spider.kind,
        NavKind::WallClimber { pending: None }
    ));
    let cod = PathNavigation::for_type(type_id("cod"), 16.0);
    assert!(matches!(cod.kind, NavKind::Water));
    assert!(!cod.is_ground());
}

#[test]
fn door_and_float_flags_reach_the_evaluator_and_survive_configuration() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::default();
    nav.set_can_open_doors(true);
    nav.set_can_float(true);
    nav.set_avoid_sun(true);
    with_mob(&mut world, id, |mob| nav.ensure_for(mob));
    assert_eq!(nav.max_visited_nodes(), 560);
    let flags = nav.evaluator().flags();
    assert!(flags.can_open_doors);
    assert!(flags.can_float);
    assert!(nav.avoids_sun());
    nav.set_can_open_doors(false);
    assert!(!nav.evaluator().flags().can_open_doors);
}

#[test]
fn a_path_is_followed_waypoint_by_waypoint() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let mut moves = MoveControl::default();
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_pos(mob, 10.5, 1.0, 0.5, 1.0));
    });
    let path = nav.path().unwrap();
    // Reach 1: the search ends a block short of the target.
    assert_eq!(path.end_node().unwrap().pos(), BlockPos::new(9, 1, 0));
    assert_eq!(nav.target_pos(), Some(BlockPos::new(10, 1, 0)));
    assert_eq!(nav.speed_modifier(), 1.0);
    with_mob(&mut world, id, |mob| nav.tick(mob, &mut moves));
    // Standing on node 0, the mob advances and walks at node 1's centre and floor.
    assert_eq!(nav.path().unwrap().next, 1);
    assert_eq!(moves.wanted, Vec3::new(1.5, 1.0, 0.5));
    move_mob(&mut world, id, Vec3::new(1.5, 1.0, 0.5));
    with_mob(&mut world, id, |mob| nav.tick(mob, &mut moves));
    assert_eq!(nav.path().unwrap().next, 2);
}

#[test]
fn corners_are_cut_except_at_doors() {
    for (ty, cut) in [(PathType::Walkable, true), (PathType::WalkableDoor, false)] {
        let mut world = floor_world();
        let id = add(&mut world, "zombie", Vec3::new(1.5, 1.0, 1.0));
        let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
        let path = Path::new(
            vec![
                node(0, 1, 0, PathType::Walkable),
                node(1, 1, 0, ty),
                node(1, 1, 1, PathType::Walkable),
            ],
            BlockPos::new(1, 1, 1),
            true,
        );
        let mut moves = MoveControl::default();
        with_mob(&mut world, id, |mob| {
            assert!(nav.move_to_path(mob, Some(path), 1.0));
            nav.path_mut().unwrap().next = 1;
            nav.tick(mob, &mut moves);
        });
        // Half a block past node 1 towards node 2: not close, but between the two.
        assert_eq!(nav.path().unwrap().next, if cut { 2 } else { 1 }, "{ty:?}");
    }
}

#[test]
fn the_stuck_check_runs_every_100_ticks() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    set_speed(&mut world, id, 0.25);
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let mut moves = MoveControl::default();
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(20)), 1.0));
        nav.path_mut().unwrap().next = 1;
        for _ in 0..100 {
            nav.tick(mob, &mut moves);
        }
    });
    assert!(nav.path().is_some());
    assert!(!nav.is_stuck());
    with_mob(&mut world, id, |mob| nav.tick(mob, &mut moves));
    assert!(nav.path().is_none());
    assert!(nav.is_stuck());
}

/// The 26.4 `PathNavigation` restarts its 100-tick movement check only when it accepts a
/// different path (`moveTo`) or passes a waypoint (`advancePath`); 26.3 restarts it on every
/// accepted `moveTo` and never on a waypoint.
#[test]
fn the_stuck_check_reset_follows_the_version() {
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        game_data::with_version(version, || {
            let modern = version == GameVersion::V26_4;
            let mut world = floor_world();
            let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
            let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
            let mut moves = MoveControl::default();
            with_mob(&mut world, id, |mob| {
                assert!(nav.move_to_path(mob, Some(straight_path(20)), 1.0));
                nav.tick = 50;
                let same = nav.path().unwrap().clone();
                assert!(nav.move_to_path(mob, Some(same), 1.0));
                assert_eq!(
                    nav.last_stuck_check,
                    if modern { 0 } else { 50 },
                    "same path, {version:?}"
                );
                nav.tick = 60;
                assert!(nav.move_to_path(mob, Some(straight_path(21)), 1.0));
                assert_eq!(nav.last_stuck_check, 60, "new path, {version:?}");
                nav.tick = 80;
                nav.tick(mob, &mut moves);
                assert_eq!(nav.path().unwrap().next, 1, "the mob passed a waypoint");
                assert_eq!(
                    nav.last_stuck_check,
                    if modern { nav.tick } else { 60 },
                    "waypoint, {version:?}"
                );
            });
        });
    }
}

#[test]
fn the_timeout_is_not_reset_on_a_node_change() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    set_speed(&mut world, id, 0.25);
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let pos = Vec3::new(0.5, 1.0, 0.5);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(20)), 1.0));
        nav.path_mut().unwrap().next = 3;
        nav.do_stuck_detection(mob, pos);
    });
    // Node 3 is 3 blocks away: 3 / 0.25 * 20 = 240 ticks.
    assert_eq!(nav.timeout_limit, 240.0);
    world.set_game_time(10);
    with_mob(&mut world, id, |mob| nav.do_stuck_detection(mob, pos));
    assert_eq!(nav.timeout_timer, 10);
    nav.path_mut().unwrap().next = 4;
    world.set_game_time(20);
    with_mob(&mut world, id, |mob| nav.do_stuck_detection(mob, pos));
    assert_eq!(nav.timeout_timer, 10);
    assert_eq!(nav.timeout_limit, 320.0);
    world.set_game_time(30);
    with_mob(&mut world, id, |mob| nav.do_stuck_detection(mob, pos));
    assert_eq!(nav.timeout_timer, 20);
    // Past three times the limit the path times out.
    world.set_game_time(1000);
    with_mob(&mut world, id, |mob| nav.do_stuck_detection(mob, pos));
    assert!(nav.path().is_none());
    assert_eq!(nav.timeout_timer, 0);
}

#[test]
fn a_recompute_within_20_ticks_is_delayed() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let mut moves = MoveControl::default();
    world.set_game_time(10);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_pos(mob, 10.5, 1.0, 0.5, 1.0));
        nav.recompute_path(mob);
    });
    assert!(nav.has_delayed_recomputation());
    assert!(!nav.should_recompute_path(Vec3::new(0.5, 1.0, 0.5), BlockPos::new(3, 1, 0)));
    world.set_game_time(21);
    with_mob(&mut world, id, |mob| nav.tick(mob, &mut moves));
    assert!(!nav.has_delayed_recomputation());
    assert_eq!(nav.time_last_recompute, 21);
    assert!(nav.path().is_some());
}

#[test]
fn should_recompute_path_measures_from_the_midpoint() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(11)), 1.0));
    });
    let mob = Vec3::new(0.5, 1.0, 0.5);
    // Midpoint (5.25, 1, 0.25), 11 nodes left.
    assert!(nav.should_recompute_path(mob, BlockPos::new(5, 1, 0)));
    assert!(nav.should_recompute_path(mob, BlockPos::new(14, 1, 0)));
    assert!(!nav.should_recompute_path(mob, BlockPos::new(17, 1, 0)));
}

/// Gives the record of `id` a zombie navigation walking to (10, 1, 0).
fn attach_walking_nav(world: &mut MemoryWorld, id: i32) {
    let mut ai = take_ai(world, id).unwrap();
    ai.navigation = PathNavigation::for_type(type_id("zombie"), 35.0);
    with_mob(world, id, |mob| {
        assert!(ai.navigation.move_to_pos(mob, 10.5, 1.0, 0.5, 1.0));
    });
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(id).unwrap().kind {
        mob.ai = Some(ai);
    }
}

fn record_nav(world: &MemoryWorld, id: i32) -> &PathNavigation {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => &mob.ai.as_ref().unwrap().navigation,
        _ => panic!("not a mob"),
    }
}

#[test]
fn a_shape_change_on_the_path_recomputes_it() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    world.set_game_time(100);
    attach_walking_nav(&mut world, id);
    let blocked = BlockPos::new(5, 1, 0);
    assert!(
        record_nav(&world, id)
            .path()
            .unwrap()
            .nodes
            .iter()
            .any(|n| n.pos() == blocked)
    );
    // No collision change: no recompute.
    world.set_game_time(200);
    crate::world::set_block(
        &mut world,
        blocked,
        st("short_grass"),
        UpdateFlags::CLIENTS,
        512,
    );
    assert_eq!(record_nav(&world, id).time_last_recompute, 0);
    crate::world::set_block(&mut world, blocked, st("air"), UpdateFlags::CLIENTS, 512);
    crate::world::set_block(&mut world, blocked, st("stone"), UpdateFlags::CLIENTS, 512);
    let nav = record_nav(&world, id);
    assert_eq!(nav.time_last_recompute, 200);
    assert!(nav.path().unwrap().nodes.iter().all(|n| n.pos() != blocked));
}

#[test]
fn the_detached_mob_hears_the_update_when_flushed() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    world.set_game_time(100);
    attach_walking_nav(&mut world, id);
    let mut ai = take_ai(&mut world, id).unwrap();
    world.context().mob_tick.detached = Some(id);
    let blocked = BlockPos::new(5, 1, 0);
    crate::world::set_block(&mut world, blocked, st("stone"), UpdateFlags::CLIENTS, 512);
    assert_eq!(world.context().mob_tick.pending, vec![blocked]);
    assert_eq!(ai.navigation.time_last_recompute, 0);
    with_mob(&mut world, id, |mob| ai.navigation.flush_pending(mob));
    assert!(world.context().mob_tick.pending.is_empty());
    assert_eq!(ai.navigation.time_last_recompute, 100);
    assert!(
        ai.navigation
            .path()
            .unwrap()
            .nodes
            .iter()
            .all(|n| n.pos() != blocked)
    );
}

#[test]
fn the_ground_surface_search() {
    let mut world = floor_world();
    let stone = st("stone");
    world.put(BlockPos::new(3, 1, 0), stone);
    world.put(BlockPos::new(3, 2, 0), stone);
    // Air above the floor drops onto it.
    assert_eq!(
        ground::find_surface_position(&world, BlockPos::new(1, 9, 0)),
        BlockPos::new(1, 1, 0)
    );
    // A solid target rises out of the solid column.
    assert_eq!(
        ground::find_surface_position(&world, BlockPos::new(3, 1, 0)),
        BlockPos::new(3, 3, 0)
    );
    // An air column with nothing below rises to the first block above.
    world.put(BlockPos::new(100, 20, 0), stone);
    assert_eq!(
        ground::find_surface_position(&world, BlockPos::new(100, 10, 0)),
        BlockPos::new(100, 21, 0)
    );
}

#[test]
fn cauldron_nodes_are_lifted() {
    let mut world = floor_world();
    world.put(BlockPos::new(2, 1, 0), st("cauldron"));
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(5)), 1.0));
    });
    let nodes: Vec<BlockPos> = nav
        .path()
        .unwrap()
        .nodes
        .iter()
        .map(PathNode::pos)
        .collect();
    assert_eq!(
        nodes,
        vec![
            BlockPos::new(0, 1, 0),
            BlockPos::new(1, 1, 0),
            BlockPos::new(2, 2, 0),
            BlockPos::new(3, 2, 0),
            BlockPos::new(4, 1, 0),
        ]
    );
}

#[test]
fn sun_avoidance_ends_the_path_before_the_sky() {
    let mut world = floor_world();
    world.fill_sky_light(0);
    world.set_sky_light(BlockPos::new(3, 1, 0), 15);
    world.set_sky_light(BlockPos::new(4, 1, 0), 15);
    let id = add(&mut world, "skeleton", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("skeleton"), 16.0);
    nav.set_avoid_sun(true);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(6)), 1.0));
    });
    assert_eq!(nav.path().unwrap().nodes.len(), 3);
    // A mob in the sun keeps the whole path.
    world.set_sky_light(BlockPos::new(0, 1, 0), 15);
    with_mob(&mut world, id, |mob| {
        nav.stop();
        assert!(nav.move_to_path(mob, Some(straight_path(6)), 1.0));
    });
    assert_eq!(nav.path().unwrap().nodes.len(), 6);
}

#[test]
fn the_failure_throttle_after_10_failures() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let target = add(&mut world, "cow", Vec3::new(8.5, 1.0, 0.5));
    // In the air the ground navigation cannot path: every search fails.
    world.context().entities.get_mut(id).unwrap().base.on_ground = false;
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let target = EntityRef::Stored(target);
    with_mob(&mut world, id, |mob| {
        for _ in 0..11 {
            assert!(!nav.move_to_entity(mob, target, 1.0));
        }
        assert_eq!(nav.pathfind_failures, 11);
        assert!(!nav.move_to_entity(mob, target, 1.0));
        assert_eq!(nav.pathfind_failures, 11, "throttled, no search");
    });
    world.context().entities.get_mut(id).unwrap().base.on_ground = true;
    // The 40 ticks are server ticks: they pass in a frozen game too.
    world.context().entities.activation.set_server_tick(39);
    with_mob(&mut world, id, |mob| {
        assert!(!nav.move_to_entity(mob, target, 1.0));
    });
    world.context().entities.activation.set_server_tick(40);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_entity(mob, target, 1.0));
        assert_eq!(nav.pathfind_failures, 0);
    });
}

#[test]
fn pathfind_hook_and_world_border_drop_targets() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    let hooks = Arc::new(RecordingHooks::new());
    let shared: Arc<dyn crate::hooks::GameHooks> = hooks.clone();
    world.context().hooks = shared;
    with_mob(&mut world, id, |mob| {
        assert!(
            nav.create_path_to_pos(mob, BlockPos::new(5, 1, 0), 0)
                .is_some()
        );
    });
    assert_eq!(hooks.calls_of(HookId::EntityPathfind).len(), 1);
    hooks.answer(HookId::EntityPathfind, Answer::Cancel);
    with_mob(&mut world, id, |mob| {
        nav.stop();
        assert!(
            nav.create_path_to_pos(mob, BlockPos::new(6, 1, 0), 0)
                .is_none()
        );
    });
    hooks.allow(HookId::EntityPathfind);
    with_mob(&mut world, id, |mob| {
        let far = BlockPos::new(29_999_990, 1, 0);
        assert!(nav.create_path_in(mob, vec![far], None, false, 0).is_none());
    });
}

#[test]
fn a_wall_climber_keeps_its_target_without_a_path() {
    let mut world = floor_world();
    let id = add(&mut world, "spider", Vec3::new(0.5, 1.0, 0.5));
    let target = add(&mut world, "cow", Vec3::new(6.5, 1.0, 0.5));
    world.context().entities.get_mut(id).unwrap().base.on_ground = false;
    let mut nav = PathNavigation::for_type(type_id("spider"), 16.0);
    let mut moves = MoveControl::default();
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_entity(mob, EntityRef::Stored(target), 1.2));
        nav.tick(mob, &mut moves);
    });
    assert!(
        matches!(nav.kind, NavKind::WallClimber { pending: Some((p, _)) } if p == BlockPos::new(6, 1, 0))
    );
    assert_eq!(moves.wanted, Vec3::new(6.0, 1.0, 0.0));
    assert_eq!(moves.speed_modifier, 1.2);
    // Within its width of the target block's centre, it forgets it.
    move_mob(&mut world, id, Vec3::new(6.5, 1.2, 0.5));
    with_mob(&mut world, id, |mob| nav.tick(mob, &mut moves));
    assert!(matches!(nav.kind, NavKind::WallClimber { pending: None }));
}

#[test]
fn stable_destinations_and_walkable_cells() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    with_mob(&mut world, id, |mob| {
        assert!(nav.is_stable_destination(mob, BlockPos::new(2, 1, 0)));
        assert!(!nav.is_stable_destination(mob, BlockPos::new(2, 5, 0)));
        assert!(nav.walkable_at(mob, 2, 1, 0));
        assert!(!nav.walkable_at(mob, 2, 5, 0));
    });
}

#[test]
fn collision_volumes_compare_by_union() {
    let full: Aabb = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
    let bottom: Aabb = [0.0, 0.0, 0.0, 1.0, 0.5, 1.0];
    let top: Aabb = [0.0, 0.5, 0.0, 1.0, 1.0, 1.0];
    assert!(same_volume(&[full], &[bottom, top]));
    assert!(!same_volume(&[full], &[bottom]));
    assert!(same_volume(&[], &[]));
    assert!(!same_volume(&[], &[bottom]));
}

#[test]
fn move_to_drops_a_missing_path_and_refuses_a_finished_one() {
    let mut world = floor_world();
    let id = add(&mut world, "zombie", Vec3::new(0.5, 1.0, 0.5));
    let mut nav = PathNavigation::for_type(type_id("zombie"), 35.0);
    with_mob(&mut world, id, |mob| {
        assert!(nav.move_to_path(mob, Some(straight_path(5)), 1.0));
        assert!(!nav.move_to_path(mob, None, 2.0));
        assert!(nav.path().is_none());
        let mut walked = straight_path(3);
        walked.next = 3;
        assert!(!nav.move_to_path(mob, Some(walked), 2.0));
        assert_eq!(nav.path().unwrap().nodes.len(), 3);
    });
    assert_eq!(nav.speed_modifier(), 1.0);
}

/// `canUpdatePath` with a passenger: a walking mob may path while it rides, a flying one
/// may not.
#[test]
fn a_passenger_paths_on_foot_but_not_in_flight() {
    let cases = [("pig", false, true), ("bee", true, false)];
    for (name, on_foot, riding) in cases {
        for (vehicle, expected) in [(None, on_foot), (Some(9999), riding)] {
            let mut world = floor_world();
            let id = add(&mut world, name, Vec3::new(0.5, 1.0, 0.5));
            let base = &mut world.context().entities.get_mut(id).unwrap().base;
            base.on_ground = false;
            base.vehicle = vehicle;
            let mut nav = PathNavigation::for_type(type_id(name), 35.0);
            let found = with_mob(&mut world, id, |mob| {
                nav.move_to_pos(mob, 5.5, 1.0, 0.5, 1.0)
            });
            assert_eq!(found, expected, "{name}, vehicle {vehicle:?}");
        }
    }
}
