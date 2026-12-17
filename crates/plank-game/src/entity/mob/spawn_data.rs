//! Registry-backed biome and structure spawn lists plus spawn-cost potential.
//!
//! The generated registry JSON remains the single source of truth. This module decodes it once
//! into the small runtime records natural and chunk-generation spawning consume.

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_data::GameVersion;
use plank_data::entities::MobCategory;
use plank_data::game_data::current;
use plank_types::BlockPos;
use serde_json::Value;

use super::natural::SpawnEntry;
use crate::entity::types::type_id;

/// One biome spawn-cost entry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnCost {
    /// Maximum potential energy accepted for the candidate.
    pub energy_budget: f64,
    /// Charge contributed by and tested for this type.
    pub charge: f64,
}

/// Which part of a structure's bounds supplies an override.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideBounds {
    /// The complete structure start bounds.
    Full,
    /// Individual structure-piece bounds.
    Piece,
}

/// One structure/category spawn override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureOverride {
    /// Bounds used when testing whether the candidate is inside the structure.
    pub bounds: OverrideBounds,
    /// How far the [`OverrideBounds::Full`] box grows on every side: 12 when the structure
    /// adapts the terrain (`Structure.adjustBoundingBox`), otherwise 0.
    pub margin: i32,
    /// Replacement weighted entries. An empty slice intentionally disables the category.
    pub spawns: Vec<SpawnEntry>,
}

#[derive(Debug, Default)]
struct BiomeSpawnData {
    categories: [Vec<SpawnEntry>; 8],
    costs: HashMap<i32, SpawnCost>,
    creature_probability: f64,
}

fn category_index(category: MobCategory) -> Option<usize> {
    use MobCategory as C;
    match category {
        C::Monster => Some(0),
        C::Creature => Some(1),
        C::Ambient => Some(2),
        C::Axolotls => Some(3),
        C::UndergroundWaterCreature => Some(4),
        C::WaterCreature => Some(5),
        C::WaterAmbient => Some(6),
        C::Misc => Some(7),
        C::Unset => None,
    }
}

fn category_name(category: MobCategory) -> Option<&'static str> {
    use MobCategory as C;
    match category {
        C::Monster => Some("monster"),
        C::Creature => Some("creature"),
        C::Ambient => Some("ambient"),
        C::Axolotls => Some("axolotls"),
        C::UndergroundWaterCreature => Some("underground_water_creature"),
        C::WaterCreature => Some("water_creature"),
        C::WaterAmbient => Some("water_ambient"),
        C::Misc => Some("misc"),
        C::Unset => None,
    }
}

fn count(value: Option<&Value>) -> Option<(i32, i32)> {
    let value = value?;
    if let Some(value) = value.as_i64().and_then(|value| i32::try_from(value).ok()) {
        return Some((value, value));
    }
    Some((
        value
            .get("min_inclusive")?
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())?,
        value
            .get("max_inclusive")?
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())?,
    ))
}

fn entries(value: Option<&Value>) -> Vec<SpawnEntry> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let type_id = type_id(entry.get("type")?.as_str()?)?;
            let weight = entry
                .get("weight")?
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())?;
            let (min_count, max_count) = count(entry.get("count"))?;
            Some(SpawnEntry {
                type_id,
                weight,
                min_count,
                max_count,
            })
        })
        .collect()
}

/// Every biome's spawn data of `version`, decoded on first use.
fn biomes_of(version: GameVersion) -> &'static [BiomeSpawnData] {
    static BIOMES: [OnceLock<Vec<BiomeSpawnData>>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        GameVersion::V26_3 => &BIOMES[0],
        GameVersion::V26_4 => &BIOMES[1],
    };
    slot.get_or_init(|| {
        let data = match plank_data::registry::registry_data_tables(version)
            .iter()
            .find(|(name, _)| *name == "minecraft:worldgen/biome")
        {
            Some((_, entries)) => *entries,
            None => &[],
        };
        let Some(registry) =
            plank_data::registry::synced_registry_for(version, "minecraft:worldgen/biome")
        else {
            return Vec::new();
        };
        registry
            .entries
            .iter()
            .map(|name| {
                let json = data
                    .iter()
                    .find(|(id, _)| id == name)
                    .and_then(|(_, source)| serde_json::from_str::<Value>(source).ok());
                let probability = json
                    .as_ref()
                    .and_then(|json| json.get("attributes"))
                    .and_then(|attributes| {
                        attributes.get("minecraft:gameplay/creature_world_gen_spawn_probability")
                    })
                    .and_then(Value::as_f64)
                    .unwrap_or(0.1);
                let natural = json
                    .as_ref()
                    .and_then(|json| json.get("attributes"))
                    .and_then(|attributes| attributes.get("minecraft:gameplay/natural_mob_spawns"))
                    .and_then(|attribute| attribute.get("argument"));
                let by_category = natural.and_then(|natural| natural.get("spawns_by_category"));
                let categories = std::array::from_fn(|index| {
                    let category = match index {
                        0 => MobCategory::Monster,
                        1 => MobCategory::Creature,
                        2 => MobCategory::Ambient,
                        3 => MobCategory::Axolotls,
                        4 => MobCategory::UndergroundWaterCreature,
                        5 => MobCategory::WaterCreature,
                        6 => MobCategory::WaterAmbient,
                        _ => MobCategory::Misc,
                    };
                    entries(category_name(category).and_then(|name| by_category?.get(name)))
                });
                let costs = natural
                    .and_then(|natural| natural.get("spawn_costs"))
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, value)| {
                        Some((
                            type_id(name)?,
                            SpawnCost {
                                energy_budget: value.get("energy_budget")?.as_f64()?,
                                charge: value.get("charge")?.as_f64()?,
                            },
                        ))
                    })
                    .collect();
                BiomeSpawnData {
                    categories,
                    costs,
                    creature_probability: probability,
                }
            })
            .collect()
    })
}

fn biomes() -> &'static [BiomeSpawnData] {
    biomes_of(current())
}

/// The biome's weighted entries for `category`, in registry order.
pub fn biome_spawns(biome: u32, category: MobCategory) -> &'static [SpawnEntry] {
    let Some(index) = category_index(category) else {
        return &[];
    };
    biomes()
        .get(usize::try_from(biome).unwrap_or(usize::MAX))
        .map_or(&[], |biome| biome.categories[index].as_slice())
}

/// The biome's spawn cost for `type_id`.
pub fn biome_spawn_cost(biome: u32, type_id: i32) -> Option<SpawnCost> {
    biomes()
        .get(usize::try_from(biome).ok()?)?
        .costs
        .get(&type_id)
        .copied()
}

/// The biome's creature world-generation probability (vanilla default `0.1`).
pub fn creature_spawn_probability(biome: u32) -> f64 {
    biomes()
        .get(usize::try_from(biome).unwrap_or(usize::MAX))
        .map_or(0.1, |biome| biome.creature_probability)
}

/// Every structure's spawn overrides of `version`, decoded on first use.
fn structure_overrides_of(
    version: GameVersion,
) -> &'static HashMap<String, [Option<StructureOverride>; 8]> {
    static OVERRIDES: [OnceLock<HashMap<String, [Option<StructureOverride>; 8]>>; 2] =
        [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        GameVersion::V26_3 => &OVERRIDES[0],
        GameVersion::V26_4 => &OVERRIDES[1],
    };
    slot.get_or_init(|| {
        let mut result = HashMap::new();
        for (id, source) in plank_data::worldgen::tables(version).structures {
            let Some(json) = serde_json::from_str::<Value>(source).ok() else {
                continue;
            };
            let Some(overrides) = json.get("spawn_overrides") else {
                continue;
            };
            let margin = match json.get("terrain_adaptation").and_then(Value::as_str) {
                None | Some("none") => 0,
                Some(_) => plank_world::structure_bounds::TERRAIN_ADAPTATION_MARGIN,
            };
            for category in [
                MobCategory::Monster,
                MobCategory::Creature,
                MobCategory::Ambient,
                MobCategory::Axolotls,
                MobCategory::UndergroundWaterCreature,
                MobCategory::WaterCreature,
                MobCategory::WaterAmbient,
                MobCategory::Misc,
            ] {
                let Some(value) = category_name(category).and_then(|name| overrides.get(name))
                else {
                    continue;
                };
                let bounds = match value.get("bounding_box").and_then(Value::as_str) {
                    Some("piece") => OverrideBounds::Piece,
                    _ => OverrideBounds::Full,
                };
                let index = category_index(category).unwrap_or(usize::MAX);
                result
                    .entry((*id).to_owned())
                    .or_insert_with(|| std::array::from_fn(|_| None))[index] =
                    Some(StructureOverride {
                        bounds,
                        margin,
                        spawns: entries(value.get("spawns")),
                    });
            }
        }
        result
    })
}

fn structure_overrides() -> &'static HashMap<String, [Option<StructureOverride>; 8]> {
    structure_overrides_of(current())
}

/// The structure's replacement list for `category`.
pub fn structure_override(
    structure: &str,
    category: MobCategory,
) -> Option<&'static StructureOverride> {
    structure_overrides()
        .get(structure)?
        .get(category_index(category)?)?
        .as_ref()
}

/// Charges already present in one natural-spawn cycle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PotentialCalculator {
    charges: Vec<(BlockPos, f64)>,
}

impl PotentialCalculator {
    /// Adds one existing or newly spawned mob's charge.
    pub fn add(&mut self, pos: BlockPos, charge: f64) {
        if charge != 0.0 {
            self.charges.push((pos, charge));
        }
    }

    /// Potential energy contributed at `pos` after multiplying by the candidate's `charge`.
    pub fn potential_at(&self, pos: BlockPos, charge: f64) -> f64 {
        if charge == 0.0 {
            return 0.0;
        }
        let potential = self
            .charges
            .iter()
            .map(|(other, other_charge)| {
                let dx = f64::from(other.x) - f64::from(pos.x);
                let dy = f64::from(other.y) - f64::from(pos.y);
                let dz = f64::from(other.z) - f64::from(pos.z);
                let distance = (dx * dx + dy * dy + dz * dz).sqrt();
                other_charge / distance
            })
            .sum::<f64>();
        potential * charge
    }

    /// Whether the candidate is at or below its energy budget.
    pub fn within_budget(&self, pos: BlockPos, cost: SpawnCost) -> bool {
        self.potential_at(pos, cost.charge) <= cost.energy_budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;
    use plank_data::registry::synced_registry_for;

    fn biome_id(version: GameVersion, name: &str) -> u32 {
        synced_registry_for(version, "minecraft:worldgen/biome")
            .unwrap()
            .id_of(name)
            .unwrap()
    }

    fn creature_kinds(biome: u32) -> Vec<&'static str> {
        biome_spawns(biome, MobCategory::Creature)
            .iter()
            .filter_map(|entry| crate::entity::types::type_name(entry.type_id))
            .collect()
    }

    fn monster_kinds(biome: u32) -> Vec<&'static str> {
        biome_spawns(biome, MobCategory::Monster)
            .iter()
            .filter_map(|entry| crate::entity::types::type_name(entry.type_id))
            .collect()
    }

    /// `BIOMES` and `OVERRIDES` are decoded once per version, like the loot tables: a session
    /// reading 26.3 tables never sees 26.4's biome ids or entries, and vice versa.
    #[test]
    fn spawn_data_tables_follow_the_running_version() {
        let old_plains = biome_id(GameVersion::V26_3, "minecraft:plains");
        let new_plains = biome_id(GameVersion::V26_4, "minecraft:plains");
        let new_ice_caves = biome_id(GameVersion::V26_4, "minecraft:ice_caves");
        assert_ne!(old_plains, new_plains);

        with_version(GameVersion::V26_3, || {
            let expected = [
                "minecraft:sheep",
                "minecraft:pig",
                "minecraft:chicken",
                "minecraft:cow",
                "minecraft:horse",
                "minecraft:donkey",
            ];
            assert_eq!(
                &creature_kinds(old_plains)[..expected.len()],
                &expected[..],
                "26.3 plains"
            );
            assert_eq!(creature_spawn_probability(old_plains), 0.1);
            // The id 26.4 gives ice caves is ice spikes in 26.3: different biome, different list.
            assert_eq!(
                &creature_kinds(new_ice_caves)[..],
                &["minecraft:rabbit", "minecraft:polar_bear"][..]
            );
            assert_eq!(creature_spawn_probability(new_ice_caves), 0.07);
        });

        with_version(GameVersion::V26_4, || {
            let expected = [
                "minecraft:sheep",
                "minecraft:pig",
                "minecraft:chicken",
                "minecraft:cow",
                "minecraft:horse",
                "minecraft:donkey",
            ];
            assert_eq!(
                &creature_kinds(new_plains)[..expected.len()],
                &expected[..],
                "26.4 plains"
            );
            assert!(creature_kinds(new_ice_caves).is_empty());
            let monsters = monster_kinds(new_ice_caves);
            assert!(monsters.contains(&"minecraft:frostbite"));
            assert!(monsters.contains(&"minecraft:stray"));
            let hut = structure_override("minecraft:swamp_hut", MobCategory::Monster).unwrap();
            assert!(hut.spawns.iter().any(|entry| {
                crate::entity::types::type_name(entry.type_id) == Some("minecraft:witch")
            }));
        });

        let hut_old = with_version(GameVersion::V26_3, || {
            std::ptr::from_ref(
                structure_override("minecraft:swamp_hut", MobCategory::Monster).unwrap(),
            )
        });
        let hut_new = with_version(GameVersion::V26_4, || {
            std::ptr::from_ref(
                structure_override("minecraft:swamp_hut", MobCategory::Monster).unwrap(),
            )
        });
        assert_ne!(
            hut_old, hut_new,
            "the structure override cache is decoded per version"
        );
    }
}
