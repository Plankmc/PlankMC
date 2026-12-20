//! `message` (vanilla's `MessageArgument`): the rest of the input, with entity selectors
//! expanded when the source may use them.

use plank_brigadier::java::utf16_substring;
use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandSyntaxError, ErrorType, MessageArg,
    StringReader,
};
use plank_types::text::TextComponent;

use super::selector::{EntitySelector, EntitySelectorParser, join_target_names};
use super::world::CommandWorld;
use super::{allows_selectors, command_error};
use crate::game::commands::CommandSource;

/// The longest message vanilla accepts, in UTF-16 units.
pub const MAX_MESSAGE_LENGTH: usize = 256;

/// A selector inside a message: its UTF-16 range in [`ParsedMessage::text`] and the parsed
/// selector.
#[derive(Debug, Clone, PartialEq)]
pub struct MessagePart {
    /// Start, in UTF-16 units from the start of the message.
    pub start: usize,
    /// End (exclusive), in UTF-16 units.
    pub end: usize,
    /// The selector.
    pub selector: EntitySelector,
}

/// A parsed `message` argument: the raw text (what a signed command signs) and the selector
/// parts found in it. Keep both: signed chat (M5) validates [`text`](Self::text) against the
/// argument signature and uses [`resolve`](Self::resolve) as the unsigned content.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedMessage {
    text: String,
    parts: Vec<MessagePart>,
}

impl ParsedMessage {
    /// The raw message text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The selector parts, in order (empty when the source could not use selectors).
    pub fn parts(&self) -> &[MessagePart] {
        &self.parts
    }

    /// The message with each selector replaced by the joined display names of the entities it
    /// finds (an empty text when none), if `source` may use selectors; otherwise the plain
    /// text (`Message.resolveComponent`).
    pub fn resolve(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<TextComponent, CommandSyntaxError> {
        if self.parts.is_empty() || !allows_selectors(source) {
            return Ok(TextComponent::text(self.text.clone()));
        }
        let units: Vec<u16> = self.text.encode_utf16().collect();
        let mut result = TextComponent::text(utf16_substring(&units, 0, self.parts[0].start));
        let mut read_to = self.parts[0].start;
        for part in &self.parts {
            let names = join_target_names(&part.selector.find_targets(
                source,
                world,
                &world.entities(),
            )?);
            if read_to < part.start {
                result.extra.push(TextComponent::text(utf16_substring(
                    &units, read_to, part.start,
                )));
            }
            result.extra.push(names);
            read_to = part.end;
        }
        if read_to < units.len() {
            result.extra.push(TextComponent::text(utf16_substring(
                &units,
                read_to,
                units.len(),
            )));
        }
        Ok(result)
    }

    /// Parses the rest of the input (`Message.parseText`).
    pub fn parse(
        reader: &mut StringReader,
        allow_selectors: bool,
    ) -> Result<Self, CommandSyntaxError> {
        let remaining = reader.remaining_length();
        if remaining > MAX_MESSAGE_LENGTH {
            let to_int = |n: usize| MessageArg::Int(i32::try_from(n).unwrap_or(i32::MAX));
            return Err(command_error(
                "argument.message.too_long",
                vec![to_int(remaining), to_int(MAX_MESSAGE_LENGTH)],
            ));
        }
        let text = reader.remaining();
        if !allow_selectors {
            reader.set_cursor(reader.total_length());
            return Ok(Self {
                text,
                parts: Vec::new(),
            });
        }
        let offset = reader.cursor();
        let mut parts = Vec::new();
        while reader.can_read() {
            if reader.peek() != u16::from(b'@') {
                reader.skip();
                continue;
            }
            let start = reader.cursor();
            match EntitySelectorParser::new(reader, true).parse() {
                Ok(selector) => parts.push(MessagePart {
                    start: start - offset,
                    end: reader.cursor() - offset,
                    selector,
                }),
                Err(error)
                    if matches!(
                        error.error_type(),
                        ErrorType::Custom(
                            "argument.entity.selector.missing" | "argument.entity.selector.unknown"
                        )
                    ) =>
                {
                    reader.set_cursor(start + 1);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Self { text, parts })
    }
}

/// The `message` argument; the value is a [`ParsedMessage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MessageArgument;

impl ArgumentType<CommandSource> for MessageArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        ParsedMessage::parse(reader, true).map(ArgumentValue::new)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<ArgumentValue, CommandSyntaxError> {
        ParsedMessage::parse(reader, allows_selectors(source)).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["Hello world!", "foo", "@e", "Hello @p :)"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:message"))
    }
}
