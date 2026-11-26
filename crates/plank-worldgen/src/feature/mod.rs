//! Typed compilation of configured and placed features.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};

use self::config::FeatureKind;
use self::placement::PlacementModifier;
use self::predicate::BlockPredicate;
use self::provider::{BlockStateProvider, FloatProvider, HeightProvider, IntProvider};
use crate::random::Random;
use crate::region::{GenerationRegion, RegionError};

pub mod config;
pub mod placement;
pub mod predicate;
pub mod provider;
pub mod underground;

/// Broad category of feature compilation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeatureErrorKind {
    /// Malformed JSON or fields.
    InvalidData,
    /// Unknown configured-feature type.
    UnknownFeatureType,
    /// Unknown placement-modifier type.
    UnknownPlacementType,
    /// A named configured or placed feature is absent.
    MissingReference,
    /// A named reference graph is cyclic.
    ReferenceCycle,
}

/// A feature compilation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureError {
    kind: FeatureErrorKind,
    message: String,
    path: Vec<String>,
}

impl FeatureError {
    /// Error category.
    pub fn kind(&self) -> FeatureErrorKind {
        self.kind
    }

    /// Named reference path, populated for cycles.
    pub fn path(&self) -> &[String] {
        &self.path
    }
}

impl fmt::Display for FeatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FeatureError {}

/// A compiled configured feature.
#[derive(Debug, Clone)]
pub struct ConfiguredFeature {
    kind: FeatureKind,
    execution: FeatureExecution,
}

impl ConfiguredFeature {
    /// Configured-feature type.
    pub fn kind(&self) -> FeatureKind {
        self.kind
    }

    /// Places this configured feature at world block coordinates.
    pub fn place(
        &self,
        region: &mut GenerationRegion,
        random: &mut Random,
        origin: (i32, i32, i32),
    ) -> Result<bool, FeaturePlaceError> {
        match &self.execution {
            FeatureExecution::Disk(config) => {
                underground::place_disk(config, region, random, origin).map_err(Into::into)
            }
            FeatureExecution::Ore(config) => {
                underground::place_ore(config, region, random, origin).map_err(Into::into)
            }
            FeatureExecution::ScatteredOre(config) => {
                underground::place_scattered_ore(config, region, random, origin).map_err(Into::into)
            }
            FeatureExecution::Pending => Err(FeaturePlaceError::Unsupported(self.kind)),
        }
    }
}

/// Configured-feature placement failed.
#[derive(Debug)]
pub enum FeaturePlaceError {
    /// A world-coordinate access left the bounded generation region.
    Region(RegionError),
    /// The feature family belongs to a later implementation task.
    Unsupported(FeatureKind),
}

impl fmt::Display for FeaturePlaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Region(error) => error.fmt(formatter),
            Self::Unsupported(kind) => {
                write!(
                    formatter,
                    "feature placement is not implemented for {}",
                    kind.id()
                )
            }
        }
    }
}

impl std::error::Error for FeaturePlaceError {}

impl From<RegionError> for FeaturePlaceError {
    fn from(error: RegionError) -> Self {
        Self::Region(error)
    }
}

#[derive(Debug, Clone)]
enum FeatureExecution {
    Disk(Box<underground::DiskConfig>),
    Ore(underground::OreConfig),
    ScatteredOre(underground::OreConfig),
    Pending,
}

/// A compiled placed feature.
#[derive(Debug, Clone)]
pub struct PlacedFeature {
    configured: String,
    modifiers: Vec<PlacementModifier>,
}

impl PlacedFeature {
    /// Ordered placement modifiers.
    pub fn modifiers(&self) -> &[PlacementModifier] {
        &self.modifiers
    }

    /// Named configured feature this placed feature invokes.
    pub fn configured(&self) -> &str {
        &self.configured
    }
}

/// Every compiled configured and placed feature.
#[derive(Debug, Clone)]
pub struct FeatureSet {
    configured: BTreeMap<String, ConfiguredFeature>,
    placed: BTreeMap<String, PlacedFeature>,
    state_providers: BTreeMap<String, BlockStateProvider>,
}

impl FeatureSet {
    /// Number of named configured features.
    pub fn configured_len(&self) -> usize {
        self.configured.len()
    }

    /// Number of named placed features.
    pub fn placed_len(&self) -> usize {
        self.placed.len()
    }

    /// A named configured feature.
    pub fn configured(&self, id: &str) -> Option<&ConfiguredFeature> {
        self.configured.get(id)
    }

    /// A named placed feature.
    pub fn placed(&self, id: &str) -> Option<&PlacedFeature> {
        self.placed.get(id)
    }

    /// Configured-feature registry ids used by the named table.
    pub fn configured_types(&self) -> BTreeSet<&'static str> {
        self.configured
            .values()
            .map(|feature| feature.kind.id())
            .collect()
    }

    /// Placement-modifier registry ids used by the named placed-feature table.
    pub fn placement_types(&self) -> BTreeSet<&'static str> {
        self.placed
            .values()
            .flat_map(|feature| feature.modifiers.iter().map(PlacementModifier::kind))
            .collect()
    }

    /// Number of named block-state providers.
    pub fn state_provider_len(&self) -> usize {
        self.state_providers.len()
    }

    /// A named block-state provider.
    pub fn state_provider(&self, id: &str) -> Option<&BlockStateProvider> {
        self.state_providers.get(id)
    }
}

/// Compiles feature data into immutable typed graphs.
#[derive(Debug, Clone, Copy, Default)]
pub struct FeatureCompiler;

impl FeatureCompiler {
    /// Compiles the built-in 26.3 feature tables.
    pub fn overworld() -> Result<FeatureSet, FeatureError> {
        Self::from_tables(
            plank_data::worldgen::FEATURES,
            plank_data::worldgen::PLACED_FEATURES,
        )
    }

    /// Compiles explicit tables, used for deterministic validation tests.
    pub fn from_tables(
        configured_sources: &[(&str, &str)],
        placed_sources: &[(&str, &str)],
    ) -> Result<FeatureSet, FeatureError> {
        let configured_values = parse_table(configured_sources)?;
        let placed_values = parse_table(placed_sources)?;
        let mut graph = BTreeMap::<Node, Vec<Node>>::new();
        let mut configured = BTreeMap::new();
        let mut placed = BTreeMap::new();
        let mut state_providers = BTreeMap::new();

        for (id, value) in &configured_values {
            validate_primitives(value).map_err(|cause| invalid(format!("{id}: {cause}")))?;
            let kind = feature_kind(value)?;
            let node = Node::Configured(id.clone());
            graph.entry(node.clone()).or_default();
            validate_configured(value, &node, &configured_values, &placed_values, &mut graph)?;
            let execution = match kind {
                FeatureKind::Disk => {
                    FeatureExecution::Disk(Box::new(underground::DiskConfig::decode(value)?))
                }
                FeatureKind::Ore => FeatureExecution::Ore(underground::OreConfig::decode(value)?),
                FeatureKind::ScatteredOre => {
                    FeatureExecution::ScatteredOre(underground::OreConfig::decode(value)?)
                }
                _ => FeatureExecution::Pending,
            };
            configured.insert(id.clone(), ConfiguredFeature { kind, execution });
        }
        for (id, value) in &placed_values {
            validate_primitives(value).map_err(|cause| invalid(format!("{id}: {cause}")))?;
            let node = Node::Placed(id.clone());
            graph.entry(node.clone()).or_default();
            let (configured_id, modifiers) =
                validate_placed(value, &node, &configured_values, &placed_values, &mut graph)?;
            let configured_id = configured_id.ok_or_else(|| {
                invalid(format!(
                    "{id}: named placed feature must name a configured feature"
                ))
            })?;
            placed.insert(
                id.clone(),
                PlacedFeature {
                    configured: configured_id,
                    modifiers,
                },
            );
        }
        reject_cycles(&graph)?;
        for &(id, source) in
            plank_data::registry::registry_data("minecraft:worldgen/block_state_provider")
                .unwrap_or_default()
        {
            let value =
                serde_json::from_str(source).map_err(|cause| invalid(format!("{id}: {cause}")))?;
            let provider = BlockStateProvider::decode(&value)
                .map_err(|cause| invalid(format!("{id}: {cause}")))?;
            state_providers.insert(id.to_owned(), provider);
        }
        Ok(FeatureSet {
            configured,
            placed,
            state_providers,
        })
    }
}

fn validate_primitives(value: &Value) -> Result<(), provider::ProviderError> {
    if let Some(object) = value.as_object() {
        if let Some(kind) = object.get("type").and_then(Value::as_str) {
            if kind == "minecraft:height_range" && object.contains_key("height") {
                PlacementModifier::decode(value)?;
            } else if is_predicate_type(kind) {
                BlockPredicate::decode(value)?;
            } else if is_placement_type(kind) {
                PlacementModifier::decode(value)?;
            } else if is_state_provider_type(kind) {
                BlockStateProvider::decode(value)?;
            } else if is_number_provider_type(kind) {
                if object.contains_key("max_exclusive")
                    || ["min", "max"]
                        .iter()
                        .filter_map(|name| object.get(*name))
                        .any(|number| number.as_i64().is_none())
                {
                    FloatProvider::decode(value)?;
                } else if contains_anchor(value) {
                    HeightProvider::decode(value)?;
                } else {
                    IntProvider::decode(value)?;
                }
            }
        }
        for child in object.values() {
            validate_primitives(child)?;
        }
    } else if let Some(values) = value.as_array() {
        for child in values {
            validate_primitives(child)?;
        }
    }
    Ok(())
}

fn contains_anchor(value: &Value) -> bool {
    if let Some(object) = value.as_object() {
        if [
            "absolute",
            "above_bottom",
            "below_top",
            "relative_to_sea_level",
        ]
        .iter()
        .any(|name| object.contains_key(*name))
        {
            return true;
        }
        return object.values().any(contains_anchor);
    }
    value
        .as_array()
        .is_some_and(|values| values.iter().any(contains_anchor))
}

fn is_predicate_type(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:true"
            | "minecraft:all_of"
            | "minecraft:any_of"
            | "minecraft:not"
            | "minecraft:matching_block_tag"
            | "minecraft:matching_blocks"
            | "minecraft:matching_fluids"
            | "minecraft:has_sturdy_face"
            | "minecraft:solid"
            | "minecraft:would_survive"
            | "minecraft:replaceable"
            | "minecraft:inside_world_bounds"
            | "minecraft:height_range"
            | "minecraft:volume_match"
    )
}

fn is_placement_type(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:biome"
            | "minecraft:count"
            | "minecraft:count_on_every_layer"
            | "minecraft:in_square"
            | "minecraft:heightmap"
            | "minecraft:height_range"
            | "minecraft:offset"
            | "minecraft:rarity_filter"
            | "minecraft:random_chance"
            | "minecraft:block_predicate_filter"
            | "minecraft:environment_scan"
            | "minecraft:fixed_placement"
            | "minecraft:noise_based_count"
            | "minecraft:noise_threshold_count"
            | "minecraft:surface_relative_threshold_filter"
            | "minecraft:surface_water_depth_filter"
            | "minecraft:cuboid"
            | "minecraft:randomly_selected"
    )
}

fn is_state_provider_type(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:weighted"
            | "minecraft:randomized_int"
            | "minecraft:rule_based"
            | "minecraft:rotated"
            | "minecraft:random_block"
            | "minecraft:noise"
            | "minecraft:dual_noise"
            | "minecraft:noise_threshold"
    )
}

fn is_number_provider_type(kind: &str) -> bool {
    matches!(
        kind,
        "minecraft:uniform"
            | "minecraft:biased_to_bottom"
            | "minecraft:very_biased_to_bottom"
            | "minecraft:trapezoid"
            | "minecraft:weighted_list"
            | "minecraft:clamped"
            | "minecraft:clamped_normal"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Configured(String),
    Placed(String),
}

impl Node {
    fn label(&self) -> String {
        match self {
            Self::Configured(id) => format!("configured:{id}"),
            Self::Placed(id) => format!("placed:{id}"),
        }
    }
}

fn parse_table(sources: &[(&str, &str)]) -> Result<BTreeMap<String, Value>, FeatureError> {
    sources
        .iter()
        .map(|(id, source)| {
            serde_json::from_str(source)
                .map(|value| ((*id).to_owned(), value))
                .map_err(|cause| invalid(format!("{id}: {cause}")))
        })
        .collect()
}

fn feature_kind(value: &Value) -> Result<FeatureKind, FeatureError> {
    let object = object(value)?;
    let kind = string(object, "type")?;
    FeatureKind::decode(kind).ok_or_else(|| FeatureError {
        kind: FeatureErrorKind::UnknownFeatureType,
        message: format!("unsupported configured feature type '{kind}'"),
        path: Vec::new(),
    })
}

fn validate_configured(
    value: &Value,
    owner: &Node,
    configured: &BTreeMap<String, Value>,
    placed: &BTreeMap<String, Value>,
    graph: &mut BTreeMap<Node, Vec<Node>>,
) -> Result<(), FeatureError> {
    let kind = feature_kind(value)?;
    let object = object(value)?;
    match kind {
        FeatureKind::RandomBooleanSelector => {
            for name in ["feature_true", "feature_false"] {
                validate_placed_ref(field(object, name)?, owner, configured, placed, graph)?;
            }
        }
        FeatureKind::RandomSelector => {
            validate_placed_ref(field(object, "default")?, owner, configured, placed, graph)?;
            for entry in array(object, "features")? {
                validate_placed_ref(
                    field(object_value(entry)?, "feature")?,
                    owner,
                    configured,
                    placed,
                    graph,
                )?;
            }
        }
        FeatureKind::WeightedRandomSelector => {
            for entry in array(object, "features")? {
                validate_placed_ref(
                    field(object_value(entry)?, "data")?,
                    owner,
                    configured,
                    placed,
                    graph,
                )?;
            }
        }
        FeatureKind::SimpleRandomSelector | FeatureKind::Sequence => {
            for feature in array(object, "features")? {
                validate_placed_ref(feature, owner, configured, placed, graph)?;
            }
        }
        FeatureKind::Overlay => {
            let features = field(object, "features")?;
            if let Some(features) = features.as_array() {
                for feature in features {
                    validate_placed_ref(feature, owner, configured, placed, graph)?;
                }
            } else {
                validate_placed_ref(features, owner, configured, placed, graph)?;
            }
        }
        FeatureKind::VegetationPatch | FeatureKind::WaterloggedVegetationPatch => {
            validate_placed_ref(
                field(object, "vegetation_feature")?,
                owner,
                configured,
                placed,
                graph,
            )?;
        }
        FeatureKind::RootSystem => {
            validate_placed_ref(field(object, "feature")?, owner, configured, placed, graph)?;
        }
        _ => {}
    }
    Ok(())
}

fn validate_placed_ref(
    value: &Value,
    owner: &Node,
    configured: &BTreeMap<String, Value>,
    placed: &BTreeMap<String, Value>,
    graph: &mut BTreeMap<Node, Vec<Node>>,
) -> Result<(), FeatureError> {
    if let Some(id) = value.as_str() {
        if !placed.contains_key(id) {
            return Err(missing("placed", id));
        }
        graph
            .entry(owner.clone())
            .or_default()
            .push(Node::Placed(id.to_owned()));
        return Ok(());
    }
    validate_placed(value, owner, configured, placed, graph).map(|_| ())
}

fn validate_placed(
    value: &Value,
    owner: &Node,
    configured: &BTreeMap<String, Value>,
    placed: &BTreeMap<String, Value>,
    graph: &mut BTreeMap<Node, Vec<Node>>,
) -> Result<(Option<String>, Vec<PlacementModifier>), FeatureError> {
    let object = object(value)?;
    let feature = field(object, "feature")?;
    let configured_id = if let Some(id) = feature.as_str() {
        if !configured.contains_key(id) {
            return Err(missing("configured", id));
        }
        graph
            .entry(owner.clone())
            .or_default()
            .push(Node::Configured(id.to_owned()));
        Some(id.to_owned())
    } else {
        validate_configured(feature, owner, configured, placed, graph)?;
        None
    };
    let modifiers = array(object, "placement")?
        .iter()
        .map(|value| {
            PlacementModifier::decode(value).map_err(|cause| {
                let kind = value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("<missing>");
                let category = if cause.to_string().contains("unsupported placement modifier") {
                    FeatureErrorKind::UnknownPlacementType
                } else {
                    FeatureErrorKind::InvalidData
                };
                FeatureError {
                    kind: category,
                    message: format!("{kind}: {cause}"),
                    path: Vec::new(),
                }
            })
        })
        .collect::<Result<_, _>>()?;
    Ok((configured_id, modifiers))
}

fn reject_cycles(graph: &BTreeMap<Node, Vec<Node>>) -> Result<(), FeatureError> {
    let mut states = BTreeMap::<Node, u8>::new();
    let mut stack = Vec::new();
    for node in graph.keys() {
        visit(node, graph, &mut states, &mut stack)?;
    }
    Ok(())
}

fn visit(
    node: &Node,
    graph: &BTreeMap<Node, Vec<Node>>,
    states: &mut BTreeMap<Node, u8>,
    stack: &mut Vec<Node>,
) -> Result<(), FeatureError> {
    match states.get(node).copied().unwrap_or_default() {
        2 => return Ok(()),
        1 => {
            let start = stack.iter().position(|entry| entry == node).unwrap_or(0);
            let mut path: Vec<_> = stack[start..].iter().map(Node::label).collect();
            path.push(node.label());
            return Err(FeatureError {
                kind: FeatureErrorKind::ReferenceCycle,
                message: format!("feature reference cycle: {}", path.join(" -> ")),
                path,
            });
        }
        _ => {}
    }
    states.insert(node.clone(), 1);
    stack.push(node.clone());
    for next in graph.get(node).into_iter().flatten() {
        visit(next, graph, states, stack)?;
    }
    stack.pop();
    states.insert(node.clone(), 2);
    Ok(())
}

fn object(value: &Value) -> Result<&Map<String, Value>, FeatureError> {
    value
        .as_object()
        .ok_or_else(|| invalid("expected feature object"))
}

fn object_value(value: &Value) -> Result<&Map<String, Value>, FeatureError> {
    object(value)
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, FeatureError> {
    object
        .get(name)
        .ok_or_else(|| invalid(format!("missing feature field '{name}'")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], FeatureError> {
    field(object, name)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("feature field '{name}' must be an array")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, FeatureError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| invalid(format!("feature field '{name}' must be a string")))
}

fn invalid(message: impl Into<String>) -> FeatureError {
    FeatureError {
        kind: FeatureErrorKind::InvalidData,
        message: message.into(),
        path: Vec::new(),
    }
}

fn missing(kind: &str, id: &str) -> FeatureError {
    FeatureError {
        kind: FeatureErrorKind::MissingReference,
        message: format!("missing {kind} feature '{id}'"),
        path: Vec::new(),
    }
}
