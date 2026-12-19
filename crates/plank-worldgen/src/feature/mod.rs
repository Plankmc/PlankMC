//! Typed compilation of configured and placed features.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value};

use self::config::FeatureKind;
use self::level::FeatureLevel;
use self::placement::PlacementContext;
use self::placement::PlacementModifier;
use self::predicate::BlockPredicate;
use self::provider::{
    BlockStateProvider, FloatProvider, HeightContext, HeightProvider, IntProvider,
};
use crate::random::Random;
use plank_types::BlockPos;

pub mod blockset;
pub mod cave;
pub mod composite;
pub mod config;
pub mod decorate;
pub mod end;
pub mod hashset;
pub mod level;
mod nether;
pub mod placement;
pub mod predicate;
pub mod provider;
pub mod surface;
pub mod tree;
pub mod underground;
pub mod vegetation;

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

/// What a configured feature sees while it is placed (`FeaturePlaceContext`): the level and
/// the generator's vertical limits.
pub struct FeatureContext<'c, 'a> {
    /// The level being decorated.
    pub level: &'c mut FeatureLevel<'a>,
    /// The generator's bottom, depth and sea level (`WorldGenerationContext`).
    pub heights: HeightContext,
}

impl fmt::Debug for FeatureContext<'_, '_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FeatureContext")
            .field("level", &self.level)
            .finish_non_exhaustive()
    }
}

/// The placement algorithm of one configured feature type (`Feature.place`).
pub trait Placer: fmt::Debug + Send + Sync {
    /// Places the feature at `origin`; whether anything was placed.
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool;
}

/// A configured feature type that has no implementation yet: it places nothing and records
/// its type on the level so callers can tell incomplete decoration apart.
#[derive(Debug)]
struct Unsupported(FeatureKind);

impl Placer for Unsupported {
    fn place(&self, context: &mut FeatureContext<'_, '_>, _: &mut Random, _: BlockPos) -> bool {
        context.level.note_unsupported(self.0.id());
        false
    }
}

/// A compiled configured feature.
#[derive(Debug, Clone)]
pub struct ConfiguredFeature {
    kind: FeatureKind,
    placer: Arc<dyn Placer>,
}

impl ConfiguredFeature {
    /// Registry type.
    pub fn kind(&self) -> FeatureKind {
        self.kind
    }

    /// Places this configured feature at `origin` (`Feature.place`).
    pub fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        self.placer.place(context, random, origin)
    }
}

/// A compiled placed feature.
#[derive(Debug, Clone)]
pub struct PlacedFeature {
    id: Option<String>,
    configured_id: Option<String>,
    feature: Arc<ConfiguredFeature>,
    modifiers: Vec<PlacementModifier>,
}

impl PlacedFeature {
    /// Ordered placement modifiers.
    pub fn modifiers(&self) -> &[PlacementModifier] {
        &self.modifiers
    }

    /// Named configured feature this placed feature invokes (empty for an inline one).
    pub fn configured(&self) -> &str {
        self.configured_id.as_deref().unwrap_or_default()
    }

    /// The registry id of a named placed feature.
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The configured feature it places.
    pub fn feature(&self) -> &ConfiguredFeature {
        &self.feature
    }

    /// `PlacedFeature.place`: runs the modifiers and places the feature at every position.
    pub fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        self.place_checked(context, random, origin, None)
    }

    /// `placeWithBiomeCheck`: like [`PlacedFeature::place`], with the `minecraft:biome`
    /// modifier answering through `check` (whether a biome lists this placed feature).
    pub fn place_checked(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
        check: Option<&dyn Fn(u32) -> bool>,
    ) -> bool {
        if self.modifiers.is_empty() {
            return self.feature.place(context, random, origin);
        }
        let mut placed = false;
        // Vanilla's `FeaturePlacer`: a depth-first stack of (position, next modifier),
        // reused across placed features.
        let (mut stack, mut produced) = context.level.take_placement_scratch();
        stack.clear();
        stack.push((origin, 0));
        while let Some((pos, index)) = stack.pop() {
            produced.clear();
            {
                let mut placement = PlacementContext {
                    level: &mut *context.level,
                    biome_check: check,
                    heights: context.heights,
                };
                self.modifiers[index].modify(&mut placement, random, pos, &mut produced);
            }
            if index + 1 < self.modifiers.len() {
                for next in produced.iter().rev() {
                    stack.push((*next, index + 1));
                }
            } else {
                let positions = std::mem::take(&mut produced);
                for next in &positions {
                    placed |= self.feature.place(context, random, *next);
                }
                produced = positions;
            }
        }
        context.level.restore_placement_scratch(stack, produced);
        placed
    }
}

/// Resolves configured and placed features, by name or inline, while compiling the feature
/// payloads of each type. Named references are memoized; cycles were rejected beforehand.
pub struct Resolver<'t> {
    configured_values: &'t BTreeMap<String, Value>,
    placed_values: &'t BTreeMap<String, Value>,
    configured: BTreeMap<String, Arc<ConfiguredFeature>>,
    placed: BTreeMap<String, Arc<PlacedFeature>>,
}

impl fmt::Debug for Resolver<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Resolver").finish_non_exhaustive()
    }
}

impl Resolver<'_> {
    /// A configured feature: a registry id or an inline `{"type": ...}` object.
    pub fn configured(&mut self, value: &Value) -> Result<Arc<ConfiguredFeature>, FeatureError> {
        if let Some(id) = value.as_str() {
            if let Some(found) = self.configured.get(id) {
                return Ok(Arc::clone(found));
            }
            let source = self
                .configured_values
                .get(id)
                .ok_or_else(|| missing("configured", id))?;
            let compiled =
                Arc::new(
                    compile_configured(source, self).map_err(|error| FeatureError {
                        message: format!("{id}: {}", error.message),
                        ..error
                    })?,
                );
            self.configured.insert(id.to_owned(), Arc::clone(&compiled));
            return Ok(compiled);
        }
        Ok(Arc::new(compile_configured(value, self)?))
    }

    /// A placed feature: a registry id or an inline `{"feature": ..., "placement": ...}`.
    pub fn placed(&mut self, value: &Value) -> Result<Arc<PlacedFeature>, FeatureError> {
        if let Some(id) = value.as_str() {
            if let Some(found) = self.placed.get(id) {
                return Ok(Arc::clone(found));
            }
            let source = self
                .placed_values
                .get(id)
                .ok_or_else(|| missing("placed", id))?;
            let mut compiled = self.compile_placed(source)?;
            compiled.id = Some(id.to_owned());
            let compiled = Arc::new(compiled);
            self.placed.insert(id.to_owned(), Arc::clone(&compiled));
            return Ok(compiled);
        }
        Ok(Arc::new(self.compile_placed(value)?))
    }

    fn compile_placed(&mut self, value: &Value) -> Result<PlacedFeature, FeatureError> {
        let object = object(value)?;
        let feature_value = field(object, "feature")?;
        let configured_id = feature_value.as_str().map(str::to_owned);
        let feature = self.configured(feature_value)?;
        let modifiers = array(object, "placement")?
            .iter()
            .map(|value| {
                PlacementModifier::decode(value).map_err(|error| invalid(error.to_string()))
            })
            .collect::<Result<_, _>>()?;
        Ok(PlacedFeature {
            id: None,
            configured_id,
            feature,
            modifiers,
        })
    }
}

fn compile_configured(
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<ConfiguredFeature, FeatureError> {
    let kind = feature_kind(value)?;
    let placer = decode_placer(kind, value, resolver)?;
    Ok(ConfiguredFeature { kind, placer })
}

/// The placer of each configured feature type.
fn decode_placer(
    kind: FeatureKind,
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Arc<dyn Placer>, FeatureError> {
    if let Some(placer) = underground::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = composite::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = cave::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = surface::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = vegetation::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = tree::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = nether::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    if let Some(placer) = end::decode(kind, value, resolver)? {
        return Ok(placer);
    }
    Ok(Arc::new(Unsupported(kind)))
}

/// Every compiled configured and placed feature.
#[derive(Debug, Clone)]
pub struct FeatureSet {
    configured: BTreeMap<String, Arc<ConfiguredFeature>>,
    placed: BTreeMap<String, Arc<PlacedFeature>>,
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
        self.configured.get(id).map(AsRef::as_ref)
    }

    /// A named placed feature.
    pub fn placed(&self, id: &str) -> Option<&PlacedFeature> {
        self.placed.get(id).map(AsRef::as_ref)
    }

    /// A named placed feature, shared.
    pub fn placed_arc(&self, id: &str) -> Option<Arc<PlacedFeature>> {
        self.placed.get(id).cloned()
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
    /// Compiles the built-in 26.3 feature tables (every dimension's features; a generator's
    /// [`decorate::Decorator`] picks the lists of its biome source's possible biomes).
    pub fn builtin() -> Result<FeatureSet, FeatureError> {
        Self::from_tables(
            plank_data::worldgen::current_tables().features,
            plank_data::worldgen::current_tables().placed_features,
        )
    }

    /// The built-in tables ([`FeatureCompiler::builtin`]), under the name earlier callers use.
    pub fn overworld() -> Result<FeatureSet, FeatureError> {
        Self::builtin()
    }

    /// Compiles explicit tables, used for deterministic validation tests.
    pub fn from_tables(
        configured_sources: &[(&str, &str)],
        placed_sources: &[(&str, &str)],
    ) -> Result<FeatureSet, FeatureError> {
        let configured_values = parse_table(configured_sources)?;
        let placed_values = parse_table(placed_sources)?;
        let mut graph = BTreeMap::<Node, Vec<Node>>::new();

        for (id, value) in &configured_values {
            validate_primitives(value).map_err(|cause| invalid(format!("{id}: {cause}")))?;
            feature_kind(value)?;
            let node = Node::Configured(id.clone());
            graph.entry(node.clone()).or_default();
            validate_configured(value, &node, &configured_values, &placed_values, &mut graph)?;
        }
        for (id, value) in &placed_values {
            validate_primitives(value).map_err(|cause| invalid(format!("{id}: {cause}")))?;
            let node = Node::Placed(id.clone());
            graph.entry(node.clone()).or_default();
            let (configured_id, _) =
                validate_placed(value, &node, &configured_values, &placed_values, &mut graph)?;
            if configured_id.is_none() {
                return Err(invalid(format!(
                    "{id}: named placed feature must name a configured feature"
                )));
            }
        }
        reject_cycles(&graph)?;

        let mut resolver = Resolver {
            configured_values: &configured_values,
            placed_values: &placed_values,
            configured: BTreeMap::new(),
            placed: BTreeMap::new(),
        };
        for id in configured_values.keys() {
            resolver.configured(&Value::String(id.clone()))?;
        }
        for id in placed_values.keys() {
            resolver.placed(&Value::String(id.clone()))?;
        }
        let mut state_providers = BTreeMap::new();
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
            configured: resolver.configured,
            placed: resolver.placed,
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

pub(crate) fn invalid(message: impl Into<String>) -> FeatureError {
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

#[cfg(test)]
mod tests {
    use plank_data::{GameVersion, game_data};

    use super::*;

    #[test]
    fn state_providers_follow_both_version_data_sets() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let counts = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
            game_data::with_version(version, || {
                FeatureCompiler::from_tables(&[], &[])
                    .unwrap()
                    .state_provider_len()
            })
        });
        assert_eq!(counts[0], counts[1]);
        assert!(counts[0] > 0);
    }
}
