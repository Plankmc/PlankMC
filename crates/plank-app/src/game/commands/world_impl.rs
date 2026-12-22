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

/// A player's saved NBT without the id, with the live position, rotation and dimension and
/// the selected item (`NbtPredicate.getEntityTagToCompare`), for the `nbt=` selector option
/// and `nbt` text components.
fn player_nbt(player: &crate::game::player::Player) -> plank_nbt::Compound {
    use plank_nbt::Tag;
    let mut data = player
        .living_save_raw()
        .map_or_default(std::sync::Arc::unwrap_or_clone);
    data.remove("id");
    player.write_sleeping(&mut data);
    let pos = player.pos();
    data.insert(
        "Pos",
        Tag::List(vec![
            Tag::Double(pos.x),
            Tag::Double(pos.y),
            Tag::Double(pos.z),
        ]),
    );
    data.insert(
        "Rotation",
        Tag::List(vec![Tag::Float(player.yaw()), Tag::Float(player.pitch())]),
    );
    if let Some(name) = player.level().name() {
        data.insert("Dimension", name.to_owned());
    }
    data.insert("playerGameType", i32::from(player.game_mode().id()));
    let selected = player.main_hand_stack();
    if !selected.is_empty()
        && let Ok(tag) = selected.to_nbt()
    {
        data.insert("SelectedItem", Tag::Compound(tag));
    }
    data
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
                view.entity_id = player.entity_id();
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
                view.advancements = player
                    .advancements()
                    .selector_progress()
                    .into_iter()
                    .filter_map(|(id, done, done_criteria)| {
                        Identifier::parse(&id).ok().map(|id| {
                            (
                                id,
                                super::arguments::world::AdvancementProgressView {
                                    done,
                                    done_criteria: done_criteria.into_iter().collect(),
                                },
                            )
                        })
                    })
                    .collect();
                view.nbt = Some(player_nbt(player));
                view
            })
            .collect()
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
            .map(|entity| entity.nbt.clone())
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
