//! `game_profile` (vanilla's `GameProfileArgument`).

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use uuid::Uuid;

use super::selector::{EntitySelector, EntitySelectorParser};
use super::world::CommandWorld;
use super::{allows_selectors, command_error};
use crate::game::commands::CommandSource;

/// What a `game_profile` argument names.
#[derive(Debug, Clone, PartialEq)]
pub enum GameProfileTarget {
    /// A selector (`@...`) that selects online players only.
    Selector(Box<EntitySelector>),
    /// A raw name (everything up to the next space, no quoting), looked up at execution by the
    /// name-to-profile resolver (user cache, profile API, offline profile).
    Name(String),
}

impl GameProfileTarget {
    /// The online players of a selector as `(name, uuid)`, in selection order;
    /// `argument.entity.notfound.player` when none match. `None` for a [`Self::Name`], which
    /// the command resolves with its profile resolver ([`unknown_player`] when that fails).
    pub fn selected_players(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Option<Result<Vec<(String, Uuid)>, CommandSyntaxError>> {
        let Self::Selector(selector) = self else {
            return None;
        };
        Some(selector.players(source, world).map(|players| {
            players
                .into_iter()
                .map(|player| (player.name, player.uuid))
                .collect()
        }))
    }
}

/// `argument.player.unknown` ("That player does not exist"), for names the resolver cannot
/// find.
pub fn unknown_player() -> CommandSyntaxError {
    command_error("argument.player.unknown", Vec::new())
}

/// The `game_profile` argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GameProfileArgument;

impl GameProfileArgument {
    fn parse_target(
        reader: &mut StringReader,
        allow_selectors: bool,
    ) -> Result<GameProfileTarget, CommandSyntaxError> {
        if reader.can_read() && reader.peek() == u16::from(b'@') {
            let selector = EntitySelectorParser::new(reader, allow_selectors).parse()?;
            if selector.includes_entities() {
                return Err(
                    command_error("argument.player.entities", Vec::new()).with_context(reader)
                );
            }
            return Ok(GameProfileTarget::Selector(Box::new(selector)));
        }
        let start = reader.cursor();
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            reader.skip();
        }
        Ok(GameProfileTarget::Name(
            reader.substring(start, reader.cursor()),
        ))
    }

    /// Suggestions with the given online player names (`listSuggestions`).
    pub fn suggest(
        builder: &SuggestionsBuilder,
        source: &CommandSource,
        names: &[String],
    ) -> Suggestions {
        super::EntityArgument::suggest(builder, source, names)
    }
}

impl ArgumentType<CommandSource> for GameProfileArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        Self::parse_target(reader, true).map(ArgumentValue::new)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<ArgumentValue, CommandSyntaxError> {
        Self::parse_target(reader, allows_selectors(source)).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(Self::suggest(&builder, context.source(), &[]))
    }

    fn examples(&self) -> Vec<String> {
        [
            "Player",
            "0123",
            "dd12be42-52a9-4a91-a8a1-11c01849e498",
            "@e",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:game_profile"))
    }
}
