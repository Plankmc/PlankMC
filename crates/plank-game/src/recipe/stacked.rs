//! `StackedContents`: item amounts and the bipartite ingredient picker used by shapeless
//! matching and recipe-book placement.
//!
//! Each ingredient takes `amount` units of one item; an item can serve several ingredients
//! while it has enough units. Vanilla walks augmenting paths over a bit set in hash-map item
//! order; Plank finds an assignment with the same answer but picks items deterministically:
//! items are tried in the order they were first accounted (inventory slot order, then the
//! grid), ingredients in recipe order (RC §4.4, D29).

use plank_items::ItemId;

use super::ingredient::Ingredient;

/// Item amounts in first-accounted order.
#[derive(Debug, Clone, Default)]
pub struct StackedContents {
    entries: Vec<(ItemId, i32)>,
}

impl StackedContents {
    /// Empty contents.
    pub fn new() -> Self {
        Self::default()
    }

    /// `account(item, count)`.
    pub fn account(&mut self, item: ItemId, count: i32) {
        if item.is_air() || count <= 0 {
            return;
        }
        match self.entries.iter_mut().find(|(i, _)| *i == item) {
            Some((_, amount)) => *amount += count,
            None => self.entries.push((item, count)),
        }
    }

    /// The available amount of an item.
    pub fn amount(&self, item: ItemId) -> i32 {
        self.entries
            .iter()
            .find(|(i, _)| *i == item)
            .map_or(0, |(_, a)| *a)
    }

    /// `tryPick(ingredients, amount, output)`: whether every ingredient can take `amount`
    /// units of one item; on success the item chosen per ingredient, in ingredient order.
    pub fn try_pick(&self, ingredients: &[&Ingredient], amount: i32) -> Option<Vec<ItemId>> {
        if amount <= 0 {
            return Some(Vec::new());
        }
        let items: Vec<(ItemId, i32)> = self
            .entries
            .iter()
            .filter(|(item, a)| *a > 0 && ingredients.iter().any(|i| i.test(*item)))
            .copied()
            .collect();
        let capacity: Vec<i32> = items.iter().map(|(_, a)| a / amount).collect();
        let accepts: Vec<Vec<bool>> = ingredients
            .iter()
            .map(|g| items.iter().map(|(item, _)| g.test(*item)).collect())
            .collect();
        let mut picker = Picker {
            accepts: &accepts,
            capacity: &capacity,
            used: vec![0; items.len()],
            assigned: vec![None; ingredients.len()],
            visited: vec![false; items.len()],
        };
        for ingredient in 0..ingredients.len() {
            picker.visited.fill(false);
            if !picker.augment(ingredient) {
                return None;
            }
        }
        Some(
            picker
                .assigned
                .iter()
                .map(|a| a.map_or(ItemId::AIR, |i| items[i].0))
                .collect(),
        )
    }

    /// `getResultUpperBound`: the smallest, over ingredients, of the largest amount of an
    /// accepted item.
    fn upper_bound(&self, ingredients: &[&Ingredient]) -> i32 {
        ingredients
            .iter()
            .map(|g| {
                self.entries
                    .iter()
                    .filter(|(item, _)| g.test(*item))
                    .map(|(_, a)| *a)
                    .max()
                    .unwrap_or(0)
            })
            .min()
            .unwrap_or(i32::MAX)
    }

    /// `tryPickAll(ingredients, maxSize)`: the largest amount every ingredient can take (a
    /// binary search like vanilla's) and the items chosen for it.
    pub fn try_pick_all(
        &self,
        ingredients: &[&Ingredient],
        amount_limit: i32,
    ) -> (i32, Vec<ItemId>) {
        // `known_feasible` can be picked; `first_unproven` is one past the largest amount
        // that could still work, so each trial amount is the midpoint of the two.
        let mut known_feasible = 0;
        let mut first_unproven = amount_limit
            .min(self.upper_bound(ingredients))
            .saturating_add(1);
        loop {
            let trial_amount = i32::midpoint(known_feasible, first_unproven);
            let Some(chosen_items) = self.try_pick(ingredients, trial_amount) else {
                first_unproven = trial_amount;
                continue;
            };
            if first_unproven - known_feasible <= 1 {
                return (trial_amount, chosen_items);
            }
            known_feasible = trial_amount;
        }
    }
}

/// Augmenting-path matching of ingredients to items with per-item capacities.
struct Picker<'a> {
    accepts: &'a [Vec<bool>],
    capacity: &'a [i32],
    used: Vec<i32>,
    assigned: Vec<Option<usize>>,
    visited: Vec<bool>,
}

impl Picker<'_> {
    fn augment(&mut self, ingredient: usize) -> bool {
        for item in 0..self.capacity.len() {
            if !self.accepts[ingredient][item] || self.visited[item] {
                continue;
            }
            self.visited[item] = true;
            if self.used[item] < self.capacity[item] {
                self.used[item] += 1;
                self.assigned[ingredient] = Some(item);
                return true;
            }
            // Full: try moving one of the ingredients it serves to another item.
            for other in 0..self.assigned.len() {
                if self.assigned[other] == Some(item) && other != ingredient {
                    self.assigned[other] = None;
                    self.used[item] -= 1;
                    if self.augment(other) {
                        self.used[item] += 1;
                        self.assigned[ingredient] = Some(item);
                        return true;
                    }
                    self.assigned[other] = Some(item);
                    self.used[item] += 1;
                }
            }
        }
        false
    }
}
