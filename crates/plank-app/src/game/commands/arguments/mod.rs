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
mod particle;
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
pub(crate) use nbt_path::Selected;
pub use nbt_path::{CompoundTagArgument, NbtPath, NbtPathArgument, NbtTagArgument, is_too_deep};
pub use nbt_pretty::{to_component, to_pretty_component};
pub use particle::ParticleArgument;
pub use profile::{GameProfileArgument, GameProfileTarget, unknown_player};
pub(in crate::game) use resource::is_readable_dialog;
pub use resource::{
    ContextFloatProviderArgument, ContextIntProviderArgument, DialogArgument, DialogValue,
    DimensionArgument, DimensionId, FeatureArgument, IdentifierArgument, ProviderRef,
    ResourceArgument, ResourceKeyArgument, ResourceOrTagArgument, ResourceOrTagKeyArgument,
    ResourceOrTagRef, ResourceRef, StorageArgument, registry_entries, resource_exists,
};
pub use scoreboard::{
    ObjectiveArgument, ObjectiveCriteriaArgument, OperationArgument, ScoreHolderArgument,
    ScoreHolderName, ScoreHolderTarget, ScoreboardSlotArgument, TeamArgument, TeamColorArgument,
    score_holder_names, score_holder_suggestions,
};
pub use selector::{
    Aabb, AdvancementCheck, EntitySelector, EntitySelectorParser, Order, SelectorPredicate,
    join_components, join_names, wrap_degrees,
};
pub use simple::{
    EntityAnchorArgument, GameModeArgument, HeightmapTypeArgument, HexColorArgument,
    SwingAnimationArgument, SwizzleArgument, TemplateMirrorArgument, TemplateRotationArgument,
    TimeArgument, UuidArgument,
};
pub use slot::{
    LootModifierArgument, LootModifierValue, LootPredicateArgument, LootPredicateValue,
    LootTableArgument, LootTableValue, SlotArgument, SlotSourceArgument, SlotSourceValue,
    slot_range,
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
        plank_mojang::testing::install_registries().expect("official server jar");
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
    use plank_brigadier::{ArgumentType, ArgumentWire};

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

    /// Reads `data/<version>/registries.json`'s `minecraft:command_argument_type` entries.
    fn argument_type_data(version: &str) -> Vec<String> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let path = root.join("data").join(version).join("registries.json");
        let text =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        json["minecraft:command_argument_type"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry.as_str().unwrap().to_owned())
            .collect()
    }

    fn wire_of<A: ArgumentType<CommandSource>>(argument: &A) -> ArgumentWire {
        argument.wire().expect("argument type has a wire form")
    }

    fn single_argument_tree(
        parser: i32,
        properties: Vec<u8>,
    ) -> plank_protocol::packets::play::command::Commands {
        use plank_protocol::packets::play::command::{
            ArgumentParser, CommandNode, CommandNodeKind, Commands,
        };
        use plank_protocol::types::VarInt;
        let node = CommandNode {
            kind: CommandNodeKind::Argument {
                name: "arg".to_owned(),
                parser: ArgumentParser {
                    id: parser,
                    properties,
                },
                suggestions: None,
            },
            executable: false,
            restricted: false,
            children: Vec::new(),
            redirect: None,
        };
        Commands {
            nodes: vec![node],
            root_index: VarInt(0),
        }
    }

    fn translated_26_3(parser_name: &str, properties: &[u8]) -> (i32, Vec<u8>) {
        use plank_protocol::packets::play::command::{CommandNodeKind, Commands};
        use plank_protocol::version::VersionAdapter;
        use plank_protocol::{State, encode_packet};
        let parser = i32::try_from(parser_id(parser_name).expect("canonical parser"))
            .expect("parser id fits");
        let bytes = encode_packet(&single_argument_tree(parser, properties.to_vec())).unwrap();
        let wire = VersionAdapter::explicit(
            plank_data::GameVersion::V26_4,
            plank_data::GameVersion::V26_3,
        )
        .clientbound(State::Play, &bytes)
        .unwrap();
        let (_, body) = plank_protocol::frame::split_packet_id(&wire).unwrap();
        let mut body = body;
        let tree = Commands::decode_for(plank_data::GameVersion::V26_3, &mut body).unwrap();
        let CommandNodeKind::Argument { parser, .. } = &tree.nodes[0].kind else {
            panic!("not an argument");
        };
        (parser.id, parser.properties.clone())
    }

    fn translated_26_4(parser_26_3: i32, properties: &[u8]) -> (i32, Vec<u8>) {
        use plank_protocol::packets::play::command::{CommandNodeKind, Commands};
        use plank_protocol::types::VarInt;
        use plank_protocol::version::VersionAdapter;
        use plank_protocol::{Encode, State};
        let tree = single_argument_tree(parser_26_3, properties.to_vec());
        let mut body = Vec::new();
        tree.encode(&mut body).unwrap();
        let mut bytes = Vec::new();
        VarInt(plank_protocol::ids_26_3::play::clientbound::COMMANDS)
            .encode(&mut bytes)
            .unwrap();
        bytes.extend_from_slice(&body);
        let wire = VersionAdapter::explicit(
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        )
        .clientbound(State::Play, &bytes)
        .unwrap();
        let (_, body) = plank_protocol::frame::split_packet_id(&wire).unwrap();
        let mut body = body;
        let tree = Commands::decode_for(plank_data::GameVersion::V26_4, &mut body).unwrap();
        let CommandNodeKind::Argument { parser, .. } = &tree.nodes[0].kind else {
            panic!("not an argument");
        };
        (parser.id, parser.properties.clone())
    }

    fn report_path() -> Option<std::path::PathBuf> {
        let reference = std::env::var_os("PLANK_REFERENCE_DIR").map_or_else(
            || {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../..")
                    .join("reference")
            },
            std::path::PathBuf::from,
        );
        let path = reference.join("m6-research").join("commands.json");
        path.is_file().then_some(path)
    }

    /// A property-bearing node of the generator report as the Plank argument that encodes it
    /// and the expected 26.3 network properties. `None` for parsers without properties or not
    /// implemented by Plank.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "float bounds are f32 values written as JSON numbers; one property arm per report parser"
    )]
    fn report_argument(
        parser: &str,
        properties: Option<&serde_json::Value>,
    ) -> Option<(ArgumentWire, Vec<u8>)> {
        use plank_brigadier::arguments::{
            double_arg, double_range, float_arg, float_range, greedy_string, integer,
            integer_range, long_arg, long_range, string, word,
        };
        let number = |key: &str| properties.and_then(|p| p.get(key));
        let bounds =
            |width: usize, min: Option<&serde_json::Value>, max: Option<&serde_json::Value>| {
                let mut out = Vec::new();
                let mut flags = 0u8;
                if min.is_some() {
                    flags |= 1;
                }
                if max.is_some() {
                    flags |= 2;
                }
                out.push(flags);
                for value in [min, max].into_iter().flatten() {
                    if width == 4 {
                        let int = i32::try_from(value.as_i64().unwrap()).unwrap();
                        out.extend_from_slice(&int.to_be_bytes());
                    } else {
                        out.extend_from_slice(&value.as_i64().unwrap().to_be_bytes());
                    }
                }
                out
            };
        match parser {
            "brigadier:integer" => {
                let (min, max) = (number("min"), number("max"));
                let wire = if min.is_none() && max.is_none() {
                    wire_of(&integer())
                } else {
                    let min =
                        i32::try_from(min.map_or(i64::from(i32::MIN), |v| v.as_i64().unwrap()))
                            .unwrap();
                    let max =
                        i32::try_from(max.map_or(i64::from(i32::MAX), |v| v.as_i64().unwrap()))
                            .unwrap();
                    wire_of(&integer_range(min, max))
                };
                Some((wire, bounds(4, min, max)))
            }
            "brigadier:long" => {
                let (min, max) = (number("min"), number("max"));
                let wire = if min.is_none() && max.is_none() {
                    wire_of(&long_arg())
                } else {
                    let min = min.map_or(i64::MIN, |v| v.as_i64().unwrap());
                    let max = max.map_or(i64::MAX, |v| v.as_i64().unwrap());
                    wire_of(&long_range(min, max))
                };
                Some((wire, bounds(8, min, max)))
            }
            "brigadier:float" => {
                let (min, max) = (number("min"), number("max"));
                let wire = if min.is_none() && max.is_none() {
                    wire_of(&float_arg())
                } else {
                    let min = min.map_or(-f32::MAX, |v| v.as_f64().unwrap() as f32);
                    let max = max.map_or(f32::MAX, |v| v.as_f64().unwrap() as f32);
                    wire_of(&float_range(min, max))
                };
                let f32_bytes = |v: &serde_json::Value| (v.as_f64().unwrap() as f32).to_be_bytes();
                let mut out = Vec::new();
                let mut flags = 0u8;
                if min.is_some() {
                    flags |= 1;
                }
                if max.is_some() {
                    flags |= 2;
                }
                out.push(flags);
                if let Some(v) = min {
                    out.extend_from_slice(&f32_bytes(v));
                }
                if let Some(v) = max {
                    out.extend_from_slice(&f32_bytes(v));
                }
                Some((wire, out))
            }
            "brigadier:double" => {
                let (min, max) = (number("min"), number("max"));
                let wire = if min.is_none() && max.is_none() {
                    wire_of(&double_arg())
                } else {
                    let min = min.map_or(-f64::MAX, |v| v.as_f64().unwrap());
                    let max = max.map_or(f64::MAX, |v| v.as_f64().unwrap());
                    wire_of(&double_range(min, max))
                };
                let mut out = Vec::new();
                let mut flags = 0u8;
                if min.is_some() {
                    flags |= 1;
                }
                if max.is_some() {
                    flags |= 2;
                }
                out.push(flags);
                if let Some(v) = min {
                    out.extend_from_slice(&v.as_f64().unwrap().to_be_bytes());
                }
                if let Some(v) = max {
                    out.extend_from_slice(&v.as_f64().unwrap().to_be_bytes());
                }
                Some((wire, out))
            }
            "brigadier:string" => {
                let kind = properties
                    .and_then(|p| p.get("type"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("word");
                let (arg, code) = match kind {
                    "word" => (wire_of(&word()), 0u32),
                    "phrase" => (wire_of(&string()), 1),
                    "greedy" => (wire_of(&greedy_string()), 2),
                    other => panic!("unknown string kind {other}"),
                };
                let mut expected = Vec::new();
                let mut n = code;
                loop {
                    let byte = u8::try_from(n & 0x7F).unwrap();
                    n >>= 7;
                    if n == 0 {
                        expected.push(byte);
                        break;
                    }
                    expected.push(byte | 0x80);
                }
                Some((arg, expected))
            }
            "minecraft:entity" => {
                let amount = properties
                    .and_then(|p| p.get("amount"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("single");
                let ty = properties
                    .and_then(|p| p.get("type"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("entities");
                let argument = match (amount, ty) {
                    ("single", "players") => EntityArgument::player(),
                    ("single", _) => EntityArgument::entity(),
                    (_, "players") => EntityArgument::players(),
                    (_, _) => EntityArgument::entities(),
                };
                let flags = u8::from(amount == "single") | (u8::from(ty == "players") << 1);
                Some((wire_of(&argument), vec![flags]))
            }
            "minecraft:score_holder" => {
                let amount = properties
                    .and_then(|p| p.get("amount"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("single");
                let multiple = amount == "multiple";
                let wire = if multiple {
                    wire_of(&ScoreHolderArgument::multiple())
                } else {
                    wire_of(&ScoreHolderArgument::single())
                };
                Some((wire, vec![u8::from(multiple)]))
            }
            "minecraft:resource"
            | "minecraft:resource_key"
            | "minecraft:resource_or_tag"
            | "minecraft:resource_or_tag_key" => {
                let registry = properties
                    .and_then(|p| p.get("registry"))
                    .and_then(serde_json::Value::as_str)
                    .expect("registry property");
                let id = Identifier::parse(registry).unwrap();
                let wire = match parser {
                    "minecraft:resource" => wire_of(&ResourceArgument::new(id)),
                    "minecraft:resource_key" => wire_of(&ResourceKeyArgument::new(id)),
                    "minecraft:resource_or_tag" => wire_of(&ResourceOrTagArgument::new(id)),
                    _ => wire_of(&ResourceOrTagKeyArgument::new(id)),
                };
                Some((wire, encode_identifier(registry)))
            }
            "minecraft:time" => {
                let min = properties
                    .and_then(|p| p.get("min"))
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(i64::from(i32::MIN));
                let min = i32::try_from(min).unwrap();
                Some((
                    wire_of(&TimeArgument::with_minimum(min)),
                    min.to_be_bytes().to_vec(),
                ))
            }
            _ => None,
        }
    }

    /// Walks the generator report counting the property-bearing argument nodes whose parser
    /// id and properties match what Plank encodes for 26.3.
    fn visit_report_node(node: &serde_json::Value, data_3: &[String], checked: &mut usize) {
        if node["type"].as_str() == Some("argument")
            && let Some(parser) = node["parser"].as_str()
            && let Some((wire, expected)) = report_argument(parser, node.get("properties"))
        {
            let (id, properties) = translated_26_3(&wire.parser, &wire.properties);
            let expected_id = data_3
                .iter()
                .position(|name| name == parser)
                .expect("report parser is a 26.3 registry entry");
            assert_eq!(
                usize::try_from(id).ok(),
                Some(expected_id),
                "{parser}: 26.3 parser id"
            );
            assert_eq!(properties, expected, "{parser}: properties from the report");
            *checked += 1;
        }
        if let Some(children) = node["children"].as_object() {
            for child in children.values() {
                visit_report_node(child, data_3, checked);
            }
        }
    }

    /// One test for the whole argument-type table: every name and id of both versions' data
    /// sets, the parser numbers of every argument type Plank implements in both versions
    /// through the protocol adapter, and (when the data generator's command report is
    /// available) the properties of every property-bearing argument node against it.
    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "one table row per argument type and one property arm per report parser"
    )]
    fn argument_types_match_both_data_sets_and_the_generator_report() {
        use plank_brigadier::arguments::{
            BoolArgumentType, double_arg, float_arg, greedy_string, integer, long_arg, string, word,
        };
        use std::collections::BTreeSet;
        let data_3 = argument_type_data("26.3");
        let data_4 = argument_type_data("26.4");
        assert_eq!(data_3.len(), 62);
        assert_eq!(data_4.len(), 63);

        // The whole list of both versions matches the compiled-in registries and their
        // name-keyed translation, row by row.
        let registry_name = ARGUMENT_TYPE_REGISTRY;
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            let expected = if version == plank_data::GameVersion::V26_3 {
                &data_3
            } else {
                &data_4
            };
            let registry =
                plank_data::registry::static_registry_for(version, registry_name).unwrap();
            assert_eq!(registry.entries.len(), expected.len(), "{version}");
            for (id, name) in expected.iter().enumerate() {
                assert_eq!(registry.entries[id], name, "{version} {id}");
                assert_eq!(
                    registry.id_of(name),
                    Some(u32::try_from(id).unwrap()),
                    "{version} {name}"
                );
                assert_eq!(
                    registry.entry(u32::try_from(id).unwrap()),
                    Some(name.as_str())
                );
                assert_eq!(
                    plank_data::translation::entry_name(
                        registry_name,
                        version,
                        i32::try_from(id).unwrap()
                    ),
                    Some(name.as_str()),
                    "{version} {id}"
                );
                assert_eq!(
                    plank_data::translation::entry_id(registry_name, version, name),
                    Some(i32::try_from(id).unwrap()),
                    "{version} {name}"
                );
            }
        }
        // The translation between the two full lists: a shared name keeps its row in the
        // other release's index; an entry only one release has has no direct index there
        // (renamed argument types resolve through LEGACY in the adapter).
        for (id, name) in data_4.iter().enumerate() {
            let expected = data_3
                .iter()
                .position(|other| other == name)
                .map(|id| i32::try_from(id).unwrap());
            assert_eq!(
                plank_data::translation::map_id(
                    registry_name,
                    i32::try_from(id).unwrap(),
                    plank_data::GameVersion::V26_4,
                    plank_data::GameVersion::V26_3,
                ),
                expected,
                "26.4 {name}"
            );
        }
        for (id, name) in data_3.iter().enumerate() {
            let expected = data_4
                .iter()
                .position(|other| other == name)
                .map(|id| i32::try_from(id).unwrap());
            assert_eq!(
                plank_data::translation::map_id(
                    registry_name,
                    i32::try_from(id).unwrap(),
                    plank_data::GameVersion::V26_3,
                    plank_data::GameVersion::V26_4,
                ),
                expected,
                "26.3 {name}"
            );
        }

        // Every argument type Plank implements, with a configured sample for its properties.
        let rows: Vec<(&str, ArgumentWire)> = vec![
            ("minecraft:bool", wire_of(&BoolArgumentType)),
            ("minecraft:float", wire_of(&float_arg())),
            ("minecraft:double", wire_of(&double_arg())),
            ("minecraft:integer", wire_of(&integer())),
            ("minecraft:long", wire_of(&long_arg())),
            ("minecraft:word", wire_of(&word())),
            ("minecraft:quoted_string", wire_of(&string())),
            ("minecraft:greedy_string", wire_of(&greedy_string())),
            ("minecraft:entity", wire_of(&EntityArgument::entity())),
            ("minecraft:game_profile", wire_of(&GameProfileArgument)),
            ("minecraft:block_pos", wire_of(&BlockPosArgument)),
            ("minecraft:column_pos", wire_of(&ColumnPosArgument)),
            ("minecraft:vec3", wire_of(&Vec3Argument::vec3())),
            ("minecraft:vec2", wire_of(&Vec2Argument::vec2())),
            ("minecraft:block_state", wire_of(&BlockStateArgument)),
            (
                "minecraft:block_predicate",
                wire_of(&BlockPredicateArgument),
            ),
            ("minecraft:item_stack", wire_of(&ItemArgument)),
            ("minecraft:item_predicate", wire_of(&ItemPredicateArgument)),
            ("minecraft:component", wire_of(&ComponentArgument)),
            ("minecraft:style", wire_of(&StyleArgument)),
            ("minecraft:message", wire_of(&MessageArgument)),
            ("minecraft:nbt_compound_tag", wire_of(&CompoundTagArgument)),
            ("minecraft:nbt_tag", wire_of(&NbtTagArgument)),
            ("minecraft:nbt_path", wire_of(&NbtPathArgument)),
            ("minecraft:objective", wire_of(&ObjectiveArgument)),
            (
                "minecraft:objective_criteria",
                wire_of(&ObjectiveCriteriaArgument),
            ),
            ("minecraft:operation", wire_of(&OperationArgument)),
            ("minecraft:angle", wire_of(&AngleArgument)),
            ("minecraft:rotation", wire_of(&RotationArgument)),
            (
                "minecraft:scoreboard_slot",
                wire_of(&ScoreboardSlotArgument),
            ),
            (
                "minecraft:score_holder",
                wire_of(&ScoreHolderArgument::single()),
            ),
            (
                "minecraft:score_holder",
                wire_of(&ScoreHolderArgument::multiple()),
            ),
            ("minecraft:swizzle", wire_of(&SwizzleArgument)),
            ("minecraft:team", wire_of(&TeamArgument)),
            ("minecraft:team_color", wire_of(&TeamColorArgument)),
            ("minecraft:resource_location", wire_of(&IdentifierArgument)),
            ("minecraft:entity_anchor", wire_of(&EntityAnchorArgument)),
            ("minecraft:int_range", wire_of(&IntRangeArgument)),
            ("minecraft:float_range", wire_of(&FloatRangeArgument)),
            ("minecraft:dimension", wire_of(&DimensionArgument)),
            ("minecraft:gamemode", wire_of(&GameModeArgument)),
            ("minecraft:time", wire_of(&TimeArgument::time())),
            (
                "minecraft:resource",
                wire_of(&ResourceArgument::new(
                    Identifier::minecraft("timeline").unwrap(),
                )),
            ),
            (
                "minecraft:resource",
                wire_of(&ResourceKeyArgument::new(
                    Identifier::minecraft("recipe").unwrap(),
                )),
            ),
            (
                "minecraft:resource_or_tag",
                wire_of(&ResourceOrTagArgument::new(
                    Identifier::parse("minecraft:worldgen/biome").unwrap(),
                )),
            ),
            (
                "minecraft:resource_or_tag",
                wire_of(&ResourceOrTagKeyArgument::new(
                    Identifier::parse("minecraft:worldgen/structure").unwrap(),
                )),
            ),
            (
                "minecraft:template_mirror",
                wire_of(&TemplateMirrorArgument),
            ),
            (
                "minecraft:template_rotation",
                wire_of(&TemplateRotationArgument),
            ),
            ("minecraft:heightmap", wire_of(&HeightmapTypeArgument)),
            ("minecraft:loot_modifier", wire_of(&LootModifierArgument)),
            ("minecraft:loot_predicate", wire_of(&LootPredicateArgument)),
            (
                "minecraft:loot_table",
                wire_of(&LootTableArgument::fishing()),
            ),
            ("minecraft:item_slot", wire_of(&SlotArgument)),
            ("minecraft:slot_source", wire_of(&SlotSourceArgument)),
            (
                "minecraft:context_float_provider",
                wire_of(&ContextFloatProviderArgument),
            ),
            (
                "minecraft:context_int_provider",
                wire_of(&ContextIntProviderArgument),
            ),
            ("minecraft:feature", wire_of(&FeatureArgument)),
            ("minecraft:dialog", wire_of(&DialogArgument)),
            ("minecraft:hex_color", wire_of(&HexColorArgument)),
            ("minecraft:uuid", wire_of(&UuidArgument)),
            ("minecraft:particle", wire_of(&ParticleArgument)),
            (
                "minecraft:swing_animation",
                wire_of(&SwingAnimationArgument),
            ),
            ("minecraft:resource_location", wire_of(&StorageArgument)),
        ];
        let mut canonical_names = BTreeSet::new();
        for (expected, wire) in &rows {
            assert_eq!(wire.parser, *expected, "wire parser name");
            let parser = parser_id(expected)
                .unwrap_or_else(|| panic!("{expected} missing from the 26.4 data set"));
            assert_eq!(
                parser,
                u32::try_from(
                    data_4
                        .iter()
                        .position(|name| name == expected)
                        .unwrap_or_else(|| panic!("{expected} missing from 26.4"))
                )
                .unwrap(),
                "{expected} canonical id"
            );
            canonical_names.insert(*expected);
            let (id_3, props_3) = translated_26_3(expected, &wire.properties);
            assert!(
                data_3
                    .iter()
                    .any(|_| usize::try_from(id_3).is_ok_and(|i| i < data_3.len())),
                "{expected}: 26.3 parser id {id_3}"
            );
            let name_3 = plank_data::translation::entry_name(
                registry_name,
                plank_data::GameVersion::V26_3,
                id_3,
            )
            .unwrap_or_else(|| panic!("{expected}: no 26.3 name for id {id_3}"));
            assert_eq!(
                data_3.iter().position(|name| name == name_3),
                usize::try_from(id_3).ok(),
                "{expected}: 26.3 row {name_3} id {id_3}"
            );
            let (id_4, props_4) = translated_26_4(id_3, &props_3);
            assert_eq!(
                id_4,
                i32::try_from(parser).unwrap(),
                "{expected}: back to canonical"
            );
            let drops_context = matches!(
                *expected,
                "minecraft:slot_source"
                    | "minecraft:loot_modifier"
                    | "minecraft:loot_predicate"
                    | "minecraft:loot_table"
                    | "minecraft:context_float_provider"
                    | "minecraft:context_int_provider"
            );
            if !drops_context {
                assert_eq!(
                    props_4, wire.properties,
                    "{expected}: properties round trip"
                );
            }
        }

        // No argument parser of the built-in command tree is missing from the table.
        {
            use plank_protocol::packets::play::command::CommandNodeKind;
            let registry = crate::game::commands::CommandRegistry::vanilla();
            let packet = crate::game::commands::tree::commands_packet(registry.dispatcher(), 4);
            for node in &packet.nodes {
                if let CommandNodeKind::Argument { parser, .. } = &node.kind {
                    let name = plank_data::translation::entry_name(
                        registry_name,
                        plank_data::GameVersion::V26_4,
                        parser.id,
                    )
                    .unwrap();
                    assert!(
                        canonical_names.contains(name),
                        "argument type {name} is missing from the table"
                    );
                }
            }
        }

        // The data generator's command report, when present: every property-bearing node's
        // parser id and properties match what the argument type encodes for 26.3.
        if let Some(path) = report_path() {
            let report: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let mut checked = 0usize;
            visit_report_node(&report, &data_3, &mut checked);
            assert!(
                checked > 0,
                "the generator report has no property-bearing nodes"
            );
        }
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
