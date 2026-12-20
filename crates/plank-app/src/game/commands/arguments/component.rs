//! `component` and `style` (vanilla's `ComponentArgument`, `StyleArgument`): SNBT (JSON is a
//! subset of it) decoded with the text component codec, and resolution of `selector` contents
//! against the source (`ComponentUtils.resolve`).
//!
//! Differences from vanilla, until Plank's text model grows:
//!
//! * `keybind` and `object` contents are rejected (`argument.component.invalid`).
//! * `score` contents resolve against the scoreboard (a `*` name is the entity the command
//!   resolves for: each title recipient); `nbt` contents parse and resolve to empty text
//!   (no data sources yet).
//! * `selector` contents inside a `show_text` hover are rejected.
//! * Codec failure messages (the argument of `argument.component.invalid`) are Plank's own
//!   wording.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_game::scoreboard::NumberFormat;
use plank_nbt::{Compound, Tag};
use plank_types::text::{Content, NamedColor, Style, TextColor, TextComponent};

use super::selector::{EntitySelector, EntitySelectorParser, join_components, snbt_error};
use super::suggest::suggest_strings;
use super::world::CommandWorld;
use super::{command_error, text_arg};
use crate::game::commands::CommandSource;

/// Vanilla's default resolution depth limit; deeper parts are copied unresolved.
const RESOLVE_DEPTH_LIMIT: usize = 100;

/// The content of a [`ParsedComponent`].
#[derive(Debug, Clone, PartialEq)]
pub enum ParsedContent {
    /// Literal text.
    Text(String),
    /// A translatable text.
    Translatable {
        /// Translation key.
        key: String,
        /// Arguments.
        args: Vec<ParsedComponent>,
        /// Fallback text.
        fallback: Option<String>,
    },
    /// Entity names found by a selector.
    Selector {
        /// The selector as written.
        pattern: String,
        /// The parsed selector.
        selector: EntitySelector,
        /// The separator between names (grey `, ` by default).
        separator: Option<Box<ParsedComponent>>,
    },
    /// An entity's score (`ScoreContents`).
    Score {
        /// The score holder as written: a name, `*` for the resolving entity, or a selector.
        name: String,
        /// The objective.
        objective: String,
    },
    /// A content Plank cannot resolve yet (`nbt`): resolves to empty text.
    Unresolved(&'static str),
}

/// A text component as parsed from a `component` argument, before resolution.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedComponent {
    /// The content.
    pub content: ParsedContent,
    /// The style.
    pub style: Style,
    /// Children.
    pub extra: Vec<ParsedComponent>,
}

/// `Style.applyTo`: the fields set in `over`, the others from `base`.
fn apply_style(over: &Style, base: Style) -> Style {
    Style {
        color: over.color.or(base.color),
        shadow_color: over.shadow_color.or(base.shadow_color),
        bold: over.bold.or(base.bold),
        italic: over.italic.or(base.italic),
        underlined: over.underlined.or(base.underlined),
        strikethrough: over.strikethrough.or(base.strikethrough),
        obfuscated: over.obfuscated.or(base.obfuscated),
        click_event: over.click_event.clone().or(base.click_event),
        hover_event: over.hover_event.clone().or(base.hover_event),
        insertion: over.insertion.clone().or(base.insertion),
        font: over.font.clone().or(base.font),
    }
}

impl ParsedComponent {
    /// The component without resolution: selectors show their pattern (what a vanilla client
    /// shows for unresolved selector contents).
    pub fn raw(&self) -> TextComponent {
        let content = match &self.content {
            ParsedContent::Text(text) => Content::Text(text.clone()),
            ParsedContent::Translatable {
                key,
                args,
                fallback,
            } => Content::Translatable {
                key: key.clone(),
                args: args.iter().map(|arg| Self::raw(arg).into()).collect(),
                fallback: fallback.clone(),
            },
            ParsedContent::Selector { pattern, .. } => Content::Text(pattern.clone()),
            ParsedContent::Score { name, objective } => Content::Score {
                name: name.clone(),
                objective: objective.clone(),
            },
            ParsedContent::Unresolved(_) => Content::Text(String::new()),
        };
        TextComponent {
            content,
            style: self.style.clone(),
            extra: self.extra.iter().map(Self::raw).collect(),
        }
    }

    /// Resolves selector contents against the source (vanilla's `ComponentUtils.resolve`):
    /// each becomes the display names of the entities it finds, joined by its separator.
    /// Fails like the selector does (`argument.entity.selector.not_allowed` for sources that
    /// may not use selectors).
    pub fn resolve(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
    ) -> Result<TextComponent, CommandSyntaxError> {
        self.resolve_for(source, world, None)
    }

    /// [`Self::resolve`] with the entity a `*` score name stands for (vanilla's
    /// `ResolutionContext.defaultScoreboardEntity`): `/title` passes each recipient.
    pub fn resolve_for(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
        score_entity: Option<&str>,
    ) -> Result<TextComponent, CommandSyntaxError> {
        self.resolve_at(source, world, score_entity, 0)
    }

    fn resolve_at(
        &self,
        source: &CommandSource,
        world: &dyn CommandWorld,
        score_entity: Option<&str>,
        depth: usize,
    ) -> Result<TextComponent, CommandSyntaxError> {
        if depth > RESOLVE_DEPTH_LIMIT {
            return Ok(self.raw());
        }
        let mut result = match &self.content {
            ParsedContent::Text(text) => TextComponent::text(text.clone()),
            ParsedContent::Translatable {
                key,
                args,
                fallback,
            } => TextComponent {
                content: Content::Translatable {
                    key: key.clone(),
                    args: args
                        .iter()
                        .map(|arg| {
                            arg.resolve_at(source, world, score_entity, depth + 1)
                                .map(Into::into)
                        })
                        .collect::<Result<_, _>>()?,
                    fallback: fallback.clone(),
                },
                ..TextComponent::default()
            },
            ParsedContent::Selector {
                selector,
                separator,
                ..
            } => {
                let separator = match separator {
                    Some(separator) => {
                        separator.resolve_at(source, world, score_entity, depth + 1)?
                    }
                    None => TextComponent::text(", ").color(TextColor::Named(NamedColor::Gray)),
                };
                let names = selector
                    .find_entities(source, world)?
                    .into_iter()
                    .map(|player| player.display_name)
                    .collect();
                join_components(names, &separator)
            }
            ParsedContent::Score { name, objective } => {
                // `ScoreContents.resolve`: the wildcard holder is the entity the command
                // resolves for (the title recipient), every other name is used as written.
                let holder = match (name.as_str(), score_entity) {
                    ("*", Some(entity)) => entity,
                    _ => name,
                };
                world.score(holder, objective).map_or_else(
                    || TextComponent::text(""),
                    |(value, format)| format_score(value, format.as_ref()),
                )
            }
            ParsedContent::Unresolved(_) => TextComponent::text(""),
        };
        for child in &self.extra {
            result
                .extra
                .push(child.resolve_at(source, world, score_entity, depth + 1)?);
        }
        result.style = apply_style(&self.style, std::mem::take(&mut result.style));
        Ok(result)
    }

    /// Decodes the NBT form of a component (vanilla's `ComponentSerialization.CODEC`).
    pub fn decode(tag: &Tag) -> Result<Self, String> {
        decode(tag, 0)
    }
}

fn decode(tag: &Tag, depth: usize) -> Result<ParsedComponent, String> {
    if depth > plank_nbt::MAX_DEPTH {
        return Err("Component nested too deeply".to_owned());
    }
    match tag {
        Tag::String(text) => Ok(plain(text.clone())),
        Tag::List(items) => {
            let (first, rest) = items
                .split_first()
                .ok_or_else(|| "List must have contents".to_owned())?;
            let mut component = decode(first, depth + 1)?;
            for item in rest {
                component.extra.push(decode(item, depth + 1)?);
            }
            Ok(component)
        }
        Tag::Compound(compound) => decode_compound(compound, depth),
        other => Err(format!("Not a component: {other:?}")),
    }
}

fn plain(text: String) -> ParsedComponent {
    ParsedComponent {
        content: ParsedContent::Text(text),
        style: Style::default(),
        extra: Vec::new(),
    }
}

/// A score as the references show it (`ReadOnlyScoreInfo.formatValue`): the effective
/// number format, the plain value when none is set.
fn format_score(value: i32, format: Option<&NumberFormat>) -> TextComponent {
    match format {
        Some(NumberFormat::Blank) => TextComponent::text(""),
        Some(NumberFormat::Fixed(text)) => text.clone(),
        Some(NumberFormat::Styled(style)) => {
            let mut text = TextComponent::text(value.to_string());
            text.style = style.clone();
            text
        }
        None => TextComponent::text(value.to_string()),
    }
}

const CONTENT_TYPES: [&str; 7] = [
    "text",
    "translatable",
    "keybind",
    "score",
    "selector",
    "nbt",
    "object",
];

/// The style keys of vanilla's `Style.Serializer.MAP_CODEC`.
const STYLE_KEYS: [&str; 11] = [
    "color",
    "shadow_color",
    "bold",
    "italic",
    "underlined",
    "strikethrough",
    "obfuscated",
    "click_event",
    "hover_event",
    "insertion",
    "font",
];

fn decode_compound(compound: &Compound, depth: usize) -> Result<ParsedComponent, String> {
    let kind = match compound.get("type") {
        Some(Tag::String(kind)) if CONTENT_TYPES.contains(&kind.as_str()) => kind.as_str(),
        Some(Tag::String(kind)) => return Err(format!("Unknown content type: {kind}")),
        Some(_) => return Err("Content type is not a string".to_owned()),
        None => fuzzy_kind(compound).ok_or_else(|| "No matching codec found".to_owned())?,
    };
    let content = match kind {
        "text" => ParsedContent::Text(string_field(compound, "text")?),
        "translatable" => {
            let key = string_field(compound, "translate")?;
            let fallback = compound.string("fallback").map(str::to_owned);
            let args = match compound.get("with") {
                None => Vec::new(),
                Some(Tag::List(items)) => items
                    .iter()
                    .map(|item| translation_arg(item, depth + 1))
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err("Field 'with' is not a list".to_owned()),
            };
            ParsedContent::Translatable {
                key,
                args,
                fallback,
            }
        }
        "selector" => {
            let pattern = string_field(compound, "selector")?;
            let selector = parse_selector_pattern(&pattern)?;
            let separator = match compound.get("separator") {
                Some(separator) => Some(Box::new(decode(separator, depth + 1)?)),
                None => None,
            };
            ParsedContent::Selector {
                pattern,
                selector,
                separator,
            }
        }
        "score" => {
            let Some(Tag::Compound(score)) = compound.get("score") else {
                return Err("Field 'score' is not an object".to_owned());
            };
            ParsedContent::Score {
                name: string_field(score, "name")?,
                objective: string_field(score, "objective")?,
            }
        }
        "nbt" => {
            string_field(compound, "nbt")?;
            ParsedContent::Unresolved("nbt")
        }
        other => return Err(format!("Unsupported component content: {other}")),
    };
    let mut component = ParsedComponent {
        content,
        style: decode_style(compound)?,
        extra: Vec::new(),
    };
    match compound.get("extra") {
        None => {}
        Some(Tag::List(items)) if items.is_empty() => {
            return Err("List must have contents".to_owned());
        }
        Some(Tag::List(items)) => {
            for item in items {
                component.extra.push(decode(item, depth + 1)?);
            }
        }
        Some(_) => return Err("Field 'extra' is not a list".to_owned()),
    }
    Ok(component)
}

/// The content type when there is no `type` field: the first content codec that decodes, in
/// vanilla's order.
fn fuzzy_kind(compound: &Compound) -> Option<&'static str> {
    if matches!(compound.get("text"), Some(Tag::String(_))) {
        Some("text")
    } else if matches!(compound.get("translate"), Some(Tag::String(_))) {
        Some("translatable")
    } else if matches!(compound.get("keybind"), Some(Tag::String(_))) {
        Some("keybind")
    } else if matches!(compound.get("score"), Some(Tag::Compound(_))) {
        Some("score")
    } else if matches!(compound.get("selector"), Some(Tag::String(_))) {
        Some("selector")
    } else if matches!(compound.get("nbt"), Some(Tag::String(_))) {
        Some("nbt")
    } else if compound.contains_key("object") || compound.contains_key("sprite") {
        Some("object")
    } else {
        None
    }
}

fn string_field(compound: &Compound, key: &str) -> Result<String, String> {
    compound
        .string(key)
        .map(str::to_owned)
        .ok_or_else(|| format!("No key {key} in MapLike"))
}

/// A translation argument: a primitive (shown as its text) or a component.
fn translation_arg(tag: &Tag, depth: usize) -> Result<ParsedComponent, String> {
    let text = match tag {
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => plank_brigadier::java::format_float(*v),
        Tag::Double(v) => plank_brigadier::java::format_double(*v),
        _ => return decode(tag, depth),
    };
    Ok(plain(text))
}

/// The style of a component compound, decoded by the protocol's component decoder.
fn decode_style(compound: &Compound) -> Result<Style, String> {
    let mut style_only = Compound::new();
    style_only.insert("text", Tag::String(String::new()));
    for key in STYLE_KEYS {
        if let Some(value) = compound.get(key) {
            style_only.insert(key, value.clone());
        }
    }
    plank_protocol::text::from_nbt(&Tag::Compound(style_only))
        .map(|component| component.style)
        .map_err(|error| format!("Invalid style: {error}"))
}

/// Parses a selector pattern of a `selector` content (selectors always allowed here; the
/// permission is checked when it is resolved).
fn parse_selector_pattern(pattern: &str) -> Result<EntitySelector, String> {
    let mut reader = StringReader::new(pattern);
    let result = EntitySelectorParser::new(&mut reader, true)
        .parse()
        .and_then(|selector| {
            if reader.can_read() {
                let parsed = reader.substring(0, reader.cursor());
                let rest = reader.remaining();
                Err(command_error(
                    "command.trailing_data",
                    vec![text_arg(format!("{parsed}[{rest}]"))],
                ))
            } else {
                Ok(selector)
            }
        });
    result.map_err(|error| format!("Invalid selector component: {pattern}: {}", error.message()))
}

fn parse_tag(reader: &mut StringReader) -> Result<Tag, CommandSyntaxError> {
    match plank_nbt::snbt::parse_prefix(reader.units(), reader.cursor()) {
        Ok((tag, end)) => {
            reader.set_cursor(end);
            Ok(tag)
        }
        Err(error) => Err(snbt_error(reader, &error)),
    }
}

fn invalid(
    reader: &mut StringReader,
    start: usize,
    key: &'static str,
    message: String,
) -> CommandSyntaxError {
    reader.set_cursor(start);
    command_error(key, vec![text_arg(message)]).with_context(reader)
}

fn snbt_suggestions(builder: &SuggestionsBuilder) -> Suggestions {
    let units: Vec<u16> = builder.input().encode_utf16().collect();
    let (cursor, candidates) = plank_nbt::snbt::suggestions(&units, builder.start());
    let mut offset = builder.create_offset(cursor);
    suggest_strings(candidates, &mut offset);
    offset.build()
}

/// `component` (`ComponentArgument.textComponent()`). The value is a [`ParsedComponent`];
/// commands send [`ParsedComponent::resolve`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ComponentArgument;

impl ArgumentType<CommandSource> for ComponentArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let tag = parse_tag(reader)?;
        ParsedComponent::decode(&tag)
            .map(ArgumentValue::new)
            .map_err(|message| invalid(reader, start, "argument.component.invalid", message))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(snbt_suggestions(&builder))
    }

    fn examples(&self) -> Vec<String> {
        [
            "\"hello world\"",
            "'hello world'",
            "\"\"",
            "{text:\"hello world\"}",
            "[\"\"]",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:component"))
    }
}

/// `style` (`StyleArgument.style()`). The value is a [`Style`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StyleArgument;

impl ArgumentType<CommandSource> for StyleArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let tag = parse_tag(reader)?;
        let style = match &tag {
            Tag::Compound(compound) => decode_style(compound),
            _ => Err("Not a map".to_owned()),
        };
        style
            .map(ArgumentValue::new)
            .map_err(|message| invalid(reader, start, "argument.style.invalid", message))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(snbt_suggestions(&builder))
    }

    fn examples(&self) -> Vec<String> {
        ["{bold: true}", "{color: 'red'}", "{}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:style"))
    }
}

#[cfg(test)]
mod tests;
