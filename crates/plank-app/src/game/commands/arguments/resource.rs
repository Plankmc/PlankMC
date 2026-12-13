//! Identifiers and registry references: `resource_location`, `dimension`, `resource` and
//! `resource_key`.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_ports::LevelId;
use plank_types::Identifier;

use super::suggest::suggest_resources;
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
/// data-driven ones), from the generated tables.
pub fn registry_entries(registry: &str) -> Option<&'static [&'static str]> {
    plank_data::registry::static_registry(registry)
        .or_else(|| plank_data::registry::synced_registry(registry))
        .map(|registry| registry.entries)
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
        let exists = registry_entries(self.registry.as_str())
            .is_some_and(|entries| entries.contains(&id.as_str()));
        if !exists {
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
}

impl ResourceKeyArgument {
    /// An argument for keys of `registry`.
    pub fn new(registry: Identifier) -> Self {
        Self { registry }
    }

    /// The registry.
    pub fn registry(&self) -> &Identifier {
        &self.registry
    }
}

impl ArgumentType<CommandSource> for ResourceKeyArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_identifier(reader).map(|id| {
            ArgumentValue::new(ResourceRef {
                registry: self.registry.clone(),
                id,
            })
        })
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
            "minecraft:resource_key",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// A biome named by id or by tag (`ResourceOrTagArgument` over `minecraft:worldgen/biome`):
/// `#minecraft:is_forest` or `minecraft:plains`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BiomeOrTag {
    /// One biome.
    Biome(Identifier),
    /// Every biome of a tag.
    Tag(Identifier),
}

/// The biome argument of `execute if biome`: an id or a `#tag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BiomeArgument;

impl ArgumentType<CommandSource> for BiomeArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let tagged = reader.can_read() && reader.peek() == u16::from(b'#');
        if tagged {
            reader.skip();
        }
        let id = read_identifier(reader)?;
        Ok(ArgumentValue::new(if tagged {
            BiomeOrTag::Tag(id)
        } else {
            BiomeOrTag::Biome(id)
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        if let Some(entries) = registry_entries("minecraft:worldgen/biome") {
            suggest_resources(entries.iter().copied(), &mut builder);
        }
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["minecraft:plains", "#minecraft:is_forest"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:resource_or_tag",
            encode_identifier("minecraft:worldgen/biome"),
        ))
    }
}

/// `resource_or_tag_key(registry)` (`ResourceOrIdArgument`'s argument type): like
/// [`ResourceKeyArgument`], announced as `minecraft:resource_or_tag_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceOrTagKeyArgument {
    registry: Identifier,
}

impl ResourceOrTagKeyArgument {
    /// An argument for keys of `registry`.
    pub fn new(registry: Identifier) -> Self {
        Self { registry }
    }
}

impl ArgumentType<CommandSource> for ResourceOrTagKeyArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_identifier(reader).map(|id| {
            ArgumentValue::new(ResourceRef {
                registry: self.registry.clone(),
                id,
            })
        })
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
            "minecraft:resource_or_tag_key",
            encode_identifier(self.registry.as_str()),
        ))
    }
}

/// `feature` (`ResourceOrIdArgument.feature`): a key of `minecraft:worldgen/feature`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeatureArgument;

impl ArgumentType<CommandSource> for FeatureArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let Ok(registry) = Identifier::minecraft("worldgen/feature") else {
            return Err(command_error("argument.id.invalid", Vec::new()).with_context(reader));
        };
        read_identifier(reader).map(|id| ArgumentValue::new(ResourceRef { registry, id }))
    }

    fn examples(&self) -> Vec<String> {
        IDENTIFIER_EXAMPLES.map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:feature"))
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

    #[test]
    fn dimensions_resolve_against_loaded_levels() {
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
        assert_eq!(super::super::parser_id(&wire.parser), Some(46));
        assert_eq!(wire.properties, encode_identifier("minecraft:timeline"));
        let wire =
            ArgumentType::<CommandSource>::wire(&ResourceKeyArgument::new(id("minecraft:recipe")))
                .unwrap();
        assert_eq!(super::super::parser_id(&wire.parser), Some(47));
        let wire = ArgumentType::<CommandSource>::wire(&DimensionArgument).unwrap();
        assert_eq!(super::super::parser_id(&wire.parser), Some(41));
        assert!(wire.properties.is_empty());
        let wire = ArgumentType::<CommandSource>::wire(&IdentifierArgument).unwrap();
        assert_eq!(super::super::parser_id(&wire.parser), Some(36));
    }
}
