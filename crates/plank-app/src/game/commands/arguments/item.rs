//! Item arguments: `item_stack` (vanilla's `ItemArgument`/`ItemParser`, an [`ItemInput`]) and
//! `item_predicate` (`ItemPredicateArgument`, an [`ItemPredicate`]).
//!
//! `item_stack` reads `id[component=value,!component,...]`: each value is SNBT decoded with the
//! component's codec (`arguments.item.component.malformed` with the codec's message, at the
//! value), removals start with `!`, and a component may appear once.
//!
//! `item_predicate` follows vanilla's packrat grammar (`ComponentPredicateParser`):
//! `(id | #tag | *)[test,test|test,...]` where a test is `component` (present),
//! `component=value` (equal to the stack's value), `predicate~value` (an item sub-predicate)
//! or `!test`; `,` joins conditions that must all hold and `|` alternatives of which one must.
//! Failures are reported like the grammar does: every terminal that does not match stores an
//! error at its position, and the first error stored at the furthest position wins (whitespace
//! before terminals is skipped). Suggestions are the alternatives expected there.
//!
//! Differences from vanilla:
//!
//! * Codec failure messages (the last argument of the `malformed` errors) are Plank's own
//!   wording.
//! * Of the item sub-predicates (`predicate~value`), `count`, `damage` and `custom_data` are
//!   supported; the others fail with `arguments.item.predicate.malformed` saying so.

use std::sync::Arc;

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, MessageArg,
    StringReader, Suggestions, SuggestionsBuilder, built_in,
};
use plank_items::components::nbt::decode_compound;
use plank_items::components::text::tag_to_nbt_value;
use plank_items::ops::NbtOps;
use plank_items::{ComponentPatch, ComponentType, ComponentValue, ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::Identifier;
use plank_types::text::{HoverEvent, NamedColor, TextColor, TextComponent};

use super::block::{compound_contains, read_id, tag_names};
use super::bounds::IntBounds;
use super::selector::snbt_error;
use super::suggest::{matches_sub_str, suggest_resources, suggest_strings};
use super::{command_error, text_arg};
use crate::game::commands::CommandSource;

const START_COMPONENTS: u16 = b'[' as u16;
const END_COMPONENTS: u16 = b']' as u16;
const SEPARATOR: u16 = b',' as u16;
const ASSIGNMENT: u16 = b'=' as u16;
const REMOVED: u16 = b'!' as u16;

const ITEM_REGISTRY: &str = "minecraft:item";
const PREDICATE_REGISTRY: &str = "minecraft:data_component_predicate_type";
/// The pseudo component and predicate `count` of item predicates.
const COUNT: &str = "minecraft:count";

// =============================================================================================
// item_stack
// =============================================================================================

/// A parsed `item_stack` argument (vanilla's `ItemInput`): an item and a component patch.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemInput {
    /// The item.
    pub item: ItemId,
    /// Components set or removed by the input.
    pub patch: ComponentPatch,
}

impl ItemInput {
    /// `ItemInput.createItemStack(count)`: the stack, or `arguments.item.overstacked` (item,
    /// max stack size) when `count` does not fit one stack, or `arguments.item.malformed`
    /// when the stack fails vanilla's strict validation.
    pub fn create_stack(&self, count: i32) -> Result<ItemStack, CommandSyntaxError> {
        let stack = ItemStack::new(self.item, count, self.patch.clone());
        let max = stack.max_stack_size();
        if count > max {
            return Err(command_error(
                "arguments.item.overstacked",
                vec![text_arg(self.item.name()), MessageArg::Int(max)],
            ));
        }
        stack.validate_strict().map_err(|error| {
            command_error(
                "arguments.item.malformed",
                vec![text_arg(error.message().to_owned())],
            )
        })?;
        Ok(stack)
    }
}

/// `ItemStack.getDisplayName()`: the hover name in square brackets (italic inside when the
/// stack has a custom name), colored by rarity, with a `show_item` hover of the stack.
pub fn display_name(stack: &ItemStack) -> TextComponent {
    let mut inner = TextComponent::text("").append(hover_name(stack));
    if stack.has(ComponentType::CUSTOM_NAME) {
        inner.style.italic = Some(true);
    }
    let mut result = TextComponent::translatable("chat.square_brackets", vec![inner]);
    if !stack.is_empty() {
        result.style.color = Some(TextColor::Named(rarity_color(stack)));
        let components = if stack.patch().is_empty() {
            None
        } else {
            stack
                .patch()
                .encode(&NbtOps)
                .ok()
                .map(|tag| Box::new(tag_to_nbt_value(&tag)))
        };
        if let Ok(id) = Identifier::parse(stack.item().name()) {
            result.style.hover_event = Some(HoverEvent::ShowItem {
                id,
                count: stack.count(),
                components,
            });
        }
    }
    result
}

/// `ItemStack.getHoverName()`: the custom name, a written book's non-blank title, or the item
/// name.
pub fn hover_name(stack: &ItemStack) -> TextComponent {
    // `AirItem.getName`: an empty stack reads the air item's own name.
    if stack.is_empty() {
        return TextComponent::translatable("block.minecraft.air", vec![]);
    }
    let text = |ty| {
        stack
            .get(ty)
            .and_then(ComponentValue::as_text)
            .and_then(|text| text.component().cloned())
    };
    if let Some(name) = text(ComponentType::CUSTOM_NAME) {
        return name;
    }
    if let Some(ComponentValue::WrittenBook(book)) = stack.get(ComponentType::WRITTEN_BOOK_CONTENT)
        && !book.title.raw.trim().is_empty()
    {
        return TextComponent::text(book.title.raw.clone());
    }
    text(ComponentType::ITEM_NAME).unwrap_or_else(|| TextComponent::text(""))
}

/// `ItemStack.getRarity().color()`: the base rarity, raised one step (to at least rare) for
/// an enchanted stack.
fn rarity_color(stack: &ItemStack) -> NamedColor {
    let base = match stack.get(ComponentType::RARITY) {
        Some(ComponentValue::Enum(index)) => *index,
        _ => 0,
    };
    let enchanted = matches!(
        stack.get(ComponentType::ENCHANTMENTS),
        Some(ComponentValue::Enchantments(e)) if !e.levels.is_empty()
    );
    let rarity = match (enchanted, base) {
        (true, 0 | 1) => 2,
        (true, 2) => 3,
        (_, other) => other,
    };
    match rarity {
        1 => NamedColor::Yellow,
        2 => NamedColor::Aqua,
        3 => NamedColor::LightPurple,
        _ => NamedColor::White,
    }
}

/// What the item parser suggests where it stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StackSuggest {
    Nothing,
    Item,
    StartComponents,
    ComponentAssignmentOrRemoval,
    Component,
    Assignment,
    NextOrEndComponents,
}

/// Vanilla's `ItemParser.State`.
struct StackParser<'r> {
    reader: &'r mut StringReader,
    item: ItemId,
    patch: ComponentPatch,
    suggestions: StackSuggest,
}

impl StackParser<'_> {
    fn parse(&mut self) -> Result<(), CommandSyntaxError> {
        self.suggestions = StackSuggest::Item;
        self.read_item()?;
        self.suggestions = StackSuggest::StartComponents;
        if self.reader.can_read() && self.reader.peek() == START_COMPONENTS {
            self.suggestions = StackSuggest::Nothing;
            self.read_components()?;
        }
        Ok(())
    }

    fn read_item(&mut self) -> Result<(), CommandSyntaxError> {
        let start = self.reader.cursor();
        let id = read_id(self.reader)?;
        if let Some(item) = ItemId::from_name(&id)
            .filter(|item| item.name() == id)
            // The content gate: an item only the other version has is unknown here.
            .filter(|_| plank_data::registry::name_in_version("minecraft:item", &id))
        {
            self.item = item;
            Ok(())
        } else {
            self.reader.set_cursor(start);
            Err(
                command_error("argument.item.id.invalid", vec![text_arg(id)])
                    .with_context(self.reader),
            )
        }
    }

    fn read_components(&mut self) -> Result<(), CommandSyntaxError> {
        self.reader.expect(START_COMPONENTS)?;
        self.suggestions = StackSuggest::ComponentAssignmentOrRemoval;
        let mut named: Vec<ComponentType> = Vec::new();
        while self.reader.can_read() && self.reader.peek() != END_COMPONENTS {
            self.reader.skip_whitespace();
            if self.reader.can_read() && self.reader.peek() == REMOVED {
                self.reader.skip();
                self.suggestions = StackSuggest::Component;
                let dropped = self.read_fresh_type(&mut named)?;
                self.patch.remove(dropped);
                self.suggestions = StackSuggest::Nothing;
            } else {
                let assigned = self.read_fresh_type(&mut named)?;
                self.read_component(assigned)?;
            }
            self.reader.skip_whitespace();
            self.suggestions = StackSuggest::NextOrEndComponents;
            if !self.reader.can_read() || self.reader.peek() != SEPARATOR {
                break;
            }
            self.reader.skip();
            self.reader.skip_whitespace();
            self.suggestions = StackSuggest::ComponentAssignmentOrRemoval;
            // A separator promises another entry.
            if !self.reader.can_read() {
                return Err(expected_component(self.reader));
            }
        }
        self.reader.expect(END_COMPONENTS)?;
        self.suggestions = StackSuggest::Nothing;
        Ok(())
    }

    /// Reads a component type this list has not named yet and records it in `named`.
    fn read_fresh_type(
        &mut self,
        named: &mut Vec<ComponentType>,
    ) -> Result<ComponentType, CommandSyntaxError> {
        let ty = read_component_type(self.reader)?;
        if named.contains(&ty) {
            return Err(repeated(ty));
        }
        named.push(ty);
        Ok(ty)
    }

    /// Reads the `=value` that follows a component's type and sets it in the patch.
    fn read_component(&mut self, ty: ComponentType) -> Result<(), CommandSyntaxError> {
        self.suggestions = StackSuggest::Assignment;
        self.reader.skip_whitespace();
        self.reader.expect(ASSIGNMENT)?;
        self.suggestions = StackSuggest::Nothing;
        self.reader.skip_whitespace();
        let start = self.reader.cursor();
        let tag = read_tag(self.reader)?;
        match ComponentValue::decode(ty, &NbtOps, &tag) {
            Ok(value) => {
                self.patch.set(ty, value);
                Ok(())
            }
            Err(error) => {
                self.reader.set_cursor(start);
                Err(command_error(
                    "arguments.item.component.malformed",
                    vec![text_arg(ty.name()), text_arg(error.message().to_owned())],
                )
                .with_context(self.reader))
            }
        }
    }

    fn suggest(&self, builder: &mut SuggestionsBuilder) {
        let empty = builder.remaining().is_empty();
        match self.suggestions {
            StackSuggest::Nothing => {}
            StackSuggest::Item => suggest_items(builder),
            StackSuggest::StartComponents => {
                if empty {
                    builder.suggest("[");
                }
            }
            StackSuggest::ComponentAssignmentOrRemoval => {
                builder.suggest("!");
                suggest_component_types(builder, "=");
            }
            StackSuggest::Component => suggest_component_types(builder, ""),
            StackSuggest::Assignment => {
                if empty {
                    builder.suggest("=");
                }
            }
            StackSuggest::NextOrEndComponents => {
                if empty {
                    builder.suggest(",");
                    builder.suggest("]");
                }
            }
        }
    }
}

/// `readComponentType`: a non-transient component type, `arguments.item.component.expected`
/// at the end of input, `arguments.item.component.unknown` at the identifier otherwise.
fn read_component_type(reader: &mut StringReader) -> Result<ComponentType, CommandSyntaxError> {
    if !reader.can_read() {
        return Err(expected_component(reader));
    }
    let start = reader.cursor();
    let id = read_id(reader)?;
    match ComponentType::from_name_in_version(&id) {
        Some(ty) if !ty.is_transient() && ty.name() == id => Ok(ty),
        _ => {
            reader.set_cursor(start);
            Err(
                command_error("arguments.item.component.unknown", vec![text_arg(id)])
                    .with_context(reader),
            )
        }
    }
}

fn expected_component(reader: &StringReader) -> CommandSyntaxError {
    command_error("arguments.item.component.expected", Vec::new()).with_context(reader)
}

fn repeated(ty: ComponentType) -> CommandSyntaxError {
    command_error(
        "arguments.item.component.repeated",
        vec![text_arg(ty.name())],
    )
}

/// `TagParser.parseAsArgument`: one SNBT value.
fn read_tag(reader: &mut StringReader) -> Result<Tag, CommandSyntaxError> {
    match plank_nbt::snbt::parse_prefix(reader.units(), reader.cursor()) {
        Ok((tag, end)) => {
            reader.set_cursor(end);
            Ok(tag)
        }
        Err(error) => Err(snbt_error(reader, &error)),
    }
}

fn item_names() -> &'static [&'static str] {
    plank_data::registry::static_registry(ITEM_REGISTRY).map_or(&[], |r| r.entries)
}

fn suggest_items(builder: &mut SuggestionsBuilder) {
    suggest_resources(
        item_names()
            .iter()
            .copied()
            .filter(|name| plank_data::registry::name_in_version("minecraft:item", name)),
        builder,
    );
}

/// `filterResources` over the component types with a codec, each suggested with `suffix`.
fn suggest_component_types(builder: &mut SuggestionsBuilder, suffix: &str) {
    let contents = builder.remaining_lower_case().to_owned();
    for ty in ComponentType::all()
        .filter(|ty| !ty.is_transient())
        .filter(|ty| component_type_in_version(*ty))
    {
        if resource_matches(&contents, ty.name()) {
            builder.suggest(format!("{}{suffix}", ty.name()));
        }
    }
}

/// The content gate of a component type: a type only the other version has is unknown.
fn component_type_in_version(ty: ComponentType) -> bool {
    plank_data::registry::entry_in_version("minecraft:data_component_type", u32::from(ty.raw()))
}

fn resource_matches(contents: &str, id: &str) -> bool {
    if contents.contains(':') {
        return matches_sub_str(contents, id);
    }
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id));
    matches_sub_str(contents, namespace) || matches_sub_str(contents, path)
}

/// `item_stack` (`ItemArgument.item(context)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemArgument;

impl ItemArgument {
    /// The suggestions for `builder` (`ItemParser.fillSuggestions`).
    pub fn suggest(builder: &SuggestionsBuilder) -> Suggestions {
        let mut reader = StringReader::new(builder.input());
        reader.set_cursor(builder.start());
        let mut parser = StackParser {
            reader: &mut reader,
            item: ItemId::AIR,
            patch: ComponentPatch::default(),
            suggestions: StackSuggest::Nothing,
        };
        let _ = parser.parse();
        let mut offset = builder.create_offset(parser.reader.cursor());
        parser.suggest(&mut offset);
        offset.build()
    }
}

impl ArgumentType<CommandSource> for ItemArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let mut parser = StackParser {
            reader,
            item: ItemId::AIR,
            patch: ComponentPatch::default(),
            suggestions: StackSuggest::Nothing,
        };
        match parser.parse() {
            Ok(()) => Ok(ArgumentValue::new(ItemInput {
                item: parser.item,
                patch: parser.patch,
            })),
            Err(error) => {
                reader.set_cursor(start);
                Err(error)
            }
        }
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(Self::suggest(&builder))
    }

    fn examples(&self) -> Vec<String> {
        ["stick", "minecraft:stick", "stick{foo=bar}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:item_stack"))
    }
}

// =============================================================================================
// item_predicate
// =============================================================================================

/// What an item predicate requires of the item itself.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    /// This item.
    Item(ItemId),
    /// Any item of this tag.
    Tag {
        /// The tag name.
        tag: &'static str,
        /// `minecraft:item` ids of the tag.
        ids: &'static [u32],
    },
}

/// One test of an item predicate.
#[derive(Debug, Clone, PartialEq)]
pub enum ItemTest {
    /// Always true (the `count` pseudo component without a value).
    Always,
    /// The stack has the component (including defaults).
    Has(ComponentType),
    /// The stack's component equals the value.
    Equals(ComponentType, ComponentValue),
    /// The count is in range (`count=...`, `count~...`).
    Count(IntBounds),
    /// `damage~{durability, damage}`: a damageable item whose remaining durability and damage
    /// are in range.
    Damage {
        /// Remaining durability range.
        durability: IntBounds,
        /// Damage range.
        damage: IntBounds,
    },
    /// `custom_data~{...}`: the stack's custom data contains this compound.
    CustomData(Compound),
    /// The negation of a test (`!test`).
    Not(Box<ItemTest>),
}

impl ItemTest {
    /// Whether `stack` passes.
    pub fn test(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Always => true,
            Self::Has(ty) => stack.has(*ty),
            Self::Equals(ty, value) => stack.get(*ty) == Some(value),
            Self::Count(bounds) => bounds.matches(stack.count()),
            Self::Damage { durability, damage } => stack.max_damage().is_some_and(|max| {
                let current = stack.damage();
                durability.matches(max - current) && damage.matches(current)
            }),
            Self::CustomData(expected) => {
                let empty = Compound::new();
                let actual = match stack.get(ComponentType::CUSTOM_DATA) {
                    Some(ComponentValue::Nbt(data)) => &data.0,
                    _ => &empty,
                };
                compound_contains(expected, actual)
            }
            Self::Not(test) => !test.test(stack),
        }
    }
}

/// A parsed `item_predicate` argument: the item kind (none for `*`) and the conditions, each a
/// list of alternatives.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemPredicate {
    /// The item or tag; `None` matches any item.
    pub kind: Option<ItemKind>,
    /// Conditions that must all hold; each holds when one of its alternatives does.
    pub conditions: Vec<Vec<ItemTest>>,
}

impl ItemPredicate {
    /// Whether `stack` matches.
    pub fn test(&self, stack: &ItemStack) -> bool {
        let kind = match &self.kind {
            None => true,
            Some(ItemKind::Item(item)) => stack.item() == *item,
            Some(ItemKind::Tag { ids, .. }) => ids.contains(&u32::from(stack.item().raw())),
        };
        kind && self
            .conditions
            .iter()
            .all(|alternatives| alternatives.iter().any(|test| test.test(stack)))
    }
}

/// What an error entry suggests (vanilla's `SuggestionSupplier`/`ResourceSuggestion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    None,
    Literal(&'static str),
    Items,
    ItemTags,
    Components,
    Predicates,
}

/// vanilla's `ErrorCollector.LongestOnly`: entries at the furthest position only.
#[derive(Default)]
struct Errors {
    cursor: Option<usize>,
    entries: Vec<(Expect, CommandSyntaxError)>,
}

impl Errors {
    fn store(&mut self, at: usize, expect: Expect, error: CommandSyntaxError) {
        match self.cursor {
            Some(cursor) if at < cursor => {}
            Some(cursor) if at == cursor => self.entries.push((expect, error)),
            _ => {
                self.cursor = Some(at);
                self.entries.clear();
                self.entries.push((expect, error));
            }
        }
    }
}

/// A component reference in a test (`component_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ComponentRef {
    Count,
    Type(ComponentType),
}

/// A predicate reference in a test (`predicate_type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PredicateRef {
    Count,
    Registered(&'static str),
    Exists(ComponentType),
}

/// The item part of a predicate as the `type` rule matched it (`None` for `*`).
#[derive(Debug, Clone, PartialEq)]
struct TypeMatch(Option<ItemKind>);

/// The form of a test the `test` rule matched.
enum Matched {
    Component(ComponentRef, Option<Tag>),
    Predicate(PredicateRef, Tag),
}

/// The packrat grammar of `ComponentPredicateParser`, hand-written: alternatives restore the
/// cursor, `cut`s stop the enclosing alternative, and rules looked up twice at one position are
/// computed once (vanilla caches them).
struct PredicateParser {
    reader: StringReader,
    errors: Errors,
}

impl PredicateParser {
    fn input_error(&self, error: CommandSyntaxError, at: usize) -> CommandSyntaxError {
        error.with_input(self.reader.string(), at)
    }

    /// `StringReaderTerms.character(c)`.
    fn character(&mut self, c: &'static str) -> bool {
        let before = self.reader.cursor();
        self.reader.skip_whitespace();
        let at = self.reader.cursor();
        let unit = u16::from(c.as_bytes()[0]);
        if self.reader.can_read() && self.reader.peek() == unit {
            self.reader.skip();
            return true;
        }
        let error = self.input_error(built_in::literal_incorrect(c), at);
        self.errors.store(at, Expect::Literal(c), error);
        self.reader.set_cursor(before);
        false
    }

    /// `IdentifierParseRule` (`Identifier.readNonEmpty`).
    fn identifier(&mut self) -> Option<String> {
        self.reader.skip_whitespace();
        let start = self.reader.cursor();
        let units = self.reader.units();
        let mut end = start;
        while end < units.len()
            && matches!(units[end], 0x30..=0x39 | 0x61..=0x7A | 0x5F | 0x3A | 0x2F | 0x2E | 0x2D)
        {
            end += 1;
        }
        if end == start {
            return None;
        }
        if let Ok(id) = read_id(&mut self.reader) {
            Some(id)
        } else {
            self.reader.set_cursor(start);
            None
        }
    }

    /// `ResourceLookupRule`: an identifier validated by `validate` (whose errors get the
    /// position after the identifier).
    fn lookup<T>(
        &mut self,
        expect: Expect,
        validate: impl FnOnce(&str) -> Result<T, CommandSyntaxError>,
    ) -> Option<T> {
        let before = self.reader.cursor();
        self.reader.skip_whitespace();
        let mark = self.reader.cursor();
        let Some(id) = self.identifier() else {
            let error = self.input_error(command_error("argument.id.invalid", Vec::new()), mark);
            self.errors.store(mark, expect, error);
            self.reader.set_cursor(before);
            return None;
        };
        match validate(&id) {
            Ok(value) => Some(value),
            Err(error) => {
                let error = self.input_error(error, self.reader.cursor());
                self.errors.store(mark, expect, error);
                self.reader.set_cursor(before);
                None
            }
        }
    }

    /// `TagParseRule`: one SNBT value.
    fn tag(&mut self) -> Option<Tag> {
        let before = self.reader.cursor();
        self.reader.skip_whitespace();
        let mark = self.reader.cursor();
        match plank_nbt::snbt::parse_prefix(self.reader.units(), mark) {
            Ok((tag, end)) => {
                self.reader.set_cursor(end);
                Some(tag)
            }
            Err(error) => {
                let error = snbt_error(&self.reader, &error);
                self.errors.store(mark, Expect::None, error);
                self.reader.set_cursor(before);
                None
            }
        }
    }

    /// `top`: `type '[' cut conditions? ']'` or `type`.
    fn top(&mut self) -> Option<ItemPredicate> {
        let start = self.reader.cursor();
        let TypeMatch(kind) = self.kind()?;
        let after_kind = self.reader.cursor();
        if self.character("[") {
            // Cut: the bare `type` alternative is not tried any more.
            let mark = self.reader.cursor();
            let conditions = self.conditions().unwrap_or_else(|| {
                self.reader.set_cursor(mark);
                Vec::new()
            });
            if self.character("]") {
                return Some(ItemPredicate { kind, conditions });
            }
            self.reader.set_cursor(start);
            return None;
        }
        self.reader.set_cursor(after_kind);
        Some(ItemPredicate {
            kind,
            conditions: Vec::new(),
        })
    }

    /// `type`: an item, `#` cut a tag, or `*`.
    fn kind(&mut self) -> Option<TypeMatch> {
        let start = self.reader.cursor();
        if let Some(item) = self.lookup(Expect::Items, |id| {
            ItemId::from_name(id)
                .filter(|item| item.name() == id)
                .ok_or_else(|| command_error("argument.item.id.invalid", vec![text_arg(id)]))
        }) {
            return Some(TypeMatch(Some(ItemKind::Item(item))));
        }
        if self.character("#") {
            let tag = self.lookup(Expect::ItemTags, |id| {
                plank_data::tags::registry_tag(ITEM_REGISTRY, id)
                    .ok_or_else(|| command_error("arguments.item.tag.unknown", vec![text_arg(id)]))
            });
            if let Some(tag) = tag {
                return Some(TypeMatch(Some(ItemKind::Tag {
                    tag: tag.name,
                    ids: tag.ids,
                })));
            }
            self.reader.set_cursor(start);
            return None;
        }
        if self.character("*") {
            return Some(TypeMatch(None));
        }
        self.reader.set_cursor(start);
        None
    }

    /// `conditions`: `alternatives (',' conditions)?`.
    fn conditions(&mut self) -> Option<Vec<Vec<ItemTest>>> {
        let first = self.alternatives()?;
        let mut result = vec![first];
        let mark = self.reader.cursor();
        if self.character(",") {
            match self.conditions() {
                Some(rest) => result.extend(rest),
                None => self.reader.set_cursor(mark),
            }
        }
        Some(result)
    }

    /// `alternatives`: `term ('|' alternatives)?`.
    fn alternatives(&mut self) -> Option<Vec<ItemTest>> {
        let first = self.term()?;
        let mut result = vec![first];
        let mark = self.reader.cursor();
        if self.character("|") {
            match self.alternatives() {
                Some(rest) => result.extend(rest),
                None => self.reader.set_cursor(mark),
            }
        }
        Some(result)
    }

    /// `term`: `test` or `'!' test` (negated).
    fn term(&mut self) -> Option<ItemTest> {
        let start = self.reader.cursor();
        if let Some(test) = self.test() {
            return Some(test);
        }
        self.reader.set_cursor(start);
        if self.character("!") {
            if let Some(test) = self.test() {
                return Some(ItemTest::Not(Box::new(test)));
            }
            self.reader.set_cursor(start);
        }
        None
    }

    /// `test`: `component '=' cut tag`, `predicate '~' cut tag` or `component`; the matched
    /// form then builds the test, whose failure is stored at the current position.
    fn test(&mut self) -> Option<ItemTest> {
        let start = self.reader.cursor();
        let component = self.component();
        let after_component = self.reader.cursor();
        let mut matched = None;
        let mut cut = false;
        if let Some(component) = component
            && self.character("=")
        {
            cut = true;
            if let Some(tag) = self.tag() {
                matched = Some(Matched::Component(component, Some(tag)));
            }
        }
        if matched.is_none() && !cut {
            self.reader.set_cursor(start);
            if let Some(predicate) = self.predicate()
                && self.character("~")
            {
                cut = true;
                if let Some(tag) = self.tag() {
                    matched = Some(Matched::Predicate(predicate, tag));
                }
            }
        }
        if matched.is_none() && !cut {
            self.reader.set_cursor(start);
            if let Some(component) = component {
                self.reader.set_cursor(after_component);
                matched = Some(Matched::Component(component, None));
            }
        }
        let Some(matched) = matched else {
            self.reader.set_cursor(start);
            return None;
        };
        let built = match matched {
            Matched::Component(component, value) => component_test(component, value.as_ref()),
            Matched::Predicate(predicate, value) => predicate_test(predicate, &value),
        };
        match built {
            Ok(test) => Some(test),
            Err(error) => {
                let at = self.reader.cursor();
                let error = self.input_error(error, at);
                self.errors.store(at, Expect::None, error);
                self.reader.set_cursor(start);
                None
            }
        }
    }

    /// `component_type`.
    fn component(&mut self) -> Option<ComponentRef> {
        self.lookup(Expect::Components, |id| {
            if id == COUNT {
                return Ok(ComponentRef::Count);
            }
            match ComponentType::from_name_in_version(id) {
                Some(ty) if !ty.is_transient() && ty.name() == id => Ok(ComponentRef::Type(ty)),
                _ => Err(command_error(
                    "arguments.item.component.unknown",
                    vec![text_arg(id)],
                )),
            }
        })
    }

    /// `predicate_type`.
    fn predicate(&mut self) -> Option<PredicateRef> {
        self.lookup(Expect::Predicates, |id| {
            if id == COUNT {
                return Ok(PredicateRef::Count);
            }
            if let Some(name) = plank_data::registry::static_registry(PREDICATE_REGISTRY)
                .and_then(|r| r.entries.iter().find(|e| **e == id))
            {
                return Ok(PredicateRef::Registered(name));
            }
            match ComponentType::from_name_in_version(id) {
                Some(ty) if ty.name() == id => Ok(PredicateRef::Exists(ty)),
                _ => Err(command_error(
                    "arguments.item.predicate.unknown",
                    vec![text_arg(id)],
                )),
            }
        })
    }
}

/// `createComponentTest`: presence without a value, equality with one.
fn component_test(
    component: ComponentRef,
    value: Option<&Tag>,
) -> Result<ItemTest, CommandSyntaxError> {
    match (component, value) {
        (ComponentRef::Count, None) => Ok(ItemTest::Always),
        (ComponentRef::Type(ty), None) => Ok(ItemTest::Has(ty)),
        (ComponentRef::Count, Some(value)) => decode_bounds(value)
            .map(ItemTest::Count)
            .map_err(|message| malformed_component(COUNT, &message)),
        (ComponentRef::Type(ty), Some(value)) => ComponentValue::decode(ty, &NbtOps, value)
            .map(|decoded| ItemTest::Equals(ty, decoded))
            .map_err(|error| malformed_component(ty.name(), error.message())),
    }
}

fn malformed_component(id: &str, message: &str) -> CommandSyntaxError {
    command_error(
        "arguments.item.component.malformed",
        vec![text_arg(id), text_arg(message)],
    )
}

fn malformed_predicate(id: &str, message: &str) -> CommandSyntaxError {
    command_error(
        "arguments.item.predicate.malformed",
        vec![text_arg(id), text_arg(message)],
    )
}

/// `createPredicateTest`.
fn predicate_test(predicate: PredicateRef, value: &Tag) -> Result<ItemTest, CommandSyntaxError> {
    match predicate {
        PredicateRef::Count => decode_bounds(value)
            .map(ItemTest::Count)
            .map_err(|message| malformed_predicate(COUNT, &message)),
        // `Unit.CODEC`: any value.
        PredicateRef::Exists(ty) => Ok(ItemTest::Has(ty)),
        PredicateRef::Registered("minecraft:damage") => {
            let Tag::Compound(fields) = value else {
                return Err(malformed_predicate(
                    "minecraft:damage",
                    "Not a map: expected durability and damage ranges",
                ));
            };
            let field = |name: &str| {
                fields
                    .get(name)
                    .map_or(Ok(IntBounds::default()), decode_bounds)
                    .map_err(|message| {
                        malformed_predicate("minecraft:damage", &format!("{name}: {message}"))
                    })
            };
            Ok(ItemTest::Damage {
                durability: field("durability")?,
                damage: field("damage")?,
            })
        }
        PredicateRef::Registered("minecraft:custom_data") => decode_compound(&NbtOps, value)
            .map(ItemTest::CustomData)
            .map_err(|error| malformed_predicate("minecraft:custom_data", error.message())),
        PredicateRef::Registered(name) => Err(malformed_predicate(
            name,
            "This item sub-predicate is not supported by Plank yet",
        )),
    }
}

/// What an item sub-predicate of a stored item predicate is (`DataComponentPredicate.CODEC`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::game) enum ItemSubPredicate {
    /// Its codec reads it.
    Readable,
    /// No codec reads it.
    Unreadable,
    /// Its type exists, but Plank does not model it yet.
    NotModelled,
}

/// Judges the sub-predicate `name` with the data `value`.
pub(in crate::game) fn item_sub_predicate(name: &str, value: &Tag) -> ItemSubPredicate {
    let known = plank_data::registry::static_registry(PREDICATE_REGISTRY)
        .and_then(|r| r.entries.iter().find(|entry| **entry == name));
    match known {
        Some(known @ (&"minecraft:damage" | &"minecraft:custom_data")) => {
            match predicate_test(PredicateRef::Registered(known), value) {
                Ok(_) => ItemSubPredicate::Readable,
                Err(_) => ItemSubPredicate::Unreadable,
            }
        }
        Some(_) => ItemSubPredicate::NotModelled,
        // The type of a component stands for its presence.
        None if ComponentType::from_name_in_version(name).is_some_and(|ty| ty.name() == name) => {
            ItemSubPredicate::NotModelled
        }
        None => ItemSubPredicate::Unreadable,
    }
}

/// Whether `tag` is a range of whole numbers (`MinMaxBounds.Ints.CODEC`).
pub(in crate::game) fn is_int_range(tag: &Tag) -> bool {
    decode_bounds(tag).is_ok()
}

/// `MinMaxBounds.Ints.CODEC`: a number, or a map with optional `min` and `max`.
fn decode_bounds(tag: &Tag) -> Result<IntBounds, String> {
    if let Some(value) = tag_int(tag) {
        return Ok(IntBounds {
            min: Some(value),
            max: Some(value),
        });
    }
    let Tag::Compound(fields) = tag else {
        return Err(format!("Not a number or a range: {}", tag_kind(tag)));
    };
    let bound = |name: &str| match fields.get(name) {
        None => Ok(None),
        Some(value) => tag_int(value)
            .map(Some)
            .ok_or_else(|| format!("{name}: not a number")),
    };
    let bounds = IntBounds {
        min: bound("min")?,
        max: bound("max")?,
    };
    if let (Some(min), Some(max)) = (bounds.min, bounds.max)
        && min > max
    {
        return Err("Swapped min and max".to_owned());
    }
    Ok(bounds)
}

/// A numeric tag as Java's `Number.intValue()`.
fn tag_int(tag: &Tag) -> Option<i32> {
    // Narrowing like Java's `intValue` (wrapping for longs, saturating for decimals).
    #[allow(clippy::cast_possible_truncation)]
    Some(match tag {
        Tag::Byte(v) => i32::from(*v),
        Tag::Short(v) => i32::from(*v),
        Tag::Int(v) => *v,
        Tag::Long(v) => *v as i32,
        Tag::Float(v) => *v as i32,
        Tag::Double(v) => *v as i32,
        _ => return None,
    })
}

fn tag_kind(tag: &Tag) -> &'static str {
    match tag {
        Tag::String(_) => "a string",
        Tag::List(_) => "a list",
        Tag::Compound(_) => "a map",
        _ => "an array",
    }
}

/// `item_predicate` (`ItemPredicateArgument.itemPredicate(context)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemPredicateArgument;

impl ItemPredicateArgument {
    fn run(reader: &StringReader) -> (PredicateParser, Option<ItemPredicate>) {
        let mut parser = PredicateParser {
            reader: reader.clone(),
            errors: Errors::default(),
        };
        let result = parser.top();
        (parser, result)
    }

    /// The suggestions for `builder` (`Grammar.parseForSuggestions`): what the furthest
    /// errors expected, at their position.
    pub fn suggest(builder: &SuggestionsBuilder) -> Suggestions {
        let mut reader = StringReader::new(builder.input());
        reader.set_cursor(builder.start());
        let (parser, _) = Self::run(&reader);
        let Some(cursor) = parser.errors.cursor else {
            return Suggestions::empty();
        };
        let mut offset = builder.create_offset(cursor);
        for (expect, _) in &parser.errors.entries {
            match expect {
                Expect::None => {}
                Expect::Literal(text) => suggest_strings([*text], &mut offset),
                Expect::Items => suggest_resources(item_names().iter().copied(), &mut offset),
                Expect::ItemTags => suggest_resources(tag_names(ITEM_REGISTRY), &mut offset),
                Expect::Components => suggest_resources(
                    std::iter::once(COUNT).chain(
                        ComponentType::all()
                            .filter(|ty| !ty.is_transient())
                            .map(ComponentType::name),
                    ),
                    &mut offset,
                ),
                Expect::Predicates => suggest_resources(
                    std::iter::once(COUNT).chain(
                        plank_data::registry::static_registry(PREDICATE_REGISTRY)
                            .map_or(&[][..], |r| r.entries)
                            .iter()
                            .copied(),
                    ),
                    &mut offset,
                ),
            }
        }
        offset.build()
    }
}

impl ArgumentType<CommandSource> for ItemPredicateArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let (parser, result) = Self::run(reader);
        if let Some(predicate) = result {
            reader.set_cursor(parser.reader.cursor());
            return Ok(ArgumentValue::new(predicate));
        }
        let error = parser.errors.entries.into_iter().next().map_or_else(
            || {
                command_error("argument.id.invalid", Vec::new())
                    .with_input(Arc::<str>::from(reader.string()), reader.cursor())
            },
            |(_, error)| error,
        );
        Err(error)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        Ok(Self::suggest(&builder))
    }

    fn examples(&self) -> Vec<String> {
        ["stick", "minecraft:stick", "#stick", "#stick{foo:'bar'}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:item_predicate"))
    }
}

#[cfg(test)]
mod tests {
    use plank_brigadier::SuggestionsBuilder;
    use plank_types::text::Content;

    use super::super::test_support::{failure, value};
    use super::*;

    fn input(text: &str) -> ItemInput {
        value::<ItemInput, _>(&ItemArgument, text)
    }

    fn predicate(text: &str) -> ItemPredicate {
        value::<ItemPredicate, _>(&ItemPredicateArgument, text)
    }

    fn item(name: &str) -> ItemId {
        ItemId::from_name(name).unwrap()
    }

    fn stack(text: &str, count: i32) -> ItemStack {
        input(text).create_stack(count).unwrap()
    }

    fn texts(suggestions: &Suggestions, input: &str) -> Vec<String> {
        suggestions.list().iter().map(|s| s.apply(input)).collect()
    }

    fn check<A: ArgumentType<CommandSource>>(
        argument: &A,
        text: &str,
        key: &str,
        args: &[&str],
        cursor: Option<usize>,
    ) {
        let (k, a, c) = failure(argument, text);
        assert_eq!((k.as_str(), c), (key, cursor), "{text}: {a:?}");
        if !args.is_empty() {
            assert_eq!(a, args, "{text}");
        }
    }

    #[test]
    fn parses_items_and_components() {
        let stick = input("stick");
        assert_eq!(stick.item, item("minecraft:stick"));
        assert!(stick.patch.is_empty());
        let named = input("minecraft:stick[custom_name='Blade', damage = 3 ]");
        assert_eq!(named.patch.len(), 2);
        let apple = input("apple[!food]");
        assert_eq!(apple.patch.removed().count(), 1);
        let built = apple.create_stack(1).unwrap();
        assert!(!built.has(ComponentType::FOOD));
        assert!(input("stick[]").patch.is_empty());
    }

    #[test]
    fn stack_errors() {
        check(
            &ItemArgument,
            "nope",
            "argument.item.id.invalid",
            &["minecraft:nope"],
            Some(0),
        );
        check(
            &ItemArgument,
            "stick[foo=1]",
            "arguments.item.component.unknown",
            &["minecraft:foo"],
            Some(6),
        );
        check(
            &ItemArgument,
            "stick[creative_slot_lock={}]",
            "arguments.item.component.unknown",
            &["minecraft:creative_slot_lock"],
            Some(6),
        );
        check(
            &ItemArgument,
            "stick[damage=1,damage=2]",
            "arguments.item.component.repeated",
            &["minecraft:damage"],
            None,
        );
        check(
            &ItemArgument,
            "stick[damage='x']",
            "arguments.item.component.malformed",
            &[],
            Some(13),
        );
        check(
            &ItemArgument,
            "stick[damage=1,",
            "arguments.item.component.expected",
            &[],
            Some(15),
        );
        check(
            &ItemArgument,
            "stick[damage",
            "parsing.expected",
            &["="],
            Some(12),
        );
        check(
            &ItemArgument,
            "stick[damage=1",
            "parsing.expected",
            &["]"],
            Some(14),
        );
    }

    #[test]
    fn a_nested_item_name_only_in_26_4_is_malformed_in_26_3() {
        // 26.3's item codec has no minecraft:ice_ball: the component fails like any
        // unknown name.
        check(
            &ItemArgument,
            "stick[container=[{slot:0,item:{id:'minecraft:ice_ball',count:1}}]]",
            "arguments.item.component.malformed",
            &[],
            Some(16),
        );
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let input = input("stick[container=[{slot:0,item:{id:'minecraft:ice_ball',count:1}}]]");
            assert_eq!(input.patch.len(), 1);
        });
    }

    #[test]
    fn creating_stacks_checks_size_and_validity() {
        let error = input("stick").create_stack(65).unwrap_err();
        assert_eq!(
            error.error_type().translation_key(),
            "arguments.item.overstacked"
        );
        let args: Vec<String> = error.args().iter().map(ToString::to_string).collect();
        assert_eq!(args, ["minecraft:stick", "64"]);
        let error = input("diamond_sword[max_stack_size=64]")
            .create_stack(1)
            .unwrap_err();
        assert_eq!(
            error.error_type().translation_key(),
            "arguments.item.malformed"
        );
        assert_eq!(stack("stick", 64).count(), 64);
    }

    #[test]
    fn display_names_follow_vanilla() {
        let plain = display_name(&stack("stick", 1));
        let Content::Translatable { key, args, .. } = &plain.content else {
            panic!("{plain:?}");
        };
        assert_eq!(key, "chat.square_brackets");
        assert_eq!(args.len(), 1);
        assert_eq!(plain.style.color, Some(TextColor::Named(NamedColor::White)));
        assert!(matches!(
            plain.style.hover_event,
            Some(HoverEvent::ShowItem {
                count: 1,
                components: None,
                ..
            })
        ));
        let named = display_name(&stack("stick[custom_name='Blade']", 1));
        let Content::Translatable { args, .. } = &named.content else {
            panic!("{named:?}");
        };
        let inner = args[0].as_component().unwrap();
        assert_eq!(inner.style.italic, Some(true));
        assert_eq!(inner.extra[0], TextComponent::text("Blade"));
        assert!(matches!(
            named.style.hover_event,
            Some(HoverEvent::ShowItem {
                components: Some(_),
                ..
            })
        ));
        let enchanted = display_name(&stack("stick[enchantments={sharpness:1}]", 1));
        assert_eq!(
            enchanted.style.color,
            Some(TextColor::Named(NamedColor::Aqua))
        );
        let epic = display_name(&stack("stick[rarity=epic]", 1));
        assert_eq!(
            epic.style.color,
            Some(TextColor::Named(NamedColor::LightPurple))
        );
        let hover = hover_name(&stack("stick", 1));
        assert!(matches!(hover.content, Content::Translatable { .. }));
    }

    /// An empty stack is named as the air item, in plain brackets without a hover.
    #[test]
    fn an_empty_stack_is_named_air() {
        let shown = display_name(&ItemStack::EMPTY);
        assert!(shown.style.color.is_none() && shown.style.hover_event.is_none());
        let Content::Translatable { args, .. } = &shown.content else {
            panic!("{shown:?}");
        };
        let inner = args[0].as_component().unwrap();
        assert_eq!(
            inner.extra[0],
            TextComponent::translatable("block.minecraft.air", vec![])
        );
    }

    #[test]
    fn stack_suggestions() {
        let suggest = |text: &str| {
            texts(
                &ItemArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        assert!(suggest("sti").contains(&"minecraft:stick".to_owned()));
        assert_eq!(suggest("stick"), ["stick["]);
        let components = suggest("stick[");
        assert!(components.contains(&"stick[!".to_owned()));
        assert!(components.contains(&"stick[minecraft:damage=".to_owned()));
        assert!(!components.iter().any(|c| c.contains("creative_slot_lock")));
        assert!(suggest("stick[!dam").contains(&"stick[!minecraft:damage".to_owned()));
        assert_eq!(suggest("stick[damage"), ["stick[damage="]);
        let next = suggest("stick[damage=1");
        assert!(next.contains(&"stick[damage=1,".to_owned()));
        assert!(next.contains(&"stick[damage=1]".to_owned()));
    }

    #[test]
    fn predicate_accepts_namespaced_ids() {
        assert!(predicate("minecraft:stick").test(&stack("stick", 1)));
        assert!(predicate("#minecraft:logs").test(&stack("oak_log", 1)));
    }

    #[test]
    fn predicates_match_items_tags_and_components() {
        let stick = stack("stick", 5);
        let apple = stack("apple", 1);
        assert!(predicate("stick").test(&stick));
        assert!(!predicate("stick").test(&apple));
        assert!(predicate("*").test(&apple));
        assert!(predicate("#logs").test(&stack("oak_log", 1)));
        assert!(!predicate("#logs").test(&stick));
        assert!(predicate("*[count=5]").test(&stick));
        assert!(!predicate("*[count=4]").test(&stick));
        assert!(predicate("*[count={min:2}]").test(&stick));
        assert!(predicate("*[count~{max:5}]").test(&stick));
        assert!(predicate("*[count]").test(&stick));
        let damaged = stack("diamond_sword[damage=3]", 1);
        assert!(predicate("diamond_sword[damage=3]").test(&damaged));
        assert!(!predicate("diamond_sword[damage=4]").test(&damaged));
        assert!(predicate("*[damage~{damage:{min:1}}]").test(&damaged));
        assert!(!predicate("*[damage~{damage:{min:1}}]").test(&stick));
        assert!(predicate("*[damage~{durability:1558}]").test(&damaged));
        assert!(predicate("*[max_damage]").test(&damaged));
        assert!(!predicate("*[!max_damage]").test(&damaged));
        assert!(predicate("*[unbreakable|max_damage]").test(&damaged));
        assert!(!predicate("*[unbreakable,max_damage]").test(&damaged));
        assert!(predicate("*[unbreakable~{}|food]").test(&apple));
        let tagged = stack("stick[custom_data={a:1b,b:[1,2]}]", 1);
        assert!(predicate("*[custom_data~{a:1b}]").test(&tagged));
        assert!(predicate("*[custom_data~{b:[2]}]").test(&tagged));
        assert!(!predicate("*[custom_data~{a:2b}]").test(&tagged));
        assert!(!predicate("*[custom_data~{a:1b}]").test(&stick));
        assert!(predicate("stick []").test(&stick));
        assert!(predicate("stick[ count = 5 ]").test(&stick));
    }

    #[test]
    fn predicate_errors_follow_the_grammar() {
        let argument = ItemPredicateArgument;
        check(
            &argument,
            "nope",
            "argument.item.id.invalid",
            &["minecraft:nope"],
            Some(4),
        );
        check(
            &argument,
            "#nope",
            "arguments.item.tag.unknown",
            &["minecraft:nope"],
            Some(5),
        );
        check(
            &argument,
            "stick[foo]",
            "arguments.item.component.unknown",
            &["minecraft:foo"],
            Some(9),
        );
        check(
            &argument,
            "stick[damage=x]",
            "arguments.item.component.malformed",
            &[],
            Some(14),
        );
        check(
            &argument,
            "stick[damage=1",
            "argument.literal.incorrect",
            &["|"],
            Some(14),
        );
        check(
            &argument,
            // The component lookup fails first at the same position.
            "stick[foo~{}]",
            "arguments.item.component.unknown",
            &["minecraft:foo"],
            Some(9),
        );
        check(
            &argument,
            "stick[trim~{}]",
            "arguments.item.predicate.malformed",
            &[],
            Some(13),
        );
        check(&argument, "", "argument.id.invalid", &[], Some(0));
    }

    #[test]
    fn predicate_suggestions() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let suggest = |text: &str| {
            texts(
                &ItemPredicateArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        assert!(suggest("sti").contains(&"minecraft:stick".to_owned()));
        assert!(suggest("#lo").contains(&"#minecraft:logs".to_owned()));
        let tests = suggest("stick[");
        for expected in ["stick[!", "stick[minecraft:count", "stick[minecraft:damage"] {
            assert!(
                tests.contains(&expected.to_owned()),
                "{expected} in {tests:?}"
            );
        }
        assert!(suggest("stick").contains(&"stick[".to_owned()));
    }

    #[test]
    fn wire_names() {
        assert_eq!(
            ArgumentType::<CommandSource>::wire(&ItemArgument).map(|w| w.parser),
            Some("minecraft:item_stack".into())
        );
        assert_eq!(
            ArgumentType::<CommandSource>::wire(&ItemPredicateArgument).map(|w| w.parser),
            Some("minecraft:item_predicate".into())
        );
    }

    #[test]
    fn a_named_component_is_refused_before_it_is_handled() {
        for text in [
            "apple[!food,!food]",
            "apple[!food,food={}]",
            "stick[damage=1,!damage]",
            "stick[damage=1,damage",
        ] {
            let (key, _, _) = failure(&ItemArgument, text);
            assert_eq!(key, "arguments.item.component.repeated", "{text}");
        }
        let suggest = |text: &str| {
            texts(
                &ItemArgument::suggest(&SuggestionsBuilder::new(text, 0)),
                text,
            )
        };
        assert!(suggest("apple[!food").contains(&"apple[!food]".to_owned()));
        assert!(suggest("stick[damage=1,").contains(&"stick[damage=1,!".to_owned()));
        assert!(suggest("stick[damage=").is_empty());
    }
}
