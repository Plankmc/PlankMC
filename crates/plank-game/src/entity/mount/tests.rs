//! BJ's mount seam tests: linking, dismounting, the passenger tick and positioning, removal,
//! the recursive codec, the chicken jockey rolls with their atomic add, and the camel husk's
//! retained draw.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::collections::BTreeMap;

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::{
    carries, controlling_passenger, dismount, dismount_player, force_dismount_player, mount,
    mount_force, mount_player, mount_player_force, on_removing, on_removing_with_players,
    passengers, position_rider, tick_passengers, vehicle,
};
use crate::entity::index::Visibility;
use crate::entity::mob::spawn::{self, SpawnGroupData, ZombieGroup};
use crate::entity::mob::species::Species;
use crate::entity::nbt::{self, Decoded};
use crate::entity::players::{PlayerChange, PlayerHit, PlayerLiving, PlayerPort};
use crate::entity::static_entity::cushion::interact;
use crate::entity::{Entity, EntityKind, EntityRef, RemovalReason};
use crate::hooks::{Decision, EntitySpawn, GameHooks, Scope, SpawnReason};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::living::damage::HurtOutcome;
use crate::loot::random::RandomSource;
use crate::world::game_event::GameEvent;
use crate::world::memory::{MemoryPlayers, MemoryWorld};
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world
        .context()
        .entities
        .set_chunk_level(ChunkPos::new(0, 0), Visibility::Ticking);
    world
}

fn entity(world: &MemoryWorld, id: i32) -> &Entity {
    world.context_ref().entities.get(id).unwrap()
}

fn jockey_flag(world: &MemoryWorld, id: i32) -> bool {
    matches!(&entity(world, id).kind, EntityKind::Mob(mob)
        if matches!(&mob.species, Species::Chicken(c) if c.jockey))
}

#[test]
fn mount_links_both_sides_and_refuses_self_loops_and_a_second_rider() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    let other = world.add_mob("minecraft:zombie", AT);
    assert!(!mount(&mut world, zombie, zombie));
    assert!(mount(&mut world, zombie, chicken));
    assert_eq!(vehicle(entity(&world, zombie)), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[zombie]);
    assert!(carries(&world, chicken, zombie));
    assert!(
        !mount(&mut world, zombie, chicken),
        "the same vehicle again"
    );
    assert!(!mount(&mut world, chicken, zombie), "a loop");
    assert!(!mount(&mut world, other, chicken), "one passenger only");
    assert!(!mount(&mut world, zombie, 9999));
}

#[test]
fn dismount_puts_the_rider_on_top_of_its_vehicle() {
    let mut world = world();
    let spider = world.add_mob("minecraft:spider", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(9.0, 64.0, 9.0));
    assert!(mount(&mut world, zombie, spider));
    assert!(dismount(&mut world, zombie));
    assert_eq!(vehicle(entity(&world, zombie)), None);
    assert!(passengers(entity(&world, spider)).is_empty());
    let top = AT.y + f64::from(0.9_f32);
    assert_eq!(entity(&world, zombie).base.pos, Vec3::new(AT.x, top, AT.z));
    assert!(!dismount(&mut world, zombie));
}

#[test]
fn the_vehicle_ticks_its_rider_once_and_positions_it() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    assert!(mount(&mut world, zombie, chicken));
    world.step(1);
    let ridden = entity(&world, chicken).base.clone();
    let rider = entity(&world, zombie).base.clone();
    assert_eq!(rider.tick_count, 1, "ticked once, by its vehicle");
    let radians = -ridden.yaw * (std::f32::consts::PI / 180.0);
    let cos = f64::from(crate::util::mth::cos(radians));
    let sin = f64::from(crate::util::mth::sin(radians));
    let (ax, az) = (f64::from(-0.1_f32) * sin, f64::from(-0.1_f32) * cos);
    let expected = Vec3::new(
        ridden.pos.x + ax,
        ridden.pos.y + f64::from(0.7_f32) - f64::from(0.7_f32),
        ridden.pos.z + az,
    );
    assert_eq!(rider.pos, expected);
}

#[test]
fn a_destroyed_vehicle_drops_its_rider() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(9.0, 65.0, 9.0));
    assert!(mount(&mut world, zombie, chicken));
    crate::entity::mob::remove_mob(&mut world, chicken, RemovalReason::Killed);
    assert_eq!(vehicle(entity(&world, zombie)), None);
    assert_eq!(entity(&world, zombie).base.pos, Vec3::new(9.0, 65.0, 9.0));
}

#[test]
fn a_destroyed_rider_leaves_its_vehicle() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, chicken));
    crate::entity::mob::remove_mob(&mut world, zombie, RemovalReason::Discarded);
    assert!(passengers(entity(&world, chicken)).is_empty());
}

#[test]
fn the_vehicle_saves_its_rider_and_loads_it_back() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, chicken));
    let store = &world.context_ref().entities;
    let lookup = |id: i32| store.get(id);
    assert!(nbt::encode_root(entity(&world, zombie), &lookup).is_none());
    let saved = nbt::encode_root(entity(&world, chicken), &lookup).unwrap();
    let riders = saved.list("Passengers").unwrap();
    assert_eq!(riders.len(), 1);
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:zombie")
    );
    let Decoded::Record(mut loaded) = nbt::decode(&saved) else {
        panic!("a chicken decodes");
    };
    let mut e = crate::util::java_random::JavaRandom::new(5);
    let records = nbt::take_passenger_records(&mut loaded, &mut e);
    assert_eq!(records.len(), 1);
    assert!(loaded.base.passengers.is_empty());
    assert_eq!(
        crate::entity::types::type_name(records[0].base.type_id),
        Some("minecraft:zombie")
    );
}

/// A baby zombie at `AT`, finalized with level seed `seed` and a forced baby group (the jockey
/// rolls run). Returns the world and the zombie record (not added).
fn baby_zombie(seed: i64, chicken_near: bool) -> (MemoryWorld, Entity, Option<i32>) {
    let mut world = world();
    let chicken = chicken_near.then(|| world.add_mob("minecraft:chicken", AT));
    world.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut zombie = spawn::create(&mut world, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut zombie, SpawnReason::Command, &mut group);
    (world, zombie, chicken)
}

/// The first level seed whose jockey rolls give `wanted` (a new chicken, or the near one).
fn seed_for(new_chicken: bool) -> i64 {
    (0..2000)
        .find(|&seed| {
            let (world, zombie, near) = baby_zombie(seed, !new_chicken);
            match (zombie.base.vehicle, near) {
                (Some(v), Some(c)) => v == c,
                (Some(v), None) => world.context_ref().entities.get(v).is_some(),
                _ => false,
            }
        })
        .expect("a seed within 2000 rolls a jockey")
}

#[test]
fn a_new_jockey_chicken_joins_first_and_carries_the_baby() {
    let seed = seed_for(true);
    let (mut world, zombie, _) = baby_zombie(seed, false);
    let chicken = zombie.base.vehicle.unwrap();
    let zombie_id = zombie.base.id;
    assert!(jockey_flag(&world, chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[zombie_id]);
    let added = spawn::add_mob(&mut world, zombie, SpawnReason::Command);
    assert_eq!(added, Some(zombie_id));
    assert!(carries(&world, chicken, zombie_id));
    assert_eq!(vehicle(entity(&world, zombie_id)), Some(chicken));
}

#[test]
fn a_baby_can_ride_a_free_chicken_nearby() {
    let seed = seed_for(false);
    let (world, zombie, near) = baby_zombie(seed, true);
    let chicken = near.unwrap();
    assert_eq!(zombie.base.vehicle, Some(chicken));
    assert!(jockey_flag(&world, chicken));
}

/// Cancels `entity.spawn` for one reason.
#[derive(Debug)]
struct CancelReason(SpawnReason);

impl GameHooks for CancelReason {
    fn active(&self) -> bool {
        true
    }

    fn entity_spawn(&self, _scope: Scope, event: &EntitySpawn) -> Decision {
        if event.reason == self.0 {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }
}

#[test]
fn a_cancelled_rider_takes_its_new_chicken_along() {
    let seed = seed_for(true);
    let (mut world, zombie, _) = baby_zombie(seed, false);
    let chicken = zombie.base.vehicle.unwrap();
    world.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Command));
    assert_eq!(
        spawn::add_mob(&mut world, zombie, SpawnReason::Command),
        None
    );
    assert!(world.context_ref().entities.get(chicken).is_none());
}

#[test]
fn a_cancelled_jockey_chicken_discards_the_rider_too() {
    let seed = seed_for(true);
    let mut world = world();
    world.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Mount));
    world.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut zombie = spawn::create(&mut world, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut zombie, SpawnReason::Command, &mut group);
    assert_eq!(zombie.base.vehicle, None);
    assert!(zombie.base.removal.is_some());
    assert_eq!(
        spawn::add_mob(&mut world, zombie, SpawnReason::Command),
        None
    );
    assert_eq!(world.context_ref().entities.iter().count(), 0);
}

#[test]
fn the_jockey_rolls_keep_their_draw_count() {
    // The jockey chicken's construction and finalize draws are the same whether it is kept
    // (M11b) or dropped (M11a): the level random after the zombie's finalize is unchanged by
    // the mount.
    let seed = seed_for(true);
    let (mut kept, zombie, _) = baby_zombie(seed, false);
    assert!(zombie.base.vehicle.is_some());
    let mut cancelled = world();
    cancelled.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Mount));
    cancelled.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut other = spawn::create(&mut cancelled, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut cancelled, &mut other, SpawnReason::Command, &mut group);
    assert_eq!(
        kept.context().random.next_long(),
        cancelled.context().random.next_long()
    );
    assert_eq!(
        kept.context().entity_random.next_long(),
        cancelled.context().entity_random.next_long()
    );
}

#[test]
fn a_natural_husk_still_draws_its_camel_husk_roll_and_spawns_no_camel() {
    // The `< 0.1` roll is drawn for a natural husk with room; this seed misses it, so nothing
    // else is created (M11c1 MR spawns the camel husk on a hit: `camel_husk_tests`).
    let husk_type = crate::entity::types::type_id("minecraft:husk").unwrap();
    let draws_after = |reason: SpawnReason| {
        let mut world = world();
        world.seed_randoms(1, 77, 2);
        let mut husk = spawn::create(&mut world, husk_type, AT);
        let mut group = SpawnGroupData {
            zombie: Some(ZombieGroup::default()),
            ..SpawnGroupData::default()
        };
        spawn::finalize_spawn(&mut world, &mut husk, reason, &mut group);
        assert_eq!(world.context_ref().entities.iter().count(), 0);
        world.context().random.clone()
    };
    let mut natural = draws_after(SpawnReason::Natural);
    let mut command = draws_after(SpawnReason::Command);
    command.next_float();
    assert_eq!(natural.next_long(), command.next_long());
}

// =============================================================================================
// Mob-controlled vehicles (M11c1 MR)
// =============================================================================================

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

/// Runs `f` in the AI context of the stored mob `id` (its AI taken out and put back).
fn with_rider_cx<R>(
    world: &mut MemoryWorld,
    id: i32,
    f: impl FnOnce(&mut crate::entity::ai::AiCx<'_, '_>) -> R,
) -> R {
    let mut ai = mob_mut(world, id).ai.take().expect("an AI");
    let result = {
        let (_, _, _, mut parts) = ai.split();
        let mut players = crate::entity::players::NoPlayers;
        let mut cx = crate::entity::mob::MobCtx {
            world: &mut *world,
            players: &mut players,
            id,
        };
        crate::entity::ai::with_cx(&mut parts, &mut cx, f)
    };
    mob_mut(world, id).ai = Some(ai);
    result
}

#[test]
fn a_mob_rider_controls_its_vehicle_unless_it_cannot_or_the_vehicle_has_no_ai() {
    let mut world = world();
    let spider = world.add_mob("minecraft:spider", AT);
    let skeleton = world.add_mob("minecraft:skeleton", AT);
    assert_eq!(super::controlling_passenger(&world, spider), None);
    assert!(mount(&mut world, skeleton, spider));
    assert_eq!(super::controlling_passenger(&world, spider), Some(skeleton));
    assert_eq!(
        crate::entity::ai::controlled_vehicle_of(&world, skeleton),
        Some(spider)
    );
    assert_eq!(
        crate::entity::ai::controlled_vehicle_of(&world, spider),
        None
    );
    // A `NoAI` rider still controls; a `NoAI` vehicle has no controller.
    mob_mut(&mut world, skeleton).mob.no_ai = true;
    assert_eq!(super::controlling_passenger(&world, spider), Some(skeleton));
    mob_mut(&mut world, spider).mob.no_ai = true;
    assert_eq!(super::controlling_passenger(&world, spider), None);
    assert_eq!(
        crate::entity::ai::controlled_vehicle_of(&world, skeleton),
        None
    );
    // `#non_controlling_rider`: a slime never controls.
    let mut world = self::world();
    let spider = world.add_mob("minecraft:spider", AT);
    let slime = world.add_mob("minecraft:slime", AT);
    assert!(mount(&mut world, slime, spider));
    assert_eq!(super::controlling_passenger(&world, spider), None);
    assert!(!super::controlled_by_mob(&world, entity(&world, spider)));
}

#[test]
fn a_rider_steers_with_its_vehicles_navigation_and_move_control() {
    let mut world = world();
    let spider = world.add_mob("minecraft:spider", AT);
    let skeleton = world.add_mob("minecraft:skeleton", AT);
    assert!(mount(&mut world, skeleton, spider));
    world.step(5);
    mob_mut(&mut world, skeleton)
        .ai
        .as_mut()
        .unwrap()
        .navigation
        .set_malus(crate::entity::ai::path::types::PathType::Water, 3.0);
    let (moved, rider_malus) = with_rider_cx(&mut world, skeleton, |cx| {
        assert_eq!(crate::entity::ai::controlled_vehicle(cx), Some(spider));
        let moved = cx.nav.move_to_pos(cx.mob, 13.5, 64.0, 8.5, 1.0);
        cx.moves.strafe(0.5, 0.0);
        assert_eq!(cx.mob.id, skeleton, "the context stays the rider's");
        (
            moved,
            cx.nav
                .malus(crate::entity::ai::path::types::PathType::Water),
        )
    });
    assert!(moved, "a path for the spider");
    assert_eq!(rider_malus, 3.0, "the rider keeps its own malus");
    let spider_ai = mob_mut(&mut world, spider).ai.as_ref().expect("given back");
    assert!(
        crate::entity::ai::Navigator::path(&spider_ai.navigation).is_some(),
        "the spider's path"
    );
    assert_eq!(
        spider_ai.moves.operation,
        crate::entity::ai::control::MoveOperation::Strafe
    );
    let skeleton_ai = mob_mut(&mut world, skeleton).ai.as_ref().unwrap();
    assert!(crate::entity::ai::Navigator::path(&skeleton_ai.navigation).is_none());
    assert_ne!(
        skeleton_ai.moves.operation,
        crate::entity::ai::control::MoveOperation::Strafe
    );
}

#[test]
fn a_controlled_vehicle_walks_where_its_rider_sends_it() {
    let mut world = world();
    let spider = world.add_mob("minecraft:spider", AT);
    let skeleton = world.add_mob("minecraft:skeleton", AT);
    assert!(mount(&mut world, skeleton, spider));
    world.step(5);
    let start = entity(&world, spider).base.pos;
    assert!(with_rider_cx(&mut world, skeleton, |cx| {
        cx.nav.move_to_pos(cx.mob, 14.5, 64.0, start.z, 1.0)
    }));
    world.step(20);
    let end = entity(&world, spider).base.pos;
    assert!(
        end.x > start.x + 1.0,
        "the spider walked: {start:?} -> {end:?}"
    );
    assert!(carries(&world, spider, skeleton));
    // Its own move goals are off while the skeleton controls it.
    let flags_off = mob_mut(&mut world, spider)
        .ai
        .as_ref()
        .unwrap()
        .goals
        .disabled;
    assert_ne!(flags_off & crate::entity::ai::goal::MOVE, 0);
}

/// The memory players plus the player side of the rider link (`vehicle`), which
/// [`MemoryPlayers`] does not track yet. Mount functions read and write it through
/// [`PlayerPort`].
struct RidingPlayers {
    inner: MemoryPlayers,
    vehicles: BTreeMap<i32, i32>,
    /// Whether `set_vehicle` writes; false simulates a failed player-data write.
    persist: bool,
    /// The riders whose client was teleported on mount, in order.
    teleported: Vec<i32>,
}

impl RidingPlayers {
    fn new(inner: MemoryPlayers) -> Self {
        Self {
            inner,
            vehicles: BTreeMap::new(),
            persist: true,
            teleported: Vec::new(),
        }
    }
}

impl PlayerPort for RidingPlayers {
    fn living(&self, player: i32) -> Option<PlayerLiving> {
        self.inner.living(player)
    }

    fn hurt(&mut self, world: &mut dyn BlockWorld, player: i32, hit: &PlayerHit) -> HurtOutcome {
        self.inner.hurt(world, player, hit)
    }

    fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
        self.inner.apply(world, player, change);
    }

    fn vehicle(&self, player: i32) -> Option<i32> {
        self.vehicles.get(&player).copied()
    }

    fn set_vehicle(&mut self, player: i32, vehicle: Option<i32>) {
        if !self.persist {
            return;
        }
        match vehicle {
            Some(vehicle) => {
                self.vehicles.insert(player, vehicle);
            }
            None => {
                self.vehicles.remove(&player);
            }
        }
    }

    fn ride_input(&self, player: i32) -> crate::entity::riding::RideInput {
        self.inner.ride_input(player)
    }

    fn set_ride_input(&mut self, player: i32, input: crate::entity::riding::RideInput) {
        self.inner.set_ride_input(player, input);
    }

    fn boarding_cooldown(&self, player: i32) -> i32 {
        self.inner.boarding_cooldown(player)
    }

    fn set_boarding_cooldown(&mut self, player: i32, ticks: i32) {
        self.inner.set_boarding_cooldown(player, ticks);
    }

    fn move_rider(&mut self, player: i32, pos: Vec3) {
        self.inner.move_rider(player, pos);
    }

    fn teleport_rider(&mut self, player: i32) {
        self.teleported.push(player);
    }
}

const PLAYER: i32 = 100;
const OTHER: i32 = 101;

/// The block world plus two real players in the port.
fn riding_world() -> (MemoryWorld, RidingPlayers) {
    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    world.add_player(PlayerFacts::standing(OTHER, AT));
    let players = RidingPlayers::new(world.memory_players().clone());
    (world, players)
}

#[test]
fn a_player_mounts_and_dismounts_both_sides() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(!mount_player(&mut world, &mut players, PLAYER, PLAYER));
    assert!(!mount_player(&mut world, &mut players, PLAYER, 9999));
    assert!(!mount_player(&mut world, &mut players, 999, chicken));
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(players.vehicle(PLAYER), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[PLAYER]);
    assert!(carries(&world, chicken, PLAYER));
    assert!(
        !mount_player(&mut world, &mut players, PLAYER, chicken),
        "the same vehicle again"
    );
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
    assert!(!dismount_player(&mut world, &mut players, PLAYER));
}

/// `Entity.canRide` for players: holding shift refuses boarding outright,
/// and a forced mount (`/ride`) skips the gate. The boarding cooldown works
/// the other way round on Paper: vanilla sets 60 ticks on every dismounted
/// passenger, but Paper's `Player.removeVehicle` clears a player's cooldown
/// again at once, so a dismounted player boards again immediately (Paper
/// wins where it differs; a stored rider keeps the 60).
#[test]
fn a_sneaking_player_does_not_board_and_paper_clears_the_cooldown() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let pig = world.add_mob("minecraft:pig", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    assert_eq!(
        players.boarding_cooldown(PLAYER),
        0,
        "Paper clears a player's boarding cooldown on dismount"
    );
    assert!(
        mount_player(&mut world, &mut players, PLAYER, pig),
        "boarded again at once"
    );
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    // The second player holds shift: `canRide` refuses before any cooldown.
    players.set_ride_input(
        OTHER,
        crate::entity::riding::RideInput {
            sneak: true,
            ..Default::default()
        },
    );
    assert!(
        !mount_player(&mut world, &mut players, OTHER, chicken),
        "a sneaking rider cannot board"
    );
    assert!(
        super::mount_player_force(&mut world, &mut players, OTHER, chicken),
        "force skips the shift check"
    );
}

#[test]
fn mounting_teleports_the_rider_client_once() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(!mount_player(&mut world, &mut players, PLAYER, 9999));
    assert!(
        players.teleported.is_empty(),
        "a refused mount sends nothing"
    );
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(players.teleported, vec![PLAYER]);
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(players.teleported, vec![PLAYER], "the same vehicle again");
}

#[test]
fn a_player_obeys_the_vehicle_capacity() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(
        !mount_player(&mut world, &mut players, OTHER, chicken),
        "a chicken has one seat"
    );
}

#[test]
fn a_player_leaves_its_old_vehicle_first() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let pig = world.add_mob("minecraft:pig", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(mount_player(&mut world, &mut players, PLAYER, pig));
    assert_eq!(players.vehicle(PLAYER), Some(pig));
    assert!(passengers(entity(&world, chicken)).is_empty());
    assert_eq!(passengers(entity(&world, pig)), &[PLAYER]);
}

#[test]
fn a_player_takes_the_first_seat_unless_a_player_has_it() {
    let (mut world, mut players) = riding_world();
    // A mob driver first: the player takes seat 0 (two riders, no legacy third seat).
    let camel = world.add_mob("minecraft:camel_husk", AT);
    let husk = world.add_mob("minecraft:husk", AT);
    assert!(mount(&mut world, husk, camel));
    assert!(mount_player(&mut world, &mut players, PLAYER, camel));
    assert_eq!(passengers(entity(&world, camel)), &[PLAYER, husk]);

    // A player first: the next player is appended, not inserted.
    let other_camel = world.add_mob("minecraft:camel_husk", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, other_camel));
    assert!(mount_player(&mut world, &mut players, OTHER, other_camel));
    assert_eq!(passengers(entity(&world, other_camel)), &[PLAYER, OTHER]);
}

#[test]
fn a_player_mount_elsewhere_leaves_mob_control_alone() {
    let (mut world, mut players) = riding_world();
    let camel = world.add_mob("minecraft:camel_husk", AT);
    let husk = world.add_mob("minecraft:husk", AT);
    assert!(mount(&mut world, husk, camel));
    assert_eq!(controlling_passenger(&world, camel), Some(husk));
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(controlling_passenger(&world, camel), Some(husk));
    assert_eq!(vehicle(entity(&world, husk)), Some(camel));
}

#[test]
fn the_passenger_tick_keeps_a_player_link() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    tick_passengers(&mut world, &mut players, chicken, true);
    assert_eq!(players.vehicle(PLAYER), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[PLAYER]);
}

#[test]
fn the_passenger_tick_drops_only_a_stale_vehicle_entry() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    // Unset: the vehicle lists the player but the port has no link.
    world
        .context()
        .entities
        .get_mut(chicken)
        .unwrap()
        .base
        .passenger_ids
        .push(PLAYER);
    tick_passengers(&mut world, &mut players, chicken, true);
    assert!(passengers(entity(&world, chicken)).is_empty());
    assert_eq!(players.vehicle(PLAYER), None);

    // Different vehicle: the player really rides the pig; the chicken entry is stale.
    let pig = world.add_mob("minecraft:pig", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, pig));
    world
        .context()
        .entities
        .get_mut(chicken)
        .unwrap()
        .base
        .passenger_ids
        .push(PLAYER);
    tick_passengers(&mut world, &mut players, chicken, true);
    assert!(passengers(entity(&world, chicken)).is_empty());
    assert_eq!(players.vehicle(PLAYER), Some(pig));
    assert_eq!(passengers(entity(&world, pig)), &[PLAYER]);
}

#[test]
fn an_unwired_port_refuses_the_mount() {
    /// The required port methods only: `vehicle`/`set_vehicle` stay at their defaults.
    struct Unwired(MemoryPlayers);

    impl PlayerPort for Unwired {
        fn living(&self, player: i32) -> Option<PlayerLiving> {
            self.0.living(player)
        }

        fn hurt(
            &mut self,
            world: &mut dyn BlockWorld,
            player: i32,
            hit: &PlayerHit,
        ) -> HurtOutcome {
            self.0.hurt(world, player, hit)
        }

        fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
            self.0.apply(world, player, change);
        }
    }

    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    // The defaults keep no player side, so the mount is refused.
    let mut players = Unwired(world.memory_players().clone());
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(passengers(entity(&world, chicken)).is_empty());
    assert_eq!(players.0.vehicle(PLAYER), None);
}

#[test]
fn a_failed_player_write_keeps_the_previous_link() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let pig = world.add_mob("minecraft:pig", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    players.persist = false;
    assert!(!mount_player(&mut world, &mut players, PLAYER, pig));
    assert_eq!(players.vehicle(PLAYER), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[PLAYER]);
    assert!(passengers(entity(&world, pig)).is_empty());
    // A failed clear keeps both sides too.
    assert!(!dismount_player(&mut world, &mut players, PLAYER));
    assert_eq!(players.vehicle(PLAYER), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[PLAYER]);
}

#[test]
fn a_dead_player_or_a_removed_vehicle_cannot_mount() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    players.inner.get_mut(PLAYER).unwrap().facts.alive = false;
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(passengers(entity(&world, chicken)).is_empty());
    players.inner.get_mut(PLAYER).unwrap().facts.alive = true;
    world
        .context()
        .entities
        .remove(chicken, RemovalReason::Discarded);
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
}

#[test]
fn removing_a_vehicle_unlinks_its_riders_without_destroy() {
    let (mut world, mut players) = riding_world();
    let camel = world.add_mob("minecraft:camel_husk", AT);
    let husk = world.add_mob("minecraft:husk", AT);
    assert!(mount(&mut world, husk, camel));
    assert!(mount_player(&mut world, &mut players, PLAYER, camel));
    on_removing_with_players(&mut world, &mut players, camel, false);
    assert_eq!(players.vehicle(PLAYER), None);
    assert_eq!(vehicle(entity(&world, husk)), None);
    assert!(passengers(entity(&world, camel)).is_empty());
}

#[test]
fn removing_a_vehicle_clears_its_player_and_mob_riders() {
    let (mut world, mut players) = riding_world();
    let camel = world.add_mob("minecraft:camel_husk", AT);
    let husk = world.add_mob("minecraft:husk", AT);
    assert!(mount(&mut world, husk, camel));
    assert!(mount_player(&mut world, &mut players, PLAYER, camel));
    on_removing_with_players(&mut world, &mut players, camel, true);
    assert_eq!(players.vehicle(PLAYER), None);
    assert_eq!(vehicle(entity(&world, husk)), None);
    assert!(passengers(entity(&world, camel)).is_empty());
}

/// Cancels one of the four mount events.
#[derive(Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "one flag per event")]
struct CancelRiding {
    enter: bool,
    mount: bool,
    exit: bool,
    dismount: bool,
}

impl GameHooks for CancelRiding {
    fn active(&self) -> bool {
        true
    }

    fn vehicle_enter(&self, _scope: Scope, _event: &crate::hooks::VehicleEnter) -> Decision {
        if self.enter {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }

    fn entity_mount(&self, _scope: Scope, _event: &crate::hooks::EntityMount) -> Decision {
        if self.mount {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }

    fn vehicle_exit(&self, _scope: Scope, event: &crate::hooks::VehicleExit) -> Decision {
        if self.exit && event.cancellable {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }

    fn entity_dismount(&self, _scope: Scope, event: &crate::hooks::EntityDismount) -> Decision {
        if self.dismount && event.cancellable {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }
}

#[test]
fn m11d_seam_riding_mount_events_cancel_the_mount() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    world.context().hooks = std::sync::Arc::new(CancelRiding {
        enter: true,
        ..CancelRiding::default()
    });
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
    world.context().hooks = std::sync::Arc::new(CancelRiding {
        mount: true,
        ..CancelRiding::default()
    });
    assert!(!mount_player(&mut world, &mut players, PLAYER, chicken));
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
}

#[test]
fn m11d_seam_riding_dismount_events_cancel_and_a_force_ignores_them() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    for cancel in [
        CancelRiding {
            exit: true,
            ..CancelRiding::default()
        },
        CancelRiding {
            dismount: true,
            ..CancelRiding::default()
        },
    ] {
        world.context().hooks = std::sync::Arc::new(cancel);
        assert!(!dismount_player(&mut world, &mut players, PLAYER));
        assert_eq!(players.vehicle(PLAYER), Some(chicken));
        assert_eq!(passengers(entity(&world, chicken)), &[PLAYER]);
    }
    // A teleport forces it: the events fire but cannot cancel.
    world.context().hooks = std::sync::Arc::new(CancelRiding {
        exit: true,
        dismount: true,
        ..CancelRiding::default()
    });
    assert!(force_dismount_player(&mut world, &mut players, PLAYER));
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
}

#[test]
fn m11d_seam_riding_a_sneaking_player_dismounts() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    players.set_ride_input(
        PLAYER,
        crate::entity::riding::RideInput {
            sneak: true,
            ..Default::default()
        },
    );
    tick_passengers(&mut world, &mut players, chicken, true);
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
}

#[test]
fn m11d_seam_riding_the_vehicle_positions_its_player_rider() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    tick_passengers(&mut world, &mut players, chicken, true);
    // The chicken's passenger point (0, 0.7, -0.1), rotated by its yaw, minus the player's own
    // vehicle attachment (0.6 up) is the player's feet.
    let ridden = entity(&world, chicken).base.clone();
    let radians = -ridden.yaw * (std::f32::consts::PI / 180.0);
    let cos = f64::from(crate::util::mth::cos(radians));
    let sin = f64::from(crate::util::mth::sin(radians));
    let z = f64::from(-0.1_f32);
    let facts = players.inner.get(PLAYER).unwrap().facts;
    assert_eq!(
        facts.feet,
        Vec3::new(
            ridden.pos.x + z * sin,
            ridden.pos.y + f64::from(0.7_f32) - 0.6,
            ridden.pos.z + z * cos,
        )
    );
}

#[test]
fn a_player_sits_at_the_passenger_attachment_of_each_mount() {
    for (kind, attach) in [
        ("minecraft:pig", 0.86875_f32),
        ("minecraft:horse", 1.44375),
        ("minecraft:llama", 1.37),
        ("minecraft:strider", 1.7),
        ("minecraft:spider", 0.765),
    ] {
        let (mut world, mut players) = riding_world();
        let vehicle = world.add_mob(kind, AT);
        assert!(
            mount_player(&mut world, &mut players, PLAYER, vehicle),
            "{kind}"
        );
        let ridden = entity(&world, vehicle).base.clone();
        let feet = players.inner.get(PLAYER).unwrap().facts.feet;
        let z: f32 = if kind == "minecraft:llama" { -0.3 } else { 0.0 };
        let radians = -ridden.yaw * (std::f32::consts::PI / 180.0);
        let expected_y = ridden.pos.y + f64::from(attach) - 0.6;
        assert!((feet.y - expected_y).abs() < 1.0e-6, "{kind}: {feet:?}");
        let expected_z = ridden.pos.z + f64::from(crate::util::mth::cos(radians)) * f64::from(z);
        assert!((feet.z - expected_z).abs() < 1.0e-6, "{kind}: {feet:?}");
    }
}

#[test]
fn m11d_seam_riding_a_dismount_places_the_player_by_the_animal_offsets() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    // Yaw 0 faces south: the first offset is the right side, west, one block.
    let facts = players.inner.get(PLAYER).unwrap().facts;
    assert_eq!(facts.feet, Vec3::new(7.5, 64.0, 8.5));
}

#[test]
fn m11d_seam_riding_a_removed_vehicle_dismounts_through_the_free_position_search() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    // The mount seated the rider on the chicken; the search starts from the rider's spot.
    players.move_rider(PLAYER, AT);
    // A bottom slab under the preferred centre: the lowest half of the box is blocked,
    // so the exact search lifts the rider to the slab's top.
    let slab = plank_data::blocks::default_state("minecraft:oak_slab").unwrap();
    world.put(plank_types::BlockPos::new(8, 64, 8), slab);
    // Mark the vehicle removed without leaving the store (the fallback path).
    world
        .context()
        .entities
        .get_mut(chicken)
        .unwrap()
        .base
        .removal = Some(RemovalReason::Discarded);
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let feet = players.inner.get(PLAYER).unwrap().facts.feet;
    assert_eq!(feet.x, AT.x);
    assert_eq!(feet.z, AT.z);
    assert_eq!(feet.y, 64.5, "on top of the slab: {feet:?}");
}

#[test]
fn m11d_seam_riding_a_vehicle_in_a_portal_dismounts_through_the_fallback() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    // The mount seated the rider on the chicken; the search starts from the rider's spot.
    players.move_rider(PLAYER, AT);
    let portal = plank_data::blocks::default_state("minecraft:nether_portal").unwrap();
    world.put(plank_types::BlockPos::new(8, 64, 8), portal);
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    // The free search finds the rider's own (free) position.
    assert_eq!(players.inner.get(PLAYER).unwrap().facts.feet, AT);
}

#[test]
fn a_dismount_clears_a_link_whose_vehicle_is_gone() {
    let (mut world, mut players) = riding_world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
    // A removal that bypassed the player-aware path leaves the player side stale.
    world
        .context()
        .entities
        .remove(chicken, RemovalReason::Discarded);
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    assert_eq!(players.vehicle(PLAYER), None);
}

/// A vehicle's scale scales its passenger attachment point (`getDimensions` scales the
/// attachments by `getScale`): a zombie on a twice-sized pig sits at twice the pig's
/// passenger height, less the zombie's own vehicle attachment.
#[test]
fn a_scaled_vehicle_seats_its_rider_at_the_scaled_point() {
    let mut world = world();
    let pig = world.add_mob("minecraft:pig", AT);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(pig).unwrap().kind {
        mob.living.attributes.set_base("minecraft:scale", 2.0);
    }
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    assert!(mount(&mut world, zombie, pig));
    world.step(1);
    let ridden = entity(&world, pig).base.clone();
    let rider = entity(&world, zombie).base.clone();
    assert_eq!(
        rider.pos,
        Vec3::new(
            ridden.pos.x,
            ridden.pos.y + f64::from(0.86875_f32) * 2.0 - f64::from(0.7_f32),
            ridden.pos.z
        )
    );
}

/// A baby vehicle's passenger point is its baby dimensions' table, not the adult table:
/// a zombie on a baby pig sits at the piglet's 0.5 point (below the piglet's feet once
/// the zombie's own vehicle point comes off), and a chicken on a baby zombie at the
/// baby zombie's fallback point, its baby box top.
#[test]
fn baby_vehicles_seat_riders_at_their_baby_points() {
    let mut world = world();
    let piglet = world.add_mob("minecraft:pig", AT);
    crate::entity::mob::breeding::set_age_of(
        world.context().entities.get_mut(piglet).unwrap(),
        -24000,
    );
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    assert!(mount(&mut world, zombie, piglet));
    world.step(1);
    let ridden = entity(&world, piglet).base.clone();
    let rider = entity(&world, zombie).base.clone();
    assert_eq!(
        rider.pos,
        Vec3::new(
            ridden.pos.x,
            ridden.pos.y + f64::from(0.5_f32) - f64::from(0.7_f32),
            ridden.pos.z
        )
    );

    let baby_zombie = world.add_mob("minecraft:zombie", Vec3::new(3.5, 64.0, 3.5));
    crate::entity::mob::kinds::zombie::set_baby(
        world.context().entities.get_mut(baby_zombie).unwrap(),
        true,
    );
    let chicken = world.add_mob("minecraft:chicken", Vec3::new(4.5, 64.0, 4.5));
    assert!(mount(&mut world, chicken, baby_zombie));
    world.step(1);
    let ridden = entity(&world, baby_zombie).base.clone();
    let rider = entity(&world, chicken).base.clone();
    assert_eq!(
        rider.pos,
        Vec3::new(
            ridden.pos.x,
            ridden.pos.y + f64::from(0.98_f32),
            ridden.pos.z
        )
    );
}

/// `getRootVehicle` has no step bound: a stack 65 vehicles deep still walks to the top, and
/// the loop that would end the walk cannot be mounted (the passenger is already in the
/// vehicle's chain).
#[test]
fn root_vehicle_walks_a_long_chain_to_the_top() {
    let mut world = world();
    let chain: Vec<i32> = (0..66)
        .map(|_| world.add_mob("minecraft:pig", AT))
        .collect();
    for pair in chain.windows(2) {
        assert!(
            mount(&mut world, pair[0], pair[1]),
            "mount {} on {}",
            pair[0],
            pair[1]
        );
    }
    let players = MemoryPlayers::new();
    assert_eq!(super::root_vehicle(&world, &players, chain[0]), chain[65]);
    assert!(
        !mount(&mut world, chain[65], chain[0]),
        "a vehicle loop is refused"
    );
}

/// Every passenger is ticked, whatever it rides: a mob on an armor stand has its fall
/// distance reset.
#[test]
fn a_passenger_of_an_armor_stand_is_ticked() {
    let mut world = crate::world::memory::MemoryWorld::new();
    let (min_y, height) = (world.min_y(), world.height());
    world.context().entities.set_height(min_y, height);
    let type_id = crate::entity::types::type_id("minecraft:armor_stand").unwrap();
    let info = crate::entity::types::info(type_id).unwrap();
    let stand = world.context().entity_ids.next();
    let base = crate::entity::EntityBase::new(
        stand,
        0x7100,
        type_id,
        Vec3::new(0.5, 64.0, 0.5),
        info.width,
        info.height,
    );
    let raw = plank_nbt::Compound::new().with("id", "minecraft:armor_stand");
    crate::entity::add_fresh_entity(
        &mut world,
        crate::entity::Entity {
            base,
            kind: crate::entity::EntityKind::Static(crate::entity::static_entity::StaticEntity {
                raw,
            }),
        },
    );
    let cow = world.add_mob("minecraft:cow", Vec3::new(0.5, 64.0, 0.5));
    assert!(mount_force(&mut world, cow, stand));
    world
        .context()
        .entities
        .get_mut(cow)
        .unwrap()
        .base
        .fall_distance = 5.0;
    let mut players = std::mem::take(world.memory_players_mut());
    crate::entity::tick_entities(&mut world, &mut players);
    *world.memory_players_mut() = players;
    let base = &world.context_ref().entities.get(cow).unwrap().base;
    assert_eq!(base.fall_distance, 0.0);
}

/// A cushion record at [`AT`].
fn cushion(world: &mut MemoryWorld, silent: bool) -> i32 {
    world.listen(BlockPos::new(8, 64, 8), 16);
    let pos = [AT.x, AT.y, AT.z];
    let raw = plank_nbt::Compound::new()
        .with("id", "minecraft:cushion")
        .with(
            "Pos",
            plank_nbt::Tag::List(pos.map(plank_nbt::Tag::Double).to_vec()),
        )
        .with("Silent", silent);
    crate::entity::static_entity::place::spawn(world, raw).unwrap()
}

/// How many times the sound `name` is queued since the last take.
fn heard(world: &MemoryWorld, name: &str) -> usize {
    let wanted = crate::blocks::sign::sound_id(name).unwrap();
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|event| {
            matches!(event, crate::entity::events::EntityEvent::Sound { sound, .. }
                if *sound == wanted)
        })
        .count()
}

/// The captured posts of `event` made by the player, as their origins.
fn posted(world: &MemoryWorld, event: GameEvent) -> Vec<Vec3> {
    world
        .game_events()
        .iter()
        .filter(|post| {
            post.event == event && post.context.source == Some(EntityRef::Player(PLAYER))
        })
        .map(|post| post.origin)
        .collect()
}

fn sneaking(players: &mut RidingPlayers, player: i32) {
    players.set_ride_input(
        player,
        crate::entity::riding::RideInput {
            sneak: true,
            ..Default::default()
        },
    );
}

#[test]
fn a_player_sits_on_a_cushion_and_sneaks_off() {
    let (mut world, mut players) = riding_world();
    let cushion = cushion(&mut world, false);
    let _ = world.context().events.entities.take();
    assert_eq!(
        interact(&mut world, &mut players, cushion, PLAYER, true),
        InteractionResult::Pass,
        "a sneaking click"
    );
    assert_eq!(players.vehicle(PLAYER), None);
    assert_eq!(
        interact(&mut world, &mut players, cushion, PLAYER, false),
        InteractionResult::Success(SwingSource::Server)
    );
    assert_eq!(players.vehicle(PLAYER), Some(cushion));
    assert_eq!(passengers(entity(&world, cushion)), &[PLAYER]);
    assert_eq!(heard(&world, "minecraft:entity.cushion.sit"), 1);
    assert_eq!(posted(&world, GameEvent::ENTITY_MOUNT), [AT]);
    let seat = Vec3::new(AT.x, AT.y + 0.25 - f64::from(0.6_f32), AT.z);
    let feet = players.living(PLAYER).unwrap().feet;
    assert!((feet.y - seat.y).abs() < 1.0e-6, "{feet:?}");
    assert_eq!(
        interact(&mut world, &mut players, cushion, OTHER, false),
        InteractionResult::Pass,
        "one seat"
    );

    tick_passengers(&mut world, &mut players, cushion, true);
    assert_eq!(players.vehicle(PLAYER), Some(cushion), "still seated");
    sneaking(&mut players, PLAYER);
    tick_passengers(&mut world, &mut players, cushion, true);
    assert_eq!(players.vehicle(PLAYER), None);
    assert!(passengers(entity(&world, cushion)).is_empty());
    assert_eq!(heard(&world, "minecraft:entity.cushion.get_up"), 1);
    assert_eq!(posted(&world, GameEvent::ENTITY_DISMOUNT), [AT]);
}

#[test]
fn a_boarding_cooldown_consumes_the_click_on_a_cushion() {
    let (mut world, mut players) = riding_world();
    let cushion = cushion(&mut world, false);
    let _ = world.context().events.entities.take();
    players.set_boarding_cooldown(PLAYER, 5);
    assert_eq!(
        interact(&mut world, &mut players, cushion, PLAYER, false),
        InteractionResult::Consume
    );
    assert_eq!(players.vehicle(PLAYER), None);
    assert_eq!(heard(&world, "minecraft:entity.cushion.sit"), 0);
}

#[test]
fn breaking_a_cushion_ejects_its_rider_without_the_get_up_sound() {
    let (mut world, mut players) = riding_world();
    let cushion = cushion(&mut world, false);
    assert_eq!(
        interact(&mut world, &mut players, cushion, PLAYER, false),
        InteractionResult::Success(SwingSource::Server)
    );
    let _ = world.context().events.entities.take();
    let hit = crate::living::damage::DamageSource::of("minecraft:generic");
    assert!(crate::entity::static_entity::hurt(
        &mut world, cushion, &hit
    ));
    let releases: Vec<_> = world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::RiderRelease(release) => Some(release.clone()),
            _ => None,
        })
        .collect();
    let [release] = releases.as_slice() else {
        panic!("one release: {releases:?}")
    };
    super::release_player(&mut world, &mut players, release);
    assert_eq!(players.vehicle(PLAYER), None);
    assert_eq!(heard(&world, "minecraft:entity.cushion.get_up"), 0);
    assert_eq!(posted(&world, GameEvent::ENTITY_DISMOUNT), [AT]);
}

#[test]
fn a_passenger_that_leaves_a_cushion_makes_it_sound_unless_silent() {
    for silent in [false, true] {
        let (mut world, mut players) = riding_world();
        let seat = cushion(&mut world, silent);
        let get_up = "minecraft:entity.cushion.get_up";
        // A mob that is removed.
        let cow = world.add_mob("minecraft:cow", AT);
        assert!(mount_force(&mut world, cow, seat));
        let _ = world.context().events.entities.take();
        crate::entity::mob::remove_mob(&mut world, cow, RemovalReason::Discarded);
        assert_eq!(heard(&world, get_up), usize::from(!silent), "removed");
        // A mob that gets off.
        let pig = world.add_mob("minecraft:pig", AT);
        assert!(mount_force(&mut world, pig, seat));
        let _ = world.context().events.entities.take();
        assert!(dismount(&mut world, pig));
        assert_eq!(heard(&world, get_up), usize::from(!silent), "dismounted");
        // A player that takes another seat.
        let chicken = world.add_mob("minecraft:chicken", AT);
        assert!(mount_player(&mut world, &mut players, PLAYER, seat));
        let _ = world.context().events.entities.take();
        assert!(mount_player(&mut world, &mut players, PLAYER, chicken));
        assert_eq!(heard(&world, get_up), usize::from(!silent), "moved");
        assert!(!posted(&world, GameEvent::ENTITY_DISMOUNT).is_empty());
    }
}

/// `AbstractMinecart.getDismountLocationForPassenger`: beside the rails, not on the cart. Yaw 0
/// drives west, so the first offset is one block to the north.
#[test]
fn a_player_leaving_a_minecart_stands_beside_it() {
    let (mut world, mut players) = riding_world();
    let cart = rideable_minecart(&mut world);
    assert!(mount_player(&mut world, &mut players, PLAYER, cart));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let feet = players.inner.get(PLAYER).unwrap().facts.feet;
    assert_eq!(feet, Vec3::new(8.5, 64.0, 7.5));
}

/// The same place for a mob passenger (`LivingEntity.dismountVehicle`).
#[test]
fn a_mob_leaving_a_minecart_stands_beside_it() {
    let mut world = world();
    let cart = rideable_minecart(&mut world);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, cart));
    assert!(dismount(&mut world, zombie));
    assert_eq!(entity(&world, zombie).base.pos, Vec3::new(8.5, 64.0, 7.5));
}

/// `AbstractHorse.getDismountLocationForPassenger`: at the side of the main arm, as far from the
/// horse as both widths need, not at the centre of the next block.
#[test]
fn a_player_leaving_a_horse_stands_at_its_side() {
    let (mut world, mut players) = riding_world();
    let horse = world.add_mob("minecraft:horse", AT);
    face_south(&mut world, horse);
    assert!(mount_player(&mut world, &mut players, PLAYER, horse));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let feet = players.inner.get(PLAYER).unwrap().facts.feet;
    // (1.3964844 + 0.6 + 1.0E-5) / 2 to the side.
    assert!((feet.x - 7.501_753).abs() < 0.000_01, "{feet:?}");
    assert!((feet.z - 8.5).abs() < 0.001, "{feet:?}");
    assert_eq!(feet.y, 64.0);
}

/// `Strider.getDismountLocationForPassenger` skips every spot in lava: with lava all round, the
/// player stays on top of the strider.
#[test]
fn a_player_leaving_a_strider_is_not_put_into_lava() {
    let (mut world, mut players) = riding_world();
    let lava = plank_data::blocks::default_state("minecraft:lava").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 64, z), lava);
        }
    }
    let strider = world.add_mob("minecraft:strider", AT);
    assert!(mount_player(&mut world, &mut players, PLAYER, strider));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let feet = players.inner.get(PLAYER).unwrap().facts.feet;
    let top = entity(&world, strider).base.bounding_box()[4];
    assert_eq!(feet, Vec3::new(AT.x, top, AT.z));
}

fn rideable_minecart(world: &mut MemoryWorld) -> i32 {
    use crate::entity::vehicle::{minecart::spawn, record::MinecartKind};
    spawn(world, MinecartKind::Rideable, AT, Vec3::ZERO).unwrap()
}

/// Puts `name`'s default state at `pos`.
fn set(world: &mut MemoryWorld, x: i32, y: i32, z: i32, name: &str) {
    let state = plank_data::blocks::default_state(name).unwrap();
    world.put(BlockPos::new(x, y, z), state);
}

/// Where a player ends after leaving a `vehicle` summoned at [`AT`] in the prepared world.
fn player_leaves(vehicle: &str, prepare: impl FnOnce(&mut MemoryWorld)) -> (Vec3, f64) {
    let (mut world, mut players) = riding_world();
    prepare(&mut world);
    let id = match vehicle {
        "minecraft:minecart" => rideable_minecart(&mut world),
        _ => world.add_mob(vehicle, AT),
    };
    face_south(&mut world, id);
    assert!(mount_player_force(&mut world, &mut players, PLAYER, id));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let feet = players.inner.get(PLAYER).unwrap().facts.feet;
    (feet, entity(&world, id).base.bounding_box()[4])
}

fn assert_at(feet: Vec3, x: f64, y: f64, z: f64) {
    assert!(
        (feet.x - x).abs() < 0.000_01
            && (feet.y - y).abs() < 0.000_01
            && (feet.z - z).abs() < 0.000_01,
        "{feet:?}, expected ({x}, {y}, {z})"
    );
}

/// The horse family shares one rule: half of both widths to the side of the main arm.
#[test]
fn a_player_leaves_every_horse_at_its_side() {
    for (vehicle, width) in [
        ("minecraft:donkey", 1.396_484_4_f32),
        ("minecraft:mule", 1.396_484_4),
        ("minecraft:skeleton_horse", 1.396_484_4),
        ("minecraft:zombie_horse", 1.396_484_4),
        ("minecraft:camel", 1.7),
        ("minecraft:camel_husk", 1.7),
        ("minecraft:llama", 0.9),
        ("minecraft:trader_llama", 0.9),
    ] {
        let (feet, _) = player_leaves(vehicle, |_| {});
        let side = (f64::from(width) + f64::from(0.6_f32) + f64::from(1.0e-5_f32)) / 2.0;
        assert!(
            (feet.x - (AT.x - side)).abs() < 0.000_01,
            "{vehicle} {feet:?}"
        );
        assert_at(feet, feet.x, 64.0, AT.z);
    }
}

#[test]
fn a_horse_takes_the_other_side_and_then_its_own_place() {
    let wall = |world: &mut MemoryWorld, x: i32| {
        for y in 64..68 {
            for z in 6..11 {
                set(world, x, y, z, "minecraft:stone");
            }
        }
    };
    let (feet, _) = player_leaves("minecraft:horse", |world| wall(world, 7));
    assert_at(feet, 9.498_247, 64.0, 8.5);
    let (feet, _) = player_leaves("minecraft:horse", |world| {
        wall(world, 7);
        wall(world, 9);
    });
    assert_at(feet, AT.x, AT.y, AT.z);
}

#[test]
fn a_strider_takes_the_one_spot_out_of_the_lava() {
    let (feet, _) = player_leaves("minecraft:strider", |world| {
        for x in 0..16 {
            for z in 0..16 {
                set(world, x, 64, z, "minecraft:lava");
            }
        }
        set(world, 9, 64, 9, "minecraft:air");
    });
    assert_at(feet, 9.5, 64.0, 9.5);
}

/// Out of a pool one block deep: onto the rim, also with room to crouch only.
#[test]
fn a_strider_sets_its_rider_on_the_rim_of_a_pool() {
    for ceiling in [false, true] {
        let (feet, _) = player_leaves("minecraft:strider", |world| {
            for x in 0..16 {
                for z in 0..16 {
                    set(world, x, 64, z, "minecraft:stone");
                    if ceiling {
                        // A top slab two blocks up: 1.5 blocks of room.
                        let slab = plank_data::blocks::block("minecraft:stone_slab")
                            .and_then(|block| block.state_with(&[("type", "top")]))
                            .unwrap();
                        world.put(BlockPos::new(x, 66, z), slab);
                    }
                }
            }
            set(world, 8, 64, 8, "minecraft:lava");
        });
        assert_at(feet, 8.5, 65.0, 9.5);
    }
}

/// Stone on both sides of the rail: the first free place is behind the cart. With less than
/// standing room the rider crouches or lies there.
#[test]
fn a_cart_in_a_tunnel_sets_its_rider_behind_it() {
    for ceiling in [None, Some("top"), Some("full")] {
        let (feet, _) = player_leaves("minecraft:minecart", |world| {
            for x in 0..16 {
                for y in 64..66 {
                    set(world, x, y, 7, "minecraft:stone");
                    set(world, x, y, 9, "minecraft:stone");
                }
                match ceiling {
                    Some("top") => {
                        let slab = plank_data::blocks::block("minecraft:stone_slab")
                            .and_then(|block| block.state_with(&[("type", "top")]))
                            .unwrap();
                        world.put(BlockPos::new(x, 65, 8), slab);
                    }
                    Some(_) => set(world, x, 65, 8, "minecraft:stone"),
                    None => {}
                }
            }
        });
        assert_at(feet, 9.5, 64.0, 8.5);
    }
}

/// A mob passenger takes the vehicle's own place as a player does.
#[test]
fn a_mob_leaves_a_horse_and_a_strider_as_their_rules_say() {
    let mut world = world();
    let horse = world.add_mob("minecraft:horse", AT);
    face_south(&mut world, horse);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount_force(&mut world, zombie, horse));
    assert!(dismount(&mut world, zombie));
    assert_at(entity(&world, zombie).base.pos, 7.501_753, 64.0, 8.5);

    for x in 0..16 {
        for z in 0..16 {
            set(&mut world, x, 64, z, "minecraft:lava");
        }
    }
    let strider = world.add_mob("minecraft:strider", AT);
    assert!(mount_force(&mut world, zombie, strider));
    assert!(dismount(&mut world, zombie));
    let top = entity(&world, strider).base.bounding_box()[4];
    assert_at(entity(&world, zombie).base.pos, AT.x, top, AT.z);
}

/// `LivingEntity.dismountVehicle` of a vehicle that is removed: a mob too searches a free place
/// around itself.
#[test]
fn a_mob_whose_vehicle_is_removed_leaves_the_block_it_is_in() {
    let mut world = world();
    // The cart stands close to a wall: its rider's box reaches 0.1 into it.
    let at = Vec3::new(8.2, 64.0, 8.5);
    let cart = {
        use crate::entity::vehicle::{minecart::spawn, record::MinecartKind};
        spawn(&mut world, MinecartKind::Rideable, at, Vec3::ZERO).unwrap()
    };
    let zombie = world.add_mob("minecraft:zombie", at);
    assert!(mount(&mut world, zombie, cart));
    position_rider(&mut world, cart, zombie);
    for y in 64..68 {
        set(&mut world, 7, y, 8, "minecraft:stone");
    }
    on_removing(&mut world, cart, true);
    let feet = entity(&world, zombie).base.pos;
    assert!((feet.x - 8.3).abs() < 0.000_01, "{feet:?}");
}

/// An animal's rule holds for a mob passenger too: beside the chicken, not on top of it.
#[test]
fn a_mob_leaving_a_chicken_stands_beside_it() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    face_south(&mut world, chicken);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, chicken));
    assert!(dismount(&mut world, zombie));
    assert_at(entity(&world, zombie).base.pos, 7.5, 64.0, 8.5);
}

fn face_south(world: &mut MemoryWorld, id: i32) {
    world.context().entities.get_mut(id).unwrap().base.yaw = 0.0;
}

#[test]
fn boats_and_happy_ghasts_set_their_riders_down_as_before() {
    let (mut world, mut players) = riding_world();
    let ghast = world.add_mob("minecraft:happy_ghast", AT);
    assert!(mount_player_force(&mut world, &mut players, PLAYER, ghast));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let top = entity(&world, ghast).base.bounding_box()[4];
    assert_at(
        players.inner.get(PLAYER).unwrap().facts.feet,
        AT.x,
        top,
        AT.z,
    );
    let boat = crate::entity::vehicle::VehicleKind::Boat {
        wood: crate::entity::vehicle::record::BoatWood::Oak,
        chest: false,
    }
    .spawn(&mut world, AT, 0.0)
    .unwrap();
    assert!(mount_player_force(&mut world, &mut players, PLAYER, boat));
    assert!(dismount_player(&mut world, &mut players, PLAYER));
    let side = (f64::from(1.375_f32 * std::f32::consts::SQRT_2)
        + f64::from(0.6_f32)
        + f64::from(1.0e-5_f32))
        / 2.0;
    assert_at(
        players.inner.get(PLAYER).unwrap().facts.feet,
        AT.x,
        64.0,
        AT.z + side,
    );
}

/// A cart that throws its player out (an activator rail) stays in the level: its own rule
/// places the rider, also when the release runs later.
#[test]
fn a_cart_that_throws_its_player_out_sets_it_beside_the_rails() {
    let (mut world, mut players) = riding_world();
    let cart = rideable_minecart(&mut world);
    assert!(mount_player(&mut world, &mut players, PLAYER, cart));
    super::eject_player_rider(&mut world, cart, PLAYER);
    let releases: Vec<_> = world
        .context()
        .events
        .entities
        .take()
        .into_iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::RiderRelease(release) => Some(release),
            _ => None,
        })
        .collect();
    assert_eq!(releases.len(), 1);
    super::release_player(&mut world, &mut players, &releases[0]);
    assert_eq!(players.vehicle(PLAYER), None);
    assert_at(
        players.inner.get(PLAYER).unwrap().facts.feet,
        8.5,
        64.0,
        7.5,
    );
}
