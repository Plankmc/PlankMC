//! Entity loot tables (M11a design D6, package DR) with the gift, fishing, archaeology and
//! container tables, and the roll through the level's random sequences.
//!
//! Every entity table names a `random_sequence`: the roll draws from
//! [`crate::world::WorldContext::loot_sequences`] under that id, so successive rolls of one
//! table continue one sequence like vanilla's `RandomSequences`. A non-zero
//! `DeathLootTableSeed` rolls with a fresh [`LegacyRandom`] seeded with it instead. A table
//! without a sequence draws from the level random.

use plank_data::registry::full_name;
use std::collections::HashMap;

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::eval::{EntityRoll, LootContext, generate_entity};
use super::random::LegacyRandom;
use super::table::{LootTable, decode_entity_table};
use crate::world::BlockWorld;

/// The folder of the trial spawner reward tables.
const REWARD_PREFIX: &str = "minecraft:spawners/";

/// Whether `id` is one of the trial chamber's reward or equipment tables.
fn is_trial_chamber(id: &str) -> bool {
    id.starts_with("minecraft:chests/trial_chambers/reward")
        || id.starts_with("minecraft:equipment/")
}

/// The decoded entity and gift tables, by table id, and the decoding failures.
#[derive(Debug, Default)]
pub struct EntityTables {
    by_id: HashMap<String, LootTable>,
    /// The equipment and trial spawner reward tables, which [`Self::get`] and
    /// [`Self::ids`] do not list.
    hidden: HashMap<String, LootTable>,
    /// The built-in predicates these tables name.
    pub(super) predicates: serde_json::Map<String, serde_json::Value>,
    pub(super) errors: Vec<String>,
}

impl EntityTables {
    /// The table `id` (`minecraft:entities/zombie`).
    pub fn get(&self, id: &str) -> Option<&LootTable> {
        self.by_id.get(&*full_name(id))
    }

    /// The registered table `id`: [`Self::get`]'s, or a trial spawner reward table.
    pub fn registered(&self, id: &str) -> Option<&LootTable> {
        self.get(id).or_else(|| self.reward(id))
    }

    /// The ids of the reward tables, which [`Self::ids`] does not list and
    /// [`Self::trial_chamber_ids`] does not either.
    pub fn reward_ids(&self) -> impl Iterator<Item = &String> {
        self.hidden
            .keys()
            .filter(|id| id.starts_with(REWARD_PREFIX))
    }

    /// Number of decoded tables.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Whether no table decoded.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Tables that failed to decode (`id: reason`); empty after a successful start.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// The ids of the decoded tables, in no particular order.
    pub fn ids(&self) -> Vec<String> {
        self.by_id.keys().cloned().collect()
    }

    /// The trial chamber reward or equipment table `id`.
    pub fn trial_chamber(&self, id: &str) -> Option<&LootTable> {
        if !is_trial_chamber(id) {
            return None;
        }
        self.hidden.get(id).or_else(|| self.by_id.get(id))
    }

    /// The ids of the trial chamber tables, in no particular order.
    pub fn trial_chamber_ids(&self) -> Vec<String> {
        self.hidden
            .keys()
            .chain(self.by_id.keys())
            .filter(|id| is_trial_chamber(id))
            .cloned()
            .collect()
    }

    /// The trial spawner reward table `id`.
    pub fn reward(&self, id: &str) -> Option<&LootTable> {
        let id = &*full_name(id);
        if !id.starts_with(REWARD_PREFIX) {
            return None;
        }
        self.hidden.get(id)
    }

    /// Decodes the table `id` into the map it belongs to.
    pub(super) fn add(
        &mut self,
        id: &str,
        value: &serde_json::Value,
        predicates: &serde_json::Map<String, serde_json::Value>,
    ) {
        match decode_entity_table(value, predicates) {
            Ok(table) => {
                let hidden =
                    id.starts_with(REWARD_PREFIX) || id.starts_with("minecraft:equipment/");
                let map = if hidden {
                    &mut self.hidden
                } else {
                    &mut self.by_id
                };
                map.insert(id.to_owned(), table);
            }
            Err(e) => self.errors.push(format!("{id}: {e}")),
        }
    }
}

/// Every entity and gift table, decoded on first use.
pub fn entity_tables() -> &'static EntityTables {
    entity_tables_of(plank_data::game_data::current())
}

/// Every entity and gift table of `version`, decoded on first use.
pub fn entity_tables_of(version: plank_data::GameVersion) -> &'static EntityTables {
    super::installed::entity_tables(version)
}

/// The entity or gift table `id`.
pub fn entity_table(id: &str) -> Option<&'static LootTable> {
    entity_tables().get(id)
}

/// The default table of an entity type (`getDefaultLootTable`): `minecraft:entities/<name>`.
pub fn default_table_id(type_name: &str) -> String {
    format!(
        "minecraft:entities/{}",
        type_name.strip_prefix("minecraft:").unwrap_or(type_name)
    )
}

/// Rolls the table `table_id` for `params` at `origin` with `luck`
/// (`LootTable.getRandomItems(params, seed)`): a non-zero `seed` draws from a fresh
/// [`LegacyRandom`], otherwise the table's own sequence of the level's
/// [`crate::world::WorldContext::loot_sequences`] (the level random for a table without one).
/// An unknown table gives nothing.
pub fn roll(
    world: &mut dyn BlockWorld,
    table_id: &str,
    seed: i64,
    params: &EntityRoll<'_>,
    origin: BlockPos,
    luck: f32,
) -> Vec<ItemStack> {
    roll_with_tool(world, table_id, seed, params, origin, luck, None)
}

/// [`roll`] with `TOOL` (the fishing rod, the brush).
#[allow(clippy::too_many_arguments, reason = "one parameter per loot fact")]
pub fn roll_with_tool(
    world: &mut dyn BlockWorld,
    table_id: &str,
    seed: i64,
    params: &EntityRoll<'_>,
    origin: BlockPos,
    luck: f32,
    tool: Option<&ItemStack>,
) -> Vec<ItemStack> {
    let Some(table) = entity_table(table_id) else {
        return Vec::new();
    };
    if seed != 0 {
        let mut random = LegacyRandom::new(seed);
        return generate(&*world, table, params, origin, luck, tool, &mut random);
    }
    if let Some(sequence) = &table.random_sequence {
        super::with_sequence(world, sequence, |world, random| {
            generate(world, table, params, origin, luck, tool, random)
        })
    } else {
        let mut random = world.context().random.clone();
        let items = generate(&*world, table, params, origin, luck, tool, &mut random);
        world.context().random = random;
        items
    }
}

/// Rolls `table` once with the parameters a `/loot` source builds (`LootTable.getRandomItems`
/// with no seed: the table's own sequence of the level, else the level random; luck 0). The
/// context is a block roll's (`state`, `block_entity` at `block_entity_pos`, `tool`,
/// `entity_present`) and, with `entity_roll`, an entity roll's over it.
#[allow(
    clippy::too_many_arguments,
    reason = "one loot context per source kind"
)]
pub fn roll_table(
    world: &mut dyn BlockWorld,
    table: &LootTable,
    pos: BlockPos,
    state: u16,
    block_entity_pos: Option<BlockPos>,
    tool: Option<&ItemStack>,
    entity_present: bool,
    entity_roll: Option<&EntityRoll<'_>>,
) -> Vec<ItemStack> {
    let run = |world: &dyn BlockWorld, random: &mut dyn super::random::RandomSource| {
        let block_entity = block_entity_pos.and_then(|pos| world.block_entity(pos));
        let ctx = LootContext {
            world,
            pos,
            state,
            block_entity,
            tool,
            entity_present,
            luck: 0.0,
            maps: world.exploration_maps(),
            around: None,
        };
        match entity_roll {
            Some(params) => generate_entity(table, &ctx, params, random),
            None => super::eval::generate(table, &ctx, random),
        }
    };
    if let Some(sequence) = &table.random_sequence {
        super::with_sequence(world, sequence, run)
    } else {
        let mut random = world.context().random.clone();
        let items = run(world, &mut random);
        world.context().random = random;
        items
    }
}

fn generate(
    world: &dyn BlockWorld,
    table: &LootTable,
    params: &EntityRoll<'_>,
    origin: BlockPos,
    luck: f32,
    tool: Option<&ItemStack>,
    random: &mut dyn super::random::RandomSource,
) -> Vec<ItemStack> {
    let ctx = LootContext {
        world,
        pos: origin,
        state: 0,
        block_entity: None,
        tool,
        entity_present: true,
        luck,
        maps: world.exploration_maps(),
        around: None,
    };
    generate_entity(table, &ctx, params, random)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enchant::condition::EntityFacts;
    use crate::entity::EntityRef;
    use crate::loot::random::{LegacyRandom, RandomSequences, RandomSource, sequence};
    use crate::world::memory::MemoryWorld;

    /// The cat's morning gift rolls its own `gameplay/cat_morning_gift` sequence (never
    /// the level random): twenty gifts match the sequence's weighted picks at total
    /// weight 62, and the level random is untouched by them.
    #[test]
    fn cat_morning_gift_rolls_its_own_sequence() {
        let mut world = MemoryWorld::new();
        world.context().loot_sequences = RandomSequences::new(11);
        world.context().random = LegacyRandom::new(99);
        let this = EntityFacts::of_ref(EntityRef::Stored(1));
        let params = EntityRoll {
            this: &this,
            attacker: None,
            direct_attacker: None,
            source: None,
            killed_by_player: false,
            attacking_player: None,
        };
        let weights = [
            ("minecraft:rabbit_hide", 10),
            ("minecraft:rabbit_foot", 10),
            ("minecraft:chicken", 10),
            ("minecraft:feather", 10),
            ("minecraft:rotten_flesh", 10),
            ("minecraft:string", 10),
            ("minecraft:phantom_membrane", 2),
        ];
        let mut mirror = sequence(11, "minecraft:gameplay/cat_morning_gift");
        for _ in 0..20 {
            let mut index = mirror.next_int_bounded(62);
            let mut expected = weights[0].0;
            for (name, weight) in weights {
                index -= weight;
                if index < 0 {
                    expected = name;
                    break;
                }
            }
            let items = roll(
                &mut world,
                "minecraft:gameplay/cat_morning_gift",
                0,
                &params,
                BlockPos::new(0, 0, 0),
                0.0,
            );
            assert_eq!(items.len(), 1, "one gift per roll");
            assert_eq!(items[0].item().name(), expected);
        }
        let mut fresh = LegacyRandom::new(99);
        assert_eq!(
            world.context().random.clone().next_long(),
            fresh.next_long(),
            "the gifts drew nothing from the level random"
        );
    }
}
