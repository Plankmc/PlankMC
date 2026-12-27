//! [`CommandWorld`] over the running game state: what selectors and coordinates see.

use std::cell::Cell;
use std::collections::BTreeMap;

use plank_game::scoreboard::NumberFormat;
use plank_types::Identifier;

use super::arguments::world::{
    AdvancementProgressView, CommandWorld, PlayerView, equals_ignore_case,
};
use crate::game::ServerState;
use crate::game::chat;
use crate::game::player::Player;
use plank_ports::{ConnectionId, LevelId};
use uuid::Uuid;

/// A read-only view of the game state for argument evaluation, with its own random source
/// for `@r` and `sort=random`.
#[allow(dead_code, reason = "used by the W2 commands")]
pub(crate) struct StateWorld<'a> {
    state: &'a ServerState,
    rng: Cell<u64>,
}

#[allow(dead_code, reason = "used by the W2 commands")]
impl<'a> StateWorld<'a> {
    /// A view of `state`; the random source is seeded from the tick count and the number of
    /// online players, so it differs between commands without global state.
    pub(crate) fn new(state: &'a ServerState) -> Self {
        let seed = state.tick_count ^ 0x9E37_79B9_7F4A_7C15 ^ (state.players.len() as u64);
        Self {
            state,
            rng: Cell::new(seed | 1),
        }
    }

    /// The view of the player on `connection`, without the advancement progress: that is
    /// built only for a selector that filters on it
    /// ([`CommandWorld::player_advancements`]).
    fn view_of_player(&self, connection: ConnectionId, player: &Player) -> PlayerView {
        #[cfg(test)]
        super::built::add(&super::built::PLAYERS);
        let mut view = PlayerView::new(connection, player.uuid(), player.name(), player.pos());
        view.entity_id = player.entity_id();
        view.display_name = chat::display_name(player.name(), player.uuid());
        if let Some(team) =
            crate::game::scoreboard::team_for_holder(&self.state.scoreboard.board, player.name())
        {
            view.display_name = crate::game::scoreboard::apply_team_format(
                &view.display_name,
                plank_types::TextComponent::text(player.name()),
                &team,
            );
        }
        view.rot = (player.pitch(), player.yaw());
        // The pose eye height (`getEyeHeight`): crouching, swimming and sleeping
        // eyes sit lower than the standing 1.62; the scale attribute scales it.
        view.eye_height = player.eye_height();
        view.game_mode = player.game_mode();
        view.level = player.level();
        view.tags = player.tags().to_vec();
        let board = &self.state.scoreboard.board;
        view.team_name = board
            .player_team(player.name())
            .map_or_else(String::new, |team| team.name.clone());
        view.scores = board.scores_of(player.name());
        view
    }

    /// xorshift64*: good enough for picking a random player.
    fn next(&self) -> u64 {
        let mut x = self.rng.get();
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng.set(x);
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

impl CommandWorld for StateWorld<'_> {
    /// Built from the live player only when a selector or a component asks for it.
    fn player_nbt(&self, player: &PlayerView) -> Option<plank_nbt::Compound> {
        player
            .nbt
            .clone()
            .or_else(|| self.state.player_tag_to_compare(player.connection))
    }

    fn players(&self) -> Vec<PlayerView> {
        let mut players: Vec<_> = self.state.players.iter().collect();
        // Join order: entity ids are handed out in join order, as the tab list uses.
        players.sort_by_key(|(_, player)| player.entity_id());
        players
            .into_iter()
            .map(|(connection, player)| self.view_of_player(*connection, player))
            .collect()
    }

    fn player(&self, connection: ConnectionId) -> Option<PlayerView> {
        let player = self.state.players.get(&connection)?;
        Some(self.view_of_player(connection, player))
    }

    fn player_by_name(&self, name: &str) -> Option<PlayerView> {
        self.state
            .players
            .iter()
            .filter(|(_, player)| equals_ignore_case(player.name(), name))
            .min_by_key(|(_, player)| player.entity_id())
            .map(|(connection, player)| self.view_of_player(*connection, player))
    }

    fn player_by_uuid(&self, uuid: Uuid) -> Option<PlayerView> {
        self.state
            .players
            .iter()
            .filter(|(_, player)| player.uuid() == uuid)
            .min_by_key(|(_, player)| player.entity_id())
            .map(|(connection, player)| self.view_of_player(*connection, player))
    }

    fn player_advancements(
        &self,
        player: &PlayerView,
    ) -> Option<BTreeMap<Identifier, AdvancementProgressView>> {
        if !player.advancements.is_empty() {
            return None;
        }
        let found = self.state.players.get(&player.connection)?;
        #[cfg(test)]
        super::built::add(&super::built::PROGRESS);
        Some(
            found
                .advancements()
                .selector_progress()
                .into_iter()
                .filter_map(|(id, done, done_criteria)| {
                    Identifier::parse(&id).ok().map(|id| {
                        (
                            id,
                            AdvancementProgressView {
                                done,
                                done_criteria: done_criteria.into_iter().collect(),
                            },
                        )
                    })
                })
                .collect(),
        )
    }

    fn entities(&self) -> Vec<crate::game::entities::EntityTargetView> {
        self.state.selector_entities()
    }

    fn entity_nbt(
        &self,
        entity: &crate::game::entities::EntityTargetView,
    ) -> Option<plank_nbt::Compound> {
        self.state.entity_saved_nbt(entity.id)
    }

    fn tracked_holders(&self) -> Vec<String> {
        self.state.scoreboard.board.tracked_holders()
    }

    fn formatted_score(&self, objective: &str, holder: &str) -> Option<plank_types::TextComponent> {
        let board = &self.state.scoreboard.board;
        let objective = board.objective(objective)?;
        let score = board.score(&objective.name, holder)?;
        Some(crate::game::scoreboard::format_score_value(
            score.value,
            score.number_format.as_ref(),
            objective.number_format.as_ref(),
        ))
    }

    fn storage_data(&self, id: &plank_types::Identifier) -> Option<plank_nbt::Compound> {
        Some(self.state.command_storage().get(id))
    }

    /// `BlockDataSource.getData`: the block entity's saved compound at the position
    /// (with its `id`/`x`/`y`/`z` metadata), empty where the chunk is not loaded or
    /// the block has no block entity. The chunk store holds every live block entity's
    /// saved form, so the read-only view answers it directly.
    fn block_data(&self, pos: plank_types::BlockPos) -> Option<plank_nbt::Compound> {
        let chunk = self.state.world.chunks.get(pos.chunk())?;
        chunk
            .block_entities()
            .get(plank_world::LocalPos::from_block(pos.x, pos.y, pos.z))
            .map(|entity| entity.saved_nbt().into_owned())
    }

    fn random_below(&self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        #[allow(clippy::cast_possible_truncation)] // the result is below `bound`
        let index = (self.next() % bound as u64) as usize;
        index
    }

    /// The loaded levels (M12), in vanilla's order.
    fn levels(&self) -> Vec<(Identifier, LevelId)> {
        self.state
            .level_ids()
            .into_iter()
            .filter_map(|level| Some((Identifier::parse(level.name()?).ok()?, level)))
            .collect()
    }
}
