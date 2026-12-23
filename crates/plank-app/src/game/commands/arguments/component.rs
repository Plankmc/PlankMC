//! `component` and `style` (vanilla's `ComponentArgument`, `StyleArgument`): SNBT (JSON is a
//! subset of it) decoded with the text component codec, and resolution against the source
//! (`ComponentUtils.resolve`): `selector`, `score` and `nbt` contents read the world view
//! (entities, formatted scores, entity/storage NBT); `keybind` and `object` contents pass
//! through for the client.
//!
//! Differences from vanilla, until Plank's text model grows:
//!
//! * `nbt` contents with a `block` source resolve to empty text (the command world cannot
//!   read block entities without the mutable level view).
//! * `object` player contents are not validated against a profile service.
//! * `score` contents resolve against the scoreboard (a `*` name is the entity the command
//!   resolves for: each title recipient).
//! * `selector` contents inside a `show_text` hover are rejected.
//! * Codec failure messages (the argument of `argument.component.invalid`) are Plank's own
//!   wording.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_game::scoreboard::NumberFormat;
use plank_nbt::{Compound, Tag};
use plank_types::text::{
    Content, DataSource, NamedColor, NbtContent, ObjectContent, ObjectInfo, Style, TextColor,
    TextComponent,
};
use plank_types::{Identifier, Vec3};

use super::coordinates::Coordinates;
use super::nbt_path::NbtPath;
use super::selector::{EntitySelector, EntitySelectorParser, join_components, snbt_error};
use super::suggest::suggest_strings;
use super::world::CommandWorld;
use super::{command_error, text_arg};
use crate::game::commands::CommandSource;
use crate::game::entities::SelectorTarget;

/// Vanilla's default resolution depth limit; deeper parts are copied unresolved.
const RESOLVE_DEPTH_LIMIT: usize = 100;

/// The name of `score` contents: a plain holder name, or a selector (`@s` and friends).
#[derive(Debug, Clone, PartialEq)]
pub enum ScoreName {
    /// A plain holder name.
    Plain(String),
    /// A selector as written.
    Selector {
        /// The selector as written.
        pattern: String,
        /// The parsed selector.
        selector: Box<EntitySelector>,
    },
}

/// The data source of `nbt` contents.
#[derive(Debug, Clone, PartialEq)]
pub enum NbtSource {
    /// `entity`: the entities a selector finds (pattern as written, and parsed).
    Entity(String, EntitySelector),
    /// `block`: block coordinates as written, and parsed.
    Block(String, Coordinates),
    /// `storage`: a command storage id.
    Storage(Identifier),
}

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
    /// A keybind name (the client translates it).
    Keybind(String),
    /// A score lookup (`ScoreContents`).
    Score {
        /// The holder name or selector.
        name: ScoreName,
        /// The objective name.
        objective: String,
    },
    /// An NBT lookup (`NbtContents`).
    Nbt {
        /// The parsed path.
        path: NbtPath,
        /// Whether each value is parsed as a component.
        interpret: bool,
        /// Whether values render without styling.
        plain: bool,
        /// The separator between values (`, ` unstyled by default).
        separator: Option<Box<ParsedComponent>>,
        /// Where the data comes from.
        source: NbtSource,
    },
    /// An object (sprite or player head) for the client to draw.
    Object {
        /// What is drawn.
        info: ObjectInfo,
        /// Text shown by clients that cannot draw it.
        fallback: Option<Box<ParsedComponent>>,
    },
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
            ParsedContent::Keybind(key) => Content::Keybind(key.clone()),
            ParsedContent::Score { name, objective } => Content::Score {
                name: match name {
                    ScoreName::Plain(name) => name.clone(),
                    ScoreName::Selector { pattern, .. } => pattern.clone(),
                },
                objective: objective.clone(),
            },
            ParsedContent::Nbt {
                path,
                interpret,
                plain,
                separator,
                source,
            } => Content::Nbt(Box::new(NbtContent {
                path: path.as_str().to_owned(),
                interpret: *interpret,
                plain: *plain,
                separator: separator
                    .as_ref()
                    .map(|separator| Box::new(separator.raw())),
                source: match source {
                    NbtSource::Entity(pattern, _) => DataSource::Entity(pattern.clone()),
                    NbtSource::Block(text, _) => DataSource::Block(text.clone()),
                    NbtSource::Storage(id) => DataSource::Storage(id.clone()),
                },
            })),
            ParsedContent::Object { info, fallback } => Content::Object(Box::new(ObjectContent {
                info: info.clone(),
                fallback: fallback.as_ref().map(|fallback| Box::new(fallback.raw())),
            })),
        };
        TextComponent {
            content,
            style: self.style.clone(),
            extra: self.extra.iter().map(Self::raw).collect(),
        }
    }

    /// Whether the component holds a selector, a score or NBT values, which only a source
    /// can resolve.
    pub fn is_dynamic(&self) -> bool {
        let own = match &self.content {
            ParsedContent::Selector { .. }
            | ParsedContent::Score { .. }
            | ParsedContent::Nbt { .. } => true,
            ParsedContent::Translatable { args, .. } => args.iter().any(Self::is_dynamic),
            ParsedContent::Object { fallback, .. } => {
                fallback.as_ref().is_some_and(|text| text.is_dynamic())
            }
            ParsedContent::Text(_) | ParsedContent::Keybind(_) => false,
        };
        own || self.extra.iter().any(Self::is_dynamic)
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
                    .find_targets(source, world, &world.entities())?
                    .iter()
                    .map(|target| match target {
                        SelectorTarget::Player(player) => player.display_name.clone(),
                        SelectorTarget::Entity(entity) => entity.display_name.clone(),
                    })
                    .collect();
                join_components(names, &separator)
            }
            ParsedContent::Keybind(key) => TextComponent {
                content: Content::Keybind(key.clone()),
                ..TextComponent::default()
            },
            ParsedContent::Score { name, objective } => {
                resolve_score(name, objective, source, world, score_entity)?
            }
            ParsedContent::Nbt {
                path,
                interpret,
                plain,
                separator,
                source: data_source,
            } => resolve_nbt(
                path,
                *interpret,
                *plain,
                separator.as_deref(),
                data_source,
                source,
                world,
                score_entity,
                depth,
            )?,
            ParsedContent::Object { info, fallback } => {
                let fallback = match fallback {
                    Some(fallback) => Some(Box::new(fallback.resolve_at(
                        source,
                        world,
                        score_entity,
                        depth + 1,
                    )?)),
                    None => None,
                };
                TextComponent {
                    content: Content::Object(Box::new(ObjectContent {
                        info: info.clone(),
                        fallback,
                    })),
                    ..TextComponent::default()
                }
            }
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

/// The scoreboard name of a selector target (a profile name, or an entity's UUID string).
fn holder_name(target: &SelectorTarget) -> String {
    match target {
        SelectorTarget::Player(player) => player.name.clone(),
        SelectorTarget::Entity(entity) => entity.uuid.to_string(),
    }
}

/// Resolves `score` contents (`ScoreContents.resolve`): a selector matching more than one
/// entity is `argument.entity.toomany`; matching none reads the pattern as a plain holder
/// name; a missing objective or score is empty text.
fn resolve_score(
    name: &ScoreName,
    objective: &str,
    source: &CommandSource,
    world: &dyn CommandWorld,
    score_entity: Option<&str>,
) -> Result<TextComponent, CommandSyntaxError> {
    let holder = match name {
        // `ScoreContents.resolve`: the wildcard holder is the entity the command
        // resolves for (the title recipient), every other name is used as written.
        ScoreName::Plain(name) if name == "*" => {
            score_entity.map_or_else(|| name.clone(), std::borrow::ToOwned::to_owned)
        }
        ScoreName::Plain(name) => name.clone(),
        ScoreName::Selector { pattern, selector } => {
            let found = selector.find_targets(source, world, &world.entities())?;
            match found.as_slice() {
                [] => pattern.clone(),
                [one] => holder_name(one),
                _ => return Err(command_error("argument.entity.toomany", Vec::new())),
            }
        }
    };
    Ok(world
        .formatted_score(objective, &holder)
        .unwrap_or_default())
}

/// Resolves `nbt` contents (`NbtContents.resolve`): every entity the source selector finds
/// (or the block/storage), the path's values in order joined by the separator, each parsed
/// as a component when `interpret`, else shown with the tag visitor (plain when `plain`).
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per NbtContents field"
)]
fn resolve_nbt(
    path: &NbtPath,
    interpret: bool,
    plain: bool,
    separator: Option<&ParsedComponent>,
    data_source: &NbtSource,
    source: &CommandSource,
    world: &dyn CommandWorld,
    score_entity: Option<&str>,
    depth: usize,
) -> Result<TextComponent, CommandSyntaxError> {
    let separator = match separator {
        Some(separator) => separator.resolve_at(source, world, score_entity, depth + 1)?,
        None => TextComponent::text(", "),
    };
    let datas: Vec<Compound> = match data_source {
        NbtSource::Entity(_, selector) => selector
            .find_targets(source, world, &world.entities())?
            .iter()
            .filter_map(|target| match target {
                SelectorTarget::Player(player) => world.player_nbt(player),
                SelectorTarget::Entity(entity) => world.entity_nbt(entity),
            })
            .collect(),
        NbtSource::Block(_, coordinates) => world
            .block_data(coordinates.block_pos(source, world))
            .into_iter()
            .collect(),
        NbtSource::Storage(id) => world.storage_data(id).into_iter().collect(),
    };
    let mut parts = Vec::new();
    for data in &datas {
        let Ok(tags) = path.get(&Tag::Compound(data.clone())) else {
            continue;
        };
        for tag in &tags {
            if interpret {
                // An unparsable component value contributes nothing, as vanilla's catch.
                if let Ok(parsed) = ParsedComponent::decode(tag) {
                    parts.push(parsed.resolve_at(source, world, score_entity, depth + 1)?);
                }
            } else {
                parts.push(super::nbt_pretty::to_component(tag, plain));
            }
        }
    }
    Ok(join_components(parts, &separator))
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
        "keybind" => ParsedContent::Keybind(string_field(compound, "keybind")?),
        "score" => decode_score(compound)?,
        "nbt" => decode_nbt(compound, depth)?,
        "object" => decode_object(compound, depth)?,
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

/// `score` contents: a holder name or selector and an objective.
fn decode_score(compound: &Compound) -> Result<ParsedContent, String> {
    let Some(Tag::Compound(score)) = compound.get("score") else {
        return Err("Field 'score' is not an object".to_owned());
    };
    let objective = string_field(score, "objective")?;
    let raw_name = string_field(score, "name")?;
    // The either codec: a selector when the name parses as one, else the plain name.
    let name = match parse_selector_pattern(&raw_name) {
        Ok(selector) => ScoreName::Selector {
            pattern: raw_name,
            selector: Box::new(selector),
        },
        Err(_) => ScoreName::Plain(raw_name),
    };
    Ok(ParsedContent::Score { name, objective })
}

/// `nbt` contents: the path, flags, optional separator and data source.
fn decode_nbt(compound: &Compound, depth: usize) -> Result<ParsedContent, String> {
    let path_text = string_field(compound, "nbt")?;
    let mut reader = StringReader::new(&path_text);
    let path = NbtPath::parse(&mut reader)
        .map_err(|error| format!("Invalid NBT path: {path_text}: {}", error.message()))?;
    let flag = |key: &str| compound.get(key).and_then(Tag::to_bool).unwrap_or(false);
    let interpret = flag("interpret");
    let plain = flag("plain");
    if interpret && plain {
        return Err("'interpret' and 'plain' flags can't be both on".to_owned());
    }
    let separator = match compound.get("separator") {
        Some(separator) => Some(Box::new(decode(separator, depth + 1)?)),
        None => None,
    };
    let source = match compound.string("source").map(str::to_owned) {
        Some(kind) => decode_nbt_source(compound, &kind)?,
        None => ["entity", "block", "storage"]
            .iter()
            .find_map(|kind| decode_nbt_source(compound, kind).ok())
            .ok_or_else(|| "Field 'nbt' has no data source".to_owned())?,
    };
    Ok(ParsedContent::Nbt {
        path,
        interpret,
        plain,
        separator,
        source,
    })
}

/// One `nbt` data source by its field name.
fn decode_nbt_source(compound: &Compound, kind: &str) -> Result<NbtSource, String> {
    Ok(match kind {
        "entity" => {
            let pattern = string_field(compound, "entity")?;
            let selector = parse_selector_pattern(&pattern)
                .map_err(|_| format!("Invalid entity selector: {pattern}"))?;
            NbtSource::Entity(pattern, selector)
        }
        "block" => {
            let text = string_field(compound, "block")?;
            let mut reader = StringReader::new(&text);
            let value = ArgumentType::<CommandSource>::parse(
                &super::coordinates::BlockPosArgument,
                &mut reader,
            )
            .map_err(|error| format!("Invalid coordinates path: {text}: {}", error.message()))?;
            let coordinates = value
                .downcast_ref::<Coordinates>()
                .copied()
                .ok_or_else(|| format!("Invalid coordinates path: {text}"))?;
            NbtSource::Block(text, coordinates)
        }
        "storage" => {
            let text = string_field(compound, "storage")?;
            let id = Identifier::parse(&text).map_err(|_| format!("Invalid storage id: {text}"))?;
            NbtSource::Storage(id)
        }
        _ => return Err(format!("Unknown nbt data source: {kind}")),
    })
}

/// `object` contents: an atlas sprite or a player head, with an optional fallback.
fn decode_object(compound: &Compound, depth: usize) -> Result<ParsedContent, String> {
    let identifier = |fields: &Compound, key: &str| -> Result<Identifier, String> {
        let text = string_field(fields, key)?;
        Identifier::parse(&text).map_err(|_| format!("Invalid identifier: {text}"))
    };
    let (kind, fields): (String, &Compound) = match compound.get("object") {
        Some(Tag::String(kind)) => (kind.clone(), compound),
        Some(Tag::Compound(inner)) => (inner.string("type").unwrap_or_default().to_owned(), inner),
        _ if compound.contains_key("sprite") || compound.contains_key("atlas") => {
            ("atlas".to_owned(), compound)
        }
        _ if compound.contains_key("player") => ("player".to_owned(), compound),
        _ => return Err("No object contents".to_owned()),
    };
    let info = match kind.as_str() {
        "atlas" => ObjectInfo::Atlas {
            atlas: if fields.contains_key("atlas") {
                identifier(fields, "atlas")?
            } else {
                ObjectInfo::default_atlas()
            },
            sprite: identifier(fields, "sprite")?,
        },
        "player" => ObjectInfo::Player {
            player: plank_types::ResolvableProfile::from_nbt_value(
                &plank_protocol::text::tag_to_nbt_value(
                    fields.get("player").ok_or("No key player in MapLike")?,
                ),
            )
            .ok_or_else(|| "Invalid player profile".to_owned())?,
            hat: fields.get("hat").and_then(Tag::to_bool).unwrap_or(true),
        },
        other => return Err(format!("Unknown object type: {other}")),
    };
    let fallback = match compound.get("fallback") {
        Some(tag) => Some(Box::new(decode(tag, depth + 1)?)),
        None => None,
    };
    Ok(ParsedContent::Object { info, fallback })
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
