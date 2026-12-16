//! Minecraft's command argument types (vanilla's `net.minecraft.commands.arguments`), as
//! [`plank_brigadier::ArgumentType`]s over [`CommandSource`].
//!
//! Every type parses exactly like vanilla 26.3 (same accepted inputs, error translation keys,
//! error arguments and UTF-16 cursor positions), lists the same suggestions where the server
//! is asked for them, has vanilla's examples (for ambiguity detection) and its `commands`
//! packet form ([`ArgumentType::wire`](plank_brigadier::ArgumentType::wire): the parser's name in
//! the `minecraft:command_argument_type` registry, whose index the packet encoder looks up in
//! `plank-data`, and the property bytes).
//!
//! Parsing is pure. Values that depend on the game (entity selectors, coordinates relative to
//! the source, selector parts of messages and components) are resolved against a
//! [`CommandWorld`], a small view of the server that the game state implements.
//!
//! | Argument | Type | Parsed value | Read with |
//! |---|---|---|---|
//! | `entity` | [`EntityArgument`] | [`EntitySelector`] | [`EntitySelector::find_players`] and friends |
//! | `game_profile` | [`GameProfileArgument`] | [`GameProfileTarget`] | [`GameProfileTarget::selected_players`] / name lookup |
//! | `message` | [`MessageArgument`] | [`ParsedMessage`] | [`ParsedMessage::resolve`] |
//! | `component` | [`ComponentArgument`] | [`ParsedComponent`] | [`ParsedComponent::resolve`] |
//! | `style` | [`StyleArgument`] | [`Style`](plank_types::text::Style) | the value |
//! | `vec3`, `block_pos`, `vec2`, `column_pos`, `rotation` | [`Vec3Argument`], [`BlockPosArgument`], [`Vec2Argument`], [`ColumnPosArgument`], [`RotationArgument`] | [`Coordinates`] | [`Coordinates::position`], [`Coordinates::block_pos`], [`Coordinates::rotation`] |
//! | `angle` | [`AngleArgument`] | [`ParsedAngle`] | [`ParsedAngle::resolve`] |
//! | `time` | [`TimeArgument`] | `i32` ticks | the value |
//! | `gamemode` | [`GameModeArgument`] | [`GameMode`](plank_types::GameMode) | the value |
//! | `resource_location` | [`IdentifierArgument`] | [`Identifier`] | the value |
//! | `dimension` | [`DimensionArgument`] | [`DimensionId`] | [`DimensionId::resolve`] |
//! | `resource`, `resource_key` | [`ResourceArgument`], [`ResourceKeyArgument`] | [`ResourceRef`] | the value |
//! | `uuid` | [`UuidArgument`] | [`Uuid`](uuid::Uuid) | the value |
//! | `int_range`, `float_range` | [`IntRangeArgument`], [`FloatRangeArgument`] | [`IntBounds`], [`DoubleBounds`] | the value |
//! | `entity_anchor` | [`EntityAnchorArgument`] | [`Anchor`](super::Anchor) | the value |
//! | `block_state` | [`BlockStateArgument`] | [`BlockInput`] | [`BlockInput::place`], [`BlockInput::test`] |
//! | `block_predicate` | [`BlockPredicateArgument`] | [`BlockPredicate`] | [`BlockPredicate::test`] |
//! | `item_stack` | [`ItemArgument`] | [`ItemInput`] | [`ItemInput::create_stack`] |
//! | `item_predicate` | [`ItemPredicateArgument`] | [`ItemPredicate`] | [`ItemPredicate::test`] |
//!
//! Commands read a parsed value with `context.argument::<T>(name)` (Brigadier's typed
//! downcast) and resolve it with the source (`context.source()`) and the world.
//!
//! Errors are [`CommandSyntaxError`]s of kind [`ErrorType::Custom`] whose id is the vanilla
//! translation key; their arguments are kept typed ([`CommandSyntaxError::args`]) and their
//! message is a [`ComponentMessage`] holding the translatable component (rendered in English by
//! [`Message::string`]). Brigadier's own errors (`parsing.*`, `argument.literal.incorrect`) keep
//! Brigadier's kinds.

use std::fmt;

use plank_brigadier::{CommandSyntaxError, ErrorType, Message, MessageArg, MessageContent};
use plank_types::Identifier;
use plank_types::text::{Content, TextComponent};

use super::{CommandSource, ENTITY_SELECTORS_ATOM, Permission};

mod block;
mod bounds;
mod component;
mod coordinates;
mod entity;
mod item;
mod message;
mod nbt_path;
mod nbt_pretty;
mod profile;
mod resource;
mod scoreboard;
mod selector;
mod simple;
mod slot;
mod suggest;
pub mod world;

pub use block::{
    BlockInput, BlockPredicate, BlockPredicateArgument, BlockStateArgument,
    update_from_neighbour_shapes,
};
pub use bounds::{DoubleBounds, FloatDegrees, FloatRangeArgument, IntBounds, IntRangeArgument};
pub use component::{ComponentArgument, ParsedComponent, ParsedContent, StyleArgument};
pub use coordinates::{
    AngleArgument, BlockPosArgument, ColumnPosArgument, Coordinates, LocalCoordinates, ParsedAngle,
    RotationArgument, Vec2Argument, Vec3Argument, WorldCoordinate,
};
pub use entity::EntityArgument;
pub use item::{
    ItemArgument, ItemInput, ItemKind, ItemPredicate, ItemPredicateArgument, ItemTest,
    display_name, hover_name,
};
pub use message::{MessageArgument, MessagePart, ParsedMessage};
pub use nbt_path::{CompoundTagArgument, NbtPath, NbtPathArgument, NbtTagArgument, is_too_deep};
pub use nbt_pretty::to_pretty_component;
pub use profile::{GameProfileArgument, GameProfileTarget, unknown_player};
pub use resource::{
    ContextFloatProviderArgument, ContextIntProviderArgument, DimensionArgument, DimensionId,
    FeatureArgument, IdentifierArgument, ProviderRef, ResourceArgument, ResourceKeyArgument,
    ResourceOrTagArgument, ResourceOrTagKeyArgument, ResourceOrTagRef, ResourceRef,
    StorageArgument,
};
pub use scoreboard::{
    ObjectiveArgument, ObjectiveCriteriaArgument, OperationArgument, ScoreHolderArgument,
    ScoreHolderName, ScoreHolderTarget, ScoreboardSlotArgument, TeamArgument, TeamColorArgument,
    score_holder_names, score_holder_suggestions,
};
pub use selector::{
    Aabb, AdvancementCheck, EntitySelector, EntitySelectorParser, Order, SelectorPredicate,
    join_names, wrap_degrees,
};
pub use simple::{
    EntityAnchorArgument, GameModeArgument, HeightmapTypeArgument, SwizzleArgument,
    TemplateMirrorArgument, TemplateRotationArgument, TimeArgument, UuidArgument,
};
pub use slot::{
    LootModifierArgument, LootModifierValue, LootPredicateArgument, LootPredicateValue,
    SlotSourceArgument, SlotSourceValue, slot_range,
};
pub use suggest::{matches_sub_str, suggest_resources, suggest_strings};
pub use world::{CommandWorld, PlayerView};

/// The registry whose index is a parser's id in the `commands` packet.
pub const ARGUMENT_TYPE_REGISTRY: &str = "minecraft:command_argument_type";

/// The network id of argument parser `name` (`minecraft:command_argument_type` index), from
/// the generated registry tables.
pub fn parser_id(name: &str) -> Option<u32> {
    plank_data::registry::static_registry(ARGUMENT_TYPE_REGISTRY)?.id_of(name)
}

/// The properties of a validatable argument: the `VarInt` id of its context key set
/// (`minecraft:context_key_set`) in 26.4's wire form. 26.3's form has no such field.
pub fn context_key_set(name: &str) -> Vec<u8> {
    use plank_protocol::Encode;
    let id = plank_data::registry::static_registry("minecraft:context_key_set")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(0);
    let mut out = Vec::new();
    let _ = plank_protocol::types::VarInt(id).encode(&mut out);
    out
}

/// A text component used as a Brigadier [`Message`] (error messages and suggestion
/// tooltips). [`Message::string`] renders it in English with the server's language table, as
/// vanilla's `getString()` does; network code can downcast the message to send the component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentMessage(pub TextComponent);

impl MessageContent for ComponentMessage {
    fn string(&self) -> String {
        english(&self.0)
    }
}

impl fmt::Display for ComponentMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&english(&self.0))
    }
}

/// The plain English text of `component` (vanilla's `getString()` with the English table):
/// literal text as is, translatable text through `plank_data::lang`, children appended.
pub fn english(component: &TextComponent) -> String {
    let mut out = String::new();
    write_english(component, &mut out);
    out
}

fn write_english(component: &TextComponent, out: &mut String) {
    match &component.content {
        Content::Text(text) => out.push_str(text),
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            let args: Vec<String> = args.iter().map(super::feedback::render_arg).collect();
            match (plank_data::lang::get(key), fallback) {
                (Some(_), _) | (None, None) => {
                    out.push_str(&plank_data::lang::translate(key, &args));
                }
                (None, Some(fallback)) => out.push_str(&plank_data::lang::format(fallback, &args)),
            }
        }
        other => other.write_plain(out),
    }
    for child in &component.extra {
        write_english(child, out);
    }
}

/// A message holding `translatable(key, args)`.
pub(crate) fn translatable_message(key: &str, args: &[MessageArg]) -> Message {
    let args = args.iter().map(super::translation_arg).collect();
    Message::new(ComponentMessage(TextComponent::translatable_with(
        key, args,
    )))
}

/// A vanilla command error (`SimpleCommandExceptionType` / `Dynamic*CommandExceptionType`)
/// with translation key `key` and its arguments, without context.
pub(crate) fn command_error(key: &'static str, args: Vec<MessageArg>) -> CommandSyntaxError {
    CommandSyntaxError::new(ErrorType::Custom(key), translatable_message(key, &args))
        .with_args(args)
}

/// A text argument of an error.
pub(crate) fn text_arg(text: impl Into<String>) -> MessageArg {
    MessageArg::Text(text.into())
}

/// Whether `source` may use entity selectors (vanilla's `EntitySelectorParser.allowSelectors`:
/// the `minecraft:commands/entity_selectors` permission, granted from level 2).
pub fn allows_selectors(source: &CommandSource) -> bool {
    Identifier::minecraft(ENTITY_SELECTORS_ATOM)
        .is_ok_and(|atom| source.permissions.has(&Permission::Atom(atom)))
}

/// Encodes an identifier as the `commands` packet writes it (`VarInt` length, UTF-8).
pub(crate) fn encode_identifier(id: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 1);
    let mut length = u32::try_from(id.len()).unwrap_or(u32::MAX);
    loop {
        // Seven bits at a time.
        #[allow(clippy::cast_possible_truncation)]
        let byte = (length & 0x7F) as u8;
        length >>= 7;
        if length == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
    out.extend_from_slice(id.as_bytes());
    out
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Helpers shared by the argument tests.

    use plank_brigadier::{ArgumentType, ArgumentValue, CommandSyntaxError, StringReader};
    use plank_ports::LevelId;
    use plank_types::Vec3;
    use plank_types::text::TextComponent;

    use crate::game::commands::{CommandSource, PermissionSet};

    /// A player source with permission `level` at `pos`.
    pub fn player_source(level: u8, pos: Vec3) -> CommandSource {
        CommandSource::player(
            1,
            "Alice",
            TextComponent::text("Alice"),
            pos,
            (0.0, 0.0),
            LevelId::OVERWORLD,
            PermissionSet::level_based(level),
        )
    }

    /// The console source (level 4) at the origin.
    pub fn console() -> CommandSource {
        CommandSource::console(LevelId::OVERWORLD, Vec3::ZERO)
    }

    /// Parses `input` with `argument` for `source`; returns the value and the cursor after it.
    pub fn parse_with<A: ArgumentType<CommandSource>>(
        argument: &A,
        source: &CommandSource,
        input: &str,
    ) -> Result<(ArgumentValue, usize), CommandSyntaxError> {
        let mut reader = StringReader::new(input);
        argument
            .parse_with_source(&mut reader, source)
            .map(|value| (value, reader.cursor()))
    }

    /// Parses with the console and downcasts to `T`.
    pub fn value<T: Clone + 'static, A: ArgumentType<CommandSource>>(
        argument: &A,
        input: &str,
    ) -> T {
        let (value, _) = parse_with(argument, &console(), input)
            .unwrap_or_else(|e| panic!("{input}: {}", e.message()));
        value
            .downcast_ref::<T>()
            .unwrap_or_else(|| panic!("{input}: wrong type {}", value.type_name()))
            .clone()
    }

    /// Parses with `source` and returns the error's translation key, arguments and cursor.
    pub fn failure_for<A: ArgumentType<CommandSource>>(
        argument: &A,
        source: &CommandSource,
        input: &str,
    ) -> (String, Vec<String>, Option<usize>) {
        let error = parse_with(argument, source, input)
            .map(|(value, _)| value)
            .expect_err(input);
        (
            error.error_type().translation_key().to_owned(),
            error.args().iter().map(ToString::to_string).collect(),
            error.cursor(),
        )
    }

    /// [`failure_for`] with the console.
    pub fn failure<A: ArgumentType<CommandSource>>(
        argument: &A,
        input: &str,
    ) -> (String, Vec<String>, Option<usize>) {
        failure_for(argument, &console(), input)
    }

    /// The error's key and cursor only.
    pub fn key_at<A: ArgumentType<CommandSource>>(
        argument: &A,
        input: &str,
    ) -> (String, Option<usize>) {
        let (key, _, cursor) = failure(argument, input);
        (key, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_ids_come_from_the_registry() {
        let registry = plank_data::registry::static_registry(ARGUMENT_TYPE_REGISTRY).unwrap();
        for name in [
            "minecraft:bool",
            "minecraft:entity",
            "minecraft:time",
            "minecraft:uuid",
            "minecraft:word",
            "minecraft:quoted_string",
            "minecraft:greedy_string",
            "minecraft:resource",
        ] {
            assert_eq!(parser_id(name), registry.id_of(name), "{name}");
            assert!(parser_id(name).is_some(), "{name}");
        }
        assert_eq!(
            parser_id("brigadier:bool"),
            None,
            "26.3 name is not canonical"
        );
        assert_eq!(parser_id("minecraft:nope"), None);
    }

    #[test]
    fn identifiers_are_length_prefixed() {
        assert_eq!(encode_identifier("a:b"), vec![3, b'a', b':', b'b']);
        let long = "x".repeat(200);
        let encoded = encode_identifier(&long);
        assert_eq!(&encoded[..2], &[0xC8, 0x01]);
    }

    #[test]
    fn messages_render_in_english() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let message = translatable_message("argument.entity.options.unknown", &[text_arg("foo")]);
        assert_eq!(message.string(), "Unknown option 'foo'");
        let component = message.downcast_ref::<ComponentMessage>().unwrap();
        assert!(matches!(component.0.content, Content::Translatable { .. }));
    }
}
