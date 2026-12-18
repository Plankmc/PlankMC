//! The riding core's focused tests (`m11d_seam_riding_*`): the per-player input storage, the
//! controlling-passenger rule, the rider input read-back, the neutral kind hooks and the
//! ridden travel steering.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemId, ItemStack};
use plank_types::Vec3;

use super::{
    RiddenDrive, RideInput, controlling_player, on_player_input, ridden_drive, rider_input_of,
};
use crate::entity::mob::kinds;
use crate::entity::mount::{controlling_passenger, mount, mount_player};
use crate::entity::players::{PlayerChange, PlayerHit, PlayerLiving, PlayerPort};
use crate::entity::{Entity, EntityKind};
use crate::living::damage::HurtOutcome;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);
const PLAYER: i32 = 100;
const OTHER: i32 = 101;

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    world
}

fn entity(world: &MemoryWorld, id: i32) -> &Entity {
    world.context_ref().entities.get(id).unwrap()
}

fn mob(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &entity(world, id).kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

/// The steering item of `type_name`, held by [`PLAYER`] in the main hand.
fn steering_item(type_name: &str) -> Option<ItemId> {
    match type_name {
        "minecraft:pig" => Some(item("minecraft:carrot_on_a_stick")),
        "minecraft:strider" => Some(item("minecraft:warped_fungus_on_a_stick")),
        _ => None,
    }
}

/// A player's facts with `hands` in the main and off hands.
fn rider_facts(id: i32, hands: [ItemId; 2]) -> PlayerFacts {
    PlayerFacts {
        team: None,
        hands,
        ..PlayerFacts::standing(id, AT)
    }
}

/// The world with two real players and a mob ridden by [`PLAYER`]. A pig or a strider is
/// saddled and [`PLAYER`] holds its steering item (the controlling-passenger gate).
fn ridden_world(type_name: &str) -> (MemoryWorld, i32) {
    let mut world = world();
    let steering = steering_item(type_name);
    let hands = [steering.unwrap_or(ItemId::AIR), ItemId::AIR];
    world.add_player(rider_facts(PLAYER, hands));
    world.add_player(PlayerFacts::standing(OTHER, AT));
    let vehicle = world.add_mob(type_name, AT);
    if steering.is_some() {
        mob_mut(&mut world, vehicle).mob.equipment.set(
            EquipmentSlot::Saddle,
            ItemStack::of(item("minecraft:saddle"), 1),
        );
    }
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, vehicle));
    *world.memory_players_mut() = players;
    // No AI: the travel is then driven only by the rider input (a deterministic move).
    mob_mut(&mut world, vehicle).ai = None;
    (world, vehicle)
}

fn input(forward: bool, left: bool) -> RideInput {
    RideInput {
        forward,
        left,
        jump: true,
        sneak: false,
        sprint: false,
        backward: false,
        right: false,
        rider_pitch: 0.0,
    }
}

#[test]
fn m11d_seam_riding_player_input_is_stored_per_player() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    world.add_player(PlayerFacts::standing(OTHER, AT));
    let players = world.memory_players_mut();
    assert_eq!(players.ride_input(PLAYER), RideInput::default());
    on_player_input(players, PLAYER, input(true, false));
    on_player_input(players, OTHER, input(false, true));
    assert_eq!(players.ride_input(PLAYER), input(true, false));
    assert_eq!(players.ride_input(OTHER), input(false, true));
    // An unknown player is ignored.
    on_player_input(players, 999, input(true, true));
    assert_eq!(players.ride_input(999), RideInput::default());
}

#[test]
fn m11d_seam_riding_ride_input_maps_to_vanilla_strafe_and_forward() {
    let both = RideInput {
        forward: true,
        backward: true,
        left: true,
        right: true,
        ..RideInput::default()
    };
    assert_eq!(both.xxa(), 0.0);
    assert_eq!(both.zza(), 0.0);
    assert_eq!(input(true, false).zza(), 1.0);
    assert_eq!(input(false, true).xxa(), -1.0);
    let right = RideInput {
        right: true,
        ..RideInput::default()
    };
    assert_eq!(right.xxa(), 1.0);
}

#[test]
fn m11d_seam_riding_controlling_player_is_the_first_player_passenger() {
    let (mut world, pig) = ridden_world("minecraft:pig");
    assert_eq!(
        controlling_player(&world, world.memory_players(), pig),
        Some(PLAYER)
    );
    // Not a passenger: no controller.
    let other = world.add_mob("minecraft:pig", AT);
    assert_eq!(
        controlling_player(&world, world.memory_players(), other),
        None
    );
}

/// The player branch of `getControllingPassenger` comes before the `NoAI` test of `Mob`:
/// a saddled pig with its steering item answers the player even when `NoAI`, and without
/// the saddle the same pig has no player controller.
#[test]
fn m11d_seam_riding_no_ai_does_not_stop_the_player_controller() {
    let (mut world, pig) = ridden_world("minecraft:pig");
    mob_mut(&mut world, pig).mob.no_ai = true;
    assert_eq!(
        controlling_player(&world, world.memory_players(), pig),
        Some(PLAYER)
    );
    world
        .memory_players_mut()
        .set_ride_input(PLAYER, input(true, false));
    assert_eq!(
        rider_input_of(&world, world.memory_players(), pig),
        input(true, false)
    );
    // Without the saddle the same pig has no player controller.
    mob_mut(&mut world, pig)
        .mob
        .equipment
        .set(EquipmentSlot::Saddle, ItemStack::EMPTY);
    assert_eq!(
        controlling_player(&world, world.memory_players(), pig),
        None
    );
    assert_eq!(
        rider_input_of(&world, world.memory_players(), pig),
        RideInput::default()
    );
}

/// `NoAI` is `Mob`'s own method: a kind override (the saddled pig with its steering item)
/// answers the player first, while a kind without one falls back to `Mob`, which refuses a
/// `NoAI` mob and never answers a player.
#[test]
fn m11d_seam_riding_no_ai_does_not_hide_a_kind_override() {
    let (mut world, pig) = ridden_world("minecraft:pig");
    mob_mut(&mut world, pig).mob.no_ai = true;
    assert_eq!(
        controlling_player(&world, world.memory_players(), pig),
        Some(PLAYER)
    );
    // A wolf has no player override: the Mob fallback answers no controller either way.
    let wolf = world.add_mob("minecraft:wolf", AT);
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, wolf));
    *world.memory_players_mut() = players;
    assert_eq!(
        controlling_player(&world, world.memory_players(), wolf),
        None
    );
    mob_mut(&mut world, wolf).mob.no_ai = true;
    assert_eq!(
        controlling_player(&world, world.memory_players(), wolf),
        None
    );
    assert_eq!(
        rider_input_of(&world, world.memory_players(), wolf),
        RideInput::default()
    );
}

/// The horse's player override needs a saddle: an unsaddled horse with a player passenger is
/// not controlled (the rider's input does not drive it), a saddled one is.
#[test]
fn m11d_seam_riding_horse_player_control_needs_a_saddle() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let horse = world.add_mob("minecraft:horse", AT);
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, horse));
    *world.memory_players_mut() = players;
    assert_eq!(
        controlling_player(&world, world.memory_players(), horse),
        None
    );
    assert_eq!(
        ridden_drive(&world, world.memory_players(), horse),
        None,
        "the horse keeps its own AI"
    );
    mob_mut(&mut world, horse).mob.equipment.set(
        EquipmentSlot::Saddle,
        ItemStack::of(item("minecraft:saddle"), 1),
    );
    assert_eq!(
        controlling_player(&world, world.memory_players(), horse),
        Some(PLAYER)
    );
    assert!(ridden_drive(&world, world.memory_players(), horse).is_some());
    // A zombie has no override: a player on it is no controller.
    let zombie = world.add_mob("minecraft:zombie", AT);
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, zombie));
    *world.memory_players_mut() = players;
    assert_eq!(
        controlling_player(&world, world.memory_players(), zombie),
        None
    );
}

#[test]
fn m11d_seam_riding_mob_rider_keeps_the_m11c1_mob_controller() {
    let mut world = world();
    let spider = world.add_mob("minecraft:spider", AT);
    let skeleton = world.add_mob("minecraft:skeleton", AT);
    assert!(mount(&mut world, skeleton, spider));
    // The mob rule is unchanged and no player controls it.
    assert_eq!(controlling_passenger(&world, spider), Some(skeleton));
    assert_eq!(
        controlling_player(&world, world.memory_players(), spider),
        None
    );
    assert_eq!(
        rider_input_of(&world, world.memory_players(), spider),
        RideInput::default()
    );
}

#[test]
fn m11d_seam_riding_rider_input_reads_the_controller() {
    let (mut world, pig) = ridden_world("minecraft:pig");
    world
        .memory_players_mut()
        .set_ride_input(PLAYER, input(true, true));
    assert_eq!(
        rider_input_of(&world, world.memory_players(), pig),
        input(true, true)
    );
    // Sneak is part of the stored input.
    let sneak = RideInput {
        sneak: true,
        ..RideInput::default()
    };
    world.memory_players_mut().set_ride_input(PLAYER, sneak);
    assert!(rider_input_of(&world, world.memory_players(), pig).sneak);
}

#[test]
fn m11d_seam_riding_neutral_kind_hooks_do_nothing() {
    // A cow has no riding package: its kind hooks are the neutral defaults.
    let (world, cow) = ridden_world("minecraft:cow");
    let cow_record = mob(&world, cow);
    let given = input(true, true);
    // The default ridden input is the rider's own strafe and forward.
    assert_eq!(
        kinds::ridden_input(cow_record, given, 0),
        Vec3::new(-1.0, 0.0, 1.0)
    );
    assert_eq!(kinds::ridden_speed(cow_record, false), 0.0);
    assert!(!kinds::can_use_saddle(cow_record));
}

#[test]
fn m11d_seam_riding_ridden_drive_reads_the_kind_and_the_rider() {
    let (mut world, pig) = ridden_world("minecraft:pig");
    world
        .memory_players_mut()
        .set_ride_input(PLAYER, input(true, false));
    let speed = mob(&world, pig)
        .living
        .attributes
        .value("minecraft:movement_speed");
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the test compares the f32 hook"
    )]
    let expected = (speed * 0.225) as f32;
    let drive = ridden_drive(&world, world.memory_players(), pig).unwrap();
    assert_eq!(
        drive,
        RiddenDrive {
            rider: PLAYER,
            // The pig steers forward only, whatever the keys are.
            input: Vec3::new(0.0, 0.0, 1.0),
            speed: expected,
            jumping: true,
        }
    );
    // Not ridden by a player: no drive.
    let unridden = world.add_mob("minecraft:pig", AT);
    assert!(ridden_drive(&world, world.memory_players(), unridden).is_none());
}

#[test]
fn m11d_seam_riding_ridden_travel_follows_the_rider_input() {
    // Forward at yaw 0 moves toward +Z.
    let (mut world, pig) = ridden_world("minecraft:pig");
    world
        .memory_players_mut()
        .set_ride_input(PLAYER, input(true, false));
    let start = entity(&world, pig).base.pos;
    world.step(5);
    let moved = entity(&world, pig).base.pos;
    assert!(
        moved.z > start.z + 0.1,
        "forward moved it: {start:?} -> {moved:?}"
    );

    // The pig steers forward even with no key held.
    let (mut still, pig) = ridden_world("minecraft:pig");
    still
        .memory_players_mut()
        .set_ride_input(PLAYER, RideInput::default());
    let start = entity(&still, pig).base.pos;
    still.step(5);
    let moved = entity(&still, pig).base.pos;
    assert!(
        moved.z > start.z + 0.1,
        "a pig always pushes forward: {start:?} -> {moved:?}"
    );

    // A neutral kind follows the keys: no input, no horizontal move.
    let (mut neutral, cow) = ridden_world("minecraft:cow");
    neutral
        .memory_players_mut()
        .set_ride_input(PLAYER, RideInput::default());
    let start = entity(&neutral, cow).base.pos;
    neutral.step(5);
    let moved = entity(&neutral, cow).base.pos;
    assert!(
        (moved.z - start.z).abs() < 1.0e-3,
        "no input, no horizontal move: {moved:?}"
    );
}

#[test]
fn m11d_seam_riding_jump_power_is_stored_and_the_curve_is_vanilla() {
    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let players = world.memory_players_mut();
    assert_eq!(players.jump_power(PLAYER), 0.0);
    players.set_jump_power(PLAYER, 42.0);
    assert_eq!(players.jump_power(PLAYER), 42.0);
    // An unknown player is ignored.
    players.set_jump_power(999, 10.0);
    assert_eq!(players.jump_power(999), 0.0);
    // `getPlayerJumpPendingScale`: 0.4 at 0, linear to 0.8 just below 90, full at 90.
    assert_eq!(super::jump_pending_scale(0), 0.4);
    assert_eq!(super::jump_pending_scale(45), 0.6);
    assert_eq!(super::jump_pending_scale(90), 1.0);
    assert_eq!(super::jump_pending_scale(100), 1.0);
}

#[test]
fn m11d_seam_riding_jump_command_stores_the_charge_and_clears_it() {
    let (mut world, _pig) = ridden_world("minecraft:pig");
    let mut players = world.memory_players().clone();
    // The neutral kind cannot jump: the charge is stored, no jump hook runs.
    assert!(!super::on_jump_command(
        &mut world,
        &mut players,
        PLAYER,
        true,
        150
    ));
    assert_eq!(players.jump_power(PLAYER), 100.0, "clamped to 100");
    // The stop hook runs on a mob vehicle even when the kind cannot jump (vanilla calls
    // `handleStopJump` for any `PlayerRideableJumping`).
    assert!(super::on_jump_command(
        &mut world,
        &mut players,
        PLAYER,
        false,
        0
    ));
    assert_eq!(players.jump_power(PLAYER), 0.0);
}

#[test]
fn m11d_seam_riding_a_port_without_input_storage_rides_nothing() {
    /// The vehicle link only: the input methods stay at their defaults.
    struct LinkOnly {
        inner: crate::world::memory::MemoryPlayers,
        vehicles: std::collections::BTreeMap<i32, i32>,
    }

    impl PlayerPort for LinkOnly {
        fn living(&self, player: i32) -> Option<PlayerLiving> {
            self.inner.living(player)
        }

        fn hurt(
            &mut self,
            world: &mut dyn BlockWorld,
            player: i32,
            hit: &PlayerHit,
        ) -> HurtOutcome {
            self.inner.hurt(world, player, hit)
        }

        fn apply(&mut self, world: &mut dyn BlockWorld, player: i32, change: PlayerChange) {
            self.inner.apply(world, player, change);
        }

        fn vehicle(&self, player: i32) -> Option<i32> {
            self.vehicles.get(&player).copied()
        }

        fn set_vehicle(&mut self, player: i32, vehicle: Option<i32>) {
            match vehicle {
                Some(vehicle) => {
                    self.vehicles.insert(player, vehicle);
                }
                None => {
                    self.vehicles.remove(&player);
                }
            }
        }
    }

    let mut world = world();
    world.add_player(PlayerFacts::standing(PLAYER, AT));
    let pig = world.add_mob("minecraft:pig", AT);
    let mut players = LinkOnly {
        inner: world.memory_players().clone(),
        vehicles: std::collections::BTreeMap::new(),
    };
    assert!(mount_player(&mut world, &mut players, PLAYER, pig));
    on_player_input(&mut players, PLAYER, input(true, false));
    assert_eq!(rider_input_of(&world, &players, pig), RideInput::default());
}

// =============================================================================================
// P1: who controls a vehicle (`getControllingPassenger() instanceof Player`)
// =============================================================================================

/// A stored boat or minecart at `AT`.
fn spawn_vehicle(world: &mut MemoryWorld, name: &str) -> i32 {
    let stored = plank_nbt::Compound::new()
        .with("id", name)
        .with(
            "Pos",
            plank_nbt::Tag::List(vec![
                plank_nbt::Tag::Double(AT.x),
                plank_nbt::Tag::Double(AT.y),
                plank_nbt::Tag::Double(AT.z),
            ]),
        )
        .with("UUID", plank_nbt::Tag::IntArray(vec![1, 2, 3, 4]));
    let (mut base, vehicle) = crate::entity::vehicle::nbt::decode_with_base(&stored)
        .unwrap_or_else(|| panic!("{name} decodes"));
    let id = world.context().entity_ids.next();
    base.id = id;
    world.context().entities.add(Entity {
        base,
        kind: EntityKind::Vehicle(vehicle),
    });
    id
}

/// Puts `PLAYER` in the vehicle's first passenger slot with the given hands.
fn attach_player(world: &mut MemoryWorld, vehicle: i32, hands: [ItemId; 2]) {
    world.add_player(rider_facts(PLAYER, hands));
    world
        .context()
        .entities
        .get_mut(vehicle)
        .unwrap()
        .base
        .passenger_ids
        .push(PLAYER);
}

/// Whether the vehicle record has the saddle.
fn set_saddle(world: &mut MemoryWorld, vehicle: i32) {
    mob_mut(world, vehicle).mob.equipment.set(
        EquipmentSlot::Saddle,
        ItemStack::of(item("minecraft:saddle"), 1),
    );
}

/// Every player-controller case of the official `getControllingPassenger` rule, with the
/// expected answer. `None` are non-mob vehicles the test spawns itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ControlCase {
    Boat,
    Minecart,
    SaddledHorse,
    UnsaddledHorse,
    SaddledNoAiHorse,
    PigWithStick,
    PigWithoutStick,
    NautilusWithoutSaddle,
    SaddledNautilus,
    HappyGhastWithoutHarness,
    HappyGhastWithHarness,
    Cow,
}

impl ControlCase {
    const ALL: [Self; 12] = [
        Self::Boat,
        Self::Minecart,
        Self::SaddledHorse,
        Self::UnsaddledHorse,
        Self::SaddledNoAiHorse,
        Self::PigWithStick,
        Self::PigWithoutStick,
        Self::NautilusWithoutSaddle,
        Self::SaddledNautilus,
        Self::HappyGhastWithoutHarness,
        Self::HappyGhastWithHarness,
        Self::Cow,
    ];

    const fn controlled(self) -> bool {
        matches!(
            self,
            Self::Boat
                | Self::SaddledHorse
                | Self::SaddledNoAiHorse
                | Self::PigWithStick
                | Self::SaddledNautilus
                | Self::HappyGhastWithHarness
        )
    }

    /// Whether the case's own `checkFallDamage` can make a landing: a boat only resets its
    /// fall on the ground, and a happy ghast's is a no-op.
    const fn lands(self) -> bool {
        !matches!(
            self,
            Self::Boat | Self::HappyGhastWithoutHarness | Self::HappyGhastWithHarness
        )
    }
}

fn control_world(case: ControlCase) -> (MemoryWorld, i32) {
    let mut world = world();
    let stick = item("minecraft:carrot_on_a_stick");
    let vehicle = match case {
        ControlCase::Boat => {
            let vehicle = spawn_vehicle(&mut world, "minecraft:oak_boat");
            attach_player(&mut world, vehicle, [ItemId::AIR, ItemId::AIR]);
            return (world, vehicle);
        }
        ControlCase::Minecart => {
            let vehicle = spawn_vehicle(&mut world, "minecraft:minecart");
            attach_player(&mut world, vehicle, [ItemId::AIR, ItemId::AIR]);
            return (world, vehicle);
        }
        ControlCase::SaddledHorse => {
            let vehicle = world.add_mob("minecraft:horse", AT);
            set_saddle(&mut world, vehicle);
            vehicle
        }
        ControlCase::UnsaddledHorse => world.add_mob("minecraft:horse", AT),
        ControlCase::SaddledNoAiHorse => {
            let vehicle = world.add_mob("minecraft:horse", AT);
            set_saddle(&mut world, vehicle);
            mob_mut(&mut world, vehicle).mob.no_ai = true;
            vehicle
        }
        ControlCase::PigWithStick => {
            let vehicle = world.add_mob("minecraft:pig", AT);
            set_saddle(&mut world, vehicle);
            attach_player(&mut world, vehicle, [stick, ItemId::AIR]);
            return (world, vehicle);
        }
        ControlCase::PigWithoutStick => {
            let vehicle = world.add_mob("minecraft:pig", AT);
            set_saddle(&mut world, vehicle);
            vehicle
        }
        ControlCase::NautilusWithoutSaddle | ControlCase::SaddledNautilus => {
            let vehicle = world.add_mob("minecraft:nautilus", AT);
            if case == ControlCase::SaddledNautilus {
                set_saddle(&mut world, vehicle);
            }
            vehicle
        }
        ControlCase::HappyGhastWithoutHarness | ControlCase::HappyGhastWithHarness => {
            let vehicle = world.add_mob("minecraft:happy_ghast", AT);
            if case == ControlCase::HappyGhastWithHarness {
                mob_mut(&mut world, vehicle).mob.equipment.set(
                    EquipmentSlot::Body,
                    ItemStack::of(item("minecraft:white_harness"), 1),
                );
            }
            vehicle
        }
        ControlCase::Cow => world.add_mob("minecraft:cow", AT),
    };
    attach_player(&mut world, vehicle, [ItemId::AIR, ItemId::AIR]);
    (world, vehicle)
}

#[test]
fn mv_b2_controlling_player_is_the_official_get_controlling_passenger() {
    for case in ControlCase::ALL {
        let (world, vehicle) = control_world(case);
        let got = controlling_player(&world, world.memory_players(), vehicle);
        assert_eq!(got == Some(PLAYER), case.controlled(), "{case:?}: {got:?}");
        let body = crate::entity::physics::inside::ContactBody::of_stored(&world, vehicle)
            .expect("a body");
        assert_eq!(
            body.client_authoritative,
            case.controlled(),
            "{case:?}: client_authoritative"
        );
    }
}

/// The fall step runs exactly once for every controlling case in both versions: in the
/// vehicle's own move (26.3) or block effects pass (26.4) when no player controls it, and
/// in the client-controlled vehicle path when a player controls it.
#[test]
fn mv_b2_the_fall_step_runs_exactly_once_for_every_controlling_case() {
    use crate::entity::EntityRef;
    use crate::entity::physics::inside::{apply_effects_from_movements, update_fall_distance};
    use crate::entity::physics::movement::{Movement, MoverType, move_entity};
    use plank_data::{GameVersion, game_data};

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        for case in ControlCase::ALL {
            game_data::with_version(version, || {
                let run = |client_path: bool| -> (bool, bool, f64) {
                    let (mut world, vehicle) = control_world(case);
                    {
                        let base = &mut world.context().entities.get_mut(vehicle).unwrap().base;
                        base.on_ground = true;
                        base.fall_distance = 8.0;
                    }
                    let (move_landing, pass_landing) = if version == GameVersion::V26_3 {
                        (
                            move_entity(
                                &mut world,
                                vehicle,
                                MoverType::Player,
                                Vec3::new(0.0, -0.5, 0.0),
                            )
                            .landing
                            .is_some(),
                            false,
                        )
                    } else {
                        (
                            false,
                            apply_effects_from_movements(
                                &mut world,
                                EntityRef::Stored(vehicle),
                                &[Movement {
                                    from: AT,
                                    to: AT,
                                    delta: None,
                                }],
                                true,
                            )
                            .is_some(),
                        )
                    };
                    let client_landing = if client_path {
                        update_fall_distance(&mut world, vehicle, -0.5).is_some()
                    } else {
                        false
                    };
                    let fall_after = world
                        .context_ref()
                        .entities
                        .get(vehicle)
                        .unwrap()
                        .base
                        .fall_distance;
                    (move_landing || pass_landing, client_landing, fall_after)
                };
                let (inside_landing, client_landing, client_fall) = run(case.controlled());
                if case.controlled() {
                    assert!(!inside_landing, "{version:?} {case:?}: inside path");
                    assert_eq!(
                        client_landing,
                        case.lands(),
                        "{version:?} {case:?}: client path"
                    );
                    // The boat's step still ran: on the ground it resets its fall.
                    if case == ControlCase::Boat {
                        assert_eq!(client_fall, 0.0, "{version:?} {case:?}: boat reset");
                    }
                } else {
                    assert_eq!(
                        inside_landing,
                        case.lands(),
                        "{version:?} {case:?}: inside path"
                    );
                    assert!(!client_landing, "{version:?} {case:?}: client path");
                }
            });
        }
    }
}
