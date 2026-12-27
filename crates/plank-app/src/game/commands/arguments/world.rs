//! [`CommandWorld`]: what argument evaluation needs from the server (players, levels and a
//! random source), so that selectors, coordinates and selector parts of messages and
//! components can be resolved without borrowing the whole game state.

use std::collections::{BTreeMap, BTreeSet};

use plank_ports::{ConnectionId, LevelId};
use plank_types::text::TextComponent;
use plank_types::{GameMode, Identifier, Vec3};
use uuid::Uuid;

/// One advancement's progress as a selector sees it: whether it is done, and its done
/// criteria.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdvancementProgressView {
    /// Whether the whole advancement is done.
    pub done: bool,
    /// The criteria that are done.
    pub done_criteria: BTreeSet<String>,
}

use super::selector::Aabb;

/// Half the width of a player's bounding box (players are 0.6 wide).
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
/// A standing player's bounding box height.
pub const PLAYER_HEIGHT: f64 = 1.8;
/// A standing player's eye height (the float 1.62 widened).
pub const PLAYER_EYE_HEIGHT: f64 = 1.62_f32 as f64;

/// An online player as argument evaluation sees it (a snapshot).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerView {
    /// The connection that identifies the player in the game state.
    pub connection: ConnectionId,
    /// The player's entity id: the level's entity lookup (and so every mixed selector
    /// scan) is ordered by it, players among the entities.
    pub entity_id: i32,
    /// Profile UUID.
    pub uuid: Uuid,
    /// Profile name (vanilla's plain-text name).
    pub name: String,
    /// Display name (vanilla's `getDisplayName()`: name with insertion, `/tell` click and
    /// entity hover), used when selectors are rendered into text.
    pub display_name: TextComponent,
    /// Feet position.
    pub pos: Vec3,
    /// Rotation as `(pitch, yaw)` in degrees (vanilla's `x_rot`, `y_rot`).
    pub rot: (f32, f32),
    /// Current game mode.
    pub game_mode: GameMode,
    /// The level the player is in.
    pub level: LevelId,
    /// Experience level (0 until experience is simulated).
    pub experience_level: i32,
    /// Whether the player is alive (vanilla's `isAlive`).
    pub alive: bool,
    /// The command scoreboard tags (`Tags`).
    pub tags: Vec<String>,
    /// Eye height above the feet (1.62 standing).
    pub eye_height: f64,
    /// Bounding box height (1.8 standing); the box is 0.6 wide.
    pub height: f64,
    /// The scoreboard team name (`""` when teamless), for the `team=` selector option.
    pub team_name: String,
    /// The player's scores by objective (only the objectives holding one), for `scores=`.
    pub scores: BTreeMap<String, i32>,
    /// Advancement progress by id (only advancements with progress), for `advancements=`.
    pub advancements: BTreeMap<Identifier, AdvancementProgressView>,
    /// The player's saved NBT without the id (with `SelectedItem`) when the world holds it
    /// already; read it through [`CommandWorld::player_nbt`].
    pub nbt: Option<plank_nbt::Compound>,
}

impl PlayerView {
    /// A standing, alive survival player in the overworld at `pos` with rotation `0, 0`,
    /// experience level 0 and a plain display name.
    pub fn new(connection: ConnectionId, uuid: Uuid, name: &str, pos: Vec3) -> Self {
        Self {
            connection,
            entity_id: 0,
            uuid,
            name: name.to_owned(),
            display_name: TextComponent::text(name),
            pos,
            rot: (0.0, 0.0),
            game_mode: GameMode::Survival,
            level: LevelId::OVERWORLD,
            experience_level: 0,
            alive: true,
            tags: Vec::new(),
            eye_height: PLAYER_EYE_HEIGHT,
            height: PLAYER_HEIGHT,
            team_name: String::new(),
            scores: BTreeMap::new(),
            advancements: BTreeMap::new(),
            nbt: None,
        }
    }

    /// The player's bounding box.
    pub fn bounding_box(&self) -> Aabb {
        Aabb {
            min: Vec3::new(
                self.pos.x - PLAYER_HALF_WIDTH,
                self.pos.y,
                self.pos.z - PLAYER_HALF_WIDTH,
            ),
            max: Vec3::new(
                self.pos.x + PLAYER_HALF_WIDTH,
                self.pos.y + self.height,
                self.pos.z + PLAYER_HALF_WIDTH,
            ),
        }
    }
}

/// Java's `String.equalsIgnoreCase` (character by character, upper then lower case).
pub(crate) fn equals_ignore_case(a: &str, b: &str) -> bool {
    let (mut left, mut right) = (a.chars(), b.chars());
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                if x == y {
                    continue;
                }
                let upper = |c: char| c.to_uppercase().next().unwrap_or(c);
                let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
                if upper(x) != upper(y) && lower(upper(x)) != lower(upper(y)) {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// The server as command arguments need it. The game state implements it; evaluation only
/// reads (the random source aside).
pub trait CommandWorld {
    /// The online players in join order (vanilla's player list order).
    fn players(&self) -> Vec<PlayerView>;

    /// The saved data of `player` with its held stack, for `nbt=` and `nbt` text
    /// components. A world with live players builds it here, when asked; a fixed one holds it
    /// in [`PlayerView::nbt`].
    fn player_nbt(&self, player: &PlayerView) -> Option<plank_nbt::Compound> {
        player.nbt.clone()
    }

    /// The non-player entities of the level being worked on, in entity id order (the stored
    /// entities selectors and score holders resolve against; empty where a command world has
    /// none). `StateWorld` reads the current level only; callers that need every level pass
    /// `ServerState::command_entities` instead.
    fn entities(&self) -> Vec<crate::game::entities::EntityTargetView> {
        Vec::new()
    }

    /// The saved NBT without the id of the non-player entity `entity`.
    fn entity_nbt(
        &self,
        entity: &crate::game::entities::EntityTargetView,
    ) -> Option<plank_nbt::Compound> {
        entity.nbt.clone()
    }

    /// Every tracked score holder (`Scoreboard.getTrackedPlayers`): the names with a score
    /// somewhere, for the `*` wildcard of `score_holder`.
    fn tracked_holders(&self) -> Vec<String> {
        Vec::new()
    }

    /// The formatted score of `holder` in `objective` (`ReadOnlyScoreInfo.formatValue` with
    /// the objective's number format as the default), for `score` text components; `None`
    /// when the objective or the score is missing.
    fn formatted_score(&self, objective: &str, holder: &str) -> Option<TextComponent> {
        let _ = (objective, holder);
        None
    }

    /// A command storage's compound by id, for `nbt` text components (`None` reads empty).
    fn storage_data(&self, id: &Identifier) -> Option<plank_nbt::Compound> {
        let _ = id;
        None
    }

    /// A block entity's saved compound at `pos`, for `nbt` text components with a block
    /// source (`None` reads empty).
    fn block_data(&self, pos: plank_types::BlockPos) -> Option<plank_nbt::Compound> {
        let _ = pos;
        None
    }

    /// A uniformly random index below `bound` (`bound > 0`), for `@r` and `sort=random`
    /// (implementations may keep their generator in a `Cell`).
    fn random_below(&self, bound: usize) -> usize;

    /// The loaded levels with their dimension identifiers, overworld first.
    fn levels(&self) -> Vec<(Identifier, LevelId)>;

    /// The advancement progress of `player`, asked for by a selector that filters on it
    /// when the view came without (`None`: the view's own stands).
    fn player_advancements(
        &self,
        player: &PlayerView,
    ) -> Option<BTreeMap<Identifier, AdvancementProgressView>> {
        let _ = player;
        None
    }

    /// The online player on `connection`.
    fn player(&self, connection: ConnectionId) -> Option<PlayerView> {
        self.players()
            .into_iter()
            .find(|player| player.connection == connection)
    }

    /// The first online player whose name equals `name` ignoring case (vanilla's
    /// `PlayerList.getPlayerByName`).
    fn player_by_name(&self, name: &str) -> Option<PlayerView> {
        self.players()
            .into_iter()
            .find(|player| equals_ignore_case(&player.name, name))
    }

    /// The online player with profile UUID `uuid`.
    fn player_by_uuid(&self, uuid: Uuid) -> Option<PlayerView> {
        self.players()
            .into_iter()
            .find(|player| player.uuid == uuid)
    }

    /// The loaded level with dimension identifier `id`.
    fn level_by_id(&self, id: &Identifier) -> Option<LevelId> {
        self.levels()
            .into_iter()
            .find(|(level, _)| level == id)
            .map(|(_, level)| level)
    }
}

/// A [`CommandWorld`] for tests: a fixed player list, the overworld (and optionally more
/// levels) and a deterministic random source.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct TestWorld {
    /// The online players in join order.
    pub players: Vec<PlayerView>,
    /// The non-player entities.
    pub entities: Vec<crate::game::entities::EntityTargetView>,
    /// The tracked score holders.
    pub tracked: Vec<String>,
    /// Formatted scores by (objective, holder), for `score` text components.
    pub formatted_scores: BTreeMap<(String, String), TextComponent>,
    /// Command storage compounds by id, for `nbt` text components.
    pub storage_data: BTreeMap<String, plank_nbt::Compound>,
    /// Block entity compounds by absolute position, for `nbt` text components with a
    /// block source.
    pub block_data: BTreeMap<(i32, i32, i32), plank_nbt::Compound>,
    /// Extra levels besides the overworld.
    pub extra_levels: Vec<(Identifier, LevelId)>,
    /// State of the random source (a linear congruential generator).
    pub seed: std::cell::Cell<u64>,
    /// Scores for `score` components.
    pub scoreboard: plank_game::scoreboard::Scoreboard,
}

#[cfg(test)]
impl TestWorld {
    /// A world with these players.
    pub fn with_players(players: Vec<PlayerView>) -> Self {
        Self {
            players,
            ..Self::default()
        }
    }
}

#[cfg(test)]
impl CommandWorld for TestWorld {
    fn players(&self) -> Vec<PlayerView> {
        self.players.clone()
    }

    fn entities(&self) -> Vec<crate::game::entities::EntityTargetView> {
        self.entities.clone()
    }

    fn tracked_holders(&self) -> Vec<String> {
        self.tracked.clone()
    }

    fn formatted_score(&self, objective: &str, holder: &str) -> Option<TextComponent> {
        if let Some(formatted) = self
            .formatted_scores
            .get(&(objective.to_owned(), holder.to_owned()))
        {
            return Some(formatted.clone());
        }
        let objective = self.scoreboard.objective(objective)?;
        let score = self.scoreboard.score(&objective.name, holder)?;
        Some(crate::game::scoreboard::format_score_value(
            score.value,
            score.number_format.as_ref(),
            objective.number_format.as_ref(),
        ))
    }

    fn storage_data(&self, id: &Identifier) -> Option<plank_nbt::Compound> {
        self.storage_data.get(&id.to_string()).cloned()
    }

    fn block_data(&self, pos: plank_types::BlockPos) -> Option<plank_nbt::Compound> {
        self.block_data.get(&(pos.x, pos.y, pos.z)).cloned()
    }

    fn random_below(&self, bound: usize) -> usize {
        let next = self
            .seed
            .get()
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.seed.set(next);
        usize::try_from(next >> 33).unwrap_or(0) % bound.max(1)
    }

    fn levels(&self) -> Vec<(Identifier, LevelId)> {
        let mut levels = vec![(
            Identifier::minecraft("overworld").expect("static identifier"),
            LevelId::OVERWORLD,
        )];
        levels.extend(self.extra_levels.iter().cloned());
        levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_compare_like_java_equals_ignore_case() {
        assert!(equals_ignore_case("Steve", "sTEVE"));
        assert!(!equals_ignore_case("Steve", "Steve2"));
        assert!(equals_ignore_case("", ""));
    }

    #[test]
    fn default_lookups_use_the_player_list() {
        let world = TestWorld::with_players(vec![
            PlayerView::new(1, Uuid::from_u128(1), "Alice", Vec3::ZERO),
            PlayerView::new(2, Uuid::from_u128(2), "Bob", Vec3::ZERO),
        ]);
        assert_eq!(world.player(2).map(|p| p.name), Some("Bob".to_owned()));
        assert_eq!(world.player_by_name("alice").map(|p| p.connection), Some(1));
        assert_eq!(
            world
                .player_by_uuid(Uuid::from_u128(2))
                .map(|p| p.connection),
            Some(2)
        );
        let overworld = Identifier::minecraft("overworld").unwrap();
        assert_eq!(world.level_by_id(&overworld), Some(LevelId::OVERWORLD));
        let bbox = world.players[0].bounding_box();
        assert!((bbox.max.y - 1.8).abs() < 1e-9);
    }
}
