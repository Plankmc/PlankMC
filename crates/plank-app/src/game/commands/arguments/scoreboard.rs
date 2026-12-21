//! Scoreboard and team arguments: `objective`, `objective_criteria`, `operation`,
//! `scoreboard_slot`, `score_holder`, `team` and `team_color`.
//!
//! The word arguments parse and return the raw name; the scoreboard and team commands
//! validate it (an unknown objective, team or display slot is their error). `score_holder`
//! parses a selector or a list of names, like vanilla's `ScoreHolderArgument`, and
//! [`score_holder_names`] resolves it as vanilla does: a selector to every matching entity
//! (its UUID string for a non-player), `*` to every tracked holder, `#name` and unknown names
//! to themselves, a UUID to the entity of that UUID in any level, and another name to the
//! online player of that name when there is one.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};

use super::selector::{EntitySelector, EntitySelectorParser};
use super::world::{CommandWorld, PlayerView};
use super::{allows_selectors, command_error, suggest::suggest_strings};
use crate::game::commands::CommandSource;
use plank_types::TextComponent;

/// Reads the rest of the argument as a word (`readUnquotedString`).
fn read_word(reader: &mut StringReader) -> ArgumentValue {
    ArgumentValue::new(reader.read_unquoted_string())
}

/// Declares a word argument with the given parser name, examples and suggestions.
macro_rules! word_argument {
    (
        $(#[$meta:meta])*
        $name:ident, $parser:literal, [$($example:literal),* $(,)?],
        suggest = $suggest:expr
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct $name;

        impl ArgumentType<CommandSource> for $name {
            fn parse(
                &self,
                reader: &mut StringReader,
            ) -> Result<ArgumentValue, CommandSyntaxError> {
                Ok(read_word(reader))
            }

            fn list_suggestions(
                &self,
                _context: &CommandContext<CommandSource>,
                mut builder: SuggestionsBuilder,
            ) -> Result<Suggestions, CommandSyntaxError> {
                let suggest: fn(&mut SuggestionsBuilder) = $suggest;
                suggest(&mut builder);
                Ok(builder.build())
            }

            fn examples(&self) -> Vec<String> {
                [$($example),*].map(String::from).to_vec()
            }

            fn wire(&self) -> Option<ArgumentWire> {
                Some(ArgumentWire::new($parser))
            }
        }
    };
}

fn no_suggestions(_builder: &mut SuggestionsBuilder) {}

word_argument!(
    /// `objective` (`ObjectiveArgument.objective()`): an objective name.
    ObjectiveArgument,
    "minecraft:objective",
    ["foo", "*", "012"],
    suggest = no_suggestions
);

/// `objective_criteria` (`ObjectiveCriteriaArgument.criteria()`): the name of a criterion.
/// Vanilla reads to the next space (a criterion name carries a colon, as in
/// `minecraft.custom:minecraft.damage_blocked_by_shield`); the scoreboard command
/// validates it (`argument.criteria.invalid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObjectiveCriteriaArgument;

impl ArgumentType<CommandSource> for ObjectiveCriteriaArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            reader.skip();
        }
        Ok(ArgumentValue::new(reader.substring(start, reader.cursor())))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        no_suggestions(&mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["dummy"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:objective_criteria"))
    }
}

/// `operation` (`OperationArgument.operation()`): `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `<`, `>`,
/// `<=`, `>=` or `><`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OperationArgument;

fn suggest_operations(builder: &mut SuggestionsBuilder) {
    suggest_strings(["=", "+=", "-=", "*=", "/=", "%=", "<", ">", "><"], builder);
}

impl ArgumentType<CommandSource> for OperationArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if !reader.can_read() {
            return Err(
                command_error("arguments.operation.invalid", Vec::new()).with_context(reader)
            );
        }
        let start = reader.cursor();
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            reader.skip();
        }
        let operation = reader.substring(start, reader.cursor());
        if !matches!(
            operation.as_str(),
            "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "<" | ">" | "<=" | ">=" | "><"
        ) {
            reader.set_cursor(start);
            return Err(
                command_error("arguments.operation.invalid", Vec::new()).with_context(reader)
            );
        }
        Ok(ArgumentValue::new(operation))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_operations(&mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["=", ">", "<"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:operation"))
    }
}

word_argument!(
    /// `scoreboard_slot` (`ScoreboardSlotArgument.displaySlot()`): a display slot name.
    ScoreboardSlotArgument,
    "minecraft:scoreboard_slot",
    ["sidebar", "foo.bar"],
    suggest = no_suggestions
);

word_argument!(
    /// `team` (`TeamArgument.team()`): a team name.
    TeamArgument,
    "minecraft:team",
    ["foo", "123"],
    suggest = no_suggestions
);

/// `team_color` (`TeamColorArgument.teamColor()`): one of the sixteen team
/// colors by name (`argument.color.invalid` otherwise). The value is a
/// [`TeamColor`](plank_game::scoreboard::TeamColor).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TeamColorArgument;

impl ArgumentType<CommandSource> for TeamColorArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let name = reader.read_unquoted_string();
        match plank_game::scoreboard::TeamColor::parse(&name) {
            Some(color) => Ok(ArgumentValue::new(color)),
            None => Err(super::command_error(
                "argument.color.invalid",
                vec![super::text_arg(name)],
            )
            .with_context(reader)),
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(
            plank_game::scoreboard::TeamColor::ALL
                .into_iter()
                .map(plank_game::scoreboard::TeamColor::name),
            &mut builder,
        );
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["red", "green"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:team_color"))
    }
}

/// A parsed `score_holder` argument: an entity selector or literal holder names.
#[derive(Debug, Clone, PartialEq)]
pub enum ScoreHolderTarget {
    /// `@...`: resolved against the world at execution.
    Selector(Box<EntitySelector>),
    /// Names (players, fake players, `*`).
    Names(Vec<String>),
}

/// `score_holder` (`ScoreHolderArgument`): `scoreHolder()` (one) or `scoreHolders()` (many).
/// Its value is a [`ScoreHolderTarget`]; commands resolve it with [`score_holder_names`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScoreHolderArgument {
    multiple: bool,
}

impl ScoreHolderArgument {
    /// At most one holder (`ScoreHolderArgument.scoreHolder()`).
    pub const fn single() -> Self {
        Self { multiple: false }
    }

    /// Any number of holders (`scoreHolders()`).
    pub const fn multiple() -> Self {
        Self { multiple: true }
    }
}

impl ArgumentType<CommandSource> for ScoreHolderArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if reader.can_read() && reader.peek() == u16::from(b'@') {
            let selector = EntitySelectorParser::new(reader, true).parse()?;
            if !self.multiple && selector.max_results() > 1 {
                reader.set_cursor(0);
                return Err(
                    command_error("argument.entity.toomany", Vec::new()).with_context(reader)
                );
            }
            return Ok(ArgumentValue::new(ScoreHolderTarget::Selector(Box::new(
                selector,
            ))));
        }
        let start = reader.cursor();
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            reader.skip();
        }
        let name = reader.substring(start, reader.cursor());
        Ok(ArgumentValue::new(ScoreHolderTarget::Names(vec![name])))
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<ArgumentValue, CommandSyntaxError> {
        let allow = allows_selectors(source);
        if allow {
            return self.parse(reader);
        }
        // Without the selector permission a `@` starts an ordinary (invalid) name.
        let start = reader.cursor();
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            reader.skip();
        }
        let name = reader.substring(start, reader.cursor());
        Ok(ArgumentValue::new(ScoreHolderTarget::Names(vec![name])))
    }

    fn examples(&self) -> Vec<String> {
        ["Player", "0123", "*", "@e"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:score_holder",
            vec![u8::from(self.multiple)],
        ))
    }
}

/// `ScoreHolderArgument.SUGGEST_SCORE_HOLDERS`: selector syntax and the online player names.
pub fn score_holder_suggestions() -> plank_brigadier::SuggestionProvider<CommandSource> {
    std::sync::Arc::new(|context, builder| {
        let names = crate::game::commands::builtin::admin_common::online_names();
        Ok(super::entity::EntityArgument::suggest(
            &builder,
            context.source(),
            &names,
        ))
    })
}

/// One resolved score holder: the name the scoreboard keys it by, the display name
/// feedback uses (`ScoreHolder.getFeedbackDisplayName`) and the holder's own display
/// name (`ScoreHolder.getDisplayName`, copied onto scores by `displayAutoUpdate`
/// writes; `None` for a name-only holder, whose display name is null).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreHolderName {
    /// The scoreboard key.
    pub name: String,
    /// The name as feedback shows it.
    pub display: TextComponent,
    /// `getDisplayName`: a player's or entity's formatted display name.
    pub display_name: Option<TextComponent>,
}

impl From<&PlayerView> for ScoreHolderName {
    fn from(player: &PlayerView) -> Self {
        Self {
            name: player.name.clone(),
            display: feedback_display_name(player),
            display_name: Some(player.display_name.clone()),
        }
    }
}

/// `ScoreHolder.getFeedbackDisplayName` for an online player: its display name with
/// the hover replaced by the plain scoreboard name as text (never the `show_entity`
/// hover of `Entity.getDisplayName`).
fn feedback_display_name(player: &PlayerView) -> TextComponent {
    player
        .display_name
        .clone()
        .hover(plank_types::text::HoverEvent::ShowText(Box::new(
            TextComponent::text(player.name.clone()),
        )))
}

impl From<&crate::game::entities::EntityTargetView> for ScoreHolderName {
    fn from(entity: &crate::game::entities::EntityTargetView) -> Self {
        // A non-player's scoreboard name is its UUID string (`Entity.getScoreboardName`),
        // and its feedback display is its display name with the hover replaced by that name.
        let name = entity.uuid.to_string();
        Self {
            display: entity
                .display_name
                .clone()
                .hover(plank_types::text::HoverEvent::ShowText(Box::new(
                    TextComponent::text(name.clone()),
                ))),
            name,
            display_name: Some(entity.display_name.clone()),
        }
    }
}

/// A name-only holder (`ScoreHolder.forNameOnly`): the name itself, shown as plain text.
fn name_only(name: &str) -> ScoreHolderName {
    ScoreHolderName {
        name: name.to_owned(),
        display: TextComponent::text(name),
        display_name: None,
    }
}

/// One plain (non-selector) holder name: `*` to the tracked holders (or the empty-supplier
/// error), `#name` to itself, a UUID to the entity of that UUID in any level (itself when
/// none), another name to the online player of that name, else to itself.
fn resolve_plain_name(
    name: &str,
    world: &dyn CommandWorld,
    entities: &[crate::game::entities::EntityTargetView],
    wildcard: bool,
) -> Result<Vec<ScoreHolderName>, CommandSyntaxError> {
    if name == "*" {
        if !wildcard {
            return Err(command_error("argument.scoreHolder.empty", Vec::new()));
        }
        // `getTrackedPlayers` maps every tracked name through `forNameOnly`.
        return Ok(world
            .tracked_holders()
            .iter()
            .map(|h| name_only(h))
            .collect());
    }
    if name.starts_with('#') {
        return Ok(vec![name_only(name)]);
    }
    if let Some((most, least)) = plank_nbt::snbt::java_uuid_from_string(name) {
        let uuid = uuid::Uuid::from_u64_pair(most, least);
        let mut found = Vec::new();
        if let Some(player) = world.player_by_uuid(uuid) {
            found.push(ScoreHolderName::from(&player));
        }
        found.extend(
            entities
                .iter()
                .filter(|entity| entity.uuid == uuid)
                .map(ScoreHolderName::from),
        );
        if !found.is_empty() {
            return Ok(found);
        }
        return Ok(vec![name_only(name)]);
    }
    Ok(vec![world.player_by_name(name).map_or_else(
        || name_only(name),
        |player| ScoreHolderName::from(&player),
    )])
}

/// Resolves the `score_holder` argument `name` (`ScoreHolderArgument.getNames`): a selector
/// to every matching entity among `entities` (plus the online players), or the names
/// themselves. `*` expands to the tracked holders when `wildcard` (the tracked-players
/// supplier) and fails with `argument.scoreHolder.empty` otherwise (the empty supplier); an
/// empty selector fails with `argument.entity.notfound.entity`, both like vanilla.
pub fn score_holder_names(
    context: &CommandContext<CommandSource>,
    source: &CommandSource,
    world: &dyn CommandWorld,
    entities: &[crate::game::entities::EntityTargetView],
    name: &str,
    wildcard: bool,
) -> Result<Vec<ScoreHolderName>, CommandSyntaxError> {
    let target = context.argument::<ScoreHolderTarget>(name)?;
    let names: Vec<ScoreHolderName> = match target {
        ScoreHolderTarget::Selector(selector) => {
            let found = selector.find_targets(source, world, entities)?;
            if found.is_empty() {
                return Err(command_error("argument.entity.notfound.entity", Vec::new()));
            }
            found
                .iter()
                .map(|target| match target {
                    crate::game::entities::SelectorTarget::Player(player) => {
                        ScoreHolderName::from(player)
                    }
                    crate::game::entities::SelectorTarget::Entity(entity) => {
                        ScoreHolderName::from(entity)
                    }
                })
                .collect()
        }
        ScoreHolderTarget::Names(names) => {
            let mut resolved = Vec::new();
            for name in names {
                resolved.extend(resolve_plain_name(name, world, entities, wildcard)?);
            }
            resolved
        }
    };
    if names.is_empty() {
        return Err(command_error("argument.scoreHolder.empty", Vec::new()));
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::super::parser_id;
    use super::super::test_support::{console, failure, value};
    use super::*;

    #[test]
    fn parser_ids_match_the_registry() {
        for (id, name) in [
            (55, "minecraft:team_color"),
            (37, "minecraft:objective"),
            (38, "minecraft:objective_criteria"),
            (39, "minecraft:operation"),
            (49, "minecraft:scoreboard_slot"),
            (48, "minecraft:score_holder"),
            (54, "minecraft:team"),
        ] {
            assert_eq!(parser_id(name), Some(id), "{name}");
        }
    }

    #[test]
    fn word_arguments_parse_names() {
        assert_eq!(value::<String, _>(&ObjectiveArgument, "foo"), "foo");
        assert_eq!(
            value::<String, _>(
                &ObjectiveCriteriaArgument,
                "minecraft.custom:minecraft.damage_blocked_by_shield"
            ),
            "minecraft.custom:minecraft.damage_blocked_by_shield"
        );
        assert_eq!(
            value::<plank_game::scoreboard::TeamColor, _>(&TeamColorArgument, "dark_purple"),
            plank_game::scoreboard::TeamColor::DarkPurple
        );
        assert_eq!(
            failure(&TeamColorArgument, "nope"),
            (
                "argument.color.invalid".into(),
                vec!["nope".into()],
                Some(4)
            )
        );
        assert_eq!(value::<String, _>(&OperationArgument, "><"), "><");
        assert_eq!(
            failure(&OperationArgument, "?"),
            ("arguments.operation.invalid".into(), vec![], Some(0))
        );
    }

    #[test]
    fn score_holders_parse_names_and_selectors() {
        let target = value::<ScoreHolderTarget, _>(&ScoreHolderArgument::multiple(), "Alice");
        assert_eq!(target, ScoreHolderTarget::Names(vec!["Alice".into()]));
        let target = value::<ScoreHolderTarget, _>(&ScoreHolderArgument::single(), "*");
        assert_eq!(target, ScoreHolderTarget::Names(vec!["*".into()]));
        let target = value::<ScoreHolderTarget, _>(&ScoreHolderArgument::multiple(), "@a");
        assert!(matches!(target, ScoreHolderTarget::Selector(_)));
    }

    #[test]
    fn score_holder_wire_carries_the_multiple_flag() {
        let wire =
            |argument: &ScoreHolderArgument| ArgumentType::<CommandSource>::wire(argument).unwrap();
        let single = wire(&ScoreHolderArgument::single());
        assert_eq!(single.properties, vec![0]);
        let multiple = wire(&ScoreHolderArgument::multiple());
        assert_eq!(multiple.properties, vec![1]);
        assert_eq!(multiple.parser, "minecraft:score_holder");
    }

    #[test]
    fn names_resolve_to_online_display_names() {
        let mut reader = StringReader::new("Alice");
        let parsed = ScoreHolderArgument::multiple()
            .parse_with_source(&mut reader, &console())
            .unwrap();
        assert_eq!(
            parsed,
            ArgumentValue::new(ScoreHolderTarget::Names(vec!["Alice".into()]))
        );
    }
}
