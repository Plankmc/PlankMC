//! 26.4's check of a `/loot` table argument against the parameters its source offers
//! (`Validatable.validate` with the source's `ContextKeySet`; 26.3 has no such check).
//!
//! A function that reads a parameter the set lacks fails the check. A condition that
//! reads one does not: it is constantly false, and what a constantly false pool,
//! entry or function guards is skipped where the official walk skips it (a pool
//! whole; an entry's own functions are walked regardless, as are its children).

use super::table::{Condition, EntityTarget, Entry, EntryKind, Function, FunctionKind, LootTable};

/// The parameters of a `/loot` source: both offer `origin` and `this_entity`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamSet {
    /// `minecraft:chest` (the `loot` source).
    Chest,
    /// `minecraft:fishing` (the `fish` source), which adds the tool.
    Fishing,
}

/// Whether `table`, and every table it names, reads only what `set` offers.
pub fn fits(table: &LootTable, set: ParamSet) -> bool {
    table_fits(table, set, &mut Vec::new())
}

fn table_fits(table: &LootTable, set: ParamSet, visited: &mut Vec<String>) -> bool {
    table.pools.iter().all(|pool| {
        !can_pass(pool.condition.as_ref(), set)
            || (functions_fit(&pool.modifier, set)
                && pool
                    .entries
                    .iter()
                    .all(|entry| entry_fits(entry, set, visited)))
    }) && functions_fit(&table.modifier, set)
}

fn entry_fits(entry: &Entry, set: ParamSet, visited: &mut Vec<String>) -> bool {
    // A single entry's functions are checked whatever its condition; a composite's only
    // when the condition can pass (`LootPoolEntryContainer.validate`).
    let composite = matches!(
        entry.kind,
        EntryKind::Alternatives(_) | EntryKind::Group(_) | EntryKind::Sequence(_)
    );
    (composite && !can_pass(entry.condition.as_ref(), set) || functions_fit(&entry.modifier, set))
        && match &entry.kind {
            EntryKind::Alternatives(children)
            | EntryKind::Group(children)
            | EntryKind::Sequence(children) => {
                children.iter().all(|child| entry_fits(child, set, visited))
            }
            EntryKind::InlineTable(table) => table_fits(table, set, visited),
            EntryKind::Table(id) => {
                // A table that names itself fails the official check too.
                if visited.contains(id) {
                    return false;
                }
                visited.push(id.clone());
                let fits =
                    super::table_by_id(id).is_none_or(|table| table_fits(table, set, visited));
                visited.pop();
                fits
            }
            EntryKind::Item(_) | EntryKind::Dynamic(_) | EntryKind::Empty => true,
        }
}

fn functions_fit(functions: &[Function], set: ParamSet) -> bool {
    functions.iter().all(|function| {
        !can_pass(function.condition.as_ref(), set)
            || match &function.kind {
                FunctionKind::ApplyBonus { .. } => set == ParamSet::Fishing,
                // Both sources offer `this_entity` and no other entity.
                FunctionKind::SetName { resolver, .. } => {
                    resolver.is_none_or(|entity| entity == EntityTarget::This)
                }
                FunctionKind::EnchantRandomly {
                    additional_cost, ..
                } => !additional_cost,
                FunctionKind::Item(modifier) => !modifier.0.needs_additional_cost_parameter(),
                FunctionKind::CopyState { .. }
                | FunctionKind::CopyComponents { .. }
                | FunctionKind::EnchantedCountIncrease { .. } => false,
                _ => true,
            }
    })
}

fn can_pass(condition: Option<&Condition>, set: ParamSet) -> bool {
    condition.is_none_or(|condition| constant(condition, set) != Some(false))
}

/// The value `condition` has in every roll of `set`, when it has one
/// (`LootItemCondition.constantValue`).
fn constant(condition: &Condition, set: ParamSet) -> Option<bool> {
    let all = |terms: &[Condition], decides: bool| {
        let mut result = Some(!decides);
        for term in terms {
            match constant(term, set) {
                Some(value) if value == decides => return Some(decides),
                None => result = None,
                Some(_) => {}
            }
        }
        result
    };
    match condition {
        Condition::SurvivesExplosion => Some(true),
        Condition::AnyOf(terms) => all(terms, true),
        Condition::AllOf(terms) => all(terms, false),
        Condition::Inverted(term) => constant(term, set).map(|value| !value),
        Condition::MatchTool(_) => (set == ParamSet::Chest).then_some(false),
        Condition::MatchBlock(_) | Condition::KilledByPlayer | Condition::DamageSource(_) => {
            Some(false)
        }
        Condition::EntityProperties { entity, .. } => {
            (*entity != EntityTarget::This).then_some(false)
        }
        Condition::EntityPresent
        | Condition::TableBonus { .. }
        | Condition::RandomChance(_)
        | Condition::RandomChanceWithEnchantedBonus { .. }
        | Condition::LocationCheck { .. } => None,
    }
}
