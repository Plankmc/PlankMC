//! Entity loot tables (M11a design D6, package DR): the 109 entity tables of
//! `loot_entities.json`, the gift tables (`gameplay/chicken_lay`, `gameplay/armadillo_shed`,
//! `brush/armadillo`) and the roll through the level's random sequences.
//!
//! Every entity table names a `random_sequence`: the roll draws from
//! [`crate::world::WorldContext::loot_sequences`] under that id, so successive rolls of one
//! table continue one sequence like vanilla's `RandomSequences`. A non-zero
//! `DeathLootTableSeed` rolls with a fresh [`LegacyRandom`] seeded with it instead. A table
//! without a sequence draws from the level random.

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::eval::{EntityRoll, LootContext, generate_entity};
use super::random::{LegacyRandom, RandomSequences};
use super::table::{LootTable, decode_entity_table};
use crate::world::BlockWorld;

/// The gift tables of `gameplay/` and `brush/` that the data's entity tables do not hold (they
/// are `minecraft:gift` tables of one pool each).
pub(super) const GIFT_TABLES: [(&str, &str); 8] = [
    // M11d TT: a growing turtle's gift (one scute), dropped at the age boundary.
    (
        "minecraft:gameplay/turtle_grow",
        r#""#,
    ),
    // M11d SN: the sniffer's digging gift (torchflower seeds or a pitcher pod).
    (
        "minecraft:gameplay/sniffer_digging",
        r#""#,
    ),
    // M11d CT: the cat's morning gift, dropped when its sleeping owner wakes up.
    (
        "minecraft:gameplay/cat_morning_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/chicken_lay",
        r#""#,
    ),
    (
        "minecraft:gameplay/armadillo_shed",
        r#""#,
    ),
    (
        "minecraft:brush/armadillo",
        r#""#,
    ),
    // M11d PN: the panda's sneeze gift (one slime ball in 700).
    (
        "minecraft:gameplay/panda_sneeze",
        r#""#,
    ),
    // M11c1 PG: the piglin's bartering.
    (
        "minecraft:gameplay/piglin_bartering",
        r#""#,
    ),
];

/// M11e WG: the hero-of-the-village gift tables, one per profession (`baby_gift` for a baby,
/// `unemployed_gift` for the professions without one), from the vanilla data.
pub(super) const VILLAGER_GIFTS: [(&str, &str); 15] = [
    (
        "minecraft:gameplay/hero_of_the_village/armorer_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/butcher_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/cartographer_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/cleric_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/farmer_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/fisherman_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/fletcher_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/leatherworker_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/librarian_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/mason_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/shepherd_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/toolsmith_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/weaponsmith_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/unemployed_gift",
        r#""#,
    ),
    (
        "minecraft:gameplay/hero_of_the_village/baby_gift",
        r#""#,
    ),
];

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
    pub(super) errors: Vec<String>,
}

impl EntityTables {
    /// The table `id` (`minecraft:entities/zombie`).
    pub fn get(&self, id: &str) -> Option<&LootTable> {
        self.by_id.get(id)
    }

    /// Number of decoded tables.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Whether no table decoded.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Tables that failed to decode (`id: reason`); empty for the shipped data.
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
    static TABLES: [OnceLock<EntityTables>; 2] = [OnceLock::new(), OnceLock::new()];
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let slot = match version {
        plank_data::GameVersion::V26_3 => &TABLES[0],
        plank_data::GameVersion::V26_4 => &TABLES[1],
    };
    slot.get_or_init(|| {
        plank_data::game_data::with_version(version, || {
            decode_entity_tables(
                crate::embedded::loot_entities_json(version),
                crate::embedded::loot_chests_json(version),
            )
        })
    })
}

/// The entity or gift table `id`.
pub fn entity_table(id: &str) -> Option<&'static LootTable> {
    entity_tables().get(id)
}

/// Decodes a `loot_entities.json` document, then the gift tables, then the container tables
/// of `loot_chests.json` (the tables a `LootTable` of a container names; `loot_table` entries
/// of one table find the others here).
pub fn decode_entity_tables(json: &str, chests_json: &str) -> EntityTables {
    let mut out = EntityTables::default();
    let empty = serde_json::Map::new();
    let predicates = decode_document(&mut out, "loot_entities.json", json, &empty);
    for &(id, json) in GIFT_TABLES
        .iter()
        .chain(VILLAGER_GIFTS.iter())
        .chain(super::fishing::FISHING_TABLES.iter())
    {
        let value: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
        match decode_entity_table(&value, &predicates) {
            Ok(table) => {
                out.by_id.insert(id.to_owned(), table);
            }
            Err(e) => out.errors.push(format!("{id}: {e}")),
        }
    }
    decode_document(&mut out, "loot_chests.json", chests_json, &empty);
    out
}

/// Decodes the tables of one document into `out`; returns the document's predicates.
fn decode_document(
    out: &mut EntityTables,
    name: &str,
    json: &str,
    fallback: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let document: serde_json::Value = match serde_json::from_str(json) {
        Ok(document) => document,
        Err(e) => {
            out.errors.push(format!("{name}: {e}"));
            return fallback.clone();
        }
    };
    let predicates = document
        .get("predicates")
        .and_then(serde_json::Value::as_object)
        .unwrap_or(fallback)
        .clone();
    let Some(tables) = document
        .get("tables")
        .and_then(serde_json::Value::as_object)
    else {
        out.errors.push(format!("{name}: no tables"));
        return predicates;
    };
    for (id, value) in tables {
        match decode_entity_table(value, &predicates) {
            Ok(table) => {
                out.by_id.insert(id.clone(), table);
            }
            Err(e) => out.errors.push(format!("{id}: {e}")),
        }
    }
    predicates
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
    let Some(table) = entity_table(table_id) else {
        return Vec::new();
    };
    if seed != 0 {
        let mut random = LegacyRandom::new(seed);
        return generate(&*world, table, params, origin, luck, &mut random);
    }
    if let Some(sequence) = &table.random_sequence {
        let mut sequences =
            std::mem::replace(&mut world.context().loot_sequences, RandomSequences::new(0));
        let mut random = sequences.get(sequence).clone();
        let items = generate(&*world, table, params, origin, luck, &mut random);
        *sequences.get(sequence) = random;
        world.context().loot_sequences = sequences;
        items
    } else {
        let mut random = world.context().random.clone();
        let items = generate(&*world, table, params, origin, luck, &mut random);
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
        };
        match entity_roll {
            Some(params) => generate_entity(table, &ctx, params, random),
            None => super::eval::generate(table, &ctx, random),
        }
    };
    if let Some(sequence) = &table.random_sequence {
        let mut sequences =
            std::mem::replace(&mut world.context().loot_sequences, RandomSequences::new(0));
        let mut random = sequences.get(sequence).clone();
        let items = run(world, &mut random);
        *sequences.get(sequence) = random;
        world.context().loot_sequences = sequences;
        items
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
    random: &mut dyn super::random::RandomSource,
) -> Vec<ItemStack> {
    let ctx = LootContext {
        world,
        pos: origin,
        state: 0,
        block_entity: None,
        tool: None,
        entity_present: true,
        luck,
        maps: world.exploration_maps(),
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
