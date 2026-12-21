//! Pool elements (`StructurePoolElement`): what one entry of a template pool places.
//!
//! * `single_pool_element` and `legacy_single_pool_element`: a structure template with a
//!   processor list. Both ignore structure blocks; the legacy kind also ignores air (vanilla
//!   pops the structure-block ignore and appends the structure-and-air ignore at the end).
//! * `list_pool_element`: several elements placed at the same position; the first gives the
//!   jigsaws.
//! * `feature_pool_element`: a placed feature with a single upward-facing virtual jigsaw.
//! * `empty_pool_element`: nothing; the placer stops at it.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::FeatureContext;
use crate::feature::level::FeatureLevel;
use crate::random::Random;
use crate::structure::StructureEnv;
use crate::structure::bbox::BoundingBox;
use crate::structure::template::{
    JigsawBlockInfo, JointType, LiquidSettings, PlaceSettings, Processor, Template,
    bounding_box_with, decode_processors, jigsaw_block, place_in_world, template,
};
use crate::structure::types::{Mirror, Projection, Rotation, StructureError, structure_error};

use super::alias::normalize;

/// The `name` of the virtual jigsaw of a feature element: vanilla's `null`, which attaches to
/// any target name.
pub(crate) const ANY_NAME: &str = "";

/// One pool element.
#[derive(Debug)]
pub(crate) struct PoolElement {
    /// What it places.
    pub(crate) kind: ElementKind,
    /// `projection` (for a list, also the projection of every member).
    pub(crate) projection: Projection,
}

/// The element types.
#[derive(Debug)]
pub(crate) enum ElementKind {
    /// `single_pool_element` (`legacy` false) or `legacy_single_pool_element`.
    Single(SingleElement),
    /// `list_pool_element`.
    List(Vec<Arc<PoolElement>>),
    /// `feature_pool_element`: the placed feature id.
    Feature(String),
    /// `empty_pool_element`.
    Empty,
}

/// A template element.
#[derive(Debug)]
pub(crate) struct SingleElement {
    /// `location`.
    pub(crate) location: String,
    pub(crate) template: Arc<Template>,
    /// `processors` as written: a processor list id or an inline list.
    processors_value: Value,
    processors: OnceLock<Vec<Processor>>,
    /// `override_liquid_settings`.
    pub(crate) override_liquid: Option<LiquidSettings>,
    /// The legacy kind.
    pub(crate) legacy: bool,
}

const SINGLE: &str = "minecraft:single_pool_element";
const LEGACY: &str = "minecraft:legacy_single_pool_element";
const LIST: &str = "minecraft:list_pool_element";
const FEATURE: &str = "minecraft:feature_pool_element";
const EMPTY: &str = "minecraft:empty_pool_element";

impl PoolElement {
    /// Decodes an element (`StructurePoolElement.CODEC`).
    pub(crate) fn decode(value: &Value) -> Result<Self, StructureError> {
        let kind = value
            .get("element_type")
            .and_then(Value::as_str)
            .map(normalize)
            .ok_or_else(|| structure_error("pool element without element_type"))?;
        if kind == EMPTY {
            return Ok(Self {
                kind: ElementKind::Empty,
                projection: Projection::TerrainMatching,
            });
        }
        let projection = value
            .get("projection")
            .and_then(Value::as_str)
            .and_then(Projection::decode)
            .ok_or_else(|| structure_error(format!("{kind} without a valid projection")))?;
        let kind = match kind.as_str() {
            SINGLE | LEGACY => {
                let location = value
                    .get("location")
                    .and_then(Value::as_str)
                    .map(normalize)
                    .ok_or_else(|| structure_error("single pool element without location"))?;
                let template = template(&location)
                    .map_err(|error| structure_error(format!("{location}: {error}")))?;
                let override_liquid = match value.get("override_liquid_settings") {
                    None => None,
                    Some(name) => Some(
                        name.as_str()
                            .and_then(LiquidSettings::decode)
                            .ok_or_else(|| structure_error("bad override_liquid_settings"))?,
                    ),
                };
                ElementKind::Single(SingleElement {
                    location,
                    template,
                    processors_value: value
                        .get("processors")
                        .cloned()
                        .ok_or_else(|| structure_error("single pool element without processors"))?,
                    processors: OnceLock::new(),
                    override_liquid,
                    legacy: kind == LEGACY,
                })
            }
            LIST => {
                let members = value
                    .get("elements")
                    .and_then(Value::as_array)
                    .filter(|list| !list.is_empty())
                    .ok_or_else(|| structure_error("list pool element without elements"))?;
                ElementKind::List(
                    members
                        .iter()
                        .map(|member| {
                            // The list sets its projection on every member.
                            let mut member = Self::decode(member)?;
                            member.set_projection(projection);
                            Ok(Arc::new(member))
                        })
                        .collect::<Result<_, StructureError>>()?,
                )
            }
            FEATURE => ElementKind::Feature(
                value
                    .get("feature")
                    .and_then(Value::as_str)
                    .map(normalize)
                    .ok_or_else(|| structure_error("feature pool element without a feature id"))?,
            ),
            other => return Err(structure_error(format!("unknown pool element '{other}'"))),
        };
        Ok(Self { kind, projection })
    }

    /// `setProjection(projection)` (lists pass it on).
    fn set_projection(&mut self, projection: Projection) {
        if matches!(self.kind, ElementKind::Empty) {
            return;
        }
        self.projection = projection;
        if let ElementKind::List(members) = &mut self.kind {
            for member in members {
                if let Some(member) = Arc::get_mut(member) {
                    member.set_projection(projection);
                }
            }
        }
    }

    /// Whether this is the empty element.
    pub(crate) const fn is_empty(&self) -> bool {
        matches!(self.kind, ElementKind::Empty)
    }

    /// `getGroundLevelDelta()`: 1 for every element type.
    #[allow(
        clippy::unused_self,
        reason = "vanilla's method; no element type overrides it"
    )]
    pub(crate) const fn ground_level_delta(&self) -> i32 {
        1
    }

    /// `getShuffledJigsawBlocks(position, rotation, random)`: the jigsaws moved into the world,
    /// shuffled, then stably sorted by selection priority, highest first.
    pub(crate) fn shuffled_jigsaws(
        &self,
        position: BlockPos,
        rotation: Rotation,
        random: &mut Random,
    ) -> Vec<JigsawBlockInfo> {
        match &self.kind {
            ElementKind::Single(single) => {
                let mut jigsaws = single.template.jigsaws(position, rotation);
                crate::structure::shuffle(&mut jigsaws, random);
                jigsaws.sort_by_key(|jigsaw| std::cmp::Reverse(jigsaw.selection_priority));
                jigsaws
            }
            ElementKind::List(members) => members.first().map_or_else(Vec::new, |first| {
                first.shuffled_jigsaws(position, rotation, random)
            }),
            ElementKind::Feature(_) => vec![feature_jigsaw(position)],
            ElementKind::Empty => Vec::new(),
        }
    }

    /// `getBoundingBox(position, rotation)`. The empty element has none (vanilla throws); a
    /// one-block box at `position` is returned instead, and callers filter it out first.
    pub(crate) fn bounding_box(&self, position: BlockPos, rotation: Rotation) -> BoundingBox {
        match &self.kind {
            ElementKind::Single(single) => bounding_box_with(
                single.template.raw_size(),
                position,
                rotation,
                BlockPos::new(0, 0, 0),
                Mirror::None,
            ),
            ElementKind::List(members) => {
                let boxes: Vec<BoundingBox> = members
                    .iter()
                    .filter(|member| !member.is_empty())
                    .map(|member| member.bounding_box(position, rotation))
                    .collect();
                BoundingBox::encapsulating_boxes(&boxes)
                    .unwrap_or_else(|| BoundingBox::at(position))
            }
            // The size is zero: the box is the block at `position`.
            ElementKind::Feature(_) | ElementKind::Empty => BoundingBox::at(position),
        }
    }

    /// `place(...)` during a piece's post-processing. Returns whether the element
    /// placed (a list stops at its first member that does not).
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    pub(crate) fn place(
        &self,
        level: &mut FeatureLevel<'_>,
        env: &StructureEnv<'_>,
        position: BlockPos,
        reference: BlockPos,
        rotation: Rotation,
        chunk_box: BoundingBox,
        random: &mut Random,
        liquid: LiquidSettings,
        keep_jigsaws: bool,
    ) -> bool {
        match &self.kind {
            ElementKind::Single(single) => {
                let settings =
                    single.settings(rotation, chunk_box, liquid, self.projection, keep_jigsaws);
                // The data markers of a single element have no handler, and processing them
                // draws nothing from `random`, so only the template is placed.
                place_in_world(
                    level,
                    &single.template,
                    position,
                    reference,
                    &settings,
                    random,
                    18,
                )
                .placed
            }
            ElementKind::List(members) => members.iter().all(|member| {
                member.place(
                    level,
                    env,
                    position,
                    reference,
                    rotation,
                    chunk_box,
                    random,
                    liquid,
                    keep_jigsaws,
                )
            }),
            ElementKind::Feature(id) => {
                let Some(feature) = env.features.placed(id) else {
                    return false;
                };
                let mut context = FeatureContext {
                    level,
                    heights: env.heights,
                };
                feature.place(&mut context, random, position)
            }
            ElementKind::Empty => true,
        }
    }

    /// The element as `StructurePoolElement.CODEC` writes it (the piece's `pool_element`).
    pub(crate) fn to_nbt(&self) -> Tag {
        let mut tag = Compound::new();
        match &self.kind {
            ElementKind::Single(single) => {
                tag.insert("element_type", if single.legacy { LEGACY } else { SINGLE });
                tag.insert("location", single.location.as_str());
                tag.insert("processors", json_to_nbt(&single.processors_value));
                tag.insert("projection", self.projection.name());
                if let Some(liquid) = single.override_liquid {
                    tag.insert("override_liquid_settings", liquid.name());
                }
            }
            ElementKind::List(members) => {
                tag.insert("element_type", LIST);
                tag.insert(
                    "elements",
                    Tag::List(members.iter().map(|member| member.to_nbt()).collect()),
                );
                tag.insert("projection", self.projection.name());
            }
            ElementKind::Feature(id) => {
                tag.insert("element_type", FEATURE);
                tag.insert("feature", id.as_str());
                tag.insert("projection", self.projection.name());
            }
            ElementKind::Empty => {
                tag.insert("element_type", EMPTY);
            }
        }
        Tag::Compound(tag)
    }
}

impl SingleElement {
    /// The element's processor list, decoded once (an undecodable list places as empty).
    fn processors(&self) -> &[Processor] {
        self.processors
            .get_or_init(|| decode_processors(&self.processors_value).unwrap_or_default())
    }

    /// `getSettings(rotation, chunkBB, liquidSettings, keepJigsaws)`: clipped to the
    /// chunk, known shape, entities placed and finalized. Processors: the structure-block
    /// ignore, the jigsaw replacement (unless the jigsaws are kept), the element's list,
    /// the projection's (gravity for terrain matching). The legacy kind drops the
    /// structure-block ignore and ends with the structure-and-air ignore.
    fn settings(
        &self,
        rotation: Rotation,
        chunk_box: BoundingBox,
        liquid: LiquidSettings,
        projection: Projection,
        keep_jigsaws: bool,
    ) -> PlaceSettings {
        let mut processors = Vec::with_capacity(self.processors().len() + 3);
        if !self.legacy {
            processors.push(Processor::ignore_structure_blocks());
        }
        if !keep_jigsaws {
            processors.push(Processor::JigsawReplacement);
        }
        processors.extend(self.processors().iter().cloned());
        if projection == Projection::TerrainMatching {
            processors.push(Processor::Gravity {
                heightmap: HeightmapKind::WorldSurfaceWg,
                offset: -1,
            });
        }
        if self.legacy {
            processors.push(Processor::ignore_structure_blocks_and_air());
        }
        PlaceSettings {
            rotation,
            bounds: Some(chunk_box),
            known_shape: true,
            ignore_entities: false,
            finalize_entities: true,
            liquid: self.override_liquid.unwrap_or(liquid),
            processors,
            ..PlaceSettings::default()
        }
    }
}

/// The virtual jigsaw of a feature element: at `position`, facing down with south on top,
/// rollable, no name, pool and target `minecraft:empty`, priorities 0.
fn feature_jigsaw(position: BlockPos) -> JigsawBlockInfo {
    static STATE: OnceLock<u16> = OnceLock::new();
    let state = *STATE.get_or_init(|| {
        jigsaw_block::parse_state("minecraft:jigsaw[orientation=down_south]").unwrap_or(0)
    });
    JigsawBlockInfo {
        pos: position,
        state,
        joint: JointType::Rollable,
        name: ANY_NAME.to_owned(),
        pool: "minecraft:empty".to_owned(),
        target: "minecraft:empty".to_owned(),
        placement_priority: 0,
        selection_priority: 0,
        final_state: "minecraft:air".to_owned(),
    }
}

/// `JigsawBlock.canAttach(source, target)`: facing each other, the same top unless the
/// source is rollable, and the source's target naming the target jigsaw.
pub(crate) fn can_attach(source: &JigsawBlockInfo, target: &JigsawBlockInfo) -> bool {
    let front_ok = source.front() == target.front().opposite();
    let top_ok = source.joint == JointType::Rollable || source.top() == target.top();
    let name_ok = target.name == ANY_NAME || source.target == target.name;
    front_ok && top_ok && name_ok
}

/// `Direction.getStepY()`.
pub(crate) const fn step_y(direction: Direction) -> i32 {
    match direction {
        Direction::Up => 1,
        Direction::Down => -1,
        _ => 0,
    }
}

/// Plain JSON as NBT (strings, lists, compounds; integers as ints, other numbers as
/// doubles). Pool element fields only hold strings and lists.
fn json_to_nbt(value: &Value) -> Tag {
    match value {
        Value::String(text) => Tag::String(text.clone()),
        Value::Bool(flag) => Tag::Byte(i8::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map_or_else(|| Tag::Double(number.as_f64().unwrap_or(0.0)), Tag::Int),
        Value::Array(items) => Tag::List(items.iter().map(json_to_nbt).collect()),
        Value::Object(map) => {
            let mut tag = Compound::new();
            for (key, item) in map {
                tag.insert(key.as_str(), json_to_nbt(item));
            }
            Tag::Compound(tag)
        }
        Value::Null => Tag::Compound(Compound::new()),
    }
}
