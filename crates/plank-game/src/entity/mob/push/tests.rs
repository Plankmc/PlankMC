//! LT's pushing suite: the cramming roll's gate (design D8), cramming damage, Paper's
//! collision cap and the symmetric push.

use plank_types::Vec3;

use super::*;
use crate::entity::mob::spawn;
use crate::entity::players::NoPlayers;
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;

fn cow_at(world: &mut MemoryWorld, x: f64) -> i32 {
    let type_id = crate::entity::types::type_id("minecraft:cow").unwrap();
    let entity = spawn::create(world, type_id, Vec3::new(x, 64.0, 0.5));
    crate::entity::add_fresh_entity(world, entity)
}

fn push(world: &mut MemoryWorld, id: i32) {
    let mut players = NoPlayers;
    let mut cx = MobCtx {
        world,
        players: &mut players,
        id,
    };
    push_entities(&mut cx);
}

fn motion(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.motion
}

fn health(world: &MemoryWorld, id: i32) -> f32 {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.living.health,
        _ => unreachable!(),
    }
}

/// Design D8: no draw while at most `max − 1` entities overlap; one `nextInt(4)` above.
#[test]
fn the_cramming_roll_draws_only_above_the_threshold() {
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 3;
    let ids: Vec<i32> = (0..3)
        .map(|i| cow_at(&mut world, 0.5 + f64::from(i) * 0.1))
        .collect();
    world.context().entity_random.set_seed(1);
    push(&mut world, ids[0]);
    assert_eq!(
        world.context().entity_random.next_long(),
        JavaRandom::new(1).next_long()
    );
    cow_at(&mut world, 0.8);
    world.context().entity_random.set_seed(1);
    push(&mut world, ids[0]);
    let mut reference = JavaRandom::new(1);
    reference.next_int(4);
    assert_eq!(
        world.context().entity_random.next_long(),
        reference.next_long()
    );
}

/// A roll of 0 with too many neighbours deals 6 cramming damage.
#[test]
fn cramming_hurts_on_a_zero_roll() {
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 2;
    let ids: Vec<i32> = (0..3)
        .map(|i| cow_at(&mut world, 0.5 + f64::from(i) * 0.1))
        .collect();
    // Find a seed whose first `nextInt(4)` is 0.
    let seed = (0..1000_i64)
        .map(|s| s * 0x5DEE_CE66 + 12_345)
        .find(|s| JavaRandom::new(*s).next_int(4) == 0)
        .unwrap();
    world.context().entity_random.set_seed(seed);
    push(&mut world, ids[0]);
    assert_eq!(health(&world, ids[0]), 4.0);
}

/// Two overlapping mobs are pushed apart by `Entity.push`'s share, each the opposite way.
#[test]
fn a_push_moves_both_apart() {
    let mut world = MemoryWorld::new();
    let a = cow_at(&mut world, 0.5);
    let b = cow_at(&mut world, 0.9);
    push(&mut world, a);
    let (ma, mb) = (motion(&world, a), motion(&world, b));
    assert!(ma.x < 0.0 && mb.x > 0.0);
    assert_eq!(ma.x, -mb.x);
    assert_eq!(ma.z, 0.0);
}

fn lie_down(world: &mut MemoryWorld, id: i32) {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob.mob.sleeping_pos = Some(plank_types::BlockPos::new(0, 64, 0)),
        _ => unreachable!(),
    }
}

/// `LivingEntity.push(Entity)` does nothing on a sleeping body: an awake mob that pushes it
/// moves neither of the two.
#[test]
fn a_sleeping_mob_takes_no_push() {
    let mut world = MemoryWorld::new();
    let sleeper = cow_at(&mut world, 0.5);
    let awake = cow_at(&mut world, 0.9);
    lie_down(&mut world, sleeper);
    push(&mut world, awake);
    assert_eq!(motion(&world, sleeper), Vec3::new(0.0, 0.0, 0.0));
    assert_eq!(motion(&world, awake), Vec3::new(0.0, 0.0, 0.0));
}

/// The sleeper's own `pushEntities` still calls `push` on the awake one, which moves both.
#[test]
fn a_sleeping_mob_still_pushes_what_it_overlaps() {
    let mut world = MemoryWorld::new();
    let sleeper = cow_at(&mut world, 0.5);
    let awake = cow_at(&mut world, 0.9);
    lie_down(&mut world, sleeper);
    push(&mut world, sleeper);
    assert!(motion(&world, sleeper).x < 0.0);
    assert!(motion(&world, awake).x > 0.0);
}

/// A player's `pushEntities` leaves a sleeping mob where it lies.
#[test]
fn a_player_pushes_no_sleeping_mob() {
    let mut world = MemoryWorld::new();
    let cow = cow_at(&mut world, 0.5);
    lie_down(&mut world, cow);
    let feet = Vec3::new(0.0, 64.0, 0.5);
    let player_box = [-0.3, 64.0, 0.2, 0.3, 65.8, 0.8];
    pushed_by_player(&mut world, feet, &player_box, None, None);
    assert_eq!(motion(&world, cow), Vec3::new(0.0, 0.0, 0.0));
}

/// Paper's cap: one call pushes at most 8 entities, and the counters record the pushes on
/// both sides.
#[test]
fn collisions_are_capped_at_8() {
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 0;
    let ids: Vec<i32> = (0..11)
        .map(|i| cow_at(&mut world, 0.5 + f64::from(i) * 0.01))
        .collect();
    push(&mut world, ids[0]);
    let activation = &world.context_ref().entities.activation;
    assert_eq!(activation.collisions(ids[0]), 8);
    let others: i32 = ids[1..].iter().map(|id| activation.collisions(*id)).sum();
    assert_eq!(others, 8);
    // The next call first decays the counter by the cap.
    push(&mut world, ids[0]);
    assert_eq!(
        world.context_ref().entities.activation.collisions(ids[0]),
        8
    );
}

/// A player overlapping a mob pushes it away (`ServerPlayer.doTick`'s `pushEntities`), as much
/// as the mob's own push does: a `NoAI` ghast standing on a player gains both shares.
#[test]
fn a_player_pushes_the_mobs_it_overlaps() {
    let mut world = MemoryWorld::new();
    let cow = cow_at(&mut world, 0.5);
    let feet = Vec3::new(0.0, 64.0, 0.5);
    let player_box = [-0.3, 64.0, 0.2, 0.3, 65.8, 0.8];
    pushed_by_player(&mut world, feet, &player_box, None, None);
    let pushed = motion(&world, cow);
    assert_eq!(
        pushed,
        crate::living::tick::push_share(feet, Vec3::new(0.5, 64.0, 0.5)).unwrap()
    );
    assert!(pushed.x > 0.0);
    // Out of the box: nothing.
    let far = cow_at(&mut world, 5.0);
    pushed_by_player(&mut world, feet, &player_box, None, None);
    assert_eq!(motion(&world, far), Vec3::new(0.0, 0.0, 0.0));
}

/// A player on a team with collision rule `never` pushes no mob (`EntitySelector.pushableBy`
/// refuses on the pusher's rule before selecting any target).
#[test]
fn a_player_on_a_never_team_pushes_nothing() {
    use crate::scoreboard::{CollisionRule, Scoreboard, Team, TeamRules};

    let mut world = MemoryWorld::new();
    let cow = cow_at(&mut world, 0.5);
    let feet = Vec3::new(0.0, 64.0, 0.5);
    let player_box = [-0.3, 64.0, 0.2, 0.3, 65.8, 0.8];
    let mut board = Scoreboard::new();
    board.add_team(Team::new("red"));
    board.join_team("Alex", "red");
    board.team_mut("red").unwrap().collision_rule = CollisionRule::Never;
    let rules = TeamRules::from_scoreboard(&board);
    let team = rules.member_id("Alex");
    world.context().teams = rules;
    assert!(!pushed_by_player(&mut world, feet, &player_box, team, None));
    assert_eq!(motion(&world, cow), Vec3::new(0.0, 0.0, 0.0));
}

/// `AbstractMinecart.push(mob)`: a mob's `pushEntities` pushes a cart it overlaps by the
/// cart's rule (away from the mob, a twentieth of a block per tick at most), and the mob gets
/// a quarter of the cart's share; a pig riding the cart is left alone by it.
#[test]
fn a_mob_pushes_the_minecart_it_overlaps() {
    use crate::entity::vehicle::minecart;
    use crate::entity::vehicle::record::MinecartKind;
    let mut world = MemoryWorld::new();
    let cow = cow_at(&mut world, 0.5);
    let cart = minecart::spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(0.9, 64.0, 0.5),
        Vec3::default(),
    )
    .unwrap();
    push(&mut world, cow);
    let (mc, mk) = (motion(&world, cow), motion(&world, cart));
    assert!(mk.x > 0.0 && mc.x < 0.0, "cart {mk:?} cow {mc:?}");
    assert_eq!(mk.x, f64::from(0.1_f32) * 0.5);
    assert_eq!(mc.x, -mk.x / 4.0);
}

/// `isPassengerOfSameVehicle`: a rider's `pushEntities` leaves the mob it rides alone.
#[test]
fn a_mob_passenger_does_not_push_its_vehicle() {
    let mut world = MemoryWorld::new();
    let below = cow_at(&mut world, 0.5);
    let above = cow_at(&mut world, 0.6);
    world
        .context()
        .entities
        .get_mut(above)
        .unwrap()
        .base
        .vehicle = Some(below);
    push(&mut world, above);
    assert_eq!(motion(&world, below), Vec3::new(0.0, 0.0, 0.0));
}

/// `Ghast` and `Phantom` never climb, so a vine around their feet leaves them pushable.
#[test]
fn a_ghast_and_a_phantom_in_a_vine_are_pushed() {
    for kind in ["minecraft:ghast", "minecraft:phantom"] {
        let mut world = MemoryWorld::new();
        let vine = plank_data::blocks::default_state("minecraft:cave_vines").unwrap();
        world.put(plank_types::BlockPos::new(0, 64, 0), vine);
        let id = world.add_mob(kind, Vec3::new(0.5, 64.0, 0.5));
        let feet = Vec3::new(0.2, 64.0, 0.5);
        let player_box = [-0.1, 64.0, 0.2, 0.5, 65.8, 0.8];
        assert!(
            pushed_by_player(&mut world, feet, &player_box, None, None),
            "{kind}"
        );
        assert!(motion(&world, id).x > 0.0, "{kind}");
    }
}

/// `Entity.push`'s `isVehicle` test and `AbstractHorse.isPushable`: a player moves neither a
/// ridden pig nor a ridden horse, a ridden pig still pushes its neighbour and a ridden horse
/// pushes nothing.
#[test]
fn a_ridden_mob_is_not_pushed() {
    for (kind, pushes) in [("minecraft:pig", true), ("minecraft:horse", false)] {
        let mut world = MemoryWorld::new();
        let mount = world.add_mob(kind, Vec3::new(0.5, 64.0, 0.5));
        let rider = world.add_mob("minecraft:zombie", Vec3::new(0.5, 64.0, 0.5));
        assert!(crate::entity::mount::mount(&mut world, rider, mount));
        let cow = cow_at(&mut world, 0.9);
        let aabb = world
            .context_ref()
            .entities
            .get(mount)
            .unwrap()
            .base
            .bounding_box();
        pushed_by_player(&mut world, Vec3::new(0.1, 64.0, 0.5), &aabb, None, None);
        assert_eq!(motion(&world, mount), Vec3::ZERO, "{kind}");
        let before = motion(&world, cow);
        push(&mut world, mount);
        assert_eq!(motion(&world, mount), Vec3::ZERO, "{kind}");
        assert_eq!(motion(&world, cow).x > before.x, pushes, "{kind}");
    }
}

/// A sleeping player takes no push and gives none back (`LivingEntity.push`), while the
/// player's own `pushEntities` still moves the mob.
#[test]
fn a_sleeping_player_moves_a_mob_only_from_its_own_side() {
    use crate::entity::players::SleepInfo;
    use crate::world::PlayerFacts;
    use crate::world::memory::MemoryPlayers;

    let mut world = MemoryWorld::new();
    let cow = cow_at(&mut world, 0.5);
    let feet = Vec3::new(0.9, 64.0, 0.5);
    let facts = PlayerFacts::standing(1000, feet);
    world.add_player(facts);
    let mut players = MemoryPlayers::new();
    players.add(facts);
    players.set_sleeping(
        1000,
        Some(SleepInfo {
            pos: plank_types::BlockPos::new(0, 64, 0),
            timer: 0,
        }),
    );
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: cow,
    };
    push_entities(&mut cx);
    assert_eq!(motion(&world, cow), Vec3::ZERO);
    let player_box = [0.6, 64.0, 0.2, 1.2, 65.8, 0.8];
    pushed_by_player(&mut world, feet, &player_box, None, None);
    assert!(motion(&world, cow).x < 0.0);
}

/// `isPassengerOfSameVehicle` stops `Entity.push` alone: the push still counts against the
/// collision cap and what the pusher's own `doPush` adds (the warden's anger) still runs.
#[test]
fn a_push_inside_one_vehicle_keeps_the_pushers_own_do_push() {
    use crate::entity::ai::brain::memory::MemoryId;
    use crate::entity::mob::kinds::warden;

    let mut world = MemoryWorld::new();
    let below = cow_at(&mut world, 0.5);
    let rider = world.add_mob("minecraft:warden", Vec3::new(0.5, 64.0, 0.5));
    world
        .context()
        .entities
        .get_mut(rider)
        .unwrap()
        .base
        .vehicle = Some(below);
    push(&mut world, rider);
    assert_eq!(motion(&world, below), Vec3::ZERO);
    assert_eq!(motion(&world, rider), Vec3::ZERO);
    let store = &world.context_ref().entities;
    assert_eq!(store.activation.collisions(below), 1);
    let EntityKind::Mob(mob) = &store.get(rider).unwrap().kind else {
        unreachable!();
    };
    assert!(
        warden::brain(&mob.mob)
            .unwrap()
            .memories
            .has(MemoryId::TouchCooldown)
    );
}

/// Paper counts only the entities that ride nothing towards the cramming damage.
#[test]
fn passengers_do_not_count_for_the_cramming_damage() {
    let mut world = MemoryWorld::new();
    world.context().rules.max_entity_cramming = 2;
    let ids: Vec<i32> = (0..3)
        .map(|i| cow_at(&mut world, 0.5 + f64::from(i) * 0.1))
        .collect();
    let seat = cow_at(&mut world, 8.0);
    world
        .context()
        .entities
        .get_mut(ids[2])
        .unwrap()
        .base
        .vehicle = Some(seat);
    let seed = (0..1000_i64)
        .map(|s| s * 0x5DEE_CE66 + 12_345)
        .find(|s| JavaRandom::new(*s).next_int(4) == 0)
        .unwrap();
    world.context().entity_random.set_seed(seed);
    push(&mut world, ids[0]);
    assert_eq!(health(&world, ids[0]), 10.0);
}
