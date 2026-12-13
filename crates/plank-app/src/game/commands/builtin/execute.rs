//! `/execute` (level 2; vanilla `ExecuteCommand`), the part M12 needs to run commands in
//! other levels: `run`, `as`, `at`, `positioned`, `rotated`, `anchored`, `in` and the
//! `if`/`unless score` conditions. The other conditionals, `store`, `facing`, `align`,
//! `summon`, `on` and `positioned over` are not there yet, so they are missing from the tree
//! too.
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
//!   loaded); the position stays as it is.
//!
//! A command at the end of the chain runs in its source's level.

use plank_brigadier::arguments::word;
use plank_brigadier::{
    ArgumentBuilder, CommandSyntaxError, NodeId, Requirement, argument, literal,
};
use plank_ports::LevelId;
use plank_types::Vec3;

use crate::game::commands::arguments::world::CommandWorld;
use crate::game::commands::arguments::{
    Coordinates, DimensionArgument, DimensionId, EntityAnchorArgument, EntityArgument,
    EntitySelector, RotationArgument, Vec3Argument,
};
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{Anchor, BuilderExt, CommandRegistry, CommandSource, Context, Exec};
use crate::game::entities::SelectorTarget;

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

/// `EntityArgument.getOptionalEntities`: the targets of `targets`, possibly none.
fn optional_entities(
    context: &Context,
    exec: &mut Exec<'_>,
) -> Result<Vec<SelectorTarget>, CommandSyntaxError> {
    let selector = context.argument::<EntitySelector>("targets")?.clone();
    let source = context.source().clone();
    let state = exec.state();
    let entities = state.command_entities();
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
            let targets = optional_entities(context, exec)?;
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
    let entities = state.command_entities();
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

/// Whether `if score` (or `unless`, with `negate`) holds: the first target's score compared
/// with the first source's (a missing score is 0).
fn score_condition(
    context: &Context,
    exec: &mut Exec<'_>,
    compare: Compare,
    negate: bool,
) -> Result<bool, CommandSyntaxError> {
    let target = first_entity(context, exec, "target")?;
    let target_objective = context.argument::<String>("targetObjective")?.clone();
    let source = first_entity(context, exec, "source")?;
    let source_objective = context.argument::<String>("sourceObjective")?.clone();
    let (Some(target), Some(source)) = (target, source) else {
        return Ok(false);
    };
    let target_name = holder_name(&target).to_owned();
    let source_name = holder_name(&source).to_owned();
    let board = &exec.state().scoreboard.board;
    let target_score = board
        .score(&target_objective, &target_name)
        .map_or(0, |score| score.value);
    let source_score = board
        .score(&source_objective, &source_name)
        .map_or(0, |score| score.value);
    Ok(compare.test(target_score, source_score) != negate)
}

/// `if|unless score <target> <targetObjective> <source> <sourceObjective> <comparator>`: the
/// comparator forks back to `execute` only when the condition holds.
fn score_condition_node(
    registry: &mut CommandRegistry,
    execute: NodeId,
    negate: bool,
) -> ArgumentBuilder<CommandSource> {
    let mut comparators = argument("sourceObjective", word());
    for compare in Compare::ALL {
        comparators = comparators.then(literal(compare.name()).fork_game(
            registry,
            execute,
            move |context, exec| {
                let matched = score_condition(context, exec, compare, negate)?;
                Ok(if matched {
                    vec![context.source().clone()]
                } else {
                    Vec::new()
                })
            },
        ));
    }
    argument("target", EntityArgument::entities()).then(
        argument("targetObjective", word())
            .then(argument("source", EntityArgument::entities()).then(comparators)),
    )
}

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
    let in_ = literal("in").then(argument("dimension", DimensionArgument).redirect_game(
        registry,
        execute,
        |context, exec| {
            let dimension = context.argument::<DimensionId>("dimension")?;
            let world = StateWorld::new(exec.state());
            let level = dimension.resolve(&world as &dyn CommandWorld)?;
            let mut source = context.source().clone();
            source.level = level;
            Ok(source)
        },
    ));

    let if_ =
        literal("if").then(literal("score").then(score_condition_node(registry, execute, false)));
    let unless = literal("unless")
        .then(literal("score").then(score_condition_node(registry, execute, true)));

    registry.register(
        literal("execute")
            .requires(Requirement::Level(LEVEL))
            .then(run)
            .then(as_)
            .then(at)
            .then(positioned)
            .then(rotated)
            .then(anchored)
            .then(in_)
            .then(if_)
            .then(unless),
    );
}

#[cfg(test)]
mod tests;
