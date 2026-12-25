//! Advancements: the vanilla advancement tree read from the official server jar, and the
//! matching of a criterion's conditions against what a trigger saw.
//!
//! The tree ([`AdvancementManager`]) is decoded once, at first use: every
//! advancement's parent and children, its display (icon, title, description, frame, flags), its
//! rewards (experience and recipes; vanilla 26.3 has no loot or function rewards), its criteria
//! (trigger id and the raw condition JSON) and its requirements. The x/y positions of the
//! advancement screen are vanilla's `TreeNodePosition` layout.
//!
//! [`Criterion::matches`] evaluates a criterion's conditions against a [`TriggerContext`]: the
//! facts a call site can supply (the inventory, the item, the block, the entity type, the
//! position, ...). Predicates are matched structurally: item predicates by item or tag, entity
//! predicates by entity type and location, location predicates by position, dimension, block
//! state and biome, and the `terms` combinators (`all_of`, `any_of`, `inverted`,
//! `location_check`, `match_tool`, `match_block`). Predicates Plank cannot evaluate yet (NBT
//! data, structures, light, player-specific state) make the criterion fail rather than pass,
//! so an unsupported condition never awards an advancement by accident.

mod installed;
#[cfg(test)]
mod jar_tests;
pub mod listeners;

use std::collections::HashMap;

use plank_items::ops::JsonOps;
use plank_items::{Codec, ComponentType, ComponentValue, ItemId, ItemStack, ItemStackTemplate};
use plank_types::text::{Content, TextColor};
use plank_types::{BlockPos, GameMode, TextComponent, Vec3};
use serde_json::Value;

/// An advancement's index in the manager's registry order.
pub type AdvancementIdx = usize;

/// The visual frame of an advancement (`AdvancementType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Frame {
    /// `task` (id 0).
    #[default]
    Task,
    /// `challenge` (id 1).
    Challenge,
    /// `goal` (id 2).
    Goal,
}

impl Frame {
    /// The wire id (`AdvancementType.STREAM_CODEC`).
    pub const fn id(self) -> i32 {
        match self {
            Self::Task => 0,
            Self::Challenge => 1,
            Self::Goal => 2,
        }
    }

    /// The chat announcement key suffix (`task`, `goal`, `challenge`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Goal => "goal",
            Self::Challenge => "challenge",
        }
    }

    /// The frame from its JSON name, defaulting to `task`.
    fn from_name(name: Option<&str>) -> Self {
        match name {
            Some("challenge") => Self::Challenge,
            Some("goal") => Self::Goal,
            _ => Self::Task,
        }
    }
}

/// What the advancement screen shows for an advancement (`DisplayInfo`).
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    /// The icon.
    pub icon: ItemStackTemplate,
    /// The title.
    pub title: TextComponent,
    /// The description.
    pub description: TextComponent,
    /// The background texture of a root tab.
    pub background: Option<String>,
    /// The frame.
    pub frame: Frame,
    /// Whether completing it shows a toast.
    pub show_toast: bool,
    /// Whether completing it is announced in chat.
    pub announce_to_chat: bool,
    /// Whether it is hidden until its parent is done.
    pub hidden: bool,
}

/// The rewards granted when an advancement completes (`AdvancementRewards`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rewards {
    /// Experience points.
    pub experience: i32,
    /// Recipes awarded by key.
    pub recipes: Vec<String>,
}

/// One criterion: its name, trigger id and raw conditions.
#[derive(Debug, Clone, PartialEq)]
pub struct Criterion {
    /// The criterion name (a key of the advancement's criteria map).
    pub name: String,
    /// The trigger id, e.g. `minecraft:inventory_changed`.
    pub trigger: String,
    /// The condition object, or `{}` when absent.
    pub conditions: Value,
}

/// One advancement.
#[derive(Debug, Clone)]
pub struct Advancement {
    /// The id, e.g. `minecraft:story/root`.
    pub id: String,
    /// The parent, if any.
    pub parent: Option<AdvancementIdx>,
    /// The children, in registry order.
    pub children: Vec<AdvancementIdx>,
    /// The root of its tree (itself for a root).
    pub root: AdvancementIdx,
    /// The display, absent for invisible (recipe) advancements.
    pub display: Option<DisplayInfo>,
    /// The rewards.
    pub rewards: Rewards,
    /// The criteria, in file order.
    pub criteria: Vec<Criterion>,
    /// The requirements: every inner list needs one done criterion.
    pub requirements: Vec<Vec<usize>>,
    /// Whether the completion is a telemetry event.
    pub sends_telemetry_event: bool,
    /// The screen position (vanilla's tree layout).
    pub x: f32,
    /// The screen position (vanilla's tree layout).
    pub y: f32,
}

impl Advancement {
    /// Whether the advancement has no parent.
    pub fn is_root(&self) -> bool {
        self.parent.is_none()
    }

    /// The index of criterion `name`.
    pub fn criterion(&self, name: &str) -> Option<usize> {
        self.criteria.iter().position(|c| c.name == name)
    }

    /// Whether `done` (one flag per criterion) satisfies every requirement.
    pub fn is_done(&self, done: &[bool]) -> bool {
        !self.requirements.is_empty()
            && self
                .requirements
                .iter()
                .all(|set| set.iter().any(|&c| done.get(c).copied().unwrap_or(false)))
    }
}

/// Every vanilla advancement, in registry order.
#[derive(Debug)]
pub struct AdvancementManager {
    entries: Vec<Advancement>,
    by_id: HashMap<String, AdvancementIdx>,
    /// `(advancement, criterion)` of each criterion, by trigger id.
    by_trigger: HashMap<String, Vec<(AdvancementIdx, usize)>>,
    /// `(advancement, criterion)` of each `inventory_changed` criterion, by item that can
    /// satisfy one of its item predicates.
    inventory_by_item: HashMap<ItemId, Vec<(AdvancementIdx, usize)>>,
    /// `inventory_changed` criteria with a slots condition or no item list.
    inventory_slots: Vec<(AdvancementIdx, usize)>,
    /// `(advancement, criterion)` of each recipe trigger, by recipe id.
    by_recipe: HashMap<String, Vec<(AdvancementIdx, usize)>>,
    /// The listener map key's hash of each criterion ([`listeners::key_hash`]).
    key_hashes: Vec<Vec<i32>>,
}

impl AdvancementManager {
    /// The vanilla advancements, built on first use.
    ///
    /// # Panics
    ///
    /// If the installed advancements have not been handed over yet, or do not decode.
    pub fn vanilla() -> &'static Self {
        Self::of(plank_data::game_data::current())
    }

    /// The vanilla advancements of `version`, built on first use from the ones read
    /// from the official server jar (see [`Self::try_of`]).
    ///
    /// # Panics
    ///
    /// If `version`'s advancements have not been installed yet, or do not decode.
    pub fn of(version: plank_data::GameVersion) -> &'static Self {
        Self::try_of(version).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Decodes the advancement document (`{id: advancement}`).
    pub fn from_json(json: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let Value::Object(object) = value else {
            return Err("advancements: not an object".to_owned());
        };
        Self::from_values(object.len(), object.into_iter().map(Ok))
    }

    /// Decodes `len` advancements streamed as `(id, value)` pairs in registry order
    /// (the code path of [`Self::from_json`] and of the build from the installed
    /// block): the order the pairs arrive in is the order the indices are assigned
    /// in, and each value is dropped as soon as its advancement stands decoded.
    fn from_values(
        len: usize,
        values: impl Iterator<Item = Result<(String, Value), String>>,
    ) -> Result<Self, String> {
        let mut entries = Vec::with_capacity(len);
        let mut by_id = HashMap::with_capacity(len);
        let mut parents: Vec<Option<String>> = Vec::with_capacity(len);
        for value in values {
            let (id, raw) = value?;
            let (advancement, parent) = decode_advancement(&id, &raw)?;
            by_id.insert(id, entries.len());
            entries.push(advancement);
            parents.push(parent);
        }
        for (index, parent) in parents.into_iter().enumerate() {
            let Some(parent) = parent else {
                continue;
            };
            let parent = *by_id
                .get(&parent)
                .ok_or_else(|| format!("{}: unknown parent {parent}", entries[index].id))?;
            entries[index].parent = Some(parent);
        }
        for index in 0..entries.len() {
            let parent = entries[index].parent;
            if let Some(parent) = parent {
                entries[parent].children.push(index);
            }
        }
        // Roots and each node's root: parents may come after their children in the file.
        let mut roots = vec![0usize; entries.len()];
        for index in 0..entries.len() {
            let mut node = index;
            let mut guard = 0;
            while let Some(parent) = entries[node].parent {
                node = parent;
                guard += 1;
                if guard > entries.len() {
                    return Err(format!("{}: parent cycle", entries[index].id));
                }
            }
            roots[index] = node;
        }
        for (index, root) in roots.iter().enumerate() {
            entries[index].root = *root;
        }
        // Vanilla's tree layout, root by root, only for roots with a display.
        for root in 0..entries.len() {
            if entries[root].parent.is_none() && entries[root].display.is_some() {
                layout_root(&mut entries, root);
            }
        }
        let mut manager = Self {
            entries,
            by_id,
            by_trigger: HashMap::new(),
            inventory_by_item: HashMap::new(),
            inventory_slots: Vec::new(),
            by_recipe: HashMap::new(),
            key_hashes: Vec::new(),
        };
        manager.index();
        Ok(manager)
    }

    /// Builds the trigger indexes once the entries exist.
    fn index(&mut self) {
        let mut by_trigger: HashMap<String, Vec<(AdvancementIdx, usize)>> = HashMap::new();
        let mut by_recipe: HashMap<String, Vec<(AdvancementIdx, usize)>> = HashMap::new();
        let mut inventory_by_item: HashMap<ItemId, Vec<(AdvancementIdx, usize)>> = HashMap::new();
        let mut inventory_slots = Vec::new();
        for (a, advancement) in self.entries.iter().enumerate() {
            for (c, criterion) in advancement.criteria.iter().enumerate() {
                by_trigger
                    .entry(criterion.trigger.clone())
                    .or_default()
                    .push((a, c));
                if criterion.trigger == "minecraft:inventory_changed" {
                    let items = criterion
                        .conditions
                        .get("items")
                        .and_then(Value::as_array)
                        .map_or_default(Vec::as_slice);
                    // `InventoryChangeTrigger.TriggerInstance.matches`: only a single item
                    // predicate looks at the changed item; no predicate, several, or a slots
                    // condition test the whole inventory on every change.
                    if items.len() == 1 && criterion.conditions.get("slots").is_none() {
                        for item in item_predicate_ids(&items[0]) {
                            inventory_by_item.entry(item).or_default().push((a, c));
                        }
                    } else {
                        inventory_slots.push((a, c));
                    }
                }
                if criterion.trigger == "minecraft:recipe_unlocked"
                    || criterion.trigger == "minecraft:recipe_crafted"
                {
                    for recipe in recipe_ids(&criterion.conditions) {
                        by_recipe.entry(recipe.to_owned()).or_default().push((a, c));
                    }
                }
            }
        }
        self.key_hashes = self
            .entries
            .iter()
            .map(|advancement| {
                advancement
                    .criteria
                    .iter()
                    .map(|criterion| listeners::key_hash(&advancement.id, &criterion.name))
                    .collect()
            })
            .collect();
        self.by_trigger = by_trigger;
        self.by_recipe = by_recipe;
        self.inventory_by_item = inventory_by_item;
        self.inventory_slots = inventory_slots;
    }

    /// The number of advancements.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are no advancements.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// One advancement.
    pub fn get(&self, index: AdvancementIdx) -> Option<&Advancement> {
        self.entries.get(index)
    }

    /// The advancement with `id`.
    pub fn by_id(&self, id: &str) -> Option<AdvancementIdx> {
        self.by_id.get(id).copied()
    }

    /// Every advancement, in registry order.
    pub fn entries(&self) -> impl Iterator<Item = (AdvancementIdx, &Advancement)> {
        self.entries.iter().enumerate()
    }

    /// The criteria listening to `trigger`.
    pub fn trigger_criteria(&self, trigger: &str) -> &[(AdvancementIdx, usize)] {
        self.by_trigger.get(trigger).map_or_default(Vec::as_slice)
    }

    /// The `inventory_changed` criteria one of whose item predicates may accept `item`, plus
    /// the criteria with a slots condition (they are checked on every change).
    pub fn inventory_candidates(
        &self,
        item: Option<ItemId>,
    ) -> impl Iterator<Item = (AdvancementIdx, usize)> + '_ {
        let by_item = item
            .and_then(|item| self.inventory_by_item.get(&item))
            .map_or_default(Vec::as_slice);
        by_item
            .iter()
            .copied()
            .chain(self.inventory_slots.iter().copied())
    }

    /// Every trigger id some criterion listens to.
    pub fn triggers(&self) -> impl Iterator<Item = &str> {
        self.by_trigger.keys().map(String::as_str)
    }

    /// The hash of the listener map key `(advancement, criterion)`.
    pub fn key_hash(&self, a: AdvancementIdx, c: usize) -> i32 {
        self.key_hashes
            .get(a)
            .and_then(|hashes| hashes.get(c))
            .copied()
            .unwrap_or(0)
    }

    /// The criteria of the `recipe_unlocked` and `recipe_crafted` triggers listening to
    /// `recipe`.
    pub fn recipe_criteria(&self, recipe: &str) -> &[(AdvancementIdx, usize)] {
        self.by_recipe.get(recipe).map_or_default(Vec::as_slice)
    }

    /// The criterion at `(advancement, criterion)`.
    pub fn criterion(&self, a: AdvancementIdx, c: usize) -> Option<&Criterion> {
        self.entries.get(a)?.criteria.get(c)
    }
}

fn decode_advancement(id: &str, raw: &Value) -> Result<(Advancement, Option<String>), String> {
    let object = raw
        .as_object()
        .ok_or_else(|| format!("{id}: not an object"))?;
    let parent = object
        .get("parent")
        .map(|p| {
            p.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{id}: parent is not a string"))
        })
        .transpose()?;
    let display = object
        .get("display")
        .map(|d| decode_display(id, d))
        .transpose()?;
    let rewards = match as_object(object.get("rewards"), &format!("{id}: rewards"))? {
        Some(r) => Rewards {
            experience: r.get("experience").and_then(Value::as_i64).map_or(0, |v| {
                i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
            }),
            recipes: r
                .get("recipes")
                .and_then(Value::as_array)
                .map_or_default(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                }),
        },
        None => Rewards::default(),
    };
    let criteria_raw = object
        .get("criteria")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{id}: no criteria"))?;
    let mut criteria = Vec::with_capacity(criteria_raw.len());
    for (name, criterion) in criteria_raw {
        let trigger = criterion
            .get("trigger")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{id}: criterion {name} has no trigger"))?;
        let conditions = criterion
            .get("conditions")
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::default()));
        criteria.push(Criterion {
            name: name.clone(),
            trigger: trigger.to_owned(),
            conditions,
        });
    }
    let requirements: Vec<Vec<usize>> = match object.get("requirements") {
        Some(raw) => raw
            .as_array()
            .ok_or_else(|| format!("{id}: requirements is not a list"))?
            .iter()
            .map(|set| {
                set.as_array()
                    .ok_or_else(|| format!("{id}: a requirement entry is not a list"))
                    .map(|names| {
                        names
                            .iter()
                            .filter_map(Value::as_str)
                            .filter_map(|name| criteria.iter().position(|c| c.name == name))
                            .collect()
                    })
            })
            .collect::<Result<_, _>>()?,
        None => (0..criteria.len()).map(|c| vec![c]).collect(),
    };
    Ok((
        Advancement {
            id: id.to_owned(),
            parent: None, // resolved by the caller
            children: Vec::new(),
            root: 0,
            display,
            rewards,
            criteria,
            requirements,
            sends_telemetry_event: object
                .get("sends_telemetry_event")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            x: 0.0,
            y: 0.0,
        },
        parent,
    ))
}

fn as_object<'a>(
    value: Option<&'a Value>,
    what: &str,
) -> Result<Option<&'a serde_json::Map<String, Value>>, String> {
    match value {
        None => Ok(None),
        Some(Value::Object(object)) => Ok(Some(object)),
        Some(_) => Err(format!("{what}: not an object")),
    }
}

fn decode_display(id: &str, raw: &Value) -> Result<DisplayInfo, String> {
    let object = raw
        .as_object()
        .ok_or_else(|| format!("{id}: display is not an object"))?;
    let icon = object
        .get("icon")
        .ok_or_else(|| format!("{id}: display has no icon"))?;
    let icon = ItemStackTemplate::decode(&JsonOps, icon)
        .map_err(|e| format!("{id}: display icon: {e}"))?;
    Ok(DisplayInfo {
        icon,
        title: decode_component(
            object
                .get("title")
                .ok_or_else(|| format!("{id}: display has no title"))?,
        ),
        description: decode_component(
            object
                .get("description")
                .ok_or_else(|| format!("{id}: display has no description"))?,
        ),
        background: object
            .get("background")
            .and_then(Value::as_str)
            .map(str::to_owned),
        frame: Frame::from_name(object.get("frame").and_then(Value::as_str)),
        show_toast: object
            .get("show_toast")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        announce_to_chat: object
            .get("announce_to_chat")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        hidden: object
            .get("hidden")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// A text component from its JSON form. Vanilla's advancement displays only use
/// `{"translate": key}` (and plain strings), which every branch handles; unknown contents
/// become their plain text, so a display always decodes.
pub fn decode_component(value: &Value) -> TextComponent {
    match value {
        Value::String(text) => TextComponent::text(text.clone()),
        Value::Number(number) => TextComponent::text(number.to_string()),
        Value::Bool(flag) => TextComponent::text(flag.to_string()),
        Value::Array(items) => {
            let mut parts = items.iter().map(decode_component);
            let mut first = parts.next().unwrap_or_default();
            for part in parts {
                first = first.append(part);
            }
            first
        }
        Value::Object(object) => {
            let mut component = if let Some(key) = object.get("translate").and_then(Value::as_str) {
                let args = object
                    .get("with")
                    .and_then(Value::as_array)
                    .map_or_default(|args| {
                        args.iter()
                            .map(|arg| {
                                plank_types::text::TranslationArg::Component(decode_component(arg))
                            })
                            .collect()
                    });
                let mut component = TextComponent::translatable(key, Vec::new());
                if let Content::Translatable { args: slot, .. } = &mut component.content {
                    *slot = args;
                }
                component
            } else if let Some(text) = object.get("text").and_then(Value::as_str) {
                TextComponent::text(text)
            } else if let Some(key) = object.get("keybind").and_then(Value::as_str) {
                TextComponent {
                    content: Content::Keybind(key.to_owned()),
                    ..Default::default()
                }
            } else {
                TextComponent::default()
            };
            if let Some(color) = object.get("color").and_then(Value::as_str)
                && let Some(color) = TextColor::parse(color)
            {
                component.style.color = Some(color);
            }
            for (key, slot) in [
                ("bold", &mut component.style.bold),
                ("italic", &mut component.style.italic),
                ("underlined", &mut component.style.underlined),
                ("strikethrough", &mut component.style.strikethrough),
                ("obfuscated", &mut component.style.obfuscated),
            ] {
                if let Some(flag) = object.get(key).and_then(Value::as_bool) {
                    *slot = Some(flag);
                }
            }
            if let Some(extra) = object.get("extra").and_then(Value::as_array) {
                for child in extra {
                    component = component.append(decode_component(child));
                }
            }
            component
        }
        Value::Null => TextComponent::default(),
    }
}

// ---------------------------------------------------------------------------------------------
// Tree layout (vanilla TreeNodePosition)
// ---------------------------------------------------------------------------------------------

struct Position {
    node: AdvancementIdx,
    parent: Option<usize>,
    previous_sibling: Option<usize>,
    child_index: usize,
    children: Vec<usize>,
    ancestor: usize,
    thread: Option<usize>,
    x: i32,
    y: f32,
    modifier: f32,
    change: f32,
    shift: f32,
}

/// Lays out one root's visible tree (vanilla `TreeNodePosition.run`).
#[allow(clippy::cast_precision_loss)] // tree depth fits in f32 exactly
fn layout_root(entries: &mut [Advancement], root: AdvancementIdx) {
    let mut nodes: Vec<Position> = Vec::new();
    build_position(entries, root, None, None, 1, 0, &mut nodes);
    first_walk(&mut nodes, 0);
    let min = second_walk(&mut nodes, 0, 0.0, 0);
    if min < 0.0 {
        third_walk(&mut nodes, 0, -min);
    }
    for position in &nodes {
        entries[position.node].x = position.x as f32;
        entries[position.node].y = position.y;
    }
}

fn build_position(
    entries: &[Advancement],
    node: AdvancementIdx,
    parent: Option<usize>,
    previous_sibling: Option<usize>,
    child_index: usize,
    depth: i32,
    nodes: &mut Vec<Position>,
) -> usize {
    let index = nodes.len();
    nodes.push(Position {
        node,
        parent,
        previous_sibling,
        child_index,
        children: Vec::new(),
        ancestor: index,
        thread: None,
        x: depth,
        y: -1.0,
        modifier: 0.0,
        change: 0.0,
        shift: 0.0,
    });
    let mut previous = None;
    for &child in &entries[node].children {
        if entries[child].display.is_some() {
            let child = build_position(
                entries,
                child,
                Some(index),
                previous,
                nodes[index].children.len() + 1,
                depth + 1,
                nodes,
            );
            nodes[index].children.push(child);
            previous = Some(child);
        } else {
            // A hidden node passes its visible descendants to its parent's sibling chain.
            for &grandchild in &entries[child].children {
                if entries[grandchild].display.is_some() {
                    let positioned = build_position(
                        entries,
                        grandchild,
                        Some(index),
                        previous,
                        nodes[index].children.len() + 1,
                        depth + 1,
                        nodes,
                    );
                    nodes[index].children.push(positioned);
                    previous = Some(positioned);
                }
            }
        }
    }
    index
}

fn first_walk(nodes: &mut Vec<Position>, index: usize) {
    if nodes[index].children.is_empty() {
        nodes[index].y = match nodes[index].previous_sibling {
            Some(sibling) => nodes[sibling].y + 1.0,
            None => 0.0,
        };
        return;
    }
    let children = nodes[index].children.clone();
    let mut default_ancestor: Option<usize> = None;
    for child in children {
        first_walk(nodes, child);
        let ancestor = default_ancestor.unwrap_or(child);
        default_ancestor = Some(apportion(nodes, child, ancestor));
    }
    execute_shifts(nodes, index);
    let first = nodes[index].children[0];
    let last = nodes[index].children.last().copied().unwrap_or(first);
    let midpoint = f32::midpoint(nodes[first].y, nodes[last].y);
    match nodes[index].previous_sibling {
        Some(sibling) => {
            nodes[index].y = nodes[sibling].y + 1.0;
            nodes[index].modifier = nodes[index].y - midpoint;
        }
        None => nodes[index].y = midpoint,
    }
}

fn execute_shifts(nodes: &mut [Position], index: usize) {
    let mut shift = 0.0;
    let mut change = 0.0;
    let children = nodes[index].children.clone();
    for child in children.into_iter().rev() {
        nodes[child].y += shift;
        nodes[child].modifier += shift;
        change += nodes[child].change;
        shift += nodes[child].shift + change;
    }
}

fn previous_or_thread(nodes: &[Position], index: usize) -> Option<usize> {
    nodes[index]
        .thread
        .or_else(|| nodes[index].children.first().copied())
}

fn next_or_thread(nodes: &[Position], index: usize) -> Option<usize> {
    nodes[index]
        .thread
        .or_else(|| nodes[index].children.last().copied())
}

/// How far one facing contour has been walked: the node reached and the modifiers summed on
/// the way down to it.
#[derive(Clone, Copy)]
struct ContourEnd {
    node: usize,
    modifiers: f32,
}

impl ContourEnd {
    fn start(nodes: &[Position], node: usize) -> Self {
        Self {
            node,
            modifiers: nodes[node].modifier,
        }
    }

    /// Moves to `next` if there is one, without counting its modifier yet.
    fn step(&mut self, next: Option<usize>) {
        self.node = next.unwrap_or(self.node);
    }
}

/// The four contour walks between a subtree and its earlier siblings. "Left" is the
/// siblings' side, "right" the subtree's; "inner" faces the other side.
struct Contours {
    left_inner: ContourEnd,
    left_outer: ContourEnd,
    right_inner: ContourEnd,
    right_outer: ContourEnd,
}

/// Places the subtree at `index` clear of its earlier siblings (vanilla
/// `TreeNodePosition.apportion`) and returns the default ancestor for the next child.
fn apportion(nodes: &mut [Position], index: usize, default_ancestor: usize) -> usize {
    let Some(sibling) = nodes[index].previous_sibling else {
        return default_ancestor;
    };
    let eldest = nodes[nodes[index].parent.unwrap_or(index)].children[0];
    let mut ends = Contours {
        left_inner: ContourEnd::start(nodes, sibling),
        left_outer: ContourEnd::start(nodes, eldest),
        right_inner: ContourEnd::start(nodes, index),
        right_outer: ContourEnd::start(nodes, index),
    };
    separate_contours(nodes, &mut ends, index, default_ancestor);
    if join_contours(nodes, &ends) {
        index
    } else {
        default_ancestor
    }
}

/// Walks both sides level by level while each inner contour goes on, pushing the subtree
/// down wherever the two come closer than one row.
fn separate_contours(
    nodes: &mut [Position],
    ends: &mut Contours,
    index: usize,
    default_ancestor: usize,
) {
    while let (Some(left), Some(right)) = (
        next_or_thread(nodes, ends.left_inner.node),
        previous_or_thread(nodes, ends.right_inner.node),
    ) {
        ends.left_inner.node = left;
        ends.right_inner.node = right;
        ends.left_outer
            .step(previous_or_thread(nodes, ends.left_outer.node));
        ends.right_outer
            .step(next_or_thread(nodes, ends.right_outer.node));
        nodes[ends.right_outer.node].ancestor = index;
        // Float order matters: each side is its height plus its sum, then one row on top.
        let overlap = nodes[left].y + ends.left_inner.modifiers
            - (nodes[right].y + ends.right_inner.modifiers)
            + 1.0;
        if overlap > 0.0 {
            let from = get_ancestor(nodes, left, index, default_ancestor);
            move_subtree(nodes, from, index, overlap);
            ends.right_inner.modifiers += overlap;
            ends.right_outer.modifiers += overlap;
        }
        // Read after the move, so a modifier it changed is counted as it is now.
        for end in [
            &mut ends.left_inner,
            &mut ends.right_inner,
            &mut ends.left_outer,
            &mut ends.right_outer,
        ] {
            end.modifiers += nodes[end.node].modifier;
        }
    }
}

/// Threads the outer contour of the shallower side onto the deeper one. Returns whether the
/// subtree now becomes the default ancestor: it does unless it was the shallower side.
fn join_contours(nodes: &mut [Position], ends: &Contours) -> bool {
    let Contours {
        left_inner,
        left_outer,
        right_inner,
        right_outer,
    } = *ends;
    let left_goes_on = next_or_thread(nodes, left_inner.node);
    if left_goes_on.is_some() && next_or_thread(nodes, right_outer.node).is_none() {
        nodes[right_outer.node].thread = left_goes_on;
        nodes[right_outer.node].modifier += left_inner.modifiers - right_outer.modifiers;
        return false;
    }
    let right_goes_on = previous_or_thread(nodes, right_inner.node);
    if right_goes_on.is_some() && previous_or_thread(nodes, left_outer.node).is_none() {
        nodes[left_outer.node].thread = right_goes_on;
        nodes[left_outer.node].modifier += right_inner.modifiers - left_outer.modifiers;
    }
    true
}

fn get_ancestor(nodes: &[Position], vil: usize, index: usize, default_ancestor: usize) -> usize {
    let ancestor = nodes[vil].ancestor;
    let parent = nodes[index].parent;
    parent
        .filter(|&parent| nodes[parent].children.contains(&ancestor))
        .map_or(default_ancestor, |_| ancestor)
}

#[allow(clippy::cast_precision_loss)] // child indices fit in f32 exactly
fn move_subtree(nodes: &mut [Position], left: usize, right: usize, shift: f32) {
    let subtrees = nodes[right].child_index as f32 - nodes[left].child_index as f32;
    if subtrees != 0.0 {
        nodes[right].change -= shift / subtrees;
        nodes[left].change += shift / subtrees;
    }
    nodes[right].shift += shift;
    nodes[right].y += shift;
    nodes[right].modifier += shift;
}

fn second_walk(nodes: &mut [Position], index: usize, modifier: f32, depth: i32) -> f32 {
    nodes[index].y += modifier;
    nodes[index].x = depth;
    let mut min = nodes[index].y;
    for child in nodes[index].children.clone() {
        min = second_walk(nodes, child, modifier + nodes[index].modifier, depth + 1).min(min);
    }
    min
}

fn third_walk(nodes: &mut [Position], index: usize, offset: f32) {
    nodes[index].y += offset;
    for child in nodes[index].children.clone() {
        third_walk(nodes, child, offset);
    }
}

// ---------------------------------------------------------------------------------------------
// Trigger contexts
// ---------------------------------------------------------------------------------------------

/// A read-only view of the world for the predicates that look around the event position
/// (`location_check` offsets, biome checks). The application implements it over its level.
pub trait BlockSource {
    /// The block state at `pos`, `None` when the chunk is not loaded.
    fn block_at(&self, pos: BlockPos) -> Option<u16>;

    /// The biome id at `pos`, `None` when the chunk is not loaded.
    fn biome_at(&self, pos: BlockPos) -> Option<u32>;

    /// Whether `pos` lies inside a piece of a start of one of `structures`
    /// (`StructureManager.getStructureWithPieceAt`): `Some(true)`/`Some(false)` when
    /// the answer is known (the chunk loaded), `None` to refuse the criterion.
    fn in_structure(&self, pos: BlockPos, structures: &[plank_types::Identifier]) -> Option<bool> {
        let _ = (pos, structures);
        None
    }
}

/// A [`BlockSource`] over loaded chunks, the way the server reads a level for the triggers:
/// blocks of the chunk, biomes through `Level.isLoaded` and the zoom.
pub struct ChunkSource<'a> {
    /// The loaded chunk at a position.
    pub chunk_at: &'a dyn Fn(plank_types::ChunkPos) -> Option<&'a plank_world::Chunk>,
    /// The level's hashed biome seed (`BiomeManager.biomeZoomSeed`).
    pub zoom_seed: i64,
}

impl BlockSource for ChunkSource<'_> {
    fn block_at(&self, pos: BlockPos) -> Option<u16> {
        let chunk = (self.chunk_at)(pos.chunk())?;
        let x = usize::try_from(pos.x.rem_euclid(16)).ok()?;
        let z = usize::try_from(pos.z.rem_euclid(16)).ok()?;
        Some(chunk.block(x, pos.y, z))
    }

    fn biome_at(&self, pos: BlockPos) -> Option<u32> {
        crate::environment::biome_zoom::loaded_biome_in(self.chunk_at, self.zoom_seed, pos)
    }
}

/// What a trigger saw: the facts a call site can supply. Fields a trigger does not use stay
/// at their defaults.
pub struct TriggerContext<'a> {
    /// Every occupied inventory slot (including armor and off hand).
    pub inventory: &'a [ItemStack],
    /// Number of full slots.
    pub slots_full: i32,
    /// Number of empty slots.
    pub slots_empty: i32,
    /// Number of occupied slots.
    pub slots_occupied: i32,
    /// The changed stack of an inventory event.
    pub changed_item: Option<&'a ItemStack>,
    /// The item of an item event.
    pub item: Option<&'a ItemStack>,
    /// The tool of a block event.
    pub tool: Option<&'a ItemStack>,
    /// The position of the event.
    pub position: Vec3,
    /// The dimension name, e.g. `minecraft:overworld`.
    pub dimension: &'a str,
    /// The block state at the position, when the event names one.
    pub block_state: Option<u16>,
    /// Reads blocks and biomes around the event, when the caller has a world.
    pub blocks: Option<&'a dyn BlockSource>,
    /// The entity type of an entity event.
    pub entity_type: Option<&'a str>,
    /// The direct entity type of a damage source (the projectile or the attacker).
    pub direct_entity_type: Option<&'a str>,
    /// The causing entity type of a damage source (the shooter or the attacker).
    pub source_entity_type: Option<&'a str>,
    /// Whether the damage source's causing entity is its direct entity, by identity (both
    /// absent counts as direct): `DamageSource.isDirect`.
    pub damage_is_direct: Option<bool>,
    /// The child of a breeding.
    pub child_type: Option<&'a str>,
    /// The parent of a breeding.
    pub parent_type: Option<&'a str>,
    /// The partner of a breeding.
    pub partner_type: Option<&'a str>,
    /// The recipe of a recipe event.
    pub recipe: Option<&'a str>,
    /// The ingredients of a crafted recipe.
    pub ingredients: &'a [ItemStack],
    /// The dimension left.
    pub from_dimension: Option<&'a str>,
    /// The dimension entered.
    pub to_dimension: Option<&'a str>,
    /// The damage type of a damage event.
    pub damage_type: Option<&'a str>,
    /// The remaining durability of an item event.
    pub durability: Option<i32>,
    /// The loot table of a loot event.
    pub loot_table: Option<&'a str>,
    /// The redstone signal of a target hit.
    pub signal_strength: Option<i32>,
    /// A count (`spear_mobs`).
    pub count: Option<i32>,
    /// A distance (`levitation`, `nether_travel`, ...).
    pub distance: Option<f64>,
    /// A beacon level.
    pub level: Option<i32>,
    /// Bees inside a destroyed nest.
    pub num_bees: Option<i32>,
    /// The player's game mode.
    pub game_mode: Option<GameMode>,
    /// The full fact of the entity involved (type, baby flag, components, equipment),
    /// beside the plain `entity_type` of the older events.
    pub entity_fact: Option<&'a crate::award::EntityFact>,
    /// The victims of an arrow volley or a channelled strike.
    pub victims: &'a [crate::award::EntityFact],
    /// The number of distinct victim entity types of a volley.
    pub unique_entity_types: Option<i32>,
    /// The bystander of a lightning strike.
    pub bystander: Option<&'a crate::award::EntityFact>,
    /// The lightning bolt of a lightning strike.
    pub lightning: Option<&'a crate::award::EntityFact>,
    /// The projectile of a target hit.
    pub projectile: Option<&'a crate::award::EntityFact>,
    /// The source entity of an effects change.
    pub source_fact: Option<&'a crate::award::EntityFact>,
    /// The cause of a fall after an explosion.
    pub cause_fact: Option<&'a crate::award::EntityFact>,
    /// The zombie of a cured zombie villager.
    pub zombie_fact: Option<&'a crate::award::EntityFact>,
    /// The villager a cure produced.
    pub villager_fact: Option<&'a crate::award::EntityFact>,
    /// The full fact of the damage's direct entity.
    pub direct_fact: Option<&'a crate::award::EntityFact>,
    /// The full fact of the damage's causing entity.
    pub damage_source_fact: Option<&'a crate::award::EntityFact>,
    /// The full fact of the player the trigger fired for (equipment, vehicle, looking at).
    pub player_fact: Option<&'a crate::award::EntityFact>,
    /// The player's active effects at an effects change.
    pub effects: &'a [crate::award::EffectFact],
    /// The position a measured distance starts at.
    pub start_position: Option<Vec3>,
    /// The damage before the shield blocking (`dealt`).
    pub damage_dealt: Option<f64>,
    /// The damage after every reduction (`taken`).
    pub damage_taken: Option<f64>,
    /// Whether a shield blocked the hit.
    pub damage_blocked: Option<bool>,
    /// The brewed potion's effect id.
    pub potion: Option<&'a str>,
    /// The levels paid for an enchantment.
    pub enchant_levels: Option<i32>,
    /// The duration in ticks of a levitation.
    pub duration: Option<i32>,
}

impl<'a> TriggerContext<'a> {
    /// An empty context for `dimension` at the origin.
    pub fn new(dimension: &'a str) -> Self {
        Self {
            inventory: &[],
            slots_full: 0,
            slots_empty: 0,
            slots_occupied: 0,
            changed_item: None,
            item: None,
            tool: None,
            position: Vec3::new(0.0, 0.0, 0.0),
            dimension,
            block_state: None,
            blocks: None,
            entity_type: None,
            direct_entity_type: None,
            source_entity_type: None,
            damage_is_direct: None,
            child_type: None,
            parent_type: None,
            partner_type: None,
            recipe: None,
            ingredients: &[],
            from_dimension: None,
            to_dimension: None,
            damage_type: None,
            durability: None,
            loot_table: None,
            signal_strength: None,
            count: None,
            distance: None,
            level: None,
            num_bees: None,
            game_mode: None,
            entity_fact: None,
            victims: &[],
            unique_entity_types: None,
            bystander: None,
            lightning: None,
            projectile: None,
            source_fact: None,
            cause_fact: None,
            zombie_fact: None,
            villager_fact: None,
            direct_fact: None,
            damage_source_fact: None,
            player_fact: None,
            effects: &[],
            start_position: None,
            damage_dealt: None,
            damage_taken: None,
            damage_blocked: None,
            potion: None,
            enchant_levels: None,
            duration: None,
        }
    }
}

impl Criterion {
    /// Whether this criterion's conditions accept what `context` saw.
    #[allow(clippy::too_many_lines)] // one arm per vanilla trigger
    pub fn matches(&self, context: &TriggerContext<'_>) -> bool {
        match self.trigger.as_str() {
            "minecraft:inventory_changed" => match_inventory(&self.conditions, context),
            "minecraft:recipe_unlocked" => context
                .recipe
                .is_some_and(|r| recipe_ids(&self.conditions).any(|x| x == r)),
            "minecraft:recipe_crafted" => {
                context
                    .recipe
                    .is_some_and(|r| recipe_ids(&self.conditions).any(|x| x == r))
                    && match_ingredients(&self.conditions, context.ingredients)
            }
            "minecraft:consume_item"
            | "minecraft:filled_bucket"
            | "minecraft:used_totem"
            | "minecraft:shot_crossbow"
            | "minecraft:fishing_rod_hooked" => {
                match_item_field(self.conditions.get("item"), context.item)
            }
            "minecraft:using_item" => {
                match_item_field(self.conditions.get("item"), context.item)
                    && match_player_entity(self.conditions.get("player"), context)
            }
            "minecraft:brewed_potion" => {
                match_player_entity(self.conditions.get("player"), context)
                    && match_potion_field(self.conditions.get("potion"), context)
            }
            "minecraft:enchanted_item" => {
                match_player_entity(self.conditions.get("player"), context)
                    && match_item_field(self.conditions.get("item"), context.item)
                    && match_bounds(
                        self.conditions.get("levels"),
                        context.enchant_levels.map(f64::from),
                    )
            }
            "minecraft:crafter_recipe_crafted" => {
                match_player_entity(self.conditions.get("player"), context)
                    && context
                        .recipe
                        .is_some_and(|r| recipe_ids(&self.conditions).any(|x| x == r))
                    && match_ingredients(&self.conditions, context.ingredients)
            }
            "minecraft:enter_block" | "minecraft:slide_down_block" => {
                match_block_field(self.conditions.get("blocks"), context.block_state)
                    && match_state_field(self.conditions.get("state"), context.block_state)
            }
            "minecraft:placed_block" | "minecraft:item_used_on_block" => {
                match_location(self.conditions.get("location"), context)
                    && match_terms(self.conditions.get("location"), context)
            }
            "minecraft:location" | "minecraft:villager_trade" | "minecraft:started_riding" => {
                match_player_entity(self.conditions.get("player"), context)
            }
            "minecraft:changed_dimension" => {
                match_id_field(self.conditions.get("from"), context.from_dimension)
                    && match_id_field(self.conditions.get("to"), context.to_dimension)
            }
            "minecraft:player_killed_entity" => {
                match_entity(self.conditions.get("entity"), context)
                    && match_killing_blow(self.conditions.get("killing_blow"), context)
            }
            "minecraft:entity_killed_player"
            | "minecraft:tame_animal"
            | "minecraft:summoned_entity" => match_entity(self.conditions.get("entity"), context),
            "minecraft:bred_animals" => {
                // The parents match in either order (`parent`, `partner` or swapped).
                let child =
                    match_entity_of(self.conditions.get("child"), context, context.child_type);
                let straight =
                    match_entity_of(self.conditions.get("parent"), context, context.parent_type)
                        && match_entity_of(
                            self.conditions.get("partner"),
                            context,
                            context.partner_type,
                        );
                let swapped =
                    match_entity_of(self.conditions.get("parent"), context, context.partner_type)
                        && match_entity_of(
                            self.conditions.get("partner"),
                            context,
                            context.parent_type,
                        );
                child && (straight || swapped)
            }
            "minecraft:player_generates_container_loot" => self
                .conditions
                .get("loot_tables")
                .is_some_and(|v| id_set_contains(v, context.loot_table)),
            "minecraft:player_interacted_with_entity"
            | "minecraft:player_sheared_equipment"
            | "minecraft:thrown_item_picked_up_by_entity"
            | "minecraft:thrown_item_picked_up_by_player"
            | "minecraft:allay_drop_item_on_block" => {
                match_entity(self.conditions.get("entity"), context)
                    && match_item_field(self.conditions.get("item"), context.item)
                    && match_location(self.conditions.get("location"), context)
                    && match_player_entity(self.conditions.get("player"), context)
            }
            "minecraft:killed_by_arrow" => {
                match_victims_distinct(self.conditions.get("victims"), context)
                    && match_bounds(
                        self.conditions.get("unique_entity_types"),
                        context.unique_entity_types.map(f64::from),
                    )
                    && match_item_field(
                        self.conditions.get("fired_from_weapon"),
                        context.tool.or(context.item),
                    )
            }
            "minecraft:channeled_lightning" => {
                match_victims_any(self.conditions.get("victims"), context)
            }
            "minecraft:lightning_strike" => {
                match_entity_fact_of(
                    self.conditions.get("lightning"),
                    context,
                    context.lightning,
                    None,
                ) && match_bystander(self.conditions.get("bystander"), context)
            }
            "minecraft:bee_nest_destroyed" => {
                match_block_field(self.conditions.get("blocks"), context.block_state)
                    && match_state_field(self.conditions.get("state"), context.block_state)
                    && match_item_field(self.conditions.get("item"), context.item)
                    && match_bounds(
                        self.conditions.get("num_bees_inside"),
                        context.num_bees.map(f64::from),
                    )
            }
            "minecraft:item_durability_changed" => {
                match_item_field(self.conditions.get("item"), context.item)
                    && match_bounds(
                        self.conditions.get("durability"),
                        context.durability.map(f64::from),
                    )
            }
            "minecraft:player_hurt_entity" => {
                match_entity(self.conditions.get("entity"), context)
                    && match_damage(self.conditions.get("damage"), context)
            }
            "minecraft:entity_hurt_player" => match_damage(self.conditions.get("damage"), context),
            "minecraft:target_hit" => {
                match_bounds(
                    self.conditions.get("signal_strength"),
                    context.signal_strength.map(f64::from),
                ) && match_entity_fact_of(
                    self.conditions.get("projectile"),
                    context,
                    context.projectile,
                    None,
                )
            }
            "minecraft:spear_mobs" => {
                match_bounds(self.conditions.get("count"), context.count.map(f64::from))
            }
            "minecraft:used_ender_eye" => match_distance_trigger(&self.conditions, context, false),
            "minecraft:levitation" => match_distance_trigger(&self.conditions, context, true),
            "minecraft:nether_travel"
            | "minecraft:fall_from_height"
            | "minecraft:ride_entity_in_lava" => {
                match_distance_trigger(&self.conditions, context, false)
            }
            "minecraft:fall_after_explosion" => {
                match_distance_trigger(&self.conditions, context, false)
                    && match_entity_fact_of(
                        self.conditions.get("cause"),
                        context,
                        context.cause_fact,
                        None,
                    )
            }
            "minecraft:construct_beacon" => {
                match_bounds(self.conditions.get("level"), context.level.map(f64::from))
            }
            "minecraft:effects_changed" => {
                match_player_entity(self.conditions.get("player"), context)
                    && match_effects_field(self.conditions.get("effects"), context)
                    && match_entity_fact_of(
                        self.conditions.get("source"),
                        context,
                        context.source_fact,
                        None,
                    )
            }
            "minecraft:hero_of_the_village"
            | "minecraft:slept_in_bed"
            | "minecraft:avoid_vibration"
            | "minecraft:cured_zombie_villager"
            | "minecraft:kill_mob_near_sculk_catalyst" => {
                // Conditions that need state Plank does not pass (potion contents, entity
                // predicates of a rider) are not evaluated: an empty condition always holds.
                self.conditions
                    .as_object()
                    .is_some_and(serde_json::Map::is_empty)
            }
            "minecraft:tick" => true,
            "minecraft:impossible" => false,
            _ => self
                .conditions
                .as_object()
                .is_some_and(serde_json::Map::is_empty),
        }
    }
}

fn match_inventory(conditions: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(object) = conditions.as_object() else {
        return false;
    };
    if let Some(slots) = object.get("slots")
        && (!match_bounds(
            slots.get("occupied"),
            Some(f64::from(context.slots_occupied)),
        ) || !match_bounds(slots.get("full"), Some(f64::from(context.slots_full)))
            || !match_bounds(slots.get("empty"), Some(f64::from(context.slots_empty))))
    {
        return false;
    }
    let items = object
        .get("items")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice);
    match items {
        [] => true,
        [only] => context
            .changed_item
            .is_some_and(|stack| match_item_predicate(only, stack)),
        many => {
            let mut remaining = many.to_vec();
            for stack in context.inventory {
                if remaining.is_empty() {
                    return true;
                }
                if !stack.is_empty() {
                    remaining.retain(|predicate| !match_item_predicate(predicate, stack));
                }
            }
            remaining.is_empty()
        }
    }
}

/// `RecipeCraftedTrigger.matches`: each ingredient predicate consumes a distinct
/// stack from the used ingredients (the pot's four sherds need four sherd stacks).
fn match_ingredients(conditions: &Value, ingredients: &[ItemStack]) -> bool {
    let Some(list) = conditions.get("ingredients").and_then(Value::as_array) else {
        return true;
    };
    let mut remaining: Vec<&ItemStack> = ingredients.iter().collect();
    list.iter().all(|predicate| {
        let Some(found) = remaining
            .iter()
            .position(|stack| match_item_predicate(predicate, stack))
        else {
            return false;
        };
        remaining.remove(found);
        true
    })
}

/// The recipe ids a `recipe_unlocked`/`recipe_crafted` condition names (a string or a list).
fn recipe_ids(conditions: &Value) -> impl Iterator<Item = &str> {
    let value = conditions.get("recipes");
    let single = value.and_then(Value::as_str);
    let list = value
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice);
    single
        .into_iter()
        .chain(list.iter().filter_map(Value::as_str))
}

/// The item ids an item predicate can accept (items and tags expanded).
fn item_predicate_ids(predicate: &Value) -> Vec<ItemId> {
    let Some(items) = predicate.get("items") else {
        return Vec::new();
    };
    holder_set_items(items)
}

fn holder_set_items(value: &Value) -> Vec<ItemId> {
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                plank_data::tags::registry_tag("minecraft:item", tag).map_or_default(|tag| {
                    tag.ids
                        .iter()
                        .filter_map(|&id| ItemId::from_raw(id))
                        .collect()
                })
            } else {
                ItemId::from_name(id).into_iter().collect()
            }
        }
        Value::Array(list) => list.iter().flat_map(holder_set_items).collect(),
        _ => Vec::new(),
    }
}

/// `PotionsPredicate`: a potion id (or holder set of them) against the brewed potion.
fn match_potion_field(field: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    match field {
        None => true,
        Some(value) => context
            .potion
            .is_some_and(|potion| id_set_contains(value, Some(potion))),
    }
}

fn match_item_field(field: Option<&Value>, stack: Option<&ItemStack>) -> bool {
    match field {
        None => true,
        Some(predicate) => stack.is_some_and(|stack| match_item_predicate(predicate, stack)),
    }
}

/// An item predicate: `items` (item or tag set), `count` (bounds) and `components`/
/// `predicates` (data component matchers). The component matchers are not evaluated: a
/// predicate that has them fails rather than matching every component.
pub fn match_item_predicate(predicate: &Value, stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return false;
    }
    let Value::Object(object) = predicate else {
        return false;
    };
    if let Some(items) = object.get("items")
        && !holder_set_items(items).contains(&stack.item())
    {
        return false;
    }
    if !match_bounds(object.get("count"), Some(f64::from(stack.count()))) {
        return false;
    }
    // Exact component matchers (`DataComponentExactPredicate`): the damage value the
    // vanilla data reads here (a repaired wolf armor has damage 0), the ominous
    // banner's exact pattern layers and item name; every other component refuses.
    if let Some(components) = object.get("components")
        && let Some(components) = components.as_object()
    {
        for (name, expected) in components {
            let ok = match name.as_str() {
                "minecraft:damage" => expected
                    .as_i64()
                    .is_some_and(|damage| i64::from(stack.damage()) == damage),
                "minecraft:banner_patterns" => match_banner_patterns(expected, stack),
                "minecraft:item_name" => match_item_name(expected, stack),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    } else if object.contains_key("components") {
        return false;
    }
    // Sub-predicates: the enchantments matcher (an enchantment id or tag at a level
    // range) and the jukebox-playable matcher (any song, or a named song set); every
    // other sub-predicate refuses.
    if let Some(predicates) = object.get("predicates")
        && let Some(predicates) = predicates.as_object()
    {
        for (name, value) in predicates {
            let ok = match strip_namespace(name) {
                "enchantments" => match_enchantments(value, stack),
                "jukebox_playable" => match_jukebox_playable(value, stack),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    } else if object.contains_key("predicates") {
        return false;
    }
    true
}

/// `minecraft:banner_patterns` exact: the stack's layers equal the predicate's, in
/// order (pattern id and dye color name each).
fn match_banner_patterns(expected: &Value, stack: &ItemStack) -> bool {
    let Some(ComponentValue::BannerPatterns(layers)) = stack.get(ComponentType::BANNER_PATTERNS)
    else {
        return false;
    };
    let Some(list) = expected.as_array() else {
        return false;
    };
    list.len() == layers.len()
        && list.iter().zip(layers.iter()).all(|(entry, layer)| {
            let pattern = match &layer.pattern {
                plank_items::registry::Holder::Reference(reference) => reference.name(),
                plank_items::registry::Holder::Direct(_) => "",
            };
            entry.get("pattern").and_then(Value::as_str) == Some(pattern)
                && entry.get("color").and_then(Value::as_str) == Some(layer.color.name())
        })
}

/// `minecraft:item_name` exact, for the plain translatable form the vanilla data
/// uses (`{"translate": key}` with no fallback, args or style): the stack's name
/// component is exactly that translation.
fn match_item_name(expected: &Value, stack: &ItemStack) -> bool {
    let Some(object) = expected.as_object() else {
        return false;
    };
    if object.len() != 1 {
        return false;
    }
    let Some(key) = object.get("translate").and_then(Value::as_str) else {
        return false;
    };
    let Some(ComponentValue::Text(text)) = stack.get(ComponentType::ITEM_NAME) else {
        return false;
    };
    let Some(component) = text.component() else {
        return false;
    };
    component.content
        == Content::Translatable {
            key: key.to_owned(),
            args: Vec::new(),
            fallback: None,
        }
        && component.style == plank_types::text::Style::default()
        && component.extra.is_empty()
}

/// `JukeboxPlayablePredicate`: the stack carries a `jukebox_playable` component; a
/// `song` set, when present, must contain its song.
fn match_jukebox_playable(value: &Value, stack: &ItemStack) -> bool {
    let Some(ComponentValue::Ref(song_id)) = stack.get(ComponentType::JUKEBOX_PLAYABLE) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    match object.get("song") {
        None => object.is_empty(),
        Some(song) => {
            let Some(registry) = plank_data::registry::synced_registry("minecraft:jukebox_song")
            else {
                return false;
            };
            let Some(&name) = registry.entries.get(*song_id as usize) else {
                return false;
            };
            id_set_contains(song, Some(name))
        }
    }
}

/// `EnchantmentPredicate`s: each entry's enchantment (id, tag or list) present on the
/// stack within its level bounds.
fn match_enchantments(value: &Value, stack: &ItemStack) -> bool {
    let Some(list) = value.as_array() else {
        return false;
    };
    let present = crate::enchant::item_enchantments(stack);
    list.iter().all(|entry| {
        let Some(entry) = entry.as_object() else {
            return false;
        };
        let wanted = entry.get("enchantments");
        let levels = entry.get("levels");
        present.iter().any(|(enchantment, level)| {
            let named = match wanted {
                Some(Value::String(id)) => {
                    if let Some(tag) = id.strip_prefix('#') {
                        plank_data::tags::registry_tag("minecraft:enchantment", tag)
                            .is_some_and(|tag| tag.contains(enchantment.id))
                    } else {
                        enchantment.key == id
                    }
                }
                Some(Value::Array(ids)) => ids
                    .iter()
                    .any(|id| id.as_str().is_some_and(|name| name == enchantment.key)),
                _ => false,
            };
            named && match_bounds(levels, Some(f64::from(*level)))
        })
    })
}

fn match_block_field(field: Option<&Value>, state: Option<u16>) -> bool {
    match field {
        None => true,
        Some(value) => state.is_some_and(|state| match_holder_set_block(value, state)),
    }
}

fn match_holder_set_block(value: &Value, state: u16) -> bool {
    let Some(block) = plank_data::blocks::block_of_state(state) else {
        return false;
    };
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                let Some(index) = plank_data::blocks::block_index(state) else {
                    return false;
                };
                plank_data::tags::registry_tag("minecraft:block", tag)
                    .is_some_and(|tag| tag.contains(u32::try_from(index).unwrap_or(u32::MAX)))
            } else {
                block.name == id
            }
        }
        Value::Array(list) => list.iter().any(|v| match_holder_set_block(v, state)),
        _ => false,
    }
}

fn match_id_field(field: Option<&Value>, actual: Option<&str>) -> bool {
    match field {
        None => true,
        Some(value) => match actual {
            Some(actual) => id_set_contains(value, Some(actual)),
            None => false,
        },
    }
}

fn id_set_contains(value: &Value, actual: Option<&str>) -> bool {
    let Some(actual) = actual else {
        return false;
    };
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                // Tags of non-item registries are matched by their resolved entries when a
                // registry name is known; the callers that need this pass plain ids.
                let _ = tag;
                false
            } else {
                id == actual
            }
        }
        Value::Array(list) => list.iter().any(|v| id_set_contains(v, Some(actual))),
        _ => false,
    }
}

/// `MinMaxBounds`: a number, `{"min": .., "max": ..}`, or `{}` for any.
fn match_bounds(value: Option<&Value>, actual: Option<f64>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let Some(actual) = actual else {
        return false;
    };
    match value {
        Value::Number(number) => number.as_f64() == Some(actual),
        Value::Object(object) => {
            let min = object.get("min").and_then(Value::as_f64);
            let max = object.get("max").and_then(Value::as_f64);
            min.is_none_or(|min| actual >= min) && max.is_none_or(|max| actual <= max)
        }
        Value::Array(pair) if pair.len() == 2 => {
            let min = pair[0].as_f64();
            let max = pair[1].as_f64();
            min.is_none_or(|min| actual >= min) && max.is_none_or(|max| actual <= max)
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Entity, location and term predicates
// ---------------------------------------------------------------------------------------------

fn strip_namespace(key: &str) -> &str {
    key.strip_prefix("minecraft:").unwrap_or(key)
}

fn match_entity(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    match_entity_fact_of(predicate, context, context.entity_fact, context.entity_type)
}

fn match_player_entity(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    match_entity_fact_of(
        predicate,
        context,
        context.player_fact,
        Some("minecraft:player"),
    )
}

fn match_entity_of(
    predicate: Option<&Value>,
    context: &TriggerContext<'_>,
    entity_type: Option<&str>,
) -> bool {
    match_entity_fact_of(predicate, context, None, entity_type)
}

/// An entity predicate against a full entity fact, or a bare type when the event carried
/// only one. A predicate with neither fact nor type still reads location facts from the
/// context (a dimension-only player predicate), with an empty type that matches nothing.
fn match_entity_fact_of(
    predicate: Option<&Value>,
    context: &TriggerContext<'_>,
    fact: Option<&crate::award::EntityFact>,
    fallback_type: Option<&str>,
) -> bool {
    let Some(predicate) = predicate else {
        return true;
    };
    let Value::Object(object) = predicate else {
        return false;
    };
    // `{"type": "minecraft:entity_properties", "entity": "this", "predicate": {...}}`
    let inner = if object.get("type").and_then(Value::as_str) == Some("minecraft:entity_properties")
    {
        match object.get("predicate") {
            Some(Value::Object(inner)) => inner,
            _ => return true,
        }
    } else {
        object
    };
    let owned;
    let fact = if let Some(fact) = fact {
        fact
    } else {
        owned = crate::award::EntityFact::of(fallback_type.unwrap_or(""));
        &owned
    };
    // Term combinators (`inverted`, `all_of`, `any_of`) over sub-predicates of this entity.
    if matches!(
        object
            .get("type")
            .and_then(Value::as_str)
            .map(strip_namespace),
        Some("inverted" | "all_of" | "any_of")
    ) {
        return match_terms_fact(Some(predicate), context, Some(fact));
    }
    match_entity_object(inner, context, fact)
}

fn match_entity_object(
    inner: &serde_json::Map<String, Value>,
    context: &TriggerContext<'_>,
    fact: &crate::award::EntityFact,
) -> bool {
    for (key, value) in inner {
        let key = strip_namespace(key);
        let ok = match key {
            "entity_type" => match_holder_set_entity(value, &fact.entity_type),
            "location" => match_entity_location(value, context, fact),
            "distance" => match_entity_distance(value, context, fact),
            "equipment" => match_equipment_fact(value, fact),
            "stepping_on" => match_stepping_on(value, fact),
            "vehicle" => {
                let vehicle = crate::award::EntityFact {
                    entity_type: fact.vehicle_type.clone().unwrap_or_default(),
                    passenger_type: fact.passenger_type.clone(),
                    ..crate::award::EntityFact::default()
                };
                match_entity_fact_of(Some(value), context, Some(&vehicle), None)
            }
            "passenger" => {
                let passenger =
                    crate::award::EntityFact::of(fact.passenger_type.as_deref().unwrap_or(""));
                match_entity_fact_of(Some(value), context, Some(&passenger), None)
            }
            "components" => match_entity_components(value, fact),
            "flags" => match_entity_flags(value, fact),
            "type_specific/player" => match_player_specific_fact(value, context, fact),
            "type_specific/lightning" => match_lightning_specific(value, fact),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `KilledByArrowTrigger`'s victims: each predicate takes a distinct victim.
fn match_victims_distinct(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(value) = predicate else {
        return true;
    };
    let Some(list) = value.as_array() else {
        return false;
    };
    let mut remaining: Vec<&crate::award::EntityFact> = context.victims.iter().collect();
    for victim_predicate in list {
        let Some(position) = remaining.iter().position(|fact| {
            match_entity_fact_of(Some(victim_predicate), context, Some(fact), None)
        }) else {
            return false;
        };
        remaining.remove(position);
    }
    true
}

/// `ChanneledLightningTrigger`'s victims: each predicate needs some matching victim.
fn match_victims_any(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(value) = predicate else {
        return true;
    };
    let Some(list) = value.as_array() else {
        return false;
    };
    list.iter().all(|victim_predicate| {
        context
            .victims
            .iter()
            .any(|fact| match_entity_fact_of(Some(victim_predicate), context, Some(fact), None))
    })
}

/// `LightningStrikeTrigger`'s bystander: some entity around the bolt matches.
fn match_bystander(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(value) = predicate else {
        return true;
    };
    context
        .victims
        .iter()
        .any(|fact| match_entity_fact_of(Some(value), context, Some(fact), None))
        || context
            .bystander
            .is_some_and(|fact| match_entity_fact_of(Some(value), context, Some(fact), None))
}

fn match_holder_set_entity(value: &Value, entity: &str) -> bool {
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                let Some(id) = plank_data::entities::entity_type_id(entity) else {
                    return false;
                };
                plank_data::tags::registry_tag("minecraft:entity_type", tag)
                    .is_some_and(|tag| tag.contains(u32::from(id)))
            } else {
                id == entity
            }
        }
        Value::Array(list) => list.iter().any(|v| match_holder_set_entity(v, entity)),
        _ => false,
    }
}

/// A `DistancePredicate` (`x`, `y`, `z`, `horizontal`, `absolute`) against a delta.
fn match_distance_predicate(value: &Value, dx: f64, dy: f64, dz: f64) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    for (key, bounds) in object {
        let key = strip_namespace(key);
        let actual = match key {
            "x" => dx.abs(),
            "y" => dy.abs(),
            "z" => dz.abs(),
            "horizontal" => (dx * dx + dz * dz).sqrt(),
            "absolute" => (dx * dx + dy * dy + dz * dz).sqrt(),
            _ => return false,
        };
        if !match_bounds(Some(bounds), Some(actual)) {
            return false;
        }
    }
    true
}

fn match_entity_distance(
    value: &Value,
    context: &TriggerContext<'_>,
    fact: &crate::award::EntityFact,
) -> bool {
    let delta = fact.distance_delta.or_else(|| {
        fact.position.map(|pos| {
            Vec3::new(
                pos.x - context.position.x,
                pos.y - context.position.y,
                pos.z - context.position.z,
            )
        })
    });
    delta.is_some_and(|d| match_distance_predicate(value, d.x, d.y, d.z))
}

fn match_entity_location(
    value: &Value,
    context: &TriggerContext<'_>,
    fact: &crate::award::EntityFact,
) -> bool {
    let pos = fact.position.unwrap_or(context.position);
    let mut local = TriggerContext::new(context.dimension);
    local.position = pos;
    local.blocks = context.blocks;
    local.inventory = context.inventory;
    local.block_state = context
        .blocks
        .and_then(|blocks| blocks.block_at(block_pos(pos)))
        .or(if pos == context.position {
            context.block_state
        } else {
            None
        });
    match_location_predicate(value, &local)
}

fn match_equipment_fact(value: &Value, fact: &crate::award::EntityFact) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.iter().all(|(slot, predicate)| {
        fact.equipment(slot)
            .is_some_and(|stack| match_item_predicate(predicate, stack))
    })
}

fn match_stepping_on(value: &Value, fact: &crate::award::EntityFact) -> bool {
    // Vanilla `EntityPredicate.SteppingOnPredicate`: the entity must be on the ground.
    let block = value.get("block").unwrap_or(value);
    fact.on_ground == Some(true) && match_block_predicate(block, fact.stepping_on)
}

fn match_entity_components(value: &Value, fact: &crate::award::EntityFact) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.iter().all(|(name, expected)| {
        let Some(expected) = expected.as_str() else {
            return false;
        };
        fact.components
            .iter()
            .any(|(key, actual)| key == name && actual == expected)
    })
}

fn match_entity_flags(value: &Value, fact: &crate::award::EntityFact) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.iter().all(|(key, expected)| {
        let key = strip_namespace(key);
        match (key, expected.as_bool()) {
            ("is_baby", Some(expected)) => fact.is_baby == Some(expected),
            _ => false,
        }
    })
}

fn match_lightning_specific(value: &Value, fact: &crate::award::EntityFact) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object.iter().all(|(key, expected)| {
        strip_namespace(key) == "blocks_set_on_fire"
            && fact.blocks_set_on_fire == expected.as_i64().and_then(|n| i32::try_from(n).ok())
    })
}

fn match_player_specific_fact(
    value: &Value,
    context: &TriggerContext<'_>,
    fact: &crate::award::EntityFact,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    for (key, value) in object {
        let key = strip_namespace(key);
        let ok = match key {
            "looking_at" => {
                let looked =
                    crate::award::EntityFact::of(fact.looking_at_type.as_deref().unwrap_or(""));
                match_entity_fact_of(Some(value), context, Some(&looked), None)
            }
            "game_mode" | "gamemode" => match value {
                Value::String(name) => context
                    .game_mode
                    .is_some_and(|mode| game_mode_name(mode) == name),
                Value::Array(list) => context.game_mode.is_some_and(|mode| {
                    list.iter()
                        .any(|v| v.as_str() == Some(game_mode_name(mode)))
                }),
                _ => false,
            },
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn game_mode_name(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "survival",
        GameMode::Creative => "creative",
        GameMode::Adventure => "adventure",
        GameMode::Spectator => "spectator",
    }
}

fn match_location(predicate: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    match predicate {
        None => true,
        Some(value) => {
            if value.get("type").is_some() {
                match_terms(Some(value), context)
            } else {
                match_location_predicate(value, context)
            }
        }
    }
}

fn match_location_predicate(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    for (key, value) in object {
        let key = strip_namespace(key);
        let ok = match key {
            "position" => match_position(value, context.position),
            "dimension" => id_set_contains(value, Some(context.dimension)),
            "block" => match_block_predicate(value, context.block_state),
            "fluid" => match_fluid_predicate(value, context),
            "biomes" => match_biomes(value, context),
            "structures" => match_structures(value, context),
            "smokey" => match_smokey(value, context),
            "terms" => match_terms(Some(value), context),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `LocationPredicate.structures`: a holder set (one id, a `#tag`, or a list of them)
/// resolved to structure ids, answered by the source's piece lookup.
fn match_structures(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(blocks) = context.blocks else {
        return false;
    };
    let mut wanted: Vec<plank_types::Identifier> = Vec::new();
    collect_structures(value, &mut wanted)
        && blocks.in_structure(block_pos(context.position), &wanted) == Some(true)
}

/// Resolves one structures holder-set value (an id, a `#tag`, or a list) into ids.
fn collect_structures(value: &Value, wanted: &mut Vec<plank_types::Identifier>) -> bool {
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                let Some(tag) = plank_data::tags::registry_tag("minecraft:structure", tag) else {
                    return false;
                };
                for &network_id in tag.ids {
                    let Some(name) =
                        plank_items::registry::entry_of("minecraft:structure", network_id)
                    else {
                        continue;
                    };
                    if let Ok(identifier) = plank_types::Identifier::parse(name) {
                        wanted.push(identifier);
                    }
                }
                true
            } else {
                plank_types::Identifier::parse(id)
                    .map(|identifier| wanted.push(identifier))
                    .is_ok()
            }
        }
        Value::Array(list) => list.iter().all(|item| collect_structures(item, wanted)),
        _ => false,
    }
}

/// `LocationPredicate.smokey`: the position is smokey (or not) exactly as
/// `CampfireBlock.isSmokeyPos` reads it; an unloaded read refuses the criterion.
fn match_smokey(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(want) = value.as_bool() else {
        return false;
    };
    let Some(blocks) = context.blocks else {
        return false;
    };
    is_smokey_pos(blocks, block_pos(context.position)) == Some(want)
}

/// `CampfireBlock.isSmokeyPos`: the first lit campfire within five blocks below, unless
/// a smoke-blocking block intervenes (then only the block below the blocker counts).
fn is_smokey_pos(blocks: &dyn BlockSource, pos: BlockPos) -> Option<bool> {
    use crate::blocks::support::{is_lit_campfire, smoke_blocked};
    for i in 1..=5 {
        let check_pos = BlockPos::new(pos.x, pos.y - i, pos.z);
        let state = blocks.block_at(check_pos)?;
        if is_lit_campfire(state) {
            return Some(true);
        }
        if smoke_blocked(state) {
            let below = BlockPos::new(pos.x, pos.y - i - 1, pos.z);
            return Some(blocks.block_at(below).is_some_and(is_lit_campfire));
        }
    }
    Some(false)
}

fn match_position(value: &Value, pos: Vec3) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    match_bounds(object.get("x"), Some(pos.x))
        && match_bounds(object.get("y"), Some(pos.y))
        && match_bounds(object.get("z"), Some(pos.z))
}

/// `StatePropertiesPredicate`: each named property of the block state must match.
fn match_state_field(field: Option<&Value>, state: Option<u16>) -> bool {
    let Some(field) = field else {
        return true;
    };
    let Some(state) = state else {
        return false;
    };
    let Some(properties) = field.as_object() else {
        return false;
    };
    for (name, expected) in properties {
        let actual = plank_data::blocks::property_of(state, name);
        let expected = match expected {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => return false,
        };
        if actual != Some(expected.as_str()) {
            return false;
        }
    }
    true
}

/// `DistanceTrigger` and friends: the player predicate, the start position's location
/// predicate, the distance from the start to the player, and (levitation) the duration.
fn match_distance_trigger(
    conditions: &Value,
    context: &TriggerContext<'_>,
    with_duration: bool,
) -> bool {
    if !match_player_entity(conditions.get("player"), context) {
        return false;
    }
    if let Some(start_predicate) = conditions.get("start_position")
        && !match_start_position(start_predicate, context)
    {
        return false;
    }
    if conditions.get("distance").is_some()
        && !match_measured_distance(conditions.get("distance"), context)
    {
        return false;
    }
    !with_duration || match_bounds(conditions.get("duration"), context.duration.map(f64::from))
}

fn match_start_position(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(start) = context.start_position else {
        return false;
    };
    let mut local = TriggerContext::new(context.dimension);
    local.position = start;
    local.blocks = context.blocks;
    local.inventory = context.inventory;
    local.block_state = context
        .blocks
        .and_then(|blocks| blocks.block_at(block_pos(start)))
        .or(if start == context.position {
            context.block_state
        } else {
            None
        });
    match_location_predicate(value, &local)
}

fn match_measured_distance(field: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(field) = field else {
        return true;
    };
    if let Some(start) = context.start_position {
        let dx = context.position.x - start.x;
        let dy = context.position.y - start.y;
        let dz = context.position.z - start.z;
        return match_distance_predicate(field, dx, dy, dz);
    }
    // The legacy scalar distance of an event that carried no start position.
    match_bounds(field.get("absolute").or(Some(field)), context.distance)
}

/// `MobEffectsPredicate`: every named effect present, within its amplifier, duration,
/// ambient and visible bounds.
fn match_effects_field(field: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(field) = field else {
        return true;
    };
    let Some(object) = field.as_object() else {
        return false;
    };
    object.iter().all(|(effect_id, predicate)| {
        let Some(instance) = context
            .effects
            .iter()
            .find(|effect| effect.effect == *effect_id)
        else {
            return false;
        };
        let Some(predicate) = predicate.as_object() else {
            return false;
        };
        predicate
            .iter()
            .all(|(key, expected)| match strip_namespace(key) {
                "amplifier" => match_bounds(Some(expected), Some(f64::from(instance.amplifier))),
                "duration" => match_bounds(Some(expected), Some(f64::from(instance.duration))),
                "ambient" => expected.as_bool() == Some(instance.ambient),
                "visible" => expected.as_bool() == Some(instance.visible),
                _ => false,
            })
    })
}

fn match_block_predicate(value: &Value, state: Option<u16>) -> bool {
    let Some(state) = state else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    if let Some(blocks) = object.get("blocks") {
        if let Value::Array(list) = blocks {
            if !list.iter().any(|v| match_holder_set_block(v, state)) {
                return false;
            }
        } else if !match_holder_set_block(blocks, state) {
            return false;
        }
    }
    if let Some(Value::Object(properties)) = object.get("state") {
        for (name, expected) in properties {
            let actual = plank_data::blocks::property_of(state, name);
            let expected = match expected {
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Number(n) => n.to_string(),
                _ => return false,
            };
            if actual != Some(expected.as_str()) {
                return false;
            }
        }
    }
    object.get("nbt").is_none()
}

/// `FluidPredicate`: `fluids` (a fluid name, a `#tag` or a list of them) and `state`
/// (the fluid state's properties, `level` and `falling`). 26.3 has separate source and
/// flowing fluid types, 26.4 one water and one lava type with a level.
fn match_fluid_predicate(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let Some(block_state) = context.block_state else {
        return false;
    };
    let fluid = crate::fluids::state::fluid_state(block_state);
    for (key, value) in object {
        let ok = match key.as_str() {
            "fluids" => match_fluid_set(value, fluid),
            "state" => match_fluid_state(value, fluid),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// `FluidState.is(HolderSet<Fluid>)`: any holder of the set (a name, a tag or a list).
fn match_fluid_set(value: &Value, fluid: crate::fluids::state::FluidState) -> bool {
    match value {
        Value::String(name) => match_fluid_name(name, fluid),
        Value::Array(list) => list.iter().any(|entry| match_fluid_set(entry, fluid)),
        _ => false,
    }
}

fn match_fluid_name(name: &str, fluid: crate::fluids::state::FluidState) -> bool {
    let source = fluid.amount == crate::fluids::state::AMOUNT_FULL && !fluid.falling;
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    if let Some(tag) = name.strip_prefix('#') {
        // The tag ids are canonical and hold both 26.3 water (or lava) ids, so a tag
        // matches the fluid type, source or flowing.
        let Some(tag) = plank_data::tags::registry_tag("minecraft:fluid", tag) else {
            return false;
        };
        let Some(registry) = plank_data::registry::static_registry("minecraft:fluid") else {
            return false;
        };
        return tag.ids.iter().any(|&id| {
            registry
                .entries
                .get(id as usize)
                .is_some_and(|entry| fluid_type_matches(entry, fluid))
        });
    }
    match name {
        // 26.3's source types need a source state; 26.4's fluid types match any level.
        "minecraft:water" | "minecraft:lava" => {
            fluid_type_matches(name, fluid) && (modern || source)
        }
        "minecraft:flowing_water" => {
            !modern && fluid_type_matches("minecraft:water", fluid) && !source
        }
        "minecraft:flowing_lava" => {
            !modern && fluid_type_matches("minecraft:lava", fluid) && !source
        }
        "minecraft:empty" => fluid.fluid == crate::fluids::EMPTY,
        _ => false,
    }
}

fn fluid_type_matches(name: &str, fluid: crate::fluids::state::FluidState) -> bool {
    match name {
        "minecraft:water" => fluid.fluid == crate::fluids::WATER,
        "minecraft:lava" => fluid.fluid == crate::fluids::LAVA,
        "minecraft:empty" => fluid.fluid == crate::fluids::EMPTY,
        _ => false,
    }
}

/// `StatePropertiesPredicate` over a fluid state: each named property must exist on the
/// fluid's type and match exactly or within `min`/`max` (`StatePropertiesPredicate`.
/// `PropertyMatcher.match`: an unknown property is false).
///
/// The property sets are the official ones: 26.3's source (water, lava) has only
/// `falling`, its flowing fluids have `level` and `falling`; 26.4's `FlowingFluid` has
/// `source` and `level` and no `falling`. The empty fluid has no property.
fn match_fluid_state(value: &Value, fluid: crate::fluids::state::FluidState) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let modern = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
    if fluid.fluid == crate::fluids::EMPTY {
        // No property exists, so any named one is false.
        return object.is_empty();
    }
    let source = fluid.amount == crate::fluids::state::AMOUNT_FULL && !fluid.falling;
    for (name, matcher) in object {
        let ok = match (modern, name.as_str()) {
            // 26.3: `falling` on both types, `level` only on a flowing one.
            (false, "falling") => match_boolean(matcher, fluid.falling),
            (false, "level") if !source => match_level(matcher, fluid.amount),
            // 26.4: `source` and `level`; no `falling`.
            (true, "level") => match_level(matcher, fluid.amount),
            (true, "source") => match_boolean(matcher, source),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// A `level` matcher: an exact value or a `min`/`max` range. The values are `1` to `8` as
/// the property writes them; any other text (also as a bound) matches nothing.
fn match_level(value: &Value, actual: u8) -> bool {
    // `IntegerProperty.getValue` is `Integer.parseInt`, so "08" and "+8" are 8.
    let legal =
        |text: &str| -> Option<i32> { text.parse::<i32>().ok().filter(|v| (1..=8).contains(v)) };
    match_number(value, i32::from(actual), legal)
}

/// A `falling`/`source` matcher: `true` or `false`, exact or as a `min`/`max` range
/// (`false < true`).
fn match_boolean(value: &Value, actual: bool) -> bool {
    let legal = |text: &str| -> Option<i32> {
        match text {
            "false" => Some(0),
            "true" => Some(1),
            _ => None,
        }
    };
    match_number(value, i32::from(actual), legal)
}

/// An exact value matcher (a string) or a `min`/`max` range object; a text no `legal`
/// accepts makes the match false.
fn match_number(value: &Value, actual: i32, legal: impl Fn(&str) -> Option<i32>) -> bool {
    match value {
        Value::String(text) => legal(text) == Some(actual),
        Value::Object(range) => {
            let bound = |key: &str| -> Option<Option<i32>> {
                match range.get(key) {
                    Some(Value::String(text)) => legal(text).map(Some),
                    None => Some(None),
                    _ => None,
                }
            };
            let (Some(min), Some(max)) = (bound("min"), bound("max")) else {
                return false;
            };
            min.is_none_or(|min| actual >= min) && max.is_none_or(|max| actual <= max)
        }
        _ => false,
    }
}

fn match_biomes(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(blocks) = context.blocks else {
        return false;
    };
    let Some(biome) = blocks.biome_at(block_pos(context.position)) else {
        return false;
    };
    let biome_name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|r| r.entries.get(biome as usize))
        .copied();
    match value {
        Value::String(id) => {
            if let Some(tag) = id.strip_prefix('#') {
                plank_data::tags::registry_tag("minecraft:worldgen/biome", tag)
                    .is_some_and(|tag| tag.contains(biome))
            } else {
                biome_name == Some(id.as_str())
            }
        }
        Value::Array(list) => list.iter().any(|v| match_biomes(v, context)),
        _ => false,
    }
}

fn block_pos(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation)] // world coordinates fit in i32
    BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    )
}

/// The predicate terms of a block event (`all_of`, `any_of`, `inverted`, `location_check`,
/// `match_tool`, `match_block`, ...).
fn match_terms(value: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    match_terms_fact(value, context, context.player_fact.or(context.entity_fact))
}

fn match_terms_fact(
    value: Option<&Value>,
    context: &TriggerContext<'_>,
    fact: Option<&crate::award::EntityFact>,
) -> bool {
    let Some(value) = value else {
        return true;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    let kind = object
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("minecraft:all_of");
    match strip_namespace(kind) {
        "all_of" => object
            .get("terms")
            .and_then(Value::as_array)
            .is_none_or(|terms| terms.iter().all(|term| match_one_term(term, context, fact))),
        "any_of" => object
            .get("terms")
            .and_then(Value::as_array)
            .is_some_and(|terms| terms.iter().any(|term| match_one_term(term, context, fact))),
        "inverted" => !match_one_term(object.get("term").unwrap_or(&Value::Null), context, fact),
        _ => match_one_term(value, context, fact),
    }
}

fn match_one_term(
    term: &Value,
    context: &TriggerContext<'_>,
    fact: Option<&crate::award::EntityFact>,
) -> bool {
    let Some(object) = term.as_object() else {
        return false;
    };
    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
    match strip_namespace(kind) {
        "location_check" => {
            let offset_of = |key: &str| {
                object.get(key).and_then(Value::as_i64).map_or(0, |v| {
                    i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX })
                })
            };
            let offset = BlockPos::new(
                offset_of("offsetX"),
                offset_of("offsetY"),
                offset_of("offsetZ"),
            );
            let base = block_pos(context.position);
            let pos = BlockPos::new(
                base.x.wrapping_add(offset.x),
                base.y.wrapping_add(offset.y),
                base.z.wrapping_add(offset.z),
            );
            let state = context.blocks.and_then(|blocks| blocks.block_at(pos));
            let predicate = object.get("predicate").cloned().unwrap_or_default();
            let local = TriggerContext {
                block_state: state,
                position: Vec3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)),
                blocks: context.blocks,
                ..TriggerContext::new(context.dimension)
            };
            match_location_predicate(&predicate, &local)
        }
        "match_tool" => object.get("predicate").is_some_and(|predicate| {
            context
                .tool
                .or(context.item)
                .is_some_and(|stack| match_item_predicate(predicate, stack))
        }),
        "match_block" => object.get("blocks").is_some_and(|blocks| {
            context
                .block_state
                .is_some_and(|state| match_holder_set_block(blocks, state))
        }),
        "entity_properties" => match_entity_fact_of(Some(term), context, fact, None),
        "all_of" | "any_of" | "inverted" => match_terms_fact(Some(term), context, fact),
        _ => false,
    }
}

fn match_damage(value: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    // `{"type": {...}, "dealt": {...}, "taken": {...}, "blocked": ..., "source_entity": ...}`
    if let Some(kind) = object.get("type")
        && !match_damage_source(kind, context)
    {
        return false;
    }
    if !match_bounds(object.get("dealt"), context.damage_dealt)
        || !match_bounds(object.get("taken"), context.damage_taken)
    {
        return false;
    }
    if let Some(blocked) = object.get("blocked")
        && blocked.as_bool() != context.damage_blocked
    {
        return false;
    }
    if let Some(source) = object.get("source_entity")
        && !match_entity_fact_of(
            Some(source),
            context,
            context.damage_source_fact,
            context.source_entity_type,
        )
    {
        return false;
    }
    true
}

/// `killing_blow`: a damage source predicate (`DamageSourcePredicate`) directly, not the
/// `type`/`dealt`/`taken` wrapper of the `damage` condition.
fn match_killing_blow(value: Option<&Value>, context: &TriggerContext<'_>) -> bool {
    let Some(value) = value else {
        return true;
    };
    if value.get("type").is_some() {
        return match_damage(Some(value), context);
    }
    match_damage_source(value, context)
}

fn match_damage_source(value: &Value, context: &TriggerContext<'_>) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    for (key, value) in object {
        let key = strip_namespace(key);
        let ok = match key {
            "damage_type" => id_set_contains(value, context.damage_type),
            "tags" => {
                let Some(damage_type) = context.damage_type else {
                    return false;
                };
                let Some(list) = value.as_array() else {
                    return false;
                };
                list.iter().all(|entry| {
                    let expected = entry
                        .get("expected")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let Some(id) = entry.get("id").and_then(Value::as_str) else {
                        return false;
                    };
                    let Some(tag) = id.strip_prefix('#') else {
                        return false;
                    };
                    let contains =
                        plank_items::registry::id_of("minecraft:damage_type", damage_type)
                            .and_then(|id| {
                                plank_data::tags::registry_tag("minecraft:damage_type", tag)
                                    .map(|tag| tag.contains(id))
                            })
                            .unwrap_or(false);
                    contains == expected
                })
            }
            "direct_entity" => match_entity_fact_of(
                Some(value),
                context,
                context.direct_fact,
                context.direct_entity_type,
            ),
            "source_entity" => match_entity_fact_of(
                Some(value),
                context,
                context.damage_source_fact,
                context.source_entity_type,
            ),
            // `isDirect`: the expected value against "the causing entity is the direct
            // entity", which the event carries because the types alone cannot tell (two
            // skeletons: the shooter is not the arrow).
            "is_direct" => match (value.as_bool(), context.damage_is_direct) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            },
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {

    /// The location predicate on a level: a chunk whose biome cells alternate in a known
    /// pattern, read at positions on both sides of the borders, above and below the world and
    /// in a chunk that is not loaded.
    mod biome_border {
        use super::super::*;
        use plank_types::ChunkPos;
        use plank_world::Chunk;

        const PLAINS: &str = "minecraft:plains";
        const DESERT: &str = "minecraft:desert";

        fn id(name: &str) -> u32 {
            plank_data::registry::synced_registry("minecraft:worldgen/biome")
                .unwrap()
                .id_of(name)
                .unwrap()
        }

        /// Cells with an even coordinate sum are plains, the others desert, in every section.
        fn chunk() -> Chunk {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, id(PLAINS));
            for index in 0..chunk.sections().len() {
                let section = chunk.section_mut(index).unwrap();
                for x in 0..4 {
                    for y in 0..4 {
                        for z in 0..4 {
                            let biome = if (x + y + z) % 2 == 0 { PLAINS } else { DESERT };
                            section.set_biome(x, y, z, id(biome));
                        }
                    }
                }
            }
            chunk
        }

        /// One biome per block in every section: plains in the lower half, desert above.
        fn block_chunk() -> Chunk {
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let mut chunk = Chunk::empty_for(
                plank_data::GameVersion::V26_4,
                ChunkPos::new(0, 0),
                dimension,
                id(PLAINS),
            );
            for index in 0..chunk.sections().len() {
                let section = chunk.section_mut(index).unwrap();
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            let biome = if y < 8 { PLAINS } else { DESERT };
                            section.set_biome(x, y, z, id(biome));
                        }
                    }
                }
            }
            chunk
        }

        fn matches(source: &dyn BlockSource, pos: BlockPos, biome: &str) -> bool {
            let mut context = TriggerContext::new("minecraft:overworld");
            context.position = Vec3::new(
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            );
            context.blocks = Some(source);
            match_biomes(&Value::String(biome.to_owned()), &context)
        }

        #[test]
        fn the_location_predicate_reads_the_zoomed_biome_and_refuses_unloaded_places() {
            plank_mojang::testing::install_registries().expect("official server jar");
            let chunk = chunk();
            let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
            let seed = crate::environment::biome_zoom::hashed_seed(1234);
            let source = ChunkSource {
                chunk_at: &chunk_at,
                zoom_seed: seed,
            };
            let (mut plains, mut desert) = (0, 0);
            // Inside the chunk, every cell the zoom can pick lies in it.
            for x in 4..12 {
                for z in 4..12 {
                    for y in (-60..300).step_by(7) {
                        let (qx, qy, qz) =
                            crate::environment::biome_zoom::zoomed_cell(seed, x, y, z);
                        let expected = if ((qx & 3) + (qy & 3) + (qz & 3)) % 2 == 0 {
                            PLAINS
                        } else {
                            DESERT
                        };
                        let other = if expected == PLAINS { DESERT } else { PLAINS };
                        let pos = BlockPos::new(x, y, z);
                        assert!(matches(&source, pos, expected), "{pos:?}");
                        assert!(!matches(&source, pos, other), "{pos:?}");
                        if expected == PLAINS {
                            plains += 1;
                        } else {
                            desert += 1;
                        }
                    }
                }
            }
            assert!(plains > 100 && desert > 100, "{plains} {desert}");
            // Never a biome above or below the world, or in a chunk that is not loaded.
            for (x, y, z) in [
                (8, 320, 8),
                (8, 330, 8),
                (8, -65, 8),
                (8, -200, 8),
                (40, 64, 8),
                (8, 64, -3),
            ] {
                let pos = BlockPos::new(x, y, z);
                assert_eq!(source.biome_at(pos), None, "{pos:?}");
                assert!(!matches(&source, pos, PLAINS) && !matches(&source, pos, DESERT));
            }
            assert!(source.biome_at(BlockPos::new(8, 319, 8)).is_some());
            assert!(source.biome_at(BlockPos::new(8, -64, 8)).is_some());
        }

        #[test]
        fn the_location_predicate_reads_the_block_in_26_4() {
            plank_mojang::testing::install_registries().expect("official server jar");
            plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
                let chunk = block_chunk();
                let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
                let source = ChunkSource {
                    chunk_at: &chunk_at,
                    zoom_seed: crate::environment::biome_zoom::hashed_seed(1234),
                };
                // The block's own entry, not a zoomed cell: every section repeats the pattern.
                for (y, expected) in [
                    (-64, PLAINS),
                    (-57, PLAINS),
                    (-56, DESERT),
                    (0, PLAINS),
                    (7, PLAINS),
                    (8, DESERT),
                    (319, DESERT),
                ] {
                    let pos = BlockPos::new(8, y, 8);
                    let other = if expected == PLAINS { DESERT } else { PLAINS };
                    assert!(matches(&source, pos, expected), "{pos:?}");
                    assert!(!matches(&source, pos, other), "{pos:?}");
                }
                // Outside the build height the location predicate still refuses (isLoaded).
                for y in [320, -65, 1000, -1000] {
                    assert_eq!(source.biome_at(BlockPos::new(8, y, 8)), None, "{y}");
                }
            });
        }

        /// `play_jukebox_in_meadows`: a playable disc used on a jukebox in a meadow
        /// matches; a plain item (or the same disc outside the meadow) does not.
        #[test]
        fn a_playable_disc_on_a_meadow_jukebox_matches() {
            plank_mojang::testing::install_registries().expect("official server jar");
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, id("minecraft:meadow"));
            let jukebox = plank_data::blocks::default_state("minecraft:jukebox").unwrap();
            chunk.set_block(8, 64, 8, jukebox);
            let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
            let source = ChunkSource {
                chunk_at: &chunk_at,
                zoom_seed: crate::environment::biome_zoom::hashed_seed(1234),
            };
            let manager = AdvancementManager::vanilla();
            let idx = manager
                .by_id("minecraft:adventure/play_jukebox_in_meadows")
                .unwrap();
            let criterion = &manager.get(idx).unwrap().criteria[0];
            let disc = ItemStack::of(ItemId::from_name("minecraft:music_disc_cat").unwrap(), 1);
            let stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
            let mut context = TriggerContext::new("minecraft:overworld");
            context.position = Vec3::new(8.5, 64.0, 8.5);
            context.blocks = Some(&source);
            context.item = Some(&disc);
            context.tool = Some(&disc);
            assert!(criterion.matches(&context), "a disc on a meadow jukebox");
            context.item = Some(&stick);
            context.tool = Some(&stick);
            assert!(!criterion.matches(&context), "a stick is not playable");
        }

        /// `CampfireBlock.isSmokeyPos`: a lit campfire below the position (even under
        /// one smoke-blocking block) makes it smokey; none below makes it not.
        #[test]
        fn the_smokey_predicate_reads_the_campfire_below() {
            plank_mojang::testing::install_registries().expect("official server jar");
            let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
            let lit_campfire = plank_data::blocks::block("minecraft:campfire")
                .unwrap()
                .state_with(&[("lit", "true")])
                .unwrap();
            let beehive = id_state("minecraft:beehive");
            let stone = id_state("minecraft:stone");
            let make = |campfire_at: Option<(i32, u16)>| {
                let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, id(PLAINS));
                chunk.set_block(8, 64, 8, beehive);
                if let Some((y, state)) = campfire_at {
                    chunk.set_block(8, y, 8, state);
                }
                chunk
            };
            let manager = AdvancementManager::vanilla();
            let idx = manager
                .by_id("minecraft:husbandry/safely_harvest_honey")
                .unwrap();
            let criterion = &manager.get(idx).unwrap().criteria[0];
            let bottle = ItemStack::of(ItemId::from_name("minecraft:glass_bottle").unwrap(), 1);
            let matches = |chunk: &Chunk| {
                let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(chunk);
                let source = ChunkSource {
                    chunk_at: &chunk_at,
                    zoom_seed: crate::environment::biome_zoom::hashed_seed(1234),
                };
                let mut context = TriggerContext::new("minecraft:overworld");
                context.position = Vec3::new(8.5, 64.0, 8.5);
                context.blocks = Some(&source);
                context.item = Some(&bottle);
                context.tool = Some(&bottle);
                criterion.matches(&context)
            };
            assert!(
                matches(&make(Some((63, lit_campfire)))),
                "lit campfire below"
            );
            assert!(!matches(&make(None)), "no campfire below");
            let mut blocked = make(Some((62, lit_campfire)));
            blocked.set_block(8, 63, 8, stone);
            assert!(matches(&blocked), "campfire under one blocking block");
        }

        fn id_state(name: &str) -> u16 {
            plank_data::blocks::default_state(name).unwrap()
        }
    }

    /// `LocationPredicate.structures`: the source's piece answer decides; no answer
    /// (an unloaded chunk, or a source with no structures) refuses.
    #[test]
    fn the_structures_predicate_reads_the_piece_answer() {
        struct Source(Option<bool>);
        impl BlockSource for Source {
            fn block_at(&self, _pos: BlockPos) -> Option<u16> {
                Some(0)
            }
            fn biome_at(&self, _pos: BlockPos) -> Option<u32> {
                None
            }
            fn in_structure(
                &self,
                _pos: BlockPos,
                _structures: &[plank_types::Identifier],
            ) -> Option<bool> {
                self.0
            }
        }
        let predicate = serde_json::json!({"structures": "minecraft:fortress"});
        let matches = |source: &Source| {
            let mut context = TriggerContext::new("minecraft:the_nether");
            context.position = Vec3::new(8.5, 64.0, 8.5);
            context.blocks = Some(source);
            match_location_predicate(&predicate, &context)
        };
        assert!(matches(&Source(Some(true))), "inside a fortress piece");
        assert!(!matches(&Source(Some(false))), "outside every piece");
        assert!(!matches(&Source(None)), "no answer refuses");
    }
    use super::*;

    #[test]
    fn decodes_the_vanilla_tree() {
        let manager = AdvancementManager::vanilla();
        assert!(manager.len() > 1000);
        let root = manager.by_id("minecraft:story/root").unwrap();
        let advancement = manager.get(root).unwrap();
        assert!(advancement.is_root());
        assert!(advancement.display.is_some());
        assert!(!advancement.children.is_empty());
        // Children resolve both ways.
        let child = advancement.children[0];
        assert_eq!(manager.get(child).unwrap().parent, Some(root));
        // Recipe advancements are invisible.
        let recipe = manager
            .by_id("minecraft:recipes/decorations/crafting_table")
            .unwrap();
        assert!(manager.get(recipe).unwrap().display.is_none());
    }

    #[test]
    fn positions_follow_the_tree() {
        let manager = AdvancementManager::vanilla();
        let root = manager.by_id("minecraft:story/root").unwrap();
        let root_adv = manager.get(root).unwrap();
        assert_eq!(root_adv.x, 0.0);
        for &child in &root_adv.children {
            let child = manager.get(child).unwrap();
            assert_eq!(child.x, 1.0);
        }
    }

    #[test]
    fn return_to_sender_needs_the_fireball_killing_blow() {
        let manager = AdvancementManager::vanilla();
        let idx = manager.by_id("minecraft:nether/return_to_sender").unwrap();
        let criterion = &manager.get(idx).unwrap().criteria[0];
        let mut context = TriggerContext::new("minecraft:overworld");
        context.entity_type = Some("minecraft:ghast");
        assert!(!criterion.matches(&context), "no killing blow");
        context.damage_type = Some("minecraft:fireball");
        context.direct_entity_type = Some("minecraft:fireball");
        context.source_entity_type = Some("minecraft:player");
        assert!(criterion.matches(&context), "a returned fireball");
        context.direct_entity_type = Some("minecraft:arrow");
        assert!(!criterion.matches(&context), "another projectile");
    }

    /// `RecipeCraftedTrigger.matches`: every ingredient predicate consumes a distinct
    /// stack, so one sherd cannot satisfy the pot's four sherd predicates.
    #[test]
    fn recipe_crafted_ingredients_match_distinct_stacks() {
        let manager = AdvancementManager::vanilla();
        let idx = manager
            .by_id("minecraft:adventure/craft_decorated_pot_using_only_sherds")
            .unwrap();
        let criterion = &manager.get(idx).unwrap().criteria[0];
        let sherd = ItemStack::of(
            ItemId::from_name("minecraft:heart_pottery_sherd").unwrap(),
            1,
        );
        let brick = ItemStack::of(ItemId::from_name("minecraft:brick").unwrap(), 1);
        let mut context = TriggerContext::new("minecraft:overworld");
        context.recipe = Some("minecraft:decorated_pot");
        let one = [sherd.clone()];
        context.ingredients = &one;
        assert!(
            !criterion.matches(&context),
            "one sherd is not four ingredients"
        );
        let three_and_brick = [sherd.clone(), sherd.clone(), sherd.clone(), brick];
        context.ingredients = &three_and_brick;
        assert!(
            !criterion.matches(&context),
            "a brick is not a sherd ingredient"
        );
        let four = [sherd.clone(), sherd.clone(), sherd.clone(), sherd];
        context.ingredients = &four;
        assert!(criterion.matches(&context), "four sherds craft the pot");
    }

    /// `PlayerGeneratesContainerLootTrigger`: the condition field is `loot_tables`.
    #[test]
    fn container_loot_criterion_reads_the_loot_tables_field() {
        let manager = AdvancementManager::vanilla();
        let idx = manager.by_id("minecraft:adventure/salvage_sherd").unwrap();
        let advancement = manager.get(idx).unwrap();
        let criterion = advancement
            .criteria
            .iter()
            .find(|criterion| criterion.name == "desert_pyramid")
            .unwrap();
        let mut context = TriggerContext::new("minecraft:overworld");
        context.loot_table = Some("minecraft:archaeology/desert_pyramid");
        assert!(criterion.matches(&context), "the pyramid table");
        context.loot_table = Some("minecraft:archaeology/desert_well");
        assert!(!criterion.matches(&context), "another table");
        context.loot_table = None;
        assert!(!criterion.matches(&context), "no table");
    }

    /// `EntityPredicate`'s stepping-on: the block only counts while the entity is on
    /// the ground (vanilla `entity.onGround()`), so powder snow under a falling
    /// player in leather boots does not award the walk.
    #[test]
    fn walk_on_powder_snow_needs_the_player_on_the_ground() {
        let manager = AdvancementManager::vanilla();
        let idx = manager
            .by_id("minecraft:adventure/walk_on_powder_snow_with_leather_boots")
            .unwrap();
        let criterion = &manager.get(idx).unwrap().criteria[0];
        let boots = ItemStack::of(ItemId::from_name("minecraft:leather_boots").unwrap(), 1);
        let mut fact = crate::award::EntityFact {
            entity_type: "minecraft:player".to_owned(),
            stepping_on: Some(plank_data::blocks::default_state("minecraft:powder_snow").unwrap()),
            equipment: vec![("feet".to_owned(), boots)],
            ..crate::award::EntityFact::default()
        };
        let matches = |fact: &crate::award::EntityFact| {
            let mut context = TriggerContext::new("minecraft:overworld");
            context.player_fact = Some(fact);
            criterion.matches(&context)
        };
        fact.on_ground = Some(true);
        assert!(matches(&fact), "standing on powder snow in boots");
        fact.on_ground = Some(false);
        assert!(!matches(&fact), "falling past powder snow");
        fact.on_ground = None;
        assert!(!matches(&fact), "unknown ground state refuses");
    }

    #[test]
    fn damage_source_is_direct_compares_the_fact_not_the_types() {
        let mut context = TriggerContext::new("minecraft:overworld");
        // Two skeletons: the shooter and the arrow differ whatever their types say.
        context.direct_entity_type = Some("minecraft:skeleton");
        context.source_entity_type = Some("minecraft:skeleton");
        let expect_true = serde_json::json!({"is_direct": true});
        let expect_false = serde_json::json!({"is_direct": false});
        let none = serde_json::json!({});
        // The event carries no fact: a stated expectation cannot hold, no expectation does.
        context.damage_is_direct = None;
        assert!(!match_damage_source(&expect_true, &context));
        assert!(!match_damage_source(&expect_false, &context));
        assert!(match_damage_source(&none, &context));
        context.damage_is_direct = Some(false);
        assert!(!match_damage_source(&expect_true, &context));
        assert!(match_damage_source(&expect_false, &context));
        assert!(match_damage_source(&none, &context));
        context.damage_is_direct = Some(true);
        assert!(match_damage_source(&expect_true, &context));
        assert!(!match_damage_source(&expect_false, &context));
        // The "tags" and entity keys still apply next to it.
        let both = serde_json::json!({"is_direct": true, "direct_entity": {"minecraft:entity_type": "minecraft:skeleton"}});
        assert!(match_damage_source(&both, &context));
    }

    #[test]
    fn inventory_conditions_match_items_and_tags() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let log = ItemStack::of(ItemId::from_name("minecraft:oak_log").unwrap(), 1);
        let predicate = serde_json::json!({"items": "#minecraft:logs"});
        assert!(match_item_predicate(&predicate, &log));
        let predicate = serde_json::json!({"items": "minecraft:stone"});
        assert!(!match_item_predicate(&predicate, &log));
        let predicate = serde_json::json!({"items": "minecraft:oak_log", "count": {"min": 2}});
        assert!(!match_item_predicate(&predicate, &log));
    }

    /// `InventoryChangeTrigger.TriggerInstance.matches`: with several item predicates the
    /// whole inventory is tested on every inventory change, so the criterion is a candidate
    /// whatever changed; with one it only reads the changed item.
    #[test]
    fn multi_item_inventory_criteria_are_candidates_of_every_change() {
        let manager = AdvancementManager::vanilla();
        let mut multi = None;
        let mut single = None;
        for &(a, c) in manager.trigger_criteria("minecraft:inventory_changed") {
            let criterion = manager.criterion(a, c).unwrap();
            let Some(items) = criterion.conditions.get("items").and_then(Value::as_array) else {
                continue;
            };
            if criterion.conditions.get("slots").is_some() {
                continue;
            }
            if items.len() > 1 && multi.is_none() {
                multi = Some((a, c));
            }
            if items.len() == 1
                && single.is_none()
                && let Some(&item) = item_predicate_ids(&items[0]).first()
            {
                single = Some((a, c, item));
            }
        }
        let multi = multi.expect("a vanilla criterion with several item predicates");
        assert!(manager.inventory_candidates(None).any(|key| key == multi));
        if let Some((a, c, item)) = single {
            assert!(
                !manager.inventory_candidates(None).any(|key| key == (a, c)),
                "a one-predicate criterion needs the changed item"
            );
            assert!(
                manager
                    .inventory_candidates(Some(item))
                    .any(|key| key == (a, c))
            );
        }
    }

    #[test]
    fn recipe_ids_are_string_or_list() {
        let one = serde_json::json!({"recipes": "minecraft:stick"});
        assert_eq!(recipe_ids(&one).collect::<Vec<_>>(), ["minecraft:stick"]);
        let many = serde_json::json!({"recipes": ["a:b", "c:d"]});
        assert_eq!(recipe_ids(&many).collect::<Vec<_>>(), ["a:b", "c:d"]);
    }

    #[test]
    fn components_decode_translate_and_text() {
        let value = serde_json::json!({"translate": "advancements.story.root.title"});
        let component = decode_component(&value);
        assert_eq!(
            component,
            TextComponent::translatable("advancements.story.root.title", vec![])
        );
        assert_eq!(
            decode_component(&serde_json::json!("hi")),
            TextComponent::text("hi")
        );
    }

    #[test]
    fn bounds_accept_numbers_and_ranges() {
        assert!(match_bounds(Some(&serde_json::json!(3)), Some(3.0)));
        assert!(!match_bounds(Some(&serde_json::json!(3)), Some(4.0)));
        let range = serde_json::json!({"min": 2.0, "max": 4.0});
        assert!(match_bounds(Some(&range), Some(3.0)));
        assert!(!match_bounds(Some(&range), Some(5.0)));
        assert!(match_bounds(None, None));
    }
    /// `FluidPredicate` in both versions: names, the `#water` tag, lists, and the
    /// `level`/`falling` state properties. 26.3 tells source from flowing fluids, 26.4 has
    /// one water and one lava type.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table of predicate forms in two versions"
    )]
    fn fluid_predicates_match_the_fluid_state() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let state = |name: &str, props: &[(&str, &str)]| {
            plank_data::blocks::block(name)
                .unwrap()
                .state_with(props)
                .unwrap()
        };
        let water = state("minecraft:water", &[("level", "0")]);
        let flowing = state("minecraft:water", &[("level", "1")]);
        let falling = state("minecraft:water", &[("level", "8")]);
        let lava = state("minecraft:lava", &[("level", "0")]);
        let stone = state("minecraft:stone", &[]);
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                let modern = version == plank_data::GameVersion::V26_4;
                let context = |block_state: u16| TriggerContext {
                    block_state: Some(block_state),
                    ..TriggerContext::new("minecraft:overworld")
                };
                let matches = |predicate: serde_json::Value, block_state: u16| {
                    match_fluid_predicate(&predicate, &context(block_state))
                };
                assert!(matches(
                    serde_json::json!({"fluids": "minecraft:water"}),
                    water
                ));
                assert!(!matches(
                    serde_json::json!({"fluids": "minecraft:lava"}),
                    water
                ));
                // A flowing state is another fluid in 26.3, the same type in 26.4.
                assert_eq!(
                    matches(serde_json::json!({"fluids": "minecraft:water"}), flowing),
                    modern,
                    "{version}"
                );
                assert_eq!(
                    matches(
                        serde_json::json!({"fluids": "minecraft:flowing_water"}),
                        flowing
                    ),
                    !modern,
                    "{version}"
                );
                assert!(!matches(
                    serde_json::json!({"fluids": "minecraft:flowing_water"}),
                    water
                ));
                // Falling is flowing in 26.3; in 26.4 it is water with a level.
                assert_eq!(
                    matches(
                        serde_json::json!({"fluids": "minecraft:flowing_water"}),
                        falling
                    ),
                    !modern
                );
                assert!(matches(
                    serde_json::json!({"fluids": "#minecraft:water"}),
                    water
                ));
                assert!(matches(
                    serde_json::json!({"fluids": "#minecraft:water"}),
                    flowing
                ));
                assert!(!matches(
                    serde_json::json!({"fluids": "#minecraft:water"}),
                    lava
                ));
                assert!(matches(
                    serde_json::json!({"fluids": ["minecraft:lava", "minecraft:water"]}),
                    water
                ));
                // The state properties, per version: 26.3's source has only
                // `falling`, its flowing fluids `level` and `falling`; 26.4 has
                // `source` and `level`. The last two columns are 26.3 and 26.4.
                let table: &[(&str, u16, bool, bool)] = &[
                    (r#"{"state":{"falling":"false"}}"#, water, true, false),
                    (r#"{"state":{"falling":"true"}}"#, falling, true, false),
                    (r#"{"state":{"falling":"true"}}"#, water, false, false),
                    (r#"{"state":{"level":"8"}}"#, water, false, true),
                    (r#"{"state":{"level":"8"}}"#, falling, true, true),
                    (r#"{"state":{"level":"7"}}"#, flowing, true, true),
                    (r#"{"state":{"source":"true"}}"#, water, false, true),
                    (r#"{"state":{"source":"false"}}"#, flowing, false, true),
                    (r#"{"state":{"source":"true"}}"#, falling, false, false),
                    (
                        r#"{"state":{"level":{"min":"1","max":"7"}}}"#,
                        flowing,
                        true,
                        true,
                    ),
                    // A text that is no legal value is false, also as a bound.
                    (r#"{"state":{"level":"0"}}"#, water, false, false),
                    (r#"{"state":{"level":"9"}}"#, water, false, false),
                    // `Integer.parseInt` forms: a source has no level in 26.3.
                    (r#"{"state":{"level":"08"}}"#, water, false, true),
                    (r#"{"state":{"level":"+8"}}"#, water, false, true),
                    (r#"{"state":{"level":"08"}}"#, falling, true, true),
                    (r#"{"state":{"level":"+8"}}"#, falling, true, true),
                    (r#"{"state":{"level":{"min":"0"}}}"#, water, false, false),
                    (r#"{"state":{"falling":"yes"}}"#, falling, false, false),
                    (r#"{"state":{"nope":"1"}}"#, water, false, false),
                    (r#"{"state":{}}"#, water, true, true),
                ];
                for (index, (predicate, block_state, old, new)) in table.iter().enumerate() {
                    let parsed: serde_json::Value = serde_json::from_str(predicate).unwrap();
                    assert_eq!(
                        matches(parsed, *block_state),
                        if modern { *new } else { *old },
                        "{version} row {index} {predicate}"
                    );
                }
                // Both fields together: `water` is 26.3's source type only.
                assert_eq!(
                    matches(
                        serde_json::json!({"fluids": "minecraft:water", "state": {"level": "7"}}),
                        flowing
                    ),
                    modern
                );
                assert!(!matches(
                    serde_json::json!({"fluids": "minecraft:lava", "state": {"level": "8"}}),
                    water
                ));
                // No fluid: only the empty fluid matches.
                assert!(!matches(
                    serde_json::json!({"fluids": "minecraft:water"}),
                    stone
                ));
                assert!(matches(
                    serde_json::json!({"fluids": "minecraft:empty"}),
                    stone
                ));
            });
        }
    }

    /// `UsedEnderEyeTrigger`: the condition's `distance` bounds read the squared
    /// horizontal distance the eye throw fired with.
    #[test]
    fn used_ender_eye_matches_the_squared_distance() {
        let criterion = Criterion {
            name: "near".to_owned(),
            trigger: "minecraft:used_ender_eye".to_owned(),
            conditions: serde_json::json!({"distance": {"min": 100.0, "max": 10000.0}}),
        };
        for (distance, expected) in [(Some(50.0), false), (Some(2500.0), true), (None, false)] {
            let mut context = TriggerContext::new("minecraft:overworld");
            context.distance = distance;
            assert_eq!(criterion.matches(&context), expected, "{distance:?}");
        }
    }

    /// The tree layout over generated trees, bit for bit: the threads, the shifts and the
    /// spread shifts of crowded neighbours all move the heights this digest reads.
    #[test]
    fn tree_layout_heights_are_pinned() {
        fn node(parent: Option<usize>, depth: i32, index: usize) -> Position {
            Position {
                node: 0,
                parent,
                previous_sibling: None,
                child_index: 0,
                children: Vec::new(),
                ancestor: index,
                thread: None,
                x: depth,
                y: -1.0,
                modifier: 0.0,
                change: 0.0,
                shift: 0.0,
            }
        }
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut draw = |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from(state % bound as u64).unwrap()
        };
        let mut digest = 0xCBF2_9CE4_8422_2325_u64;
        for _ in 0..600 {
            let size = 2 + draw(70);
            let reach = 1 + draw(12);
            let mut nodes = vec![node(None, 0, 0)];
            for index in 1..size {
                let parent = index - 1 - draw(index.min(reach));
                let mut child = node(Some(parent), nodes[parent].x + 1, index);
                child.previous_sibling = nodes[parent].children.last().copied();
                child.child_index = nodes[parent].children.len() + 1;
                nodes.push(child);
                nodes[parent].children.push(index);
            }
            first_walk(&mut nodes, 0);
            let min = second_walk(&mut nodes, 0, 0.0, 0);
            if min < 0.0 {
                third_walk(&mut nodes, 0, -min);
            }
            for position in &nodes {
                digest ^= u64::from(position.y.to_bits());
                digest = digest.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        assert_eq!(
            digest, 0x993a_c380_82ff_1265,
            "layout digest {digest:#018x}"
        );
    }

    /// `CampfireBlock.isSmokeyPos` over unloaded reads: a lit campfire ends the scan before
    /// anything below it is read, an unreadable block in the column refuses, and an
    /// unreadable block under a blocker is just not a campfire.
    #[test]
    fn smoke_scan_reads_only_as_far_as_it_needs() {
        struct Column(Vec<u16>);
        impl BlockSource for Column {
            fn block_at(&self, pos: BlockPos) -> Option<u16> {
                usize::try_from(9 - pos.y)
                    .ok()
                    .and_then(|below| self.0.get(below).copied())
            }
            fn biome_at(&self, _pos: BlockPos) -> Option<u32> {
                None
            }
        }
        plank_mojang::testing::install_registries().expect("official server jar");
        let air = plank_data::blocks::default_state("minecraft:air").unwrap();
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let lit = plank_data::blocks::block("minecraft:campfire")
            .unwrap()
            .state_with(&[("lit", "true")])
            .unwrap();
        let smokey =
            |states: &[u16]| is_smokey_pos(&Column(states.to_vec()), BlockPos::new(0, 10, 0));
        assert_eq!(smokey(&[lit]), Some(true));
        assert_eq!(smokey(&[air, lit]), Some(true));
        assert_eq!(smokey(&[air, air]), None);
        assert_eq!(smokey(&[stone]), Some(false));
        assert_eq!(smokey(&[air, stone, lit]), Some(true));
        assert_eq!(smokey(&[air, air, air, air, air]), Some(false));
        assert_eq!(smokey(&[air, air, air, air, air, lit]), Some(false));
    }
}
