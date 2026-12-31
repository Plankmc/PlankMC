//! Identifiers and registry references: `resource_location`, `dimension`, `resource` and
//! `resource_key`.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_ports::LevelId;
use plank_types::Identifier;

use super::suggest::{suggest_resources, suggest_resources_prefixed};
use super::world::CommandWorld;
use super::{command_error, encode_identifier, text_arg};
use crate::game::commands::CommandSource;

fn is_allowed_in_identifier(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x61..=0x7A | 0x5F | 0x3A | 0x2F | 0x2E | 0x2D)
}

fn valid_namespace(namespace: &str) -> bool {
    namespace != ".."
        && namespace
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'))
}

fn valid_path(path: &str) -> bool {
    path.bytes()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'/'))
}

/// Parses an identifier like vanilla's `Identifier.parse` (namespace before the first `:`,
/// `minecraft` when there is none or it is empty).
///
/// Unlike vanilla, an empty path (`""`, `minecraft:`) is rejected because Plank's
/// [`Identifier`] cannot hold one.
pub fn parse_identifier(text: &str) -> Option<Identifier> {
    let (namespace, path) = match text.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", text),
    };
    if !valid_namespace(namespace) || !valid_path(path) {
        return None;
    }
    Identifier::new(namespace, path).ok()
}

/// `Identifier.read(reader)`: the longest run of identifier characters, parsed; on failure the
/// cursor goes back to the start and the error is `argument.id.invalid`.
pub fn read_identifier(reader: &mut StringReader) -> Result<Identifier, CommandSyntaxError> {
    let start = reader.cursor();
    while reader.can_read() && is_allowed_in_identifier(reader.peek()) {
        reader.skip();
    }
    let raw = reader.substring(start, reader.cursor());
    parse_identifier(&raw).ok_or_else(|| {
        reader.set_cursor(start);
        command_error("argument.id.invalid", Vec::new()).with_context(reader)
    })
}

const IDENTIFIER_EXAMPLES: [&str; 3] = ["foo", "foo:bar", "012"];

/// `resource_location` (`IdentifierArgument.id()`): any identifier, not checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdentifierArgument;

impl ArgumentType<CommandSource> for IdentifierArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_identifier(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        IDENTIFIER_EXAMPLES.map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:resource_location"))
    }
}

/// A parsed `dimension` argument: an identifier checked against the loaded levels at
/// execution (`DimensionArgument.getDimension`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DimensionId(pub Identifier);

impl DimensionId {
    /// The loaded level, or `argument.dimension.invalid` (no context) when there is none.
    pub fn resolve(&self, world: &dyn CommandWorld) -> Result<LevelId, CommandSyntaxError> {
        world.level_by_id(&self.0).ok_or_else(|| {
            command_error(
                "argument.dimension.invalid",
                vec![text_arg(self.0.to_string())],
            )
        })
    }
}

/// `dimension` (`DimensionArgument.dimension()`).
///
/// Server-side suggestions list the loaded levels (Paper announces the node as `ask_server`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DimensionArgument;

impl DimensionArgument {
    /// Suggests the dimension identifiers `levels` (`suggestResource(levels)`).
    pub fn suggest(levels: &[Identifier], builder: &mut SuggestionsBuilder) {
        suggest_resources(levels.iter().map(Identifier::as_str), builder);
    }
}

impl ArgumentType<CommandSource> for DimensionArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_identifier(reader).map(|id| ArgumentValue::new(DimensionId(id)))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        // The loaded levels (the overworld alone outside a running server).
        let levels = crate::game::commands::builtin::admin_common::level_names();
        if levels.is_empty() {
            suggest_resources(["minecraft:overworld"], &mut builder);
        } else {
            suggest_resources(levels.iter().map(String::as_str), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["minecraft:overworld", "minecraft:the_nether"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:dimension"))
    }
}

/// A registry element named by a `resource` or `resource_key` argument.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceRef {
    /// The registry, e.g. `minecraft:world_clock`.
    pub registry: Identifier,
    /// The element, e.g. `minecraft:overworld`.
    pub id: Identifier,
}
/// The elements of a registry Plank knows (built-in registries and the synchronized
/// data-driven ones) that the running version has, from the generated tables: the content
/// gate of every registry argument, its parser and its suggestions (`argument.resource.not_found`
/// for a name only the other version has).
pub fn registry_entries(registry: &str) -> Option<Vec<&'static str>> {
    let entries = plank_data::registry::static_registry(registry)
        .or_else(|| plank_data::registry::synced_registry(registry))?
        .entries;
    Some(
        entries
            .iter()
            .copied()
            .filter(|name| plank_data::registry::name_in_version(registry, name))
            .collect(),
    )
}

/// The completion of a structure argument (the registry is not synchronized, so the client
/// asks): its tags with `#` when `tags`, and the structures.
fn suggest_structures(builder: &mut SuggestionsBuilder, tags: bool) {
    if tags {
        let version = plank_data::game_data::current();
        let names = plank_data::tags::structure_tags(version)
            .iter()
            .map(|tag| tag.name);
        suggest_resources_prefixed(names, builder, "#");
    }
    suggest_resources(plank_data::worldgen::structure_ids(), builder);
}

/// Whether the running version's registry `registry` has an element `id`: the generated
/// tables where there are any, and the managers and worldgen tables for the registries
/// those tables do not carry (recipes, advancements, structures and template pools are
/// loaded from data, not synchronized).
pub fn resource_exists(registry: &str, id: &str) -> bool {
    match registry {
        "minecraft:recipe" => plank_game::recipe::manager().by_id(id).is_some(),
        "minecraft:advancement" => plank_game::advancement::AdvancementManager::vanilla()
            .by_id(id)
            .is_some(),
        "minecraft:worldgen/structure" => plank_data::worldgen::structure(id).is_some(),
        "minecraft:worldgen/template_pool" => plank_data::worldgen::template_pool(id).is_some(),
        _ => registry_entries(registry).is_some_and(|entries| entries.contains(&id)),
    }
}

/// Whether the running version's registry `registry` has a tag `id`: the synchronized
/// tag tables, and for the (never synchronized) structure registry its own tag tables.
pub fn tag_exists(registry: &str, id: &str) -> bool {
    if registry == "minecraft:worldgen/structure" {
        let version = plank_data::game_data::current();
        plank_data::tags::structure_tag(version, id).is_some()
    } else {
        plank_data::tags::registry_tag(registry, id).is_some()
    }
}

/// `resource(registry)` (`ResourceArgument`): an element that must exist in the registry
/// (`argument.resource.not_found` otherwise, at the end of the identifier).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceArgument {
    registry: Identifier,
}

impl ResourceArgument {
    /// An argument for elements of `registry` (e.g. `minecraft:world_clock`).
    pub fn new(registry: Identifier) -> Self {
        Self { registry }
    }

    /// The registry.
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
}

impl ArgumentType<CommandSource> for ResourceArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let id = read_identifier(reader)?;
        if !resource_exists(self.registry.as_str(), id.as_str()) {
            return Err(command_error(
                "argument.resource.not_found",
                vec![
                    text_arg(id.to_string()),
                    text_arg(self.registry.to_string()),
                ],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(ResourceRef {
            registry: self.registry.clone(),
            id,
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if let Some(entries) = registry_entries(self.registry.as_str()) {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        IDENTIFIER_EXAMPLES.map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:resource",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// `resource_key(registry)` (`ResourceKeyArgument`): any identifier, interpreted as a key
/// of the registry; existence is checked by the command at execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceKeyArgument {
    registry: Identifier,
    /// Suggest only learnable (non-special) recipes: 26.3's
    /// `ResourceKeyArgument.key(Registries.RECIPE, LEARNABLE_RECIPE)` filter.
    learnable_recipes: bool,
    /// 26.4 declares this argument as a plain resource (`ResourceArgument.resource`):
    /// an unknown id fails while parsing instead of in the command's getter.
    resource_in_26_4: bool,
}

impl ResourceKeyArgument {
    /// An argument for keys of `registry`.
    pub fn new(registry: Identifier) -> Self {
        Self {
            registry,
            learnable_recipes: false,
            resource_in_26_4: false,
        }
    }

    /// Suggests only the learnable recipes, in recipe-manager order.
    #[must_use]
    pub fn learnable_recipes(mut self) -> Self {
        self.learnable_recipes = true;
        self
    }

    /// Parses as a checked resource in 26.4 (26.3 keeps the unchecked key).
    #[must_use]
    pub fn resource_in_26_4(mut self) -> Self {
        self.resource_in_26_4 = true;
        self
    }

    /// The registry.
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
}

impl ArgumentType<CommandSource> for ResourceKeyArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let id = read_identifier(reader)?;
        if self.resource_in_26_4
            && plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
            && !resource_exists(self.registry.as_str(), id.as_str())
        {
            return Err(command_error(
                "argument.resource.not_found",
                vec![
                    text_arg(id.to_string()),
                    text_arg(self.registry.to_string()),
                ],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(ResourceRef {
            registry: self.registry.clone(),
            id,
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if self.learnable_recipes {
            for recipe in plank_game::recipe::manager().learnable() {
                if let Some(entry) = plank_game::recipe::manager().get(*recipe) {
                    builder.suggest(entry.id.clone());
                }
            }
            return Ok(builder.build());
        }
        if self.registry.as_str() == "minecraft:worldgen/structure" {
            suggest_structures(&mut builder, false);
        } else if let Some(entries) = registry_entries(self.registry.as_str()) {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        IDENTIFIER_EXAMPLES.map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 folded `minecraft:resource_key` into `minecraft:resource`.
        Some(ArgumentWire::with_properties(
            "minecraft:resource",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// A registry element or tag named by a `resource_or_tag` argument.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResourceOrTagRef {
    /// The registry, e.g. `minecraft:worldgen/biome`.
    pub registry: Identifier,
    /// The element or tag, e.g. `minecraft:plains`.
    pub id: Identifier,
    /// Whether `id` names a tag (`#minecraft:is_forest`) instead of an element.
    pub tag: bool,
}

impl ResourceOrTagRef {
    /// The identifier as written, with `#` for a tag.
    pub fn printable(&self) -> String {
        if self.tag {
            format!("#{}", self.id)
        } else {
            self.id.to_string()
        }
    }
}

/// Reads an optional `#` and an identifier: `(id, is_tag)`.
fn read_tagged_identifier(
    reader: &mut StringReader,
) -> Result<(Identifier, bool), CommandSyntaxError> {
    let tag = reader.can_read() && reader.peek() == u16::from(b'#');
    if tag {
        reader.skip();
    }
    read_identifier(reader).map(|id| (id, tag))
}

/// `resource_or_tag(registry)` (`ResourceOrTagArgument`): an element or a tag of a registry,
/// both checked while parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceOrTagArgument {
    registry: Identifier,
    /// The 26.3 form of this argument is a plain resource (the effect argument).
    element_only_in_26_3: bool,
}

impl ResourceOrTagArgument {
    /// An argument for elements and tags of `registry`.
    pub fn new(registry: Identifier) -> Self {
        Self {
            registry,
            element_only_in_26_3: false,
        }
    }

    /// The 26.3 form takes an element only (no tag), as `ResourceArgument` does.
    #[must_use]
    pub fn element_only_in_26_3(mut self) -> Self {
        self.element_only_in_26_3 = true;
        self
    }

    /// The registry.
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
}

impl ArgumentType<CommandSource> for ResourceOrTagArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if self.element_only_in_26_3
            && !plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        {
            // 26.3's argument is a plain resource: a tag fails in the parser, with its error,
            // cursor and suggestions.
            let value = ResourceArgument::new(self.registry.clone()).parse(reader)?;
            let resource = value
                .downcast_ref::<ResourceRef>()
                .cloned()
                .ok_or_else(|| command_error("argument.resource.not_found", Vec::new()))?;
            return Ok(ArgumentValue::new(ResourceOrTagRef {
                registry: resource.registry,
                id: resource.id,
                tag: false,
            }));
        }
        let (id, tag) = read_tagged_identifier(reader)?;
        let exists = if tag {
            plank_data::tags::registry_tag(self.registry.as_str(), id.as_str()).is_some()
        } else {
            registry_entries(self.registry.as_str())
                .is_some_and(|entries| entries.contains(&id.as_str()))
        };
        if !exists {
            let key = if tag {
                "argument.resource_tag.not_found"
            } else {
                "argument.resource.not_found"
            };
            return Err(command_error(
                key,
                vec![
                    text_arg(id.to_string()),
                    text_arg(self.registry.to_string()),
                ],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(ResourceOrTagRef {
            registry: self.registry.clone(),
            id,
            tag,
        }))
    }

    fn list_suggestions(
        &self,
        context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if self.element_only_in_26_3
            && !plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        {
            return ResourceArgument::new(self.registry.clone()).list_suggestions(context, builder);
        }
        if let Some(entries) = registry_entries(self.registry.as_str()) {
            let remaining = builder.remaining().to_owned();
            if remaining.starts_with('#') {
                let mut tagged = builder.create_offset(builder.start() + 1);
                suggest_resources(entries.iter().copied(), &mut tagged);
                return Ok(tagged.build());
            }
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        [
            "foo",
            "foo:bar",
            "012",
            "#skeletons",
            "#minecraft:skeletons",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:resource_or_tag",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// `resource_or_tag_key(registry)` (`ResourceOrTagKeyArgument`): an element or tag key of a
/// registry; the command checks existence (26.4's checked form checks while parsing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceOrTagKeyArgument {
    registry: Identifier,
    /// 26.4 declares this argument as the checked `resource_or_tag`: an unknown id or
    /// tag fails while parsing instead of in the command's getter.
    checked_in_26_4: bool,
}

impl ResourceOrTagKeyArgument {
    /// An argument for element and tag keys of `registry`.
    pub fn new(registry: Identifier) -> Self {
        Self {
            registry,
            checked_in_26_4: false,
        }
    }

    /// Parses as a checked element-or-tag in 26.4 (26.3 keeps the unchecked key).
    #[must_use]
    pub fn checked_in_26_4(mut self) -> Self {
        self.checked_in_26_4 = true;
        self
    }

    /// The registry.
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
}

impl ArgumentType<CommandSource> for ResourceOrTagKeyArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let (id, tag) = read_tagged_identifier(reader)?;
        if self.checked_in_26_4
            && plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        {
            // 26.4's `ResourceOrTagArgument` refuses an unknown element or tag while
            // parsing, at the end of the identifier.
            let exists = if tag {
                tag_exists(self.registry.as_str(), id.as_str())
            } else {
                resource_exists(self.registry.as_str(), id.as_str())
            };
            if !exists {
                let key = if tag {
                    "argument.resource_tag.not_found"
                } else {
                    "argument.resource.not_found"
                };
                return Err(command_error(
                    key,
                    vec![
                        text_arg(id.to_string()),
                        text_arg(self.registry.to_string()),
                    ],
                )
                .with_context(reader));
            }
        }
        Ok(ArgumentValue::new(ResourceOrTagRef {
            registry: self.registry.clone(),
            id,
            tag,
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if self.registry.as_str() == "minecraft:worldgen/structure" {
            suggest_structures(&mut builder, true);
        } else if let Some(entries) = registry_entries(self.registry.as_str()) {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        [
            "foo",
            "foo:bar",
            "012",
            "#skeletons",
            "#minecraft:skeletons",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 folded `minecraft:resource_or_tag_key` into `minecraft:resource_or_tag`.
        Some(ArgumentWire::with_properties(
            "minecraft:resource_or_tag",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// `feature` (`ResourceOrIdArgument.feature`): a worldgen feature id. The network form is the
/// bare `minecraft:feature` parser (no properties).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeatureArgument;

impl ArgumentType<CommandSource> for FeatureArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let id = read_identifier(reader)?;
        if plank_data::worldgen::feature(id.as_str()).is_none() {
            return Err(command_error(
                "argument.resource_or_id.no_such_element",
                vec![
                    text_arg(id.to_string()),
                    text_arg("minecraft:worldgen/feature".to_owned()),
                ],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(ResourceRef {
            registry: Identifier::minecraft("worldgen/feature").unwrap_or_else(|_| id.clone()),
            id,
        }))
    }

    fn examples(&self) -> Vec<String> {
        ["foo", "foo:bar", "012", "{}", "true"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:feature"))
    }
}

/// A dialog named by an argument (`ResourceOrIdArgument.dialog` in 26.3,
/// `DialogArgument` in 26.4; both wire as `minecraft:dialog`): a registered
/// dialog id, or an inline dialog definition as SNBT.
#[derive(Debug, Clone, PartialEq)]
pub enum DialogValue {
    /// A dialog of the `minecraft:dialog` registry.
    Reference(Identifier),
    /// An inline dialog definition.
    Inline(plank_nbt::Tag),
}

/// `dialog` (`ResourceOrIdArgument.dialog` / `DialogArgument.dialog()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DialogArgument;

impl ArgumentType<CommandSource> for DialogArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        if reader.can_read() && !is_allowed_in_identifier(reader.peek()) {
            let remaining = &reader.units()[start..];
            let failed = |reader: &StringReader| {
                command_error(
                    "argument.resource_or_id.failed_to_parse",
                    vec![text_arg(reader.substring(start, reader.total_length()))],
                )
                .with_context(reader)
            };
            let (tag, used) =
                plank_nbt::snbt::parse_prefix(remaining, 0).map_err(|_| failed(reader))?;
            // The dialog codec dispatches on the `type` field over the
            // `minecraft:dialog_type` registry; anything else does not parse.
            let kind = match &tag {
                plank_nbt::Tag::Compound(compound) => compound
                    .string("type")
                    .and_then(|kind| Identifier::parse(kind).ok()),
                _ => None,
            };
            match kind {
                Some(kind)
                    if plank_data::registry::name_in_version(
                        "minecraft:dialog_type",
                        kind.as_str(),
                    ) => {}
                Some(kind) => {
                    reader.set_cursor(start + used);
                    return Err(command_error(
                        "argument.resource_or_id.failed_to_parse",
                        vec![text_arg(format!(
                            "Unknown registry key in ResourceKey[minecraft:root / minecraft:dialog_type]: {kind}"
                        ))],
                    )
                    .with_context(reader));
                }
                None => return Err(failed(reader)),
            }
            // The full dialog codec runs at parse time (26.4's
            // `InlineResult.parse`, 26.3's `getDialog`): any field error
            // refuses the argument with the codec's message.
            if let Err(message) = validate_dialog(&tag) {
                reader.set_cursor(start + used);
                return Err(command_error(
                    "argument.resource_or_id.failed_to_parse",
                    vec![text_arg(message)],
                )
                .with_context(reader));
            }
            reader.set_cursor(start + used);
            return Ok(ArgumentValue::new(DialogValue::Inline(
                collapse_text_components(tag),
            )));
        }
        let id = read_identifier(reader)?;
        if !resource_exists("minecraft:dialog", id.as_str()) {
            return Err(command_error(
                "argument.resource_or_id.no_such_element",
                vec![
                    text_arg(id.to_string()),
                    text_arg("minecraft:dialog".to_owned()),
                ],
            )
            .with_context(reader));
        }
        Ok(ArgumentValue::new(DialogValue::Reference(id)))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if let Some(entries) = registry_entries("minecraft:dialog") {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["minecraft:custom_options", "{}", "true"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:dialog"))
    }
}

/// Whether a client can decode `tag` as an inline dialog: a registered `type` and the
/// fields the dialog codec asks for.
pub(in crate::game) fn is_readable_dialog(tag: &plank_nbt::Tag) -> bool {
    let registered = match tag {
        plank_nbt::Tag::Compound(compound) => compound
            .string("type")
            .and_then(|kind| Identifier::parse(kind).ok())
            .is_some_and(|kind| {
                plank_data::registry::name_in_version("minecraft:dialog_type", kind.as_str())
            }),
        _ => false,
    };
    registered && validate_dialog(tag).is_ok()
}

/// The dialog codec's validation of an inline dialog (both versions run the
/// same `Dialog.DIRECT_CODEC`): the `type` dispatch picks the record, whose
/// required fields, ranges and nested codecs must all hold. The error text
/// is the codec's (`No key title in MapLike[...]`, the range messages, the
/// registry dispatch naming) as it reaches
/// `argument.resource_or_id.failed_to_parse`.
fn validate_dialog(tag: &plank_nbt::Tag) -> Result<(), String> {
    let compound = as_compound(tag)?;
    let kind = match compound.get("type") {
        Some(kind) => {
            let text = as_string(kind)?;
            Identifier::parse(text).map_err(|_| format!("Not a valid resource location: {text}"))?
        }
        None => return Err(format!("No key type in MapLike[{}]", snbt(tag))),
    };
    validate_common(tag, compound)?;
    match kind.path() {
        "notice" => {
            if let Some(action) = compound.get("action") {
                validate_button(action)?;
            }
        }
        "confirmation" => {
            validate_button(required(tag, compound, "yes")?)?;
            validate_button(required(tag, compound, "no")?)?;
        }
        "multi_action" => {
            let actions = required_list(tag, compound, "actions")?;
            if actions.is_empty() {
                return Err("List must have contents".to_owned());
            }
            for action in actions {
                validate_button(&action)?;
            }
            validate_optional_button(compound, "exit_action")?;
            validate_positive_int(compound, "columns")?;
        }
        "server_links" => {
            validate_optional_button(compound, "exit_action")?;
            validate_positive_int(compound, "columns")?;
            validate_width(compound, "button_width")?;
        }
        "dialog_list" => {
            validate_dialogs(required(tag, compound, "dialogs")?)?;
            validate_optional_button(compound, "exit_action")?;
            validate_positive_int(compound, "columns")?;
            validate_width(compound, "button_width")?;
        }
        _ => {}
    }
    Ok(())
}

/// The fields every dialog record inlines (`CommonDialogData`): a required
/// `title` component, and the optional external title, escape/pause flags,
/// after-action, body and inputs.
fn validate_common(map: &plank_nbt::Tag, compound: &plank_nbt::Compound) -> Result<(), String> {
    validate_component(required(map, compound, "title")?)?;
    if let Some(external) = compound.get("external_title") {
        validate_component(external)?;
    }
    validate_bool(compound, "can_close_with_escape")?;
    validate_bool(compound, "pause")?;
    if let Some(after) = compound.get("after_action") {
        let after = as_string(after)?;
        if !matches!(after, "close" | "none" | "wait_for_response") {
            return Err(format!("Unknown element name:{after}"));
        }
    }
    // `DialogBody.COMPACT_LIST_CODEC`: either a list of body entries or one entry.
    if let Some(body) = compound.get("body") {
        match body {
            plank_nbt::Tag::List(entries) => {
                for entry in entries {
                    validate_body(entry)?;
                }
            }
            other => {
                let second = validate_body(other);
                if let Err(message) = second {
                    return Err(format!(
                        "Failed to parse either. First: Not a list: {}; Second: {message}",
                        snbt(other)
                    ));
                }
            }
        }
    }
    // `Input.CODEC.listOf()`.
    if let Some(inputs) = compound.get("inputs") {
        for entry in as_list(inputs)? {
            validate_input(&entry)?;
        }
    }
    Ok(())
}

/// One `Dialog.LIST_CODEC` holder set: an id or `#tag` string, a list of
/// holders, or one holder (a string id or an inline dialog).
fn validate_dialogs(tag: &plank_nbt::Tag) -> Result<(), String> {
    match tag {
        plank_nbt::Tag::List(items) => {
            for item in items {
                validate_dialog_holder(item)?;
            }
            Ok(())
        }
        _ => validate_dialog_holder(tag),
    }
}

fn validate_dialog_holder(tag: &plank_nbt::Tag) -> Result<(), String> {
    match tag {
        plank_nbt::Tag::String(id) => {
            if let Some(tag_name) = id.strip_prefix('#') {
                let full_tag = if tag_name.contains(':') {
                    tag_name.to_owned()
                } else {
                    format!("minecraft:{tag_name}")
                };
                if Identifier::parse(tag_name).is_err()
                    || plank_data::tags::registry_tag("minecraft:dialog", &full_tag).is_none()
                {
                    return Err(format!(
                        "Unknown registry key in ResourceKey[minecraft:root / minecraft:dialog]: {id}"
                    ));
                }
                Ok(())
            } else {
                let full = if id.contains(':') {
                    id.to_owned()
                } else {
                    format!("minecraft:{id}")
                };
                if resource_exists("minecraft:dialog", &full) {
                    Ok(())
                } else {
                    Err(format!(
                        "Failed to get element {full} from registry minecraft:dialog"
                    ))
                }
            }
        }
        plank_nbt::Tag::Compound(_) => validate_dialog(tag),
        _ => Err("Not a string".to_owned()),
    }
}

/// One body entry (`DialogBody`): a component (the compact plain-message
/// form) or a typed map (`plain_message` contents, or an `item` stack).
fn validate_body(tag: &plank_nbt::Tag) -> Result<(), String> {
    let compound = as_compound(tag)?;
    let Some(kind) = compound.string("type") else {
        // No dispatch key: the compact codec reads it as a plain-message
        // component.
        return validate_component(tag);
    };
    match bare(kind) {
        "plain_message" => {
            validate_component(required(tag, compound, "contents")?)?;
            validate_width(compound, "width")
        }
        "item" => {
            validate_item_stack(required(tag, compound, "item")?)?;
            if let Some(description) = compound.get("description") {
                validate_plain_message(description)?;
            }
            validate_bool(compound, "show_decorations")?;
            validate_bool(compound, "show_tooltip")?;
            validate_int_range(compound, "width", 1, 256)?;
            validate_int_range(compound, "height", 1, 256)
        }
        _ => Err(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:dialog_body_type]: {kind}"
        )),
    }
}

/// A plain-message body (`PlainMessage.CODEC`): a component, or a map with
/// required `contents` and an optional width.
fn validate_plain_message(tag: &plank_nbt::Tag) -> Result<(), String> {
    match tag {
        plank_nbt::Tag::Compound(compound) if compound.contains_key("contents") => {
            validate_component(required(tag, compound, "contents")?)?;
            validate_width(compound, "width")
        }
        _ => validate_component(tag),
    }
}

/// An `ItemStackTemplate`: an item id string, or a map with the id, an
/// optional count in 1..=99 and an optional data-component patch.
fn validate_item_stack(tag: &plank_nbt::Tag) -> Result<(), String> {
    let check_id = |id: &str| -> Result<(), String> {
        let full = if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        };
        if plank_data::items::item_id(&full).is_some() {
            Ok(())
        } else {
            Err(format!(
                "Unknown registry key in ResourceKey[minecraft:root / minecraft:item]: {id}"
            ))
        }
    };
    // `Codec.withAlternative(MAP_CODEC.codec(), Item.CODEC)`: the template, then a plain id.
    let template = || -> Result<(), String> {
        let compound = as_compound(tag)?;
        check_id(as_string(required(tag, compound, "id")?)?)?;
        validate_int_range(compound, "count", 1, 99)?;
        if let Some(patch) = compound.get("components") {
            let patch = as_compound(patch)?;
            if let Some(removed) = patch.get("removed") {
                for entry in as_list(removed)? {
                    as_string(&entry)?;
                }
            }
            if let Some(added) = patch.get("added") {
                as_compound(added)?;
            }
        }
        Ok(())
    };
    let id = || -> Result<(), String> {
        match tag {
            plank_nbt::Tag::String(id) => check_id(id),
            _ => Err("Not a string".to_owned()),
        }
    };
    match (template(), id()) {
        (Ok(()), _) | (_, Ok(())) => Ok(()),
        (Err(template), Err(id)) => Err(format!(
            "Failed to parse either. First: {template}; Second: {id}"
        )),
    }
}

/// One dialog input (`Input`): a variable `key` and its control record.
fn validate_input(tag: &plank_nbt::Tag) -> Result<(), String> {
    let compound = as_compound(tag)?;
    let key = as_string(required(tag, compound, "key")?)?;
    if !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err(format!("{key} is not a valid input name"));
    }
    let kind = required(tag, compound, "type")?;
    let kind_text = as_string(kind)?;
    match bare(kind_text) {
        "boolean" => {
            validate_component(required(tag, compound, "label")?)?;
            validate_bool(compound, "initial")?;
            validate_string_field(compound, "on_true")?;
            validate_string_field(compound, "on_false")
        }
        "text" => {
            validate_width(compound, "width")?;
            validate_component(required(tag, compound, "label")?)?;
            validate_bool(compound, "label_visible")?;
            validate_string_field(compound, "initial")?;
            validate_positive_int(compound, "max_length")?;
            validate_multiline(compound)
        }
        "number_range" => {
            validate_width(compound, "width")?;
            validate_component(required(tag, compound, "label")?)?;
            validate_string_field(compound, "label_format")?;
            as_number(required(tag, compound, "start")?)?;
            as_number(required(tag, compound, "end")?)?;
            if let Some(initial) = compound.get("initial") {
                as_number(initial)?;
            }
            validate_positive_double(compound, "step")?;
            Ok(())
        }
        "single_option" => {
            validate_width(compound, "width")?;
            let options = required_list(tag, compound, "options")?;
            if options.is_empty() {
                return Err("List must have contents".to_owned());
            }
            for option in &options {
                validate_option(option)?;
            }
            validate_component(required(tag, compound, "label")?)?;
            validate_bool(compound, "label_visible")
        }
        _ => {
            let full = if kind_text.contains(':') {
                kind_text.to_owned()
            } else {
                format!("minecraft:{kind_text}")
            };
            Err(format!(
                "Unknown registry key in ResourceKey[minecraft:root / minecraft:input_control_type]: {full}"
            ))
        }
    }
}

fn validate_option(tag: &plank_nbt::Tag) -> Result<(), String> {
    let option = || -> Result<(), String> {
        let compound = as_compound(tag)?;
        as_string(required(tag, compound, "id")?)?;
        if let Some(display) = compound.get("display") {
            validate_component(display)?;
        }
        validate_bool(compound, "initial")
    };
    match tag {
        plank_nbt::Tag::String(_) => Ok(()),
        _ => match option() {
            Ok(()) => Ok(()),
            Err(message) => Err(format!(
                "Failed to parse either. First: {message}; Second: Not a string; List must have contents"
            )),
        },
    }
}

fn validate_multiline(compound: &plank_nbt::Compound) -> Result<(), String> {
    if let Some(multiline) = compound.get("multiline") {
        let multiline = as_compound(multiline)?;
        validate_positive_int(multiline, "max_lines")?;
        validate_int_range(multiline, "height", 1, 512)?;
    }
    Ok(())
}

/// One action button (`ActionButton`): common button data (a required label
/// component, an optional tooltip and width) and an optional action.
fn validate_button(tag: &plank_nbt::Tag) -> Result<(), String> {
    let compound = as_compound(tag)?;
    validate_component(required(tag, compound, "label")?)?;
    if let Some(tooltip) = compound.get("tooltip") {
        validate_component(tooltip)?;
    }
    validate_width(compound, "width")?;
    if let Some(action) = compound.get("action") {
        validate_action(action)?;
    }
    Ok(())
}

fn validate_optional_button(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    match compound.get(key) {
        Some(button) => validate_button(button),
        None => Ok(()),
    }
}

/// One dialog action (`Action`): the `type` dispatch over the static click
/// actions allowed from a server, plus the two dynamic forms.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the range message narrows like Java's int"
)]
fn validate_action(tag: &plank_nbt::Tag) -> Result<(), String> {
    let compound = as_compound(tag)?;
    let kind = bare(as_string(required(tag, compound, "type")?)?);
    match kind {
        "open_url" => {
            let url = as_string(required(tag, compound, "url")?)?;
            validate_untrusted_uri(url)
        }
        "run_command" | "suggest_command" => {
            validate_chat_string(as_string(required(tag, compound, "command")?)?)
        }
        "change_page" => {
            let page = as_number(required(tag, compound, "page")?)?;
            if page < 1.0 || page.fract() != 0.0 {
                return Err(format!(
                    "Value must be within range [1;2147483647]: {}",
                    page as i64
                ));
            }
            Ok(())
        }
        "copy_to_clipboard" => {
            as_string(required(tag, compound, "value")?)?;
            Ok(())
        }
        "custom" => {
            validate_identifier(as_string(required(tag, compound, "id")?)?)?;
            Ok(())
        }
        "show_dialog" => validate_dialog_holder(required(tag, compound, "dialog")?),
        "dynamic/run_command" => {
            validate_template(as_string(required(tag, compound, "template")?)?)
        }
        "dynamic/custom" => {
            validate_identifier(as_string(required(tag, compound, "id")?)?)?;
            if let Some(additions) = compound.get("additions") {
                as_compound(additions)?;
            }
            Ok(())
        }
        _ => Err(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:dialog_action_type]: {kind}"
        )),
    }
}

/// `Util.parseAndValidateUntrustedUri`: a URI whose scheme is http or https.
fn validate_untrusted_uri(uri: &str) -> Result<(), String> {
    let scheme_ok = uri.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && uri
            .chars()
            .take_while(|&c| c != ':')
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && uri.contains(':');
    if !scheme_ok || uri.chars().any(|c| c <= ' ') {
        return Err(format!("Missing protocol in URI: {uri}"));
    }
    let scheme = uri.split(':').next().unwrap_or("");
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        Ok(())
    } else {
        Err(format!("Unsupported protocol in URI: {uri}"))
    }
}

/// `ExtraCodecs.CHAT_STRING`: no character outside the allowed chat set.
fn validate_chat_string(text: &str) -> Result<(), String> {
    if text.chars().all(|c| c > ' ' && (c as u32) < 127) {
        Ok(())
    } else {
        let bad = text
            .chars()
            .find(|&c| !(c > ' ' && (c as u32) < 127))
            .unwrap_or(' ');
        Err(format!("Disallowed chat character: '{bad}'"))
    }
}

/// A `StringTemplate`: every `$(name)` closed with a valid variable name.
fn validate_template(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(at) = rest.find("$(") {
        let after = &rest[at + 2..];
        let Some(close) = after.find(')') else {
            return Err(format!("Failed to parse template {template}"));
        };
        let name = &after[..close];
        if !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Err(format!("Failed to parse template {template}"));
        }
        rest = &after[close + 1..];
    }
    Ok(())
}

/// A failed component map decode: the registry dispatch matched nothing
/// (`Unmatched`, wrapped in the either message) or a field of a matched codec
/// failed (`Field`, reported alone, as the codec does).
enum MapError {
    Unmatched(String),
    Field(String),
}

/// A component (`ComponentSerialization.CODEC`): `either(either(STRING, nonEmptyList(list)),
/// fullCodec)`. The map branch's own message is reported alone once its contents matched; a
/// dispatch that matched nothing is wrapped in the either message, as the codec does.
fn validate_component(tag: &plank_nbt::Tag) -> Result<(), String> {
    match tag {
        plank_nbt::Tag::String(_) => Ok(()),
        plank_nbt::Tag::List(items) => {
            let list = if items.is_empty() {
                Err("List must have contents".to_owned())
            } else {
                items.iter().try_for_each(validate_component)
            };
            match list {
                Ok(()) => Ok(()),
                Err(message) => component_either(&message, validate_component_map(tag)),
            }
        }
        _ => component_either(
            &format!("Not a list: {}", snbt(tag)),
            validate_component_map(tag),
        ),
    }
}

/// The outer either message of a component: the string/list error, then the map error.
fn component_either(list_error: &str, map: Result<(), MapError>) -> Result<(), String> {
    match map {
        Ok(()) => Ok(()),
        Err(MapError::Field(message)) => Err(message),
        Err(MapError::Unmatched(map_error)) => Err(format!(
            "Failed to parse either. First: Failed to parse either. First: Not a string; \
             Second: {list_error}; Second: {map_error}"
        )),
    }
}

/// The `fullCodec` of a component: the compressed contents codec (`StrictEither` over the
/// `type` dispatch and the fuzzy matcher), then the optional `extra` components.
fn validate_component_map(tag: &plank_nbt::Tag) -> Result<(), MapError> {
    /// The content codecs in the order the fuzzy matcher tries them (`bootstrap`).
    const CONTENTS: [&str; 7] = [
        "text",
        "translatable",
        "keybind",
        "score",
        "selector",
        "nbt",
        "object",
    ];
    let plank_nbt::Tag::Compound(compound) = tag else {
        return Err(MapError::Unmatched(format!("Not a map: {}", snbt(tag))));
    };
    match compound.get("type") {
        Some(kind) => {
            let kind = as_string(kind).map_err(MapError::Field)?;
            let kind = bare(kind).to_owned();
            if !CONTENTS.contains(&kind.as_str()) {
                return Err(MapError::Unmatched(format!(
                    "Unknown registry key in ResourceKey[minecraft:root / minecraft:component_type]: {kind}"
                )));
            }
            validate_contents(&kind, tag, compound).map_err(MapError::Field)?;
        }
        None => {
            if !CONTENTS
                .iter()
                .any(|kind| validate_contents(kind, tag, compound).is_ok())
            {
                return Err(MapError::Unmatched("No matching codec found".to_owned()));
            }
        }
    }
    // `ExtraCodecs.nonEmptyList(topSerializer.listOf()).optionalFieldOf("extra", List.of())`.
    if let Some(extra) = compound.get("extra") {
        let plank_nbt::Tag::List(items) = extra else {
            return Err(MapError::Field(format!("Not a list: {}", snbt(extra))));
        };
        if items.is_empty() {
            return Err(MapError::Field("List must have contents".to_owned()));
        }
        for entry in items {
            validate_component(entry).map_err(MapError::Field)?;
        }
    }
    Ok(())
}

/// One `ComponentContents` codec (see [`validate_component_map`]).
fn validate_contents(
    kind: &str,
    tag: &plank_nbt::Tag,
    compound: &plank_nbt::Compound,
) -> Result<(), String> {
    match kind {
        "text" => as_string(required(tag, compound, "text")?).map(|_| ()),
        "translatable" => {
            as_string(required(tag, compound, "translate")?)?;
            validate_string_field(compound, "fallback")?;
            if let Some(with) = compound.get("with") {
                for entry in as_list(with)? {
                    validate_component(&entry)?;
                }
            }
            Ok(())
        }
        "keybind" => as_string(required(tag, compound, "keybind")?).map(|_| ()),
        "score" => {
            let score = as_compound(required(tag, compound, "score")?)?;
            as_string(required(tag, score, "name")?)?;
            as_string(required(tag, score, "objective")?).map(|_| ())
        }
        "selector" => {
            as_string(required(tag, compound, "selector")?)?;
            if let Some(separator) = compound.get("separator") {
                validate_component(separator)?;
            }
            Ok(())
        }
        "nbt" => {
            as_string(required(tag, compound, "nbt")?)?;
            validate_string_field(compound, "component")?;
            validate_bool(compound, "interpret")?;
            if let Some(separator) = compound.get("separator") {
                validate_component(separator)?;
            }
            Ok(())
        }
        "object" => {
            as_string(required(tag, compound, "object")?)?;
            if let Some(fallback) = compound.get("fallback") {
                validate_component(fallback)?;
            }
            Ok(())
        }
        _ => Err(format!(
            "Unknown registry key in ResourceKey[minecraft:root / minecraft:component_type]: {kind}"
        )),
    }
}

fn snbt(tag: &plank_nbt::Tag) -> String {
    plank_nbt::snbt::tag_to_string(tag)
}

fn bare(kind: &str) -> &str {
    kind.strip_prefix("minecraft:").unwrap_or(kind)
}

fn required<'a>(
    map: &'a plank_nbt::Tag,
    compound: &'a plank_nbt::Compound,
    key: &str,
) -> Result<&'a plank_nbt::Tag, String> {
    compound.get(key).ok_or_else(|| {
        format!(
            "No key {key} in MapLike[{}]",
            plank_nbt::snbt::tag_to_string(map)
        )
    })
}

fn required_list<'a>(
    map: &'a plank_nbt::Tag,
    compound: &'a plank_nbt::Compound,
    key: &str,
) -> Result<Vec<plank_nbt::Tag>, String> {
    as_list(required(map, compound, key)?)
}

fn as_compound(tag: &plank_nbt::Tag) -> Result<&plank_nbt::Compound, String> {
    match tag {
        plank_nbt::Tag::Compound(compound) => Ok(compound),
        _ => Err(format!("Not a map: {}", snbt(tag))),
    }
}

fn as_string(tag: &plank_nbt::Tag) -> Result<&str, String> {
    match tag {
        plank_nbt::Tag::String(text) => Ok(text),
        _ => Err("Not a string".to_owned()),
    }
}

fn as_list(tag: &plank_nbt::Tag) -> Result<Vec<plank_nbt::Tag>, String> {
    match tag {
        plank_nbt::Tag::List(items) => Ok(items.clone()),
        _ => Err(format!("Not a list: {}", snbt(tag))),
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a Long codec value narrows like Java's double"
)]
fn as_number(tag: &plank_nbt::Tag) -> Result<f64, String> {
    match tag {
        plank_nbt::Tag::Byte(v) => Ok(f64::from(*v)),
        plank_nbt::Tag::Short(v) => Ok(f64::from(*v)),
        plank_nbt::Tag::Int(v) => Ok(f64::from(*v)),
        plank_nbt::Tag::Long(v) => Ok(*v as f64),
        plank_nbt::Tag::Float(v) => Ok(f64::from(*v)),
        plank_nbt::Tag::Double(v) => Ok(*v),
        _ => Err("Not a number".to_owned()),
    }
}

fn validate_identifier(text: &str) -> Result<(), String> {
    Identifier::parse(text)
        .map(|_| ())
        .map_err(|_| format!("Invalid identifier: {text}"))
}

/// `Codec.BOOL` over the NBT numbers: any number is read as a byte (zero false), as the
/// official server accepted an int (measured).
fn validate_bool(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    match compound.get(key) {
        None => Ok(()),
        Some(tag) => as_number(tag).map(|_| ()),
    }
}

fn validate_string_field(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    match compound.get(key) {
        None => Ok(()),
        Some(tag) => as_string(tag).map(|_| ()),
    }
}

/// `Dialog.WIDTH_CODEC`: an int in 1..=1024.
fn validate_width(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    validate_int_range(compound, key, 1, 1024)
}

/// `ExtraCodecs.POSITIVE_INT`: an int above zero.
fn validate_positive_int(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    let Some(tag) = compound.get(key) else {
        return Ok(());
    };
    let value = as_number(tag)?;
    #[allow(clippy::cast_possible_truncation)] // Java's int narrowing of a codec number
    let value = value as i32;
    if value > 0 {
        Ok(())
    } else {
        Err(format!("Value must be positive: {value}"))
    }
}

/// A positive double field (`Codec.DOUBLE` then `ExtraCodecs.POSITIVE_DOUBLE`).
fn validate_positive_double(compound: &plank_nbt::Compound, key: &str) -> Result<(), String> {
    let Some(tag) = compound.get(key) else {
        return Ok(());
    };
    let value = as_number(tag)?;
    if value > 0.0 {
        Ok(())
    } else {
        Err(format!("Value must be positive: {}", java_double(value)))
    }
}

/// A double as Java's `Double.toString` writes it in codec messages (`0.0`, `1.5`).
#[allow(
    clippy::float_cmp,
    reason = "an integral double is exactly its truncation"
)]
fn java_double(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1.0e7 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

fn validate_int_range(
    compound: &plank_nbt::Compound,
    key: &str,
    low: i64,
    high: i64,
) -> Result<(), String> {
    let Some(tag) = compound.get(key) else {
        return Ok(());
    };
    let value = as_number(tag)?;
    #[allow(clippy::cast_possible_truncation)] // Java's int narrowing of a codec number
    let value_int = value as i64;
    if value_int < low || value_int > high {
        return Err(format!(
            "Value must be within range [{low};{high}]: {value_int}"
        ));
    }
    Ok(())
}

/// The inline dialog as vanilla's codec re-encodes it: a component that is
/// only literal text (`{text:"Hi"}`) collapses to the string itself
/// (`ComponentSerialization`'s collapse), recursively. Other fields keep
/// their parsed form.
fn collapse_text_components(tag: plank_nbt::Tag) -> plank_nbt::Tag {
    use plank_nbt::Tag;
    match tag {
        Tag::Compound(compound) => {
            if compound.len() == 1
                && let Some(Tag::String(text)) = compound.get("text").cloned()
            {
                return Tag::String(text);
            }
            let mut rebuilt = plank_nbt::Compound::new();
            for (key, value) in compound.iter() {
                rebuilt.insert(key, collapse_text_components(value.clone()));
            }
            Tag::Compound(rebuilt)
        }
        Tag::List(items) => Tag::List(items.into_iter().map(collapse_text_components).collect()),
        other => other,
    }
}

/// A context number provider named by an argument (`ResourceOrIdArgument.floatProvider` and
/// `intProvider`): a registry id, or an inline definition as SNBT.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderRef {
    /// A registered provider id.
    Id(Identifier),
    /// An inline provider definition.
    Inline(plank_nbt::Tag),
}

/// `context_float_provider` (`ResourceOrIdArgument.floatProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextFloatProviderArgument;

/// `context_int_provider` (`ResourceOrIdArgument.intProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ContextIntProviderArgument;

impl ArgumentType<CommandSource> for ContextFloatProviderArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_provider(reader)
    }

    fn wire(&self) -> Option<ArgumentWire> {
        // 26.4 validates the provider against its context key set, serialized as the parser's
        // property; 26.3 has no such property. The default context set is the one the compute
        // commands use (no Plank command builds this argument yet).
        Some(ArgumentWire::with_properties(
            "minecraft:context_float_provider",
            super::context_key_set("minecraft:command_compute_default"),
        ))
    }
}

impl ArgumentType<CommandSource> for ContextIntProviderArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_provider(reader)
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:context_int_provider",
            super::context_key_set("minecraft:command_compute_default"),
        ))
    }
}

/// Reads an identifier, or an inline SNBT value (`ResourceOrIdArgument`'s grammar: an id, or
/// any SNBT value).
fn read_provider(reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
    let start = reader.cursor();
    if reader.can_read() && !is_allowed_in_identifier(reader.peek()) {
        let remaining = &reader.units()[start..];
        let (tag, used) = plank_nbt::snbt::parse_prefix(remaining, 0).map_err(|_| {
            command_error(
                "argument.resource_or_id.failed_to_parse",
                vec![text_arg(reader.substring(start, reader.total_length()))],
            )
            .with_context(reader)
        })?;
        reader.set_cursor(start + used);
        return Ok(ArgumentValue::new(ProviderRef::Inline(tag)));
    }
    let id = read_identifier(reader)?;
    Ok(ArgumentValue::new(ProviderRef::Id(id)))
}

/// The `storage` target of `/data` (`IdentifierArgument.id()` with the storage ids suggested).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageArgument;

impl ArgumentType<CommandSource> for StorageArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_identifier(reader).map(ArgumentValue::new)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        let names = crate::game::commands::builtin::admin_common::storage_names();
        suggest_resources(names.iter().map(String::as_str), &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        IDENTIFIER_EXAMPLES.map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:resource_location"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{failure, value};
    use super::super::world::TestWorld;
    use super::*;

    fn id(text: &str) -> Identifier {
        Identifier::parse(text).unwrap()
    }

    #[test]
    fn identifiers_follow_vanilla_rules() {
        assert_eq!(
            value::<Identifier, _>(&IdentifierArgument, "foo"),
            id("minecraft:foo")
        );
        assert_eq!(
            value::<Identifier, _>(&IdentifierArgument, "foo:bar/baz"),
            id("foo:bar/baz")
        );
        assert_eq!(
            value::<Identifier, _>(&IdentifierArgument, ":foo"),
            id("minecraft:foo")
        );
        assert_eq!(
            value::<Identifier, _>(&IdentifierArgument, "012"),
            id("minecraft:012")
        );
        assert_eq!(
            failure(&IdentifierArgument, "a:b:c"),
            ("argument.id.invalid".into(), vec![], Some(0))
        );
        assert_eq!(
            failure(&IdentifierArgument, "..:x"),
            ("argument.id.invalid".into(), vec![], Some(0))
        );
        // Upper case is not an identifier character: the identifier ends before it.
        let (value, cursor) = super::super::test_support::parse_with(
            &IdentifierArgument,
            &super::super::test_support::console(),
            "abcD",
        )
        .unwrap();
        assert_eq!(value.downcast_ref::<Identifier>(), Some(&id("abc")));
        assert_eq!(cursor, 3);
    }

    #[test]
    fn resources_are_checked_against_known_registries() {
        let clock = ResourceArgument::new(id("minecraft:world_clock"));
        let parsed = value::<ResourceRef, _>(&clock, "overworld");
        assert_eq!(parsed.id, id("minecraft:overworld"));
        assert_eq!(
            failure(&clock, "nope"),
            (
                "argument.resource.not_found".into(),
                vec!["minecraft:nope".into(), "minecraft:world_clock".into()],
                Some(4)
            )
        );
        let key = ResourceKeyArgument::new(id("minecraft:worldgen/structure"));
        assert_eq!(
            value::<ResourceRef, _>(&key, "anything").id,
            id("minecraft:anything")
        );
    }

    /// The learnable recipe key suggests every learnable recipe and no special one
    /// (26.3's `LEARNABLE_RECIPE` filter), asked through the dispatcher's own
    /// completion at the `/recipe give <targets> ` position.
    #[test]
    fn learnable_recipe_key_suggests_only_learnable_recipes() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let registry = crate::game::commands::CommandRegistry::vanilla();
            let reader = StringReader::new("recipe give Alice ");
            let parse = registry
                .dispatcher()
                .parse_reader(&reader, super::super::test_support::console());
            let suggestions = crate::game::commands::suggest::completion_suggestions(
                registry.dispatcher(),
                &parse,
            );
            let texts: Vec<&str> = suggestions
                .list()
                .iter()
                .map(plank_brigadier::Suggestion::text)
                .collect();
            assert!(texts.contains(&"minecraft:stick"), "a learnable recipe");
            assert!(
                !texts.contains(&"minecraft:repair_item"),
                "a special recipe is not suggested"
            );
            assert_eq!(
                texts.len() - 1,
                plank_game::recipe::manager().learnable().len(),
                "every learnable recipe, plus the literal *"
            );
        });
    }

    /// The recipe key is the unchecked key of 26.3 and the checked resource of 26.4: an
    /// unknown id parses in 26.3 and fails in 26.4 with its error, arguments and cursor,
    /// while a special recipe (which exists) parses in both and is refused by the getter.
    #[test]
    fn the_recipe_key_is_a_checked_resource_in_26_4() {
        let recipe = ResourceKeyArgument::new(id("minecraft:recipe"))
            .learnable_recipes()
            .resource_in_26_4();
        assert_eq!(
            plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
                value::<ResourceRef, _>(&recipe, "minecraft:nope").id
            }),
            id("minecraft:nope")
        );
        assert_eq!(
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                failure(&recipe, "minecraft:nope")
            }),
            (
                "argument.resource.not_found".into(),
                vec!["minecraft:nope".into(), "minecraft:recipe".into()],
                Some("minecraft:nope".len())
            )
        );
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                assert_eq!(
                    value::<ResourceRef, _>(&recipe, "minecraft:repair_item").id,
                    id("minecraft:repair_item"),
                    "a special recipe exists, so it parses in {version}"
                );
                assert_eq!(
                    value::<ResourceRef, _>(&recipe, "minecraft:stick").id,
                    id("minecraft:stick"),
                    "a learnable recipe parses in {version}"
                );
            });
        }
    }

    /// The other migrated keys (advancement, structure, template pool) parse unchecked in
    /// 26.3 and as checked resources in 26.4, against the managers and worldgen tables
    /// that hold them.
    #[test]
    fn migrated_keys_are_checked_resources_in_26_4() {
        let cases = [
            (
                ResourceKeyArgument::new(id("minecraft:advancement")).resource_in_26_4(),
                "minecraft:story/root",
            ),
            (
                ResourceKeyArgument::new(id("minecraft:worldgen/structure")).resource_in_26_4(),
                "minecraft:village_plains",
            ),
            (
                ResourceKeyArgument::new(id("minecraft:worldgen/template_pool")).resource_in_26_4(),
                "minecraft:empty",
            ),
        ];
        for (argument, known) in &cases {
            let registry = argument.registry().to_string();
            assert_eq!(
                plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
                    value::<ResourceRef, _>(argument, "minecraft:nope").id
                }),
                id("minecraft:nope"),
                "{registry} key of 26.3"
            );
            assert_eq!(
                plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                    failure(argument, "minecraft:nope")
                }),
                (
                    "argument.resource.not_found".into(),
                    vec!["minecraft:nope".into(), registry.clone()],
                    Some("minecraft:nope".len())
                ),
                "{registry} resource of 26.4"
            );
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                assert_eq!(value::<ResourceRef, _>(argument, known).id, id(known));
            });
        }
    }

    /// `/locate structure`'s argument: the unchecked key of 26.3 (any id or `#tag`
    /// parses) and the checked element-or-tag of 26.4 (an unknown id or tag fails
    /// while parsing with its error, arguments and cursor; a known structure or
    /// structure tag parses in both).
    #[test]
    fn locate_structure_argument_is_checked_in_26_4() {
        let argument =
            ResourceOrTagKeyArgument::new(id("minecraft:worldgen/structure")).checked_in_26_4();
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let parsed = value::<ResourceOrTagRef, _>(&argument, "minecraft:nope");
            assert_eq!(parsed.id, id("minecraft:nope"));
            assert!(!parsed.tag);
            let parsed = value::<ResourceOrTagRef, _>(&argument, "#minecraft:nope");
            assert_eq!(parsed.id, id("minecraft:nope"));
            assert!(parsed.tag);
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(
                failure(&argument, "minecraft:nope"),
                (
                    "argument.resource.not_found".into(),
                    vec![
                        "minecraft:nope".into(),
                        "minecraft:worldgen/structure".into()
                    ],
                    Some("minecraft:nope".len())
                )
            );
            assert_eq!(
                failure(&argument, "#minecraft:nope"),
                (
                    "argument.resource_tag.not_found".into(),
                    vec![
                        "minecraft:nope".into(),
                        "minecraft:worldgen/structure".into()
                    ],
                    Some("#minecraft:nope".len())
                )
            );
            let parsed = value::<ResourceOrTagRef, _>(&argument, "minecraft:village_plains");
            assert_eq!(parsed.id, id("minecraft:village_plains"));
            assert!(!parsed.tag);
            let parsed = value::<ResourceOrTagRef, _>(&argument, "#minecraft:village");
            assert_eq!(parsed.id, id("minecraft:village"));
            assert!(parsed.tag);
        });
    }

    #[test]
    fn the_effect_argument_takes_a_tag_only_in_26_4() {
        use plank_data::GameVersion;

        let effect = ResourceOrTagArgument::new(id("minecraft:mob_effect")).element_only_in_26_3();
        // 26.4 reads the tag form (this tag does not exist, so the tag error proves the tag
        // parser ran).
        let (key, args, cursor) = plank_data::game_data::with_version(GameVersion::V26_4, || {
            failure(&effect, "#minecraft:not_a_tag")
        });
        assert_eq!(key, "argument.resource_tag.not_found");
        assert_eq!(args[1], "minecraft:mob_effect");
        // 26.3 fails exactly as its plain resource argument does, cursor included.
        let plain = ResourceArgument::new(id("minecraft:mob_effect"));
        assert_eq!(
            plank_data::game_data::with_version(GameVersion::V26_3, || failure(
                &effect,
                "#minecraft:not_a_tag"
            )),
            failure(&plain, "#minecraft:not_a_tag"),
            "the 26.3 error, cursor and arguments are the resource argument's"
        );
        // A plain effect still parses in 26.3.
        let parsed = plank_data::game_data::with_version(GameVersion::V26_3, || {
            value::<ResourceOrTagRef, _>(&effect, "minecraft:speed")
        });
        assert!(!parsed.tag);
        let _ = cursor;
    }

    #[test]
    fn dimensions_resolve_against_loaded_levels() {
        plank_mojang::testing::install_lang().expect("official server jar");
        let parsed = value::<DimensionId, _>(&DimensionArgument, "the_nether");
        let world = TestWorld::default();
        let error = parsed.resolve(&world).unwrap_err();
        assert_eq!(
            error.error_type().translation_key(),
            "argument.dimension.invalid"
        );
        assert_eq!(error.message(), "Unknown dimension 'minecraft:the_nether'");
        let overworld = value::<DimensionId, _>(&DimensionArgument, "overworld");
        assert_eq!(overworld.resolve(&world).unwrap(), LevelId::OVERWORLD);
    }

    #[test]
    fn wire_forms() {
        let wire =
            ArgumentType::<CommandSource>::wire(&ResourceArgument::new(id("minecraft:timeline")))
                .unwrap();
        assert_eq!(wire.parser, "minecraft:resource");
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:resource")
        );
        assert_eq!(wire.properties, encode_identifier("minecraft:timeline"));
        let wire =
            ArgumentType::<CommandSource>::wire(&ResourceKeyArgument::new(id("minecraft:recipe")))
                .unwrap();
        assert_eq!(wire.parser, "minecraft:resource");
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:resource")
        );
        let wire = ArgumentType::<CommandSource>::wire(&ResourceOrTagKeyArgument::new(id(
            "minecraft:worldgen/structure",
        )))
        .unwrap();
        assert_eq!(wire.parser, "minecraft:resource_or_tag");
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:resource_or_tag")
        );
        assert_eq!(
            wire.properties,
            encode_identifier("minecraft:worldgen/structure")
        );
        let wire = ArgumentType::<CommandSource>::wire(&DimensionArgument).unwrap();
        assert_eq!(wire.parser, "minecraft:dimension");
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:dimension")
        );
        assert!(wire.properties.is_empty());
        let wire = ArgumentType::<CommandSource>::wire(&IdentifierArgument).unwrap();
        assert_eq!(wire.parser, "minecraft:resource_location");
        assert_eq!(
            super::super::parser_id(&wire.parser),
            super::super::parser_id("minecraft:resource_location")
        );
    }
}
