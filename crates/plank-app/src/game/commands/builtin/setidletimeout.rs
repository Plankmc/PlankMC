//! `/setidletimeout <minutes>` (level 3; vanilla `SetPlayerIdleTimeoutCommand`): sets
//! the server's player idle timeout (`player-idle-timeout`, 0 disables); players whose
//! last action (any packet vanilla counts) is older than the timeout are kicked with
//! `multiplayer.disconnect.idling`, except one who won the game.

use plank_brigadier::arguments::integer_min;
use plank_brigadier::{Requirement, argument, literal};
use plank_types::TextComponent;

use crate::game::commands::{BuilderExt, CommandRegistry};

/// `Commands.LEVEL_ADMINS`.
const LEVEL: u8 = 3;

pub(super) fn register(registry: &mut CommandRegistry) {
    let minutes = argument("minutes", integer_min(0)).runs(registry, |context, exec| {
        let minutes = *context.argument::<i32>("minutes")?;
        // `DedicatedServer.setPlayerIdleTimeout` also rewrites
        // `player-idle-timeout` in `server.properties`, so the value
        // survives a restart (Paper does not patch this).
        exec.state().set_player_idle_timeout(minutes);
        exec.state()
            .admin
            .set_property("player-idle-timeout", &minutes.to_string());
        let message = if minutes > 0 {
            TextComponent::translatable_with(
                "commands.setidletimeout.success",
                vec![plank_types::text::TranslationArg::Int(minutes)],
            )
        } else {
            TextComponent::translatable("commands.setidletimeout.success.disabled", Vec::new())
        };
        exec.success(message, true);
        Ok(minutes.into())
    });
    registry.register(
        literal("setidletimeout")
            .requires(Requirement::Level(LEVEL))
            .then(minutes),
    );
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_protocol::packets::play::{
        ClientTickEnd, Disconnect, MovePlayerStatusOnly, Serverbound,
    };

    use super::super::kill::tests::{decoded, tick, two};
    use super::super::setblock::test_support::{args, key, server};
    use crate::game::Inbound;

    /// The command sets the timeout and reports it; 0 disables.
    #[test]
    fn command_sets_and_reports() {
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let mut server = server();
                assert_eq!(server.state.player_idle_timeout(), 0, "{version}");
                server.run("setidletimeout 5");
                let chats = server.chats();
                assert_eq!(
                    key(&chats[0]),
                    "commands.setidletimeout.success",
                    "{version}"
                );
                assert_eq!(args(&chats[0]), ["5"], "{version}");
                assert_eq!(server.state.player_idle_timeout(), 5, "{version}");
                server.run("setidletimeout 0");
                assert_eq!(
                    server.only_key(),
                    "commands.setidletimeout.success.disabled",
                    "{version}"
                );
                assert_eq!(server.state.player_idle_timeout(), 0, "{version}");
            });
        }
    }

    /// An idle player is kicked; movement and a client tick end do not reset the clock,
    /// and the end-credits watcher is never kicked.
    #[test]
    fn idle_kick() {
        let mut server = server();
        server.run("setidletimeout 1");
        server.chats();
        let two_minutes_ago = crate::game::now_ms() - 120_000;
        server
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .set_last_action_ms(two_minutes_ago);
        tick(&mut server);
        let kicks = decoded::<Disconnect>(&server.alex);
        assert_eq!(kicks.len(), 1, "{kicks:?}");
        assert_eq!(key(&kicks[0].reason), "multiplayer.disconnect.idling");
        assert!(server.state.players[&1].is_disconnected());
    }

    /// `ServerGamePacketListenerImpl.tick` only kicks on `ServerPlayer.getLastActionTime`,
    /// which `handleClientTickEnd` never touches: tick markers are movement bookkeeping.
    #[test]
    fn tick_end_does_not_reset_the_idle_clock() {
        let mut server = server();
        server.run("setidletimeout 1");
        server.chats();
        let old = crate::game::now_ms() - 120_000;
        server
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .set_last_action_ms(old);
        // Movement keeps the old timestamp.
        server.state.handle(
            Inbound::Packet {
                connection: 1,
                packet: Serverbound::MovePlayerStatusOnly(MovePlayerStatusOnly { flags: 1 }),
            },
            Instant::now(),
        );
        assert_eq!(server.state.players[&1].last_action_ms(), old);
        // A client tick end is not an action either.
        server.state.handle(
            Inbound::Packet {
                connection: 1,
                packet: Serverbound::ClientTickEnd(ClientTickEnd),
            },
            Instant::now(),
        );
        assert_eq!(server.state.players[&1].last_action_ms(), old);
        tick(&mut server);
        assert!(server.state.players[&1].is_disconnected());
    }

    #[test]
    fn won_game_is_never_kicked() {
        let mut server = server();
        server.run("setidletimeout 1");
        server.chats();
        server.state.players.get_mut(&1).unwrap().start_credits();
        server
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .set_last_action_ms(crate::game::now_ms() - 120_000);
        tick(&mut server);
        assert!(!server.state.players[&1].is_disconnected());
    }

    /// Records `server.properties` updates.
    #[derive(Default)]
    struct PropertiesRecorder(std::sync::Mutex<Vec<(String, String)>>);

    impl plank_ports::ServerPropertiesStore for PropertiesRecorder {
        fn set(&self, key: &str, value: &str) {
            self.0
                .lock()
                .unwrap()
                .push((key.to_owned(), value.to_owned()));
        }
    }

    /// Official `DedicatedServer.setPlayerIdleTimeout` rewrites
    /// `player-idle-timeout` in `server.properties`, so the value survives a
    /// restart instead of reverting to the file's 0.
    #[test]
    fn writes_player_idle_timeout_to_properties() {
        let mut server = server();
        let properties = std::sync::Arc::new(PropertiesRecorder::default());
        let store: std::sync::Arc<dyn plank_ports::ServerPropertiesStore> = properties.clone();
        server.state.admin = crate::admin::AdminState::new(
            &server.state.settings,
            std::sync::Arc::clone(&server.state.shared),
            crate::admin::AdminSetup {
                properties: store,
                ..crate::admin::AdminSetup::default()
            },
        );
        // The fresh lists carry no op for Alex yet.
        server.state.admin.op(plank_ports::NameAndId::of(
            &plank_types::GameProfile::offline("Alex"),
        ));
        server.run("setidletimeout 5");
        let chats = server.chats();
        assert_eq!(
            key(&chats[0]),
            "commands.setidletimeout.success",
            "{chats:?}"
        );
        assert_eq!(
            properties.0.lock().unwrap().as_slice(),
            [("player-idle-timeout".to_owned(), "5".to_owned())]
        );
        server.run("setidletimeout 0");
        server.chats();
        assert_eq!(
            properties.0.lock().unwrap().as_slice(),
            [
                ("player-idle-timeout".to_owned(), "5".to_owned()),
                ("player-idle-timeout".to_owned(), "0".to_owned()),
            ]
        );
    }

    /// Level 2 is not enough (admins only).
    #[test]
    fn level_two_has_no_command() {
        let (mut server, bravo) = two();
        // Bravo is level 0 here; even a level-2 tree would hide a level-3 command, so
        // pin the level-0 shape (unknown command).
        server.state.player_command(2, "setidletimeout 1");
        let chats = decoded::<plank_protocol::packets::play::SystemChat>(&bravo);
        assert_eq!(chats.len(), 1, "{chats:?}");
        assert_eq!(key(&chats[0].content), "command.unknown.command");
    }
}
