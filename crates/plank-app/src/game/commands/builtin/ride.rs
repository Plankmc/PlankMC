//! `/ride <target> mount <vehicle>` and `/ride <target> dismount` (level 2; vanilla
//! `RideCommand`, Paper's player-as-vehicle gate off by default): the refusal order is
//! already riding, a player vehicle, a passenger loop, another dimension, then
//! `startRiding(force)` failing.

use std::collections::VecDeque;

use plank_brigadier::{Requirement, argument, literal};
use plank_game::entity::mount;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::ServerState;
use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{EntityArgument, EntitySelector};
use crate::game::commands::level_change::{target_level, with_level};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let mount = literal("mount")
        .then(argument("vehicle", EntityArgument::entity()).runs(registry, mount_command));
    let dismount = literal("dismount").runs(registry, dismount_command);
    let target = argument("target", EntityArgument::entity())
        .then(mount)
        .then(dismount);
    registry.register(
        literal("ride")
            .requires(Requirement::Level(LEVEL))
            .then(target),
    );
}

/// `EntityArgument.getEntity` over the level's players and entities.
fn one(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<SelectorTarget, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.target(&source, &StateWorld::new(state), &entities)
}

/// `RideCommand.mount`, in vanilla's refusal order.
fn mount_command(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = one(context, exec, "target")?;
    let vehicle = one(context, exec, "vehicle")?;
    // The checks that read the store run in the target's level, like vanilla's
    // per-level entity access.
    let outcome = with_level(
        exec,
        target_level(&target),
        |exec| -> Result<(), plank_brigadier::CommandSyntaxError> {
            if let Some(current) = current_vehicle(exec.state(), &target) {
                return Err(command_error_key_with(
                    "commands.ride.already_riding",
                    vec![
                        TranslationArg::Component(target.display_name().clone()),
                        TranslationArg::Component(display_of(exec.state(), current)),
                    ],
                ));
            }
            if matches!(vehicle, SelectorTarget::Player(_)) {
                return Err(command_error_key(
                    "commands.ride.mount.failure.cant_ride_players",
                    Vec::new(),
                ));
            }
            if is_self_or_passenger(exec.state(), &target, &vehicle) {
                return Err(command_error_key(
                    "commands.ride.mount.failure.loop",
                    Vec::new(),
                ));
            }
            if target_level(&target) != target_level(&vehicle) {
                return Err(command_error_key(
                    "commands.ride.mount.failure.wrong_dimension",
                    Vec::new(),
                ));
            }
            if !start_riding(exec.state(), &target, &vehicle) {
                return Err(command_error_key_with(
                    "commands.ride.mount.failure.generic",
                    vec![
                        TranslationArg::Component(target.display_name().clone()),
                        TranslationArg::Component(vehicle.display_name().clone()),
                    ],
                ));
            }
            exec.success(
                TextComponent::translatable(
                    "commands.ride.mount.success",
                    vec![
                        target.display_name().clone(),
                        vehicle.display_name().clone(),
                    ],
                ),
                true,
            );
            // The trackers' `set_passengers` follows the feedback, as the
            // tracker pass after the command sends it in vanilla (the rider's
            // own already went out with the mount).
            if let SelectorTarget::Entity(vehicle) = &vehicle {
                crate::game::riding::announce_passengers(exec.state(), vehicle.id);
            }
            Ok(())
        },
    );
    outcome?;
    Ok(1.into())
}

/// `RideCommand.dismount`.
fn dismount_command(context: &Context, exec: &mut Exec<'_>) -> CommandOutcome {
    let target = one(context, exec, "target")?;
    let outcome = with_level(exec, target_level(&target), |exec| {
        let state = exec.state();
        let Some(current) = current_vehicle(state, &target) else {
            return Err(command_error_key_with(
                "commands.ride.not_riding",
                vec![TranslationArg::Component(target.display_name().clone())],
            ));
        };
        let name = display_of(state, current);
        stop_riding(state, &target);
        exec.success(
            TextComponent::translatable(
                "commands.ride.dismount.success",
                vec![target.display_name().clone(), name],
            ),
            true,
        );
        // The trackers' `set_passengers` follows the feedback (see `mount_command`).
        crate::game::riding::announce_passengers(exec.state(), current);
        Ok::<(), plank_brigadier::CommandSyntaxError>(())
    });
    outcome?;
    Ok(1.into())
}

/// `target.startRiding(vehicle, force = true, events = true)`.
fn start_riding(
    state: &mut ServerState,
    target: &SelectorTarget,
    vehicle: &SelectorTarget,
) -> bool {
    let (passenger, vehicle_id) = match (target, vehicle) {
        (SelectorTarget::Player(_player), SelectorTarget::Entity(vehicle)) => {
            let player_id = entity_id(state, target);
            let (mut world, mut players) = state.entity_phase_parts();
            let mounted =
                mount::mount_player_force(&mut world, &mut players, player_id, vehicle.id);
            state.refresh_store_records();
            return mounted;
        }
        (SelectorTarget::Entity(entity), SelectorTarget::Entity(vehicle)) => {
            (entity.id, vehicle.id)
        }
        _ => return false,
    };
    let mut world = state.level_blocks();
    let mounted = mount::mount_force(&mut world, passenger, vehicle_id);
    drop(world);
    state.refresh_store_records();
    mounted
}

/// `target.stopRiding()`.
fn stop_riding(state: &mut ServerState, target: &SelectorTarget) {
    match target {
        SelectorTarget::Player(_) => {
            let player_id = entity_id(state, target);
            let (mut world, mut players) = state.entity_phase_parts();
            mount::dismount_player(&mut world, &mut players, player_id);
        }
        SelectorTarget::Entity(entity) => {
            let mut world = state.level_blocks();
            mount::dismount(&mut world, entity.id);
            drop(world);
        }
    }
    state.refresh_store_records();
}

/// The entity id `target` presents to the store and the port.
fn entity_id(state: &ServerState, target: &SelectorTarget) -> i32 {
    match target {
        SelectorTarget::Player(player) => state
            .players
            .get(&player.connection)
            .map_or(-1, crate::game::player::Player::entity_id),
        SelectorTarget::Entity(entity) => entity.id,
    }
}

/// `target.getVehicle()`'s entity id, if it rides (the target's own level is entered).
fn current_vehicle(state: &ServerState, target: &SelectorTarget) -> Option<i32> {
    match target {
        SelectorTarget::Player(player) => state
            .players
            .get(&player.connection)
            .and_then(crate::game::player::Player::vehicle),
        SelectorTarget::Entity(entity) => state
            .block_changes
            .context
            .entities
            .get(entity.id)
            .and_then(|record| record.base.vehicle),
    }
}

/// The display name of an entity id (a player or a stored entity).
fn display_of(state: &mut ServerState, id: i32) -> TextComponent {
    if let Some(player) = state.players.values().find(|p| p.entity_id() == id) {
        let board = &state.scoreboard.board;
        return crate::game::scoreboard::player_display_name(board, player.name(), player.uuid());
    }
    state
        .command_entities()
        .into_iter()
        .find(|entity| entity.id == id)
        .map_or_else(
            || TextComponent::text(id.to_string()),
            |entity| entity.display_name,
        )
}

/// Whether `vehicle` is `target` itself or one of its passengers (any depth).
fn is_self_or_passenger(
    state: &ServerState,
    target: &SelectorTarget,
    vehicle: &SelectorTarget,
) -> bool {
    let target_id = entity_id(state, target);
    let vehicle_id = entity_id(state, vehicle);
    if target_id == vehicle_id {
        return true;
    }
    // The store's passenger lists under the target's own level.
    let mut queue = VecDeque::from([target_id]);
    let mut seen = std::collections::HashSet::from([target_id]);
    while let Some(id) = queue.pop_front() {
        let passengers = match state.block_changes.context.entities.get(id) {
            Some(record) => record.base.passenger_ids.clone(),
            None => Vec::new(),
        };
        for passenger in passengers {
            if passenger == vehicle_id {
                return true;
            }
            if seen.insert(passenger) {
                queue.push_back(passenger);
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::setblock::test_support::{args, key, server};

    fn entity_id(
        server: &mut super::super::setblock::test_support::Server,
        type_name: &str,
    ) -> i32 {
        server
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == type_name)
            .map(|e| e.id)
            .unwrap()
    }

    fn vehicle_of(server: &super::super::setblock::test_support::Server, id: i32) -> Option<i32> {
        server
            .state
            .block_changes
            .context
            .entities
            .get(id)
            .and_then(|record| record.base.vehicle)
    }

    fn passengers_of(server: &super::super::setblock::test_support::Server, id: i32) -> Vec<i32> {
        server
            .state
            .block_changes
            .context
            .entities
            .get(id)
            .map_or_default(|record| record.base.passenger_ids.clone())
    }

    /// Mount, the refusals in order, and dismount — in both versions.
    #[test]
    fn mount_and_refusals() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                const RIDE: &str =
                    "ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:horse,limit=1]";
                let mut server = server();
                server.run("summon minecraft:horse 0 -60 0");
                server.run("summon minecraft:cow 1 -60 1");
                server.chats();
                let horse = entity_id(&mut server, "minecraft:horse");
                let cow = entity_id(&mut server, "minecraft:cow");
                server.run(RIDE);
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.ride.mount.success", "{version}");
                assert_eq!(args(&chats[0]), ["Cow", "Horse"], "{version}");
                assert_eq!(vehicle_of(&server, cow), Some(horse), "{version}");
                assert_eq!(passengers_of(&server, horse), [cow], "{version}");

                // Already riding.
                server.run(RIDE);
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.ride.already_riding", "{version}");
                assert_eq!(args(&chats[0]), ["Cow", "Horse"], "{version}");

                // The horse mounting its rider is a loop.
                server.run(
                    "ride @e[type=minecraft:horse,limit=1] mount @e[type=minecraft:cow,limit=1]",
                );
                assert_eq!(
                    server.only_key(),
                    "commands.ride.mount.failure.loop",
                    "{version}"
                );

                // Dismount, then dismounting again fails.
                server.run("ride @e[type=minecraft:cow,limit=1] dismount");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.ride.dismount.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Cow", "Horse"], "{version}");
                assert_eq!(vehicle_of(&server, cow), None, "{version}");
                server.run("ride @e[type=minecraft:cow,limit=1] dismount");
                let chats = server.chats();
                assert_eq!(key(&chats[0]), "commands.ride.not_riding", "{version}");
                assert_eq!(args(&chats[0]), ["Cow"], "{version}");

                // A player cannot be a vehicle.
                server.run("ride @e[type=minecraft:cow,limit=1] mount @s");
                assert_eq!(
                    server.only_key(),
                    "commands.ride.mount.failure.cant_ride_players",
                    "{version}"
                );

                // Mounting itself is a loop.
                server.run(
                    "ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:cow,limit=1]",
                );
                assert_eq!(
                    server.only_key(),
                    "commands.ride.mount.failure.loop",
                    "{version}"
                );

                // A leash knot cannot serialize, so the forced mount refuses generically.
                server.run("summon minecraft:leash_knot 2 -60 2");
                server.chats();
                server.run("ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:leash_knot,limit=1]");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.ride.mount.failure.generic",
                    "{version}: {chats:?}"
                );
                assert_eq!(args(&chats[0]), ["Cow", "Leash Knot"], "{version}");
            });
        }
    }

    /// A player rides (and the forced mount ignores the vehicle's passenger capacity).
    #[test]
    fn player_rides_and_force_ignores_capacity() {
        let mut server = server();
        server.run("summon minecraft:horse 0 -60 0");
        server.run("summon minecraft:cow 1 -60 1");
        server.run("summon minecraft:pig 2 -60 2");
        server.chats();
        let horse = entity_id(&mut server, "minecraft:horse");
        let cow = entity_id(&mut server, "minecraft:cow");
        let pig = entity_id(&mut server, "minecraft:pig");

        server.run("ride @s mount @e[type=minecraft:horse,limit=1]");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.ride.mount.success");
        assert_eq!(args(&chats[0]), ["Alex", "Horse"]);
        let alex_id = server.state.players[&1].entity_id();
        assert_eq!(server.state.players[&1].vehicle(), Some(horse));
        assert!(passengers_of(&server, horse).contains(&alex_id));

        // Forced mounts do not ask canAddPassenger: two more riders fit the horse.
        server.run("ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:horse,limit=1]");
        assert_eq!(server.only_key(), "commands.ride.mount.success");
        server.run("ride @e[type=minecraft:pig,limit=1] mount @e[type=minecraft:horse,limit=1]");
        assert_eq!(server.only_key(), "commands.ride.mount.success");
        assert_eq!(passengers_of(&server, horse).len(), 3);
        assert_eq!(vehicle_of(&server, cow), Some(horse));
        assert_eq!(vehicle_of(&server, pig), Some(horse));

        server.run("ride @s dismount");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.ride.dismount.success");
        assert_eq!(args(&chats[0]), ["Alex", "Horse"]);
        assert_eq!(server.state.players[&1].vehicle(), None);
    }

    /// A mounted cow stays mounted while the world ticks (the horse wanders).
    #[test]
    fn passenger_persists_over_ticks() {
        use super::super::kill::tests::tick;
        let mut server = server();
        server.run("summon minecraft:horse 0 -60 0");
        server.run("summon minecraft:cow 1 -60 1");
        server.chats();
        let horse = entity_id(&mut server, "minecraft:horse");
        let cow = entity_id(&mut server, "minecraft:cow");
        server.run("ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:horse,limit=1]");
        assert_eq!(server.only_key(), "commands.ride.mount.success");
        assert_eq!(vehicle_of(&server, cow), Some(horse));
        for _ in 0..60 {
            tick(&mut server);
        }
        assert_eq!(vehicle_of(&server, cow), Some(horse));
        assert!(passengers_of(&server, horse).contains(&cow));
        server.run("ride @e[type=minecraft:cow,limit=1] dismount");
        assert_eq!(server.only_key(), "commands.ride.dismount.success");
    }

    /// A player mounting by `/ride`: the rider and a viewer both get
    /// `set_passengers` with the mount, before any tick.
    #[test]
    fn player_mount_announces_passengers_at_once() {
        use plank_ports::Outbound;
        use plank_protocol::Decode;
        use plank_protocol::packets::play::SetPassengers;
        use plank_protocol::types::VarInt;

        use super::super::kill::tests::tick;
        use super::super::setblock::test_support::join;

        fn passengers_of(recorder: &crate::game::tests::Recorder) -> Vec<SetPassengers> {
            recorder
                .0
                .lock()
                .unwrap()
                .iter()
                .filter_map(|m| match m {
                    Outbound::Packet(bytes) => {
                        let mut body: &[u8] = bytes;
                        let id = VarInt::decode(&mut body).ok()?;
                        (id.0 == plank_protocol::ids::play::clientbound::SET_PASSENGERS)
                            .then(|| plank_protocol::decode_exact::<SetPassengers>(body).ok())
                            .flatten()
                    }
                    _ => None,
                })
                .collect()
        }

        let mut server = server();
        let bravo = join(
            &mut server.state,
            &server.storage,
            &server.channel,
            2,
            "Bravo",
        );
        server.run("summon minecraft:oak_boat 0 -60 0");
        server.chats();
        for _ in 0..3 {
            tick(&mut server);
        }
        // The boat far from both players (the commands suite's ride scene):
        // at server view distance 2 the visibility send distance is 3
        // (48 blocks), so Bravo, 42 blocks away in a sent chunk, is still
        // its viewer and gets the mount's packet at once.
        server.run("tp @e[type=minecraft:oak_boat,limit=1] 30 -60 30");
        server.chats();
        for _ in 0..3 {
            tick(&mut server);
        }
        server.alex.0.lock().unwrap().clear();
        bravo.0.lock().unwrap().clear();
        let boat_id = server
            .state
            .command_entities()
            .into_iter()
            .find(|e| e.type_id.to_string() == "minecraft:oak_boat")
            .map(|e| e.id)
            .unwrap();
        let alex_id = server.state.players[&1].entity_id();
        assert!(
            server.state.tracking.entity_viewers(boat_id).contains(&2),
            "Bravo views the far boat: {:?}",
            server.state.tracking.entity_viewers(boat_id)
        );
        server.run("ride @s mount @e[type=minecraft:oak_boat,limit=1]");
        let sent = passengers_of(&bravo);
        assert!(
            sent.iter()
                .any(|p| p.vehicle.0 == boat_id && p.passengers.iter().map(|v| v.0).eq([alex_id])),
            "the viewer at the mount, before any tick: {sent:?}"
        );
        let sent = passengers_of(&server.alex);
        assert!(
            sent.iter()
                .any(|p| p.vehicle.0 == boat_id && p.passengers.iter().map(|v| v.0).eq([alex_id])),
            "the rider at the mount, before any tick: {sent:?}"
        );
    }

    /// Another dimension is its own refusal (checked before the mount attempt).
    #[test]
    fn wrong_dimension() {
        use plank_ports::{LevelId, NameAndId};
        use plank_protocol::packets::play::SystemChat;

        use super::super::kill::tests::decoded;
        use super::super::setblock::test_support::join;
        use crate::game::tests::levels::{run, saved_in, state_with_levels, three_levels};

        let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
        storage.script_player(plank_types::GameProfile::offline("Alex").id, saved_in(1));
        let alex = join(&mut state, &storage, &channel, 1, "Alex");
        run(&mut state, &storage, &channel, 8);
        assert!(
            state
                .admin
                .op(NameAndId::of(&plank_types::GameProfile::offline("Alex")))
        );
        // A cow in the overworld and a pig in the nether.
        state
            .summon_entity(
                "minecraft:cow",
                plank_types::Vec3::new(0.5, 64.0, 0.5),
                None,
            )
            .unwrap();
        state
            .in_level(LevelId::NETHER, false, |state| {
                state.summon_entity(
                    "minecraft:pig",
                    plank_types::Vec3::new(0.5, 64.0, 0.5),
                    None,
                )
            })
            .unwrap()
            .unwrap();
        alex.0.lock().unwrap().clear();
        state.player_command(
            1,
            "ride @e[type=minecraft:cow,limit=1] mount @e[type=minecraft:pig,limit=1]",
        );
        let chats = decoded::<SystemChat>(&alex);
        let keys: Vec<String> = chats.iter().map(|c| key(&c.content)).collect();
        assert!(
            keys.iter()
                .any(|k| k == "commands.ride.mount.failure.wrong_dimension"),
            "{keys:?}"
        );
    }
}
