//! `/spectate [<target> [<player>]]` (level 2; vanilla `SpectateCommand`): a spectator
//! player watches an entity (or stops), by `set_camera`; spectating yourself, a
//! non-spectator player, and a type with no client tracking range are the failures.

use plank_brigadier::{Requirement, argument, literal};
use plank_protocol::packets::play::SetCamera;
use plank_protocol::types::VarInt;
use plank_types::TextComponent;
use plank_types::text::TranslationArg;

use crate::game::commands::arguments::world::{CommandWorld, PlayerView};
use crate::game::commands::arguments::{EntityArgument, EntitySelector};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::SelectorTarget;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

pub(super) fn register(registry: &mut CommandRegistry) {
    let node = literal("spectate")
        .requires(Requirement::Level(LEVEL))
        .runs(registry, |_, exec| {
            let player = source_player(exec)?;
            spectate(exec, None, &player)
        })
        .then(
            argument("target", EntityArgument::entity())
                .runs(registry, |context, exec| {
                    let target = target(context, exec)?;
                    let player = source_player(exec)?;
                    spectate(exec, Some(&target), &player)
                })
                .then(argument("player", EntityArgument::player()).runs(
                    registry,
                    |context, exec| {
                        let target = target(context, exec)?;
                        let selector = context.argument::<EntitySelector>("player")?.clone();
                        let source = exec.source().clone();
                        let player = selector.player(&source, &StateWorld::new(exec.state()))?;
                        spectate(exec, Some(&target), &player)
                    },
                )),
        );
    registry.register(node);
}

/// `command_source.getPlayerOrException` (`permissions.requires.player`).
fn source_player(exec: &mut Exec<'_>) -> Result<PlayerView, plank_brigadier::CommandSyntaxError> {
    exec.source()
        .entity
        .and_then(|connection| StateWorld::new(exec.state()).player(connection))
        .ok_or_else(|| command_error_key("permissions.requires.player", Vec::new()))
}

/// `EntityArgument.getEntity` over the level's players and entities.
fn target(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<SelectorTarget, plank_brigadier::CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("target")?.clone();
    let source = exec.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
    selector.target(&source, &StateWorld::new(state), &entities)
}

/// `SpectateCommand.spectate`, in vanilla's check order.
fn spectate(
    exec: &mut Exec<'_>,
    target: Option<&SelectorTarget>,
    player: &PlayerView,
) -> CommandOutcome {
    if let Some(SelectorTarget::Player(other)) = target
        && other.connection == player.connection
    {
        return Err(command_error_key("commands.spectate.self", Vec::new()));
    }
    let is_spectator = exec
        .state()
        .players
        .get(&player.connection)
        .is_some_and(crate::game::player::Player::is_spectator);
    if !is_spectator {
        return Err(command_error_key_with(
            "commands.spectate.not_spectator",
            vec![TranslationArg::Component(player.display_name.clone())],
        ));
    }
    if let Some(target) = target
        && tracking_range(target) == 0
    {
        return Err(command_error_key_with(
            "commands.spectate.cannot_spectate",
            vec![TranslationArg::Component(target.display_name().clone())],
        ));
    }
    // `ServerPlayer.setCamera`: when the new camera is the one already
    // watched, nothing happens at all — no teleport, no packet (the success
    // message below still goes out). Otherwise the spectator is teleported
    // to the camera entity first (itself when stopping), then the
    // set_camera packet goes out.
    let camera_id = match target {
        None => exec
            .state()
            .players
            .get(&player.connection)
            .map(crate::game::player::Player::entity_id),
        Some(SelectorTarget::Player(other)) => exec
            .state()
            .players
            .get(&other.connection)
            .map(crate::game::player::Player::entity_id),
        Some(SelectorTarget::Entity(entity)) => Some(entity.id),
    };
    let unchanged = camera_id.is_some_and(|new_id| {
        exec.state()
            .players
            .get(&player.connection)
            .is_some_and(|self_state| {
                let current = self_state
                    .camera()
                    .unwrap_or_else(|| self_state.entity_id());
                current == new_id
            })
    });
    if !unchanged {
        let (camera_level, camera_pos) = match target {
            None => (player.level, player.pos),
            Some(SelectorTarget::Player(other)) => (other.level, other.pos),
            Some(SelectorTarget::Entity(entity)) => (entity.level, entity.pos),
        };
        let _ = crate::game::commands::level_change::change_level(
            exec,
            player.connection,
            camera_level,
            camera_pos,
            (player.rot.1, player.rot.0),
            0,
        );
        if let (Some(player_state), Some(camera_id)) =
            (exec.state().players.get_mut(&player.connection), camera_id)
        {
            player_state.set_camera_entity(target.map(|_| camera_id));
            player_state.send(&SetCamera {
                camera_id: VarInt(camera_id),
            });
        }
    }
    let message = match target {
        Some(target) => TextComponent::translatable(
            "commands.spectate.success.started",
            vec![target.display_name().clone()],
        ),
        None => TextComponent::translatable("commands.spectate.success.stopped", Vec::new()),
    };
    exec.success(message, false);
    Ok(1.into())
}

/// The client tracking range (chunks) of the target's type; players track like their type.
fn tracking_range(target: &SelectorTarget) -> u8 {
    let name = match target {
        SelectorTarget::Player(_) => "minecraft:player".to_owned(),
        SelectorTarget::Entity(entity) => entity.type_id.to_string(),
    };
    plank_data::entities::entity_type_named(&name).map_or(1, |ty| ty.client_tracking_range)
}

#[cfg(test)]
mod tests {
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::SetCamera;

    use super::super::kill::tests::{clear, decoded, ids, tick, two};
    use super::super::setblock::test_support::{args, key};

    /// Spectator flow in both versions: start at a mob, stop, and the player form.
    #[test]
    fn spectate_flow() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let (mut server, bravo) = two();
                server.run("summon minecraft:cow 0 -60 0");
                for _ in 0..4 {
                    tick(&mut server);
                }
                let cow = server
                    .state
                    .command_entities()
                    .into_iter()
                    .find(|e| e.type_id.to_string() == "minecraft:cow")
                    .map(|e| e.id)
                    .unwrap();
                server.run("gamemode spectator Alex");
                server.run("gamemode spectator Bravo");
                server.chats();
                clear(&server.alex);
                clear(&bravo);

                // Start spectating the cow.
                server.run("spectate @e[type=minecraft:cow,limit=1]");
                let cameras = decoded::<SetCamera>(&server.alex);
                assert_eq!(cameras.len(), 1, "{version}: {cameras:?}");
                assert_eq!(cameras[0].camera_id.0, cow, "{version}");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.spectate.success.started",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["Cow"], "{version}");

                // Spectating the same cow again changes nothing: no second
                // camera packet (and no teleport), only the success message.
                clear(&server.alex);
                server.run("spectate @e[type=minecraft:cow,limit=1]");
                assert!(
                    decoded::<SetCamera>(&server.alex).is_empty(),
                    "{version}: an unchanged camera is not resent"
                );
                assert_eq!(
                    server.only_key(),
                    "commands.spectate.success.started",
                    "{version}"
                );

                // Stop: the camera returns to Alex's own id.
                clear(&server.alex);
                server.run("spectate");
                let cameras = decoded::<SetCamera>(&server.alex);
                assert_eq!(cameras.len(), 1, "{version}: {cameras:?}");
                assert_eq!(
                    cameras[0].camera_id.0,
                    server.state.players[&1].entity_id(),
                    "{version}"
                );
                assert_eq!(
                    server.only_key(),
                    "commands.spectate.success.stopped",
                    "{version}"
                );

                // Stopping again while already on one's own camera is a
                // no-op too: success message, no packet.
                clear(&server.alex);
                server.run("spectate");
                assert!(
                    decoded::<SetCamera>(&server.alex).is_empty(),
                    "{version}: an unchanged camera is not resent"
                );
                assert_eq!(
                    server.only_key(),
                    "commands.spectate.success.stopped",
                    "{version}"
                );

                // The player form: Alex tells Bravo to watch the cow.
                clear(&bravo);
                server.run("spectate @e[type=minecraft:cow,limit=1] Bravo");
                let cameras = decoded::<SetCamera>(&bravo);
                assert_eq!(cameras.len(), 1, "{version}: {cameras:?}");
                assert_eq!(cameras[0].camera_id.0, cow, "{version}");
            });
        }
    }

    /// The failures, in vanilla's check order: self, not a spectator, a marker.
    #[test]
    fn failures() {
        let (mut server, _bravo) = two();
        // Survival Alex spectating himself: the self error comes first.
        server.run("spectate @s");
        assert_eq!(server.only_key(), "commands.spectate.self");
        // Survival Alex with no target: not a spectator.
        server.run("spectate");
        let chats = server.chats();
        assert_eq!(key(&chats[0]), "commands.spectate.not_spectator");
        assert_eq!(args(&chats[0]), ["Alex"]);
        // A marker cannot be spectated: its type's client tracking range is 0 (markers
        // cannot be summoned in Plank yet, so the predicate is pinned directly).
        let marker = crate::game::entities::EntityTargetView {
            id: 9,
            uuid: uuid::Uuid::from_u128(9),
            type_id: plank_types::Identifier::parse("minecraft:marker").unwrap(),
            name: "Marker".to_owned(),
            display_name: plank_types::TextComponent::text("Marker"),
            pos: plank_types::Vec3::ZERO,
            rot: (0.0, 0.0),
            width: 0.0,
            height: 0.0,
            level: plank_ports::LevelId::OVERWORLD,
            tags: Vec::new(),
            alive: true,
            team_name: String::new(),
            scores: std::collections::BTreeMap::new(),
            nbt: None,
            eye_height: 0.0,
        };
        assert_eq!(
            super::tracking_range(&crate::game::entities::SelectorTarget::Entity(marker)),
            0
        );
    }

    /// Leaving spectator while watching an entity resets the camera to self:
    /// a position packet to the player's own place, then `set_camera` with its id.
    #[test]
    fn leaving_spectator_resets_the_camera() {
        let (mut server, _bravo) = two();
        server.run("summon minecraft:cow 0 -60 0");
        for _ in 0..4 {
            tick(&mut server);
        }
        server.run("gamemode spectator Alex");
        server.run("spectate @e[type=minecraft:cow,limit=1]");
        server.chats();
        clear(&server.alex);
        server.run("gamemode survival Alex");
        let packets = ids(&server.alex);
        let position = packets.iter().position(|id| *id == cb::PLAYER_POSITION);
        let camera = packets.iter().position(|id| *id == cb::SET_CAMERA);
        assert!(
            position.is_some() && camera.is_some() && position < camera,
            "position before set_camera: {packets:?}"
        );
        let cameras = decoded::<SetCamera>(&server.alex);
        assert_eq!(cameras.len(), 1, "{cameras:?}");
        assert_eq!(cameras[0].camera_id.0, server.state.players[&1].entity_id());
        assert_eq!(server.state.players[&1].camera(), None);

        // Already spectating itself: leaving again sends no camera reset.
        server.run("gamemode spectator Alex");
        server.chats();
        clear(&server.alex);
        server.run("gamemode survival Alex");
        assert!(decoded::<SetCamera>(&server.alex).is_empty());
    }

    /// Without level 2 the command is not in the tree.
    #[test]
    fn level_zero_has_no_spectate() {
        let (mut server, bravo) = two();
        server.state.player_command(2, "spectate");
        let chats = decoded::<plank_protocol::packets::play::SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
