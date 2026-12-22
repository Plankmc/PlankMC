//! Game events the application posts for what players do, and the capture the tests read
//! posted events from.

use plank_game::entity::EntityRef;
use plank_game::world::BlockWorld;
use plank_game::world::game_event::{GameEvent, GameEventContext, SourceFlags};
use plank_ports::ConnectionId;
use plank_types::{GameMode, Vec3};

use super::ServerState;

impl ServerState {
    /// Posts `event` at `origin`, caused by the player of `connection`, with the spectator and
    /// sneaking facts listeners filter on and the affected block `state`, if any.
    pub(in crate::game) fn post_player_game_event(
        &mut self,
        connection: ConnectionId,
        event: GameEvent,
        origin: Vec3,
        state: Option<u16>,
    ) {
        // No listener in the level: no world view to build.
        if self.block_changes.context.game_events.is_empty() {
            return;
        }
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let flags = SourceFlags {
            spectator: player.game_mode() == GameMode::Spectator,
            stepping_carefully: player.shift_key_down(),
            dampens_vibrations: false,
        };
        let mut context =
            GameEventContext::of(EntityRef::Player(player.entity_id())).with_flags(flags);
        if let Some(state) = state {
            context = context.with_state(state);
        }
        self.level_blocks().post_game_event(event, origin, &context);
    }
}

#[cfg(test)]
pub(in crate::game) use capture::GameEventCapture;

#[cfg(test)]
mod capture {
    use plank_game::world::BlockWorld;
    use plank_game::world::game_event::{
        DeliveryMode, GameEvent, GameEventContext, ListenerEntry, ListenerKey,
    };
    use plank_game::world::memory::GameEventPost;
    use plank_types::{BlockPos, Vec3};

    use super::super::ServerState;

    /// The events delivered to the one listener a test registered.
    #[derive(Debug, Default)]
    pub(in crate::game) struct GameEventCapture {
        listener: Option<BlockPos>,
        posts: Vec<GameEventPost>,
    }

    impl GameEventCapture {
        /// Records a delivery to the capture listener (others belong to real listeners).
        pub(in crate::game) fn record(
            &mut self,
            key: ListenerKey,
            event: GameEvent,
            context: &GameEventContext,
            origin: Vec3,
        ) {
            if self.listener.is_some() && key.owner.block_pos() == self.listener {
                self.posts.push(GameEventPost {
                    event,
                    origin,
                    context: *context,
                });
            }
        }
    }

    impl ServerState {
        /// Registers a listener three blocks above `near` (range 16) in the current level, so
        /// that [`ServerState::take_captured_game_events`] returns what is posted around it.
        /// Keep that block free of block entities.
        #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
        pub(in crate::game) fn capture_game_events(&mut self, near: Vec3) {
            let pos = BlockPos::new(
                near.x.floor() as i32,
                near.y.floor() as i32 + 3,
                near.z.floor() as i32,
            );
            self.block_changes.captured_events.listener = Some(pos);
            let mut world = self.level_blocks();
            let context = world.context();
            context.game_events.register(ListenerEntry::block_entity(
                context.environment.dimension,
                pos,
                16,
                DeliveryMode::Unspecified,
            ));
        }

        /// The events captured since the last call.
        pub(in crate::game) fn take_captured_game_events(&mut self) -> Vec<GameEventPost> {
            std::mem::take(&mut self.block_changes.captured_events.posts)
        }
    }
}
