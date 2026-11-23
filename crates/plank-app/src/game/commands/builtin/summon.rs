//! `/summon <entity> [<pos> [<nbt>]]` (level 2; vanilla `SummonCommand`, M10 design D43).
//!
//! `entity` is a `resource(minecraft:entity_type)` argument; a type that cannot be summoned
//! fails with `entity.not_summonable`. The position defaults to the source's (whole absolute X
//! and Z are centred, `vec3()`), the NBT to none. The spawn is the game's
//! (`ServerState::summon_entity`): refusals answer `commands.summon.failed`,
//! `commands.summon.failed.uuid` or `commands.summon.invalidPosition`; success broadcasts
//! `commands.summon.success` with the entity's display name to ops and returns 1.
//!
//! The `entity` argument's suggestions are the named provider `minecraft:summonable_entities`
//! (the client lists the summonable types itself); a suggestion request is still answered with
//! the summonable types.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, MessageArg,
    Requirement, StringReader, Suggestions, SuggestionsBuilder, argument, literal,
};
use plank_nbt::Compound;
use plank_types::Identifier;
use plank_types::text::TextComponent;

use crate::game::commands::arguments::{
    Coordinates, ResourceArgument, ResourceRef, Vec3Argument, command_error, suggest_resources,
};
use crate::game::commands::tree::named_provider;
use crate::game::commands::world_impl::StateWorld;
use crate::game::commands::{
    BuilderExt, CommandOutcome, CommandRegistry, CommandSource, Context, Exec, command_error_key,
};
use crate::game::entities::SummonError;

/// `Commands.LEVEL_GAMEMASTERS`.
const LEVEL: u8 = 2;

/// `compound_tag` (`CompoundTagArgument`): an SNBT compound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CompoundTagArgument;

impl ArgumentType<CommandSource> for CompoundTagArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        match plank_nbt::snbt::parse_compound_prefix(reader.units(), reader.cursor()) {
            Ok((compound, end)) => {
                reader.set_cursor(end);
                Ok(ArgumentValue::new(compound))
            }
            Err(error) => {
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
                Err(base.with_input(reader.string(), error.cursor))
            }
        }
    }

    fn examples(&self) -> Vec<String> {
        ["{}", "{foo=bar}"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:nbt_compound_tag"))
    }
}

/// The name of `SuggestionProviders.SUMMONABLE_ENTITIES` on the wire.
pub(crate) const SUMMONABLE_ENTITIES: &str = "summonable_entities";

/// The summonable entity types (`SuggestionProviders.SUMMONABLE_ENTITIES`).
fn summonable_types() -> impl Iterator<Item = &'static str> {
    plank_data::entities::ENTITY_TYPES
        .iter()
        .filter(|t| t.summonable)
        .map(|t| t.name)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "Brigadier's suggestion provider signature"
)]
fn suggest_summonable(
    _context: &CommandContext<CommandSource>,
    mut builder: SuggestionsBuilder,
) -> Result<Suggestions, CommandSyntaxError> {
    suggest_resources(summonable_types(), &mut builder);
    Ok(builder.build())
}

pub(super) fn register(registry: &mut CommandRegistry) {
    let Ok(entity_types) = Identifier::minecraft("entity_type") else {
        return;
    };
    let nbt = argument("nbt", CompoundTagArgument)
        .runs(registry, |context, exec| summon(context, exec, true, true));
    let pos = argument("pos", Vec3Argument::vec3())
        .runs(registry, |context, exec| summon(context, exec, true, false))
        .then(nbt);
    let entity = argument("entity", ResourceArgument::new(entity_types))
        .suggests_shared(named_provider(SUMMONABLE_ENTITIES, suggest_summonable))
        .runs(registry, |context, exec| {
            summon(context, exec, false, false)
        })
        .then(pos);
    let node = literal("summon")
        .requires(Requirement::Level(LEVEL))
        .then(entity);
    registry.register(node);
}

/// `ResourceArgument.getSummonableEntityType`, then `SummonCommand.spawnEntity`.
fn summon(
    context: &Context,
    exec: &mut Exec<'_>,
    with_pos: bool,
    with_nbt: bool,
) -> CommandOutcome {
    let entity = context.argument::<ResourceRef>("entity")?.id.clone();
    let summonable =
        plank_data::entities::entity_type_named(entity.as_str()).is_some_and(|t| t.summonable);
    if !summonable {
        return Err(command_error(
            "entity.not_summonable",
            vec![MessageArg::Text(entity.to_string())],
        ));
    }
    let source = exec.source().clone();
    let pos = if with_pos {
        let coordinates = *context.argument::<Coordinates>("pos")?;
        coordinates.position(&source, &StateWorld::new(exec.state()))
    } else {
        source.pos
    };
    let nbt = if with_nbt {
        Some(context.argument::<Compound>("nbt")?.clone())
    } else {
        None
    };
    let state = exec.state();
    let id = state
        .summon_entity(entity.as_str(), pos, nbt.as_ref())
        .map_err(|error| match error {
            SummonError::Failed => command_error_key("commands.summon.failed", Vec::new()),
            SummonError::DuplicateUuid => {
                command_error_key("commands.summon.failed.uuid", Vec::new())
            }
            SummonError::InvalidPosition => {
                command_error_key("commands.summon.invalidPosition", Vec::new())
            }
        })?;
    let name = state
        .entity_display_name(id)
        .unwrap_or_else(|| TextComponent::text(entity.to_string()));
    exec.success(
        TextComponent::translatable("commands.summon.success", vec![name]),
        true,
    );
    Ok(1.into())
}
