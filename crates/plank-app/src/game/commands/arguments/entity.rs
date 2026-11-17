//! `entity` (vanilla's `EntityArgument`): `entity()`, `entities()`, `player()`, `players()`.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};

use super::selector::{EntitySelector, EntitySelectorParser};
use super::{allows_selectors, command_error};
use crate::game::commands::CommandSource;

/// The `entity` argument. The parsed value is an [`EntitySelector`]; commands evaluate it with
/// [`EntitySelector::player`], [`EntitySelector::players`], [`EntitySelector::entity`],
/// [`EntitySelector::entities`] (vanilla's `getPlayer`/`getPlayers`/`getEntity`/`getEntities`)
/// or the `find_*` variants that allow an empty result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityArgument {
    single: bool,
    players_only: bool,
}

impl EntityArgument {
    /// One entity (`EntityArgument.entity()`).
    pub const fn entity() -> Self {
        Self {
            single: true,
            players_only: false,
        }
    }

    /// Any number of entities (`entities()`).
    pub const fn entities() -> Self {
        Self {
            single: false,
            players_only: false,
        }
    }

    /// One player (`player()`).
    pub const fn player() -> Self {
        Self {
            single: true,
            players_only: true,
        }
    }

    /// Any number of players (`players()`).
    pub const fn players() -> Self {
        Self {
            single: false,
            players_only: true,
        }
    }

    /// Whether at most one target is allowed.
    pub const fn is_single(&self) -> bool {
        self.single
    }

    /// Whether only players are allowed.
    pub const fn is_players_only(&self) -> bool {
        self.players_only
    }

    fn parse_selector(
        self,
        reader: &mut StringReader,
        allow_selectors: bool,
    ) -> Result<EntitySelector, CommandSyntaxError> {
        let selector = EntitySelectorParser::new(reader, allow_selectors).parse()?;
        // Vanilla resets the cursor to 0 (the start of the whole input), not to the start of
        // the argument.
        if selector.max_results() > 1 && self.single {
            reader.set_cursor(0);
            let key = if self.players_only {
                "argument.player.toomany"
            } else {
                "argument.entity.toomany"
            };
            return Err(command_error(key, Vec::new()).with_context(reader));
        }
        if selector.includes_entities() && self.players_only && !selector.is_self_selector() {
            reader.set_cursor(0);
            return Err(command_error("argument.player.entities", Vec::new()).with_context(reader));
        }
        Ok(selector)
    }

    /// Suggestions for the input in `builder` (`listSuggestions`): `names` are the online
    /// player names to offer (Paper filters them by visibility); selectors are offered when the
    /// source may use them.
    pub fn suggest(
        builder: &SuggestionsBuilder,
        source: &CommandSource,
        names: &[String],
    ) -> Suggestions {
        let mut reader = StringReader::new(builder.input());
        reader.set_cursor(builder.start());
        let mut parser = EntitySelectorParser::new(&mut reader, allows_selectors(source));
        let _ = parser.parse();
        parser.fill_suggestions(builder, names)
    }
}

impl ArgumentType<CommandSource> for EntityArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_selector(reader, true).map(ArgumentValue::new)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<ArgumentValue, CommandSyntaxError> {
        self.parse_selector(reader, allows_selectors(source))
            .map(ArgumentValue::new)
    }

    /// Selector syntax and the online player names (`SharedSuggestionProvider
    /// .getOnlinePlayerNames`) while the game computes suggestions; selector syntax only
    /// elsewhere.
    fn list_suggestions(
        &self,
        context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let names = crate::game::commands::builtin::admin_common::online_names();
        Ok(Self::suggest(&builder, context.source(), &names))
    }

    fn examples(&self) -> Vec<String> {
        [
            "Player",
            "0123",
            "@e",
            "@e[type=foo]",
            "dd12be42-52a9-4a91-a8a1-11c01849e498",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        let mut flags = 0u8;
        if self.single {
            flags |= 0x01;
        }
        if self.players_only {
            flags |= 0x02;
        }
        Some(ArgumentWire::with_properties(
            "minecraft:entity",
            vec![flags],
        ))
    }
}
