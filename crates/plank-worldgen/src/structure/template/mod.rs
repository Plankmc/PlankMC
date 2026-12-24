//! Structure templates (`StructureTemplate`, `StructurePlaceSettings`,
//! `TemplateStructurePiece`): the dense-grid templates of
//! `plank_data::worldgen::structure_template`, their palettes, block entity NBT and entities;
//! placement with mirror, rotation and pivot, the processors, waterlogging and the shape updates
//! at the template's edge; data markers and jigsaw blocks. The template features of the
//! decoration layer (fossils, the desert well, sulfur springs) place templates through this
//! module too.
//!
//! * [`palette`]: decoding the template data, typed NBT included.
//! * [`processors`]: the structure processors, rule tests and block entity modifiers.
//! * [`entities`]: template entities moved into the world.
//! * [`jigsaw_block`]: jigsaw block infos and `final_state` parsing.
//! * [`piece`]: the `TemplateStructurePiece` base the legacy template pieces share.

// The jigsaw and legacy template pieces of layer 7 build on this API; until they land, parts
// of it are only reached from tests.

pub(crate) mod entities;
pub(crate) mod jigsaw_block;
pub(crate) mod palette;
pub(crate) mod piece;
pub(crate) mod processors;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use plank_game::fluids::state::fluid_state;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::feature::blockset::block_index;
use crate::feature::level::{FeatureLevel, UPDATE_KNOWN_SHAPE, offset, step};
use crate::feature::provider::{property, with_property};
use crate::feature::{FeatureError, invalid};
use crate::random::{Random, positional_seed};

pub(crate) use crate::structure::bbox::BoundingBox;
use crate::structure::state::{mirror_state, rotate_state};
use crate::structure::types::transform_pos;
pub(crate) use crate::structure::types::{Mirror, Rotation};
pub(crate) use entities::{EntityInfo, PlacedEntity};
pub(crate) use jigsaw_block::{JigsawBlockInfo, JointType};
pub(crate) use processors::{ProcessContext, Processor, SettingsRandom, decode_processors};

/// A template block (`StructureBlockInfo`): its position (in the template, or in the world once
/// moved), state and block entity NBT.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BlockInfo {
    pub(crate) pos: BlockPos,
    pub(crate) state: u16,
    pub(crate) nbt: Option<Compound>,
}

/// A structure template: its size, one block list per palette (each in vanilla's placement
/// order: full blocks, then the others, then the blocks with NBT; each by y, x, z) and its
/// entities. A template missing from the jar is empty: no palette, zero size.
#[derive(Debug)]
pub(crate) struct Template {
    size: (i32, i32, i32),
    palettes: Vec<Vec<BlockInfo>>,
    entities: Vec<EntityInfo>,
    /// `Palette.jigsaws()`, per palette, parsed on first use.
    jigsaws: Vec<OnceLock<Vec<JigsawBlockInfo>>>,
}

/// The template `id`, decoded once. An id the data lists as missing is the empty template;
/// an id the data does not know is an error.
pub(crate) fn template(id: &str) -> Result<Arc<Template>, FeatureError> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, Arc<Template>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some(found) = cache.lock().ok().and_then(|map| map.get(id).cloned()) {
        return Ok(found);
    }
    let source = plank_data::worldgen::structure_template(id)
        .ok_or_else(|| invalid(format!("unknown structure template '{id}'")))?;
    let value: Value =
        serde_json::from_str(source).map_err(|error| invalid(format!("{id}: {error}")))?;
    let template =
        Arc::new(palette::decode(&value).map_err(|error| invalid(format!("{id}: {error}")))?);
    if let Ok(mut map) = cache.lock() {
        map.insert(id.to_owned(), Arc::clone(&template));
    }
    Ok(template)
}

/// `StructureBlockEntity.createRandom(seed)`: a zero seed draws from the current time,
/// any other seed is used as it stands.
pub(crate) fn create_random(seed: i64) -> Random {
    if seed == 0 {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            });
        Random::legacy(millis)
    } else {
        Random::legacy(seed)
    }
}

/// A template decoded from a structure file's NBT (`StructureTemplate.load`).
pub(crate) fn from_nbt(tag: &Compound) -> Template {
    palette::decode_nbt(tag)
}

impl Template {
    fn new(
        size: (i32, i32, i32),
        palettes: Vec<Vec<BlockInfo>>,
        entities: Vec<EntityInfo>,
    ) -> Self {
        let jigsaws = palettes.iter().map(|_| OnceLock::new()).collect();
        Self {
            size,
            palettes,
            entities,
            jigsaws,
        }
    }

    /// The empty template (`new StructureTemplate()`).
    fn empty() -> Self {
        Self::new((0, 0, 0), Vec::new(), Vec::new())
    }

    /// `getSize(rotation)`.
    pub(crate) fn size(&self, rotation: Rotation) -> (i32, i32, i32) {
        match rotation {
            Rotation::Clockwise90 | Rotation::Counterclockwise90 => {
                (self.size.2, self.size.1, self.size.0)
            }
            _ => self.size,
        }
    }

    /// `getSize()`.
    pub(crate) fn raw_size(&self) -> (i32, i32, i32) {
        self.size
    }

    /// The number of palettes (0 for a missing template).
    pub(crate) fn palette_count(&self) -> usize {
        self.palettes.len()
    }

    /// `settings.getRandomPalette(palettes, position)`: `None` without palettes.
    /// `settings_stream` is the settings' own stream when the placement started one
    /// ([`SettingsRandom::Seeded`]); without one a seeded choice draws from a fresh
    /// stream of that seed.
    fn choose_palette(
        &self,
        settings: &PlaceSettings,
        position: BlockPos,
        random: &mut Random,
        settings_stream: Option<&mut Random>,
    ) -> Option<usize> {
        let count = i32::try_from(self.palettes.len()).ok().filter(|&n| n > 0)?;
        let index = match settings.random {
            SettingsRandom::Placement => random.next_int_bounded(count),
            SettingsRandom::Seeded(seed) => match settings_stream {
                Some(stream) => stream.next_int_bounded(count),
                None => create_random(seed).next_int_bounded(count),
            },
            SettingsRandom::Positional => {
                Random::legacy(positional_seed(position.x, position.y, position.z))
                    .next_int_bounded(count)
            }
        };
        usize::try_from(index).ok()
    }

    /// `filterBlocks(position, settings, block)`: the blocks of `block` (a `minecraft:block`
    /// id) in the chosen palette, moved into the world and rotated, inside the settings'
    /// bounds. Draws the palette like `placeInWorld` does.
    pub(crate) fn filter_blocks(
        &self,
        position: BlockPos,
        settings: &PlaceSettings,
        block: u32,
        random: &mut Random,
    ) -> Vec<BlockInfo> {
        let Some(palette) = self.choose_palette(settings, position, random, None) else {
            return Vec::new();
        };
        self.palettes[palette]
            .iter()
            .filter(|info| block_index(info.state) == block)
            .filter_map(|info| {
                let pos = settings.world_pos(position, info.pos);
                settings
                    .bounds
                    .is_none_or(|bounds| bounds.is_inside(pos))
                    .then(|| BlockInfo {
                        pos,
                        state: rotate_state(info.state, settings.rotation),
                        nbt: info.nbt.clone(),
                    })
            })
            .collect()
    }

    /// `getJigsaws(position, rotation)`: the jigsaw blocks of the palette chosen for
    /// `position`, moved into the world and rotated.
    pub(crate) fn jigsaws(&self, position: BlockPos, rotation: Rotation) -> Vec<JigsawBlockInfo> {
        let settings = PlaceSettings {
            rotation,
            ..PlaceSettings::default()
        };
        let mut unused = Random::legacy(0);
        let Some(palette) = self.choose_palette(&settings, position, &mut unused, None) else {
            return Vec::new();
        };
        let jigsaw = known().jigsaw;
        let parsed = self.jigsaws[palette].get_or_init(|| {
            self.palettes[palette]
                .iter()
                .filter(|info| block_index(info.state) == jigsaw)
                .filter_map(JigsawBlockInfo::parse)
                .collect()
        });
        parsed
            .iter()
            .map(|info| JigsawBlockInfo {
                pos: settings.world_pos(position, info.pos),
                state: rotate_state(info.state, rotation),
                ..info.clone()
            })
            .collect()
    }

    /// `getBoundingBox(settings, position)`.
    pub(crate) fn bounding_box_for(
        &self,
        settings: &PlaceSettings,
        position: BlockPos,
    ) -> BoundingBox {
        bounding_box_with(
            self.size,
            position,
            settings.rotation,
            settings.pivot,
            settings.mirror,
        )
    }
}

/// Blocks the template code looks for.
struct Known {
    jigsaw: u32,
    structure_block: u32,
    barrier: u16,
    air: u16,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| Known {
        jigsaw: crate::feature::blockset::block_named("minecraft:jigsaw").unwrap_or(u32::MAX),
        structure_block: crate::feature::blockset::block_named("minecraft:structure_block")
            .unwrap_or(u32::MAX),
        barrier: plank_data::blocks::default_state("minecraft:barrier").unwrap_or(0),
        air: plank_data::blocks::default_state("minecraft:air").unwrap_or(0),
    })
}

/// `StructureTemplate.transform(pos, Mirror.NONE, rotation, BlockPos.ZERO)`.
const fn transform(rotation: Rotation, pos: (i32, i32, i32)) -> (i32, i32, i32) {
    transform_pos(pos, Mirror::None, rotation, (0, 0, 0))
}

/// `getZeroPositionWithTransform(zeroPos, Mirror.NONE, rotation, sizeX, sizeZ)`.
pub(crate) fn zero_position(zero: BlockPos, rotation: Rotation, size: (i32, i32, i32)) -> BlockPos {
    zero_position_with(zero, Mirror::None, rotation, size)
}

/// `getZeroPositionWithTransform(zeroPos, mirror, rotation, sizeX, sizeZ)`.
pub(crate) fn zero_position_with(
    zero: BlockPos,
    mirror: Mirror,
    rotation: Rotation,
    size: (i32, i32, i32),
) -> BlockPos {
    let (sx, sz) = (size.0 - 1, size.2 - 1);
    let mx = if mirror == Mirror::FrontBack { sx } else { 0 };
    let mz = if mirror == Mirror::LeftRight { sz } else { 0 };
    match rotation {
        Rotation::Counterclockwise90 => offset(zero, mz, 0, sx - mx),
        Rotation::Clockwise90 => offset(zero, sz - mz, 0, mx),
        Rotation::Clockwise180 => offset(zero, sx - mx, 0, sz - mz),
        Rotation::None => offset(zero, mx, 0, mz),
    }
}

/// `getBoundingBox(position, rotation, BlockPos.ZERO, Mirror.NONE)`.
pub(crate) fn bounding_box(
    template: &Template,
    rotation: Rotation,
    position: BlockPos,
) -> BoundingBox {
    let (sx, sy, sz) = template.size;
    let a = transform(rotation, (0, 0, 0));
    let b = transform(
        rotation,
        (
            sx.saturating_sub(1),
            sy.saturating_sub(1),
            sz.saturating_sub(1),
        ),
    );
    BoundingBox::new(
        a.0.saturating_add(position.x),
        a.1.saturating_add(position.y),
        a.2.saturating_add(position.z),
        b.0.saturating_add(position.x),
        b.1.saturating_add(position.y),
        b.2.saturating_add(position.z),
    )
}

/// `getBoundingBox(position, rotation, pivot, mirror, size)`: the box of the two transformed
/// corners, moved to `position`.
pub(crate) fn bounding_box_with(
    extent: (i32, i32, i32),
    placed_at: BlockPos,
    turn: Rotation,
    around: BlockPos,
    flip: Mirror,
) -> BoundingBox {
    // Mirroring and quarter turns permute the axes with signs, so the placed box is spanned
    // by the images of the near and far corners alone. Start the span at the near corner's
    // image, widen it by the far corner's, then shift the whole span to its place.
    let pivot = (around.x, around.y, around.z);
    let far_corner = (
        extent.0.saturating_sub(1),
        extent.1.saturating_sub(1),
        extent.2.saturating_sub(1),
    );
    let corner_images = [
        transform_pos((0, 0, 0), flip, turn, pivot),
        transform_pos(far_corner, flip, turn, pivot),
    ];
    let mut lowest = corner_images[0];
    let mut highest = corner_images[0];
    for corner in corner_images.into_iter().skip(1) {
        highest = (
            highest.0.max(corner.0),
            highest.1.max(corner.1),
            highest.2.max(corner.2),
        );
        lowest = (
            lowest.0.min(corner.0),
            lowest.1.min(corner.1),
            lowest.2.min(corner.2),
        );
    }
    BoundingBox::new(
        lowest.0.saturating_add(placed_at.x),
        lowest.1.saturating_add(placed_at.y),
        lowest.2.saturating_add(placed_at.z),
        highest.0.saturating_add(placed_at.x),
        highest.1.saturating_add(placed_at.y),
        highest.2.saturating_add(placed_at.z),
    )
}

// ---------------------------------------------------------------------------------------------
// Placement settings

/// `LiquidSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LiquidSettings {
    /// `ignore_waterlogging`.
    IgnoreWaterlogging,
    /// `apply_waterlogging` (the default).
    #[default]
    ApplyWaterlogging,
}

impl LiquidSettings {
    /// The codec name.
    pub(crate) fn decode(name: &str) -> Option<Self> {
        match name {
            "ignore_waterlogging" => Some(Self::IgnoreWaterlogging),
            "apply_waterlogging" => Some(Self::ApplyWaterlogging),
            _ => None,
        }
    }

    /// The codec name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::IgnoreWaterlogging => "ignore_waterlogging",
            Self::ApplyWaterlogging => "apply_waterlogging",
        }
    }
}

/// `StructurePlaceSettings`. The default matches `new StructurePlaceSettings()`: no mirror or
/// rotation, pivot at zero, entities placed, no bounds, waterlogging applied, no random
/// (positional draws), no processors, shapes updated, entities not finalized.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlaceSettings {
    pub(crate) mirror: Mirror,
    pub(crate) rotation: Rotation,
    pub(crate) pivot: BlockPos,
    pub(crate) ignore_entities: bool,
    pub(crate) bounds: Option<BoundingBox>,
    pub(crate) liquid: LiquidSettings,
    pub(crate) random: SettingsRandom,
    pub(crate) processors: Vec<Processor>,
    pub(crate) known_shape: bool,
    pub(crate) finalize_entities: bool,
}

impl PlaceSettings {
    /// `calculateRelativePosition(settings, pos).offset(position)`.
    pub(crate) fn world_pos(&self, position: BlockPos, pos: BlockPos) -> BlockPos {
        let (x, y, z) = transform_pos(
            (pos.x, pos.y, pos.z),
            self.mirror,
            self.rotation,
            (self.pivot.x, self.pivot.y, self.pivot.z),
        );
        offset(position, x, y, z)
    }

    const fn applies_waterlogging(&self) -> bool {
        matches!(self.liquid, LiquidSettings::ApplyWaterlogging)
    }
}

/// What `placeInWorld` did.
#[derive(Debug, Default)]
pub(crate) struct Placement {
    /// The return value: false when there was nothing to place.
    pub(crate) placed: bool,
    /// The entities placed (unless the settings ignore entities), for the caller to store.
    pub(crate) entities: Vec<PlacedEntity>,
}

// ---------------------------------------------------------------------------------------------
// Placement

/// `placeInWorld(level, position, referencePos, settings, random, flags)`.
#[allow(
    clippy::too_many_lines,
    reason = "mirrors the vanilla method step by step"
)]
pub(crate) fn place_in_world(
    level: &mut FeatureLevel<'_>,
    template: &Template,
    position: BlockPos,
    reference: BlockPos,
    settings: &PlaceSettings,
    random: &mut Random,
    flags: u32,
) -> Placement {
    // A seeded settings random is its own stream, seeded exactly like the placement
    // stream but advanced only by the palette choice and the processors.
    let mut settings_stream = match settings.random {
        SettingsRandom::Seeded(seed) => Some(create_random(seed)),
        SettingsRandom::Placement | SettingsRandom::Positional => None,
    };
    let Some(palette) =
        template.choose_palette(settings, position, random, settings_stream.as_mut())
    else {
        return Placement::default();
    };
    let blocks = &template.palettes[palette];
    let (sx, sy, sz) = template.size;
    let has_entities = !settings.ignore_entities && !template.entities.is_empty();
    if (blocks.is_empty() && !has_entities) || sx < 1 || sy < 1 || sz < 1 {
        return Placement::default();
    }
    let processed = process_block_infos(
        level,
        position,
        reference,
        settings,
        blocks,
        random,
        settings_stream.as_mut(),
    );
    let waterlog = settings.applies_waterlogging();
    let mut placed: Vec<BlockPos> = Vec::with_capacity(processed.len());
    let mut to_fill: Vec<BlockPos> = Vec::new();
    let mut locked: Vec<BlockPos> = Vec::new();
    let (mut min, mut max) = (
        (i32::MAX, i32::MAX, i32::MAX),
        (i32::MIN, i32::MIN, i32::MIN),
    );
    for info in processed {
        let pos = info.pos;
        if settings.bounds.is_some_and(|bounds| !bounds.is_inside(pos)) {
            continue;
        }
        let previous_fluid = waterlog.then(|| fluid_state(level.block(pos)));
        let state = rotate_state(mirror_state(info.state, settings.mirror), settings.rotation);
        if info.nbt.is_some() {
            level.set_block(pos, known().barrier, 820);
        }
        if !level.set_block(pos, state, flags) {
            continue;
        }
        min = (min.0.min(pos.x), min.1.min(pos.y), min.2.min(pos.z));
        max = (max.0.max(pos.x), max.1.max(pos.y), max.2.max(pos.z));
        placed.push(pos);
        if let Some(nbt) = info.nbt
            && let Some(entity) = level.block_entity_mut(pos)
        {
            load_block_entity(entity, nbt, random);
        }
        if let Some(previous_fluid) = previous_fluid {
            if fluid_state(state).is_source() {
                locked.push(pos);
            } else if is_liquid_container(state) {
                place_liquid(level, pos, state, previous_fluid);
                if !previous_fluid.is_source() {
                    to_fill.push(pos);
                }
            }
        }
    }
    let mut filled = true;
    while filled && !to_fill.is_empty() {
        filled = false;
        let mut index = 0;
        while index < to_fill.len() {
            let pos = to_fill[index];
            let mut fluid = fluid_state(level.block(pos));
            for direction in [
                Direction::Up,
                Direction::North,
                Direction::East,
                Direction::South,
                Direction::West,
            ] {
                if fluid.is_source() {
                    break;
                }
                let neighbor = step(pos, direction);
                let neighbor_fluid = fluid_state(level.block(neighbor));
                if neighbor_fluid.is_source() && !locked.contains(&neighbor) {
                    fluid = neighbor_fluid;
                }
            }
            if fluid.is_source() {
                let state = level.block(pos);
                if is_liquid_container(state) {
                    place_liquid(level, pos, state, fluid);
                    filled = true;
                    to_fill.remove(index);
                    continue;
                }
            }
            index += 1;
        }
    }
    if min.0 <= max.0 && !settings.known_shape {
        update_shape_at_edge(level, flags, &placed, min, max);
        for &pos in &placed {
            let state = level.block(pos);
            let new_state = update_from_neighbour_shapes(level, state, pos);
            if state != new_state {
                level.set_block(pos, new_state, (flags & !1) | UPDATE_KNOWN_SHAPE);
            }
        }
    }
    let entities = if settings.ignore_entities {
        Vec::new()
    } else {
        entities::place_entities(
            &template.entities,
            entities::EntityPlacement {
                position,
                mirror: settings.mirror,
                rotation: settings.rotation,
                pivot: settings.pivot,
                bounds: settings.bounds,
                finalize_spawn: settings.finalize_entities,
            },
        )
    };
    // `addFreshEntityWithPassengers`: the entities go into their chunks right away, after the
    // blocks and before any data marker of the piece is handled.
    crate::structure::spawn::spawn_template_entities(level, &entities, random);
    Placement {
        placed: true,
        entities,
    }
}

/// `processBlockInfos`: moves each template block into the world and runs the processors,
/// then each processor's `finalizeProcessing`. Blocks outside the settings' bounds are skipped
/// unless a processor evaluates the whole piece.
pub(crate) fn process_block_infos(
    level: &FeatureLevel<'_>,
    position: BlockPos,
    reference: BlockPos,
    settings: &PlaceSettings,
    blocks: &[BlockInfo],
    random: &mut Random,
    settings_stream: Option<&mut Random>,
) -> Vec<BlockInfo> {
    let whole_piece = settings
        .processors
        .iter()
        .any(Processor::evaluates_entire_piece);
    let mut context = ProcessContext {
        level,
        position,
        reference,
        settings_random: settings.random,
        settings_stream,
        random,
    };
    let mut processed = Vec::with_capacity(blocks.len());
    let mut original = Vec::with_capacity(if whole_piece { blocks.len() } else { 0 });
    'blocks: for block in blocks {
        let pos = settings.world_pos(position, block.pos);
        if !whole_piece && settings.bounds.is_some_and(|bounds| !bounds.is_inside(pos)) {
            continue;
        }
        let mut info = BlockInfo {
            pos,
            state: block.state,
            nbt: block.nbt.clone(),
        };
        for processor in &settings.processors {
            match processor.process(&mut context, block.pos, info) {
                Some(next) => info = next,
                None => continue 'blocks,
            }
        }
        processed.push(info);
        if whole_piece {
            original.push(block.pos);
        }
    }
    for processor in &settings.processors {
        processor.finalize(&mut context, &original, &mut processed);
    }
    processed
}

/// Block entity types that are `RandomizableContainer`s.
const RANDOMIZABLE: [&str; 9] = [
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:barrel",
    "minecraft:crafter",
    "minecraft:decorated_pot",
    "minecraft:dispenser",
    "minecraft:dropper",
    "minecraft:hopper",
    "minecraft:shulker_box",
];

/// Loads template NBT into a placed block entity (`loadWithComponents`), after drawing the
/// `LootTableSeed` of a randomizable container from the placement random, and saves the
/// entity's own state: the type's `loadAdditional` defaults plus its `saveAdditional` keys and
/// types, with the template's `components` (empty when absent).
fn load_block_entity(
    entity: &mut plank_world::BlockEntity,
    mut nbt: Compound,
    random: &mut Random,
) {
    let randomizable = entity
        .nbt
        .string("id")
        .is_some_and(|id| RANDOMIZABLE.contains(&id));
    if randomizable {
        nbt.insert("LootTableSeed", random.next_long());
    }
    let pos = BlockPos::new(
        entity.nbt.int("x").unwrap_or_default(),
        entity.nbt.int("y").unwrap_or_default(),
        entity.nbt.int("z").unwrap_or_default(),
    );
    entity.nbt = plank_game::block_entity::template::saved_template_entity(entity.kind, &nbt, pos);
}

/// The data markers among `blocks` (structure blocks whose NBT `mode` is `DATA`): each
/// marker's `metadata` and position.
pub(crate) fn data_markers(blocks: &[BlockInfo]) -> Vec<(String, BlockPos)> {
    blocks
        .iter()
        .filter(|info| block_index(info.state) == known().structure_block)
        .filter_map(|info| {
            let nbt = info.nbt.as_ref()?;
            nbt.string("mode")
                .is_some_and(|mode| mode.eq_ignore_ascii_case("data"))
                .then(|| {
                    (
                        nbt.string("metadata").unwrap_or_default().to_owned(),
                        info.pos,
                    )
                })
        })
        .collect()
}

/// The `minecraft:block` id of structure blocks (`Blocks.STRUCTURE_BLOCK`).
pub(crate) fn structure_block_id() -> u32 {
    known().structure_block
}

/// The `minecraft:block` id of jigsaw blocks (`Blocks.JIGSAW`).
pub(crate) fn jigsaw_block_id() -> u32 {
    known().jigsaw
}

/// The air state.
pub(crate) fn air() -> u16 {
    known().air
}

/// Whether the block of `state` is a `LiquidBlockContainer` that can take water (the
/// waterloggable blocks).
fn is_liquid_container(state: u16) -> bool {
    property(state, "waterlogged").is_some()
}

/// `SimpleWaterloggedBlock.placeLiquid`: a dry block in a water source becomes waterlogged and
/// schedules its water tick. 26.4 has one water fluid, so the state (a full, non-falling
/// amount), not the id, tells a source from flowing water. A double slab never takes water
/// (`SlabBlock.placeLiquid` refuses it), and a lit candle or campfire is put out.
fn place_liquid(
    level: &mut FeatureLevel<'_>,
    pos: BlockPos,
    state: u16,
    fluid: plank_game::fluids::state::FluidState,
) {
    let double_slab = property(state, "type") == Some("double")
        && plank_data::blocks::block_of_state(state)
            .is_some_and(|block| block.name.ends_with("_slab"));
    if property(state, "waterlogged") == Some("false")
        && !double_slab
        && fluid.is_source()
        && fluid.is_same(plank_game::fluids::WATER)
    {
        let mut state = with_property(state, "waterlogged", "true");
        if property(state, "lit") == Some("true") {
            state = with_property(state, "lit", "false");
        }
        level.set_block(pos, state, 3);
        level.schedule_fluid_tick(pos, plank_game::fluids::WATER, WATER_DELAY);
    }
}

const WATER_DELAY: i32 = 5;
const LAVA_DELAY: i32 = 30;
const FALL_DELAY: i32 = 2;

/// `updateShapeAtEdge`: every face between a placed block and a position outside the placed
/// set updates both blocks' shapes (faces walked as `DiscreteVoxelShape.forAllFaces`).
fn update_shape_at_edge(
    level: &mut FeatureLevel<'_>,
    flags: u32,
    placed: &[BlockPos],
    min: (i32, i32, i32),
    max: (i32, i32, i32),
) {
    let size = (max.0 - min.0 + 1, max.1 - min.1 + 1, max.2 - min.2 + 1);
    let index = |x: i32, y: i32, z: i32| -> usize {
        usize::try_from((x * size.1 + y) * size.2 + z).unwrap_or(0)
    };
    let mut full = vec![false; usize::try_from(size.0 * size.1 * size.2).unwrap_or(0)];
    for pos in placed {
        full[index(pos.x - min.0, pos.y - min.1, pos.z - min.2)] = true;
    }
    let is_full = |x: i32, y: i32, z: i32| full[index(x, y, z)];
    let mut faces: Vec<(Direction, i32, i32, i32)> = Vec::new();
    // Along z (a = x, b = y), then along y (a = z, b = x), then along x (a = y, b = z).
    for a in 0..size.0 {
        for b in 0..size.1 {
            walk_line(
                size.2,
                |c| is_full(a, b, c),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::South
                        } else {
                            Direction::North
                        },
                        a,
                        b,
                        c,
                    ));
                },
            );
        }
    }
    for a in 0..size.2 {
        for b in 0..size.0 {
            walk_line(
                size.1,
                |c| is_full(b, c, a),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::Up
                        } else {
                            Direction::Down
                        },
                        b,
                        c,
                        a,
                    ));
                },
            );
        }
    }
    for a in 0..size.1 {
        for b in 0..size.2 {
            walk_line(
                size.0,
                |c| is_full(c, a, b),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::East
                        } else {
                            Direction::West
                        },
                        c,
                        a,
                        b,
                    ));
                },
            );
        }
    }
    let edge_flags = flags & !1;
    for (direction, x, y, z) in faces {
        let pos = BlockPos::new(min.0 + x, min.1 + y, min.2 + z);
        let neighbor = step(pos, direction);
        let state = level.block(pos);
        let neighbor_state = level.block(neighbor);
        let new_state = update_shape(level, state, pos, direction, neighbor, neighbor_state);
        if state != new_state {
            level.set_block(pos, new_state, edge_flags);
        }
        let new_neighbor = update_shape(
            level,
            neighbor_state,
            neighbor,
            direction.opposite(),
            pos,
            new_state,
        );
        if neighbor_state != new_neighbor {
            level.set_block(neighbor, new_neighbor, edge_flags);
        }
    }
}

/// One line of `forAllAxisFaces`: a negative face where a run of full cells starts, a positive
/// face where it ends.
fn walk_line(length: i32, full: impl Fn(i32) -> bool, mut face: impl FnMut(i32, bool)) {
    let mut last = false;
    for c in 0..=length {
        let current = c != length && full(c);
        if !last && current {
            face(c, false);
        }
        if last && !current {
            face(c - 1, true);
        }
        last = current;
    }
}

/// `Block.updateFromNeighbourShapes`: the state after a shape update from each neighbour, in
/// `UPDATE_SHAPE_ORDER`.
fn update_from_neighbour_shapes(level: &mut FeatureLevel<'_>, state: u16, pos: BlockPos) -> u16 {
    let mut state = state;
    for direction in plank_game::world::UPDATE_SHAPE_ORDER {
        let neighbor = step(pos, direction);
        let neighbor_state = level.block(neighbor);
        state = update_shape(level, state, pos, direction, neighbor, neighbor_state);
    }
    state
}

/// `BlockState.updateShape` during world generation: the ticks the blocks around templates
/// schedule (liquids, waterlogged blocks, falling and brushable blocks) go to the proto chunk;
/// the new state comes from the game's block families.
fn update_shape(
    level: &mut FeatureLevel<'_>,
    state: u16,
    pos: BlockPos,
    direction: Direction,
    neighbor_pos: BlockPos,
    neighbor_state: u16,
) -> u16 {
    let name = plank_data::blocks::block_of_state(state).map_or("", |block| block.name);
    match name {
        "minecraft:water" | "minecraft:lava" => {
            let fluid = fluid_state(state);
            if fluid.is_source() || fluid_state(neighbor_state).is_source() {
                let delay = if fluid.is_lava() {
                    LAVA_DELAY
                } else {
                    WATER_DELAY
                };
                level.schedule_fluid_tick(pos, fluid.fluid, delay);
            }
        }
        "minecraft:sand"
        | "minecraft:red_sand"
        | "minecraft:gravel"
        | "minecraft:suspicious_sand"
        | "minecraft:suspicious_gravel" => {
            level.schedule_block_tick(pos, block_index(state), FALL_DELAY);
        }
        _ => {}
    }
    if property(state, "waterlogged") == Some("true") {
        level.schedule_fluid_tick(pos, plank_game::fluids::WATER, WATER_DELAY);
    }
    let update = plank_game::blocks::ShapeUpdate {
        pos,
        state,
        direction,
        neighbor_pos,
        neighbor_state,
    };
    // The behaviours' own ticks (seagrass and kelp water, plant checks, ...) go to the proto
    // chunks, as the region's tick access does.
    level.capturing_ticks(|level| plank_game::blocks::families::update_shape(level, &update))
}

#[cfg(test)]
mod tests {
    use rustc_hash::FxHashMap;

    use plank_data::dimension::dimension_type;
    use plank_nbt::Tag;
    use plank_types::ChunkPos;
    use plank_world::Chunk;

    use super::*;
    use crate::feature::level::ProtoChunk;

    fn chunks() -> FxHashMap<ChunkPos, ProtoChunk> {
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let mut map = FxHashMap::default();
        for x in -1..=1 {
            for z in -1..=1 {
                let pos = ChunkPos::new(x, z);
                map.insert(
                    pos,
                    ProtoChunk::new(Chunk::empty(pos, dimension, crate::plains_biome_id())),
                );
            }
        }
        map
    }

    fn decode(json: &str) -> Template {
        palette::decode(&serde_json::from_str(json).unwrap()).unwrap()
    }

    fn state(name: &str) -> u16 {
        jigsaw_block::parse_state(name).unwrap()
    }

    #[test]
    fn missing_templates_are_empty_and_place_nothing() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let template = decode(r#"{"missing":true}"#);
        assert_eq!(template.raw_size(), (0, 0, 0));
        assert_eq!(template.palette_count(), 0);
        let mut map = chunks();
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
        let mut random = Random::legacy(5);
        let placement = place_in_world(
            &mut level,
            &template,
            BlockPos::new(0, 64, 0),
            BlockPos::new(0, 64, 0),
            &PlaceSettings::default(),
            &mut random,
            2,
        );
        assert!(!placement.placed);
        assert!(
            template
                .jigsaws(BlockPos::new(0, 0, 0), Rotation::None)
                .is_empty()
        );
        // An empty template's box spans its two corners, (0, 0, 0) and (-1, -1, -1).
        let bbox = template.bounding_box_for(&PlaceSettings::default(), BlockPos::new(5, 5, 5));
        assert_eq!(bbox, BoundingBox::new(4, 4, 4, 5, 5, 5));
    }

    #[test]
    fn the_missing_ancient_city_wall_is_empty() {
        plank_mojang::testing::install_templates().expect("official server jar");
        plank_mojang::testing::install_templates().expect("official server jar");
        let wall =
            template("minecraft:ancient_city/walls/intact_horizontal_wall_stairs_5").unwrap();
        assert_eq!(wall.palette_count(), 0);
        let shipwreck = template("minecraft:shipwreck/rightsideup_full").unwrap();
        assert!(shipwreck.palette_count() > 1);
    }

    /// Size metadata from an imported template file goes into bounds arithmetic: an
    /// extreme size must not overflow it.
    #[test]
    fn bounding_box_tolerates_extreme_file_sizes() {
        let ints = |values: [i32; 3]| Tag::List(values.iter().map(|v| Tag::Int(*v)).collect());
        let tag = Compound::new()
            .with("size", ints([i32::MIN, 1, i32::MAX]))
            .with("palette", Tag::List(Vec::new()))
            .with("blocks", Tag::List(Vec::new()))
            .with("entities", Tag::List(Vec::new()))
            .with("DataVersion", 5023);
        let template = from_nbt(&tag);
        let bbox = template.bounding_box_for(&PlaceSettings::default(), BlockPos::new(5, 5, 5));
        assert!(bbox.min_x <= bbox.max_x);
    }

    #[test]
    fn create_random_seeds_zero_from_the_current_time() {
        // `createRandom(0)` draws from the current time, not from a literal zero seed:
        // its first long is not the zero stream's.
        let mut zero = Random::legacy(0);
        let mut timed = create_random(0);
        assert_ne!(timed.next_long(), zero.next_long());
        // A nonzero seed is used as it stands.
        let mut seeded = create_random(7);
        let mut expected = Random::legacy(7);
        assert_eq!(seeded.next_long(), expected.next_long());
    }

    #[test]
    fn palettes_are_drawn_from_the_settings_random() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let template = decode(
            r#"{"size":[1,1,1],"palettes":[["minecraft:stone"],["minecraft:dirt"]],"grid":"!"}"#,
        );
        let names = ["minecraft:stone", "minecraft:dirt"];
        let position = BlockPos::new(3, 70, 4);
        for seed in 0..8 {
            let mut map = chunks();
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
            let settings = PlaceSettings {
                random: SettingsRandom::Placement,
                ..PlaceSettings::default()
            };
            let mut random = Random::legacy(seed);
            let expected = Random::legacy(seed).next_int_bounded(2);
            let placement = place_in_world(
                &mut level,
                &template,
                position,
                position,
                &settings,
                &mut random,
                2,
            );
            assert!(placement.placed);
            assert_eq!(
                level.block(position),
                state(names[usize::try_from(expected).unwrap()])
            );
        }
        // Without a settings random the palette follows the position.
        let positional = Random::legacy(positional_seed(3, 70, 4)).next_int_bounded(2);
        let chosen = state(names[usize::try_from(positional).unwrap()]);
        let mut unused = Random::legacy(0);
        let blocks = template.filter_blocks(
            position,
            &PlaceSettings::default(),
            block_index(chosen),
            &mut unused,
        );
        assert_eq!(blocks.len(), 1);
    }

    #[test]
    fn containers_get_a_loot_seed_and_entities_move() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let template = decode(
            r#"{"size":[2,1,1],"palettes":[[{"id":"minecraft:chest","properties":{"facing":"north"}}]],
                "grid":"! ","block_entities":[[0,0,0,{"id":"minecraft:chest","LootTable":"minecraft:chests/igloo_chest","Items":[]}]],
                "entities":[{"pos":[1.5,0.0,0.5],"block_pos":[1,0,0],"nbt":{"id":"minecraft:pig","Rotation":[{"@f":0.0},{"@f":0.0}],"UUID":{"@I":[1,2,3,4]}}}]}"#,
        );
        let mut map = chunks();
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
        let position = BlockPos::new(4, 70, 4);
        let settings = PlaceSettings {
            rotation: Rotation::Clockwise90,
            finalize_entities: true,
            ..PlaceSettings::default()
        };
        let mut random = Random::legacy(9);
        let seed = Random::legacy(9).next_long();
        let placement = place_in_world(
            &mut level,
            &template,
            position,
            position,
            &settings,
            &mut random,
            2,
        );
        assert!(placement.placed);
        let chest = level.block(position);
        assert_eq!(property(chest, "facing"), Some("east"));
        let entity = level.block_entity_mut(position).unwrap();
        assert_eq!(
            entity.nbt.string("LootTable"),
            Some("minecraft:chests/igloo_chest")
        );
        assert_eq!(entity.nbt.long("LootTableSeed"), Some(seed));
        assert!(!entity.nbt.contains_key("Items"));
        assert_eq!(entity.nbt.int("x"), Some(4));
        let [pig] = placement.entities.as_slice() else {
            panic!("one entity expected");
        };
        assert!(pig.finalize_spawn);
        assert!(!pig.nbt.contains_key("UUID"));
        assert_eq!(
            pig.nbt.list("Pos"),
            Some(&[Tag::Double(4.5), Tag::Double(70.0), Tag::Double(5.5)][..])
        );
    }

    #[test]
    fn liquid_settings_decide_waterlogging() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let template = decode(
            r#"{"size":[1,1,1],"palettes":[[{"id":"minecraft:oak_stairs","properties":{"waterlogged":"false"}}]],"grid":"!"}"#,
        );
        let water = state("minecraft:water");
        for (liquid, expected) in [
            (LiquidSettings::ApplyWaterlogging, "true"),
            (LiquidSettings::IgnoreWaterlogging, "false"),
        ] {
            let mut map = chunks();
            let fallback = |_: i32, _: i32, _: i32| 0;
            let mut level = FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
            let position = BlockPos::new(2, 60, 2);
            level.set_block(position, water, 2);
            let settings = PlaceSettings {
                liquid,
                known_shape: true,
                ..PlaceSettings::default()
            };
            let mut random = Random::legacy(1);
            place_in_world(
                &mut level,
                &template,
                position,
                position,
                &settings,
                &mut random,
                2,
            );
            assert_eq!(
                property(level.block(position), "waterlogged"),
                Some(expected)
            );
        }
    }

    #[test]
    fn a_double_slab_takes_no_water_and_a_lit_candle_goes_out() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let water = state("minecraft:water");
        for version in [
            plank_data::GameVersion::V26_3,
            plank_data::GameVersion::V26_4,
        ] {
            plank_data::game_data::with_version(version, || {
                for (block, expected) in [
                    (
                        r#"{"id":"minecraft:oak_slab","properties":{"type":"double","waterlogged":"false"}}"#,
                        ("false", None),
                    ),
                    (
                        r#"{"id":"minecraft:candle","properties":{"candles":"1","lit":"true","waterlogged":"false"}}"#,
                        ("true", Some("false")),
                    ),
                ] {
                    let template = decode(&format!(
                        r#"{{"size":[1,1,1],"palettes":[[{block}]],"grid":"!"}}"#
                    ));
                    let mut map = chunks();
                    let fallback = |_: i32, _: i32, _: i32| 0;
                    let mut level =
                        FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
                    let position = BlockPos::new(2, 60, 2);
                    level.set_block(position, water, 2);
                    let settings = PlaceSettings {
                        known_shape: true,
                        ..PlaceSettings::default()
                    };
                    let mut random = Random::legacy(1);
                    place_in_world(
                        &mut level,
                        &template,
                        position,
                        position,
                        &settings,
                        &mut random,
                        2,
                    );
                    let placed = level.block(position);
                    assert_eq!(
                        property(placed, "waterlogged"),
                        Some(expected.0),
                        "{version}: {block}"
                    );
                    if let Some(lit) = expected.1 {
                        assert_eq!(property(placed, "lit"), Some(lit), "{version}: {block}");
                    }
                }
            });
        }
    }

    #[test]
    fn mirror_and_pivot_move_blocks_and_boxes() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = PlaceSettings {
            mirror: Mirror::LeftRight,
            rotation: Rotation::Clockwise90,
            pivot: BlockPos::new(1, 0, 1),
            ..PlaceSettings::default()
        };
        // Mirrored to (2, 0, -3), then rotated around (1, 0, 1): (1 + 1 + 3, 0, 1 - 1 + 2).
        assert_eq!(
            settings.world_pos(BlockPos::new(10, 0, 10), BlockPos::new(2, 0, 3)),
            BlockPos::new(15, 0, 12)
        );
        let bbox = bounding_box_with(
            (3, 2, 4),
            BlockPos::new(0, 0, 0),
            Rotation::None,
            BlockPos::new(0, 0, 0),
            Mirror::FrontBack,
        );
        assert_eq!(bbox, BoundingBox::new(-2, 0, 0, 0, 1, 3));
        assert_eq!(
            zero_position_with(
                BlockPos::new(0, 0, 0),
                Mirror::FrontBack,
                Rotation::None,
                (3, 2, 4)
            ),
            BlockPos::new(2, 0, 0)
        );
    }

    /// The two-corner box under every turn and mirror, about a pivot, moved to its place:
    /// each expected box spans the transformed origin and far corners of a 3x2x4 template.
    #[test]
    fn bounding_boxes_span_the_transformed_corners() {
        let at = BlockPos::new(10, 20, 30);
        let zero = BlockPos::new(0, 0, 0);
        for (rotation, mirror, pivot, place, expected) in [
            (
                Rotation::None,
                Mirror::None,
                zero,
                at,
                BoundingBox::new(10, 20, 30, 12, 21, 33),
            ),
            (
                Rotation::None,
                Mirror::LeftRight,
                zero,
                zero,
                BoundingBox::new(0, 0, -3, 2, 1, 0),
            ),
            (
                Rotation::Clockwise90,
                Mirror::None,
                zero,
                zero,
                BoundingBox::new(-3, 0, 0, 0, 1, 2),
            ),
            (
                Rotation::Clockwise180,
                Mirror::None,
                BlockPos::new(5, 0, 7),
                BlockPos::new(1, 2, 3),
                BoundingBox::new(9, 2, 14, 11, 3, 17),
            ),
            (
                Rotation::Counterclockwise90,
                Mirror::LeftRight,
                BlockPos::new(2, 0, 3),
                zero,
                BoundingBox::new(-4, 0, 3, -1, 1, 5),
            ),
        ] {
            assert_eq!(
                bounding_box_with((3, 2, 4), place, rotation, pivot, mirror),
                expected,
                "{rotation:?} {mirror:?} about {pivot:?} at {place:?}"
            );
        }
    }

    #[test]
    fn data_markers_and_jigsaws_are_found() {
        plank_mojang::testing::install_templates().expect("official server jar");
        plank_mojang::testing::install_templates().expect("official server jar");
        let igloo = template("minecraft:igloo/bottom").unwrap();
        let mut random = Random::legacy(0);
        let markers = igloo.filter_blocks(
            BlockPos::new(0, 0, 0),
            &PlaceSettings::default(),
            structure_block_id(),
            &mut random,
        );
        let found = data_markers(&markers);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "chest");
        let village = template("minecraft:village/plains/town_centers/plains_fountain_01").unwrap();
        let jigsaws = village.jigsaws(BlockPos::new(100, 64, 100), Rotation::Clockwise180);
        assert!(!jigsaws.is_empty());
        assert!(
            jigsaws
                .iter()
                .all(|jigsaw| jigsaw.pool.starts_with("minecraft:"))
        );
    }

    fn check_template_block_entities(version: plank_data::GameVersion, fixture: &str) {
        plank_mojang::testing::install_templates().expect("official server jar");
        let expected: BTreeMap<String, (usize, u64)> = fixture
            .lines()
            .filter_map(|line| {
                let parts: Vec<&str> = line.split_whitespace().collect();
                (parts.len() == 4 && parts[0] == "K").then(|| {
                    (
                        parts[1].to_owned(),
                        (parts[2].parse().unwrap(), parts[3].parse().unwrap()),
                    )
                })
            })
            .collect();
        let mut ids: Vec<&str> = plank_data::worldgen::structure_template_ids().collect();
        ids.sort_unstable();
        let mut by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in ids {
            let decoded = template(id).unwrap();
            let Some(palette) = decoded.palettes.first() else {
                continue;
            };
            for block in palette {
                let Some(nbt) = &block.nbt else {
                    continue;
                };
                let kind_name = nbt.string("id").expect("template block entity id");
                let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
                    .and_then(|registry| registry.id_of(kind_name))
                    .expect("a block entity type");
                let mut saved =
                    plank_game::block_entity::template::saved_template_entity(kind, nbt, block.pos);
                saved.remove("x");
                saved.remove("y");
                saved.remove("z");
                let text = format!(
                    "{id} {} {} {} {}",
                    block.pos.x,
                    block.pos.y,
                    block.pos.z,
                    crate::structure::nbt::canonical_snbt(&Tag::Compound(saved))
                );
                by_kind.entry(kind_name.to_owned()).or_default().push(text);
            }
        }
        let actual: BTreeMap<String, (usize, u64)> = by_kind
            .into_iter()
            .map(|(kind, mut lines)| {
                lines.sort_unstable();
                (
                    kind,
                    (
                        lines.len(),
                        crate::structure::nbt::fnv1a_64(lines.join("\n").as_bytes()),
                    ),
                )
            })
            .collect();
        assert_eq!(
            actual,
            expected,
            "{} template block entity kinds differ from the official probe",
            version.family()
        );
    }

    #[test]
    fn template_block_entities_match_the_26_3_probe() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            check_template_block_entities(
                plank_data::GameVersion::V26_3,
                include_str!(
                    "../../../../../tests/fixtures/26.3/worldgen/template_block_entities.txt"
                ),
            );
        });
    }

    #[test]
    fn template_block_entities_match_the_26_4_probe() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            check_template_block_entities(
                plank_data::GameVersion::V26_4,
                include_str!(
                    "../../../../../tests/fixtures/26.4/worldgen/template_block_entities.txt"
                ),
            );
        });
    }
    /// The placed block entity is loaded through its own type and saved in that state:
    /// defaults appear and owned keys survive (the old raw copy left the template form).
    #[test]
    fn placed_block_entities_are_loaded_and_saved_by_their_type() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let template = decode(
            r#"{"size":[3,1,1],"palettes":[[{"id":"minecraft:beehive"},{"id":"minecraft:crafter"},{"id":"minecraft:command_block"}]],"grid":"!#$",
                "block_entities":[
                    [0,0,0,{"id":"minecraft:beehive"}],
                    [1,0,0,{"id":"minecraft:crafter","crafting_ticks_remaining":5,"disabled_slots":{"@I":[2]},"triggered":1}],
                    [2,0,0,{"id":"minecraft:command_block","Command":"say hi","SuccessCount":2}]]}"#,
        );
        let mut map = chunks();
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut map, ChunkPos::new(0, 0), 1, 63, &fallback);
        let position = BlockPos::new(4, 70, 4);
        let settings = PlaceSettings {
            known_shape: true,
            ..PlaceSettings::default()
        };
        let mut random = Random::legacy(0);
        let placement = place_in_world(
            &mut level,
            &template,
            position,
            position,
            &settings,
            &mut random,
            2,
        );
        assert!(placement.placed);

        let beehive = level.block_entity_mut(position).unwrap();
        assert_eq!(beehive.nbt.string("id"), Some("minecraft:beehive"));
        assert_eq!(beehive.nbt.list("bees").map(<[Tag]>::len), Some(0));
        assert!(!beehive.nbt.contains_key("flower_pos"));
        assert_eq!(beehive.nbt.int("x"), Some(4));

        let crafter = level.block_entity_mut(BlockPos::new(5, 70, 4)).unwrap();
        assert_eq!(crafter.nbt.string("id"), Some("minecraft:crafter"));
        assert_eq!(crafter.nbt.int("crafting_ticks_remaining"), Some(5));
        assert_eq!(crafter.nbt.int_array("disabled_slots"), Some(&[2][..]));
        assert_eq!(crafter.nbt.int("triggered"), Some(1));
        assert!(crafter.nbt.contains_key("Items"));

        let command = level.block_entity_mut(BlockPos::new(6, 70, 4)).unwrap();
        assert_eq!(command.nbt.string("id"), Some("minecraft:command_block"));
        assert_eq!(command.nbt.string("Command"), Some("say hi"));
        assert_eq!(command.nbt.int("SuccessCount"), Some(2));
        assert_eq!(command.nbt.boolean("TrackOutput"), Some(true));
        assert_eq!(command.nbt.boolean("powered"), Some(false));
        assert_eq!(command.nbt.boolean("conditionMet"), Some(false));
        assert_eq!(command.nbt.boolean("auto"), Some(false));
        assert!(!command.nbt.contains_key("LastExecution"));
    }
}
