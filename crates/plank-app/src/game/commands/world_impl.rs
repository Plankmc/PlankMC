//! [`CommandWorld`] over the running game state: what selectors and coordinates see.

use std::cell::Cell;

use plank_game::scoreboard::NumberFormat;
use plank_types::Identifier;

use super::arguments::world::{CommandWorld, PlayerView};
use crate::game::ServerState;
use crate::game::chat;
use plank_ports::LevelId;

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
    fn players(&self) -> Vec<PlayerView> {
        let mut players: Vec<_> = self.state.players.iter().collect();
        // Join order: entity ids are handed out in join order, as the tab list uses.
        players.sort_by_key(|(_, player)| player.entity_id());
        players
            .into_iter()
            .map(|(connection, player)| {
                let mut view =
                    PlayerView::new(*connection, player.uuid(), player.name(), player.pos());
                view.display_name = chat::display_name(player.name(), player.uuid());
                if let Some(team) = crate::game::scoreboard::team_for_holder(
                    &self.state.scoreboard.board,
                    player.name(),
                ) {
                    view.display_name = crate::game::scoreboard::apply_team_format(
                        &view.display_name,
                        plank_types::TextComponent::text(player.name()),
                        &team,
                    );
                }
                view.rot = (player.pitch(), player.yaw());
                view.game_mode = player.game_mode();
                view.level = player.level();
                view.tags = player.tags().to_vec();
                view
            })
            .collect()
    }

    fn score(&self, holder: &str, objective: &str) -> Option<(i32, Option<NumberFormat>)> {
        let board = &self.state.scoreboard.board;
        let score = board.score(objective, holder)?;
        let objective = board.objective(objective)?;
        Some((
            score.value,
            score
                .number_format
                .clone()
                .or_else(|| objective.number_format.clone()),
        ))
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
