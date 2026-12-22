//! Structure processors (`StructureProcessor` and its overworld kinds), the rule tests and
//! position rule tests of rule processors, and the block entity modifiers of their rules.
//!
//! A processor sees each template block after it has been moved into the world and may
//! replace or drop it. Most processors draw from the placement settings' random
//! (`settings.getRandom(pos)`): the placement random when the settings carry one (features),
//! otherwise a fresh legacy random seeded from the block's position (structures). A rule
//! processor always seeds its own random from the position. The `capped` processor runs once
//! over the whole processed list (`finalizeProcessing`) with a random forked from the world seed
//! at the template position.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::BlockInfo;
use crate::feature::blockset::{BlockSet, block_index, block_named};
use crate::feature::level::FeatureLevel;
use crate::feature::provider::{IntProvider, block_state};
use crate::feature::{FeatureError, invalid};
use crate::random::{Random, positional_seed};
use crate::structure::types::random_horizontal;

/// Where `settings.getRandom(pos)` comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsRandom {
    /// `setRandom(random)` with the random passed to `placeInWorld` (features).
    Placement,
    /// No random set: `RandomSource.create(Mth.getSeed(pos))` per call (structures).
    #[default]
    Positional,
    /// `setRandom(createRandom(seed))` (a template command or structure block load with
    /// partial integrity): a stream of its own, seeded like the placement stream but
    /// advanced independently of it, so palette and integrity draws never move the
    /// placement draws (loot seeds).
    Seeded(i64),
}

/// What a processor reads besides the block: the level, the template position, the start's
/// reference position and the settings' random.
pub(crate) struct ProcessContext<'c, 'a> {
    pub(crate) level: &'c FeatureLevel<'a>,
    /// `targetPosition` / `position` of `placeInWorld`.
    pub(crate) position: BlockPos,
    /// `referencePos` of `placeInWorld`.
    pub(crate) reference: BlockPos,
    pub(crate) settings_random: SettingsRandom,
    /// The settings' own stream (`SettingsRandom::Seeded`), when the placement started one.
    pub(crate) settings_stream: Option<&'c mut Random>,
    /// The placement random (used when the settings carry it).
    pub(crate) random: &'c mut Random,
}

impl ProcessContext<'_, '_> {
    /// Runs `draw` with `settings.getRandom(pos)`.
    fn with_random<T>(&mut self, pos: BlockPos, draw: impl FnOnce(&mut Random) -> T) -> T {
        if let Some(stream) = self.settings_stream.as_deref_mut() {
            return draw(stream);
        }
        match self.settings_random {
            SettingsRandom::Placement | SettingsRandom::Seeded(_) => draw(self.random),
            SettingsRandom::Positional => {
                draw(&mut Random::legacy(positional_seed(pos.x, pos.y, pos.z)))
            }
        }
    }
}

/// A structure processor.
#[derive(Debug, Clone)]
pub(crate) enum Processor {
    /// `block_rot`: drops each (rottable) block unless a draw stays within `integrity`.
    BlockRot {
        rottable: Option<Arc<BlockSet>>,
        integrity: f32,
    },
    /// `rule`: the first matching rule replaces the block.
    Rule(Arc<[ProcessorRule]>),
    /// `protected_blocks`: never replaces these blocks in the world.
    Protected(Arc<BlockSet>),
    /// `block_ignore`: drops the blocks of these blocks (`minecraft:block` ids).
    BlockIgnore(Arc<[u32]>),
    /// `block_age`: cracks and mossifies stone bricks, stairs, slabs, walls and obsidian.
    BlockAge { mossiness: f32 },
    /// `gravity`: moves each block to the heightmap plus `offset` plus its template height.
    Gravity {
        heightmap: HeightmapKind,
        offset: i32,
    },
    /// `jigsaw_replacement`: turns jigsaw blocks into their `final_state`.
    JigsawReplacement,
    /// `lava_submerged_block`: blocks without a full shape placed in lava become lava.
    LavaSubmerged,
    /// `blackstone_replace`: stone, cobblestone and their bricks become blackstone kinds,
    /// keeping a stair's facing and half and a slab's type.
    BlackstoneReplace,
    /// `nop`.
    Nop,
    /// `capped`: runs `delegate` on up to `limit` random blocks of the processed list.
    Capped {
        delegate: Arc<Self>,
        limit: Arc<IntProvider>,
    },
}

impl Processor {
    /// `BlockIgnoreProcessor.STRUCTURE_BLOCK`.
    pub(crate) fn ignore_structure_blocks() -> Self {
        Self::ignore(&["minecraft:structure_block"])
    }

    /// `BlockIgnoreProcessor.STRUCTURE_AND_AIR`.
    pub(crate) fn ignore_structure_blocks_and_air() -> Self {
        Self::ignore(&["minecraft:air", "minecraft:structure_block"])
    }

    /// A `block_ignore` processor for the named blocks (unknown names are skipped).
    pub(crate) fn ignore(names: &[&str]) -> Self {
        Self::BlockIgnore(names.iter().filter_map(|name| block_named(name)).collect())
    }

    /// `evaluatesEntirePieceState`.
    pub(crate) fn evaluates_entire_piece(&self) -> bool {
        matches!(self, Self::Capped { .. })
    }

    /// `processBlock`; `None` drops the block. `template_pos` is the block's position in the
    /// template (`templateRelativePos`).
    pub(crate) fn process(
        &self,
        context: &mut ProcessContext<'_, '_>,
        template_pos: BlockPos,
        info: BlockInfo,
    ) -> Option<BlockInfo> {
        match self {
            Self::BlockRot {
                rottable,
                integrity,
            } => {
                let applies = rottable.as_ref().is_none_or(|set| set.contains(info.state));
                // `!(nextFloat() <= integrity)`, drawn only for rottable blocks.
                if applies
                    && context.with_random(info.pos, |random| random.next_float() > *integrity)
                {
                    None
                } else {
                    Some(info)
                }
            }
            Self::Rule(rules) => Some(process_rules(rules, context, template_pos, info)),
            Self::Protected(set) => (!set.contains(context.level.block(info.pos))).then_some(info),
            Self::BlockIgnore(blocks) => {
                (!blocks.contains(&block_index(info.state))).then_some(info)
            }
            Self::BlockAge { mossiness } => {
                let mossiness = *mossiness;
                let replaced = context
                    .with_random(info.pos, |random| block_age(info.state, mossiness, random));
                Some(match replaced {
                    Some(state) => BlockInfo { state, ..info },
                    None => info,
                })
            }
            Self::Gravity { heightmap, offset } => {
                let height = context.level.height_at(*heightmap, info.pos.x, info.pos.z) + offset;
                Some(BlockInfo {
                    pos: BlockPos::new(info.pos.x, height + template_pos.y, info.pos.z),
                    ..info
                })
            }
            Self::JigsawReplacement => jigsaw_replacement(info),
            Self::LavaSubmerged => {
                let was_lava = context.level.block(info.pos) == known().lava;
                if was_lava && !full_outline(info.state) {
                    Some(BlockInfo {
                        state: known().lava,
                        ..info
                    })
                } else {
                    Some(info)
                }
            }
            Self::BlackstoneReplace => Some(match blackstone_replacement(info.state) {
                Some(state) => BlockInfo { state, ..info },
                None => info,
            }),
            Self::Nop | Self::Capped { .. } => Some(info),
        }
    }

    /// `finalizeProcessing`: `original` are the template positions of the processed blocks
    /// (same length and order).
    pub(crate) fn finalize(
        &self,
        context: &mut ProcessContext<'_, '_>,
        original: &[BlockPos],
        processed: &mut [BlockInfo],
    ) {
        let Self::Capped { delegate, limit } = self else {
            return;
        };
        if max_inclusive(limit) == 0 || processed.is_empty() || original.len() != processed.len() {
            return;
        }
        let position = context.position;
        let mut random = Random::legacy(context.level.seed())
            .fork_positional()
            .at(position.x, position.y, position.z);
        let max = limit
            .sample(&mut random)
            .min(i32::try_from(processed.len()).unwrap_or(i32::MAX));
        if max < 1 {
            return;
        }
        // `Util.toShuffledList(IntStream.range(0, size), random)`.
        let mut indices: Vec<usize> = (0..processed.len()).collect();
        for i in (2..=indices.len()).rev() {
            let swap =
                usize::try_from(random.next_int_bounded(i32::try_from(i).unwrap_or(i32::MAX)))
                    .unwrap_or(0);
            indices.swap(i - 1, swap);
        }
        let mut replaced = 0;
        for index in indices {
            if replaced >= max {
                break;
            }
            let current = processed[index].clone();
            if let Some(altered) = delegate.process(context, original[index], current.clone())
                && altered != current
            {
                replaced += 1;
                processed[index] = altered;
            }
        }
    }
}

/// The blocks `blackstone_replace` swaps, as (source, replacement).
const BLACKSTONE_REPLACEMENTS: [(&str, &str); 23] = [
    ("minecraft:cobblestone", "minecraft:blackstone"),
    ("minecraft:mossy_cobblestone", "minecraft:blackstone"),
    ("minecraft:stone", "minecraft:polished_blackstone"),
    (
        "minecraft:stone_bricks",
        "minecraft:polished_blackstone_bricks",
    ),
    (
        "minecraft:mossy_stone_bricks",
        "minecraft:polished_blackstone_bricks",
    ),
    (
        "minecraft:cobblestone_stairs",
        "minecraft:blackstone_stairs",
    ),
    (
        "minecraft:mossy_cobblestone_stairs",
        "minecraft:blackstone_stairs",
    ),
    (
        "minecraft:stone_stairs",
        "minecraft:polished_blackstone_stairs",
    ),
    (
        "minecraft:stone_brick_stairs",
        "minecraft:polished_blackstone_brick_stairs",
    ),
    (
        "minecraft:mossy_stone_brick_stairs",
        "minecraft:polished_blackstone_brick_stairs",
    ),
    ("minecraft:cobblestone_slab", "minecraft:blackstone_slab"),
    (
        "minecraft:mossy_cobblestone_slab",
        "minecraft:blackstone_slab",
    ),
    (
        "minecraft:smooth_stone_slab",
        "minecraft:polished_blackstone_slab",
    ),
    ("minecraft:stone_slab", "minecraft:polished_blackstone_slab"),
    (
        "minecraft:stone_brick_slab",
        "minecraft:polished_blackstone_brick_slab",
    ),
    (
        "minecraft:mossy_stone_brick_slab",
        "minecraft:polished_blackstone_brick_slab",
    ),
    (
        "minecraft:stone_brick_wall",
        "minecraft:polished_blackstone_brick_wall",
    ),
    (
        "minecraft:mossy_stone_brick_wall",
        "minecraft:polished_blackstone_brick_wall",
    ),
    ("minecraft:cobblestone_wall", "minecraft:blackstone_wall"),
    (
        "minecraft:mossy_cobblestone_wall",
        "minecraft:blackstone_wall",
    ),
    (
        "minecraft:chiseled_stone_bricks",
        "minecraft:chiseled_polished_blackstone",
    ),
    (
        "minecraft:cracked_stone_bricks",
        "minecraft:cracked_polished_blackstone_bricks",
    ),
    ("minecraft:iron_bars", "minecraft:iron_chain"),
];

/// The `blackstone_replace` result for `state`: the replacement block's default state with the
/// source's `facing`, `half` and `type` (stairs and slabs), or `None` when the block is not
/// replaced. Every other property (waterlogging, stair shapes, wall sides) is the default.
fn blackstone_replacement(state: u16) -> Option<u16> {
    static TABLE: std::sync::OnceLock<Vec<(u32, u16)>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        BLACKSTONE_REPLACEMENTS
            .iter()
            .filter_map(|(source, target)| {
                Some((
                    block_named(source)?,
                    plank_data::blocks::default_state(target)?,
                ))
            })
            .collect()
    });
    let block = block_index(state);
    let &(_, mut replaced) = table.iter().find(|(source, _)| *source == block)?;
    for name in ["facing", "half", "type"] {
        if let Some(value) = crate::feature::provider::property(state, name) {
            replaced = crate::feature::provider::with_property(replaced, name, value);
        }
    }
    Some(replaced)
}

/// `IntProvider.maxInclusive()`.
fn max_inclusive(provider: &IntProvider) -> i32 {
    match provider {
        IntProvider::Constant(value) => *value,
        IntProvider::Uniform { max, .. }
        | IntProvider::BiasedToBottom { max, .. }
        | IntProvider::VeryBiasedToBottom { max, .. }
        | IntProvider::Trapezoid { max, .. }
        | IntProvider::ClampedNormal { max, .. } => *max,
        IntProvider::Weighted(entries) => entries
            .iter()
            .map(|entry| max_inclusive(&entry.value))
            .max()
            .unwrap_or(0),
        IntProvider::Clamped { source, min, max } => max_inclusive(source).clamp(*min, *max),
    }
}

/// States the processors produce or compare against.
struct Known {
    lava: u16,
    structure_void: u16,
    jigsaw: u32,
    stone_bricks: u32,
    stone: u32,
    chiseled_stone_bricks: u32,
    obsidian: u32,
    cracked_stone_bricks: u16,
    mossy_stone_bricks: u16,
    stone_brick_stairs: u16,
    mossy_stone_brick_stairs: u16,
    stone_slab: u16,
    stone_brick_slab: u16,
    mossy_stone_brick_slab: u16,
    mossy_stone_brick_wall: u16,
    crying_obsidian: u16,
    stairs: BlockSet,
    slabs: BlockSet,
    walls: BlockSet,
}

fn known() -> &'static Known {
    static KNOWN: std::sync::OnceLock<Known> = std::sync::OnceLock::new();
    KNOWN.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        let block = |name: &str| block_named(name).unwrap_or(u32::MAX);
        let tag = |name: &str| BlockSet::tag(name).unwrap_or_default();
        Known {
            lava: state("minecraft:lava"),
            structure_void: state("minecraft:structure_void"),
            jigsaw: block("minecraft:jigsaw"),
            stone_bricks: block("minecraft:stone_bricks"),
            stone: block("minecraft:stone"),
            chiseled_stone_bricks: block("minecraft:chiseled_stone_bricks"),
            obsidian: block("minecraft:obsidian"),
            cracked_stone_bricks: state("minecraft:cracked_stone_bricks"),
            mossy_stone_bricks: state("minecraft:mossy_stone_bricks"),
            stone_brick_stairs: state("minecraft:stone_brick_stairs"),
            mossy_stone_brick_stairs: state("minecraft:mossy_stone_brick_stairs"),
            stone_slab: state("minecraft:stone_slab"),
            stone_brick_slab: state("minecraft:stone_brick_slab"),
            mossy_stone_brick_slab: state("minecraft:mossy_stone_brick_slab"),
            mossy_stone_brick_wall: state("minecraft:mossy_stone_brick_wall"),
            crying_obsidian: state("minecraft:crying_obsidian"),
            stairs: tag("minecraft:stairs"),
            slabs: tag("minecraft:slabs"),
            walls: tag("minecraft:walls"),
        }
    })
}

/// `Block.isShapeFullBlock(state.getShape(level, pos))` with the state's outline shape.
fn full_outline(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|physics| {
        plank_game::blocks::support::is_shape_full_block(physics.outline_shape())
    })
}

/// `BlockAgeProcessor.processBlock`: the replacement state, if any.
fn block_age(state: u16, mossiness: f32, random: &mut Random) -> Option<u16> {
    let known = known();
    let block = block_index(state);
    // `getRandomBlock(random, nonMossy, mossy)`.
    let pick = |random: &mut Random, non_mossy: [u16; 2], mossy: [u16; 2]| -> u16 {
        let list = if random.next_float() < mossiness {
            mossy
        } else {
            non_mossy
        };
        list[usize::try_from(random.next_int_bounded(2)).unwrap_or(0)]
    };
    if block == known.stone_bricks || block == known.stone || block == known.chiseled_stone_bricks {
        if random.next_float() >= 0.5 {
            return None;
        }
        let non_mossy = [
            known.cracked_stone_bricks,
            random_facing_stairs(random, known.stone_brick_stairs),
        ];
        let mossy = [
            known.mossy_stone_bricks,
            random_facing_stairs(random, known.mossy_stone_brick_stairs),
        ];
        Some(pick(random, non_mossy, mossy))
    } else if known.stairs.contains(state) {
        if random.next_float() >= 0.5 {
            return None;
        }
        let non_mossy = [known.stone_slab, known.stone_brick_slab];
        let mossy = [
            with_properties_of(known.mossy_stone_brick_stairs, state),
            known.mossy_stone_brick_slab,
        ];
        Some(pick(random, non_mossy, mossy))
    } else if known.slabs.contains(state) {
        (random.next_float() < mossiness)
            .then(|| with_properties_of(known.mossy_stone_brick_slab, state))
    } else if known.walls.contains(state) {
        (random.next_float() < mossiness)
            .then(|| with_properties_of(known.mossy_stone_brick_wall, state))
    } else if block == known.obsidian {
        (random.next_float() < 0.15).then_some(known.crying_obsidian)
    } else {
        None
    }
}

/// `getRandomFacingStairs`: a random horizontal facing, then a random half.
fn random_facing_stairs(random: &mut Random, stairs: u16) -> u16 {
    let facing = random_horizontal(random);
    let half = if random.next_int_bounded(2) == 0 {
        "top"
    } else {
        "bottom"
    };
    let state = crate::feature::provider::with_property(
        stairs,
        "facing",
        crate::structure::types::direction_name(facing),
    );
    crate::feature::provider::with_property(state, "half", half)
}

/// `block.withPropertiesOf(source)`: the default state of `target`'s block with every property
/// both blocks share copied from `source`.
pub(crate) fn with_properties_of(target: u16, source: u16) -> u16 {
    let values = plank_data::blocks::block_of_state(source)
        .and_then(|block| block.property_values(source))
        .unwrap_or_default();
    values.iter().fold(target, |state, (name, value)| {
        crate::feature::provider::with_property(state, name, value)
    })
}

/// `JigsawReplacementProcessor.processBlock`.
fn jigsaw_replacement(info: BlockInfo) -> Option<BlockInfo> {
    let known = known();
    if block_index(info.state) != known.jigsaw {
        return Some(info);
    }
    let Some(nbt) = &info.nbt else {
        return Some(info);
    };
    let text = nbt.string("final_state").unwrap_or("minecraft:air");
    let state = super::jigsaw_block::parse_state(text)?;
    (state != known.structure_void).then_some(BlockInfo {
        pos: info.pos,
        state,
        nbt: None,
    })
}

fn process_rules(
    rules: &[ProcessorRule],
    context: &mut ProcessContext<'_, '_>,
    template_pos: BlockPos,
    info: BlockInfo,
) -> BlockInfo {
    let pos = info.pos;
    let mut random = Random::legacy(positional_seed(pos.x, pos.y, pos.z));
    let world = context.level.block(pos);
    for rule in rules {
        if rule.input.test(info.state, &mut random)
            && rule.location.test(world, &mut random)
            && rule
                .position
                .test(template_pos, pos, context.reference, &mut random)
        {
            let nbt = rule.modifier.apply(&mut random, info.nbt);
            return BlockInfo {
                pos,
                state: rule.output,
                nbt,
            };
        }
    }
    info
}

/// One rule of a rule processor (`ProcessorRule`).
#[derive(Debug, Clone)]
pub(crate) struct ProcessorRule {
    pub(crate) input: RuleTest,
    pub(crate) location: RuleTest,
    pub(crate) position: PosRuleTest,
    pub(crate) output: u16,
    pub(crate) modifier: Modifier,
}

impl ProcessorRule {
    /// A rule with an always-true position test and no block entity change.
    pub(crate) const fn new(input: RuleTest, location: RuleTest, output: u16) -> Self {
        Self {
            input,
            location,
            position: PosRuleTest::AlwaysTrue,
            output,
            modifier: Modifier::Passthrough,
        }
    }
}

/// `RuleBlockEntityModifier`.
#[derive(Debug, Clone)]
pub(crate) enum Modifier {
    /// `passthrough`: keeps the block's NBT.
    Passthrough,
    /// `clear`: an empty compound.
    Clear,
    /// `append_loot`: sets `LootTable` and draws a `LootTableSeed`.
    AppendLoot(String),
    /// `append_static`: merges a fixed compound into the NBT.
    AppendStatic(Arc<Compound>),
}

impl Modifier {
    /// `apply(random, existingTag)`.
    fn apply(&self, random: &mut Random, existing: Option<Compound>) -> Option<Compound> {
        match self {
            Self::Passthrough => existing,
            Self::Clear => Some(Compound::new()),
            Self::AppendLoot(table) => {
                let mut nbt = existing.unwrap_or_default();
                nbt.insert("LootTable", table.as_str());
                nbt.insert("LootTableSeed", random.next_long());
                Some(nbt)
            }
            Self::AppendStatic(data) => Some(match existing {
                None => (**data).clone(),
                Some(mut nbt) => {
                    merge(&mut nbt, data);
                    nbt
                }
            }),
        }
    }
}

/// `CompoundTag.merge`: copies every key of `other` into `target`, merging nested compounds.
pub(crate) fn merge(target: &mut Compound, other: &Compound) {
    for (key, value) in other.iter() {
        match (target.get_mut(key), value) {
            (Some(Tag::Compound(inner)), Tag::Compound(source)) => merge(inner, source),
            _ => {
                target.insert(key, value.clone());
            }
        }
    }
}

/// `RuleTest`.
#[derive(Debug, Clone)]
pub(crate) enum RuleTest {
    AlwaysTrue,
    Block(u32),
    State(u16),
    Tag(Arc<BlockSet>),
    RandomBlock(u32, f32),
    RandomState(u16, f32),
}

impl RuleTest {
    #[allow(clippy::cast_possible_truncation, reason = "the codecs read floats")]
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let kind = value
            .get("predicate_type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("rule test without predicate_type"))?;
        let block = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .and_then(block_named)
                .ok_or_else(|| invalid(format!("rule test without a valid {name}")))
        };
        let state = || {
            value
                .get("block_state")
                .and_then(block_state)
                .ok_or_else(|| invalid("rule test without a valid block_state"))
        };
        let probability = || {
            value
                .get("probability")
                .and_then(Value::as_f64)
                .map(|p| p as f32)
                .ok_or_else(|| invalid("rule test without probability"))
        };
        Ok(match kind {
            "minecraft:always_true" => Self::AlwaysTrue,
            "minecraft:block_match" => Self::Block(block("block")?),
            "minecraft:blockstate_match" => Self::State(state()?),
            "minecraft:tag_match" => Self::Tag(Arc::new(
                BlockSet::tag(
                    value
                        .get("tag")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("tag_match without tag"))?,
                )
                .map_err(|error| invalid(error.to_string()))?,
            )),
            "minecraft:random_block_match" => Self::RandomBlock(block("block")?, probability()?),
            "minecraft:random_blockstate_match" => Self::RandomState(state()?, probability()?),
            _ => return Err(invalid(format!("unsupported rule test '{kind}'"))),
        })
    }

    /// `test(state, random)`.
    pub(crate) fn test(&self, state: u16, random: &mut Random) -> bool {
        match self {
            Self::AlwaysTrue => true,
            Self::Block(block) => block_index(state) == *block,
            Self::State(target) => state == *target,
            Self::Tag(set) => set.contains(state),
            Self::RandomBlock(block, probability) => {
                block_index(state) == *block && random.next_float() < *probability
            }
            Self::RandomState(target, probability) => {
                state == *target && random.next_float() < *probability
            }
        }
    }
}

/// `PosRuleTest`.
#[derive(Debug, Clone)]
pub(crate) enum PosRuleTest {
    /// `always_true`.
    AlwaysTrue,
    /// `linear_pos`: a chance lerped over the Manhattan distance to the reference.
    Linear {
        min_chance: f32,
        max_chance: f32,
        min_dist: i32,
        max_dist: i32,
    },
    /// `axis_aligned_linear_pos`: the same over the distance along one axis.
    AxisAligned {
        min_chance: f32,
        max_chance: f32,
        min_dist: i32,
        max_dist: i32,
        /// 0 for x, 1 for y, 2 for z.
        axis: u8,
    },
}

impl PosRuleTest {
    #[allow(clippy::cast_possible_truncation, reason = "the codecs read floats")]
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let kind = value
            .get("predicate_type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("position rule test without predicate_type"))?;
        let float = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_f64)
                .map_or(0.0, |v| v as f32)
        };
        let int = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0)
        };
        let (min_chance, max_chance, min_dist, max_dist) = (
            float("min_chance"),
            float("max_chance"),
            int("min_dist"),
            int("max_dist"),
        );
        if kind != "minecraft:always_true" && min_dist >= max_dist {
            return Err(invalid(format!("invalid range: [{min_dist},{max_dist}]")));
        }
        Ok(match kind {
            "minecraft:always_true" => Self::AlwaysTrue,
            "minecraft:linear_pos" => Self::Linear {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
            },
            "minecraft:axis_aligned_linear_pos" => Self::AxisAligned {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
                axis: match value.get("axis").and_then(Value::as_str).unwrap_or("y") {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    other => return Err(invalid(format!("invalid axis '{other}'"))),
                },
            },
            _ => {
                return Err(invalid(format!("unsupported position rule test '{kind}'")));
            }
        })
    }

    /// `test(inTemplatePos, worldPos, worldReference, random)`.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "vanilla sums the distances as floats and truncates"
    )]
    pub(crate) fn test(
        &self,
        _template_pos: BlockPos,
        world: BlockPos,
        reference: BlockPos,
        random: &mut Random,
    ) -> bool {
        let (min_chance, max_chance, min_dist, max_dist, distance) = match *self {
            Self::AlwaysTrue => return true,
            Self::Linear {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
            } => {
                let distance = ((reference.x - world.x).abs() as f32
                    + (reference.y - world.y).abs() as f32
                    + (reference.z - world.z).abs() as f32) as i32;
                (min_chance, max_chance, min_dist, max_dist, distance)
            }
            Self::AxisAligned {
                min_chance,
                max_chance,
                min_dist,
                max_dist,
                axis,
            } => {
                let step = |index: u8| i32::from(axis == index);
                let distance = (((world.x - reference.x) * step(0)).abs() as f32
                    + ((world.y - reference.y) * step(1)).abs() as f32
                    + ((world.z - reference.z) * step(2)).abs() as f32)
                    as i32;
                (min_chance, max_chance, min_dist, max_dist, distance)
            }
        };
        let draw = random.next_float();
        // `Mth.clampedLerp(Mth.inverseLerp(dist, minDist, maxDist), minChance, maxChance)` in
        // floats.
        let factor = (distance as f32 - min_dist as f32) / (max_dist as f32 - min_dist as f32);
        let chance = if factor < 0.0 {
            min_chance
        } else if factor > 1.0 {
            max_chance
        } else {
            min_chance + factor * (max_chance - min_chance)
        };
        draw <= chance
    }
}

/// Decodes a processor list: a `minecraft:worldgen/processor_list` id, an inline
/// `{"processors": [...]}` or a bare list.
pub(crate) fn decode_processors(value: &Value) -> Result<Vec<Processor>, FeatureError> {
    if let Some(id) = value.as_str() {
        let source = plank_data::worldgen::processor_list(id)
            .ok_or_else(|| invalid(format!("unknown processor list '{id}'")))?;
        let value: Value =
            serde_json::from_str(source).map_err(|error| invalid(format!("{id}: {error}")))?;
        return decode_processors(&value);
    }
    let list = value
        .get("processors")
        .unwrap_or(value)
        .as_array()
        .ok_or_else(|| invalid("processor list must be an array"))?;
    list.iter().map(decode_processor).collect()
}

/// Decodes one processor (`StructureProcessorType.SINGLE_CODEC`).
#[allow(clippy::cast_possible_truncation, reason = "the codecs read floats")]
pub(crate) fn decode_processor(value: &Value) -> Result<Processor, FeatureError> {
    let kind = value
        .get("processor_type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("processor without processor_type"))?;
    let set = |value: &Value| {
        BlockSet::decode(value)
            .map(Arc::new)
            .map_err(|error| invalid(error.to_string()))
    };
    let float = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_f64)
            .map(|v| v as f32)
            .ok_or_else(|| invalid(format!("{kind} without {name}")))
    };
    Ok(match kind {
        "minecraft:block_rot" => Processor::BlockRot {
            rottable: value.get("rottable_blocks").map(set).transpose()?,
            integrity: float("integrity")?,
        },
        "minecraft:protected_blocks" => Processor::Protected(set(value
            .get("value")
            .ok_or_else(|| invalid("protected_blocks without value"))?)?),
        "minecraft:rule" => Processor::Rule(
            value
                .get("rules")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("rule processor without rules"))?
                .iter()
                .map(decode_rule)
                .collect::<Result<Vec<_>, _>>()?
                .into(),
        ),
        "minecraft:block_ignore" => Processor::BlockIgnore(
            value
                .get("blocks")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("block_ignore without blocks"))?
                .iter()
                .map(|entry| {
                    block_state(entry)
                        .map(block_index)
                        .ok_or_else(|| invalid("block_ignore with an invalid block"))
                })
                .collect::<Result<Vec<_>, _>>()?
                .into(),
        ),
        "minecraft:block_age" => Processor::BlockAge {
            mossiness: float("mossiness")?,
        },
        "minecraft:gravity" => Processor::Gravity {
            heightmap: match value.get("heightmap").and_then(Value::as_str) {
                None => HeightmapKind::WorldSurfaceWg,
                Some(name) => HeightmapKind::from_nbt_name(name)
                    .ok_or_else(|| invalid(format!("unknown heightmap '{name}'")))?,
            },
            offset: value
                .get("offset")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or(0),
        },
        "minecraft:jigsaw_replacement" => Processor::JigsawReplacement,
        "minecraft:lava_submerged_block" => Processor::LavaSubmerged,
        "minecraft:nop" => Processor::Nop,
        "minecraft:blackstone_replace" => Processor::BlackstoneReplace,
        "minecraft:capped" => {
            let delegate = decode_processor(
                value
                    .get("delegate")
                    .ok_or_else(|| invalid("capped without delegate"))?,
            )?;
            let limit = IntProvider::decode(
                value
                    .get("limit")
                    .ok_or_else(|| invalid("capped without limit"))?,
            )
            .map_err(|error| invalid(error.to_string()))?;
            if max_inclusive(&limit) < 1 {
                return Err(invalid("capped limit must be positive"));
            }
            Processor::Capped {
                delegate: Arc::new(delegate),
                limit: Arc::new(limit),
            }
        }
        _ => return Err(invalid(format!("unsupported structure processor '{kind}'"))),
    })
}

fn decode_rule(value: &Value) -> Result<ProcessorRule, FeatureError> {
    let position = match value.get("position_predicate") {
        None => PosRuleTest::AlwaysTrue,
        Some(position) => PosRuleTest::decode(position)?,
    };
    let modifier = match value.get("block_entity_modifier") {
        None => Modifier::Passthrough,
        Some(modifier) => match modifier.get("type").and_then(Value::as_str) {
            Some("minecraft:passthrough") => Modifier::Passthrough,
            Some("minecraft:clear") => Modifier::Clear,
            Some("minecraft:append_loot") => Modifier::AppendLoot(
                modifier
                    .get("loot_table")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("append_loot without loot_table"))?
                    .to_owned(),
            ),
            Some("minecraft:append_static") => {
                Modifier::AppendStatic(Arc::new(super::palette::typed_compound(
                    modifier
                        .get("data")
                        .ok_or_else(|| invalid("append_static without data"))?,
                )?))
            }
            other => {
                return Err(invalid(format!(
                    "unsupported block entity modifier {other:?}"
                )));
            }
        },
    };
    Ok(ProcessorRule {
        input: RuleTest::decode(
            value
                .get("input_predicate")
                .ok_or_else(|| invalid("rule without input_predicate"))?,
        )?,
        location: RuleTest::decode(
            value
                .get("location_predicate")
                .ok_or_else(|| invalid("rule without location_predicate"))?,
        )?,
        position,
        output: value
            .get("output_state")
            .and_then(block_state)
            .ok_or_else(|| invalid("rule without a valid output_state"))?,
        modifier,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_every_vanilla_processor_list() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let source =
            plank_data::worldgen::processor_list("minecraft:trail_ruins_houses_archaeology")
                .expect("processor list");
        let value: Value = serde_json::from_str(source).unwrap();
        let list = decode_processors(&value).unwrap();
        assert!(list.iter().any(Processor::evaluates_entire_piece));
        let source = plank_data::worldgen::processor_list("minecraft:high_rampart").unwrap();
        let value: Value = serde_json::from_str(source).unwrap();
        let list = decode_processors(&value).unwrap();
        let Processor::Rule(rules) = &list[0] else {
            panic!("rule processor expected");
        };
        assert!(matches!(
            rules[1].position,
            PosRuleTest::AxisAligned { axis: 1, .. }
        ));
    }

    #[test]
    fn linear_position_test_lerps_the_chance() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let test = PosRuleTest::Linear {
            min_chance: 0.0,
            max_chance: 1.0,
            min_dist: 0,
            max_dist: 10,
        };
        let reference = BlockPos::new(0, 0, 0);
        // Distance 20: the chance is clamped to 1, so every draw passes.
        let mut random = Random::legacy(1);
        assert!(test.test(reference, BlockPos::new(10, 5, 5), reference, &mut random));
        // Distance 0: chance 0, only a zero draw passes.
        let mut expected = Random::legacy(2);
        let draw = expected.next_float();
        let mut random = Random::legacy(2);
        assert_eq!(
            test.test(reference, reference, reference, &mut random),
            draw <= 0.0
        );
    }

    #[test]
    fn append_static_merges_nested_compounds() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut target = Compound::new().with("a", Compound::new().with("x", 1));
        let other = Compound::new()
            .with("a", Compound::new().with("y", 2))
            .with("b", 3);
        merge(&mut target, &other);
        assert_eq!(target.compound("a").and_then(|a| a.int("x")), Some(1));
        assert_eq!(target.compound("a").and_then(|a| a.int("y")), Some(2));
        assert_eq!(target.int("b"), Some(3));
    }
}
