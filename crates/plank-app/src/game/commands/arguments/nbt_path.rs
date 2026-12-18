//! NBT arguments: `nbt_path` (vanilla's `NbtPathArgument`, an [`NbtPath`]), `nbt_tag` and
//! `nbt_compound_tag` (any SNBT value, and an SNBT compound).
//!
//! A path is a sequence of nodes, each selecting from what the previous one matched:
//!
//! | Node | Written as | Selects |
//! |---|---|---|
//! | compound child | `name`, `"name"` | the value under `name` |
//! | match object | `name{snbt}` | the value under `name` when it matches the pattern |
//! | match root object | `{snbt}` (first node only) | the root itself when it matches |
//! | match element | `[{snbt}]` | the list elements matching the pattern |
//! | all elements | `[]` | every element of a list |
//! | indexed element | `[n]` | element `n` (negative: from the end) |
//!
//! `.` separates nodes except before `[` and `{`. A pattern matches partially like vanilla's
//! `NbtUtils.compareNbt`: every key of a pattern compound must match, a pattern list matches
//! when each of its elements matches some element of the actual list, and anything else must
//! be equal.
//!
//! The path also carries vanilla's operations: [`NbtPath::get`], [`NbtPath::count_matching`],
//! [`NbtPath::set`], [`NbtPath::get_or_create`], [`NbtPath::insert`] and [`NbtPath::remove`].
//! Like vanilla, `[]` and `[n]` work on lists only (array tags are not treated as collections);
//! this is a documented difference for paths into `IntArray`/`ByteArray`/`LongArray`.

use plank_brigadier::{
    ArgumentType, ArgumentValue, ArgumentWire, CommandSyntaxError, StringReader,
};
use plank_items::components::predicate::to_snbt;
use plank_nbt::{Compound, Tag};

use super::{command_error, text_arg};
use crate::game::commands::CommandSource;

/// `arguments.nbtpath.node.invalid`: a node that cannot be read.
fn invalid_node(reader: &StringReader) -> CommandSyntaxError {
    command_error("arguments.nbtpath.node.invalid", Vec::new()).with_context(reader)
}

/// `arguments.nbtpath.too_deep`: a value nested deeper than a path can reach.
fn too_deep() -> CommandSyntaxError {
    command_error("arguments.nbtpath.too_deep", Vec::new())
}

/// `arguments.nbtpath.nothing_found`: no node matched `prefix` of the path.
fn nothing_found(prefix: &str) -> CommandSyntaxError {
    command_error("arguments.nbtpath.nothing_found", vec![text_arg(prefix)])
}

/// `commands.data.modify.expected_list`: a node needed a list.
fn expected_list(tag: &Tag) -> CommandSyntaxError {
    command_error(
        "commands.data.modify.expected_list",
        vec![text_arg(to_snbt(tag))],
    )
}

/// `commands.data.modify.invalid_index`: an insertion index outside the list.
fn invalid_index(index: i32) -> CommandSyntaxError {
    command_error(
        "commands.data.modify.invalid_index",
        vec![text_arg(index.to_string())],
    )
}

/// One node of an [`NbtPath`].
#[derive(Debug, Clone, PartialEq)]
enum Node {
    /// `[]`: every element of a list.
    AllElements,
    /// `name`: the value under a compound key.
    CompoundChild(String),
    /// `[n]`: one list element.
    IndexedElement(i32),
    /// `[{...}]`: the list elements matching a pattern.
    MatchElement(Compound),
    /// `name{...}`: the value under a key when it matches a pattern.
    MatchObject(String, Compound),
    /// `{...}`: the root when it matches a pattern.
    MatchRootObject(Compound),
}

/// Whether `tag` matches `pattern` (`NbtUtils.compareNbt` with partial list matching).
fn matches(pattern: &Tag, tag: &Tag) -> bool {
    match (pattern, tag) {
        (Tag::Compound(expected), Tag::Compound(actual)) => {
            actual.len() >= expected.len()
                && expected
                    .iter()
                    .all(|(key, value)| actual.get(key).is_some_and(|a| matches(value, a)))
        }
        (Tag::List(expected), Tag::List(actual)) => {
            if expected.is_empty() {
                return actual.is_empty();
            }
            actual.len() >= expected.len()
                && expected
                    .iter()
                    .all(|e| actual.iter().any(|a| matches(e, a)))
        }
        (expected, actual) => expected == actual,
    }
}

impl Node {
    /// `getTag`: appends what this node selects from `parent` to `out`.
    fn get<'a>(&self, parent: &'a Tag, out: &mut Vec<&'a Tag>) {
        match self {
            Self::AllElements => {
                if let Tag::List(items) = parent {
                    out.extend(items.iter());
                }
            }
            Self::CompoundChild(name) => {
                if let Tag::Compound(compound) = parent
                    && let Some(value) = compound.get(name)
                {
                    out.push(value);
                }
            }
            Self::IndexedElement(index) => {
                if let Tag::List(items) = parent {
                    let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                    let actual = if *index < 0 { size + index } else { *index };
                    if (0..size).contains(&actual)
                        && let Ok(actual) = usize::try_from(actual)
                    {
                        out.push(&items[actual]);
                    }
                }
            }
            Self::MatchElement(pattern) => {
                if let Tag::List(items) = parent {
                    let pattern = Tag::Compound(pattern.clone());
                    out.extend(items.iter().filter(|item| matches(&pattern, item)));
                }
            }
            Self::MatchObject(name, pattern) => {
                if let Tag::Compound(compound) = parent
                    && let Some(value) = compound.get(name)
                    && matches(&Tag::Compound(pattern.clone()), value)
                {
                    out.push(value);
                }
            }
            Self::MatchRootObject(pattern) => {
                if matches(&Tag::Compound(pattern.clone()), parent) {
                    out.push(parent);
                }
            }
        }
    }

    /// `getOrCreateTag`: like [`get`](Self::get), creating the node (with `child`) when it is
    /// missing.
    fn get_or_create<'a>(
        &self,
        parent: &'a mut Tag,
        child: &dyn Fn() -> Tag,
        out: &mut Vec<&'a mut Tag>,
    ) {
        match self {
            Self::AllElements => {
                if let Tag::List(items) = parent {
                    if items.is_empty() {
                        items.push(child());
                        if let Some(last) = items.last_mut() {
                            out.push(last);
                        }
                    } else {
                        out.extend(items.iter_mut());
                    }
                }
            }
            Self::CompoundChild(name) => {
                if let Tag::Compound(compound) = parent {
                    if !compound.contains_key(name) {
                        compound.insert(name.clone(), child());
                    }
                    if let Some(value) = compound.get_mut(name) {
                        out.push(value);
                    }
                }
            }
            Self::IndexedElement(index) => {
                if let Tag::List(items) = parent {
                    let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                    let actual = if *index < 0 { size + index } else { *index };
                    if (0..size).contains(&actual)
                        && let Ok(actual) = usize::try_from(actual)
                    {
                        out.push(&mut items[actual]);
                    }
                }
            }
            Self::MatchElement(pattern) => {
                if let Tag::List(items) = parent {
                    let pattern_tag = Tag::Compound(pattern.clone());
                    let matched: Vec<bool> = items
                        .iter()
                        .map(|item| matches(&pattern_tag, item))
                        .collect();
                    if matched.iter().all(|matched| !matched) {
                        items.push(pattern_tag);
                        if let Some(last) = items.last_mut() {
                            out.push(last);
                        }
                    } else {
                        for (index, item) in items.iter_mut().enumerate() {
                            if matched[index] {
                                out.push(item);
                            }
                        }
                    }
                }
            }
            Self::MatchObject(name, pattern) => {
                if let Tag::Compound(compound) = parent {
                    let pattern_tag = Tag::Compound(pattern.clone());
                    if !compound.contains_key(name) {
                        compound.insert(name.clone(), pattern_tag);
                    }
                    if let Some(value) = compound.get_mut(name)
                        && matches(&Tag::Compound(pattern.clone()), value)
                    {
                        out.push(value);
                    }
                }
            }
            Self::MatchRootObject(pattern) => {
                if matches(&Tag::Compound(pattern.clone()), parent) {
                    out.push(parent);
                }
            }
        }
    }

    /// `createPreferredParentTag`: the empty tag a missing parent becomes.
    fn preferred_parent(&self) -> Tag {
        match self {
            Self::AllElements | Self::IndexedElement(_) | Self::MatchElement(_) => {
                Tag::List(Vec::new())
            }
            Self::CompoundChild(_) | Self::MatchObject(..) | Self::MatchRootObject(_) => {
                Tag::Compound(Compound::new())
            }
        }
    }

    /// `setTag`: sets the selected values of `parent` to copies of `to_add`; the number set.
    fn set(&self, parent: &mut Tag, to_add: &Tag) -> i32 {
        match self {
            Self::AllElements => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                if items.is_empty() {
                    items.push(to_add.clone());
                    return 1;
                }
                let changed = items.iter().filter(|item| *item != to_add).count();
                if changed == 0 {
                    return 0;
                }
                let size = items.len();
                items.clear();
                items.push(to_add.clone());
                for _ in 1..size {
                    items.push(to_add.clone());
                }
                i32::try_from(changed).unwrap_or(i32::MAX)
            }
            Self::CompoundChild(name) => {
                let Tag::Compound(compound) = parent else {
                    return 0;
                };
                let previous = compound.get(name).cloned();
                if previous.as_ref() == Some(to_add) {
                    return 0;
                }
                compound.insert(name.clone(), to_add.clone());
                1
            }
            Self::IndexedElement(index) => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                let actual = if *index < 0 { size + index } else { *index };
                if (0..size).contains(&actual)
                    && let Ok(actual) = usize::try_from(actual)
                    && items[actual] != *to_add
                {
                    items[actual] = to_add.clone();
                    return 1;
                }
                0
            }
            Self::MatchElement(pattern) => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                if items.is_empty() {
                    items.push(to_add.clone());
                    return 1;
                }
                let pattern = Tag::Compound(pattern.clone());
                let mut changed = 0;
                for item in &mut *items {
                    if matches(&pattern, item) && *item != *to_add {
                        *item = to_add.clone();
                        changed += 1;
                    }
                }
                changed
            }
            Self::MatchObject(name, pattern) => {
                let Tag::Compound(compound) = parent else {
                    return 0;
                };
                if let Some(current) = compound.get(name)
                    && matches(&Tag::Compound(pattern.clone()), current)
                    && *current != *to_add
                {
                    compound.insert(name.clone(), to_add.clone());
                    return 1;
                }
                0
            }
            // `MatchRootObject.setTag` never changes anything.
            Self::MatchRootObject(_) => 0,
        }
    }

    /// `removeTag`: removes the selected values of `parent`; the number removed.
    fn remove(&self, parent: &mut Tag) -> i32 {
        match self {
            Self::AllElements => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                items.clear();
                size
            }
            Self::CompoundChild(name) => {
                let Tag::Compound(compound) = parent else {
                    return 0;
                };
                i32::from(compound.remove(name).is_some())
            }
            Self::IndexedElement(index) => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                let actual = if *index < 0 { size + index } else { *index };
                if (0..size).contains(&actual)
                    && let Ok(actual) = usize::try_from(actual)
                {
                    items.remove(actual);
                    return 1;
                }
                0
            }
            Self::MatchElement(pattern) => {
                let Tag::List(items) = parent else {
                    return 0;
                };
                let pattern = Tag::Compound(pattern.clone());
                let before = items.len();
                items.retain(|item| !matches(&pattern, item));
                i32::try_from(before - items.len()).unwrap_or(i32::MAX)
            }
            Self::MatchObject(name, pattern) => {
                let Tag::Compound(compound) = parent else {
                    return 0;
                };
                if compound
                    .get(name)
                    .is_some_and(|value| matches(&Tag::Compound(pattern.clone()), value))
                {
                    compound.remove(name);
                    return 1;
                }
                0
            }
            Self::MatchRootObject(_) => 0,
        }
    }
}

/// A parsed NBT path (vanilla's `NbtPathArgument.NbtPath`).
#[derive(Debug, Clone, PartialEq)]
pub struct NbtPath {
    /// The text it was parsed from.
    original: String,
    nodes: Vec<Node>,
    /// The UTF-16 position after each node, for the "nothing found" error.
    positions: Vec<usize>,
}

impl NbtPath {
    /// Parses a path from `reader` (vanilla's `NbtPathArgument.parse`).
    pub fn parse(reader: &mut StringReader) -> Result<Self, CommandSyntaxError> {
        let start = reader.cursor();
        let mut nodes = Vec::new();
        let mut positions = Vec::new();
        let mut first = true;
        while reader.can_read() && reader.peek() != u16::from(b' ') {
            let node = parse_node(reader, first)?;
            nodes.push(node);
            positions.push(reader.cursor() - start);
            first = false;
            if reader.can_read() {
                let next = reader.peek();
                if !matches!(next, 0x20 | 0x5B | 0x7B) {
                    reader.expect(u16::from(b'.'))?;
                }
            }
        }
        Ok(Self {
            original: reader.substring(start, reader.cursor()),
            nodes,
            positions,
        })
    }

    /// The path text (`asString`).
    pub fn as_str(&self) -> &str {
        &self.original
    }

    /// The "nothing found" error for node `index`: the path up to it.
    fn not_found(&self, index: usize) -> CommandSyntaxError {
        let units = plank_brigadier::java::to_utf16(&self.original);
        let end = self.positions.get(index).copied().unwrap_or(units.len());
        nothing_found(&plank_brigadier::java::utf16_substring(&units, 0, end))
    }

    /// `get`: every value the path selects from `tag`.
    pub fn get(&self, tag: &Tag) -> Result<Vec<Tag>, CommandSyntaxError> {
        let mut current: Vec<&Tag> = vec![tag];
        for (index, node) in self.nodes.iter().enumerate() {
            let mut next = Vec::new();
            for parent in current {
                node.get(parent, &mut next);
            }
            if next.is_empty() {
                return Err(self.not_found(index));
            }
            current = next;
        }
        Ok(current.into_iter().cloned().collect())
    }

    /// `countMatching`: how many values the path selects, 0 when none.
    #[allow(dead_code, reason = "vanilla API; no command needs it yet")]
    pub fn count_matching(&self, tag: &Tag) -> usize {
        let mut current: Vec<&Tag> = vec![tag];
        for node in &self.nodes {
            let mut next = Vec::new();
            for parent in current {
                node.get(parent, &mut next);
            }
            if next.is_empty() {
                return 0;
            }
            current = next;
        }
        current.len()
    }

    /// The mutable values before the last node, creating them when missing (each missing
    /// parent becomes the next node's preferred parent tag).
    fn parents<'a>(&self, tag: &'a mut Tag) -> Result<Vec<&'a mut Tag>, CommandSyntaxError> {
        let mut current: Vec<&mut Tag> = vec![tag];
        for (index, node) in self
            .nodes
            .iter()
            .enumerate()
            .take(self.nodes.len().saturating_sub(1))
        {
            let child = self.nodes[index + 1].preferred_parent();
            let mut next = Vec::new();
            for parent in current {
                node.get_or_create(parent, &|| child.clone(), &mut next);
            }
            if next.is_empty() {
                return Err(self.not_found(index));
            }
            current = next;
        }
        Ok(current)
    }

    /// `getOrCreate`: the values the path selects, creating missing parents and the last node.
    pub fn get_or_create<'a>(
        &self,
        tag: &'a mut Tag,
        child: &dyn Fn() -> Tag,
    ) -> Result<Vec<&'a mut Tag>, CommandSyntaxError> {
        let Some((last, _)) = self.nodes.split_last() else {
            return Ok(vec![tag]);
        };
        let mut out = Vec::new();
        for parent in self.parents(tag)? {
            last.get_or_create(parent, child, &mut out);
        }
        Ok(out)
    }

    /// `set`: sets every value the path selects to `to_add`; the number changed.
    pub fn set(&self, tag: &mut Tag, to_add: &Tag) -> Result<i32, CommandSyntaxError> {
        if is_too_deep(to_add, self.nodes.len()) {
            return Err(too_deep());
        }
        let Some((last, _)) = self.nodes.split_last() else {
            return Ok(0);
        };
        let mut changed = 0;
        for parent in self.parents(tag)? {
            changed += last.set(parent, to_add);
        }
        Ok(changed)
    }

    /// `insert`: inserts copies of `to_insert` at `index` into every list the path selects
    /// (creating the list); the number of targets changed.
    pub fn insert(
        &self,
        index: i32,
        target: &mut Tag,
        to_insert: &[Tag],
    ) -> Result<i32, CommandSyntaxError> {
        for tag in to_insert {
            if is_too_deep(tag, self.nodes.len()) {
                return Err(too_deep());
            }
        }
        let new_list = || Tag::List(Vec::new());
        let Some((last, _)) = self.nodes.split_last() else {
            return Ok(0);
        };
        let mut targets = Vec::new();
        for parent in self.parents(target)? {
            last.get_or_create(parent, &new_list, &mut targets);
        }
        let mut modified_count = 0;
        for target in targets {
            let Tag::List(items) = target else {
                return Err(expected_list(target));
            };
            let mut modified = false;
            let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
            let first = if index < 0 { size + index + 1 } else { index };
            for (step, source) in to_insert.iter().enumerate() {
                let actual = first.saturating_add(i32::try_from(step).unwrap_or(i32::MAX));
                let at = usize::try_from(actual).map_err(|_| invalid_index(actual))?;
                if at > items.len() {
                    return Err(invalid_index(actual));
                }
                items.insert(at, source.clone());
                modified = true;
            }
            modified_count += i32::from(modified);
        }
        Ok(modified_count)
    }

    /// `remove`: removes every value the path selects; the number removed.
    pub fn remove(&self, tag: &mut Tag) -> i32 {
        let Some((last, _)) = self.nodes.split_last() else {
            return 0;
        };
        let mut current: Vec<&mut Tag> = vec![tag];
        for node in &self.nodes[..self.nodes.len() - 1] {
            let mut next = Vec::new();
            for parent in current {
                node.get_mut(parent, &mut next);
            }
            current = next;
        }
        current.into_iter().map(|parent| last.remove(parent)).sum()
    }
}

impl Node {
    /// Mutable version of [`Node::get`] for non-creating traversal.
    fn get_mut<'a>(&self, parent: &'a mut Tag, out: &mut Vec<&'a mut Tag>) {
        match self {
            Self::AllElements => {
                if let Tag::List(items) = parent {
                    out.extend(items.iter_mut());
                }
            }
            Self::CompoundChild(name) => {
                if let Tag::Compound(compound) = parent
                    && let Some(value) = compound.get_mut(name)
                {
                    out.push(value);
                }
            }
            Self::IndexedElement(index) => {
                if let Tag::List(items) = parent {
                    let size = i32::try_from(items.len()).unwrap_or(i32::MAX);
                    let actual = if *index < 0 { size + index } else { *index };
                    if (0..size).contains(&actual)
                        && let Ok(actual) = usize::try_from(actual)
                    {
                        out.push(&mut items[actual]);
                    }
                }
            }
            Self::MatchElement(pattern) => {
                if let Tag::List(items) = parent {
                    let pattern = Tag::Compound(pattern.clone());
                    out.extend(items.iter_mut().filter(|item| matches(&pattern, item)));
                }
            }
            Self::MatchObject(name, pattern) => {
                if let Tag::Compound(compound) = parent
                    && let Some(value) = compound.get_mut(name)
                    && matches(&Tag::Compound(pattern.clone()), value)
                {
                    out.push(value);
                }
            }
            Self::MatchRootObject(pattern) => {
                if matches(&Tag::Compound(pattern.clone()), parent) {
                    out.push(parent);
                }
            }
        }
    }
}

/// `NbtPath.isTooDeep`: `tag` nested `depth` levels or more below the limit.
pub fn is_too_deep(tag: &Tag, depth: usize) -> bool {
    /// `NbtPath.isTooDeep`'s limit.
    const MAX_DEPTH: usize = 512;
    if depth >= MAX_DEPTH {
        return true;
    }
    match tag {
        Tag::Compound(compound) => compound
            .iter()
            .any(|(_, child)| is_too_deep(child, depth + 1)),
        Tag::List(items) => items.iter().any(|child| is_too_deep(child, depth + 1)),
        _ => false,
    }
}

/// Reads one node (`parseNode`).
fn parse_node(reader: &mut StringReader, first: bool) -> Result<Node, CommandSyntaxError> {
    match reader.peek() {
        0x22 | 0x27 => {
            let name = reader.read_string()?;
            read_object_node(reader, name)
        }
        0x5B => {
            reader.skip();
            match reader.peek() {
                0x7B => {
                    let pattern = read_compound(reader)?;
                    reader.expect(0x5D)?;
                    Ok(Node::MatchElement(pattern))
                }
                0x5D => {
                    reader.skip();
                    Ok(Node::AllElements)
                }
                _ => {
                    let index = reader.read_int()?;
                    reader.expect(0x5D)?;
                    Ok(Node::IndexedElement(index))
                }
            }
        }
        0x7B => {
            if !first {
                return Err(invalid_node(reader));
            }
            Ok(Node::MatchRootObject(read_compound(reader)?))
        }
        _ => {
            let name = read_unquoted_name(reader)?;
            read_object_node(reader, name)
        }
    }
}

/// `readObjectNode`: a name, or a match object when `{` follows.
fn read_object_node(reader: &mut StringReader, name: String) -> Result<Node, CommandSyntaxError> {
    if name.is_empty() {
        return Err(invalid_node(reader));
    }
    if reader.can_read() && reader.peek() == 0x7B {
        return Ok(Node::MatchObject(name, read_compound(reader)?));
    }
    Ok(Node::CompoundChild(name))
}

/// `readUnquotedName`: everything up to a delimiter.
fn read_unquoted_name(reader: &mut StringReader) -> Result<String, CommandSyntaxError> {
    let start = reader.cursor();
    while reader.can_read() && allowed_in_unquoted_name(reader.peek()) {
        reader.skip();
    }
    if reader.cursor() == start {
        return Err(invalid_node(reader));
    }
    Ok(reader.substring(start, reader.cursor()))
}

/// `isAllowedInUnquotedName`.
fn allowed_in_unquoted_name(unit: u16) -> bool {
    !matches!(unit, 0x20 | 0x22 | 0x27 | 0x5B | 0x5D | 0x2E | 0x7B | 0x7D)
}

/// `TagParser.parseCompoundAsArgument`, with the SNBT error turned into a command error.
pub(crate) fn read_compound(reader: &mut StringReader) -> Result<Compound, CommandSyntaxError> {
    match plank_nbt::snbt::parse_compound_prefix(reader.units(), reader.cursor()) {
        Ok((compound, end)) => {
            reader.set_cursor(end);
            Ok(compound)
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
                        .map(plank_brigadier::MessageArg::Text)
                        .collect(),
                ),
            };
            Err(base.with_input(reader.string(), error.cursor))
        }
    }
}

/// `nbt_path` (`NbtPathArgument.nbtPath()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NbtPathArgument;

impl ArgumentType<CommandSource> for NbtPathArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        NbtPath::parse(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["foo", "foo.bar", "foo[0]", "[0]", "[]", "{foo=bar}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:nbt_path"))
    }
}

/// `nbt_tag` (`NbtTagArgument.nbtTag()`): any SNBT value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NbtTagArgument;

impl ArgumentType<CommandSource> for NbtTagArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        match plank_nbt::snbt::parse_prefix(reader.units(), reader.cursor()) {
            Ok((tag, end)) => {
                reader.set_cursor(end);
                Ok(ArgumentValue::new(tag))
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
                            .map(plank_brigadier::MessageArg::Text)
                            .collect(),
                    ),
                };
                Err(base.with_input(reader.string(), error.cursor))
            }
        }
    }

    fn examples(&self) -> Vec<String> {
        ["0", "0b", "0l", "0.0", "\"foo\"", "{foo:bar}"]
            .map(String::from)
            .to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:nbt_tag"))
    }
}

/// `compound_tag` (`CompoundTagArgument.compoundTag()`): an SNBT compound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompoundTagArgument;

impl ArgumentType<CommandSource> for CompoundTagArgument {
    fn parse(&self, reader: &mut StringReader) -> Result<ArgumentValue, CommandSyntaxError> {
        read_compound(reader).map(ArgumentValue::new)
    }

    fn examples(&self) -> Vec<String> {
        ["{}", "{foo=bar}"].map(String::from).to_vec()
    }

    fn wire(&self) -> Option<ArgumentWire> {
        Some(ArgumentWire::new("minecraft:nbt_compound_tag"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{failure, value};
    use super::*;

    fn path(text: &str) -> NbtPath {
        value::<NbtPath, _>(&NbtPathArgument, text)
    }

    fn compound(snbt: &str) -> Tag {
        plank_nbt::snbt::parse(snbt).unwrap()
    }

    #[test]
    fn parses_every_node_kind() {
        assert_eq!(path("foo").as_str(), "foo");
        path("foo.bar");
        path("foo[0]");
        path("[0]");
        path("[]");
        path("{foo:bar}");
        path("foo{bar:1}");
        path("foo[{a:1b}]");
        path("'q u o'");
        assert_eq!(path("[0]").nodes.len(), 1);
    }

    #[test]
    fn parse_errors() {
        // An empty input parses as the empty path, like vanilla.
        assert!(path("").nodes.is_empty());
        let (key, _, _) = failure(&NbtPathArgument, "foo..bar");
        assert_eq!(key, "arguments.nbtpath.node.invalid");
        let (key, _, _) = failure(&NbtPathArgument, "[a]");
        assert_eq!(key, "parsing.int.expected");
        // A trailing dot is consumed and then accepted.
        assert_eq!(path("foo.").nodes.len(), 1);
    }

    #[test]
    fn get_selects_children_elements_and_matches() {
        let tag = compound("{a:{b:[1,2,3]},c:{x:1b},d:[{k:1},{k:2}]}");
        assert_eq!(path("a.b").get(&tag).unwrap(), [compound("[1,2,3]")]);
        assert_eq!(path("a.b[1]").get(&tag).unwrap(), [Tag::Int(2)]);
        assert_eq!(path("a.b[-1]").get(&tag).unwrap(), [Tag::Int(3)]);
        assert_eq!(path("a.b[]").get(&tag).unwrap().len(), 3);
        assert_eq!(path("d[{k:2}]").get(&tag).unwrap(), [compound("{k:2}")]);
        assert_eq!(path("c{x:1b}").get(&tag).unwrap(), [compound("{x:1b}")]);
        assert_eq!(
            path("{a:{b:[1]}}").get(&tag).unwrap(),
            std::slice::from_ref(&tag)
        );
        assert_eq!(
            path("missing")
                .get(&tag)
                .unwrap_err()
                .error_type()
                .translation_key(),
            "arguments.nbtpath.nothing_found"
        );
        assert_eq!(
            path("a.b[9]")
                .get(&tag)
                .unwrap_err()
                .error_type()
                .translation_key(),
            "arguments.nbtpath.nothing_found"
        );
        let error = path("a.nope").get(&tag).unwrap_err();
        let args: Vec<String> = error.args().iter().map(ToString::to_string).collect();
        assert_eq!(args, ["a.nope"]);
        assert_eq!(path("a.b").count_matching(&tag), 1);
        assert_eq!(path("a.b[]").count_matching(&tag), 3);
        assert_eq!(path("nope").count_matching(&tag), 0);
    }

    #[test]
    fn set_and_remove_follow_vanilla() {
        let mut tag = compound("{a:{b:1,c:2},list:[1,2,2]}");
        let changed = path("a.b").set(&mut tag, &Tag::Int(5)).unwrap();
        assert_eq!(changed, 1);
        assert_eq!(tag, compound("{a:{b:5,c:2},list:[1,2,2]}"));
        // Setting the same value changes nothing.
        assert_eq!(path("a.b").set(&mut tag, &Tag::Int(5)).unwrap(), 0);
        // A missing parent is created.
        assert_eq!(path("x.y.z").set(&mut tag, &Tag::Int(1)).unwrap(), 1);
        assert_eq!(tag, compound("{a:{b:5,c:2},list:[1,2,2],x:{y:{z:1}}}"));
        // `[]` sets every element; one already equal does not count.
        assert_eq!(path("list[]").set(&mut tag, &Tag::Int(2)).unwrap(), 1);
        assert_eq!(tag, compound("{a:{b:5,c:2},list:[2,2,2],x:{y:{z:1}}}"));
        // Remove counts what it removed.
        assert_eq!(path("list[]").remove(&mut tag), 3);
        assert_eq!(path("a.b").remove(&mut tag), 1);
        assert_eq!(path("a.b").remove(&mut tag), 0);
    }

    #[test]
    fn insert_appends_and_prepends() {
        let mut tag = compound("{list:[1,2]}");
        assert_eq!(path("list").insert(0, &mut tag, &[Tag::Int(0)]).unwrap(), 1);
        assert_eq!(tag, compound("{list:[0,1,2]}"));
        assert_eq!(
            path("list").insert(-1, &mut tag, &[Tag::Int(9)]).unwrap(),
            1
        );
        assert_eq!(tag, compound("{list:[0,1,2,9]}"));
        assert_eq!(
            path("list")
                .insert(1, &mut tag, &[Tag::Int(7), Tag::Int(8)])
                .unwrap(),
            1
        );
        assert_eq!(tag, compound("{list:[0,7,8,1,2,9]}"));
        // A missing list is created.
        let mut empty = compound("{}");
        path("new").insert(0, &mut empty, &[Tag::Int(1)]).unwrap();
        assert_eq!(empty, compound("{new:[1]}"));
        // A non-list target fails.
        let mut wrong = compound("{a:1}");
        let error = path("a").insert(0, &mut wrong, &[Tag::Int(1)]).unwrap_err();
        assert_eq!(
            error.error_type().translation_key(),
            "commands.data.modify.expected_list"
        );
        let mut list = compound("{l:[1]}");
        let error = path("l").insert(5, &mut list, &[Tag::Int(1)]).unwrap_err();
        assert_eq!(
            error.error_type().translation_key(),
            "commands.data.modify.invalid_index"
        );
    }

    #[test]
    fn too_deep_is_refused() {
        let mut deep = Tag::Int(0);
        for _ in 0..520 {
            deep = Tag::List(vec![deep]);
        }
        let mut tag = compound("{}");
        assert_eq!(
            path("a")
                .set(&mut tag, &deep)
                .unwrap_err()
                .error_type()
                .translation_key(),
            "arguments.nbtpath.too_deep"
        );
    }
}
