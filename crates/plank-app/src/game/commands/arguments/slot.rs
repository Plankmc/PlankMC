//! Slot sources, loot modifiers and loot predicates for `/item` and `/execute`:
//! `slot_source` (vanilla's `SlotSourceArgument`), `loot_modifier`
//! (`ResourceOrIdArgument.lootModifier`) and `loot_predicate`
//! (`ResourceOrIdArgument.lootPredicate`).
//!
//! A `slot_source` is a slot range name (`container.3`, `weapon.mainhand`, `hotbar.*`, ...)
//! from vanilla's global [`slot_range`] table, or a `minecraft:slot_source` registry id.
//! Plank has no slot source registry data, so an id never resolves
//! (`argument.resource_or_id.no_such_element`), and an inline slot source (an SNBT group) is
//! refused with `argument.resource_or_id.failed_to_parse`; plain ranges cover every use.
//!
//! A `loot_modifier` is a `minecraft:item_modifier` registry id or an inline SNBT compound.
//! Plank has no item modifier registry data either, so ids never resolve; an inline compound
//! is kept as NBT and decoded by the loot engine when the command runs.
//!
//! A `loot_predicate` is a `minecraft:predicate` registry id or an inline SNBT condition.
//! Plank has no predicate registry data either, so ids never resolve; an inline condition is
//! decoded by the loot engine's condition decoder at parse time and evaluated by the command.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandContext, CommandSyntaxError, MessageArg,
    StringReader, Suggestions, SuggestionsBuilder,
};
use plank_game::loot::table::LootTable;
use plank_game::loot::validate::ParamSet;
use plank_nbt::Tag;
use plank_types::Identifier;
use serde_json::Value;

use super::resource::read_identifier;
use super::suggest::suggest_strings;
use super::{command_error, context_key_set, text_arg};
use crate::game::commands::CommandSource;

/// The single-slot and range names of vanilla's `SlotRanges`, without the entries added per
/// range size (`container.0` ... `container.54`, `container.*`, ...).
const SINGLE_NAMES: [(&str, &[i32]); 14] = [
    ("contents", &[0]),
    ("weapon", &[98]),
    ("weapon.mainhand", &[98]),
    ("weapon.offhand", &[99]),
    ("weapon.*", &[98, 99]),
    ("armor.head", &[103]),
    ("armor.chest", &[102]),
    ("armor.legs", &[101]),
    ("armor.feet", &[100]),
    ("armor.body", &[105]),
    ("armor.*", &[103, 102, 101, 100, 105]),
    ("saddle", &[106]),
    ("horse.chest", &[499]),
    ("player.cursor", &[499]),
];

/// The numbered range prefixes of `SlotRanges`: `(prefix, first slot, size)`.
const NUMBERED: [(&str, i32, i32); 6] = [
    ("container.", 0, 54),
    ("hotbar.", 0, 9),
    ("inventory.", 9, 27),
    ("enderchest.", 200, 27),
    ("mob.inventory.", 300, 8),
    ("horse.", 500, 15),
];

/// `player.crafting.` (the 2x2 grid of window 0): first slot 500, four slots.
const CRAFTING: (&str, i32, i32) = ("player.crafting.", 500, 4);

/// Every slot range name vanilla's `SlotRanges` knows, in its order (for suggestions).
pub fn slot_range_names() -> Vec<String> {
    let mut names = vec!["contents".to_owned()];
    for (prefix, _, size) in NUMBERED {
        for index in 0..size {
            names.push(format!("{prefix}{index}"));
        }
        names.push(format!("{prefix}*"));
    }
    for (name, _) in SINGLE_NAMES.iter().skip(1) {
        names.push((*name).to_owned());
    }
    for index in 0..CRAFTING.2 {
        names.push(format!("{}{index}", CRAFTING.0));
    }
    names.push(format!("{}*", CRAFTING.0));
    names
}

/// The slot ids of a range name (`SlotRanges.nameToIds`), or `None` for an unknown name.
pub fn slot_range(name: &str) -> Option<Vec<i32>> {
    if name == "contents" {
        return Some(vec![0]);
    }
    if let Some((_, slots)) = SINGLE_NAMES.iter().find(|(known, _)| *known == name) {
        return Some(slots.to_vec());
    }
    for (prefix, offset, size) in NUMBERED.into_iter().chain([CRAFTING]) {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        if rest == "*" {
            return Some((0..size).map(|index| offset + index).collect());
        }
        // The table holds each index as written: `05` or `+5` name no range.
        let index = (0..size).find(|index| index.to_string() == rest)?;
        return Some(vec![offset + index]);
    }
    None
}

/// `SlotRanges.tryRead`: a range name is everything up to the next space, `*` included.
fn read_range_name(reader: &mut StringReader) -> String {
    let start = reader.cursor();
    while reader.can_read() && reader.peek() != u16::from(b' ') {
        reader.skip();
    }
    reader.substring(start, reader.cursor())
}

/// A parsed `slot_source`: the range's name (for the error messages) and its slot ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotSourceValue {
    /// The range name as written (or the registry id).
    pub name: String,
    /// The slot ids of the range.
    pub slots: Vec<i32>,
}

/// `slot_source` (`SlotSourceArgument`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotSourceArgument;

impl ArgumentType<CommandSource> for SlotSourceArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let start = reader.cursor();
        let token = read_range_name(reader);
        if let Some(slots) = slot_range(&token) {
            return Ok(ArgumentValue::new(SlotSourceValue { name: token, slots }));
        }
        reader.set_cursor(start);
        if reader.peek() == u16::from(b'{') {
            // An inline group/typed slot source: no slot source types are modelled.
            return Err(command_error(
                "argument.resource_or_id.failed_to_parse",
                vec![text_arg(
                    "inline slot sources are not supported (use a slot range name)".to_owned(),
                )],
            )
            .with_context(reader));
        }
        if reader.can_read() && reader.peek() == u16::from(b'*') {
            return Err(
                command_error("snbt.parser.expected_unquoted_string", vec![]).with_context(reader),
            );
        }
        let id = read_identifier(reader)?;
        // No `minecraft:slot_source` registry data exists, so no id resolves.
        Err(command_error(
            "argument.resource_or_id.no_such_element",
            vec![
                text_arg(id.to_string()),
                text_arg("minecraft:slot_source".to_owned()),
            ],
        )
        .with_context(reader))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(slot_range_names(), &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["container.0", "weapon.mainhand", "hotbar.*"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:slot_source",
            context_key_set("minecraft:command_slot_source"),
        ))
    }
}

/// A parsed `loot_modifier`: a registry id or an inline SNBT value.
#[derive(Debug, Clone, PartialEq)]
pub enum LootModifierValue {
    /// A `minecraft:item_modifier` registry id.
    Reference(Identifier),
    /// An inline value (normally a compound), decoded when the command runs.
    Inline(Tag),
}

impl LootModifierValue {
    /// The inline value as JSON for the loot engine (byte tags become numbers; the decoder
    /// reads a number where it wants a boolean too).
    pub fn inline_json(&self) -> Option<Value> {
        match self {
            Self::Reference(_) => None,
            Self::Inline(tag) => Some(tag_to_json(tag)),
        }
    }

    /// The registry id of a reference.
    pub fn reference(&self) -> Option<&Identifier> {
        match self {
            Self::Reference(id) => Some(id),
            Self::Inline(_) => None,
        }
    }
}

/// Reads one SNBT value as an argument, reporting its errors like the tag parser does.
fn read_inline_tag(reader: &mut StringReader) -> Result<Tag, CommandSyntaxError> {
    match plank_nbt::snbt::parse_prefix(reader.units(), reader.cursor()) {
        Ok((tag, end)) => {
            reader.set_cursor(end);
            Ok(tag)
        }
        Err(error) => {
            use plank_nbt::snbt::SnbtErrorKind;
            let base = match &error.kind {
                SnbtErrorKind::LiteralIncorrect(expected) => {
                    plank_brigadier::built_in::literal_incorrect(expected)
                }
                kind => command_error(
                    kind.translation_key(),
                    kind.args()
                        .into_iter()
                        .map(MessageArg::Text)
                        .collect::<Vec<_>>(),
                ),
            };
            Err(base.with_input(reader.string(), error.cursor))
        }
    }
}

/// Vanilla's codec error text for an inline loot function (`LootItemFunctions.DIRECT_CODEC`):
/// an unknown `type` id is reported by the dispatch codec's two attempts, the second of which
/// nests the inline codec's own two attempts.
fn function_parse_error(value: &LootModifierValue, error: &str) -> String {
    let LootModifierValue::Inline(tag) = value else {
        return error.to_owned();
    };
    let Tag::Compound(compound) = tag else {
        return error.to_owned();
    };
    let Some(id) = compound.string("type") else {
        return error.to_owned();
    };
    let registry = "minecraft:loot_function_type";
    let snbt = plank_items::components::predicate::to_snbt(tag);
    format!(
        "Failed to parse either. First: Unknown registry key in ResourceKey[minecraft:root / {registry}]: {id}; Second: Failed to parse either. First: Not a string; Second: Failed to parse either. First: Not a list: {snbt}; Second: Unknown registry key in ResourceKey[minecraft:root / {registry}]: {id}"
    )
}

/// An NBT value as the JSON the loot engine's decoder reads (the inverse of
/// `plank_nbt::json::from_json` for the shapes item modifiers use).
fn tag_to_json(tag: &Tag) -> Value {
    match tag {
        Tag::Byte(value) => (*value).into(),
        Tag::Short(value) => (*value).into(),
        Tag::Int(value) => (*value).into(),
        Tag::Long(value) => (*value).into(),
        Tag::Float(value) => number(f64::from(*value)),
        Tag::Double(value) => number(*value),
        Tag::ByteArray(values) => {
            Value::Array(values.iter().map(|value| (*value).into()).collect())
        }
        Tag::String(value) => Value::String(value.clone()),
        Tag::List(items) => Value::Array(items.iter().map(tag_to_json).collect()),
        Tag::Compound(compound) => Value::Object(
            compound
                .iter()
                .map(|(key, value)| (key.to_owned(), tag_to_json(value)))
                .collect(),
        ),
        Tag::IntArray(values) => Value::Array(values.iter().map(|value| (*value).into()).collect()),
        Tag::LongArray(values) => {
            Value::Array(values.iter().map(|value| (*value).into()).collect())
        }
    }
}

fn number(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

/// `loot_modifier` (`ResourceOrIdArgument.lootModifier`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LootModifierArgument;

impl ArgumentType<CommandSource> for LootModifierArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if reader.can_read() && reader.peek() == u16::from(b'{') {
            let tag = read_inline_tag(reader)?;
            let value = LootModifierValue::Inline(tag);
            if let Some(json) = value.inline_json()
                && let Err(error) = plank_game::loot::table::decode_function(&json)
            {
                let text = function_parse_error(&value, &error);
                return Err(command_error(
                    "argument.resource_or_id.failed_to_parse",
                    vec![text_arg(text)],
                )
                .with_input(reader.string(), reader.cursor()));
            }
            return Ok(ArgumentValue::new(value));
        }
        let id = read_identifier(reader)?;
        // No `minecraft:item_modifier` registry data exists, so no id resolves.
        Err(command_error(
            "argument.resource_or_id.no_such_element",
            vec![
                text_arg(id.to_string()),
                text_arg("minecraft:item_modifier".to_owned()),
            ],
        )
        .with_context(reader))
    }

    fn examples(&self) -> Vec<String> {
        [
            "{type:\"minecraft:set_count\",count:5}",
            "minecraft:set_count",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:loot_modifier",
            context_key_set("minecraft:command_modifier"),
        ))
    }
}

/// A parsed `loot_predicate`: an inline loot condition, or a built-in predicate by id.
#[derive(Debug, Clone, PartialEq)]
pub struct LootPredicateValue {
    /// The decoded condition.
    pub condition: plank_game::loot::table::Condition,
}

/// `loot_predicate` (`ResourceOrIdArgument.lootPredicate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LootPredicateArgument;

impl ArgumentType<CommandSource> for LootPredicateArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if reader.can_read() && reader.peek() == u16::from(b'{') {
            let tag = read_inline_tag(reader)?;
            let json = tag_to_json(&tag);
            let condition = plank_game::loot::table::decode_condition(&json).map_err(|error| {
                command_error(
                    "argument.resource_or_id.failed_to_parse",
                    vec![text_arg(error)],
                )
                .with_context(reader)
            })?;
            return Ok(ArgumentValue::new(LootPredicateValue { condition }));
        }
        let id = read_identifier(reader)?;
        let by_id = serde_json::Value::String(id.to_string());
        if let Ok(condition) = plank_game::loot::table::decode_condition(&by_id) {
            return Ok(ArgumentValue::new(LootPredicateValue { condition }));
        }
        Err(command_error(
            "argument.resource_or_id.no_such_element",
            vec![
                text_arg(id.to_string()),
                text_arg("minecraft:predicate".to_owned()),
            ],
        )
        .with_context(reader))
    }

    fn examples(&self) -> Vec<String> {
        ["{condition:\"minecraft:random_chance\",chance:0.5}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:loot_predicate",
            context_key_set("minecraft:command_predicate"),
        ))
    }
}

/// A parsed `loot_table`: a loaded table by id, or an inline table (decoded).
#[derive(Debug, Clone, PartialEq)]
pub struct LootTableValue {
    /// The decoded table.
    pub table: plank_game::loot::table::LootTable,
    /// The registry id, `None` for an inline table.
    pub id: Option<String>,
}

/// `loot_table` (`ResourceOrIdArgument.lootTable` in 26.3, the fishing and chest variants of
/// `LootTableArgument` in 26.4): an id that must exist in the loot table registry
/// (`argument.resource_or_id.no_such_element` otherwise) or an inline SNBT table
/// (`argument.resource_or_id.failed_to_parse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LootTableArgument {
    key_set: &'static str,
}

impl LootTableArgument {
    /// 26.4's `validateStandAlone`: the table reads only what the source offers.
    fn check_params(self, table: &LootTable) -> Result<(), CommandSyntaxError> {
        // Tab completion parses with the lazy validator: nothing is checked, so the
        // arguments after the table are still suggested.
        if plank_data::game_data::current() != plank_data::GameVersion::V26_4
            || crate::game::commands::builtin::admin_common::suggesting()
        {
            return Ok(());
        }
        let set = if self.key_set == "minecraft:fishing" {
            ParamSet::Fishing
        } else {
            ParamSet::Chest
        };
        if plank_game::loot::validate::fits(table, set) {
            Ok(())
        } else {
            Err(command_error("argument.resource.validation_failed", vec![]))
        }
    }

    /// The `fish` source's argument: the fishing param set.
    pub fn fishing() -> Self {
        Self {
            key_set: "minecraft:fishing",
        }
    }

    /// The `loot` source's argument: the chest param set.
    pub fn chest() -> Self {
        Self {
            key_set: "minecraft:chest",
        }
    }
}

impl ArgumentType<CommandSource> for LootTableArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        if reader.can_read() && reader.peek() == u16::from(b'{') {
            let tag = read_inline_tag(reader)?;
            let json = tag_to_json(&tag);
            let table = plank_game::loot::table::decode_inline_table(&json).map_err(|error| {
                command_error(
                    "argument.resource_or_id.failed_to_parse",
                    vec![text_arg(error)],
                )
                .with_context(reader)
            })?;
            self.check_params(&table)?;
            return Ok(ArgumentValue::new(LootTableValue { table, id: None }));
        }
        let id = read_identifier(reader)?;
        let Some(table) = plank_game::loot::table_by_id(id.as_str()) else {
            return Err(command_error(
                "argument.resource_or_id.no_such_element",
                vec![
                    text_arg(id.to_string()),
                    text_arg("minecraft:loot_table".to_owned()),
                ],
            )
            .with_context(reader));
        };
        self.check_params(table)?;
        Ok(ArgumentValue::new(LootTableValue {
            table: table.clone(),
            id: Some(id.to_string()),
        }))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(plank_game::loot::table_ids(), &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        [
            "minecraft:gameplay/fishing",
            "minecraft:chests/simple_dungeon",
        ]
        .map(String::from)
        .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::with_properties(
            "minecraft:loot_table",
            context_key_set(self.key_set),
        ))
    }
}

/// The names of vanilla's single-slot ranges (`SlotRanges.singleSlotNames`), for suggestions.
pub fn single_slot_names() -> Vec<String> {
    slot_range_names()
        .into_iter()
        .filter(|name| slot_range(name).is_some_and(|slots| slots.len() == 1))
        .collect()
}

/// `slot` (`SlotArgument`): one of the single-slot range names, as its slot id
/// (`slot.unknown` for a name no range has, `slot.only_single_allowed` for a range).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotArgument;

impl ArgumentType<CommandSource> for SlotArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        let name = read_range_name(reader);
        let Some(slots) = slot_range(&name) else {
            return Err(
                command_error("slot.unknown", vec![text_arg(name.clone())]).with_context(reader)
            );
        };
        if slots.len() != 1 {
            return Err(
                command_error("slot.only_single_allowed", vec![text_arg(name.clone())])
                    .with_context(reader),
            );
        }
        Ok(ArgumentValue::new(slots[0]))
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext<CommandSource>,
        mut builder: SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxError> {
        suggest_strings(single_slot_names(), &mut builder);
        Ok(builder.build())
    }

    fn examples(&self) -> Vec<String> {
        ["container.5", "weapon"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:item_slot"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{failure, key_at, value};
    use super::*;

    #[test]
    fn ranges_match_vanilla_slot_ranges() {
        assert_eq!(slot_range("contents"), Some(vec![0]));
        assert_eq!(slot_range("container.0"), Some(vec![0]));
        assert_eq!(slot_range("container.*").unwrap().len(), 54);
        assert_eq!(slot_range("hotbar.8"), Some(vec![8]));
        assert_eq!(slot_range("inventory.0"), Some(vec![9]));
        assert_eq!(slot_range("inventory.26"), Some(vec![35]));
        assert_eq!(slot_range("enderchest.26"), Some(vec![226]));
        assert_eq!(slot_range("mob.inventory.7"), Some(vec![307]));
        assert_eq!(slot_range("horse.14"), Some(vec![514]));
        assert_eq!(slot_range("weapon"), Some(vec![98]));
        assert_eq!(slot_range("weapon.*"), Some(vec![98, 99]));
        assert_eq!(slot_range("armor.head"), Some(vec![103]));
        assert_eq!(slot_range("armor.*"), Some(vec![103, 102, 101, 100, 105]));
        assert_eq!(slot_range("saddle"), Some(vec![106]));
        assert_eq!(slot_range("horse.chest"), Some(vec![499]));
        assert_eq!(slot_range("player.cursor"), Some(vec![499]));
        assert_eq!(slot_range("player.crafting.3"), Some(vec![503]));
        assert_eq!(slot_range("container.55"), None);
        assert_eq!(slot_range("hotbar.9"), None);
        assert_eq!(slot_range("nope"), None);
    }

    /// Every range name, the wildcard ones included, parses as written (`SlotRanges.tryRead`
    /// reads up to the next space).
    #[test]
    fn every_range_name_parses_from_text() {
        for name in slot_range_names() {
            let parsed = value::<SlotSourceValue, _>(&SlotSourceArgument, &name);
            assert_eq!(Some(parsed.slots), slot_range(&name), "{name}");
            assert_eq!(parsed.name, name);
        }
        // Only the exact names are ranges; the rest is read as a registry id.
        for name in ["container.55", "container.05", "hotbar.+1"] {
            assert_eq!(slot_range(name), None, "{name}");
        }
        let (key, args, _) = failure(&SlotSourceArgument, "container.05");
        assert_eq!(key, "argument.resource_or_id.no_such_element");
        assert_eq!(args, ["minecraft:container.05", "minecraft:slot_source"]);
        // A bare `*` starts neither an id nor an inline value.
        let (key, cursor) = key_at(&SlotSourceArgument, "*");
        assert_eq!(key, "snbt.parser.expected_unquoted_string");
        assert_eq!(cursor, Some(0));
    }

    #[test]
    fn inline_values_keep_their_json_shape() {
        let tag = plank_nbt::snbt::parse(r#"{type:"minecraft:set_count",count:5,add:1b}"#).unwrap();
        let value = LootModifierValue::Inline(tag).inline_json().unwrap();
        assert_eq!(value["count"], serde_json::json!(5));
        assert_eq!(value["add"], serde_json::json!(1));
        assert_eq!(value["type"], serde_json::json!("minecraft:set_count"));
    }

    #[test]
    fn loot_predicates_decode_inline_conditions() {
        let parsed = value::<LootPredicateValue, _>(
            &LootPredicateArgument,
            r#"{type:"minecraft:random_chance",chance:0.5}"#,
        );
        assert_eq!(
            parsed.condition,
            plank_game::loot::table::Condition::RandomChance(
                plank_game::loot::table::FloatProvider::Constant(0.5)
            )
        );
        let nested = value::<LootPredicateValue, _>(
            &LootPredicateArgument,
            r#"{type:"minecraft:inverted",term:{type:"minecraft:survives_explosion"}}"#,
        );
        assert!(matches!(
            nested.condition,
            plank_game::loot::table::Condition::Inverted(_)
        ));
        let (key, args, _) = failure(&LootPredicateArgument, "minecraft:nope");
        assert_eq!(key, "argument.resource_or_id.no_such_element");
        assert_eq!(args, ["minecraft:nope", "minecraft:predicate"]);
        let (key, _, _) = failure(&LootPredicateArgument, r#"{type:"minecraft:nope"}"#);
        assert_eq!(key, "argument.resource_or_id.failed_to_parse");
    }

    /// A name only 26.4 has is unknown in a 26.3 session's inline predicate and modifier:
    /// the argument fails to parse there and decodes in 26.4.
    #[test]
    fn inline_loot_names_follow_the_running_version() {
        for input in [
            r#"{type:"minecraft:location_check",predicate:{biomes:"minecraft:ice_caves"}}"#,
            r#"{type:"minecraft:match_tool",predicate:{items:"minecraft:ice_ball"}}"#,
            r#"{type:"minecraft:block_state_property",block:"minecraft:icicle"}"#,
        ] {
            plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
                let (key, _, _) = failure(&LootPredicateArgument, input);
                assert_eq!(key, "argument.resource_or_id.failed_to_parse", "{input}");
            });
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                let _ = value::<LootPredicateValue, _>(&LootPredicateArgument, input);
            });
        }
        for input in [
            r#"{type:"minecraft:set_potion",id:"minecraft:freezing"}"#,
            r#"{type:"minecraft:set_components",components:{"minecraft:dispense_behavior":"minecraft:brush"}}"#,
        ] {
            plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
                let (key, _, _) = failure(&LootModifierArgument, input);
                assert_eq!(key, "argument.resource_or_id.failed_to_parse", "{input}");
            });
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                let _ = value::<LootModifierValue, _>(&LootModifierArgument, input);
            });
        }
    }
}
