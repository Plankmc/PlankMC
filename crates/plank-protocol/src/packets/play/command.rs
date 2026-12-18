//! Command packets of the play state: the command tree and suggestions (clientbound), command
//! execution and suggestion requests (serverbound), and the entity event that carries a
//! player's permission level.
//!
//! The tree is modelled as a neutral list of nodes ([`CommandNode`]): the protocol crate knows
//! the node layout and how long each argument parser's properties are, but not what they mean.
//! The application builds the list from its command dispatcher.

use plank_data::GameVersion;
use plank_types::{Identifier, TextComponent};

use crate::codec::take;
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{BoundedString, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Paper's cap on the command string of `chat_command` and `chat_command_signed`
/// (`paper.maxChatCommandInputSize`, default 256); vanilla allows 32767. A longer command is a
/// decode error, as in Paper.
pub const MAX_CHAT_COMMAND_LENGTH: usize = 256;

/// The longest suggestion request vanilla decodes for a player who may use command blocks
/// (op level 2 or more). For other players vanilla's limit is
/// [`MAX_SUGGESTION_REQUEST_LENGTH_DEFAULT`]; the application applies it (an over-long request
/// is skipped, not a disconnect).
pub const MAX_SUGGESTION_REQUEST_LENGTH: usize = 32500;

/// The longest suggestion request vanilla accepts from a player who cannot use command blocks.
pub const MAX_SUGGESTION_REQUEST_LENGTH_DEFAULT: usize = 256;

/// The most argument signatures a signed command carries (`ArgumentSignatures`).
pub const MAX_ARGUMENT_SIGNATURES: usize = 8;

/// The longest signed argument name.
pub const MAX_ARGUMENT_NAME_LENGTH: usize = 16;

// =============================================================================================
// Command tree
// =============================================================================================

/// Node flag bits of the `commands` packet.
pub mod node_flags {
    /// Mask of the node type (0 root, 1 literal, 2 argument).
    pub const TYPE_MASK: u8 = 0x03;
    /// Root node type.
    pub const TYPE_ROOT: u8 = 0;
    /// Literal node type.
    pub const TYPE_LITERAL: u8 = 1;
    /// Argument node type.
    pub const TYPE_ARGUMENT: u8 = 2;
    /// The node has a command (input ending here is executable).
    pub const EXECUTABLE: u8 = 0x04;
    /// The node redirects to another node.
    pub const REDIRECT: u8 = 0x08;
    /// The argument node has a suggestion provider id.
    pub const SUGGESTIONS: u8 = 0x10;
    /// The node's requirement fails for a source without permissions.
    pub const RESTRICTED: u8 = 0x20;
}

/// Network ids of the argument parsers whose properties are not empty
/// (`minecraft:command_argument_type` registry order).
pub mod parser_id {
    /// `minecraft:float`: number bounds as `f32`.
    pub const FLOAT: i32 = 15;
    /// `minecraft:double`: number bounds as `f64`.
    pub const DOUBLE: i32 = 11;
    /// `minecraft:integer`: number bounds as `i32`.
    pub const INTEGER: i32 = 24;
    /// `minecraft:long`: number bounds as `i64`.
    pub const LONG: i32 = 29;
    /// `minecraft:word`: a single unquoted word.
    pub const WORD: i32 = 62;
    /// `minecraft:quoted_string`: a word or quoted phrase.
    pub const QUOTED_STRING: i32 = 42;
    /// `minecraft:greedy_string`: the rest of the input.
    pub const GREEDY_STRING: i32 = 20;
    /// `minecraft:entity`: `u8` flags (0x01 single, 0x02 players only).
    pub const ENTITY: i32 = 12;
    /// `minecraft:score_holder`: `u8` flags (0x01 multiple).
    pub const SCORE_HOLDER: i32 = 48;
    /// `minecraft:time`: `i32` minimum.
    pub const TIME: i32 = 58;
    /// `minecraft:resource_or_tag`: registry identifier.
    pub const RESOURCE_OR_TAG: i32 = 45;
    /// `minecraft:resource`: registry identifier.
    pub const RESOURCE: i32 = 43;
    /// `minecraft:resource_selector`: registry identifier.
    pub const RESOURCE_SELECTOR: i32 = 46;
    /// The highest parser id in the canonical 26.4 registry (`minecraft:word`).
    pub const LAST: i32 = 62;
}

/// An argument node's parser: its network id and its properties exactly as written on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArgumentParser {
    /// `minecraft:command_argument_type` network id (see [`parser_id`]).
    pub id: i32,
    /// Encoded properties (empty for most parsers).
    pub properties: Vec<u8>,
}

impl ArgumentParser {
    /// A parser without properties.
    pub fn plain(id: i32) -> Self {
        Self {
            id,
            properties: Vec::new(),
        }
    }

    /// Reads the properties of parser `id` from `input`, which the layout of each parser
    /// determines (there is no length prefix). The parser is identified by its *name* in the
    /// compiled-in `minecraft:command_argument_type` registry, never by a hard-coded id, so the
    /// same code decodes either version's tree.
    /// Reads the properties of parser `id` resolved against `version`'s parser registry (or
    /// the canonical registry when `version` is `None`).
    fn decode_properties_in(
        version: Option<GameVersion>,
        id: i32,
        input: &mut &[u8],
    ) -> Result<Vec<u8>, DecodeError> {
        let start = *input;
        let registry = match version {
            Some(version) => plank_data::registry::static_registry_for(
                version,
                "minecraft:command_argument_type",
            ),
            None => plank_data::registry::static_registry("minecraft:command_argument_type"),
        };
        let name = u32::try_from(id)
            .ok()
            .and_then(|id| registry.and_then(|registry| registry.entry(id)))
            .ok_or(DecodeError::InvalidValue {
                what: "command argument parser id",
                value: id.into(),
            })?;
        let version = version.unwrap_or_else(plank_data::translation::canonical_version);
        let properties = Props::read(property_layout(version, name), input)?;
        if let Props::StringKind(kind) = properties
            && !(0..=2).contains(&kind)
        {
            return Err(DecodeError::InvalidValue {
                what: "string argument kind",
                value: kind.into(),
            });
        }
        let used = start.len() - input.len();
        Ok(start[..used].to_vec())
    }
}

/// How an argument parser's properties are laid out on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertyLayout {
    /// No properties.
    None,
    /// `u8` flags then each present bound of this width.
    NumberBounds(usize),
    /// A `VarInt` string kind (0 word, 1 quotable phrase, 2 greedy).
    StringKind,
    /// One flags byte.
    ByteFlags,
    /// One big-endian `i32`.
    Int,
    /// A registry identifier.
    RegistryId,
    /// 26.4's `vec2`/`vec3` automatic-centring boolean.
    Centering,
    /// 26.4's `time` bounds: a `u8` flags byte then each present big-endian `i32`.
    TimeBounds,
    /// 26.4's context key set id of a validatable argument (`VarInt`).
    ContextKeySet,
}

/// The property layout of the parser registered as `name` in `version`.
///
/// 26.4 split `brigadier:string` into `minecraft:word`, `greedy_string` and `quoted_string`
/// (which carry no kind), added the centring boolean of `vec2`/`vec3`, replaced `time`'s single
/// minimum with flags and optional bounds, and appended a context key set id to the
/// validatable arguments. The other parsers keep their layout across the two releases.
pub(crate) fn property_layout(version: GameVersion, name: &str) -> PropertyLayout {
    let modern = version.at_least(GameVersion::V26_4);
    match name {
        "brigadier:float" | "minecraft:float" | "brigadier:integer" | "minecraft:integer" => {
            PropertyLayout::NumberBounds(4)
        }
        "brigadier:double" | "minecraft:double" | "brigadier:long" | "minecraft:long" => {
            PropertyLayout::NumberBounds(8)
        }
        "brigadier:string" => PropertyLayout::StringKind,
        "minecraft:word" | "minecraft:greedy_string" | "minecraft:quoted_string" => {
            PropertyLayout::None
        }
        "minecraft:entity" | "minecraft:score_holder" => PropertyLayout::ByteFlags,
        "minecraft:vec2" | "minecraft:vec3" => {
            if modern {
                PropertyLayout::Centering
            } else {
                PropertyLayout::None
            }
        }
        "minecraft:time" => {
            if modern {
                PropertyLayout::TimeBounds
            } else {
                PropertyLayout::Int
            }
        }
        "minecraft:resource"
        | "minecraft:resource_or_tag"
        | "minecraft:resource_key"
        | "minecraft:resource_or_tag_key"
        | "minecraft:resource_selector" => PropertyLayout::RegistryId,
        "minecraft:context_float_provider"
        | "minecraft:context_int_provider"
        | "minecraft:loot_modifier"
        | "minecraft:loot_predicate"
        | "minecraft:loot_table"
        | "minecraft:slot_source" => {
            if modern {
                PropertyLayout::ContextKeySet
            } else {
                PropertyLayout::None
            }
        }
        _ => PropertyLayout::None,
    }
}

/// A parser's properties as a value both versions can write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Props {
    /// Nothing.
    None,
    /// Number bounds: flags and the present bounds, opaque in their width.
    Bounds {
        /// Bytes per bound (4 or 8).
        width: usize,
        /// 0x01 min, 0x02 max.
        flags: u8,
        /// The present bounds, in order.
        bounds: Vec<u8>,
    },
    /// A `brigadier:string` kind.
    StringKind(i32),
    /// One flags byte.
    Flags(u8),
    /// One big-endian `i32`.
    Int(i32),
    /// A registry identifier.
    Registry(Identifier),
    /// 26.4's centring boolean.
    Centering(bool),
    /// `time` bounds.
    Time {
        /// Minimum.
        min: Option<i32>,
        /// Maximum.
        max: Option<i32>,
    },
    /// A context key set id.
    ContextKey(i32),
}

impl Props {
    /// Reads `layout`'s properties from `input`.
    pub(crate) fn read(layout: PropertyLayout, input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(match layout {
            PropertyLayout::None => Self::None,
            PropertyLayout::NumberBounds(width) => {
                let flags = u8::decode(input)?;
                let mut bounds = Vec::new();
                if flags & 0x01 != 0 {
                    bounds.extend_from_slice(take(input, width)?);
                }
                if flags & 0x02 != 0 {
                    bounds.extend_from_slice(take(input, width)?);
                }
                Self::Bounds {
                    width,
                    flags,
                    bounds,
                }
            }
            PropertyLayout::StringKind => Self::StringKind(VarInt::decode(input)?.0),
            PropertyLayout::ByteFlags => Self::Flags(u8::decode(input)?),
            PropertyLayout::Int => Self::Int(i32::decode(input)?),
            PropertyLayout::RegistryId => Self::Registry(Identifier::decode(input)?),
            PropertyLayout::Centering => Self::Centering(bool::decode(input)?),
            PropertyLayout::TimeBounds => {
                let flags = u8::decode(input)?;
                let min = if flags & 0x01 != 0 {
                    Some(i32::decode(input)?)
                } else {
                    None
                };
                let max = if flags & 0x02 != 0 {
                    Some(i32::decode(input)?)
                } else {
                    None
                };
                Self::Time { min, max }
            }
            PropertyLayout::ContextKeySet => Self::ContextKey(VarInt::decode(input)?.0),
        })
    }

    /// Writes these properties as `layout` encodes them.
    pub(crate) fn write(
        &self,
        layout: PropertyLayout,
        out: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        match (self, layout) {
            (Self::None | Self::Centering(_) | Self::ContextKey(_), PropertyLayout::None) => {}
            (
                Self::Bounds {
                    width,
                    flags,
                    bounds,
                },
                PropertyLayout::NumberBounds(target),
            ) => {
                if width != &target {
                    return Err(EncodeError::InvalidValue("number bounds width"));
                }
                u8::encode(flags, out)?;
                out.extend_from_slice(bounds);
            }
            (Self::StringKind(kind), PropertyLayout::StringKind) => {
                VarInt::encode(&VarInt(*kind), out)?;
            }
            (Self::Flags(flags), PropertyLayout::ByteFlags) => u8::encode(flags, out)?,
            (Self::Int(value), PropertyLayout::Int) => i32::encode(value, out)?,
            (Self::Registry(id), PropertyLayout::RegistryId) => id.encode(out)?,
            (Self::Centering(value), PropertyLayout::Centering) => bool::encode(value, out)?,
            // 26.3's wire has no centring byte: the client knows it from its own argument
            // class, and every 26.4 node Plank sends is centred.
            (Self::None, PropertyLayout::Centering) => bool::encode(&true, out)?,
            (Self::Time { min, max }, PropertyLayout::TimeBounds) => {
                let flags = u8::from(min.is_some()) | (u8::from(max.is_some()) << 1);
                u8::encode(&flags, out)?;
                if let Some(min) = min {
                    i32::encode(min, out)?;
                }
                if let Some(max) = max {
                    i32::encode(max, out)?;
                }
            }
            // 26.3 writes one minimum; the absent bound is `i32::MIN`, as vanilla's
            // `IntegerArgumentType` does.
            (Self::Time { min, .. }, PropertyLayout::Int) => {
                i32::encode(&min.unwrap_or(i32::MIN), out)?;
            }
            (Self::Int(min), PropertyLayout::TimeBounds) => {
                let flags = u8::from(*min != i32::MIN);
                u8::encode(&flags, out)?;
                if flags != 0 {
                    i32::encode(min, out)?;
                }
            }
            (Self::ContextKey(id), PropertyLayout::ContextKeySet) => {
                VarInt::encode(&VarInt(*id), out)?;
            }
            // 26.3's wire has no context key set: the parser's key set is a constant of the
            // command class, so a client-side normalization cannot recover it.
            (Self::None, PropertyLayout::ContextKeySet) => VarInt::encode(&VarInt(0), out)?,
            (value, layout) => {
                let _ = (value, layout);
                return Err(EncodeError::InvalidValue("command argument properties"));
            }
        }
        Ok(())
    }
}

/// A node's suggestion provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Suggestions {
    /// A provider of `minecraft:command_suggestion_type` (`minecraft:ask_server`, ...);
    /// 26.3 writes its identifier.
    Named(Identifier),
    /// 26.4's `minecraft:literal` provider: the suggestions themselves.
    Literal(Vec<String>),
}

/// The version whose suggestion provider ids are written: the session's during translation,
/// the canonical one otherwise.
fn suggestion_encode_version() -> GameVersion {
    crate::types::packet_encode_version().unwrap_or_else(plank_data::translation::canonical_version)
}

impl std::fmt::Display for Suggestions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Named(id) => f.write_str(id.as_str()),
            Self::Literal(values) => f.write_str(&values.join(", ")),
        }
    }
}

impl Suggestions {
    /// The provider as `version` writes it: 26.3 writes the identifier, 26.4 the registry id
    /// of `minecraft:command_suggestion_type` and the type's data (the literal's values).
    fn encode_in(&self, version: GameVersion, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        if !version.at_least(GameVersion::V26_4) {
            return match self {
                Self::Named(id) => id.encode(out),
                // 26.3 has no literal provider; its tick command asked the server.
                Self::Literal(_) => Identifier::minecraft("ask_server")
                    .map_err(|_| EncodeError::InvalidValue("suggestion provider"))?
                    .encode(out),
            };
        }
        let (name, values): (&str, Option<&[String]>) = match self {
            Self::Named(id) => (id.as_str(), None),
            Self::Literal(values) => ("minecraft:literal", Some(values)),
        };
        let registry =
            plank_data::registry::static_registry_for(version, "minecraft:command_suggestion_type")
                .ok_or(EncodeError::InvalidValue(
                    "no command suggestion type registry",
                ))?;
        let id = registry
            .id_of(name)
            .ok_or(EncodeError::InvalidValue("unknown suggestion provider"))?;
        VarInt::encode(
            &VarInt(
                i32::try_from(id).map_err(|_| {
                    EncodeError::InvalidValue("suggestion provider id out of range")
                })?,
            ),
            out,
        )?;
        if let Some(values) = values {
            VarInt::encode(
                &VarInt(
                    i32::try_from(values.len())
                        .map_err(|_| EncodeError::CollectionTooLarge(values.len()))?,
                ),
                out,
            )?;
            for value in values {
                value.encode(out)?;
            }
        }
        Ok(())
    }

    /// The provider `version` encodes in `input`.
    fn decode_in(version: GameVersion, input: &mut &[u8]) -> Result<Self, DecodeError> {
        if !version.at_least(GameVersion::V26_4) {
            return Ok(Self::Named(Identifier::decode(input)?));
        }
        let id = VarInt::decode(input)?.0;
        let registry =
            plank_data::registry::static_registry_for(version, "minecraft:command_suggestion_type")
                .ok_or(DecodeError::InvalidValue {
                    what: "command suggestion type registry",
                    value: id.into(),
                })?;
        let name = u32::try_from(id)
            .ok()
            .and_then(|id| registry.entry(id))
            .ok_or(DecodeError::InvalidValue {
                what: "command suggestion type id",
                value: id.into(),
            })?;
        if name == "minecraft:literal" {
            let len = VarInt::decode(input)?.0;
            let mut values = Vec::new();
            for _ in 0..len {
                values.push(String::decode(input)?);
            }
            Ok(Self::Literal(values))
        } else {
            Ok(Self::Named(Identifier::parse(name)?))
        }
    }
}

/// What kind of node a [`CommandNode`] is, with the data each kind carries.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CommandNodeKind {
    /// The root (no name).
    Root,
    /// A literal word.
    Literal {
        /// The literal.
        name: String,
    },
    /// An argument.
    Argument {
        /// The argument name.
        name: String,
        /// Its parser.
        parser: ArgumentParser,
        /// The suggestion provider, if any.
        suggestions: Option<Suggestions>,
    },
}

/// One node of the `commands` packet, referring to others by index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CommandNode {
    /// Kind and kind-specific data.
    pub kind: CommandNodeKind,
    /// Input ending at this node is executable.
    pub executable: bool,
    /// The node's requirement fails for a source without permissions.
    pub restricted: bool,
    /// Indices of the children, in order.
    pub children: Vec<i32>,
    /// Index of the redirect target.
    pub redirect: Option<i32>,
}

impl CommandNode {
    /// The flags byte of this node.
    pub fn flags(&self) -> u8 {
        let mut flags = match &self.kind {
            CommandNodeKind::Root => node_flags::TYPE_ROOT,
            CommandNodeKind::Literal { .. } => node_flags::TYPE_LITERAL,
            CommandNodeKind::Argument { suggestions, .. } => {
                node_flags::TYPE_ARGUMENT
                    | if suggestions.is_some() {
                        node_flags::SUGGESTIONS
                    } else {
                        0
                    }
            }
        };
        if self.executable {
            flags |= node_flags::EXECUTABLE;
        }
        if self.redirect.is_some() {
            flags |= node_flags::REDIRECT;
        }
        if self.restricted {
            flags |= node_flags::RESTRICTED;
        }
        flags
    }
}

impl Encode for CommandNode {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        self.flags().encode(out)?;
        let children: Vec<VarInt> = self.children.iter().copied().map(VarInt).collect();
        children.encode(out)?;
        if let Some(redirect) = self.redirect {
            VarInt(redirect).encode(out)?;
        }
        match &self.kind {
            CommandNodeKind::Root => {}
            CommandNodeKind::Literal { name } => name.encode(out)?,
            CommandNodeKind::Argument {
                name,
                parser,
                suggestions,
            } => {
                name.encode(out)?;
                VarInt(parser.id).encode(out)?;
                out.extend_from_slice(&parser.properties);
                if let Some(suggestions) = suggestions {
                    suggestions.encode_in(suggestion_encode_version(), out)?;
                }
            }
        }
        Ok(())
    }
}

impl CommandNode {
    /// Decodes a node whose argument parsers are numbered in `version`'s registry.
    pub fn decode_for(version: GameVersion, input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::decode_in(Some(version), input)
    }

    fn decode_in(version: Option<GameVersion>, input: &mut &[u8]) -> Result<Self, DecodeError> {
        let flags = u8::decode(input)?;
        let children = Vec::<VarInt>::decode(input)?
            .into_iter()
            .map(|c| c.0)
            .collect();
        let redirect = if flags & node_flags::REDIRECT != 0 {
            Some(VarInt::decode(input)?.0)
        } else {
            None
        };
        let kind = match flags & node_flags::TYPE_MASK {
            node_flags::TYPE_ROOT => CommandNodeKind::Root,
            node_flags::TYPE_LITERAL => CommandNodeKind::Literal {
                name: String::decode(input)?,
            },
            node_flags::TYPE_ARGUMENT => {
                let name = String::decode(input)?;
                let id = VarInt::decode(input)?.0;
                let properties = ArgumentParser::decode_properties_in(version, id, input)?;
                let suggestions = if flags & node_flags::SUGGESTIONS != 0 {
                    Some(Suggestions::decode_in(
                        version.unwrap_or_else(plank_data::translation::canonical_version),
                        input,
                    )?)
                } else {
                    None
                };
                CommandNodeKind::Argument {
                    name,
                    parser: ArgumentParser { id, properties },
                    suggestions,
                }
            }
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "command node type",
                    value: other.into(),
                });
            }
        };
        let node = Self {
            kind,
            executable: flags & node_flags::EXECUTABLE != 0,
            restricted: flags & node_flags::RESTRICTED != 0,
            children,
            redirect,
        };
        // Only lossless layouts are accepted: unknown bits, or a suggestion flag on a node
        // that is not an argument, would not survive a re-encode.
        if node.flags() != flags {
            return Err(DecodeError::InvalidValue {
                what: "command node flags",
                value: flags.into(),
            });
        }
        Ok(node)
    }
}

impl Decode for CommandNode {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::decode_in(None, input)
    }
}

/// `minecraft:commands`: the command tree the player may use.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::COMMANDS)]
pub struct Commands {
    /// Every node; vanilla numbers them breadth-first from the root.
    pub nodes: Vec<CommandNode>,
    /// Index of the root node (0 in practice).
    pub root_index: VarInt,
}

impl Commands {
    /// Decodes a command tree whose argument parser ids are numbered in `version`'s registry
    /// (the parser ids and properties stay in `version`'s form; translate with the version
    /// adapter to get canonical ids).
    pub fn decode_for(version: GameVersion, input: &mut &[u8]) -> Result<Self, DecodeError> {
        let len = crate::codec::read_length(input)?;
        let mut nodes = Vec::with_capacity(len);
        for _ in 0..len {
            nodes.push(CommandNode::decode_for(version, input)?);
        }
        let root_index = VarInt::decode(input)?;
        Ok(Self { nodes, root_index })
    }
}

// =============================================================================================
// Suggestions
// =============================================================================================

/// One suggestion of [`CommandSuggestions`].
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct SuggestionEntry {
    /// The text to insert.
    pub text: String,
    /// The tooltip, if any.
    pub tooltip: Option<TextComponent>,
}

/// `minecraft:command_suggestions`: the answer to a [`CommandSuggestion`] request.
///
/// `start` and `length` are the replaced range in UTF-16 units of the request string. Empty
/// suggestions are written as start 0, length 0 and no entries.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::COMMAND_SUGGESTIONS)]
pub struct CommandSuggestions {
    /// The request id, echoed.
    pub id: VarInt,
    /// Start of the replaced range.
    pub start: VarInt,
    /// Length of the replaced range.
    pub length: VarInt,
    /// The suggestions.
    pub suggestions: Vec<SuggestionEntry>,
}

/// `minecraft:command_suggestion` (serverbound): the client asks for suggestions at the end of
/// `command` (which includes the leading `/` when typed in chat).
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::COMMAND_SUGGESTION)]
pub struct CommandSuggestion {
    /// Request id, echoed in the answer.
    pub id: VarInt,
    /// The partial input (see [`MAX_SUGGESTION_REQUEST_LENGTH_DEFAULT`] for the limit of
    /// players who cannot use command blocks).
    pub command: BoundedString<MAX_SUGGESTION_REQUEST_LENGTH>,
}

// =============================================================================================
// Command execution
// =============================================================================================

/// `minecraft:chat_command`: an unsigned command, without the leading `/`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::CHAT_COMMAND)]
pub struct ChatCommand {
    /// The command (at most [`MAX_CHAT_COMMAND_LENGTH`] UTF-16 units, Paper's cap).
    pub command: BoundedString<MAX_CHAT_COMMAND_LENGTH>,
}

// =============================================================================================
// Entity event
// =============================================================================================

// The permission-level event is one use of the general entity event, which lives with the
// other entity packets since M10; re-exported here so the M6 paths keep working.
pub use super::entity::{EntityEvent, entity_event};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::play::Serverbound;
    use crate::packets::play::chat::{
        ArgumentSignature, ArgumentSignatures, ChatCommandSigned, LastSeenUpdate, MessageSignature,
    };
    use crate::types::{FixedBitSet, write_string};
    use crate::{decode_exact, encode_packet};
    use proptest::prelude::*;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    fn literal(name: &str, children: Vec<i32>) -> CommandNode {
        CommandNode {
            kind: CommandNodeKind::Literal { name: name.into() },
            executable: false,
            restricted: false,
            children,
            redirect: None,
        }
    }

    fn argument(name: &str, id: i32, properties: Vec<u8>) -> CommandNode {
        CommandNode {
            kind: CommandNodeKind::Argument {
                name: name.into(),
                parser: ArgumentParser { id, properties },
                suggestions: None,
            },
            executable: true,
            restricted: false,
            children: vec![],
            redirect: None,
        }
    }

    /// `help [command]`, `tell -> msg`, `msg <targets>` (a hand-built tree).
    fn sample_tree() -> Commands {
        let root = CommandNode {
            kind: CommandNodeKind::Root,
            executable: false,
            restricted: false,
            children: vec![1, 2, 3],
            redirect: None,
        };
        let mut help = literal("help", vec![4]);
        help.executable = true;
        let msg = literal("msg", vec![5]);
        let mut tell = literal("tell", vec![]);
        tell.redirect = Some(2);
        let mut command = argument("command", parser_id::GREEDY_STRING, vec![]);
        command.kind = CommandNodeKind::Argument {
            name: "command".into(),
            parser: ArgumentParser {
                id: parser_id::GREEDY_STRING,
                properties: vec![],
            },
            suggestions: Some(Suggestions::Named(
                Identifier::minecraft("ask_server").unwrap(),
            )),
        };
        let mut targets = argument("targets", parser_id::ENTITY, vec![0x02]);
        targets.restricted = true;
        Commands {
            nodes: vec![root, help, msg, tell, command, targets],
            root_index: VarInt(0),
        }
    }

    #[test]
    fn commands_layout() {
        let tree = sample_tree();
        let bytes = enc(&tree);
        let mut expected = vec![6];
        expected.extend_from_slice(&[0x00, 3, 1, 2, 3]); // root
        expected.extend_from_slice(&[0x05, 1, 4, 4, b'h', b'e', b'l', b'p']);
        expected.extend_from_slice(&[0x01, 1, 5, 3, b'm', b's', b'g']);
        expected.extend_from_slice(&[0x09, 0, 2, 4, b't', b'e', b'l', b'l']);
        expected.extend_from_slice(&[0x16, 0, 7]);
        expected.extend_from_slice(b"command");
        // The parser id, then 26.4's suggestion type id of ask_server (no data).
        expected.extend_from_slice(&[20, 0]);
        expected.extend_from_slice(&[0x26, 0, 7]);
        expected.extend_from_slice(b"targets");
        expected.extend_from_slice(&[12, 0x02]);
        expected.push(0); // root index
        assert_eq!(bytes, expected);
        assert_eq!(decode_exact::<Commands>(&bytes).unwrap(), tree);
        assert_eq!(encode_packet(&tree).unwrap()[0], 17);
    }

    #[test]
    fn parser_properties_are_sized_by_parser() {
        let cases: Vec<(i32, Vec<u8>)> = vec![
            (0, vec![]),
            (parser_id::FLOAT, vec![0]),
            (
                parser_id::FLOAT,
                [vec![1], 0f32.to_be_bytes().to_vec()].concat(),
            ),
            (
                parser_id::DOUBLE,
                [vec![3], vec![0; 8], 1f64.to_be_bytes().to_vec()].concat(),
            ),
            (
                parser_id::INTEGER,
                [vec![2], 1000i32.to_be_bytes().to_vec()].concat(),
            ),
            (parser_id::LONG, [vec![1], vec![0; 8]].concat()),
            (parser_id::GREEDY_STRING, vec![]),
            (parser_id::SCORE_HOLDER, vec![1]),
            // 26.4 time properties: flags, then the optional bounds (none here).
            (parser_id::TIME, vec![0]),
            (
                parser_id::RESOURCE,
                enc(&Identifier::minecraft("entity_type").unwrap()),
            ),
            (parser_id::LAST, vec![]),
        ];
        for (id, properties) in cases {
            let node = argument("x", id, properties);
            let bytes = enc(&node);
            assert_eq!(decode_exact::<CommandNode>(&bytes).unwrap(), node, "{id}");
        }
    }

    #[test]
    fn the_26_3_time_parser_keeps_its_single_minimum() {
        let time = plank_data::translation::entry_id(
            "minecraft:command_argument_type",
            GameVersion::V26_3,
            "minecraft:time",
        )
        .unwrap();
        let node = argument("x", time, i32::MIN.to_be_bytes().to_vec());
        let bytes = enc(&node);
        let mut input = bytes.as_slice();
        assert_eq!(
            CommandNode::decode_for(GameVersion::V26_3, &mut input).unwrap(),
            node
        );
        assert!(input.is_empty());
    }

    #[test]
    fn malformed_nodes_are_rejected() {
        // Unknown parser id (outside the registry, which ends at LAST).
        let node = argument("x", parser_id::LAST + 2, vec![]);
        assert!(decode_exact::<CommandNode>(&enc(&node)).is_err());
        // Node type 3.
        assert!(decode_exact::<CommandNode>(&[0x03, 0]).is_err());
        // Suggestion flag on a literal.
        assert!(decode_exact::<CommandNode>(&[0x11, 0, 1, b'a']).is_err());
        // Unknown flag bit.
        assert!(decode_exact::<CommandNode>(&[0x40, 0]).is_err());
        // Bad string kind.
        assert!(decode_exact::<CommandNode>(&[0x02, 0, 1, b'a', 5, 3]).is_err());
    }

    #[test]
    fn suggestions_layout() {
        let packet = CommandSuggestions {
            id: VarInt(7),
            start: VarInt(1),
            length: VarInt(2),
            suggestions: vec![
                SuggestionEntry {
                    text: "ab".into(),
                    tooltip: None,
                },
                SuggestionEntry {
                    text: "c".into(),
                    tooltip: Some("tip".into()),
                },
            ],
        };
        let bytes = enc(&packet);
        assert_eq!(&bytes[..9], &[7, 1, 2, 2, 2, b'a', b'b', 0, 1]);
        assert_eq!(decode_exact::<CommandSuggestions>(&bytes).unwrap(), packet);
        assert_eq!(encode_packet(&packet).unwrap()[0], 16);
    }

    #[test]
    fn serverbound_command_packets_decode() {
        let request = CommandSuggestion {
            id: VarInt(3),
            command: "/tp ".into(),
        };
        let command = ChatCommand {
            command: "say hi".into(),
        };
        let signed = ChatCommandSigned {
            command: "msg Bravo hi".into(),
            timestamp: 1,
            salt: 2,
            argument_signatures: ArgumentSignatures(vec![ArgumentSignature {
                name: "message".into(),
                signature: MessageSignature(Box::new([9; 256])),
            }]),
            last_seen: LastSeenUpdate {
                offset: VarInt(1),
                acknowledged: FixedBitSet([1, 0, 0]),
                checksum: 0,
            },
        };
        assert_eq!(
            Serverbound::decode_packet(&encode_packet(&request).unwrap()).unwrap(),
            Serverbound::CommandSuggestion(request)
        );
        let bytes = encode_packet(&command).unwrap();
        assert_eq!(bytes, [7, 6, b's', b'a', b'y', b' ', b'h', b'i']);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::ChatCommand(command)
        );
        let bytes = encode_packet(&signed).unwrap();
        assert_eq!(bytes[0], 8);
        assert_eq!(
            Serverbound::decode_packet(&bytes).unwrap(),
            Serverbound::ChatCommandSigned(signed)
        );
    }

    #[test]
    fn command_length_limits() {
        // Paper's 256-unit cap on executed commands.
        let mut bytes = Vec::new();
        write_string(&"a".repeat(257), 1000, &mut bytes).unwrap();
        assert!(decode_exact::<ChatCommand>(&bytes).is_err());
        // Suggestion requests up to vanilla's command-block limit decode.
        let mut bytes = vec![1];
        write_string(&"a".repeat(32500), 32500, &mut bytes).unwrap();
        assert!(decode_exact::<CommandSuggestion>(&bytes).is_ok());
        // At most 8 argument signatures, names of at most 16 units.
        let mut bytes = vec![9];
        for _ in 0..9 {
            bytes.extend_from_slice(&[1, b'm']);
            bytes.extend_from_slice(&[0; 256]);
        }
        assert!(decode_exact::<ArgumentSignatures>(&bytes).is_err());
        let mut bytes = vec![1];
        write_string(&"m".repeat(17), 100, &mut bytes).unwrap();
        bytes.extend_from_slice(&[0; 256]);
        assert!(decode_exact::<ArgumentSignatures>(&bytes).is_err());
    }

    #[test]
    fn entity_event_layout() {
        let packet = EntityEvent {
            entity_id: 16,
            event: entity_event::permission_level(4),
        };
        // Captured from Paper: an op of level 4 joining as entity 16.
        assert_eq!(enc(&packet), [0, 0, 0, 0x10, 0x18 + 4]);
        assert_eq!(entity_event::permission_level(0), 24);
        assert_eq!(entity_event::permission_level(9), 28);
        assert_eq!(encode_packet(&packet).unwrap()[0], 35);
    }

    fn arb_kind() -> impl Strategy<Value = CommandNodeKind> {
        prop_oneof![
            "[a-z]{1,8}".prop_map(|name| CommandNodeKind::Literal { name }),
            (
                "[a-z]{1,8}",
                prop_oneof![
                    Just((0, vec![])),
                    Just((parser_id::GREEDY_STRING, vec![])),
                    Just((parser_id::ENTITY, vec![3])),
                    Just((parser_id::TIME, vec![0])),
                ],
                any::<bool>(),
            )
                .prop_map(|(name, (id, properties), ask)| CommandNodeKind::Argument {
                    name,
                    parser: ArgumentParser { id, properties },
                    suggestions: ask
                        .then(|| Suggestions::Named(Identifier::minecraft("ask_server").unwrap())),
                }),
        ]
    }

    #[test]
    fn the_26_3_parser_ids_are_unchanged() {
        let id = |name: &str| {
            plank_data::translation::entry_id(
                "minecraft:command_argument_type",
                GameVersion::V26_3,
                name,
            )
        };
        for (name, expected) in [
            ("brigadier:float", 1),
            ("brigadier:double", 2),
            ("brigadier:integer", 3),
            ("brigadier:long", 4),
            ("brigadier:string", 5),
            ("minecraft:entity", 6),
            ("minecraft:score_holder", 31),
            ("minecraft:time", 43),
            ("minecraft:resource_or_tag", 44),
            ("minecraft:resource_or_tag_key", 45),
            ("minecraft:resource", 46),
            ("minecraft:resource_key", 47),
            ("minecraft:resource_selector", 48),
            ("minecraft:uuid", 61),
        ] {
            assert_eq!(id(name), Some(expected), "{name}");
        }
    }

    proptest! {
        #[test]
        fn command_nodes_round_trip(
            kind in arb_kind(),
            executable in any::<bool>(),
            restricted in any::<bool>(),
            children in proptest::collection::vec(0..5000i32, 0..6),
            redirect in proptest::option::of(0..5000i32),
        ) {
            let node = CommandNode { kind, executable, restricted, children, redirect };
            prop_assert_eq!(decode_exact::<CommandNode>(&enc(&node)).unwrap(), node);
        }
    }
}
