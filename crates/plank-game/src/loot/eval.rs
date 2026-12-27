//! Loot table evaluation (`LootTable.getRandomItems`), in vanilla's order of random draws.
//!
//! While a stack moves through the functions it is kept as item, count and patch, so a count
//! that drops to zero or below keeps its item like vanilla's `ItemStack.setCount` (a later
//! `limit_count` can raise it again); the finished stack is then split into stacks of at most
//! the item's max stack size (`createStackSplitter`) and empty results are dropped.
//!
//! Explosions (M10 design D19) roll with [`generate_exploded`]: the explosion radius decides
//! `survives_explosion` and `explosion_decay`; every other roll passes both.
//!
//! Entity tables (M11a design D6, package DR) roll with [`generate_entity`]: the roll carries an
//! [`EntityRoll`] (`this`, the attacker, the direct attacker, the damage source and whether a
//! player killed it) that the entity conditions and `enchanted_count_increase` read.

use std::ops::Deref;

use plank_data::blocks::{block_index, block_of_state};
use plank_items::components::records::BlockStateProperties;
use plank_items::{ComponentPatch, ComponentType, ComponentValue, ItemId, ItemStack};
use plank_types::BlockPos;
use plank_world::BlockEntity;

use super::components::block_entity_components;
use super::random::RandomSource;
use super::table::{
    BlockMatcher, BonusFormula, Condition, EntityTarget, Entry, EntryKind, FloatProvider, Function,
    FunctionKind, IntProvider, ItemMatcher, LootTable, Pool, PropertyMatcher,
};
use crate::enchant::EQUIPMENT_ORDER;
use crate::enchant::condition::{EntityFacts, damage_source_matches_with, entity_matches};
use crate::enchant::registry::enchantments;
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// `minecraft:sherds`: the dynamic drop of a cracked decorated pot.
pub const SHERDS: &str = "minecraft:sherds";

/// The parameters of a block loot roll (`LootContextParamSets.BLOCK`).
pub struct LootContext<'a> {
    /// The level, for `location_check`.
    pub world: &'a dyn BlockWorld,
    /// The broken block (the origin is its centre).
    pub pos: BlockPos,
    /// The broken state.
    pub state: u16,
    /// Its block entity.
    pub block_entity: Option<&'a BlockEntity>,
    /// The tool (`TOOL`): the breaker's main-hand stack, the empty stack when nothing broke it.
    pub tool: Option<&'a ItemStack>,
    /// Whether an entity broke it (`THIS_ENTITY`).
    pub entity_present: bool,
    /// The breaker's luck attribute (0 without effects).
    pub luck: f32,
    /// The exploration-map seam, when the world has one (`exploration_map`).
    pub maps: Option<&'a dyn crate::exploration::ExplorationMaps>,
    /// What stood below and above at the moment of the break, for a roll after the block is
    /// gone (`location_check`); `None` when the world still is as it was.
    pub around: Option<Neighbours>,
}

/// What stood directly below and above a block at the moment it was broken.
///
/// The game rolls a broken block's loot before the block changes, and the tables of the
/// two-high grass and fern ask for the other half. A roll made after the change answers
/// those two positions from this record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Neighbours {
    /// The state below, `None` when that position is not loaded.
    below: Option<u16>,
    /// The state above, `None` when that position is not loaded.
    above: Option<u16>,
}

impl Neighbours {
    /// The neighbours of the block at `pos`, which has not changed yet.
    pub fn at(world: &dyn BlockWorld, pos: BlockPos) -> Self {
        let state = |dy: i32| {
            let pos = BlockPos::new(pos.x, pos.y + dy, pos.z);
            world.is_loaded(pos).then(|| world.state(pos))
        };
        Self {
            below: state(-1),
            above: state(1),
        }
    }

    /// The state at `offset` from the block: the record's below and above, `otherwise` for
    /// every other offset.
    fn state_at(self, offset: [i32; 3], otherwise: impl FnOnce() -> Option<u16>) -> Option<u16> {
        match offset {
            [0, -1, 0] => self.below,
            [0, 1, 0] => self.above,
            _ => otherwise(),
        }
    }
}

/// The entity parameters of an entity or gift roll (`LootContextParamSets.ENTITY`, `GIFT`).
#[derive(Debug, Clone, Copy)]
pub struct EntityRoll<'a> {
    /// `THIS_ENTITY`.
    pub this: &'a EntityFacts,
    /// `ATTACKING_ENTITY`.
    pub attacker: Option<&'a EntityFacts>,
    /// `DIRECT_ATTACKING_ENTITY`.
    pub direct_attacker: Option<&'a EntityFacts>,
    /// `DAMAGE_SOURCE`.
    pub source: Option<&'a DamageSource>,
    /// Whether `LAST_DAMAGE_PLAYER` is set (the `killed_by_player` condition).
    pub killed_by_player: bool,
    /// `LAST_DAMAGE_PLAYER` itself, the player of the kill window (the
    /// `attacking_player` entity target), when the world knows its facts.
    pub attacking_player: Option<&'a EntityFacts>,
}

/// A stack being produced.
#[derive(Debug, Clone)]
struct Drop {
    item: ItemId,
    count: i32,
    patch: ComponentPatch,
}

impl Drop {
    fn finish(self) -> ItemStack {
        ItemStack::new(self.item, self.count, self.patch)
    }

    fn get(&self, ty: ComponentType) -> Option<ComponentValue> {
        match self.patch.entry(ty) {
            Some(Some(value)) => Some(value.clone()),
            Some(None) => None,
            None => plank_items::defaults::of(self.item).get(ty).cloned(),
        }
    }
}

/// A roll's parameters: the context and the optional `EXPLOSION_RADIUS` (D19), which only
/// explosions with decay give (`DESTROY_WITH_DECAY`).
struct Roll<'c, 'a> {
    ctx: &'c LootContext<'a>,
    explosion_radius: Option<f32>,
    entity: Option<&'c EntityRoll<'c>>,
}

impl<'a> Deref for Roll<'_, 'a> {
    type Target = LootContext<'a>;

    fn deref(&self) -> &LootContext<'a> {
        self.ctx
    }
}

/// Every stack `table` produces in `ctx`, split to max stack sizes, empty stacks removed.
pub fn generate(
    table: &LootTable,
    ctx: &LootContext<'_>,
    random: &mut dyn RandomSource,
) -> Vec<ItemStack> {
    generate_exploded(table, ctx, None, random)
}

/// [`generate`] for a block an explosion breaks (M10 design D19): with `explosion_radius`
/// (`LootContextParams.EXPLOSION_RADIUS`, given for `DESTROY_WITH_DECAY`),
/// `survives_explosion` keeps the entry with odds `1 / radius` and `explosion_decay` keeps each
/// item of the stack with odds `1 / radius` (one `nextFloat` per item); without it both pass.
pub fn generate_exploded(
    table: &LootTable,
    ctx: &LootContext<'_>,
    explosion_radius: Option<f32>,
    random: &mut dyn RandomSource,
) -> Vec<ItemStack> {
    let ctx = &Roll {
        ctx,
        explosion_radius,
        entity: None,
    };
    roll_table(table, ctx, random)
}

/// Every stack the entity or gift table `table` produces for `entity` (`LootTable.getRandomItems`
/// with an entity context), split to max stack sizes. The `ctx` supplies the level, the origin
/// (`pos`) and the luck; its block fields are not read by entity tables.
pub fn generate_entity(
    table: &LootTable,
    ctx: &LootContext<'_>,
    entity: &EntityRoll<'_>,
    random: &mut dyn RandomSource,
) -> Vec<ItemStack> {
    let ctx = &Roll {
        ctx,
        explosion_radius: None,
        entity: Some(entity),
    };
    roll_table(table, ctx, random)
}

fn roll_table(
    table: &LootTable,
    ctx: &Roll<'_, '_>,
    random: &mut dyn RandomSource,
) -> Vec<ItemStack> {
    let mut drops = Vec::new();
    for pool in &table.pools {
        roll_pool(pool, ctx, random, &mut drops);
    }
    let mut out = Vec::new();
    for drop in drops {
        let drop = apply_all(&table.modifier, drop, ctx, random);
        split_into(drop.finish(), &mut out);
    }
    out
}

/// `LootTable.getRandomItemsRaw` of a referenced table: the drops before the stack splitter.
fn roll_raw(table: &LootTable, ctx: &Roll<'_, '_>, random: &mut dyn RandomSource) -> Vec<Drop> {
    let mut drops = Vec::new();
    for pool in &table.pools {
        roll_pool(pool, ctx, random, &mut drops);
    }
    drops
        .into_iter()
        .map(|drop| apply_all(&table.modifier, drop, ctx, random))
        .collect()
}

/// `createStackSplitter`: stacks below the max size pass, larger ones are split.
fn split_into(stack: ItemStack, out: &mut Vec<ItemStack>) {
    if stack.is_empty() {
        return;
    }
    let max = stack.max_stack_size().max(1);
    if stack.count() < max {
        out.push(stack);
        return;
    }
    let mut count = stack.count();
    while count > 0 {
        let copy = stack.copy_with_count(count.min(max));
        count -= copy.count();
        out.push(copy);
    }
}

fn roll_pool(pool: &Pool, ctx: &Roll<'_, '_>, random: &mut dyn RandomSource, out: &mut Vec<Drop>) {
    if let Some(condition) = &pool.condition
        && !test_in(condition, ctx, random)
    {
        return;
    }
    let bonus = float(&pool.bonus_rolls, random) * ctx.luck;
    // `Mth.floor` of a small float.
    #[allow(clippy::cast_possible_truncation)]
    let rolls = int(&pool.rolls, random).saturating_add(bonus.floor() as i32);
    for _ in 0..rolls {
        let mut produced = Vec::new();
        roll_once(pool, ctx, random, &mut produced);
        for drop in produced {
            out.push(apply_all(&pool.modifier, drop, ctx, random));
        }
    }
}

/// `LootPool.addRandomItem`: expand the entries, then pick one by weight.
fn roll_once(pool: &Pool, ctx: &Roll<'_, '_>, random: &mut dyn RandomSource, out: &mut Vec<Drop>) {
    let mut valid: Vec<(&Entry, i32)> = Vec::new();
    for entry in &pool.entries {
        expand(entry, ctx, random, &mut |e| {
            let weight = weight_of(e, ctx.luck);
            if weight > 0 {
                valid.push((e, weight));
            }
        });
    }
    let total: i32 = valid.iter().map(|(_, w)| *w).sum();
    if total == 0 || valid.is_empty() {
        return;
    }
    if let [(entry, _)] = valid.as_slice() {
        create(entry, ctx, random, out);
        return;
    }
    let mut index = random.next_int_bounded(total);
    for (entry, weight) in valid {
        index -= weight;
        if index < 0 {
            create(entry, ctx, random, out);
            return;
        }
    }
}

/// `getWeight(luck)`: `max(floor(weight + quality × luck), 0)`.
fn weight_of(entry: &Entry, luck: f32) -> i32 {
    // Small floats; `Mth.floor`.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let weight = (entry.weight as f32 + entry.quality as f32 * luck).floor() as i32;
    weight.max(0)
}

/// `LootPoolEntryContainer.expand`: whether the entry (and its children) produced candidates.
fn expand<'e>(
    entry: &'e Entry,
    ctx: &Roll<'_, '_>,
    random: &mut dyn RandomSource,
    output: &mut dyn FnMut(&'e Entry),
) -> bool {
    if let Some(condition) = &entry.condition
        && !test_in(condition, ctx, random)
    {
        return false;
    }
    match &entry.kind {
        EntryKind::Item(_)
        | EntryKind::Dynamic(_)
        | EntryKind::Empty
        | EntryKind::Table(_)
        | EntryKind::InlineTable(_) => {
            output(entry);
            true
        }
        EntryKind::Alternatives(children) => children
            .iter()
            .any(|child| expand(child, ctx, random, output)),
        EntryKind::Group(children) => {
            let mut any = false;
            for child in children {
                any |= expand(child, ctx, random, output);
            }
            any
        }
        EntryKind::Sequence(children) => {
            for child in children {
                if !expand(child, ctx, random, output) {
                    return false;
                }
            }
            true
        }
    }
}

/// `createItemStack` of a singleton entry, through its functions.
fn create(entry: &Entry, ctx: &Roll<'_, '_>, random: &mut dyn RandomSource, out: &mut Vec<Drop>) {
    let base: Vec<Drop> = match &entry.kind {
        EntryKind::Item(item) => vec![Drop {
            item: *item,
            count: 1,
            patch: ComponentPatch::EMPTY,
        }],
        EntryKind::Dynamic(name) if name == SHERDS => sherds(ctx),
        EntryKind::Table(id) => super::entity::entity_table(id)
            .or_else(|| super::trial_chamber::table(id))
            .map_or_else(Vec::new, |table| roll_raw(table, ctx, random)),
        EntryKind::InlineTable(table) => roll_raw(table, ctx, random),
        _ => Vec::new(),
    };
    for drop in base {
        out.push(apply_all(&entry.modifier, drop, ctx, random));
    }
}

/// `DecoratedPotBlock`'s dynamic drop: the sides left, back, front, right.
fn sherds(ctx: &Roll<'_, '_>) -> Vec<Drop> {
    let Some(entity) = ctx.block_entity else {
        return Vec::new();
    };
    let decorations = block_entity_components(entity)
        .into_iter()
        .find_map(|(ty, value)| match (ty, value) {
            (ComponentType::POT_DECORATIONS, ComponentValue::PotDecorations(d)) => Some(d),
            _ => None,
        });
    let Some(d) = decorations else {
        return Vec::new();
    };
    [&d.left, &d.back, &d.front, &d.right]
        .into_iter()
        .flatten()
        .map(|template| Drop {
            item: template.item,
            count: template.count,
            patch: template.patch.clone(),
        })
        .collect()
}

/// Applies one decoded loot function to `stack` for `/item` (vanilla's `applyModifier`): the
/// `COMMAND` parameter set (the origin position and the optional source entity), with no
/// block state, tool or explosion. The result is capped to the item's max stack size; `None`
/// when the function discards or empties the stack.
pub fn apply_function(
    function: &Function,
    stack: &ItemStack,
    world: &dyn BlockWorld,
    origin: BlockPos,
    entity: Option<&EntityRoll<'_>>,
    random: &mut dyn RandomSource,
) -> Option<ItemStack> {
    let ctx = LootContext {
        world,
        pos: origin,
        state: 0,
        block_entity: None,
        tool: None,
        entity_present: entity.is_some(),
        luck: 0.0,
        maps: world.exploration_maps(),
        around: None,
    };
    let roll = Roll {
        ctx: &ctx,
        explosion_radius: None,
        entity,
    };
    let drop = Drop {
        item: stack.item(),
        count: stack.count(),
        patch: stack.patch().clone(),
    };
    let drop = apply(function, drop, &roll, random);
    if drop.count <= 0 {
        return None;
    }
    let mut result = drop.finish();
    let max = result.max_stack_size();
    if result.count() > max {
        result.set_count(max);
    }
    Some(result)
}

fn apply_all(
    functions: &[Function],
    mut drop: Drop,
    ctx: &Roll<'_, '_>,
    random: &mut dyn RandomSource,
) -> Drop {
    for function in functions {
        drop = apply(function, drop, ctx, random);
    }
    drop
}

#[allow(clippy::too_many_lines, reason = "one arm per vanilla function")]
fn apply(
    function: &Function,
    mut drop: Drop,
    ctx: &Roll<'_, '_>,
    random: &mut dyn RandomSource,
) -> Drop {
    if let Some(condition) = &function.condition
        && !test_in(condition, ctx, random)
    {
        return drop;
    }
    match &function.kind {
        FunctionKind::SetCount { count, add } => {
            let base = if *add { drop.count } else { 0 };
            drop.count = base.saturating_add(int(count, random));
        }
        FunctionKind::ExplosionDecay => {
            if let Some(radius) = ctx.explosion_radius {
                let chance = 1.0 / radius;
                let mut kept = 0;
                for _ in 0..drop.count {
                    if random.next_float() <= chance {
                        kept += 1;
                    }
                }
                drop.count = kept;
            }
        }
        FunctionKind::ApplyBonus {
            enchantment,
            formula,
        } => {
            if let Some(tool) = ctx.tool {
                let level = enchantment_level(tool, *enchantment);
                drop.count = bonus_count(*formula, random, drop.count, level);
            }
        }
        FunctionKind::LimitCount { min, max } => {
            if let Some(min) = min {
                drop.count = drop.count.max(int(min, random));
            }
            if let Some(max) = max {
                drop.count = drop.count.min(int(max, random));
            }
        }
        FunctionKind::CopyComponents { include, exclude } => {
            if let Some(entity) = ctx.block_entity {
                for (ty, value) in block_entity_components(entity) {
                    let included = include.as_ref().is_none_or(|types| types.contains(&ty));
                    if included && !exclude.contains(&ty) {
                        drop.patch.set(ty, value);
                    }
                }
            }
        }
        FunctionKind::EnchantedCountIncrease {
            enchantment,
            count,
            limit,
        } => {
            if let Some(attacker) = ctx.entity.and_then(|e| e.attacker) {
                let level = attacker_level(attacker, *enchantment);
                if level > 0 {
                    #[allow(clippy::cast_precision_loss, reason = "vanilla's (float) level")]
                    let amount = level as f32 * float(count, random);
                    // `Math.round(float)`: floor(x + 0.5).
                    #[allow(clippy::cast_possible_truncation, reason = "Math.round to an int")]
                    let grown = (amount + 0.5).floor() as i32;
                    drop.count = drop.count.saturating_add(grown);
                    if *limit > 0 && drop.count > *limit {
                        drop.count = *limit;
                    }
                }
            }
        }
        FunctionKind::FurnaceSmelt => {
            let input = ItemStack::new(drop.item, drop.count, drop.patch.clone());
            let recipe = crate::recipe::cooking::find(
                crate::recipe::model::RecipeType::Smelting,
                &input,
                None,
            );
            let result = recipe.map(crate::recipe::cooking::assemble);
            if let Some(result) = result.filter(|r| !r.is_empty()) {
                drop.item = result.item();
                drop.patch = result.patch().clone();
            }
        }
        FunctionKind::SetPotion { potion } => {
            use plank_items::components::potion::PotionContents;
            use plank_items::registry::{Potions, Ref};
            let mut contents = match drop.get(ComponentType::POTION_CONTENTS) {
                Some(ComponentValue::PotionContents(c)) => std::sync::Arc::clone(&c),
                _ => std::sync::Arc::new(PotionContents::default()),
            };
            std::sync::Arc::make_mut(&mut contents).potion = Ref::<Potions>::from_id(*potion);
            drop.patch.set(
                ComponentType::POTION_CONTENTS,
                ComponentValue::PotionContents(contents),
            );
        }
        FunctionKind::EnchantRandomly {
            options,
            only_compatible,
            ..
        } => enchant_randomly(&mut drop, options.as_deref(), *only_compatible, random),
        FunctionKind::SetOminousBottleAmplifier { amplifier } => {
            let value = int(amplifier, random);
            drop.patch.set(
                ComponentType::OMINOUS_BOTTLE_AMPLIFIER,
                ComponentValue::Int(value),
            );
        }
        FunctionKind::SetDamage { damage, add } => {
            // `isDamageableItem`: a stack with a durability.
            let max = match drop.get(ComponentType::MAX_DAMAGE) {
                Some(ComponentValue::Int(max)) => max,
                _ => 0,
            };
            if max > 0 {
                let current = match drop.get(ComponentType::DAMAGE) {
                    Some(ComponentValue::Int(current)) => current,
                    _ => 0,
                };
                #[allow(clippy::cast_precision_loss, reason = "vanilla's float arithmetic")]
                let base = if *add {
                    1.0 - current as f32 / max as f32
                } else {
                    0.0
                };
                let rolled = float(damage, random);
                let pct = 1.0 - (rolled + base).clamp(0.0, 1.0);
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    reason = "Mth.floor(pct * maxDamage) in float arithmetic"
                )]
                let value = (pct * max as f32).floor() as i32;
                drop.patch.set(
                    ComponentType::DAMAGE,
                    ComponentValue::Int(value.clamp(0, max)),
                );
            }
        }
        FunctionKind::SetName {
            name, item_name, ..
        } => {
            if let Some(name) = name {
                let ty = if *item_name {
                    ComponentType::ITEM_NAME
                } else {
                    ComponentType::CUSTOM_NAME
                };
                drop.patch
                    .set(ty, ComponentValue::Text(std::sync::Arc::new(name.clone())));
            }
        }
        FunctionKind::SetInstrument { options } => {
            if !options.is_empty() {
                let len = i32::try_from(options.len()).unwrap_or(i32::MAX);
                let index = usize::try_from(random.next_int_bounded(len)).unwrap_or(0);
                if let Some(reference) = plank_items::registry::Ref::<
                    plank_items::registry::Instruments,
                >::from_id(options[index])
                {
                    drop.patch.set(
                        ComponentType::INSTRUMENT,
                        ComponentValue::Instrument(std::sync::Arc::new(
                            plank_items::registry::Holder::Reference(reference),
                        )),
                    );
                }
            }
        }
        FunctionKind::SetEnchantments { enchantments, add } => {
            use plank_items::components::records::Enchantments;
            use plank_items::registry::{Enchantments as Registry, Ref};
            if drop.item.name() == "minecraft:book" {
                drop.item = ItemId::from_name("minecraft:enchanted_book").unwrap_or(drop.item);
            }
            let ty = if drop.item.name() == "minecraft:enchanted_book" {
                ComponentType::STORED_ENCHANTMENTS
            } else {
                ComponentType::ENCHANTMENTS
            };
            let mut levels = match drop.get(ty) {
                Some(ComponentValue::Enchantments(e)) => e.levels.clone(),
                _ => std::collections::BTreeMap::new(),
            };
            for (id, provider) in enchantments {
                let Some(enchantment) = Ref::<Registry>::from_id(*id) else {
                    continue;
                };
                let rolled = int(provider, random);
                let base = if *add {
                    levels.get(&enchantment).copied().unwrap_or(0)
                } else {
                    0
                };
                let level = base.saturating_add(rolled).clamp(0, 255);
                if level > 0 {
                    levels.insert(enchantment, level);
                } else {
                    levels.remove(&enchantment);
                }
            }
            drop.patch.set(
                ty,
                ComponentValue::Enchantments(std::sync::Arc::new(Enchantments { levels })),
            );
        }
        FunctionKind::SetComponents(patch) => {
            for (ty, value) in patch.entries() {
                match value {
                    Some(value) => drop.patch.set(ty, value.clone()),
                    None => drop.patch.remove(ty),
                }
            }
        }
        FunctionKind::Item(modifier) => {
            use crate::village::trade_tables::functions::{Outcome, apply};
            let mut stack = ItemStack::new(drop.item, drop.count, drop.patch.clone());
            let outcome = apply(
                &modifier.0,
                &mut stack,
                random,
                ctx.maps.unwrap_or(&crate::exploration::NoExplorationMaps),
                ctx.pos,
                // A loot roll never has `additional_cost_component_allowed`.
                false,
            );
            if outcome == Outcome::Discard {
                drop.count = 0;
            } else {
                drop.item = stack.item();
                drop.count = stack.count();
                drop.patch = stack.patch().clone();
            }
        }
        FunctionKind::CopyState { properties } => {
            let mut current = match drop.get(ComponentType::BLOCK_STATE) {
                Some(ComponentValue::BlockState(props)) => (*props).clone(),
                _ => BlockStateProperties::default(),
            };
            if let Some(values) =
                block_of_state(ctx.state).and_then(|b| b.property_values(ctx.state))
            {
                for name in properties {
                    if let Some((_, value)) = values.iter().find(|(n, _)| n == name) {
                        current
                            .properties
                            .insert((*name).clone(), (*value).to_owned());
                    }
                }
            }
            drop.patch.set(
                ComponentType::BLOCK_STATE,
                ComponentValue::BlockState(std::sync::Arc::new(current)),
            );
        }
    }
    drop
}

/// `ApplyBonusCount` formulas.
fn bonus_count(
    formula: BonusFormula,
    random: &mut dyn RandomSource,
    count: i32,
    level: i32,
) -> i32 {
    match formula {
        BonusFormula::OreDrops => {
            if level > 0 {
                let bonus = (random.next_int_bounded(level + 2) - 1).max(0);
                count.saturating_mul(bonus + 1)
            } else {
                count
            }
        }
        BonusFormula::UniformBonusCount { multiplier } => {
            count + random.next_int_bounded(multiplier * level + 1)
        }
        BonusFormula::BinomialWithBonusCount { extra, probability } => {
            let mut count = count;
            for _ in 0..level + extra {
                if random.next_float() < probability {
                    count += 1;
                }
            }
            count
        }
    }
}

/// The level of enchantment `id` on `stack` (`EnchantmentHelper.getItemEnchantmentLevel`).
pub fn enchantment_level(stack: &ItemStack, id: u32) -> i32 {
    match stack.get(ComponentType::ENCHANTMENTS) {
        Some(ComponentValue::Enchantments(enchantments)) => enchantments
            .levels
            .iter()
            .find(|(e, _)| e.id() == id)
            .map_or(0, |(_, level)| *level),
        _ => 0,
    }
}

fn int(provider: &IntProvider, random: &mut dyn RandomSource) -> i32 {
    match provider {
        IntProvider::Constant(v) => *v,
        IntProvider::Uniform(min, max) => {
            let min = int(min, random);
            let max = int(max, random);
            random.next_int_in_range(min, max)
        }
        IntProvider::Binomial(n, p) => {
            let n = int(n, random);
            let p = float(p, random);
            let mut count = 0;
            for _ in 0..n {
                if random.next_float() < p {
                    count += 1;
                }
            }
            count
        }
    }
}

fn float(provider: &FloatProvider, random: &mut dyn RandomSource) -> f32 {
    match provider {
        FloatProvider::Constant(v) => *v,
        FloatProvider::Uniform(min, max) => {
            let min = float(min, random);
            let max = float(max, random);
            random.next_float_between(min, max)
        }
    }
}

/// Whether `condition` holds (`LootItemCondition.test`) outside an explosion.
pub fn test(condition: &Condition, ctx: &LootContext<'_>, random: &mut dyn RandomSource) -> bool {
    test_with_entity(condition, ctx, None, random)
}

/// [`test()`] with the entity parameters of the context (`THIS_ENTITY` and friends), as
/// `/execute if predicate` gives them from its command source.
pub fn test_with_entity(
    condition: &Condition,
    ctx: &LootContext<'_>,
    entity: Option<&EntityRoll<'_>>,
    random: &mut dyn RandomSource,
) -> bool {
    let roll = Roll {
        ctx,
        explosion_radius: None,
        entity,
    };
    test_in(condition, &roll, random)
}

/// `LootItemCondition.test` with the roll's parameters.
fn test_in(condition: &Condition, ctx: &Roll<'_, '_>, random: &mut dyn RandomSource) -> bool {
    match condition {
        Condition::EntityPresent => ctx.entity_present,
        Condition::SurvivesExplosion => ctx
            .explosion_radius
            .is_none_or(|radius| random.next_float() <= 1.0 / radius),
        Condition::MatchBlock(matcher) => block_matches(matcher, ctx.state),
        Condition::AnyOf(terms) => terms.iter().any(|t| test_in(t, ctx, random)),
        Condition::AllOf(terms) => terms.iter().all(|t| test_in(t, ctx, random)),
        Condition::Inverted(term) => !test_in(term, ctx, random),
        Condition::TableBonus {
            enchantment,
            chances,
        } => {
            let level = ctx
                .tool
                .map_or(0, |tool| enchantment_level(tool, *enchantment));
            let index = usize::try_from(level)
                .unwrap_or(0)
                .min(chances.len().saturating_sub(1));
            let chance = chances.get(index).copied().unwrap_or(0.0);
            random.next_float() < chance
        }
        Condition::RandomChance(chance) => {
            let chance = float(chance, random);
            random.next_float() < chance
        }
        Condition::MatchTool(matcher) => ctx.tool.is_some_and(|tool| item_matches(matcher, tool)),
        Condition::KilledByPlayer => ctx.entity.is_some_and(|e| e.killed_by_player),
        Condition::RandomChanceWithEnchantedBonus {
            enchantment,
            unenchanted,
            enchanted,
        } => {
            let level = ctx
                .entity
                .and_then(|e| e.attacker)
                .map_or(0, |attacker| attacker_level(attacker, *enchantment));
            let chance = if level > 0 {
                enchanted.calculate(level)
            } else {
                *unenchanted
            };
            random.next_float() < chance
        }
        Condition::EntityProperties { entity, predicate } => {
            let Some(roll) = ctx.entity else {
                return false;
            };
            let facts = match entity {
                EntityTarget::This => Some(roll.this),
                EntityTarget::Attacker => roll.attacker,
                EntityTarget::DirectAttacker => roll.direct_attacker,
                EntityTarget::AttackingPlayer => roll.attacking_player,
            };
            facts.is_some_and(|f| entity_matches(predicate, f, Some(ctx.world)))
        }
        Condition::DamageSource(predicate) => ctx.entity.is_some_and(|roll| {
            roll.source.is_some_and(|source| {
                damage_source_matches_with(
                    predicate,
                    source,
                    roll.attacker,
                    roll.direct_attacker,
                    Some(ctx.world),
                )
            })
        }),
        Condition::LocationCheck {
            offset,
            block,
            biomes,
        } => {
            let pos = BlockPos::new(
                ctx.pos.x + offset[0],
                ctx.pos.y + offset[1],
                ctx.pos.z + offset[2],
            );
            if block.is_none() && biomes.is_none() {
                return true;
            }
            // `LocationPredicate.matches`: nothing matches an unloaded position.
            let now = || ctx.world.is_loaded(pos).then(|| ctx.world.state(pos));
            let there = match ctx.around {
                Some(around) => around.state_at(*offset, now),
                None => now(),
            };
            there.is_some_and(|state| {
                block
                    .as_ref()
                    .is_none_or(|matcher| block_matches(matcher, state))
                    && biomes.as_ref().is_none_or(|set| {
                        set.contains(crate::environment::biome_zoom::biome_at(ctx.world, pos))
                    })
            })
        }
    }
}

/// The level of enchantment `id` on `entity`'s equipment (`EnchantmentHelper.
/// getEnchantmentLevel(enchantment, entity)`): the highest level among the slots the
/// enchantment is active in.
pub fn attacker_level(entity: &EntityFacts, id: u32) -> i32 {
    let Some(enchantment) = enchantments().get(id) else {
        return 0;
    };
    let mut best = 0;
    for slot in EQUIPMENT_ORDER {
        if !enchantment.matching_slot(slot) {
            continue;
        }
        if let Some((_, stack)) = entity.equipment.iter().find(|(s, _)| *s == slot) {
            best = best.max(enchantment_level(stack, id));
        }
    }
    best
}

/// Whether a block predicate matches `state`.
pub fn block_matches(matcher: &BlockMatcher, state: u16) -> bool {
    if let Some(blocks) = &matcher.blocks {
        let Some(id) = block_index(state).and_then(|i| u32::try_from(i).ok()) else {
            return false;
        };
        if !blocks.contains(id) {
            return false;
        }
    }
    matcher
        .state
        .iter()
        .all(|(name, m)| property_matches(state, name, m))
}

/// `StatePropertiesPredicate`: the property must exist and the value parse.
fn property_matches(state: u16, name: &str, matcher: &PropertyMatcher) -> bool {
    let Some(block) = block_of_state(state) else {
        return false;
    };
    let Some(property) = block.properties.iter().find(|p| p.name == name) else {
        return false;
    };
    let Some(value) = plank_data::blocks::property_of(state, name) else {
        return false;
    };
    let index_of = |v: &str| property.values.iter().position(|x| *x == v);
    match matcher {
        PropertyMatcher::Exact(expected) => index_of(expected).is_some() && value == expected,
        PropertyMatcher::Range { min, max } => {
            // Integer properties compare by number, others by declaration order.
            let rank = |v: &str| -> Option<i64> {
                v.parse::<i64>()
                    .ok()
                    .or_else(|| index_of(v).and_then(|i| i64::try_from(i).ok()))
            };
            let Some(current) = rank(value) else {
                return false;
            };
            let lower = min.as_deref().map(|m| index_of(m).and(rank(m)));
            let upper = max.as_deref().map(|m| index_of(m).and(rank(m)));
            if matches!(lower, Some(None)) || matches!(upper, Some(None)) {
                return false;
            }
            lower.flatten().is_none_or(|l| current >= l)
                && upper.flatten().is_none_or(|u| current <= u)
        }
    }
}

/// Whether an item predicate matches `stack` (items, then enchantment levels).
pub fn item_matches(matcher: &ItemMatcher, stack: &ItemStack) -> bool {
    if let Some(items) = &matcher.items
        && !items.contains(u32::from(stack.item().raw()))
    {
        return false;
    }
    matcher.enchantments.iter().all(|e| {
        let Some(ComponentValue::Enchantments(enchantments)) =
            stack.get(ComponentType::ENCHANTMENTS)
        else {
            return false;
        };
        enchantments.levels.iter().any(|(id, level)| {
            e.enchantments
                .as_ref()
                .is_none_or(|set| set.contains(id.id()))
                && e.min.is_none_or(|min| *level >= min)
                && e.max.is_none_or(|max| *level <= max)
        })
    })
}

/// `EnchantRandomlyFunction.run`: the candidates (the options, or every enchantment) that can
/// enchant the stack unless it is a book or compatibility is off; one of them
/// (`Util.getRandomSafe`: `nextInt(size)`, nothing without candidates) at a level drawn from 1
/// to its maximum (`Mth.nextInt`); a book becomes an enchanted book holding it.
fn enchant_randomly(
    drop: &mut Drop,
    options: Option<&[u32]>,
    only_compatible: bool,
    random: &mut dyn RandomSource,
) {
    use plank_items::components::records::Enchantments;
    use plank_items::registry::{Enchantments as Registry, Ref};
    let book = drop.item.name() == "minecraft:book";
    let check = !book && only_compatible;
    let all: Vec<u32>;
    let options = if let Some(options) = options {
        options
    } else {
        all = crate::enchant::registry::enchantments()
            .iter()
            .map(|e| e.id)
            .collect();
        &all
    };
    let candidates: Vec<u32> = options
        .iter()
        .copied()
        .filter(|&id| !check || supports(id, drop.item))
        .collect();
    if candidates.is_empty() {
        return;
    }
    let size = i32::try_from(candidates.len()).unwrap_or(i32::MAX);
    let index = usize::try_from(random.next_int_bounded(size)).unwrap_or(0);
    let id = candidates[index];
    let max = crate::enchant::registry::enchantments()
        .get(id)
        .map_or(1, |e| e.max_level);
    let level = if max <= 1 {
        1
    } else {
        random.next_int_bounded(max) + 1
    };
    let Some(enchantment) = Ref::<Registry>::from_id(id) else {
        return;
    };
    let ty = if book {
        drop.item = ItemId::from_name("minecraft:enchanted_book").unwrap_or(drop.item);
        drop.count = 1;
        drop.patch = ComponentPatch::default();
        ComponentType::STORED_ENCHANTMENTS
    } else if drop.item.name() == "minecraft:enchanted_book" {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    };
    let mut levels = match drop.get(ty) {
        Some(ComponentValue::Enchantments(e)) => e.levels.clone(),
        _ => std::collections::BTreeMap::new(),
    };
    let current = levels.get(&enchantment).copied().unwrap_or(0);
    levels.insert(enchantment, current.max(level));
    drop.patch.set(
        ty,
        ComponentValue::Enchantments(std::sync::Arc::new(Enchantments { levels })),
    );
}

/// `Enchantment.canEnchant(stack)`: the item is in the enchantment's `supported_items` (a
/// tag, an item or a list of items).
fn supports(enchantment: u32, item: ItemId) -> bool {
    let Some(json) = plank_data::registry::registry_data("minecraft:enchantment")
        .and_then(|entries| entries.get(usize::try_from(enchantment).ok()?))
        .map(|(_, json)| *json)
    else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let raw = u32::from(item.raw());
    let matches = |name: &str| match name.strip_prefix('#') {
        Some(tag) => {
            plank_data::tags::registry_tag("minecraft:item", tag).is_some_and(|t| t.contains(raw))
        }
        None => item.name() == name || format!("minecraft:{name}") == item.name(),
    };
    match value.get("supported_items") {
        Some(serde_json::Value::String(name)) => matches(name),
        Some(serde_json::Value::Array(list)) => list
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(matches),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use plank_data::{GameVersion, game_data};

    use super::*;

    #[test]
    fn enchantment_support_follow_both_version_data_sets() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let frost = plank_items::registry::id_of("minecraft:enchantment", "minecraft:frost_walker")
            .unwrap();
        let boot = ItemId::from_name("minecraft:diamond_boots").unwrap();
        let stick = ItemId::from_name("minecraft:stick").unwrap();
        let results = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || (supports(frost, boot), supports(frost, stick)))
        });
        assert_eq!(results, [(true, false); 2]);
    }

    /// `attacking_player` is the last damage player of the kill window, not the entity
    /// that dealt the last hit.
    #[test]
    fn attacking_player_is_the_player_of_the_kill_window() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let condition = crate::loot::table::decode_condition(&serde_json::json!({
            "type": "minecraft:entity_properties",
            "entity": "attacking_player",
            "predicate": {"minecraft:entity_type": "minecraft:player"}
        }))
        .unwrap();
        let world = crate::world::memory::MemoryWorld::new();
        let ctx = LootContext {
            world: &world,
            pos: BlockPos::new(0, 0, 0),
            state: 0,
            block_entity: None,
            tool: None,
            entity_present: true,
            luck: 0.0,
            maps: None,
            around: None,
        };
        let this = EntityFacts::of_ref(crate::entity::EntityRef::Stored(1));
        let player = EntityFacts::of_ref(crate::entity::EntityRef::Player(2));
        let mut random = crate::loot::random::LegacyRandom::new(1);
        for (last_player, expected) in [(Some(&player), true), (None, false)] {
            let roll = EntityRoll {
                this: &this,
                attacker: None,
                direct_attacker: None,
                source: None,
                killed_by_player: last_player.is_some(),
                attacking_player: last_player,
            };
            assert_eq!(
                test_with_entity(&condition, &ctx, Some(&roll), &mut random),
                expected
            );
        }
    }
}
