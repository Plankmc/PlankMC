//! Biome decoration: the global per-step feature order (vanilla `FeatureSorter`) and the
//! decoration of one chunk (`ChunkGenerator.applyBiomeDecoration`), with the structure
//! placement of each step handed to a [`StructurePlacer`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use plank_types::{BlockPos, ChunkPos};
use serde_json::Value;

use super::level::FeatureLevel;
use super::provider::HeightContext;
use super::{FeatureContext, FeatureError, FeatureSet, PlacedFeature, invalid};
use crate::random::Random;

/// The decoration steps vanilla knows (`GenerationStep.Decoration`).
pub const DECORATION_STEPS: usize = 11;

/// Places the structures of each decoration step during [`Decorator::decorate_with_structures`]
/// (`applyBiomeDecoration`'s structure pass, when structures are generated).
///
/// Every step first places its structures, in structure registry order, and then its
/// features. Before each structure the decoration random is reseeded with
/// `setFeatureSeed(decorationSeed, index, step)`, where `index` counts the structures of the
/// step whether or not the chunk has any of their starts.
pub trait StructurePlacer {
    /// How many structures decoration step `step` has.
    fn count(&self, step: usize) -> usize;

    /// Places structure `index` of `step` into the chunk being decorated: every start of it the
    /// chunk references. `random` was just reseeded for it; `label` names the trace entries.
    fn place(
        &mut self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        step: usize,
        index: usize,
        label: &str,
    );
}

/// The decoration lists of every biome and their global order.
#[derive(Debug, Clone)]
pub struct Decorator {
    /// Per step, the placed features in their global order.
    steps: Vec<Vec<Arc<PlacedFeature>>>,
    /// Per biome id, per step, the global indices of its features.
    biome_steps: HashMap<u32, Vec<Vec<usize>>>,
    /// Per biome id, the ids of every placed feature it lists (`BiomeGenerationSettings`).
    biome_features: HashMap<u32, HashSet<String>>,
    /// The biomes the biome source can produce.
    possible: HashSet<u32>,
}

/// `FeatureSorter.buildFeaturesPerStep`: a stable topological order of every biome's
/// per-step lists. Features are numbered in order of first appearance (biomes in
/// `possible_biomes` order, steps, list order); each list contributes edges between
/// consecutive entries (across steps); a depth-first search over the vertices ordered by
/// (step, number) emits the reverse topological order.
pub fn sort_features(lists: &[Vec<Vec<String>>]) -> Result<Vec<Vec<String>>, FeatureError> {
    let mut numbers: HashMap<&str, usize> = HashMap::new();
    let mut names: Vec<&str> = Vec::new();
    // Vertices are (step, feature number); the map keeps them in comparator order.
    let mut edges: BTreeMap<(usize, usize), BTreeSet<(usize, usize)>> = BTreeMap::new();
    let mut max_step = 0;
    for list in lists {
        max_step = max_step.max(list.len());
        let mut flat = Vec::new();
        for (step, features) in list.iter().enumerate() {
            for feature in features {
                let number = *numbers.entry(feature.as_str()).or_insert_with(|| {
                    names.push(feature.as_str());
                    names.len() - 1
                });
                flat.push((step, number));
            }
        }
        for (index, vertex) in flat.iter().enumerate() {
            let set = edges.entry(*vertex).or_default();
            if let Some(next) = flat.get(index + 1) {
                set.insert(*next);
            }
        }
    }
    let mut discovered = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut sorted = Vec::new();
    let vertices: Vec<(usize, usize)> = edges.keys().copied().collect();
    for vertex in vertices {
        if !discovered.contains(&vertex)
            && depth_first(&edges, &mut discovered, &mut visiting, &mut sorted, vertex)
        {
            return Err(invalid("feature order cycle found"));
        }
    }
    sorted.reverse();
    let mut steps = vec![Vec::new(); max_step];
    for (step, number) in sorted {
        steps[step].push(names[number].to_owned());
    }
    Ok(steps)
}

fn depth_first(
    edges: &BTreeMap<(usize, usize), BTreeSet<(usize, usize)>>,
    discovered: &mut BTreeSet<(usize, usize)>,
    visiting: &mut BTreeSet<(usize, usize)>,
    sorted: &mut Vec<(usize, usize)>,
    current: (usize, usize),
) -> bool {
    if discovered.contains(&current) {
        return false;
    }
    if visiting.contains(&current) {
        return true;
    }
    visiting.insert(current);
    if let Some(next) = edges.get(&current) {
        for vertex in next {
            if depth_first(edges, discovered, visiting, sorted, *vertex) {
                return true;
            }
        }
    }
    visiting.remove(&current);
    discovered.insert(current);
    sorted.push(current);
    false
}

/// The per-step placed-feature ids of a biome, from the extracted generation settings.
pub(crate) fn biome_lists(biome: &str) -> Result<Vec<Vec<String>>, FeatureError> {
    let source = plank_data::worldgen::biome_generation_settings(biome)
        .ok_or_else(|| invalid(format!("no generation settings for {biome}")))?;
    let value: Value = serde_json::from_str(source).map_err(|error| invalid(error.to_string()))?;
    let steps = value
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(format!("{biome}: missing features")))?;
    Ok(steps
        .iter()
        .map(|step| {
            step.as_array().map_or_else(Vec::new, |entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_owned))
                    .collect()
            })
        })
        .collect())
}

pub(crate) fn biome_name(id: u32) -> Option<String> {
    plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(id))
        .map(str::to_owned)
}

impl Decorator {
    /// The decorator of a biome source whose possible biomes are `possible_biomes`, in the
    /// source's order.
    pub fn new(features: &FeatureSet, possible_biomes: &[u32]) -> Result<Self, FeatureError> {
        let mut lists = Vec::new();
        for biome in possible_biomes {
            let name =
                biome_name(*biome).ok_or_else(|| invalid(format!("unknown biome {biome}")))?;
            lists.push(biome_lists(&name)?);
        }
        Self::from_lists(features, possible_biomes, &lists)
    }

    /// The decorator of a generator whose biomes decorate with their own per-step lists of
    /// placed-feature ids (`lists`, parallel to `possible_biomes`) in place of the biomes'
    /// generation settings (vanilla's `generationSettingsGetter`, as the flat generator's
    /// adjusted settings). The biome placement filter checks the same lists.
    pub fn from_lists(
        features: &FeatureSet,
        possible_biomes: &[u32],
        lists: &[Vec<Vec<String>>],
    ) -> Result<Self, FeatureError> {
        let mut biome_features = HashMap::new();
        for (biome, list) in possible_biomes.iter().zip(lists) {
            biome_features.insert(
                *biome,
                list.iter().flatten().cloned().collect::<HashSet<_>>(),
            );
        }
        let sorted = sort_features(lists)?;
        let mut steps = Vec::new();
        let mut index_of: Vec<HashMap<String, usize>> = Vec::new();
        for step in &sorted {
            let mut placed = Vec::new();
            let mut indices = HashMap::new();
            for (index, id) in step.iter().enumerate() {
                placed.push(
                    features
                        .placed_arc(id)
                        .ok_or_else(|| invalid(format!("missing placed feature {id}")))?,
                );
                indices.insert(id.clone(), index);
            }
            steps.push(placed);
            index_of.push(indices);
        }
        let mut biome_steps = HashMap::new();
        for (biome, list) in possible_biomes.iter().zip(lists) {
            let per_step = list
                .iter()
                .enumerate()
                .map(|(step, ids)| {
                    ids.iter()
                        .filter_map(|id| index_of.get(step).and_then(|map| map.get(id)).copied())
                        .collect()
                })
                .collect();
            biome_steps.insert(*biome, per_step);
        }
        Ok(Self {
            steps,
            biome_steps,
            biome_features,
            possible: possible_biomes.iter().copied().collect(),
        })
    }

    /// The global per-step order, as placed-feature ids.
    pub fn step_ids(&self) -> Vec<Vec<String>> {
        self.steps
            .iter()
            .map(|step| {
                step.iter()
                    .map(|feature| feature.id().unwrap_or_default().to_owned())
                    .collect()
            })
            .collect()
    }

    /// Whether `biome` lists the placed feature `id` (`BiomeGenerationSettings.hasFeature`).
    pub fn biome_has(&self, biome: u32, id: &str) -> bool {
        self.biome_features
            .get(&biome)
            .is_some_and(|features| features.contains(id))
    }

    /// Decorates `chunk` (`applyBiomeDecoration` without structures). `label` names the trace
    /// entries; `filter`, when given, skips the placed features whose id it rejects.
    pub fn decorate(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk: ChunkPos,
        heights: HeightContext,
        label: &str,
        filter: Option<&dyn Fn(&str) -> bool>,
    ) {
        self.decorate_with_structures(level, chunk, heights, label, filter, None);
    }

    /// Decorates `chunk` (`applyBiomeDecoration`): with `structures`, each step places its
    /// structures before its features (see [`StructurePlacer`]); without, only features run.
    pub fn decorate_with_structures(
        &self,
        level: &mut FeatureLevel<'_>,
        chunk: ChunkPos,
        heights: HeightContext,
        label: &str,
        filter: Option<&dyn Fn(&str) -> bool>,
        mut structures: Option<&mut dyn StructurePlacer>,
    ) {
        let origin = BlockPos::new(chunk.x * 16, level.min_y(), chunk.z * 16);
        let mut random = Random::worldgen(0);
        let decoration_seed = random.set_decoration_seed(level.seed(), origin.x, origin.z);
        let possible = self.possible_biomes_around(level, chunk);
        let step_count = DECORATION_STEPS.max(self.steps.len());
        for step in 0..step_count {
            if let Some(placer) = structures.as_deref_mut() {
                for index in 0..placer.count(step) {
                    random.set_feature_seed(
                        decoration_seed,
                        i32::try_from(index).unwrap_or(i32::MAX),
                        i32::try_from(step).unwrap_or(i32::MAX),
                    );
                    placer.place(level, &mut random, step, index, label);
                }
            }
            if step >= self.steps.len() {
                continue;
            }
            let mut indices = BTreeSet::new();
            for biome in &possible {
                if let Some(list) = self
                    .biome_steps
                    .get(biome)
                    .and_then(|steps| steps.get(step))
                {
                    indices.extend(list.iter().copied());
                }
            }
            for index in indices {
                let feature = &self.steps[step][index];
                let id = feature.id().unwrap_or_default();
                if filter.is_some_and(|keep| !keep(id)) {
                    continue;
                }
                level.trace_begin(label, id);
                random.set_feature_seed(
                    decoration_seed,
                    i32::try_from(index).unwrap_or(i32::MAX),
                    i32::try_from(step).unwrap_or(i32::MAX),
                );
                let check = |biome: u32| self.biome_has(biome, id);
                let mut context = FeatureContext {
                    level: &mut *level,
                    heights,
                };
                feature.place_checked(&mut context, &mut random, origin, Some(&check));
            }
        }
        level.trace_finish();
    }

    /// The biomes stored in the 3×3 chunks around `chunk` (`PalettedContainer.getAll` lists
    /// the values in use), kept to the source's possible biomes.
    fn possible_biomes_around(&self, level: &FeatureLevel<'_>, chunk: ChunkPos) -> BTreeSet<u32> {
        let mut biomes = BTreeSet::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                if let Some(found) = level.chunk_biomes(ChunkPos::new(chunk.x + dx, chunk.z + dz)) {
                    biomes.extend(found);
                }
            }
        }
        biomes.retain(|biome| self.possible.contains(biome));
        biomes
    }
}
