//! Entity selectors: vanilla's `EntitySelectorParser`, `EntitySelectorOptions` and
//! `EntitySelector`.
//!
//! The parser accepts everything vanilla accepts (`@p @a @r @s @e @n` with every option, player
//! names and UUIDs) with the same errors. Evaluation sees players only, because players are the
//! only entities Plank has:
//!
//! * `type`, `distance`, `x`/`y`/`z`, `dx`/`dy`/`dz`, `x_rotation`, `y_rotation`, `limit`,
//!   `sort`, `name`, `gamemode` and `level` work as in vanilla.
//! * `team`, `tag`, `scores`, `nbt` and `advancements` (when not empty) read the snapshot the
//!   world view carries (the player's or entity's team, scores, saved NBT and advancement
//!   progress), as vanilla reads the live scoreboard and entities. `advancements` never
//!   matches a non-player, as in vanilla; a loot `predicate` still matches nothing (vanilla's
//!   own behaviour for an unknown predicate).
//! * `@e` and `@n` return players; their order is join order (vanilla walks entity storage).
//!
//! M10 (design D43): [`EntitySelector::find_targets`] (with [`EntitySelector::targets`] and
//! [`EntitySelector::target`]) also evaluates over the level's non-player entities (the entity
//! store and the M7 items, `ServerState::selector_entities`), for the commands that take
//! entities (`/kill`, `/tp`, `/damage`, ...). `type`, `distance`, `limit`, `sort`, the box and
//! rotation options, `name`, `tag` (entities have command tags) and `team` (no teams) apply to
//! them; `gamemode` and `level` make a players-only selector (and never match a non-player).
//! Without a box the scan order is the players in join order, then the entities in entity id
//! order (an approximation of vanilla's entity storage order); `sort` orders them as vanilla
//! does.

use plank_brigadier::{
    CommandSyntaxError, MessageArg, StringReader, Suggestions, SuggestionsBuilder,
};
use plank_nbt::Compound;
use plank_types::text::{NamedColor, TextColor, TextComponent};
use plank_types::{GameMode, Identifier, Vec3};
use uuid::Uuid;

use super::bounds::{DoubleBounds, FloatDegrees, IntBounds};
use super::resource::read_identifier;
use super::suggest::{suggest_resources, suggest_resources_prefixed, suggest_strings};
use super::world::{CommandWorld, PlayerView};
use super::{allows_selectors, command_error, text_arg};
use crate::game::commands::CommandSource;
use crate::game::entities::{EntityTargetView, SelectorTarget};

const PLAYER_TYPE: &str = "minecraft:player";
const ENTITY_TYPE_REGISTRY: &str = "minecraft:entity_type";

/// An axis-aligned box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    /// Minimum corner.
    pub min: Vec3,
    /// Maximum corner.
    pub max: Vec3,
}

impl Aabb {
    /// The box moved by `offset`.
    #[must_use]
    pub fn moved(&self, offset: Vec3) -> Self {
        Self {
            min: Vec3::new(
                self.min.x + offset.x,
                self.min.y + offset.y,
                self.min.z + offset.z,
            ),
            max: Vec3::new(
                self.max.x + offset.x,
                self.max.y + offset.y,
                self.max.z + offset.z,
            ),
        }
    }

    /// Whether the boxes overlap (touching faces do not count), as vanilla's `AABB.intersects`.
    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x < other.max.x
            && self.max.x > other.min.x
            && self.min.y < other.max.y
            && self.max.y > other.min.y
            && self.min.z < other.max.z
            && self.max.z > other.min.z
    }
}

/// How results are ordered before the limit applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// Scan order; the scan stops at the limit.
    #[default]
    Arbitrary,
    /// Nearest to the origin first (stable).
    Nearest,
    /// Furthest from the origin first (stable).
    Furthest,
    /// Shuffled.
    Random,
}

/// The expected progress of one advancement in `advancements={...}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdvancementCheck {
    /// The whole advancement is (not) done.
    Done(bool),
    /// Each named criterion is (not) done.
    Criteria(Vec<(String, bool)>),
}

/// One filter of a selector. All must hold.
#[derive(Debug, Clone, PartialEq)]
pub enum SelectorPredicate {
    /// The entity is alive (implicit for `@e @n @p @r`).
    Alive,
    /// `name=[!]name`: plain-text name equality.
    Name {
        /// The name.
        name: String,
        /// Negated.
        inverted: bool,
    },
    /// `gamemode=[!]mode`.
    GameMode {
        /// The game mode.
        mode: GameMode,
        /// Negated.
        inverted: bool,
    },
    /// `team=[!]name` (`""` is "no team").
    Team {
        /// The team name (`""` for "no team").
        name: String,
        /// Negated.
        inverted: bool,
    },
    /// `type=[!]id`.
    Type {
        /// The entity type.
        id: Identifier,
        /// Negated.
        inverted: bool,
    },
    /// `type=[!]#tag`.
    TypeTag {
        /// The entity type tag.
        tag: Identifier,
        /// Negated.
        inverted: bool,
    },
    /// `tag=[!]tag`; players have no command tags.
    Tag {
        /// The tag (`""` for "no tags").
        tag: String,
        /// Negated.
        inverted: bool,
    },
    /// `nbt=[!]{...}`: the entity's saved NBT compared as a subset.
    Nbt {
        /// The compound to match.
        compound: Compound,
        /// Negated.
        inverted: bool,
    },
    /// `scores={...}` (not empty): every named objective holds the holder and its score is
    /// in range (a missing objective or score never matches).
    Scores(Vec<(String, IntBounds)>),
    /// `advancements={...}` (not empty): every named advancement exists and its progress
    /// matches (players only).
    Advancements(Vec<(Identifier, AdvancementCheck)>),
    /// `predicate=[!]id`: parsed, matches nothing (no loot predicates yet).
    LootPredicate {
        /// The predicate id.
        id: Identifier,
        /// Negated.
        inverted: bool,
    },
    /// `level=range`: experience level.
    Level(IntBounds),
    /// `x_rotation=range` (pitch), wrapped bounds.
    PitchRange {
        /// Wrapped minimum.
        min: f32,
        /// Wrapped maximum.
        max: f32,
    },
    /// `y_rotation=range` (yaw), wrapped bounds.
    YawRange {
        /// Wrapped minimum.
        min: f32,
        /// Wrapped maximum.
        max: f32,
    },
}

/// Vanilla's `Mth.wrapDegrees(float)`: into `[-180, 180)`.
pub fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

fn in_wrapped_range(value: f32, min: f32, max: f32) -> bool {
    let rotation = wrap_degrees(value);
    if min > max {
        rotation >= min || rotation <= max
    } else {
        rotation >= min && rotation <= max
    }
}

fn entity_type_id(id: &str) -> Option<u32> {
    plank_data::registry::static_registry(ENTITY_TYPE_REGISTRY)?.id_of(id)
}

/// Whether every `scores={...}` entry matches the holder's scores (a holder with no score
/// in an objective, or an objective that does not exist, never matches).
fn scores_match(
    scores: &std::collections::BTreeMap<String, i32>,
    expected: &[(String, IntBounds)],
) -> bool {
    expected
        .iter()
        .all(|(objective, bounds)| scores.get(objective).is_some_and(|v| bounds.matches(*v)))
}

/// Whether the player's advancement progress matches `advancements={...}`: every named
/// advancement must exist in the manager, and its progress (untouched advancements read as
/// not done, with no criterion done) must match each check; a criterion the advancement does
/// not have never matches.
fn advancements_match(player: &PlayerView, expected: &[(Identifier, AdvancementCheck)]) -> bool {
    use plank_game::advancement::AdvancementManager;
    let manager = AdvancementManager::vanilla();
    expected.iter().all(|(id, check)| {
        let Some(index) = manager.by_id(id.as_str()) else {
            return false;
        };
        let Some(advancement) = manager.get(index) else {
            return false;
        };
        let progress = player.advancements.get(id);
        match check {
            AdvancementCheck::Done(want) => progress.is_some_and(|p| p.done) == *want,
            AdvancementCheck::Criteria(criteria) => criteria.iter().all(|(name, want)| {
                advancement.criterion(name).is_some()
                    && progress.is_some_and(|p| p.done_criteria.contains(name)) == *want
            }),
        }
    })
}

impl SelectorPredicate {
    /// Whether `player` passes this filter.
    pub fn test(&self, player: &PlayerView, data: &dyn Fn() -> Option<Compound>) -> bool {
        match self {
            Self::Alive => player.alive,
            Self::Name { name, inverted } => (player.name == *name) != *inverted,
            Self::GameMode { mode, inverted } => (player.game_mode == *mode) != *inverted,
            Self::Team { name, inverted } => (player.team_name == *name) != *inverted,
            Self::Type { id, inverted } => (id.as_str() == PLAYER_TYPE) != *inverted,
            Self::TypeTag { tag, inverted } => {
                let contains = plank_data::tags::registry_tag(ENTITY_TYPE_REGISTRY, tag.as_str())
                    .zip(entity_type_id(PLAYER_TYPE))
                    .is_some_and(|(tag, player)| tag.contains(player));
                contains != *inverted
            }
            Self::Tag { tag, inverted } => {
                let found = if tag.is_empty() {
                    player.tags.is_empty()
                } else {
                    player.tags.contains(tag)
                };
                found != *inverted
            }
            Self::Nbt { compound, inverted } => {
                let matched = data().is_some_and(|nbt| {
                    plank_game::interaction::rules::compare_nbt(
                        &plank_nbt::Tag::Compound(compound.clone()),
                        &plank_nbt::Tag::Compound(nbt),
                    )
                });
                matched != *inverted
            }
            Self::Scores(expected) => scores_match(&player.scores, expected),
            Self::Advancements(expected) => advancements_match(player, expected),
            Self::LootPredicate { .. } => false,
            Self::Level(bounds) => bounds.matches(player.experience_level),
            Self::PitchRange { min, max } => in_wrapped_range(player.rot.0, *min, *max),
            Self::YawRange { min, max } => in_wrapped_range(player.rot.1, *min, *max),
        }
    }
}

#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
impl SelectorPredicate {
    /// Whether the non-player entity `entity` passes this filter (M10 D43).
    pub(crate) fn test_entity(&self, entity: &EntityTargetView, world: &dyn CommandWorld) -> bool {
        match self {
            Self::Alive => entity.alive,
            Self::Name { name, inverted } => (entity.name == *name) != *inverted,
            Self::Team { name, inverted } => (entity.team_name == *name) != *inverted,
            Self::Type { id, inverted } => (*id == entity.type_id) != *inverted,
            Self::TypeTag { tag, inverted } => {
                let contains = plank_data::tags::registry_tag(ENTITY_TYPE_REGISTRY, tag.as_str())
                    .zip(entity_type_id(entity.type_id.as_str()))
                    .is_some_and(|(tag, ty)| tag.contains(ty));
                contains != *inverted
            }
            Self::Tag { tag, inverted } => {
                let found = if tag.is_empty() {
                    entity.tags.is_empty()
                } else {
                    entity.tags.contains(tag)
                };
                found != *inverted
            }
            Self::Nbt { compound, inverted } => {
                let matched = world.entity_nbt(entity).is_some_and(|nbt| {
                    plank_game::interaction::rules::compare_nbt(
                        &plank_nbt::Tag::Compound(compound.clone()),
                        &plank_nbt::Tag::Compound(nbt),
                    )
                });
                matched != *inverted
            }
            Self::Scores(expected) => scores_match(&entity.scores, expected),
            // `gamemode`, `level` and `advancements`: a non-player never matches, inverted or
            // not.
            Self::GameMode { .. }
            | Self::Level(_)
            | Self::Advancements(_)
            | Self::LootPredicate { .. } => false,
            Self::PitchRange { min, max } => in_wrapped_range(entity.rot.0, *min, *max),
            Self::YawRange { min, max } => in_wrapped_range(entity.rot.1, *min, *max),
        }
    }
}

/// The box of a non-player entity.
#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
fn entity_box(entity: &EntityTargetView) -> Aabb {
    let half = entity.width / 2.0;
    Aabb {
        min: Vec3::new(entity.pos.x - half, entity.pos.y, entity.pos.z - half),
        max: Vec3::new(
            entity.pos.x + half,
            entity.pos.y + entity.height,
            entity.pos.z + half,
        ),
    }
}

/// A value of a level's entity lookup during a selector scan, borrowed: only a match is
/// cloned.
#[derive(Debug, Clone, Copy)]
enum Found<'a> {
    Player(&'a PlayerView),
    Entity(&'a EntityTargetView),
}

/// A parsed entity selector (vanilla's `EntitySelector`).
#[allow(clippy::struct_excessive_bools, reason = "vanilla's selector flags")]
#[derive(Debug, Clone, PartialEq)]
pub struct EntitySelector {
    max_results: i32,
    includes_entities: bool,
    world_limited: bool,
    predicates: Vec<SelectorPredicate>,
    range: Option<DoubleBounds>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    aabb: Option<Aabb>,
    order: Order,
    current_entity: bool,
    player_name: Option<String>,
    entity_uuid: Option<Uuid>,
    entity_type: Option<Identifier>,
    uses_selector: bool,
}

fn not_found_entity() -> CommandSyntaxError {
    command_error("argument.entity.notfound.entity", Vec::new())
}

fn not_found_player() -> CommandSyntaxError {
    command_error("argument.entity.notfound.player", Vec::new())
}

impl EntitySelector {
    /// The most results it can produce (`i32::MAX` for unlimited).
    pub fn max_results(&self) -> i32 {
        self.max_results
    }

    /// Whether it may select non-players.
    pub fn includes_entities(&self) -> bool {
        self.includes_entities
    }

    /// Whether it is `@s`.
    pub fn is_self_selector(&self) -> bool {
        self.current_entity
    }

    /// The UUID it names, when it is one.
    pub(crate) fn single_uuid(&self) -> Option<Uuid> {
        self.entity_uuid
    }

    /// Whether it is a player name.
    pub(crate) fn names_a_player(&self) -> bool {
        self.player_name.is_some()
    }

    /// Whether only the source's level is searched.
    pub fn is_world_limited(&self) -> bool {
        self.world_limited
    }

    /// Whether it was written with `@` (and so needs the selector permission).
    pub fn uses_selector(&self) -> bool {
        self.uses_selector
    }

    /// The filters, in order.
    pub fn predicates(&self) -> &[SelectorPredicate] {
        &self.predicates
    }

    /// The player name of a name selector.
    pub fn player_name(&self) -> Option<&str> {
        self.player_name.as_deref()
    }

    /// The UUID of a UUID selector.
    pub fn entity_uuid(&self) -> Option<Uuid> {
        self.entity_uuid
    }

    /// The sort order.
    pub fn order(&self) -> Order {
        self.order
    }

    fn check_permissions(&self, source: &CommandSource) -> Result<(), CommandSyntaxError> {
        if self.uses_selector && !allows_selectors(source) {
            return Err(command_error(
                "argument.entity.selector.not_allowed",
                Vec::new(),
            ));
        }
        Ok(())
    }

    fn origin(&self, source: &CommandSource) -> Vec3 {
        Vec3::new(
            self.x.unwrap_or(source.pos.x),
            self.y.unwrap_or(source.pos.y),
            self.z.unwrap_or(source.pos.z),
        )
    }

    fn test(
        &self,
        world: &dyn CommandWorld,
        player: &PlayerView,
        origin: Vec3,
        aabb: Option<&Aabb>,
    ) -> bool {
        // The advancement progress is built only for a filter that reads it.
        let filled;
        let asks =
            |predicate: &SelectorPredicate| matches!(predicate, SelectorPredicate::Advancements(_));
        let player = match self
            .predicates
            .iter()
            .any(asks)
            .then(|| world.player_advancements(player))
            .flatten()
        {
            Some(advancements) => {
                filled = PlayerView {
                    advancements,
                    ..player.clone()
                };
                &filled
            }
            None => player,
        };
        // At most one build of the player's data, however many filters read it.
        let data = std::cell::OnceCell::new();
        let data = || data.get_or_init(|| world.player_nbt(player)).clone();
        self.predicates.iter().all(|p| p.test(player, &data))
            && aabb.is_none_or(|aabb| aabb.intersects(&player.bounding_box()))
            && self
                .range
                .is_none_or(|range| range.matches_sqr(player.pos.distance_squared(origin)))
    }

    fn result_limit(&self) -> usize {
        if self.order == Order::Arbitrary {
            usize::try_from(self.max_results).unwrap_or(0)
        } else {
            usize::MAX
        }
    }

    fn sort_and_limit(
        &self,
        origin: Vec3,
        mut result: Vec<PlayerView>,
        world: &dyn CommandWorld,
    ) -> Vec<PlayerView> {
        if result.len() > 1 {
            let distance = |p: &PlayerView| p.pos.distance_squared(origin);
            match self.order {
                Order::Arbitrary => {}
                Order::Nearest => result.sort_by(|a, b| distance(a).total_cmp(&distance(b))),
                Order::Furthest => result.sort_by(|a, b| distance(b).total_cmp(&distance(a))),
                Order::Random => {
                    // `Collections.shuffle`.
                    for i in (1..result.len()).rev() {
                        let j = world.random_below(i + 1);
                        result.swap(i, j);
                    }
                }
            }
        }
        result.truncate(usize::try_from(self.max_results).unwrap_or(0));
        result
    }

    /// The matching players (vanilla's `findPlayers`), possibly empty.
    pub fn find_players(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<Vec<PlayerView>, CommandSyntaxError> {
        self.check_permissions(source)?;
        if let Some(name) = &self.player_name {
            return Ok(world.player_by_name(name).into_iter().collect());
        }
        if let Some(uuid) = self.entity_uuid {
            return Ok(world.player_by_uuid(uuid).into_iter().collect());
        }
        let origin = self.origin(source);
        let aabb = self.aabb.map(|aabb| aabb.moved(origin));
        if self.current_entity {
            return Ok(source
                .entity
                .and_then(|connection| world.player(connection))
                .filter(|player| self.test(world, player, origin, aabb.as_ref()))
                .into_iter()
                .collect());
        }
        let limit = self.result_limit();
        let mut result = Vec::new();
        for player in world.players() {
            if result.len() >= limit {
                break;
            }
            if self.world_limited && player.level != source.level {
                continue;
            }
            if self.test(world, &player, origin, aabb.as_ref()) {
                result.push(player);
                if !self.world_limited && result.len() >= limit {
                    return Ok(result);
                }
            }
        }
        Ok(self.sort_and_limit(origin, result, world))
    }

    /// The matching entities (vanilla's `findEntities`): players only, possibly empty.
    pub fn find_entities(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<Vec<PlayerView>, CommandSyntaxError> {
        self.check_permissions(source)?;
        if !self.includes_entities {
            return self.find_players(source, world);
        }
        if let Some(name) = &self.player_name {
            return Ok(world.player_by_name(name).into_iter().collect());
        }
        if let Some(uuid) = self.entity_uuid {
            return Ok(world.player_by_uuid(uuid).into_iter().collect());
        }
        let origin = self.origin(source);
        let aabb = self.aabb.map(|aabb| aabb.moved(origin));
        if self.current_entity {
            return Ok(source
                .entity
                .and_then(|connection| world.player(connection))
                .filter(|player| self.test(world, player, origin, aabb.as_ref()))
                .into_iter()
                .collect());
        }
        // The entity type test of the level scan: players are `minecraft:player`.
        if self
            .entity_type
            .as_ref()
            .is_some_and(|ty| ty.as_str() != PLAYER_TYPE)
        {
            return Ok(Vec::new());
        }
        let limit = self.result_limit();
        let players = world.players();
        let mut result = Vec::new();
        let levels: Vec<_> = if self.world_limited {
            vec![source.level]
        } else {
            world.levels().into_iter().map(|(_, level)| level).collect()
        };
        for level in levels {
            for player in players.iter().filter(|player| player.level == level) {
                if result.len() >= limit {
                    break;
                }
                if self.test(world, player, origin, aabb.as_ref()) {
                    result.push(player.clone());
                }
            }
        }
        Ok(self.sort_and_limit(origin, result, world))
    }

    /// Exactly one entity (vanilla's `findSingleEntity` / `EntityArgument.getEntity`):
    /// `argument.entity.notfound.entity` or `argument.entity.toomany` otherwise.
    pub fn entity(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<PlayerView, CommandSyntaxError> {
        self.check_permissions(source)?;
        let mut entities = self.find_entities(source, world)?;
        match entities.len() {
            0 => Err(not_found_entity()),
            1 => Ok(entities.remove(0)),
            _ => Err(command_error("argument.entity.toomany", Vec::new())),
        }
    }

    /// At least one entity (`EntityArgument.getEntities`): `argument.entity.notfound.entity`
    /// when empty.
    pub fn entities(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<Vec<PlayerView>, CommandSyntaxError> {
        let entities = self.find_entities(source, world)?;
        if entities.is_empty() {
            return Err(not_found_entity());
        }
        Ok(entities)
    }

    /// Exactly one player (vanilla's `findSinglePlayer` / `EntityArgument.getPlayer`):
    /// `argument.entity.notfound.player` for none and for more than one.
    pub fn player(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<PlayerView, CommandSyntaxError> {
        self.check_permissions(source)?;
        let mut players = self.find_players(source, world)?;
        if players.len() != 1 {
            return Err(not_found_player());
        }
        Ok(players.remove(0))
    }

    /// At least one player (`EntityArgument.getPlayers`): `argument.entity.notfound.player`
    /// when empty.
    pub fn players(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<Vec<PlayerView>, CommandSyntaxError> {
        let players = self.find_players(source, world)?;
        if players.is_empty() {
            return Err(not_found_player());
        }
        Ok(players)
    }
}

#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
impl EntitySelector {
    fn test_entity(
        &self,
        entity: &EntityTargetView,
        world: &dyn CommandWorld,
        origin: Vec3,
        aabb: Option<&Aabb>,
    ) -> bool {
        self.predicates.iter().all(|p| p.test_entity(entity, world))
            && aabb.is_none_or(|aabb| aabb.intersects(&entity_box(entity)))
            && self
                .range
                .is_none_or(|range| range.matches_sqr(entity.pos.distance_squared(origin)))
    }

    fn sort_and_limit_targets(
        &self,
        origin: Vec3,
        mut result: Vec<SelectorTarget>,
        world: &dyn CommandWorld,
    ) -> Vec<SelectorTarget> {
        if result.len() > 1 {
            let distance = |t: &SelectorTarget| t.pos().distance_squared(origin);
            match self.order {
                Order::Arbitrary => {}
                Order::Nearest => result.sort_by(|a, b| distance(a).total_cmp(&distance(b))),
                Order::Furthest => result.sort_by(|a, b| distance(b).total_cmp(&distance(a))),
                Order::Random => {
                    for i in (1..result.len()).rev() {
                        let j = world.random_below(i + 1);
                        result.swap(i, j);
                    }
                }
            }
        }
        result.truncate(usize::try_from(self.max_results).unwrap_or(0));
        result
    }

    /// The matching players and non-player `entities` (vanilla's `findEntities` over the
    /// whole level, M10 D43), possibly empty.
    pub(crate) fn find_targets(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
        entities: &[EntityTargetView],
    ) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
        self.check_permissions(source)?;
        let players = |found: Vec<PlayerView>| {
            found
                .into_iter()
                .map(SelectorTarget::Player)
                .collect::<Vec<_>>()
        };
        if !self.includes_entities {
            return Ok(players(self.find_players(source, world)?));
        }
        if let Some(name) = &self.player_name {
            return Ok(players(world.player_by_name(name).into_iter().collect()));
        }
        if let Some(uuid) = self.entity_uuid {
            if let Some(player) = world.player_by_uuid(uuid) {
                return Ok(vec![SelectorTarget::Player(player)]);
            }
            return Ok(entities
                .iter()
                .find(|entity| entity.uuid == uuid)
                .cloned()
                .map(SelectorTarget::Entity)
                .into_iter()
                .collect());
        }
        let origin = self.origin(source);
        let aabb = self.aabb.map(|aabb| aabb.moved(origin));
        if self.current_entity {
            // `/execute as` can make a stored entity the source's entity.
            if let Some(id) = source.store_entity {
                return Ok(entities
                    .iter()
                    .find(|entity| entity.id == id)
                    .filter(|entity| self.test_entity(entity, world, origin, aabb.as_ref()))
                    .cloned()
                    .map(SelectorTarget::Entity)
                    .into_iter()
                    .collect());
            }
            return Ok(players(
                source
                    .entity
                    .and_then(|connection| world.player(connection))
                    .filter(|player| self.test(world, player, origin, aabb.as_ref()))
                    .into_iter()
                    .collect(),
            ));
        }
        let wants = |ty: &str| self.entity_type.as_ref().is_none_or(|t| t.as_str() == ty);
        let limit = self.result_limit();
        let all_players = world.players();
        let levels: Vec<_> = if self.world_limited {
            vec![source.level]
        } else {
            world.levels().into_iter().map(|(_, level)| level).collect()
        };
        let mut result = Vec::new();
        for level in levels {
            // The level's entity lookup order (`EntityLookup`'s insertion order, which
            // entity ids follow): players are entities of it too, so both kinds interleave
            // by entity id instead of players being scanned first. Only a match is cloned.
            let mut in_level: Vec<(i32, Found<'_>)> = Vec::new();
            if wants(PLAYER_TYPE) {
                in_level.extend(
                    all_players
                        .iter()
                        .filter(|player| player.level == level)
                        .map(|player| (player.entity_id, Found::Player(player))),
                );
            }
            in_level.extend(
                entities
                    .iter()
                    .filter(|entity| entity.level == level)
                    .map(|entity| (entity.id, Found::Entity(entity))),
            );
            in_level.sort_by_key(|(id, _)| *id);
            for (_, found) in in_level {
                if result.len() >= limit {
                    break;
                }
                match found {
                    Found::Player(player) => {
                        if self.test(world, player, origin, aabb.as_ref()) {
                            result.push(SelectorTarget::Player(player.clone()));
                        }
                    }
                    Found::Entity(entity) => {
                        if wants(entity.type_id.as_str())
                            && self.test_entity(entity, world, origin, aabb.as_ref())
                        {
                            result.push(SelectorTarget::Entity(entity.clone()));
                        }
                    }
                }
            }
        }
        Ok(self.sort_and_limit_targets(origin, result, world))
    }

    /// At least one target (`EntityArgument.getEntities` over the level, M10 D43):
    /// `argument.entity.notfound.entity` when empty.
    pub(crate) fn targets(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
        entities: &[EntityTargetView],
    ) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
        let targets = self.find_targets(source, world, entities)?;
        if targets.is_empty() {
            return Err(not_found_entity());
        }
        Ok(targets)
    }

    /// Exactly one target (`EntityArgument.getEntity` over the level, M10 D43):
    /// `argument.entity.notfound.entity` or `argument.entity.toomany` otherwise.
    pub(crate) fn target(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
        entities: &[EntityTargetView],
    ) -> Result<SelectorTarget, CommandSyntaxError> {
        let mut targets = self.find_targets(source, world, entities)?;
        match targets.len() {
            0 => Err(not_found_entity()),
            1 => Ok(targets.remove(0)),
            _ => Err(command_error("argument.entity.toomany", Vec::new())),
        }
    }
}

/// The display names of `targets` joined with a grey `, ` (M10 D43).
#[allow(
    dead_code,
    reason = "M10 seam: the entity commands (/kill, /tp, /damage) evaluate it"
)]
pub(crate) fn join_target_names(targets: &[SelectorTarget]) -> TextComponent {
    join_components(
        targets
            .iter()
            .map(|target| target.display_name().clone())
            .collect(),
        &TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray)),
    )
}

/// The display names of `players` joined with a grey `, ` (`EntitySelector.joinNames`,
/// `ComponentUtils.formatList`): empty text for none, the name itself for one.
pub fn join_names(players: &[PlayerView]) -> TextComponent {
    join_components(
        players.iter().map(|p| p.display_name.clone()).collect(),
        &TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray)),
    )
}

/// `ComponentUtils.formatList(values, separator)`.
pub fn join_components(mut values: Vec<TextComponent>, separator: &TextComponent) -> TextComponent {
    match values.len() {
        0 => TextComponent::text(""),
        1 => values.remove(0),
        _ => {
            let mut result = TextComponent::text("");
            for (index, value) in values.into_iter().enumerate() {
                if index > 0 {
                    result.extra.push(separator.clone());
                }
                result.extra.push(value);
            }
            result
        }
    }
}

/// Vanilla's `InvertableSetOptionState`.
#[derive(Debug, Clone, Default)]
struct InvertibleSet {
    state: Limitation,
    tags: Vec<Identifier>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Limitation {
    #[default]
    None,
    Single,
    Multiple,
}

impl InvertibleSet {
    fn can_parse_positive(&self) -> bool {
        self.state == Limitation::None
    }

    fn can_parse_negative(&self) -> bool {
        self.state != Limitation::Single
    }

    fn can_parse_any_tag(&self) -> bool {
        self.can_parse_negative()
    }

    fn can_parse_tag(&self, tag: &Identifier) -> bool {
        self.can_parse_any_tag() && !self.tags.contains(tag)
    }

    fn can_parse_any(&self) -> bool {
        self.state != Limitation::Single
    }

    fn can_parse_element(&self, inverted: bool) -> bool {
        if inverted {
            self.can_parse_negative()
        } else {
            self.can_parse_positive()
        }
    }

    fn mark_element(&mut self, inverted: bool) {
        self.state = if inverted {
            Limitation::Multiple
        } else {
            Limitation::Single
        };
    }

    fn mark_tag(&mut self, tag: Identifier) {
        self.state = Limitation::Multiple;
        self.tags.push(tag);
    }
}

/// What to suggest at the point where parsing stopped (vanilla's `suggestions` field).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SuggestState {
    NameOrSelector,
    Name,
    Selector,
    OpenOptions,
    OptionsKeyOrClose,
    OptionsKey,
    OptionsNextOrClose,
    Nothing,
    Sort,
    GameMode,
    Type,
}

/// The selector options (descriptions are `argument.entity.options.<name>.description`).
const OPTIONS: [&str; 21] = [
    "name",
    "distance",
    "level",
    "x",
    "y",
    "z",
    "dx",
    "dy",
    "dz",
    "x_rotation",
    "y_rotation",
    "limit",
    "sort",
    "gamemode",
    "team",
    "type",
    "tag",
    "nbt",
    "scores",
    "advancements",
    "predicate",
];

/// Parses one selector (vanilla's `EntitySelectorParser`).
#[allow(clippy::struct_excessive_bools, reason = "vanilla's parser state")]
pub struct EntitySelectorParser<'r> {
    reader: &'r mut StringReader,
    allow_selectors: bool,
    max_results: i32,
    includes_entities: bool,
    world_limited: bool,
    distance: Option<DoubleBounds>,
    level: Option<IntBounds>,
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
    delta_x: Option<f64>,
    delta_y: Option<f64>,
    delta_z: Option<f64>,
    rot_x: Option<FloatDegrees>,
    rot_y: Option<FloatDegrees>,
    predicates: Vec<SelectorPredicate>,
    order: Order,
    current_entity: bool,
    player_name: Option<String>,
    start_position: usize,
    entity_uuid: Option<Uuid>,
    suggestions: SuggestState,
    name_option: InvertibleSet,
    limited: bool,
    sorted: bool,
    gamemode_option: InvertibleSet,
    team_option: InvertibleSet,
    entity_type: Option<Identifier>,
    type_option: InvertibleSet,
    scores_parsed: bool,
    advancements_parsed: bool,
    uses_selectors: bool,
}

impl<'r> EntitySelectorParser<'r> {
    /// A parser reading from `reader`; `allow_selectors` decides whether `@` is accepted.
    pub fn new(reader: &'r mut StringReader, allow_selectors: bool) -> Self {
        Self {
            reader,
            allow_selectors,
            max_results: 0,
            includes_entities: false,
            world_limited: false,
            distance: None,
            level: None,
            x: None,
            y: None,
            z: None,
            delta_x: None,
            delta_y: None,
            delta_z: None,
            rot_x: None,
            rot_y: None,
            predicates: Vec::new(),
            order: Order::Arbitrary,
            current_entity: false,
            player_name: None,
            start_position: 0,
            entity_uuid: None,
            suggestions: SuggestState::NameOrSelector,
            name_option: InvertibleSet::default(),
            limited: false,
            sorted: false,
            gamemode_option: InvertibleSet::default(),
            team_option: InvertibleSet::default(),
            entity_type: None,
            type_option: InvertibleSet::default(),
            scores_parsed: false,
            advancements_parsed: false,
            uses_selectors: false,
        }
    }

    /// Parses a selector, name or UUID at the reader's cursor (`parse()`).
    pub fn parse(&mut self) -> Result<EntitySelector, CommandSyntaxError> {
        self.start_position = self.reader.cursor();
        self.suggestions = SuggestState::NameOrSelector;
        let at_sign = self.next_is(b'@');
        // Refused before the `@` is consumed, so the error points at it.
        if at_sign && !self.allow_selectors {
            return Err(
                command_error("argument.entity.selector.not_allowed", Vec::new())
                    .with_context(self.reader),
            );
        }
        if at_sign {
            self.reader.skip();
            self.parse_selector()?;
        } else {
            self.parse_name_or_uuid()?;
        }
        self.finalize_predicates();
        Ok(self.selector())
    }

    fn selector(&self) -> EntitySelector {
        let aabb = if self.delta_x.is_none() && self.delta_y.is_none() && self.delta_z.is_none() {
            self.distance
                .and_then(|distance| distance.max)
                .map(|max| Aabb {
                    min: Vec3::new(-max, -max, -max),
                    max: Vec3::new(max + 1.0, max + 1.0, max + 1.0),
                })
        } else {
            Some(create_aabb(
                self.delta_x.unwrap_or(0.0),
                self.delta_y.unwrap_or(0.0),
                self.delta_z.unwrap_or(0.0),
            ))
        };
        EntitySelector {
            max_results: self.max_results,
            includes_entities: self.includes_entities,
            world_limited: self.world_limited,
            predicates: self.predicates.clone(),
            range: self.distance,
            x: self.x,
            y: self.y,
            z: self.z,
            aabb,
            order: self.order,
            current_entity: self.current_entity,
            player_name: self.player_name.clone(),
            entity_uuid: self.entity_uuid,
            entity_type: self.entity_type.clone(),
            uses_selector: self.uses_selectors,
        }
    }

    fn finalize_predicates(&mut self) {
        if let Some(range) = self.rot_x {
            self.predicates.push(SelectorPredicate::PitchRange {
                min: wrap_degrees(range.min.unwrap_or(0.0)),
                max: wrap_degrees(range.max.unwrap_or(359.0)),
            });
        }
        if let Some(range) = self.rot_y {
            self.predicates.push(SelectorPredicate::YawRange {
                min: wrap_degrees(range.min.unwrap_or(0.0)),
                max: wrap_degrees(range.max.unwrap_or(359.0)),
            });
        }
        if let Some(level) = self.level {
            self.predicates.push(SelectorPredicate::Level(level));
        }
    }

    fn parse_selector(&mut self) -> Result<(), CommandSyntaxError> {
        self.uses_selectors = true;
        self.suggestions = SuggestState::Selector;
        if !self.reader.can_read() {
            return Err(
                command_error("argument.entity.selector.missing", Vec::new())
                    .with_context(self.reader),
            );
        }
        let start = self.reader.cursor();
        let kind = self.reader.read();
        let alive = match u8::try_from(kind).unwrap_or(0) {
            b'a' => {
                self.max_results = i32::MAX;
                self.includes_entities = false;
                self.order = Order::Arbitrary;
                self.entity_type = player_type();
                false
            }
            b'e' => {
                self.max_results = i32::MAX;
                self.includes_entities = true;
                self.order = Order::Arbitrary;
                true
            }
            b'n' => {
                self.max_results = 1;
                self.includes_entities = true;
                self.order = Order::Nearest;
                true
            }
            b'p' => {
                self.max_results = 1;
                self.includes_entities = false;
                self.order = Order::Nearest;
                self.entity_type = player_type();
                false
            }
            b'r' => {
                self.max_results = 1;
                self.includes_entities = false;
                self.order = Order::Random;
                self.entity_type = player_type();
                false
            }
            b's' => {
                self.max_results = 1;
                self.includes_entities = true;
                self.current_entity = true;
                false
            }
            _ => {
                self.reader.set_cursor(start);
                let kind = String::from_utf16_lossy(&[kind]);
                return Err(command_error(
                    "argument.entity.selector.unknown",
                    vec![text_arg(format!("@{kind}"))],
                )
                .with_context(self.reader));
            }
        };
        if alive {
            self.predicates.push(SelectorPredicate::Alive);
        }
        self.suggestions = SuggestState::OpenOptions;
        if self.reader.can_read() && self.reader.peek() == u16::from(b'[') {
            self.reader.skip();
            self.suggestions = SuggestState::OptionsKeyOrClose;
            self.parse_options()?;
        }
        Ok(())
    }

    fn parse_name_or_uuid(&mut self) -> Result<(), CommandSyntaxError> {
        if self.reader.can_read() {
            self.suggestions = SuggestState::Name;
        }
        let start = self.reader.cursor();
        let name = self.reader.read_string()?;
        if let Some((most, least)) = plank_nbt::snbt::java_uuid_from_string(&name) {
            self.entity_uuid = Some(Uuid::from_u64_pair(most, least));
            self.includes_entities = true;
        } else {
            let length = name.encode_utf16().count();
            if length == 0 || length > 16 {
                self.reader.set_cursor(start);
                return Err(
                    command_error("argument.entity.invalid", Vec::new()).with_context(self.reader)
                );
            }
            self.includes_entities = false;
            self.player_name = Some(name);
        }
        self.max_results = 1;
        Ok(())
    }

    fn parse_options(&mut self) -> Result<(), CommandSyntaxError> {
        self.suggestions = SuggestState::OptionsKey;
        self.reader.skip_whitespace();
        while self.reader.can_read() && self.reader.peek() != u16::from(b']') {
            self.read_option()?;
            if self.next_is(b',') {
                self.reader.skip();
                self.suggestions = SuggestState::OptionsKey;
            } else if self.reader.can_read() && self.reader.peek() != u16::from(b']') {
                return Err(unterminated(self.reader));
            } else {
                break;
            }
        }
        if !self.reader.can_read() {
            return Err(unterminated(self.reader));
        }
        self.reader.skip();
        self.suggestions = SuggestState::Nothing;
        Ok(())
    }

    /// One `key=value` option. The key is checked before anything behind it is read, and
    /// each suggestion state is set before the read it belongs to.
    fn read_option(&mut self) -> Result<(), CommandSyntaxError> {
        self.reader.skip_whitespace();
        let key_start = self.reader.cursor();
        let key = self.reader.read_string()?;
        self.check_option(&key, key_start)?;
        self.reader.skip_whitespace();
        if !self.next_is(b'=') {
            let args = vec![text_arg(&key)];
            return Err(self.rollback(key_start, "argument.entity.options.valueless", args));
        }
        self.reader.skip();
        self.reader.skip_whitespace();
        self.suggestions = SuggestState::Nothing;
        self.handle_option(&key)?;
        self.reader.skip_whitespace();
        self.suggestions = SuggestState::OptionsNextOrClose;
        Ok(())
    }

    /// Whether the next unit of the input is `unit`.
    fn next_is(&self, unit: u8) -> bool {
        self.reader.can_read() && self.reader.peek() == u16::from(unit)
    }

    /// Whether option `key` may be used now (`Option.canUse`).
    fn can_use(&self, key: &str) -> bool {
        match key {
            "name" => self.name_option.can_parse_any(),
            "distance" => self.distance.is_none(),
            "level" => self.level.is_none(),
            "x" => self.x.is_none(),
            "y" => self.y.is_none(),
            "z" => self.z.is_none(),
            "dx" => self.delta_x.is_none(),
            "dy" => self.delta_y.is_none(),
            "dz" => self.delta_z.is_none(),
            "x_rotation" => self.rot_x.is_none(),
            "y_rotation" => self.rot_y.is_none(),
            "limit" => !self.current_entity && !self.limited,
            "sort" => !self.current_entity && !self.sorted,
            "gamemode" => self.gamemode_option.can_parse_any(),
            "team" => self.team_option.can_parse_any(),
            "type" => self.type_option.can_parse_any(),
            "tag" | "nbt" | "predicate" => true,
            "scores" => !self.scores_parsed,
            "advancements" => !self.advancements_parsed,
            _ => false,
        }
    }

    /// `EntitySelectorOptions.get`: unknown or inapplicable options fail at the key.
    fn check_option(&mut self, key: &str, start: usize) -> Result<(), CommandSyntaxError> {
        let known = OPTIONS.contains(&key);
        if known && self.can_use(key) {
            return Ok(());
        }
        let error_key = if known {
            "argument.entity.options.inapplicable"
        } else {
            "argument.entity.options.unknown"
        };
        Err(self.rollback(start, error_key, vec![text_arg(key)]))
    }

    fn rollback(
        &mut self,
        start: usize,
        key: &'static str,
        args: Vec<MessageArg>,
    ) -> CommandSyntaxError {
        self.reader.set_cursor(start);
        command_error(key, args).with_context(self.reader)
    }

    /// `shouldInvertValue`.
    fn should_invert(&mut self) -> bool {
        self.skip_marker(b'!')
    }

    /// `isTag`.
    fn is_tag(&mut self) -> bool {
        self.skip_marker(b'#')
    }

    fn skip_marker(&mut self, marker: u8) -> bool {
        self.reader.skip_whitespace();
        if self.reader.can_read() && self.reader.peek() == u16::from(marker) {
            self.reader.skip();
            self.reader.skip_whitespace();
            true
        } else {
            false
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one arm per vanilla option, in vanilla's order"
    )]
    fn handle_option(&mut self, key: &str) -> Result<(), CommandSyntaxError> {
        match key {
            "name" => {
                let start = self.reader.cursor();
                let inverted = self.should_invert();
                let name = self.reader.read_string()?;
                if !self.name_option.can_parse_element(inverted) {
                    return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("name")]));
                }
                self.name_option.mark_element(inverted);
                self.predicates
                    .push(SelectorPredicate::Name { name, inverted });
            }
            "distance" => {
                let start = self.reader.cursor();
                let value = DoubleBounds::parse(self.reader)?;
                if value.min.is_some_and(|v| v < 0.0) || value.max.is_some_and(|v| v < 0.0) {
                    return Err(self.rollback(
                        start,
                        "argument.entity.options.distance.negative",
                        vec![],
                    ));
                }
                self.distance = Some(value);
                self.world_limited = true;
            }
            "level" => {
                let start = self.reader.cursor();
                let value = IntBounds::parse(self.reader)?;
                if value.min.is_some_and(|v| v < 0) || value.max.is_some_and(|v| v < 0) {
                    return Err(self.rollback(
                        start,
                        "argument.entity.options.level.negative",
                        vec![],
                    ));
                }
                self.level = Some(value);
                self.includes_entities = false;
            }
            "x" | "y" | "z" | "dx" | "dy" | "dz" => {
                self.world_limited = true;
                let value = Some(self.reader.read_double()?);
                match key {
                    "x" => self.x = value,
                    "y" => self.y = value,
                    "z" => self.z = value,
                    "dx" => self.delta_x = value,
                    "dy" => self.delta_y = value,
                    _ => self.delta_z = value,
                }
            }
            "x_rotation" => self.rot_x = Some(FloatDegrees::parse(self.reader)?),
            "y_rotation" => self.rot_y = Some(FloatDegrees::parse(self.reader)?),
            "limit" => {
                let start = self.reader.cursor();
                let count = self.reader.read_int()?;
                if count < 1 {
                    return Err(self.rollback(
                        start,
                        "argument.entity.options.limit.toosmall",
                        vec![],
                    ));
                }
                self.max_results = count;
                self.limited = true;
            }
            "sort" => {
                let start = self.reader.cursor();
                let name = self.reader.read_unquoted_string();
                self.suggestions = SuggestState::Sort;
                self.order = match name.as_str() {
                    "nearest" => Order::Nearest,
                    "furthest" => Order::Furthest,
                    "random" => Order::Random,
                    "arbitrary" => Order::Arbitrary,
                    _ => {
                        return Err(self.rollback(
                            start,
                            "argument.entity.options.sort.irreversible",
                            vec![text_arg(name)],
                        ));
                    }
                };
                self.sorted = true;
            }
            "gamemode" => {
                self.suggestions = SuggestState::GameMode;
                let start = self.reader.cursor();
                let inverted = self.should_invert();
                if !self.gamemode_option.can_parse_element(inverted) {
                    return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("gamemode")]));
                }
                let name = self.reader.read_unquoted_string();
                let Some(mode) = GameMode::from_name(&name) else {
                    return Err(self.rollback(
                        start,
                        "argument.entity.options.mode.invalid",
                        vec![text_arg(name)],
                    ));
                };
                self.includes_entities = false;
                self.predicates
                    .push(SelectorPredicate::GameMode { mode, inverted });
                self.gamemode_option.mark_element(inverted);
            }
            "team" => {
                let start = self.reader.cursor();
                let inverted = self.should_invert();
                let name = self.reader.read_unquoted_string();
                if !self.team_option.can_parse_element(inverted) {
                    return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("team")]));
                }
                self.predicates
                    .push(SelectorPredicate::Team { name, inverted });
                self.team_option.mark_element(inverted);
            }
            "type" => self.parse_type()?,
            "tag" => {
                let inverted = self.should_invert();
                let tag = self.reader.read_unquoted_string();
                self.predicates
                    .push(SelectorPredicate::Tag { tag, inverted });
            }
            "nbt" => {
                let inverted = self.should_invert();
                let compound = parse_compound(self.reader)?;
                self.predicates
                    .push(SelectorPredicate::Nbt { compound, inverted });
            }
            "scores" => self.parse_scores()?,
            "advancements" => self.parse_advancements()?,
            _ => {
                let inverted = self.should_invert();
                let id = read_identifier(self.reader)?;
                self.predicates
                    .push(SelectorPredicate::LootPredicate { id, inverted });
            }
        }
        Ok(())
    }

    fn parse_type(&mut self) -> Result<(), CommandSyntaxError> {
        self.suggestions = SuggestState::Type;
        let start = self.reader.cursor();
        let inverted = self.should_invert();
        if self.is_tag() {
            if !self.type_option.can_parse_any_tag() {
                return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("type")]));
            }
            let tag = read_identifier(self.reader)?;
            if !self.type_option.can_parse_tag(&tag) {
                return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("type")]));
            }
            self.predicates.push(SelectorPredicate::TypeTag {
                tag: tag.clone(),
                inverted,
            });
            self.type_option.mark_tag(tag);
        } else {
            if !self.type_option.can_parse_element(inverted) {
                return Err(self.rollback(start, INAPPLICABLE, vec![text_arg("type")]));
            }
            let id = read_identifier(self.reader)?;
            if !plank_data::registry::name_in_version(ENTITY_TYPE_REGISTRY, id.as_str()) {
                return Err(self.rollback(
                    start,
                    "argument.entity.options.type.invalid",
                    vec![text_arg(id.to_string())],
                ));
            }
            if id.as_str() == PLAYER_TYPE && !inverted {
                self.includes_entities = false;
            }
            self.predicates.push(SelectorPredicate::Type {
                id: id.clone(),
                inverted,
            });
            if !inverted {
                self.entity_type = Some(id);
            }
            self.type_option.mark_element(inverted);
        }
        Ok(())
    }

    fn parse_scores(&mut self) -> Result<(), CommandSyntaxError> {
        let reader = &mut *self.reader;
        let mut expected: Vec<(String, IntBounds)> = Vec::new();
        reader.expect(u16::from(b'{'))?;
        reader.skip_whitespace();
        while reader.can_read() && reader.peek() != u16::from(b'}') {
            reader.skip_whitespace();
            let name = reader.read_unquoted_string();
            reader.skip_whitespace();
            reader.expect(u16::from(b'='))?;
            reader.skip_whitespace();
            let value = IntBounds::parse(reader)?;
            match expected.iter_mut().find(|(existing, _)| *existing == name) {
                Some(entry) => entry.1 = value,
                None => expected.push((name, value)),
            }
            reader.skip_whitespace();
            if reader.can_read() && reader.peek() == u16::from(b',') {
                reader.skip();
            }
        }
        reader.expect(u16::from(b'}'))?;
        if !expected.is_empty() {
            self.predicates.push(SelectorPredicate::Scores(expected));
        }
        self.scores_parsed = true;
        Ok(())
    }

    fn parse_advancements(&mut self) -> Result<(), CommandSyntaxError> {
        let reader = &mut *self.reader;
        let mut expected: Vec<(Identifier, AdvancementCheck)> = Vec::new();
        reader.expect(u16::from(b'{'))?;
        reader.skip_whitespace();
        while reader.can_read() && reader.peek() != u16::from(b'}') {
            reader.skip_whitespace();
            let name = read_identifier(reader)?;
            reader.skip_whitespace();
            reader.expect(u16::from(b'='))?;
            reader.skip_whitespace();
            let check = if reader.can_read() && reader.peek() == u16::from(b'{') {
                let mut criteria: Vec<(String, bool)> = Vec::new();
                reader.skip_whitespace();
                reader.expect(u16::from(b'{'))?;
                reader.skip_whitespace();
                while reader.can_read() && reader.peek() != u16::from(b'}') {
                    reader.skip_whitespace();
                    let criterion = reader.read_unquoted_string();
                    reader.skip_whitespace();
                    reader.expect(u16::from(b'='))?;
                    reader.skip_whitespace();
                    let value = reader.read_boolean()?;
                    match criteria
                        .iter_mut()
                        .find(|(existing, _)| *existing == criterion)
                    {
                        Some(entry) => entry.1 = value,
                        None => criteria.push((criterion, value)),
                    }
                    reader.skip_whitespace();
                    if reader.can_read() && reader.peek() == u16::from(b',') {
                        reader.skip();
                    }
                }
                reader.skip_whitespace();
                reader.expect(u16::from(b'}'))?;
                reader.skip_whitespace();
                AdvancementCheck::Criteria(criteria)
            } else {
                AdvancementCheck::Done(reader.read_boolean()?)
            };
            match expected.iter_mut().find(|(existing, _)| *existing == name) {
                Some(entry) => entry.1 = check,
                None => expected.push((name, check)),
            }
            reader.skip_whitespace();
            if reader.can_read() && reader.peek() == u16::from(b',') {
                reader.skip();
            }
        }
        reader.expect(u16::from(b'}'))?;
        if !expected.is_empty() {
            self.predicates
                .push(SelectorPredicate::Advancements(expected));
            self.includes_entities = false;
        }
        self.advancements_parsed = true;
        Ok(())
    }

    /// The suggestions for where parsing stopped (`fillSuggestions`); `names` are the names
    /// to offer for a player name (online player names).
    pub fn fill_suggestions(&self, builder: &SuggestionsBuilder, names: &[String]) -> Suggestions {
        let mut builder = builder.create_offset(self.reader.cursor());
        match self.suggestions {
            SuggestState::NameOrSelector => {
                suggest_strings(names, &mut builder);
                if self.allow_selectors {
                    fill_selector_suggestions(&mut builder);
                }
            }
            SuggestState::Name => {
                let mut sub = builder.create_offset(self.start_position);
                suggest_strings(names, &mut sub);
                builder.add(&sub);
            }
            SuggestState::Selector => {
                let mut sub = builder.create_offset(builder.start().saturating_sub(1));
                fill_selector_suggestions(&mut sub);
                builder.add(&sub);
            }
            SuggestState::OpenOptions => {
                builder.suggest("[");
            }
            SuggestState::OptionsKeyOrClose => {
                builder.suggest("]");
                self.suggest_option_names(&mut builder);
            }
            SuggestState::OptionsKey => self.suggest_option_names(&mut builder),
            SuggestState::OptionsNextOrClose => {
                builder.suggest(",");
                builder.suggest("]");
            }
            SuggestState::Nothing => {}
            SuggestState::Sort => {
                suggest_strings(["nearest", "furthest", "random", "arbitrary"], &mut builder);
            }
            SuggestState::GameMode => self.suggest_game_modes(&mut builder),
            SuggestState::Type => self.suggest_types(&mut builder),
        }
        builder.build()
    }

    fn suggest_option_names(&self, builder: &mut SuggestionsBuilder) {
        let prefix = builder.remaining_lower_case().to_owned();
        for key in &OPTIONS {
            if self.can_use(key) && key.starts_with(&prefix) {
                builder.suggest_with_tooltip(
                    format!("{key}="),
                    Some(super::translatable_message(
                        &format!("argument.entity.options.{key}.description"),
                        &[],
                    )),
                );
            }
        }
    }

    fn suggest_game_modes(&self, builder: &mut SuggestionsBuilder) {
        let mut prefix = builder.remaining_lower_case().to_owned();
        let mut add_normal = self.gamemode_option.can_parse_positive();
        let mut add_inverted = self.gamemode_option.can_parse_negative();
        if let Some(rest) = prefix.strip_prefix('!') {
            add_normal = false;
            prefix = rest.to_owned();
        } else if !prefix.is_empty() {
            add_inverted = false;
        }
        for mode in ["survival", "creative", "adventure", "spectator"] {
            if mode.starts_with(&prefix) {
                if add_inverted {
                    builder.suggest(format!("!{mode}"));
                }
                if add_normal {
                    builder.suggest(mode);
                }
            }
        }
    }

    fn suggest_types(&self, builder: &mut SuggestionsBuilder) {
        let types = plank_data::registry::static_registry(ENTITY_TYPE_REGISTRY)
            .map_or(&[][..], |registry| registry.entries);
        if self.type_option.can_parse_negative() {
            suggest_resources_prefixed(types.iter().copied(), builder, "!");
        }
        if self.type_option.can_parse_positive() {
            suggest_resources(types.iter().copied(), builder);
        }
        if self.type_option.can_parse_any_tag() {
            let tags: Vec<&str> =
                plank_data::tags::canonical_network_tags(plank_data::game_data::current())
                    .iter()
                    .find(|tags| tags.registry == ENTITY_TYPE_REGISTRY)
                    .map_or_else(Vec::new, |tags| {
                        tags.tags.iter().map(|tag| tag.name).collect()
                    });
            let allowed: Vec<&str> = tags
                .into_iter()
                .filter(|tag| {
                    Identifier::parse(tag).is_ok_and(|id| self.type_option.can_parse_tag(&id))
                })
                .collect();
            if !allowed.is_empty() {
                suggest_resources_prefixed(allowed.iter().copied(), builder, "#");
                suggest_resources_prefixed(allowed.iter().copied(), builder, "!#");
            }
        }
    }
}

const INAPPLICABLE: &str = "argument.entity.options.inapplicable";

fn player_type() -> Option<Identifier> {
    Identifier::parse(PLAYER_TYPE).ok()
}

fn unterminated(reader: &StringReader) -> CommandSyntaxError {
    command_error("argument.entity.options.unterminated", Vec::new()).with_context(reader)
}

fn create_aabb(x: f64, y: f64, z: f64) -> Aabb {
    let low = |v: f64| if v < 0.0 { v } else { 0.0 };
    let high = |v: f64| if v < 0.0 { 0.0 } else { v } + 1.0;
    Aabb {
        min: Vec3::new(low(x), low(y), low(z)),
        max: Vec3::new(high(x), high(y), high(z)),
    }
}

fn fill_selector_suggestions(builder: &mut SuggestionsBuilder) {
    for (selector, key) in [
        ("@p", "argument.entity.selector.nearestPlayer"),
        ("@a", "argument.entity.selector.allPlayers"),
        ("@r", "argument.entity.selector.randomPlayer"),
        ("@s", "argument.entity.selector.self"),
        ("@e", "argument.entity.selector.allEntities"),
        ("@n", "argument.entity.selector.nearestEntity"),
    ] {
        builder.suggest_with_tooltip(selector, Some(super::translatable_message(key, &[])));
    }
}

/// `TagParser.parseCompoundAsArgument` over the reader: an SNBT compound at the cursor.
pub(crate) fn parse_compound(reader: &mut StringReader) -> Result<Compound, CommandSyntaxError> {
    match plank_nbt::snbt::parse_compound_prefix(reader.units(), reader.cursor()) {
        Ok((compound, end)) => {
            reader.set_cursor(end);
            Ok(compound)
        }
        Err(error) => Err(snbt_error(reader, &error)),
    }
}

/// Converts an SNBT error into a command error at its position in `reader`'s input.
pub(crate) fn snbt_error(
    reader: &StringReader,
    error: &plank_nbt::snbt::SnbtError,
) -> CommandSyntaxError {
    use plank_nbt::snbt::SnbtErrorKind;
    let base = match &error.kind {
        SnbtErrorKind::LiteralIncorrect(expected) => {
            plank_brigadier::built_in::literal_incorrect(expected)
        }
        kind => command_error(
            kind.translation_key(),
            kind.args().into_iter().map(MessageArg::Text).collect(),
        ),
    };
    base.with_input(reader.string(), error.cursor)
}

#[cfg(test)]
mod tests;
