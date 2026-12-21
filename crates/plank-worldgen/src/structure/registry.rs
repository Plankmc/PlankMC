//! The structure and structure set registries, decoded from the built-in data
//! (`plank_data::worldgen::structure` / `structure_set`), with biome holder sets resolved
//! through the biome tags.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

use super::types::{
    BiomeSet, ExclusionZone, FrequencyReduction, GenerationStep, PlacementCommon, SpreadType,
    Structure, StructureError, StructureGenerator, StructurePlacement, StructureSelection,
    StructureSet, StructureType, TerrainAdaptation, structure_error,
};

/// Every structure and structure set, in registry order.
#[derive(Debug, Clone)]
pub struct StructureRegistry {
    structures: Vec<Arc<Structure>>,
    by_id: HashMap<String, usize>,
    sets: Vec<StructureSet>,
    gaps: Vec<String>,
}

impl StructureRegistry {
    /// Decodes the built-in registries. Registry order is the data order (sorted by id).
    /// Deferred structures stay in the registry (they still count for the decoration index)
    /// without a generator; each structure without a generator is listed in
    /// [`StructureRegistry::gaps`].
    pub fn builtin() -> Result<Self, StructureError> {
        let mut structures =
            Vec::with_capacity(plank_data::worldgen::current_tables().structures.len());
        let mut by_id = HashMap::new();
        let mut gaps = Vec::new();
        for (index, (id, source)) in plank_data::worldgen::current_tables()
            .structures
            .iter()
            .enumerate()
        {
            let structure = decode_structure(index, id, source)
                .map_err(|error| structure_error(format!("{id}: {error}")))?;
            if structure.generator.is_none() {
                gaps.push(format!("{id}: structure type not implemented yet"));
            }
            by_id.insert((*id).to_owned(), index);
            structures.push(Arc::new(structure));
        }
        let set_ids: HashMap<&str, usize> = plank_data::worldgen::current_tables()
            .structure_sets
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (*id, index))
            .collect();
        let mut sets = Vec::with_capacity(set_ids.len());
        for (index, (id, source)) in plank_data::worldgen::current_tables()
            .structure_sets
            .iter()
            .enumerate()
        {
            let set = decode_set(index, id, source, &structures, &by_id, &set_ids)
                .map_err(|error| structure_error(format!("{id}: {error}")))?;
            sets.push(set);
        }
        Ok(Self {
            structures,
            by_id,
            sets,
            gaps,
        })
    }

    /// Every structure, in registry order.
    pub fn structures(&self) -> &[Arc<Structure>] {
        &self.structures
    }

    /// The structure `id`.
    pub fn structure(&self, id: &str) -> Option<&Arc<Structure>> {
        self.by_id.get(id).map(|&index| &self.structures[index])
    }

    /// Every structure set, in registry order.
    pub fn sets(&self) -> &[StructureSet] {
        &self.sets
    }

    /// The structure set `id`.
    pub fn set(&self, id: &str) -> Option<&StructureSet> {
        self.sets.iter().find(|set| set.id == id)
    }

    /// The structures of decoration `step`, in registry order. The position in this list is
    /// the structure's decoration index (`setFeatureSeed(seed, index, step)`), whether or not
    /// the structure is present in the chunk.
    pub fn structures_in_step(
        &self,
        step: GenerationStep,
    ) -> impl Iterator<Item = &Arc<Structure>> {
        self.structures
            .iter()
            .filter(move |structure| structure.step == step)
    }

    /// Structures that are not generated, with the reason.
    pub fn gaps(&self) -> &[String] {
        &self.gaps
    }

    /// The registry with structure `id`'s generator replaced by `generator` (in the
    /// structure and in every set that selects it). Unknown ids leave the registry as it is.
    /// Lets tests and tools stand in a generator for a structure type.
    #[must_use]
    pub fn with_generator(mut self, id: &str, generator: Arc<dyn StructureGenerator>) -> Self {
        let Some(&index) = self.by_id.get(id) else {
            return self;
        };
        let old = &self.structures[index];
        let replaced = Arc::new(Structure {
            id: old.id.clone(),
            index: old.index,
            kind: old.kind,
            biomes: old.biomes.clone(),
            step: old.step,
            terrain_adaptation: old.terrain_adaptation,
            config: old.config.clone(),
            generator: Some(generator),
        });
        for set in &mut self.sets {
            for selection in &mut set.structures {
                if selection.structure.index == index {
                    selection.structure = Arc::clone(&replaced);
                }
            }
        }
        self.gaps.retain(|gap| !gap.starts_with(&format!("{id}:")));
        self.structures[index] = replaced;
        self
    }
}

/// One `concentric_rings` set's ring-relevant fields: its registry index, the
/// placement's ring parameters and preferred biomes, and each of its structures'
/// biome sets (for the placeability check). What a background ring computation
/// ([`super::rings::prefetch_rings`]) reads before a generator's full registry —
/// whose structure generators are built from the downloaded templates — exists.
#[derive(Debug, Clone, PartialEq)]
pub struct ConcentricRingSpec {
    /// The set's registry index.
    pub set_index: usize,
    /// `distance`.
    pub distance: i32,
    /// `spread`.
    pub spread: i32,
    /// `count`.
    pub count: i32,
    /// The placement's preferred biomes.
    pub preferred_biomes: BiomeSet,
    /// Each listed structure's biomes, in set order.
    pub structure_biomes: Vec<BiomeSet>,
}

/// Every `concentric_rings` set of the current version's tables, in registry order,
/// decoded with the same placement and biome-set codecs as [`StructureRegistry::builtin`]
/// (but without building any structure generator).
pub fn concentric_ring_specs() -> Result<Vec<ConcentricRingSpec>, StructureError> {
    let tables = plank_data::worldgen::current_tables();
    let structure_sources: HashMap<&str, &str> = tables
        .structures
        .iter()
        .map(|(id, source)| (*id, *source))
        .collect();
    let set_ids: HashMap<&str, usize> = tables
        .structure_sets
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (*id, index))
        .collect();
    let mut specs = Vec::new();
    for (index, (_id, source)) in tables.structure_sets.iter().enumerate() {
        let value: Value =
            serde_json::from_str(source).map_err(|error| structure_error(error.to_string()))?;
        let placement_value = value
            .get("placement")
            .ok_or_else(|| structure_error("set without placement"))?;
        if str_field(placement_value, "type")? != "minecraft:concentric_rings" {
            continue;
        }
        let StructurePlacement::ConcentricRings {
            distance,
            spread,
            count,
            preferred_biomes,
            ..
        } = decode_placement(placement_value, &set_ids)?
        else {
            continue;
        };
        let entries = value
            .get("structures")
            .and_then(Value::as_array)
            .ok_or_else(|| structure_error("set without structures"))?;
        let mut structure_biomes = Vec::with_capacity(entries.len());
        for entry in entries {
            let name = str_field(entry, "structure")?;
            let structure_source = structure_sources
                .get(name)
                .ok_or_else(|| structure_error(format!("unknown structure '{name}'")))?;
            let config: Value = serde_json::from_str(structure_source)
                .map_err(|error| structure_error(error.to_string()))?;
            let biomes = biome_set(
                config
                    .get("biomes")
                    .ok_or_else(|| structure_error("structure without biomes"))?,
            )?;
            structure_biomes.push(biomes);
        }
        specs.push(ConcentricRingSpec {
            set_index: index,
            distance,
            spread,
            count,
            preferred_biomes,
            structure_biomes,
        });
    }
    Ok(specs)
}

fn decode_structure(index: usize, id: &str, source: &str) -> Result<Structure, StructureError> {
    let config: Value =
        serde_json::from_str(source).map_err(|error| structure_error(error.to_string()))?;
    let kind_id = str_field(&config, "type")?;
    let kind = StructureType::decode(kind_id)
        .ok_or_else(|| structure_error(format!("unknown structure type '{kind_id}'")))?;
    let biomes = biome_set(
        config
            .get("biomes")
            .ok_or_else(|| structure_error("structure without biomes"))?,
    )?;
    let step_name = str_field(&config, "step")?;
    let step = GenerationStep::decode(step_name)
        .ok_or_else(|| structure_error(format!("unknown step '{step_name}'")))?;
    let terrain_adaptation = match config.get("terrain_adaptation").and_then(Value::as_str) {
        None => TerrainAdaptation::None,
        Some(name) => TerrainAdaptation::decode(name)
            .ok_or_else(|| structure_error(format!("unknown terrain adaptation '{name}'")))?,
    };
    let generator = if kind == StructureType::Jigsaw {
        super::jigsaw::generator(kind, &config)?
    } else {
        super::pieces::generator(kind, &config)?
    };
    Ok(Structure {
        id: id.to_owned(),
        index,
        kind,
        biomes,
        step,
        terrain_adaptation,
        config,
        generator,
    })
}

fn decode_set(
    index: usize,
    id: &str,
    source: &str,
    structures: &[Arc<Structure>],
    by_id: &HashMap<String, usize>,
    set_ids: &HashMap<&str, usize>,
) -> Result<StructureSet, StructureError> {
    let value: Value =
        serde_json::from_str(source).map_err(|error| structure_error(error.to_string()))?;
    let entries = value
        .get("structures")
        .and_then(Value::as_array)
        .ok_or_else(|| structure_error("set without structures"))?
        .iter()
        .map(|entry| {
            let name = str_field(entry, "structure")?;
            let structure = by_id
                .get(name)
                .map(|&index| Arc::clone(&structures[index]))
                .ok_or_else(|| structure_error(format!("unknown structure '{name}'")))?;
            let weight = int_field(entry, "weight")?;
            Ok(StructureSelection { structure, weight })
        })
        .collect::<Result<Vec<_>, StructureError>>()?;
    let placement = decode_placement(
        value
            .get("placement")
            .ok_or_else(|| structure_error("set without placement"))?,
        set_ids,
    )?;
    Ok(StructureSet {
        id: id.to_owned(),
        index,
        structures: entries,
        placement,
    })
}

#[allow(clippy::cast_possible_truncation, reason = "the codec reads a float")]
fn decode_placement(
    value: &Value,
    set_ids: &HashMap<&str, usize>,
) -> Result<StructurePlacement, StructureError> {
    let locate_offset = match value.get("locate_offset").and_then(Value::as_array) {
        None => (0, 0, 0),
        Some(values) => {
            let get = |index: usize| -> Result<i32, StructureError> {
                values
                    .get(index)
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or_else(|| structure_error("invalid locate_offset"))
            };
            (get(0)?, get(1)?, get(2)?)
        }
    };
    let frequency_reduction = match value
        .get("frequency_reduction_method")
        .and_then(Value::as_str)
    {
        None | Some("default") => FrequencyReduction::Default,
        Some("legacy_type_1") => FrequencyReduction::LegacyType1,
        Some("legacy_type_2") => FrequencyReduction::LegacyType2,
        Some("legacy_type_3") => FrequencyReduction::LegacyType3,
        Some(other) => {
            return Err(structure_error(format!(
                "unknown frequency reduction method '{other}'"
            )));
        }
    };
    let exclusion_zone = match value.get("exclusion_zone") {
        None => None,
        Some(zone) => {
            let other_set = str_field(zone, "other_set")?.to_owned();
            let other_index = *set_ids
                .get(other_set.as_str())
                .ok_or_else(|| structure_error(format!("unknown structure set '{other_set}'")))?;
            Some(ExclusionZone {
                other_set,
                other_index,
                chunk_count: int_field(zone, "chunk_count")?,
            })
        }
    };
    let common = PlacementCommon {
        locate_offset,
        frequency_reduction,
        frequency: value
            .get("frequency")
            .and_then(Value::as_f64)
            .unwrap_or(1.0) as f32,
        salt: int_field(value, "salt")?,
        exclusion_zone,
    };
    let kind = str_field(value, "type")?;
    Ok(match kind {
        "minecraft:random_spread" => StructurePlacement::RandomSpread {
            common,
            spacing: int_field(value, "spacing")?,
            separation: int_field(value, "separation")?,
            spread_type: match value.get("spread_type").and_then(Value::as_str) {
                None | Some("linear") => SpreadType::Linear,
                Some("triangular") => SpreadType::Triangular,
                Some(other) => {
                    return Err(structure_error(format!("unknown spread type '{other}'")));
                }
            },
        },
        "minecraft:concentric_rings" => {
            StructurePlacement::ConcentricRings {
                common,
                distance: int_field(value, "distance")?,
                spread: int_field(value, "spread")?,
                count: int_field(value, "count")?,
                preferred_biomes: biome_set(value.get("preferred_biomes").ok_or_else(|| {
                    structure_error("concentric_rings without preferred_biomes")
                })?)?,
            }
        }
        other => return Err(structure_error(format!("unknown placement type '{other}'"))),
    })
}

/// A biome holder set: a `#tag`, one biome id or a list of biome ids.
pub fn biome_set(value: &Value) -> Result<BiomeSet, StructureError> {
    let single = |name: &str| -> Result<Vec<u32>, StructureError> {
        if let Some(tag) = name.strip_prefix('#') {
            let version = plank_data::game_data::current();
            return plank_data::tags::canonical_tag_ids(version, "minecraft:worldgen/biome", tag)
                .ok_or_else(|| structure_error(format!("unknown biome tag '{name}'")));
        }
        crate::biome_id(name)
            .map(|id| vec![id])
            .ok_or_else(|| structure_error(format!("unknown biome '{name}'")))
    };
    let ids = match value {
        Value::String(name) => single(name)?,
        Value::Array(names) => {
            let mut ids = Vec::new();
            for name in names {
                ids.extend(single(name.as_str().ok_or_else(|| {
                    structure_error("biome list entries must be strings")
                })?)?);
            }
            ids
        }
        _ => return Err(structure_error("invalid biome holder set")),
    };
    Ok(BiomeSet::new(ids))
}

fn str_field<'v>(value: &'v Value, name: &str) -> Result<&'v str, StructureError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| structure_error(format!("missing string field '{name}'")))
}

fn int_field(value: &Value, name: &str) -> Result<i32, StructureError> {
    value
        .get(name)
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(|| structure_error(format!("missing int field '{name}'")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_every_structure_and_set() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let registry = StructureRegistry::builtin().unwrap();
        assert_eq!(registry.structures().len(), 52);
        assert_eq!(registry.sets().len(), 21);
        let village = registry.structure("minecraft:village_plains").unwrap();
        assert_eq!(village.kind, StructureType::Jigsaw);
        assert_eq!(village.step, GenerationStep::SurfaceStructures);
        assert_eq!(village.terrain_adaptation, TerrainAdaptation::BeardThin);
        assert!(
            village
                .biomes
                .contains(crate::biome_id("minecraft:plains").unwrap())
        );
        let outposts = registry.set("minecraft:pillager_outposts").unwrap();
        let zone = outposts.placement.common().exclusion_zone.as_ref().unwrap();
        assert_eq!(zone.chunk_count, 10);
        assert_eq!(registry.sets()[zone.other_index].id, "minecraft:villages");
        let StructurePlacement::ConcentricRings { count, .. } =
            registry.set("minecraft:strongholds").unwrap().placement
        else {
            panic!("strongholds use concentric rings");
        };
        assert_eq!(count, 128);
    }

    #[test]
    fn every_structure_has_a_generator() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let registry = StructureRegistry::builtin().unwrap();
        for id in [
            "minecraft:bastion_remnant",
            "minecraft:end_city",
            "minecraft:fortress",
            "minecraft:nether_fossil",
            "minecraft:ruined_portal_nether",
        ] {
            assert!(registry.structure(id).unwrap().generator.is_some(), "{id}");
        }
        assert!(registry.gaps().is_empty(), "{:?}", registry.gaps());
    }
}
