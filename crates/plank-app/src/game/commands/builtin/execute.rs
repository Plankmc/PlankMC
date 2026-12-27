//! `/execute` (level 2; vanilla `ExecuteCommand`): `run`, `as`, `at`, `positioned`,
//! `rotated`, `anchored`, `align`, `facing`, `in`, `store`, `summon`, `on` and the `if`/`unless`
//! conditions (block, biome, loaded, dimension, score, blocks, entity, data, items,
//! stopwatch and predicate; `function` is not there).
//!
//! Every subcommand is a Brigadier redirect back to the `execute` node, as in vanilla's tree,
//! and `run` redirects to the root. The redirects that depend on the game (`as`, `at` and the
//! selectors they take, `in` and the loaded levels) are game modifiers
//! (`BuilderExt::fork_game` and `BuilderExt::redirect_game`); the dispatcher runs them with
//! the game state, one source per entity for the forks (`as` and `at` run for every match; a
//! fork drops its failures and a fork without sources ends the command with result 0).
//!
//! * `as <targets>` runs as each entity: the source's entity and names change, the position,
//!   rotation and level do not;
//! * `at <targets>` runs at each entity's level, position and rotation (and as the same
//!   entity as before);
//! * `positioned <pos>` sets the position (and resets the anchor to the feet), `positioned as
//!   <targets>` takes it from each entity;
//! * `rotated <rot>` sets the rotation, `rotated as <targets>` takes it from each entity;
//! * `in <dimension>` sets the level (`argument.dimension.invalid` for one that is not
//!   loaded) and scales x/z by the dimension coordinate-scale ratio.
//!
//! A command at the end of the chain runs in its source's level.

use std::sync::Arc;

use plank_brigadier::arguments::{double_arg, get_double, word};
use plank_brigadier::{
    ArgumentBuilder, CommandSyntaxError, MessageArg, NodeId, Requirement, argument, literal,
};
use plank_game::enchant::condition::{EntityFacts, PlayerFactsPart, player_type};
use plank_game::enchant::location::facts_from_world;
use plank_game::entity::{EntityKind, EntityRef, mount};
use plank_game::loot::eval::{EntityRoll, LootContext, test_with_entity};
use plank_game::world::BlockWorld;
use plank_nbt::Tag;
use plank_ports::LevelId;

use plank_types::text::TranslationArg;
use plank_types::{BlockPos, ChunkPos, Identifier, TextComponent, Vec3};

use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    BlockPosArgument, BlockPredicate, BlockPredicateArgument, Coordinates, DimensionArgument,
    DimensionId, DoubleBounds, EntityAnchorArgument, EntityArgument, EntitySelector,
    FloatRangeArgument, HeightmapTypeArgument, IdentifierArgument, IntBounds, IntRangeArgument,
    ItemPredicate, ItemPredicateArgument, LootPredicateArgument, LootPredicateValue, NbtPath,
    NbtPathArgument, ObjectiveArgument, ResourceArgument, ResourceOrTagArgument, ResourceOrTagRef,
    ResourceRef, RotationArgument, ScoreHolderArgument, ScoreHolderName, SlotSourceArgument,
    SlotSourceValue, SwizzleArgument, Vec3Argument, command_error, score_holder_names,
    score_holder_suggestions, suggest_resources,
};
use crate::game::commands::builtin::data::Target;
use crate::game::commands::tree::named_provider;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    Anchor, BuilderExt, CommandRegistry, CommandSource, Context, Exec, command_error_key,
    command_error_key_with,
};
use crate::game::entities::{SelectorTarget, SummonError};

use super::item::{self, Access as ItemAccess};
use super::setblock::loaded_block_pos;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// What an entity target gives a source: its level, position (feet) and rotation as `(pitch,
/// yaw)`.
fn placement(target: &SelectorTarget) -> (LevelId, Vec3, (f32, f32)) {
    match target {
        SelectorTarget::Player(player) => (player.level, player.pos, player.rot),
        SelectorTarget::Entity(entity) => (entity.level, entity.pos, entity.rot),
    }
}

/// `EntityArgument.getOptionalEntities`: the targets of the selector in `argument` (the
/// official node names it `entities` for `if|unless entity`, `targets` for `as` and
/// `facing entity`), possibly none.
fn optional_entities(
    context: &Context,
    exec: &mut Exec<'_>,
    argument: &str,
) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(argument)?.clone();
    let source = context.source().clone();
    let state = exec.state();
    let entities = state.command_entities_for(&selector, &source);
    selector.find_targets(&source, &StateWorld::new(state), &entities)
}

/// `CommandSourceStack.withEntity`: the entity runs the command and gives it its names; the
/// output stays with the original sender.
fn with_entity(source: &CommandSource, target: &SelectorTarget) -> CommandSource {
    let mut source = source.clone();
    match target {
        SelectorTarget::Player(player) => {
            source.entity = Some(player.connection);
            source.store_entity = None;
            source.text_name.clone_from(&player.name);
            source.display_name = player.display_name.clone();
        }
        SelectorTarget::Entity(entity) => {
            source.entity = None;
            source.store_entity = Some(entity.id);
            source.text_name.clone_from(&entity.name);
            source.display_name = entity.display_name.clone();
        }
    }
    source
}

/// `at`: the entity's level, position and rotation.
fn at_entity(source: &CommandSource, target: &SelectorTarget) -> CommandSource {
    let (level, pos, rot) = placement(target);
    let mut source = source.clone();
    source.level = level;
    source.pos = pos;
    source.rot = rot;
    source
}

/// `positioned as`: the entity's position.
fn positioned_as(source: &CommandSource, target: &SelectorTarget) -> CommandSource {
    let mut source = source.clone();
    source.pos = placement(target).1;
    source
}

/// `rotated as`: the entity's rotation.
fn rotated_as(source: &CommandSource, target: &SelectorTarget) -> CommandSource {
    let mut source = source.clone();
    source.rot = placement(target).2;
    source
}

/// The `<targets>` argument node whose fork maps every target to a source.
fn fork_targets(
    registry: &mut CommandRegistry,
    execute: NodeId,
    modify: fn(&CommandSource, &SelectorTarget) -> CommandSource,
) -> ArgumentBuilder<CommandSource> {
    argument("targets", EntityArgument::entities()).fork_game(
        registry,
        execute,
        move |context, exec| {
            let targets = optional_entities(context, exec, "targets")?;
            Ok(targets
                .iter()
                .map(|target| modify(context.source(), target))
                .collect())
        },
    )
}

/// A comparison of two scores (`ExecuteCommand`'s score comparators).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Compare {
    /// `<`.
    Lt,
    /// `<=`.
    Le,
    /// `=`.
    Eq,
    /// `>=`.
    Ge,
    /// `>`.
    Gt,
}

impl Compare {
    /// Every comparator, in vanilla's order.
    const ALL: [Self; 5] = [Self::Lt, Self::Le, Self::Eq, Self::Ge, Self::Gt];

    /// The command literal.
    const fn name(self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Le => "<=",
            Self::Eq => "=",
            Self::Ge => ">=",
            Self::Gt => ">",
        }
    }

    /// Whether `left <op> right` holds.
    const fn test(self, left: i32, right: i32) -> bool {
        match self {
            Self::Lt => left < right,
            Self::Le => left <= right,
            Self::Eq => left == right,
            Self::Ge => left >= right,
            Self::Gt => left > right,
        }
    }
}

/// The first entity an entity argument matches (`EntityArgument.getEntities`' first).
fn first_entity(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<Option<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>(name)?.clone();
    let source = context.source().clone();
    let state = exec.state();
    let entities = state.command_entities_for(&selector, &source);
    let found = selector.find_targets(&source, &StateWorld::new(state), &entities)?;
    Ok(found.into_iter().next())
}

/// A target's score holder name.
fn holder_name(target: &SelectorTarget) -> &str {
    match target {
        SelectorTarget::Player(player) => &player.name,
        SelectorTarget::Entity(entity) => &entity.name,
    }
}

/// The NBT numeric type `execute store ... <path> <type> <scale>` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreKind {
    Byte,
    Short,
    Int,
    Long,
    Float,
    Double,
}

impl StoreKind {
    /// Every type, in vanilla's order.
    const ALL: [Self; 6] = [
        Self::Byte,
        Self::Short,
        Self::Int,
        Self::Long,
        Self::Float,
        Self::Double,
    ];

    /// The command literal.
    const fn name(self) -> &'static str {
        match self {
            Self::Byte => "byte",
            Self::Short => "short",
            Self::Int => "int",
            Self::Long => "long",
            Self::Float => "float",
            Self::Double => "double",
        }
    }

    /// The tag of `value` scaled, with Java's narrowing casts: a double narrows to the
    /// integer type by saturating (NaN to 0) and then wrapping to the type's width, so a
    /// byte is `(byte)(int)(value * scale)`, not a saturating float-to-byte cast.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "vanilla casts the scaled result to the NBT type"
    )]
    fn tag(self, value: i32, scale: f64) -> Tag {
        let scaled = f64::from(value) * scale;
        match self {
            Self::Byte => Tag::Byte((scaled as i32) as i8),
            Self::Short => Tag::Short((scaled as i32) as i16),
            Self::Int => Tag::Int(scaled as i32),
            Self::Long => Tag::Long(scaled as i64),
            Self::Float => Tag::Float(scaled as f32),
            Self::Double => Tag::Double(scaled),
        }
    }
}

/// Where an `execute store` stage writes the nested command's outcome.
#[derive(Clone)]
#[allow(
    clippy::large_enum_variant,
    reason = "one store target per command execution"
)]
enum StoreTarget {
    Score {
        /// The holders resolved when the store stage ran (`*` is the tracked holders at
        /// that moment, like vanilla's captured collection).
        names: Vec<ScoreHolderName>,
        objective: String,
    },
    Bossbar {
        id: String,
        /// `value` when true, `max` otherwise.
        value: bool,
    },
    Data {
        /// The level of the stage's source: a block target is read and written there
        /// (vanilla holds the block entity itself).
        level: LevelId,
        target: Target,
        path: NbtPath,
        kind: StoreKind,
        scale: f64,
    },
}

impl StoreTarget {
    /// Writes the outcome: the command's result for `store result`, 1/0 for `store success`
    /// (vanilla's callbacks). A write that fails is ignored, like vanilla's caught errors.
    fn apply(
        &self,
        state: &mut crate::game::ServerState,
        store_result: bool,
        success: bool,
        result: i32,
    ) {
        let value = if store_result {
            result
        } else {
            i32::from(success)
        };
        match self {
            Self::Score { names, objective } => {
                // `getOrCreatePlayerScore` creates the entry (0, locked) even when the
                // objective is read-only; `ScoreAccess.set` then refuses by throwing, and
                // the dispatcher reports it after the command (see `run_chain`).
                let read_only = state
                    .scoreboard
                    .board
                    .objective(objective)
                    .is_some_and(|o| state.scoreboard.criteria_read_only(&o.criteria));
                let auto_update = state
                    .scoreboard
                    .board
                    .objective(objective)
                    .is_some_and(|o| o.display_auto_update);
                if read_only {
                    if let Some(first) = names.first() {
                        let _ = state.scoreboard_change().score_mut(objective, &first.name);
                    }
                    state.store_readonly_error = true;
                    return;
                }
                for holder in names.clone() {
                    let name = &holder.name;
                    let packet = {
                        let board = state.scoreboard_change();
                        match board.score_mut(objective, name) {
                            Some(score) => {
                                crate::game::scoreboard::auto_update_score_display(
                                    score,
                                    auto_update,
                                    holder.display_name.as_ref(),
                                );
                                score.value = value;
                                Some(crate::game::scoreboard::score_packet(
                                    name, objective, score,
                                ))
                            }
                            None => None,
                        }
                    };
                    if let Some(packet) = packet {
                        state.broadcast_score(&packet);
                    }
                }
            }
            Self::Bossbar {
                id,
                value: into_value,
            } => {
                let Some(mut bar) = state.custom_bossbars.remove(id) else {
                    return;
                };
                if *into_value {
                    bar.set_value(value);
                } else {
                    bar.set_max(value);
                }
                crate::game::boss::BossTracker.send(&mut bar.event, &mut state.players);
                state.custom_bossbars.insert(id.clone(), bar);
            }
            Self::Data {
                level,
                target,
                path,
                kind,
                scale,
            } => {
                let write = |state: &mut crate::game::ServerState| {
                    let Ok(data) = target.get_data(state) else {
                        return;
                    };
                    let mut root = Tag::Compound(data);
                    if path.set(&mut root, &kind.tag(value, *scale)).is_err() {
                        return;
                    }
                    if let Tag::Compound(data) = root {
                        let _ = target.set_data(state, data);
                    }
                };
                // A block is in the level of the stage; an entity is found in its own.
                if matches!(target, Target::Block(_)) {
                    let _ = state.in_level(*level, false, write);
                } else {
                    write(state);
                }
            }
        }
    }
}

/// One store stage: where to write and whether it writes the result or the success count.
#[derive(Clone)]
struct Store {
    target: StoreTarget,
    store_result: bool,
}

impl Store {
    /// The source with this stage's callback chained on.
    fn source(&self, source: &CommandSource) -> CommandSource {
        let store = self.clone();
        source.clone().with_callback(move |state, success, result| {
            store
                .target
                .apply(state, store.store_result, success, result);
        })
    }
}

/// The `argument.objective.notFound` error of an objective that does not exist.
fn objective_not_found(name: &str) -> CommandSyntaxError {
    command_error_key_with(
        "arguments.objective.notFound",
        vec![TranslationArg::Component(TextComponent::text(
            name.to_owned(),
        ))],
    )
}

/// The `commands.bossbar.unknown` error of a boss bar that does not exist.
fn bossbar_unknown(id: &str) -> CommandSyntaxError {
    command_error_key_with(
        "commands.bossbar.unknown",
        vec![TranslationArg::Component(TextComponent::text(
            id.to_owned(),
        ))],
    )
}

/// `store result|success <...>`, each branch a redirect that gives the source its callback.
fn store_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    store_result: bool,
) -> ArgumentBuilder<CommandSource> {
    let score = literal("score").then(
        argument("targets", ScoreHolderArgument::multiple())
            .suggests_shared(score_holder_suggestions())
            .then(argument("objective", ObjectiveArgument).redirect_game(
                registry,
                execute,
                move |context, exec| {
                    let source = exec.source().clone();
                    let names = {
                        let state = exec.state();
                        let entities = state.command_entities();
                        score_holder_names(
                            context,
                            &source,
                            &StateWorld::new(state),
                            &entities,
                            "targets",
                            true,
                        )?
                    };
                    let objective = context.argument::<String>("objective")?.clone();
                    if exec
                        .state()
                        .scoreboard
                        .board
                        .objective(&objective)
                        .is_none()
                    {
                        return Err(objective_not_found(&objective));
                    }
                    let store = Store {
                        target: StoreTarget::Score { names, objective },
                        store_result,
                    };
                    Ok(store.source(context.source()))
                },
            )),
    );
    let bossbar = literal("bossbar").then(
        argument("id", IdentifierArgument)
            .suggests_shared(super::admin_common::suggest_from(|data| {
                data.bossbars.clone()
            }))
            .then(
                literal("value").redirect_game(registry, execute, move |context, exec| {
                    bossbar_store(context, exec, store_result, true)
                }),
            )
            .then(
                literal("max").redirect_game(registry, execute, move |context, exec| {
                    bossbar_store(context, exec, store_result, false)
                }),
            ),
    );
    let block = literal("block").then(store_data_node(
        registry,
        execute,
        store_result,
        argument("target", BlockPosArgument),
        super::data::block_access,
    ));
    let entity = literal("entity").then(store_data_node(
        registry,
        execute,
        store_result,
        argument("target", EntityArgument::entity()),
        super::data::entity_access,
    ));
    let storage = literal("storage").then(store_data_node(
        registry,
        execute,
        store_result,
        argument("target", IdentifierArgument).suggests_shared(super::data::storage_suggestions()),
        super::data::storage_access,
    ));
    literal(if store_result { "result" } else { "success" })
        .then(score)
        .then(bossbar)
        .then(block)
        .then(entity)
        .then(storage)
}

/// The modifier of a `store ... bossbar <id> value|max` branch.
fn bossbar_store(
    context: &Context,
    exec: &mut Exec<'_>,
    store_result: bool,
    value: bool,
) -> Result<CommandSource, CommandSyntaxError> {
    let id = context.argument::<Identifier>("id")?.to_string();
    if !exec.state().custom_bossbars.contains_key(&id) {
        return Err(bossbar_unknown(&id));
    }
    let store = Store {
        target: StoreTarget::Bossbar { id, value },
        store_result,
    };
    Ok(store.source(context.source()))
}

/// A `store ... block|entity|storage <target> <path> <type> <scale>` branch: the target
/// argument is `target`, followed by the path and every numeric type.
fn store_data_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    store_result: bool,
    target: ArgumentBuilder<CommandSource>,
    access: super::data::Access,
) -> ArgumentBuilder<CommandSource> {
    let mut path = argument("path", NbtPathArgument);
    for kind in StoreKind::ALL {
        path = path.then(
            literal(kind.name()).then(argument("scale", double_arg()).redirect_game(
                registry,
                execute,
                move |context, exec| {
                    let target = access(context, exec, "target")?;
                    // The data accessor is created now: a missing block entity or entity
                    // fails here, like vanilla's provider.
                    let _ = target.get_data(exec.state())?;
                    let path = context.argument::<NbtPath>("path")?.clone();
                    let scale = get_double(context, "scale")?;
                    let store = Store {
                        target: StoreTarget::Data {
                            level: context.source().level,
                            target,
                            path,
                            kind,
                            scale,
                        },
                        store_result,
                    };
                    Ok(store.source(context.source()))
                },
            )),
        );
    }
    target.then(path)
}

/// Maps a summon refusal to its command error.
fn summon_error(error: SummonError) -> CommandSyntaxError {
    match error {
        SummonError::Failed => command_error_key("commands.summon.failed", Vec::new()),
        SummonError::DuplicateUuid => command_error_key("commands.summon.failed.uuid", Vec::new()),
        SummonError::InvalidPosition => {
            command_error_key("commands.summon.invalidPosition", Vec::new())
        }
    }
}

/// `SuggestionProviders.SUMMONABLE_ENTITIES`: every entity type id.
fn summonable_entities() -> plank_brigadier::SuggestionProvider<CommandSource> {
    named_provider("summonable_entities", |_, mut builder| {
        if let Some(registry) = plank_data::registry::static_registry("minecraft:entity_type") {
            suggest_resources(registry.entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    })
}

/// `execute summon <entity>`: summons at the source's position with no NBT and continues as
/// the new entity.
fn summon_node(registry: &mut CommandRegistry, execute: NodeId) -> ArgumentBuilder<CommandSource> {
    let Ok(entity_types) = Identifier::minecraft("entity_type") else {
        return literal("summon");
    };
    literal("summon").then(
        argument("entity", ResourceArgument::new(entity_types))
            .suggests_shared(summonable_entities())
            .redirect_game(registry, execute, |context, exec| {
                let entity = context.argument::<ResourceRef>("entity")?.id.clone();
                let name = entity.as_str();
                if !plank_data::entities::entity_type_named(name)
                    .is_some_and(|kind| kind.summonable)
                {
                    return Err(command_error(
                        "entity.not_summonable",
                        vec![MessageArg::Text(entity.to_string())],
                    ));
                }
                let pos = context.source().pos;
                let id = exec
                    .state()
                    .summon_entity(name, pos, None)
                    .map_err(summon_error)?;
                let target = exec
                    .state()
                    .selector_target_by_id(id)
                    .ok_or_else(|| command_error_key("commands.summon.failed", Vec::new()))?;
                Ok(with_entity(context.source(), &target))
            }),
    )
}

/// An entity relation of `execute on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Relation {
    Attacker,
    Controller,
    Leasher,
    Origin,
    Owner,
    Passengers,
    Target,
    Vehicle,
}

impl Relation {
    /// Every relation, in vanilla's registration order.
    const ALL: [Self; 8] = [
        Self::Owner,
        Self::Leasher,
        Self::Target,
        Self::Attacker,
        Self::Vehicle,
        Self::Controller,
        Self::Origin,
        Self::Passengers,
    ];

    /// The command literal.
    const fn name(self) -> &'static str {
        match self {
            Self::Attacker => "attacker",
            Self::Controller => "controller",
            Self::Leasher => "leasher",
            Self::Origin => "origin",
            Self::Owner => "owner",
            Self::Passengers => "passengers",
            Self::Target => "target",
            Self::Vehicle => "vehicle",
        }
    }
}

/// The level the source's entity is in.
fn level_of_source_entity(
    source: &CommandSource,
    state: &mut crate::game::ServerState,
) -> Option<LevelId> {
    match (source.entity, source.store_entity) {
        (Some(connection), _) => state.player_level(connection),
        (None, Some(id)) => state
            .command_entities()
            .into_iter()
            .find(|entity| entity.id == id)
            .map(|entity| entity.level),
        _ => None,
    }
}

/// The entity id a source runs as: a player's entity id, or the stored entity.
fn source_entity_id(source: &CommandSource, state: &crate::game::ServerState) -> Option<i32> {
    match (source.entity, source.store_entity) {
        (Some(connection), _) => state
            .players
            .get(&connection)
            .map(crate::game::player::Player::entity_id),
        (None, Some(id)) => Some(id),
        _ => None,
    }
}

/// The entity id of UUID `uuid`: a player or a stored entity.
fn id_of_uuid(state: &crate::game::ServerState, uuid: u128) -> Option<i32> {
    state
        .players
        .values()
        .find(|player| player.uuid().as_u128() == uuid)
        .map(crate::game::player::Player::entity_id)
        .or_else(|| {
            state
                .block_changes
                .context
                .entities
                .iter()
                .find(|entity| entity.base.uuid == uuid)
                .map(|entity| entity.base.id)
        })
}

/// The entity id of the player with UUID `uuid` while it is in the level worked on.
fn player_in_level(state: &crate::game::ServerState, uuid: u128) -> Option<i32> {
    state
        .players
        .values()
        .find(|player| {
            player.uuid().as_u128() == uuid
                && player.level() == state.world.level
                && !player.is_disconnected()
                && !player.body_removed()
        })
        .map(crate::game::player::Player::entity_id)
}

/// The entity ids related to `id` by `relation`, in vanilla's order (empty when the source
/// entity has no such relation, or the related entity is gone). A player source has a
/// vehicle, passengers and a last attacker (from its last damage source); the other
/// relations read the stored entity: `owner` only for the ownable kinds, `origin` only for
/// projectiles and evoker fangs, `attacker` the last mob (or player) that hurt it
/// (`getLastAttacker` is `getLastHurtByMob`), `target` and `leasher` for mobs. An
/// interaction's `attacker` and `target` are the players of its last attack and last use.
#[allow(
    clippy::too_many_lines,
    reason = "a player's relations, then one arm per relation of a stored entity"
)]
fn related_entity_ids(
    state: &mut crate::game::ServerState,
    id: i32,
    relation: Relation,
    player: Option<plank_ports::ConnectionId>,
) -> Vec<i32> {
    // A player source: its vehicle, who rides it, and who last hurt it.
    if let Some(connection) = player
        && state
            .players
            .get(&connection)
            .is_some_and(|p| p.entity_id() == id)
    {
        return match relation {
            Relation::Vehicle => state
                .players
                .get(&connection)
                .and_then(crate::game::player::Player::vehicle)
                .into_iter()
                .collect(),
            Relation::Passengers => state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| entity.base.vehicle == Some(id))
                .map(|entity| entity.base.id)
                .collect(),
            Relation::Attacker => {
                // `getLastHurtByMob` expires 100 ticks after the hurt (the living tick
                // clears it), so an older attacker is no relation at all.
                let game_time = state.game_time();
                state
                    .players
                    .get(&connection)
                    .and_then(|p| {
                        p.living().last_damage.as_ref().and_then(|(source, stamp)| {
                            (game_time - *stamp <= 100)
                                .then(|| source.causing.or(source.direct))
                                .flatten()
                        })
                    })
                    .map(EntityRef::id)
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        };
    }
    // The player of an interaction's click, which counts while it is in this level.
    let mut clicker = None;
    let (mut ids, uuid) = {
        let world = state.level_blocks();
        let world_ref: &dyn plank_game::world::BlockWorld = world.as_dyn();
        let Some(entity) = world_ref.context_ref().entities.get(id) else {
            return Vec::new();
        };
        let mut uuid = None;
        let ids = match relation {
            Relation::Vehicle => entity.base.vehicle.into_iter().collect::<Vec<_>>(),
            Relation::Passengers => entity.base.passenger_ids.clone(),
            Relation::Controller => mount::controlling_passenger(world_ref, id)
                .into_iter()
                .collect(),
            Relation::Target => match &entity.kind {
                EntityKind::Mob(mob) => mob.mob.target.map(EntityRef::id).into_iter().collect(),
                EntityKind::Interaction(interaction) => {
                    clicker = interaction.interaction.map(|click| click.player);
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Relation::Attacker => match &entity.kind {
                EntityKind::Mob(mob) => mob
                    .mob
                    .last_hurt_by_mob
                    .filter(|_| entity.base.tick_count - mob.mob.last_hurt_by_mob_stamp <= 100)
                    .map(|(target, _)| target.id())
                    .into_iter()
                    .collect(),
                EntityKind::Interaction(interaction) => {
                    clicker = interaction.attack.map(|click| click.player);
                    Vec::new()
                }
                _ => Vec::new(),
            },
            Relation::Leasher => {
                if let EntityKind::Mob(mob) = &entity.kind {
                    uuid = mob
                        .mob
                        .leash
                        .as_ref()
                        .and_then(plank_game::entity::leash::LeashData::entity_holder);
                }
                Vec::new()
            }
            Relation::Owner => {
                if let EntityKind::Mob(mob) = &entity.kind {
                    uuid = mob.owner_uuid();
                }
                Vec::new()
            }
            Relation::Origin => {
                uuid = match &entity.kind {
                    EntityKind::Projectile(projectile) => projectile.common.owner,
                    EntityKind::Fangs(fangs) => fangs.owner,
                    _ => None,
                };
                Vec::new()
            }
        };
        (ids, uuid)
    };
    ids.extend(clicker.and_then(|uuid| player_in_level(state, uuid)));
    if let Some(uuid) = uuid
        && let Some(owner) = id_of_uuid(state, uuid)
    {
        ids.push(owner);
    }
    ids
}

/// One `on <relation>` branch: a fork continuing as each related entity.
fn relation_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    relation: Relation,
) -> ArgumentBuilder<CommandSource> {
    literal(relation.name()).fork_game(registry, execute, move |context, exec| {
        let source = context.source().clone();
        let Some(id) = source_entity_id(&source, exec.state()) else {
            return Ok(Vec::new());
        };
        // The relation is the entity's own, whatever level the source is in.
        let level = level_of_source_entity(&source, exec.state()).unwrap_or(source.level);
        super::super::level_change::with_level(exec, level, |exec| {
            let ids = related_entity_ids(exec.state(), id, relation, source.entity);
            let targets: Vec<SelectorTarget> = ids
                .into_iter()
                .filter_map(|id| target_by_entity_id(exec.state(), id))
                .collect();
            // Vanilla's unpackers drop removed entities (and the dead are cleared from the
            // last-attacker memory by the tick): only living related entities continue.
            let targets: Vec<SelectorTarget> = targets
                .into_iter()
                .filter(|target| match target {
                    SelectorTarget::Player(player) => exec
                        .state()
                        .players
                        .get(&player.connection)
                        .is_some_and(|p| !p.is_dead()),
                    SelectorTarget::Entity(entity) => entity.alive,
                })
                .collect();
            Ok(targets
                .iter()
                .map(|target| with_entity(&source, target))
                .collect())
        })
    })
}

/// The selector target of entity id `id`, a player or a stored entity.
fn target_by_entity_id(state: &mut crate::game::ServerState, id: i32) -> Option<SelectorTarget> {
    let connection = state
        .players
        .iter()
        .find(|(_, player)| player.entity_id() == id)
        .map(|(connection, _)| *connection);
    if let Some(connection) = connection {
        return StateWorld::new(state)
            .players()
            .into_iter()
            .find(|player| player.connection == connection)
            .map(SelectorTarget::Player);
    }
    state.selector_target_by_id(id)
}

/// A condition evaluated with the game.
type Condition =
    Arc<dyn Fn(&Context, &mut Exec<'_>) -> Result<bool, CommandSyntaxError> + Send + Sync>;

/// A count evaluated with the game (the numeric conditions).
type Counter =
    Arc<dyn Fn(&Context, &mut Exec<'_>) -> Result<i32, CommandSyntaxError> + Send + Sync>;

fn pass() -> TextComponent {
    TextComponent::translatable("commands.execute.conditional.pass", Vec::new())
}

fn pass_count(count: i32) -> TextComponent {
    TextComponent::translatable_with(
        "commands.execute.conditional.pass_count",
        vec![TranslationArg::Int(count)],
    )
}

fn conditional_failed() -> CommandSyntaxError {
    command_error_key("commands.execute.conditional.fail", Vec::new())
}

fn conditional_failed_count(count: i32) -> CommandSyntaxError {
    command_error_key_with(
        "commands.execute.conditional.fail_count",
        vec![TranslationArg::Int(count)],
    )
}

/// `argument` with a fork back to `execute` when `condition` equals `expected`, and an
/// executable at its end that reports the pass or fails (vanilla's `addConditional`).
fn boolean_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    argument: ArgumentBuilder<CommandSource>,
    expected: bool,
    condition: Condition,
) -> ArgumentBuilder<CommandSource> {
    let fork = Arc::clone(&condition);
    let argument = argument.fork_game(registry, execute, move |context, exec| {
        Ok(if fork(context, exec)? == expected {
            vec![context.source().clone()]
        } else {
            Vec::new()
        })
    });
    argument.runs(registry, move |context, exec| {
        if condition(context, exec)? == expected {
            exec.success(pass(), false);
            Ok(1.into())
        } else {
            Err(conditional_failed())
        }
    })
}

/// The numeric form: the fork passes when `count > 0` equals `expected`; the executable
/// reports the count for `if` or fails with it for `unless`.
fn numeric_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    argument: ArgumentBuilder<CommandSource>,
    expected: bool,
    count: Counter,
) -> ArgumentBuilder<CommandSource> {
    let fork = Arc::clone(&count);
    let argument = argument.fork_game(registry, execute, move |context, exec| {
        Ok(if (fork(context, exec)? > 0) == expected {
            vec![context.source().clone()]
        } else {
            Vec::new()
        })
    });
    argument.runs(registry, move |context, exec| {
        let count = count(context, exec)?;
        match (expected, count) {
            (true, 1..) => {
                exec.success(pass_count(count), false);
                Ok(count.into())
            }
            (false, 0) => {
                exec.success(pass(), false);
                Ok(1.into())
            }
            (true, _) => Err(conditional_failed()),
            (false, _) => Err(conditional_failed_count(count)),
        }
    })
}

/// `Level.getBiome(pos)` as its `minecraft:worldgen/biome` registry id: the zoomed block
/// biome of a loaded position (`None` for an unloaded chunk or a height outside the world).
fn biome_at(world: &dyn plank_game::world::BlockWorld, pos: BlockPos) -> Option<u32> {
    plank_game::environment::biome_zoom::loaded_biome(world, pos)
}

/// Whether a biome id matches an id or a tag of the biome registry.
fn biome_matches(wanted: &ResourceOrTagRef, id: u32) -> bool {
    let Some(registry) = plank_data::registry::synced_registry("minecraft:worldgen/biome") else {
        return false;
    };
    if wanted.tag {
        plank_data::tags::registry_tag("minecraft:worldgen/biome", wanted.id.as_str())
            .is_some_and(|tag| tag.contains(id))
    } else {
        registry.id_of(wanted.id.as_str()) == Some(id)
    }
}

/// `BlockEntity` equality as `checkRegions` compares it: the type and the custom data, not
/// the position metadata (`saveCustomOnly` leaves out `x`, `y` and `z`).
fn same_block_entity(
    source: &plank_world::BlockEntity,
    destination: &plank_world::BlockEntity,
) -> bool {
    if source.kind != destination.kind {
        return false;
    }
    let custom = |nbt: &plank_nbt::Compound| {
        let mut nbt = nbt.clone();
        for key in ["x", "y", "z"] {
            nbt.remove(key);
        }
        nbt
    };
    custom(&source.saved_nbt()) == custom(&destination.saved_nbt())
}

/// `checkRegions`: how many source positions match their destination, or `None` on the first
/// mismatch (states and block entities compared).
fn region_count(
    context: &Context,
    exec: &mut Exec<'_>,
    skip_air: bool,
) -> Result<Option<i32>, CommandSyntaxError> {
    let start = loaded_block_pos(context, exec, "start")?;
    let end = loaded_block_pos(context, exec, "end")?;
    let destination = loaded_block_pos(context, exec, "destination")?;
    let min = BlockPos::new(start.x.min(end.x), start.y.min(end.y), start.z.min(end.z));
    let max = BlockPos::new(start.x.max(end.x), start.y.max(end.y), start.z.max(end.z));
    let span = |low: i32, high: i32| i64::from(high.abs_diff(low)) + 1;
    let area = span(min.x, max.x) * span(min.y, max.y) * span(min.z, max.z);
    if area > 32768 {
        return Err(command_error_key_with(
            "commands.execute.blocks.toobig",
            vec![TranslationArg::Long(32768), TranslationArg::Long(area)],
        ));
    }
    let offset = (
        destination.x.wrapping_sub(min.x),
        destination.y.wrapping_sub(min.y),
        destination.z.wrapping_sub(min.z),
    );
    let world = exec.state().level_blocks();
    let air = plank_data::blocks::default_state("minecraft:air").unwrap_or(0);
    let mut count = 0;
    for z in min.z..=max.z {
        for y in min.y..=max.y {
            for x in min.x..=max.x {
                let pos = BlockPos::new(x, y, z);
                let state = world.state(pos);
                if skip_air && state == air {
                    continue;
                }
                let destination_pos = BlockPos::new(
                    x.wrapping_add(offset.0),
                    y.wrapping_add(offset.1),
                    z.wrapping_add(offset.2),
                );
                if state != world.state(destination_pos) {
                    return Ok(None);
                }
                if let Some(source_entity) = world.block_entity(pos) {
                    match world.block_entity(destination_pos) {
                        Some(destination_entity)
                            if same_block_entity(source_entity, destination_entity) => {}
                        _ => return Ok(None),
                    }
                }
                count += 1;
            }
        }
    }
    Ok(Some(count))
}

/// `if|unless blocks <start> <end> <destination> all|masked`.
fn blocks_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
    skip_air: bool,
) -> ArgumentBuilder<CommandSource> {
    let name = if skip_air { "masked" } else { "all" };
    #[allow(clippy::type_complexity, reason = "one local counter closure")]
    let check: Arc<
        dyn Fn(&Context, &mut Exec<'_>) -> Result<Option<i32>, CommandSyntaxError> + Send + Sync,
    > = Arc::new(move |context, exec| region_count(context, exec, skip_air));
    let fork = Arc::clone(&check);
    literal(name)
        .fork_game(registry, execute, move |context, exec| {
            Ok(if fork(context, exec)?.is_some() == expected {
                vec![context.source().clone()]
            } else {
                Vec::new()
            })
        })
        .runs(registry, move |context, exec| {
            let count = check(context, exec)?;
            match (expected, count) {
                (true, Some(count)) => {
                    exec.success(pass_count(count), false);
                    Ok(count.into())
                }
                (false, None) => {
                    exec.success(pass(), false);
                    Ok(1.into())
                }
                (true, None) => Err(conditional_failed()),
                (false, Some(count)) => Err(conditional_failed_count(count)),
            }
        })
}

/// The `data <block|entity|storage> <target> <path>` condition.
fn data_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
    target: ArgumentBuilder<CommandSource>,
    access: crate::game::commands::builtin::data::Access,
) -> ArgumentBuilder<CommandSource> {
    let path = numeric_condition(
        registry,
        execute,
        argument("path", NbtPathArgument),
        expected,
        Arc::new(move |context, exec| {
            let target = access(context, exec, "source")?;
            let path = context.argument::<NbtPath>("path")?;
            let data = target.get_data(exec.state())?;
            Ok(i32::try_from(path.count_matching(&Tag::Compound(data))).unwrap_or(i32::MAX))
        }),
    );
    target.then(path)
}

/// The `slots <block|entity> <source> <slots>` condition: the number of slots in the range.
fn slots_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
    access: super::item::Access,
) -> ArgumentBuilder<CommandSource> {
    let slots = numeric_condition(
        registry,
        execute,
        argument("slots", SlotSourceArgument),
        expected,
        Arc::new(move |context, exec| {
            let slots = context.argument::<SlotSourceValue>("slots")?;
            let targets = super::item::resolve_targets(context, exec, access, "source")?;
            let mut count = 0i32;
            for named in &targets {
                if let Ok(found) = super::item::read_slots(exec.state(), named.target, &slots.slots)
                {
                    count = count.saturating_add(i32::try_from(found.len()).unwrap_or(i32::MAX));
                }
            }
            Ok(count)
        }),
    );
    match access {
        super::item::Access::Block => argument("source", BlockPosArgument).then(slots),
        super::item::Access::Entity => argument("source", EntityArgument::entities()).then(slots),
    }
}

/// The source's position as a block position (`BlockPos.containing`), the loot origin.
fn source_block_pos(source: &CommandSource) -> BlockPos {
    let pos = source.pos;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla floors to an int too"
    )]
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The command source's entity as loot facts (`THIS_ENTITY`), when it has one, read live
/// from the entity itself: `positioned` moves the loot origin, not the entity.
fn source_facts(
    source: &CommandSource,
    state: &mut crate::game::ServerState,
) -> Option<EntityFacts> {
    // Read where the entity is, which `execute in` may have left.
    let level = level_of_source_entity(source, state)?;
    state.in_level(level, false, |state| source_facts_here(source, state))?
}

/// [`source_facts`] in the level worked on, the entity's.
fn source_facts_here(
    source: &CommandSource,
    state: &mut crate::game::ServerState,
) -> Option<EntityFacts> {
    let Some(connection) = source.entity else {
        let id = source.store_entity?;
        return facts_from_world(&state.level_blocks(), EntityRef::Stored(id));
    };
    let id = state.players.get(&connection)?.entity_id();
    let all = state.player_facts();
    let flags = all
        .iter()
        .find(|p| p.entity_id == id)
        .map(|p| (p.sprinting, p.swimming));
    let live = {
        let world = state.level_blocks().with_players(all);
        facts_from_world(&world, EntityRef::Player(id))
    };
    let player = state.players.get(&connection)?;
    let mut facts = live.unwrap_or_else(|| EntityFacts::at(EntityRef::Player(id), player.pos()));
    facts.type_id = player_type();
    let body = &player.vitals().body;
    facts.in_water = body.was_touching_water;
    facts.tick_count = body.tick_count;
    (facts.sprinting, facts.swimming) = flags.unwrap_or_default();
    facts.on_fire = player.living().fire_ticks > 0;
    facts.fall_flying = player.is_fall_flying();
    facts.fall_distance = player.living().fall_distance;
    facts.equipment = plank_game::enchant::EQUIPMENT_ORDER
        .iter()
        .copied()
        .zip(crate::game::inventory::equipment::current_equipment(player))
        .filter(|(_, stack)| !stack.is_empty())
        .collect();
    facts.player = Some(PlayerFactsPart {
        game_mode: player.game_mode(),
        food_level: player.living().food.food_level,
        saturation: player.living().food.saturation,
        experience_level: player.living().experience.level,
        input: player.ride_input(),
    });
    Some(facts)
}

/// `if|unless items <source> <slots> <item_predicate>`: the total count of matching stacks.
fn items_condition(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
    access: ItemAccess,
) -> ArgumentBuilder<CommandSource> {
    let source = match access {
        ItemAccess::Block => argument("source", BlockPosArgument),
        ItemAccess::Entity => argument("source", EntityArgument::entities()),
    };
    let predicate = numeric_condition(
        registry,
        execute,
        argument("item_predicate", ItemPredicateArgument),
        expected,
        Arc::new(move |context, exec| {
            let slots = context.argument::<SlotSourceValue>("slots")?.clone();
            let predicate = context.argument::<ItemPredicate>("item_predicate")?.clone();
            let stacks = item::slots_of(context, exec, access, "source", &slots.slots)?;
            Ok(stacks
                .iter()
                .filter(|stack| predicate.test(stack))
                .fold(0_i32, |sum, stack| sum.saturating_add(stack.count())))
        }),
    );
    source.then(argument("slots", SlotSourceArgument).then(predicate))
}

/// Whether an inline `predicate` holds, with the command source's origin and `THIS_ENTITY`.
fn predicate_condition(context: &Context, exec: &mut Exec<'_>) -> Result<bool, CommandSyntaxError> {
    let condition = context
        .argument::<LootPredicateValue>("predicate")?
        .condition
        .clone();
    let source = context.source().clone();
    let pos = source_block_pos(&source);
    let facts = source_facts(&source, exec.state());
    let mut world = exec.state().level_blocks();
    let mut random = world.context().random.clone();
    let entity = facts.as_ref().map(|facts| EntityRoll {
        this: facts,
        attacker: None,
        direct_attacker: None,
        source: None,
        killed_by_player: false,
        attacking_player: None,
    });
    let loot = LootContext {
        world: &world,
        pos,
        state: 0,
        block_entity: None,
        tool: None,
        entity_present: entity.is_some(),
        luck: 0.0,
        maps: world.exploration_maps(),
        around: None,
    };
    let matched = test_with_entity(&condition, &loot, entity.as_ref(), &mut random);
    world.context().random = random;
    Ok(matched)
}

/// `if|unless predicate <predicate>`.
fn predicate_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
) -> ArgumentBuilder<CommandSource> {
    literal("predicate").then(boolean_condition(
        registry,
        execute,
        argument("predicate", LootPredicateArgument),
        expected,
        Arc::new(predicate_condition),
    ))
}

/// `if|unless ...`: every condition Plank implements, forking back to `execute` when it
/// holds (`expected`) or not (`unless`).
#[allow(clippy::too_many_lines, reason = "one branch per vanilla condition")]
fn conditionals(
    registry: &mut CommandRegistry,
    execute: NodeId,
    expected: bool,
) -> ArgumentBuilder<CommandSource> {
    let Ok(biome_registry) = Identifier::minecraft("worldgen/biome") else {
        return literal(if expected { "if" } else { "unless" });
    };
    let block = literal("block").then(argument("pos", BlockPosArgument).then(boolean_condition(
        registry,
        execute,
        argument("block", BlockPredicateArgument),
        expected,
        Arc::new(|context, exec| {
            let pos = loaded_block_pos(context, exec, "pos")?;
            let predicate = context.argument::<BlockPredicate>("block")?.clone();
            let world = exec.state().level_blocks();
            Ok(predicate.test(&world, pos))
        }),
    )));
    let biome = literal("biome").then(argument("pos", BlockPosArgument).then(boolean_condition(
        registry,
        execute,
        argument("biome", ResourceOrTagArgument::new(biome_registry)),
        expected,
        Arc::new(|context, exec| {
            let pos = loaded_block_pos(context, exec, "pos")?;
            let wanted = context.argument::<ResourceOrTagRef>("biome")?.clone();
            let world = exec.state().level_blocks();
            Ok(biome_at(&world, pos).is_some_and(|id| biome_matches(&wanted, id)))
        }),
    )));
    let loaded = literal("loaded").then(boolean_condition(
        registry,
        execute,
        argument("pos", BlockPosArgument),
        expected,
        Arc::new(|context, exec| {
            let coordinates = *context.argument::<Coordinates>("pos")?;
            let source = context.source().clone();
            let pos = coordinates.block_pos(&source, &StateWorld::new(exec.state()));
            let world = exec.state().level_blocks();
            Ok(world.is_loaded(pos) && world.is_entity_ticking(pos.chunk()))
        }),
    ));
    let dimension = literal("dimension").then(boolean_condition(
        registry,
        execute,
        argument("dimension", DimensionArgument),
        expected,
        Arc::new(|context, exec| {
            let dimension = context.argument::<DimensionId>("dimension")?;
            let world = StateWorld::new(exec.state());
            let level = dimension.resolve(&world as &dyn CommandWorld)?;
            Ok(level == context.source().level)
        }),
    ));
    let blocks = literal("blocks").then(
        argument("start", BlockPosArgument).then(
            argument("end", BlockPosArgument).then(
                argument("destination", BlockPosArgument)
                    .then(blocks_condition(registry, execute, expected, false))
                    .then(blocks_condition(registry, execute, expected, true)),
            ),
        ),
    );
    let entity = literal("entity").then(numeric_condition(
        registry,
        execute,
        argument("entities", EntityArgument::entities()),
        expected,
        Arc::new(|context, exec| {
            Ok(
                i32::try_from(optional_entities(context, exec, "entities")?.len())
                    .unwrap_or(i32::MAX),
            )
        }),
    ));
    let data = literal("data")
        .then(literal("block").then(data_condition(
            registry,
            execute,
            expected,
            argument("source", BlockPosArgument),
            super::data::block_access,
        )))
        .then(literal("entity").then(data_condition(
            registry,
            execute,
            expected,
            argument("source", EntityArgument::entity()),
            super::data::entity_access,
        )))
        .then(
            literal("storage").then(data_condition(
                registry,
                execute,
                expected,
                argument("source", IdentifierArgument)
                    .suggests_shared(super::data::storage_suggestions()),
                super::data::storage_access,
            )),
        );
    let score = literal("score").then(score_condition_node(registry, execute, !expected));
    let slots = literal("slots")
        .then(literal("block").then(slots_condition(
            registry,
            execute,
            expected,
            super::item::Access::Block,
        )))
        .then(literal("entity").then(slots_condition(
            registry,
            execute,
            expected,
            super::item::Access::Entity,
        )));
    // `if|unless stopwatch <id> <range>`: the elapsed seconds in the range
    // (`ExecuteCommand.checkStopwatch`); a missing stopwatch is the
    // `commands.stopwatch.does_not_exist` error, in the fork and at the end.
    let stopwatch = literal("stopwatch").then(
        argument("id", IdentifierArgument)
            .suggests_shared(super::admin_common::suggest_from(
                |data: &super::admin_common::SuggestionData| data.stopwatches.clone(),
            ))
            .then(boolean_condition(
                registry,
                execute,
                argument("range", FloatRangeArgument),
                expected,
                Arc::new(|context, exec| {
                    let id = context.argument::<Identifier>("id")?.clone();
                    let range = *context.argument::<DoubleBounds>("range")?;
                    let state = exec.state();
                    let Some(stopwatch) = state.stopwatches.get(&id.to_string()) else {
                        return Err(command_error_key_with(
                            "commands.stopwatch.does_not_exist",
                            vec![TranslationArg::Component(TextComponent::text(
                                id.to_string(),
                            ))],
                        ));
                    };
                    Ok(range.matches(stopwatch.elapsed_seconds(crate::game::monotonic_ms())))
                }),
            )),
    );
    let items = literal("items")
        .then(literal("entity").then(items_condition(
            registry,
            execute,
            expected,
            ItemAccess::Entity,
        )))
        .then(literal("block").then(items_condition(
            registry,
            execute,
            expected,
            ItemAccess::Block,
        )));
    let predicate = predicate_node(registry, execute, expected);
    literal(if expected { "if" } else { "unless" })
        .then(block)
        .then(biome)
        .then(loaded)
        .then(dimension)
        .then(score)
        .then(blocks)
        .then(entity)
        .then(data)
        .then(slots)
        .then(stopwatch)
        .then(items)
        .then(predicate)
}

/// Whether `if score` (or `unless`, with `negate`) holds: the first target's score compared
/// with the first source's (an unknown objective is an error, a missing score is false, like
/// vanilla).
fn score_condition(
    context: &Context,
    exec: &mut Exec<'_>,
    compare: Compare,
    negate: bool,
) -> Result<bool, CommandSyntaxError> {
    let target = holder_of(context, exec, "target")?;
    let target_objective = context.argument::<String>("targetObjective")?.clone();
    let source = holder_of(context, exec, "source")?;
    let source_objective = context.argument::<String>("sourceObjective")?.clone();
    let board = &exec.state().scoreboard.board;
    if board.objective(&target_objective).is_none() {
        return Err(objective_not_found(&target_objective));
    }
    if board.objective(&source_objective).is_none() {
        return Err(objective_not_found(&source_objective));
    }
    let (Some(target_score), Some(source_score)) = (
        board.score(&target_objective, &target.name),
        board.score(&source_objective, &source.name),
    ) else {
        // A missing score makes the condition false; `negate` is `unless`.
        return Ok(negate);
    };
    Ok(compare.test(target_score.value, source_score.value) != negate)
}

/// The first score holder of `score_holder` argument `name`.
fn holder_of(
    context: &Context,
    exec: &mut Exec<'_>,
    name: &str,
) -> Result<ScoreHolderName, CommandSyntaxError> {
    let source = exec.source().clone();
    let names: Vec<ScoreHolderName> = {
        let state = exec.state();
        let entities = state.command_entities();
        score_holder_names(
            context,
            &source,
            &StateWorld::new(state),
            &entities,
            name,
            false,
        )?
    };
    names
        .into_iter()
        .next()
        .ok_or_else(|| command_error_key_with("argument.scoreHolder.empty", Vec::new()))
}

/// `if|unless score <target> <targetObjective> <source> <sourceObjective> <comparator>`: the
/// comparator forks back to `execute` only when the condition holds.
fn score_condition_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    negate: bool,
) -> ArgumentBuilder<CommandSource> {
    let mut target_objective = argument("targetObjective", ObjectiveArgument);
    for compare in Compare::ALL {
        target_objective = target_objective.then(
            literal(compare.name()).then(
                argument("source", ScoreHolderArgument::single())
                    .suggests_shared(score_holder_suggestions())
                    .then(
                        argument("sourceObjective", ObjectiveArgument)
                            .runs(registry, move |context, exec| {
                                if score_condition(context, exec, compare, negate)? {
                                    exec.success(pass(), false);
                                    Ok(1.into())
                                } else {
                                    Err(conditional_failed())
                                }
                            })
                            .fork_game(registry, execute, move |context, exec| {
                                let matched = score_condition(context, exec, compare, negate)?;
                                Ok(if matched {
                                    vec![context.source().clone()]
                                } else {
                                    Vec::new()
                                })
                            }),
                    ),
            ),
        );
    }
    target_objective = target_objective.then(
        literal("matches").then(
            argument("range", IntRangeArgument)
                .runs(registry, move |context, exec| {
                    if score_matches(context, exec, negate)? {
                        exec.success(pass(), false);
                        Ok(1.into())
                    } else {
                        Err(conditional_failed())
                    }
                })
                .fork_game(registry, execute, move |context, exec| {
                    let matched = score_matches(context, exec, negate)?;
                    Ok(if matched {
                        vec![context.source().clone()]
                    } else {
                        Vec::new()
                    })
                }),
        ),
    );
    argument("target", ScoreHolderArgument::single())
        .suggests_shared(score_holder_suggestions())
        .then(target_objective)
}

/// Whether the target's score is in the `matches` range (negated for `unless`).
fn score_matches(
    context: &Context,
    exec: &mut Exec<'_>,
    negate: bool,
) -> Result<bool, CommandSyntaxError> {
    let target = holder_of(context, exec, "target")?;
    let objective = context.argument::<String>("targetObjective")?.clone();
    let range = *context.argument::<IntBounds>("range")?;
    let board = &exec.state().scoreboard.board;
    if board.objective(&objective).is_none() {
        return Err(objective_not_found(&objective));
    }
    let Some(score) = board.score(&objective, &target.name) else {
        // A missing score makes the condition false; `negate` is `unless`.
        return Ok(negate);
    };
    Ok(range.matches(score.value) != negate)
}

/// The eye height of the source's entity (a player's pose height, a stored entity's type
/// height), or 0 without an entity (`EntityAnchorArgument.Anchor.apply`).
fn source_eye_height(source: &CommandSource, world: &dyn CommandWorld) -> f64 {
    match (source.entity, source.store_entity) {
        (Some(connection), _) => world
            .player(connection)
            .map_or(0.0, |player| player.eye_height),
        (None, Some(id)) => world
            .entities()
            .iter()
            .find(|entity| entity.id == id)
            .map_or(0.0, |entity| entity.eye_height),
        _ => 0.0,
    }
}

/// The source's anchor position (feet, or eyes at the source entity's eye height above).
fn anchor_position(source: &CommandSource, world: &dyn CommandWorld) -> Vec3 {
    match source.anchor {
        Anchor::Feet => source.pos,
        Anchor::Eyes => Vec3::new(
            source.pos.x,
            source.pos.y + source_eye_height(source, world),
            source.pos.z,
        ),
    }
}

/// The source looking at `target`: vanilla's yaw `atan2(dz, dx) - 90` and pitch
/// `-atan2(dy, horizontal)` in degrees, both wrapped (`CommandSourceStack.facing`).
fn facing(source: &CommandSource, target: Vec3, world: &dyn CommandWorld) -> CommandSource {
    let from = anchor_position(source, world);
    let delta = Vec3::new(target.x - from.x, target.y - from.y, target.z - from.z);
    let horizontal = delta.x.hypot(delta.z);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla stores the rotation as floats"
    )]
    let yaw = delta.z.atan2(delta.x).to_degrees() as f32 - 90.0;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla stores the rotation as floats"
    )]
    let pitch = -delta.y.atan2(horizontal).to_degrees() as f32;
    let mut source = source.clone();
    source.rot = (
        crate::game::commands::arguments::wrap_degrees(pitch),
        crate::game::commands::arguments::wrap_degrees(yaw),
    );
    source
}

#[allow(
    clippy::too_many_lines,
    reason = "vanilla's whole execute tree in one builder"
)]
pub(super) fn register(registry: &mut CommandRegistry) {
    // Like vanilla, the bare node first: the redirects point at it and the second
    // registration merges its children into it.
    let execute = registry.register(literal("execute").requires(Requirement::Level(LEVEL)));
    let root = registry.dispatcher().root();

    let run = literal("run").redirect(root);
    let as_ = literal("as").then(fork_targets(registry, execute, with_entity));
    let at = literal("at").then(fork_targets(registry, execute, at_entity));
    let positioned = literal("positioned")
        .then(argument("pos", Vec3Argument::vec3()).redirect_game(
            registry,
            execute,
            |context, exec| {
                let coordinates = *context.argument::<Coordinates>("pos")?;
                let mut source = context.source().clone();
                source.pos = coordinates.position(&source, &StateWorld::new(exec.state()));
                source.anchor = Anchor::Feet;
                Ok(source)
            },
        ))
        .then(
            literal("over").then(argument("heightmap", HeightmapTypeArgument).redirect_game(
                registry,
                execute,
                |context, exec| {
                    let kind = *context.argument::<plank_world::HeightmapKind>("heightmap")?;
                    let source = context.source().clone();
                    let x = source.pos.x;
                    let z = source.pos.z;
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "block coordinates are integers"
                    )]
                    let (block_x, block_z) = (x.floor() as i32, z.floor() as i32);
                    let world = exec.state().level_blocks();
                    let Some(chunk) = world.chunk_at(ChunkPos::new(block_x >> 4, block_z >> 4))
                    else {
                        return Err(BlockPosArgument::not_loaded());
                    };
                    let map = chunk.primed_heightmap(kind);
                    #[allow(clippy::cast_sign_loss, reason = "the local coordinates are 0-15")]
                    let index = ((block_x & 15) + ((block_z & 15) << 4)) as usize;
                    #[allow(clippy::cast_possible_wrap, reason = "a heightmap value fits in i32")]
                    let y = world.min_y() + map.get(index) as i32;
                    let mut source = source;
                    source.pos = Vec3::new(x, f64::from(y), z);
                    Ok(source)
                },
            )),
        )
        .then(literal("as").then(fork_targets(registry, execute, positioned_as)));
    let rotated = literal("rotated")
        .then(
            argument("rot", RotationArgument).redirect_game(registry, execute, |context, _| {
                let rotation = *context.argument::<Coordinates>("rot")?;
                let mut source = context.source().clone();
                source.rot = rotation.rotation(&source);
                Ok(source)
            }),
        )
        .then(literal("as").then(fork_targets(registry, execute, rotated_as)));
    let anchored = literal("anchored").then(
        argument("anchor", EntityAnchorArgument).redirect_game(registry, execute, |context, _| {
            let anchor = *context.argument::<Anchor>("anchor")?;
            let mut source = context.source().clone();
            source.anchor = anchor;
            Ok(source)
        }),
    );
    let facing_pos =
        argument("pos", Vec3Argument::vec3()).redirect_game(registry, execute, |context, exec| {
            let coordinates = *context.argument::<Coordinates>("pos")?;
            let target = coordinates.position(context.source(), &StateWorld::new(exec.state()));
            Ok(facing(
                context.source(),
                target,
                &StateWorld::new(exec.state()),
            ))
        });
    let facing_entity =
        literal("entity").then(argument("targets", EntityArgument::entities()).then(
            argument("anchor", EntityAnchorArgument).fork_game(
                registry,
                execute,
                |context, exec| {
                    let targets = optional_entities(context, exec, "targets")?;
                    let anchor = *context.argument::<Anchor>("anchor")?;
                    Ok(targets
                        .iter()
                        .map(|target| {
                            let (_, pos, _) = placement(target);
                            let eye_height = match target {
                                SelectorTarget::Player(player) => player.eye_height,
                                SelectorTarget::Entity(entity) => entity.eye_height,
                            };
                            let target = if anchor == Anchor::Eyes {
                                Vec3::new(pos.x, pos.y + eye_height, pos.z)
                            } else {
                                pos
                            };
                            facing(context.source(), target, &StateWorld::new(exec.state()))
                        })
                        .collect())
                },
            ),
        ));
    let facing = literal("facing").then(facing_pos).then(facing_entity);
    let align = literal("align").then(argument("axes", SwizzleArgument).redirect_game(
        registry,
        execute,
        |context, _| {
            // The argument already read a valid swizzle (possibly empty, which changes
            // nothing, like vanilla's empty EnumSet).
            let axes = context.argument::<String>("axes")?.clone();
            let mut source = context.source().clone();
            let pos = source.pos;
            source.pos = Vec3::new(
                if axes.contains('x') {
                    pos.x.floor()
                } else {
                    pos.x
                },
                if axes.contains('y') {
                    pos.y.floor()
                } else {
                    pos.y
                },
                if axes.contains('z') {
                    pos.z.floor()
                } else {
                    pos.z
                },
            );
            Ok(source)
        },
    ));
    let in_ = literal("in").then(argument("dimension", DimensionArgument).redirect_game(
        registry,
        execute,
        |context, exec| {
            let dimension = context.argument::<DimensionId>("dimension")?;
            let world = StateWorld::new(exec.state());
            let level = dimension.resolve(&world as &dyn CommandWorld)?;
            let mut source = context.source().clone();
            // `CommandSourceStack.withLevel`: x and z scale by the ratio of the two
            // dimensions' coordinate scales (8 into the nether, 1/8 back out).
            if source.level != level {
                let scale_of = |state: &crate::game::ServerState, id: LevelId| {
                    state
                        .level_world(id)
                        .map_or(1.0, |world| world.chunks.dimension().coordinate_scale)
                };
                let state = exec.state();
                let scale = scale_of(state, source.level) / scale_of(state, level);
                source.pos = Vec3::new(source.pos.x * scale, source.pos.y, source.pos.z * scale);
            }
            source.level = level;
            Ok(source)
        },
    ));

    let store = literal("store")
        .then(store_node(registry, execute, true))
        .then(store_node(registry, execute, false));
    let summon = summon_node(registry, execute);
    let mut on = literal("on");
    for relation in Relation::ALL {
        on = on.then(relation_node(registry, execute, relation));
    }

    let if_ = conditionals(registry, execute, true);
    let unless = conditionals(registry, execute, false);

    registry.register(
        literal("execute")
            .requires(Requirement::Level(LEVEL))
            .then(run)
            .then(as_)
            .then(at)
            .then(positioned)
            .then(rotated)
            .then(anchored)
            .then(align)
            .then(facing)
            .then(in_)
            .then(store)
            .then(summon)
            .then(on)
            .then(if_)
            .then(unless),
    );
}

#[cfg(test)]
mod tests;
