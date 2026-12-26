//! Block arguments: `block_state` (vanilla's `BlockStateArgument`, a [`BlockInput`]) and
//! `block_predicate` (`BlockPredicateArgument`, a [`BlockPredicate`]), both read by vanilla's
//! `BlockStateParser`.
//!
//! The grammar is `id[property=value,...]{nbt}`; predicates also accept a block tag
//! `#tag[property=value,...]{nbt}` whose properties are kept as text ("vague" properties,
//! checked against each block when tested). Errors, their arguments and cursors follow the
//! parser: unknown blocks and tags point at the start of the identifier, unknown or repeated
//! properties at the property name, bad values at the value. Suggestions are the ones the
//! parser leaves behind at the point where it stopped (block ids, tags, `[`, `{`, property
//! names with `=`, values, `,` and `]`).
//!
//! Differences from vanilla:
//!
//! * The SNBT part is checked by Plank's SNBT parser; [`BlockInput::place`] merges it into the
//!   block entity's saved compound (vanilla loads it through the block entity's own reader,
//!   which also resets the fields the compound leaves out).

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, StringReader,
    Suggestions, SuggestionsBuilder,
};
use plank_data::blocks::{Block, Property};
use plank_game::blocks::{ShapeUpdate, shelf};
use plank_game::world::flags::UpdateFlags;
use plank_game::world::{BlockWorld, UPDATE_SHAPE_ORDER, relative};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::selector::snbt_error;
use super::suggest::{suggest_resources, suggest_resources_prefixed};
use super::{command_error, text_arg};
use crate::game::commands::CommandSource;

const START_PROPERTIES: u16 = b'[' as u16;
const END_PROPERTIES: u16 = b']' as u16;
const START_NBT: u16 = b'{' as u16;
const EQUALS: u16 = b'=' as u16;
const SEPARATOR: u16 = b',' as u16;
const TAG: u16 = b'#' as u16;

/// The registry block tags belong to.
const BLOCK_REGISTRY: &str = "minecraft:block";

/// A parsed `block_state` argument (vanilla's `BlockInput`): the state, the properties the
/// input named and the optional block entity data.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockInput {
    /// The state with the named properties applied to the block's default state.
    pub state: u16,
    /// The properties the input named, in input order.
    pub properties: Vec<&'static str>,
    /// The `{...}` block entity data.
    pub nbt: Option<Compound>,
}

impl BlockInput {
    /// The input for `state` with no named properties and no data.
    pub fn of(state: u16) -> Self {
        Self {
            state,
            properties: Vec::new(),
            nbt: None,
        }
    }

    /// `BlockInput.test`: the block at `pos` is this block with the named properties' values
    /// and, when data was given, a block entity whose saved compound contains it.
    pub fn test(&self, world: &dyn BlockWorld, pos: BlockPos) -> bool {
        exact_matches(self.state, &self.properties, self.nbt.as_ref(), world, pos)
    }

    /// `BlockInput.place(level, pos, flags)`: unless `flags` holds
    /// [`UpdateFlags::KNOWN_SHAPE`], the state first takes the shape its neighbours give it
    /// (`Block.updateFromNeighbourShapes`; air falls back to the input's state), then the
    /// named properties are put back; the state is set with `flags`. Block entity data is then
    /// merged into the block entity at `pos`; a change counts as placed and sends the block
    /// again. Returns whether anything changed.
    pub fn place(&self, world: &mut dyn BlockWorld, pos: BlockPos, flags: UpdateFlags) -> bool {
        let mut state = if flags.contains(UpdateFlags::KNOWN_SHAPE) {
            self.state
        } else {
            update_from_neighbour_shapes(world, self.state, pos)
        };
        if plank_data::blocks::is_air(state) {
            state = self.state;
        }
        let state = self.overwrite_defined_properties(state);
        let mut affected = world.set_block_default(pos, state, flags);
        if let Some(nbt) = &self.nbt
            && let Some(entity) = world.block_entity_mut(pos)
        {
            let before = entity.nbt.clone();
            for (key, value) in nbt.iter() {
                if !matches!(key, "id" | "x" | "y" | "z") {
                    entity.nbt.insert(key, value.clone());
                }
            }
            if entity.nbt != before {
                affected = true;
                shelf::data_changed(world, pos);
                world.block_changed(pos);
            }
        }
        affected
    }

    /// `overwriteWithDefinedProperties`: the named properties of the input copied onto
    /// `state` (when its block has them).
    fn overwrite_defined_properties(&self, state: u16) -> u16 {
        if state == self.state {
            return state;
        }
        let mut state = state;
        for name in &self.properties {
            if let Some(value) = plank_data::blocks::property_of(self.state, name) {
                state = with_property(state, name, value);
            }
        }
        state
    }
}

/// `Block.updateFromNeighbourShapes`: `state` as its six neighbours shape it at `pos`, in
/// [`UPDATE_SHAPE_ORDER`].
pub fn update_from_neighbour_shapes(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let behaviour = world.behaviour();
    let mut state = state;
    for direction in UPDATE_SHAPE_ORDER {
        let neighbor_pos = relative(pos, direction);
        let neighbor_state = world.state(neighbor_pos);
        state = behaviour.update_shape(
            world,
            &ShapeUpdate {
                pos,
                state,
                direction,
                neighbor_pos,
                neighbor_state,
            },
        );
    }
    state
}

/// `state` with property `name` set to `value` (unchanged when its block lacks either).
fn with_property(state: u16, name: &str, value: &str) -> u16 {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return state;
    };
    let Some(mut values) = block.property_values(state) else {
        return state;
    };
    let Some(slot) = values.iter_mut().find(|(n, _)| *n == name) else {
        return state;
    };
    slot.1 = match plank_data::blocks::property_in_version(block, name)
        .and_then(|p| p.values.iter().find(|v| **v == value))
    {
        Some(value) => value,
        None => return state,
    };
    block.state_with(&values).unwrap_or(state)
}

/// A parsed `block_predicate` argument (vanilla's `BlockPredicateArgument.Result`).
#[derive(Debug, Clone, PartialEq)]
pub enum BlockPredicate {
    /// One block, with the named properties' values and optional data.
    Block {
        /// The state carrying the named properties' values.
        state: u16,
        /// The named properties.
        properties: Vec<&'static str>,
        /// Data the block entity must contain.
        nbt: Option<Compound>,
    },
    /// Any block of a tag, with property values given as text.
    Tag {
        /// The tag name (`minecraft:logs`).
        tag: &'static str,
        /// `minecraft:block` ids of the tag.
        ids: &'static [u32],
        /// `(property, value)` pairs, in input order.
        properties: Vec<(String, String)>,
        /// Data the block entity must contain.
        nbt: Option<Compound>,
    },
}

impl BlockPredicate {
    /// Whether the block at `pos` matches (vanilla's `test(BlockInWorld)`). For a tag, each
    /// property must exist on the block, the value must be one of its values, and the block's
    /// value must equal it.
    pub fn test(&self, world: &dyn BlockWorld, pos: BlockPos) -> bool {
        match self {
            Self::Block {
                state,
                properties,
                nbt,
            } => exact_matches(*state, properties, nbt.as_ref(), world, pos),
            Self::Tag {
                ids,
                properties,
                nbt,
                ..
            } => {
                let current = world.state(pos);
                let Some(index) = plank_data::blocks::block_index(current) else {
                    return false;
                };
                if !u32::try_from(index).is_ok_and(|id| ids.contains(&id)) {
                    return false;
                }
                let Some(block) = plank_data::blocks::block_of_state(current) else {
                    return false;
                };
                for (name, raw) in properties {
                    let Some(property) = block.properties.iter().find(|p| p.name == name) else {
                        return false;
                    };
                    let Some(value) = property_value(property, raw) else {
                        return false;
                    };
                    if plank_data::blocks::property_of(current, name) != Some(value) {
                        return false;
                    }
                }
                nbt_matches(nbt.as_ref(), world, pos)
            }
        }
    }

    /// Whether testing needs the block entity (`requiresNbt`).
    pub fn requires_nbt(&self) -> bool {
        match self {
            Self::Block { nbt, .. } | Self::Tag { nbt, .. } => nbt.is_some(),
        }
    }
}

fn exact_matches(
    expected: u16,
    properties: &[&'static str],
    nbt: Option<&Compound>,
    world: &dyn BlockWorld,
    pos: BlockPos,
) -> bool {
    let current = world.state(pos);
    if plank_data::blocks::block_index(current) != plank_data::blocks::block_index(expected) {
        return false;
    }
    if properties.iter().any(|name| {
        plank_data::blocks::property_of(current, name)
            != plank_data::blocks::property_of(expected, name)
    }) {
        return false;
    }
    nbt_matches(nbt, world, pos)
}

fn nbt_matches(nbt: Option<&Compound>, world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let Some(expected) = nbt else {
        return true;
    };
    world
        .block_entity(pos)
        .is_some_and(|entity| compound_contains(expected, &entity.saved_nbt()))
}

/// `NbtUtils.compareNbt(expected, actual, true)` for compounds: every key of `expected` is in
/// `actual` with a matching value.
pub fn compound_contains(expected: &Compound, actual: &Compound) -> bool {
    expected.iter().all(|(key, value)| {
        actual
            .get(key)
            .is_some_and(|actual| nbt_contains(value, actual))
    })
}

/// `NbtUtils.compareNbt(expected, actual, true)`: compounds match key by key, a list matches
/// when every expected element matches some actual element (an empty list only matches an
/// empty list), anything else must be equal.
pub fn nbt_contains(expected: &Tag, actual: &Tag) -> bool {
    match (expected, actual) {
        (Tag::Compound(expected), Tag::Compound(actual)) => compound_contains(expected, actual),
        (Tag::List(expected), Tag::List(actual)) => {
            if expected.is_empty() {
                return actual.is_empty();
            }
            expected
                .iter()
                .all(|e| actual.iter().any(|a| nbt_contains(e, a)))
        }
        _ => expected == actual,
    }
}

/// The value of `property` named by `raw` (`Property.getValue`): integer properties accept
/// any decimal form Java's `Integer.parseInt` reads (`+1`, `01`), the others the exact name.
pub(super) fn property_value(property: &Property, raw: &str) -> Option<&'static str> {
    if is_integer_property(property) {
        let number: i32 = raw.parse().ok()?;
        return property
            .values
            .iter()
            .find(|v| v.parse::<i32>().ok() == Some(number))
            .copied();
    }
    property.values.iter().find(|v| **v == raw).copied()
}

fn is_integer_property(property: &Property) -> bool {
    property.values.iter().all(|v| v.parse::<i32>().is_ok())
}

/// What the parser suggests at the point it stopped.
#[derive(Debug, Clone, PartialEq)]
enum Suggest {
    Nothing,
    BlockId,
    BlockIdOrTag,
    Tag,
    OpenPropertiesOrNbt,
    OpenVaguePropertiesOrNbt,
    OpenNbt,
    PropertyNameOrEnd,
    PropertyName,
    VaguePropertyNameOrEnd,
    VaguePropertyName,
    Equals,
    PropertyValues(usize),
    VaguePropertyValues(String),
    NextPropertyOrEnd,
}

/// Vanilla's `BlockStateParser`.
struct Parser<'r> {
    reader: &'r mut StringReader,
    for_testing: bool,
    allow_nbt: bool,
    /// The identifier read, as `namespace:path`.
    id: String,
    block: Option<&'static Block>,
    state: u16,
    /// Indices of the named properties, in input order.
    properties: Vec<usize>,
    vague: Vec<(String, String)>,
    tag: Option<&'static plank_data::tags::Tag>,
    nbt: Option<Compound>,
    suggestions: Suggest,
}

impl<'r> Parser<'r> {
    fn new(reader: &'r mut StringReader, for_testing: bool, allow_nbt: bool) -> Self {
        Self {
            reader,
            for_testing,
            allow_nbt,
            id: "minecraft:".to_owned(),
            block: None,
            state: 0,
            properties: Vec::new(),
            vague: Vec::new(),
            tag: None,
            nbt: None,
            // What stands before anything is read.
            suggestions: if for_testing {
                Suggest::BlockIdOrTag
            } else {
                Suggest::BlockId
            },
        }
    }

    /// Whether the next unit of the input is `unit`.
    fn next_is(&self, unit: u16) -> bool {
        self.reader.can_read() && self.reader.peek() == unit
    }

    fn parse(&mut self) -> Result<(), CommandSyntaxError> {
        // Each assignment stays between its reads: an error leaves the last one standing.
        let tagged = self.next_is(TAG);
        self.suggestions = if tagged {
            self.read_tag()?;
            Suggest::OpenVaguePropertiesOrNbt
        } else {
            self.read_block()?;
            Suggest::OpenPropertiesOrNbt
        };
        self.read_property_list(tagged)?;
        self.read_nbt()
    }

    /// The `[...]` behind a name, if written: kept as text for a tag, checked against the
    /// block's properties otherwise.
    fn read_property_list(&mut self, tagged: bool) -> Result<(), CommandSyntaxError> {
        if !self.next_is(START_PROPERTIES) {
            return Ok(());
        }
        if tagged {
            self.read_vague_properties()?;
        } else {
            self.read_properties()?;
        }
        self.suggestions = Suggest::OpenNbt;
        Ok(())
    }

    fn read_block(&mut self) -> Result<(), CommandSyntaxError> {
        let start = self.reader.cursor();
        self.id = read_id(self.reader)?;
        // The running version's registry: a 26.3 session does not know 26.4's blocks.
        let Some(block) = plank_data::blocks::block_in_version(&self.id) else {
            self.reader.set_cursor(start);
            return Err(command_error(
                "argument.block.id.invalid",
                vec![text_arg(self.id.clone())],
            )
            .with_context(self.reader));
        };
        self.block = Some(block);
        self.state = block.default_state;
        Ok(())
    }

    fn read_tag(&mut self) -> Result<(), CommandSyntaxError> {
        if !self.for_testing {
            return Err(command_error("argument.block.tag.disallowed", Vec::new())
                .with_context(self.reader));
        }
        let start = self.reader.cursor();
        self.reader.expect(TAG)?;
        self.suggestions = Suggest::Tag;
        let id = read_id(self.reader)?;
        let Some(tag) = plank_data::tags::registry_tag(BLOCK_REGISTRY, &id) else {
            self.reader.set_cursor(start);
            return Err(
                command_error("arguments.block.tag.unknown", vec![text_arg(id)])
                    .with_context(self.reader),
            );
        };
        self.tag = Some(tag);
        Ok(())
    }

    fn read_properties(&mut self) -> Result<(), CommandSyntaxError> {
        let Some(block) = self.block else {
            return Ok(());
        };
        self.reader.skip();
        self.suggestions = Suggest::PropertyNameOrEnd;
        self.reader.skip_whitespace();
        while self.reader.can_read() && self.reader.peek() != END_PROPERTIES {
            self.reader.skip_whitespace();
            let key_start = self.reader.cursor();
            let key = self.reader.read_string()?;
            // A property 26.4 added is unknown to a 26.3 session.
            let Some(index) =
                plank_data::blocks::property_in_version(block, &key).and_then(|property| {
                    block
                        .properties
                        .iter()
                        .position(|p| p.name == property.name)
                })
            else {
                self.reader.set_cursor(key_start);
                return Err(command_error(
                    "argument.block.property.unknown",
                    vec![text_arg(self.id.clone()), text_arg(key)],
                )
                .with_context(self.reader));
            };
            if self.properties.contains(&index) {
                self.reader.set_cursor(key_start);
                return Err(self.property_error("argument.block.property.duplicate", key));
            }
            self.reader.skip_whitespace();
            self.suggestions = Suggest::Equals;
            if !self.next_is(EQUALS) {
                return Err(self.property_error("argument.block.property.novalue", key));
            }
            self.reader.skip();
            self.reader.skip_whitespace();
            self.suggestions = Suggest::PropertyValues(index);
            let value_start = self.reader.cursor();
            let raw = self.reader.read_string()?;
            let property = &block.properties[index];
            let Some(value) = property_value(property, &raw) else {
                self.reader.set_cursor(value_start);
                return Err(command_error(
                    "argument.block.property.invalid",
                    vec![
                        text_arg(self.id.clone()),
                        text_arg(raw),
                        text_arg(property.name),
                    ],
                )
                .with_context(self.reader));
            };
            self.state = with_property(self.state, property.name, value);
            self.properties.push(index);
            self.suggestions = Suggest::NextPropertyOrEnd;
            self.reader.skip_whitespace();
            if !self.read_separator(Suggest::PropertyName)? {
                break;
            }
        }
        self.close_properties(None)
    }

    /// An error about the property `name` of the block or tag being read.
    fn property_error(&self, key: &'static str, name: String) -> CommandSyntaxError {
        command_error(key, vec![text_arg(name), text_arg(self.id.clone())])
            .with_context(self.reader)
    }

    /// After a property: consumes a separator and suggests `next`. False when no further
    /// property can follow (the closing bracket or the end of the input).
    fn read_separator(&mut self, next: Suggest) -> Result<bool, CommandSyntaxError> {
        if self.next_is(SEPARATOR) {
            self.reader.skip();
            self.suggestions = next;
            return Ok(true);
        }
        if self.reader.can_read() && self.reader.peek() != END_PROPERTIES {
            return Err(unclosed(self.reader));
        }
        Ok(false)
    }

    /// Consumes the closing bracket of a property list; without one the error points at
    /// `rewind` when given, else at the end of the input.
    fn close_properties(&mut self, rewind: Option<usize>) -> Result<(), CommandSyntaxError> {
        if self.reader.can_read() {
            self.reader.skip();
            return Ok(());
        }
        if let Some(cursor) = rewind {
            self.reader.set_cursor(cursor);
        }
        Err(unclosed(self.reader))
    }

    fn read_vague_properties(&mut self) -> Result<(), CommandSyntaxError> {
        self.reader.skip();
        self.suggestions = Suggest::VaguePropertyNameOrEnd;
        self.reader.skip_whitespace();
        // Where the last value starts, while the input ends right behind it.
        let mut dangling_value = None;
        while self.reader.can_read() && self.reader.peek() != END_PROPERTIES {
            self.read_vague_property(&mut dangling_value)?;
            if !self.read_separator(Suggest::VaguePropertyName)? {
                break;
            }
        }
        self.close_properties(dangling_value)
    }

    /// One `name=value` of a tag's property list, kept as text. A repeated or valueless
    /// name fails at the name, before anything behind it is read.
    fn read_vague_property(
        &mut self,
        dangling_value: &mut Option<usize>,
    ) -> Result<(), CommandSyntaxError> {
        self.reader.skip_whitespace();
        let name_start = self.reader.cursor();
        let name = self.reader.read_string()?;
        if self.vague.iter().any(|(seen, _)| *seen == name) {
            self.reader.set_cursor(name_start);
            return Err(self.property_error("argument.block.property.duplicate", name));
        }
        self.reader.skip_whitespace();
        if !self.next_is(EQUALS) {
            self.reader.set_cursor(name_start);
            return Err(self.property_error("argument.block.property.novalue", name));
        }
        self.reader.skip();
        self.reader.skip_whitespace();
        self.suggestions = Suggest::VaguePropertyValues(name.clone());
        let value_start = self.reader.cursor();
        let value = self.reader.read_string()?;
        self.vague.push((name, value));
        self.reader.skip_whitespace();
        *dangling_value = if self.reader.can_read() {
            None
        } else {
            Some(value_start)
        };
        Ok(())
    }

    /// The block entity data closing the input, where data is allowed and written.
    fn read_nbt(&mut self) -> Result<(), CommandSyntaxError> {
        if !self.allow_nbt || !self.next_is(START_NBT) {
            return Ok(());
        }
        // Nothing is suggested inside the data.
        self.suggestions = Suggest::Nothing;
        match plank_nbt::snbt::parse_compound_prefix(self.reader.units(), self.reader.cursor()) {
            Ok((compound, end)) => {
                self.reader.set_cursor(end);
                self.nbt = Some(compound);
                Ok(())
            }
            Err(error) => Err(snbt_error(self.reader, &error)),
        }
    }

    fn tag_blocks(&self) -> impl Iterator<Item = &'static Block> + use<> {
        let ids: &'static [u32] = self.tag.map_or(&[], |tag| tag.ids);
        ids.iter()
            .filter_map(|id| plank_data::blocks::BLOCKS.get(usize::try_from(*id).ok()?))
    }

    fn has_block_entity(&self) -> bool {
        if self.block.is_some() {
            return plank_world::expected_block_entity(self.state).is_some();
        }
        self.tag_blocks()
            .any(|block| plank_world::expected_block_entity(block.default_state).is_some())
    }

    /// Fills `builder` with the suggestions of where the parser stopped.
    #[allow(clippy::too_many_lines)] // one vanilla method, kept in its order
    fn suggest(&self, builder: &mut SuggestionsBuilder) {
        let empty = builder.remaining().is_empty();
        match &self.suggestions {
            Suggest::Nothing => {}
            Suggest::BlockId => suggest_blocks(builder),
            Suggest::BlockIdOrTag => {
                suggest_tags(builder);
                suggest_blocks(builder);
            }
            Suggest::Tag => suggest_tags(builder),
            Suggest::OpenPropertiesOrNbt => {
                if empty {
                    if self.block.is_some_and(|b| {
                        b.properties
                            .iter()
                            .any(|p| plank_data::blocks::property_in_version(b, p.name).is_some())
                    }) {
                        builder.suggest("[");
                    }
                    if self.has_block_entity() {
                        builder.suggest("{");
                    }
                }
            }
            Suggest::OpenVaguePropertiesOrNbt => {
                if empty && self.tag.is_some() {
                    if self.tag_blocks().any(|b| {
                        b.properties
                            .iter()
                            .any(|p| plank_data::blocks::property_in_version(b, p.name).is_some())
                    }) {
                        builder.suggest("[");
                    }
                    if self.has_block_entity() {
                        builder.suggest("{");
                    }
                }
            }
            Suggest::OpenNbt => {
                if empty && self.has_block_entity() {
                    builder.suggest("{");
                }
            }
            Suggest::PropertyNameOrEnd => {
                if empty {
                    builder.suggest("]");
                }
                self.suggest_property_names(builder);
            }
            Suggest::PropertyName => self.suggest_property_names(builder),
            Suggest::VaguePropertyNameOrEnd => {
                if empty {
                    builder.suggest("]");
                }
                self.suggest_vague_property_names(builder);
            }
            Suggest::VaguePropertyName => self.suggest_vague_property_names(builder),
            Suggest::Equals => {
                if empty {
                    builder.suggest("=");
                }
            }
            Suggest::PropertyValues(index) => {
                if let Some(block) = self.block
                    && let Some(property) = block.properties.get(*index)
                    && plank_data::blocks::property_in_version(block, property.name).is_some()
                {
                    suggest_values(builder, property);
                }
            }
            Suggest::VaguePropertyValues(key) => {
                let mut more = false;
                for block in self.tag_blocks() {
                    if let Some(property) = block.properties.iter().find(|p| p.name == key)
                        && plank_data::blocks::property_in_version(block, property.name).is_some()
                    {
                        suggest_values(builder, property);
                    }
                    if !more {
                        more = block.properties.iter().any(|p| {
                            !self.vague.iter().any(|(k, _)| k == p.name)
                                && plank_data::blocks::property_in_version(block, p.name).is_some()
                        });
                    }
                }
                if more {
                    builder.suggest(",");
                }
                builder.suggest("]");
            }
            Suggest::NextPropertyOrEnd => {
                if empty {
                    builder.suggest("]");
                    let count = self.block.map_or(0, |b| {
                        b.properties
                            .iter()
                            .filter(|p| {
                                plank_data::blocks::property_in_version(b, p.name).is_some()
                            })
                            .count()
                    });
                    if self.properties.len() < count {
                        builder.suggest(",");
                    }
                }
            }
        }
    }

    fn suggest_property_names(&self, builder: &mut SuggestionsBuilder) {
        let prefix = builder.remaining_lower_case().to_owned();
        let Some(block) = self.block else {
            return;
        };
        for (index, property) in block.properties.iter().enumerate() {
            if !self.properties.contains(&index)
                && plank_data::blocks::property_in_version(block, property.name).is_some()
                && property.name.starts_with(&prefix)
            {
                builder.suggest(format!("{}=", property.name));
            }
        }
    }

    fn suggest_vague_property_names(&self, builder: &mut SuggestionsBuilder) {
        let prefix = builder.remaining_lower_case().to_owned();
        for block in self.tag_blocks() {
            for property in block.properties {
                if !self.vague.iter().any(|(k, _)| k == property.name)
                    && plank_data::blocks::property_in_version(block, property.name).is_some()
                    && property.name.starts_with(&prefix)
                {
                    builder.suggest(format!("{}=", property.name));
                }
            }
        }
    }
}

fn unclosed(reader: &StringReader) -> CommandSyntaxError {
    command_error("argument.block.property.unclosed", Vec::new()).with_context(reader)
}

/// `Identifier.read` returning the `namespace:path` text: the longest run of identifier
/// characters, parsed like `Identifier.parse` (no namespace or an empty one is `minecraft`; an
/// empty path is valid, so empty input reads `minecraft:`). On an invalid identifier the cursor
/// goes back to its start and the error is `argument.id.invalid`.
pub(super) fn read_id(reader: &mut StringReader) -> Result<String, CommandSyntaxError> {
    let start = reader.cursor();
    while reader.can_read() && is_identifier_unit(reader.peek()) {
        reader.skip();
    }
    let raw = reader.substring(start, reader.cursor());
    let (namespace, path) = match raw.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", raw.as_str()),
    };
    let valid_namespace = namespace != ".."
        && namespace
            .bytes()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'));
    let valid_path = path
        .bytes()
        .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'/'));
    if valid_namespace && valid_path {
        Ok(format!("{namespace}:{path}"))
    } else {
        reader.set_cursor(start);
        Err(command_error("argument.id.invalid", Vec::new()).with_context(reader))
    }
}

fn is_identifier_unit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39 | 0x61..=0x7A | 0x5F | 0x3A | 0x2F | 0x2E | 0x2D)
}

fn suggest_blocks(builder: &mut SuggestionsBuilder) {
    suggest_resources(
        plank_data::blocks::BLOCKS
            .iter()
            .map(|b| b.name)
            .filter(|name| plank_data::blocks::block_in_version(name).is_some()),
        builder,
    );
}

/// The names of the tags of `registry`.
pub(super) fn tag_names(registry: &str) -> impl Iterator<Item = &'static str> + use<> {
    plank_data::tags::canonical_network_tags(plank_data::game_data::current())
        .iter()
        .find(|r| r.registry == registry)
        .map_or(&[][..], |r| r.tags)
        .iter()
        .map(|t| t.name)
}

fn suggest_tags(builder: &mut SuggestionsBuilder) {
    suggest_resources_prefixed(tag_names(BLOCK_REGISTRY), builder, "#");
}

fn suggest_values(builder: &mut SuggestionsBuilder, property: &Property) {
    let integer = is_integer_property(property);
    for value in property.values {
        match value.parse::<i32>() {
            Ok(number) if integer => {
                builder.suggest_int(number);
            }
            _ => {
                builder.suggest(*value);
            }
        }
    }
}

/// Vanilla's `BlockStateParser.fillSuggestions`.
fn fill_suggestions(builder: &SuggestionsBuilder, for_testing: bool) -> Suggestions {
    let mut reader = StringReader::new(builder.input());
    reader.set_cursor(builder.start());
    let mut parser = Parser::new(&mut reader, for_testing, true);
    let _ = parser.parse();
    let cursor = parser.reader.cursor();
    let mut offset = builder.create_offset(cursor);
    parser.suggest(&mut offset);
    offset.build()
}

/// What a successful parse found.
struct Parsed {
    block: Option<&'static Block>,
    state: u16,
    properties: Vec<usize>,
    tag: Option<&'static plank_data::tags::Tag>,
    vague: Vec<(String, String)>,
    nbt: Option<Compound>,
}

/// Parses with the cursor restored on failure (`parseForBlock`/`parseForTesting`).
fn run(reader: &mut StringReader, for_testing: bool) -> Result<Parsed, CommandSyntaxError> {
    let start = reader.cursor();
    let mut parser = Parser::new(reader, for_testing, true);
    match parser.parse() {
        Ok(()) => Ok(Parsed {
            block: parser.block,
            state: parser.state,
            properties: parser.properties,
            tag: parser.tag,
            vague: parser.vague,
            nbt: parser.nbt,
        }),
        Err(error) => {
            reader.set_cursor(start);
            Err(error)
        }
    }
}

fn property_names(block: Option<&'static Block>, indices: &[usize]) -> Vec<&'static str> {
    block.map_or_else(Vec::new, |block| {
        indices
            .iter()
            .map(|index| block.properties[*index].name)
            .collect()
    })
}

/// `block_state` (`BlockStateArgument.block(context)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockStateArgument;

impl BlockStateArgument {
    /// The suggestions for `builder` (server-side; the vanilla client computes them itself).
    pub fn suggest(builder: &SuggestionsBuilder) -> Suggestions {
        fill_suggestions(builder, false)
    }
}

impl ArgumentType<CommandSource> for BlockStateArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let parsed = run(reader, false)?;
        Ok(ArgumentValue::new(BlockInput {
            state: parsed.state,
            properties: property_names(parsed.block, &parsed.properties),
            nbt: parsed.nbt,
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(Self::suggest(&builder))
    }

    fn examples(&self) -> Vec<String> {
        ["stone", "minecraft:stone", "stone[foo=bar]", "foo{bar=baz}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:block_state"))
    }
}

/// `block_predicate` (`BlockPredicateArgument.blockPredicate(context)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockPredicateArgument;

impl BlockPredicateArgument {
    /// The suggestions for `builder` (server-side; the vanilla client computes them itself).
    pub fn suggest(builder: &SuggestionsBuilder) -> Suggestions {
        fill_suggestions(builder, true)
    }
}

impl ArgumentType<CommandSource> for BlockPredicateArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let parsed = run(reader, true)?;
        let predicate = match parsed.tag {
            Some(tag) => BlockPredicate::Tag {
                tag: tag.name,
                ids: tag.ids,
                properties: parsed.vague,
                nbt: parsed.nbt,
            },
            None => BlockPredicate::Block {
                state: parsed.state,
                properties: property_names(parsed.block, &parsed.properties),
                nbt: parsed.nbt,
            },
        };
        Ok(ArgumentValue::new(predicate))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(Self::suggest(&builder))
    }

    fn examples(&self) -> Vec<String> {
        [
            "stone",
            "minecraft:stone",
            "stone[foo=bar]",
            "#stone",
            "#stone[foo=bar]{baz=nbt}",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:block_predicate"))
    }
}

#[cfg(test)]
mod tests {
    use plank_brigadier::SuggestionsBuilder;
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;
    use plank_game::world::memory::MemoryWorld;
    use plank_types::BlockPos;

    use super::super::test_support::{failure, value};
    use super::*;

    fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
        plank_data::blocks::block(name)
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn input(text: &str) -> BlockInput {
        value::<BlockInput, _>(&BlockStateArgument, text)
    }

    fn predicate(text: &str) -> BlockPredicate {
        value::<BlockPredicate, _>(&BlockPredicateArgument, text)
    }

    fn texts(suggestions: &Suggestions, input: &str) -> Vec<String> {
        suggestions.list().iter().map(|s| s.apply(input)).collect()
    }

    #[test]
    fn parses_blocks_properties_and_data() {
        let stone = input("stone");
        assert_eq!(stone, BlockInput::of(state("minecraft:stone", &[])));
        let stairs = input("minecraft:oak_stairs[ facing = east ,half=top]");
        assert_eq!(
            stairs.state,
            state(
                "minecraft:oak_stairs",
                &[("facing", "east"), ("half", "top")]
            )
        );
        assert_eq!(stairs.properties, ["facing", "half"]);
        // Integer properties read like `Integer.parseInt`.
        let repeater = input("repeater[delay=+03]");
        assert_eq!(
            plank_data::blocks::property_of(repeater.state, "delay"),
            Some("3")
        );
        let chest = input("chest[facing=west]{CustomName:\"x\"}");
        assert_eq!(
            chest.nbt.as_ref().and_then(|n| n.string("CustomName")),
            Some("x")
        );
        assert_eq!(input("air[]").properties, Vec::<&str>::new());
    }

    #[test]
    fn errors_have_vanilla_keys_arguments_and_cursors() {
        let check = |text: &str, key: &str, args: &[&str], cursor: usize| {
            let (k, a, c) = failure(&BlockStateArgument, text);
            assert_eq!((k.as_str(), c), (key, Some(cursor)), "{text}");
            assert_eq!(a, args, "{text}");
        };
        check("nope", "argument.block.id.invalid", &["minecraft:nope"], 0);
        // Upper case reads an empty identifier, like vanilla.
        check("Stone", "argument.block.id.invalid", &["minecraft:"], 0);
        check("a:b:c", "argument.id.invalid", &[], 0);
        check(
            "stone[foo=bar]",
            "argument.block.property.unknown",
            &["minecraft:stone", "foo"],
            6,
        );
        check(
            "oak_stairs[facing=up]",
            "argument.block.property.invalid",
            &["minecraft:oak_stairs", "up", "facing"],
            18,
        );
        check(
            "oak_stairs[facing=east,facing=west]",
            "argument.block.property.duplicate",
            &["facing", "minecraft:oak_stairs"],
            23,
        );
        check(
            "oak_stairs[facing",
            "argument.block.property.novalue",
            &["facing", "minecraft:oak_stairs"],
            17,
        );
        check(
            "oak_stairs[facing=east",
            "argument.block.property.unclosed",
            &[],
            22,
        );
        check(
            "oak_stairs[facing=east;",
            "argument.block.property.unclosed",
            &[],
            22,
        );
        check("#logs", "argument.block.tag.disallowed", &[], 0);
        assert!(
            super::super::test_support::parse_with(
                &BlockStateArgument,
                &super::super::test_support::console(),
                "chest{a:}"
            )
            .is_err()
        );
    }

    #[test]
    fn predicates_accept_tags_with_vague_properties() {
        let logs = predicate("#logs[axis=y]");
        let BlockPredicate::Tag {
            tag, properties, ..
        } = &logs
        else {
            panic!("{logs:?}");
        };
        assert_eq!(*tag, "minecraft:logs");
        assert_eq!(properties, &[("axis".to_owned(), "y".to_owned())]);
        let (key, args, cursor) = failure(&BlockPredicateArgument, "#nope");
        assert_eq!(
            (key.as_str(), args, cursor),
            (
                "arguments.block.tag.unknown",
                vec!["minecraft:nope".to_owned()],
                Some(0)
            )
        );
        // A vague property without a value points at its name.
        let (key, _, cursor) = failure(&BlockPredicateArgument, "#logs[axis");
        assert_eq!(
            (key.as_str(), cursor),
            ("argument.block.property.novalue", Some(6))
        );
        // An unclosed vague list points at the value.
        let (key, _, cursor) = failure(&BlockPredicateArgument, "#logs[axis=y");
        assert_eq!(
            (key.as_str(), cursor),
            ("argument.block.property.unclosed", Some(11))
        );
        assert!(!predicate("stone").requires_nbt());
        assert!(predicate("#logs{a:1}").requires_nbt());
    }

    #[test]
    fn predicates_test_blocks_in_the_world() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(1, 64, 1);
        world.put(pos, state("minecraft:oak_log", &[("axis", "y")]));
        assert!(predicate("#logs[axis=y]").test(&world, pos));
        assert!(!predicate("#logs[axis=x]").test(&world, pos));
        assert!(!predicate("#logs[foo=bar]").test(&world, pos));
        assert!(!predicate("#logs[axis=diagonal]").test(&world, pos));
        assert!(predicate("oak_log").test(&world, pos));
        assert!(predicate("oak_log[axis=y]").test(&world, pos));
        assert!(!predicate("oak_log[axis=z]").test(&world, pos));
        assert!(!predicate("stone").test(&world, pos));
        assert!(!predicate("#logs{a:1b}").test(&world, pos));
        assert!(input("oak_log").test(&world, pos));
    }

    #[test]
    fn placing_merges_block_entity_data() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(0, 64, 0);
        let chest = input("chest{CustomName:\"Box\",Items:[]}");
        assert!(chest.place(&mut world, pos, UpdateFlags(258)));
        let entity = world.block_entity(pos).unwrap();
        assert_eq!(entity.nbt.string("CustomName"), Some("Box"));
        assert_eq!(entity.nbt.int("x"), Some(0));
        // The same input again changes nothing.
        assert!(!chest.place(&mut world, pos, UpdateFlags(258)));
        // Partial data comparison.
        assert!(predicate("chest{CustomName:\"Box\"}").test(&world, pos));
        assert!(!predicate("chest{CustomName:\"Other\"}").test(&world, pos));
        assert!(predicate("chest{Items:[]}").test(&world, pos));
    }

    #[test]
    fn nbt_comparison_is_partial_for_lists_and_compounds() {
        let parse = |text: &str| plank_nbt::snbt::parse(text).unwrap();
        assert!(nbt_contains(&parse("{a:[1,2]}"), &parse("{a:[2,3,1],b:1}")));
        assert!(!nbt_contains(&parse("{a:[]}"), &parse("{a:[1]}")));
        assert!(nbt_contains(&parse("{a:[]}"), &parse("{a:[]}")));
        assert!(!nbt_contains(&parse("{a:1b}"), &parse("{a:1}")));
    }

    /// A property 26.4 added to a block 26.3 has is unknown to a 26.3 session, and a block
    /// 26.4 added is not in its registry; 26.4 reads both.
    #[test]
    fn properties_of_the_other_version_are_unknown() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let jukebox = input("jukebox[playlist_mode=false]");
            assert_eq!(
                plank_data::blocks::property_of(jukebox.state, "playlist_mode"),
                Some("false")
            );
            assert!(input("brittle_ice").state > 0);
        });
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let (key, args, _) = failure(&BlockStateArgument, "jukebox[playlist_mode=false]");
            assert_eq!(key, "argument.block.property.unknown");
            assert_eq!(args, ["minecraft:jukebox", "playlist_mode"]);
            let (key, args, _) = failure(&BlockStateArgument, "brittle_ice");
            assert_eq!(key, "argument.block.id.invalid");
            assert_eq!(args, ["minecraft:brittle_ice"]);
            let suggestions = texts(
                &BlockStateArgument::suggest(&SuggestionsBuilder::new("jukebox[", 0)),
                "jukebox[",
            );
            assert!(
                !suggestions.iter().any(|s| s.contains("playlist_mode")),
                "{suggestions:?}"
            );
        });
    }

    #[test]
    fn suggestions_follow_the_parser() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state_suggestions = |text: &str| {
            texts(
                &BlockStateArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        let all = state_suggestions("");
        assert!(all.contains(&"minecraft:stone".to_owned()));
        assert!(!all.iter().any(|s| s.starts_with('#')));
        assert_eq!(state_suggestions("oak_stairs"), ["oak_stairs["]);
        assert_eq!(
            state_suggestions("chest[facing=north]"),
            ["chest[facing=north]{"]
        );
        let names = state_suggestions("oak_stairs[");
        for expected in ["oak_stairs[]", "oak_stairs[facing=", "oak_stairs[half="] {
            assert!(
                names.contains(&expected.to_owned()),
                "{expected} in {names:?}"
            );
        }
        assert_eq!(state_suggestions("oak_stairs[fa"), ["oak_stairs[facing="]);
        assert_eq!(
            state_suggestions("oak_stairs[facing"),
            ["oak_stairs[facing="]
        );
        let values = state_suggestions("oak_stairs[facing=");
        assert_eq!(values.len(), 4, "{values:?}");
        let next = state_suggestions("oak_stairs[facing=east");
        assert!(next.contains(&"oak_stairs[facing=east]".to_owned()));
        assert!(next.contains(&"oak_stairs[facing=east,".to_owned()));
        let ages = state_suggestions("wheat[age=");
        assert_eq!(ages.len(), 8, "{ages:?}");
        let predicate_suggestions = texts(
            &BlockPredicateArgument::suggest(&SuggestionsBuilder::new("#lo", 0)),
            "#lo",
        );
        assert!(predicate_suggestions.contains(&"#minecraft:logs".to_owned()));
        let vague = texts(
            &BlockPredicateArgument::suggest(&SuggestionsBuilder::new("#logs[axis=", 0)),
            "#logs[axis=",
        );
        for expected in ["#logs[axis=x", "#logs[axis=]"] {
            assert!(
                vague.contains(&expected.to_owned()),
                "{expected} in {vague:?}"
            );
        }
    }

    #[test]
    fn wire_names() {
        assert_eq!(
            ArgumentType::<CommandSource>::wire(&BlockStateArgument).map(|w| w.parser),
            Some("minecraft:block_state".into())
        );
        assert_eq!(
            ArgumentType::<CommandSource>::wire(&BlockPredicateArgument).map(|w| w.parser),
            Some("minecraft:block_predicate".into())
        );
    }

    #[test]
    fn shape_fitting_keeps_named_properties() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut world = MemoryWorld::new();
        let pos = BlockPos::new(3, 64, 3);
        let stairs = input("oak_stairs[facing=south]");
        assert!(stairs.place(&mut world, pos, UpdateFlags(258)));
        assert_eq!(world.state(pos), stairs.state);
        assert_eq!(
            update_from_neighbour_shapes(&mut world, stairs.state, pos),
            stairs.state
        );
    }

    /// The parser leaves the suggestions of the last point it reached, also after an error.
    #[test]
    fn suggestions_stay_where_the_parser_stopped() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = |text: &str| {
            texts(
                &BlockStateArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        let predicate = |text: &str| {
            texts(
                &BlockPredicateArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        let none: [&str; 0] = [];
        assert_eq!(predicate("#minecraft:logs"), ["#minecraft:logs["]);
        assert_eq!(
            predicate("#minecraft:signs"),
            ["#minecraft:signs[", "#minecraft:signs{"]
        );
        assert_eq!(predicate("#logs[axis=y]"), none);
        assert_eq!(state("oak_stairs[facing=east]"), none);
        assert_eq!(state("chest{"), none);
        assert_eq!(state("chest[facing=north]{a:"), none);
        assert!(predicate("#minecraft:nope").is_empty());
        assert!(predicate("#logs[axis=y,").is_empty());
        assert_eq!(state("oak_stairs[facing=up").len(), 4);
    }

    #[test]
    fn vague_property_errors_restore_the_cursor_they_should() {
        let check = |text: &str, key: &str, cursor: usize| {
            let (k, _, c) = failure(&BlockPredicateArgument, text);
            assert_eq!((k.as_str(), c), (key, Some(cursor)), "{text}");
        };
        check(
            "#logs[axis=y,axis=z]",
            "argument.block.property.duplicate",
            13,
        );
        check("#logs[axis=y,axis", "argument.block.property.duplicate", 13);
        check("#logs[axis ;", "argument.block.property.novalue", 6);
        // A separator or a space after the value drops the value's restore point.
        check("#logs[axis=y,", "argument.block.property.unclosed", 13);
        check("#logs[axis=y ;", "argument.block.property.unclosed", 13);
        // The restore point is the last value read.
        check("#logs[a=1,axis=y", "argument.block.property.unclosed", 15);
        check("#logs[", "argument.block.property.unclosed", 6);
    }
}
