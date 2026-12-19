//! Ruined portals (`RuinedPortalStructure`, `RuinedPortalPiece`), in the overworld setups and
//! the nether's.
//!
//! The start draws a setup by weight, whether it keeps an air pocket, a template (one of the
//! three giant portals 5% of the time, otherwise one of ten), a rotation and a mirror. The
//! portal's height follows the setup's vertical placement (on the land surface or the ocean
//! floor, partly buried, inside a mountain, underground, or at a random height in the
//! nether), then sinks until three of the box's four bottom corners stand on solid ground in
//! the base noise. A portal is cold (no magma) when its setup allows it and its biome is cold
//! enough to snow there.
//!
//! The piece is placed once, from the chunk holding its centre, and may write the whole box
//! (beyond that chunk). Gold blocks go missing, lava turns into magma or netherrack, blocks
//! age with the setup's mossiness, features' protected blocks stay, and nether portals turn
//! their stone and cobblestone into blackstone. Netherrack (or magma) then spreads over the
//! ground around the portal, with columns dripping below, and jungle and swamp portals get
//! vines and leaves.

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use plank_data::shapes::Face;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::blockset::{BlockSet, block_index, block_named};
use crate::feature::level::{FeatureLevel, UPDATE_ALL, offset, step};
use crate::feature::provider::with_property;
use crate::random::Random;
use crate::structure::bbox::BoundingBox;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::processors::{ProcessorRule, RuleTest};
use crate::structure::template::{PlaceSettings, Processor, Template, bounding_box_with, template};
use crate::structure::types::{
    GenerationContext, GenerationStub, Mirror, PiecesBuilder, Rotation, random_horizontal,
    structure_error,
};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

/// The piece id (`RUPO`).
pub const RUINED_PORTAL_PIECE: &str = "minecraft:rupo";

const PORTALS: [&str; 10] = [
    "minecraft:ruined_portal/portal_1",
    "minecraft:ruined_portal/portal_2",
    "minecraft:ruined_portal/portal_3",
    "minecraft:ruined_portal/portal_4",
    "minecraft:ruined_portal/portal_5",
    "minecraft:ruined_portal/portal_6",
    "minecraft:ruined_portal/portal_7",
    "minecraft:ruined_portal/portal_8",
    "minecraft:ruined_portal/portal_9",
    "minecraft:ruined_portal/portal_10",
];
const GIANT_PORTALS: [&str; 3] = [
    "minecraft:ruined_portal/giant_portal_1",
    "minecraft:ruined_portal/giant_portal_2",
    "minecraft:ruined_portal/giant_portal_3",
];

/// Netherrack spread probability by (adjusted) distance from the centre.
const NETHERRACK_BY_DISTANCE: [f32; 14] = [
    1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.9, 0.9, 0.8, 0.7, 0.6, 0.4, 0.2,
];

/// `RuinedPortalPiece.VerticalPlacement`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalPlacement {
    /// `on_land_surface`.
    OnLandSurface,
    /// `partly_buried`.
    PartlyBuried,
    /// `on_ocean_floor`.
    OnOceanFloor,
    /// `in_mountain`.
    InMountain,
    /// `underground`.
    Underground,
    /// `in_nether`.
    InNether,
}

impl VerticalPlacement {
    /// The codec name.
    pub fn decode(name: &str) -> Option<Self> {
        Some(match name {
            "on_land_surface" => Self::OnLandSurface,
            "partly_buried" => Self::PartlyBuried,
            "on_ocean_floor" => Self::OnOceanFloor,
            "in_mountain" => Self::InMountain,
            "underground" => Self::Underground,
            "in_nether" => Self::InNether,
            _ => return None,
        })
    }

    /// The codec name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::OnLandSurface => "on_land_surface",
            Self::PartlyBuried => "partly_buried",
            Self::OnOceanFloor => "on_ocean_floor",
            Self::InMountain => "in_mountain",
            Self::Underground => "underground",
            Self::InNether => "in_nether",
        }
    }

    /// `getHeightMapType`.
    const fn heightmap(self) -> HeightmapKind {
        match self {
            Self::OnOceanFloor => HeightmapKind::OceanFloorWg,
            _ => HeightmapKind::WorldSurfaceWg,
        }
    }
}

/// `RuinedPortalStructure.Setup`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "the codec's fields")]
struct Setup {
    placement: VerticalPlacement,
    air_pocket_probability: f32,
    mossiness: f32,
    overgrown: bool,
    vines: bool,
    can_be_cold: bool,
    replace_with_blackstone: bool,
    weight: f32,
}

impl Setup {
    #[allow(clippy::cast_possible_truncation, reason = "the codec reads floats")]
    fn decode(value: &Value) -> Result<Self, StructureError> {
        let float = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_f64)
                .map(|v| v as f32)
                .ok_or_else(|| structure_error(format!("ruined portal setup without {name}")))
        };
        let boolean = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_bool)
                .ok_or_else(|| structure_error(format!("ruined portal setup without {name}")))
        };
        Ok(Self {
            placement: value
                .get("placement")
                .and_then(Value::as_str)
                .and_then(VerticalPlacement::decode)
                .ok_or_else(|| structure_error("ruined portal setup without a valid placement"))?,
            air_pocket_probability: float("air_pocket_probability")?,
            mossiness: float("mossiness")?,
            overgrown: boolean("overgrown")?,
            vines: boolean("vines")?,
            can_be_cold: boolean("can_be_cold")?,
            replace_with_blackstone: boolean("replace_with_blackstone")?,
            weight: float("weight")?,
        })
    }
}

/// `RuinedPortalPiece.Properties`.
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "the codec's fields")]
pub struct Properties {
    /// `cold`: no magma, lava becomes netherrack.
    pub cold: bool,
    /// `mossiness` of the block age processor.
    pub mossiness: f32,
    /// `air_pocket`: the template's air is placed too.
    pub air_pocket: bool,
    /// `overgrown`: leaves on netherrack.
    pub overgrown: bool,
    /// `vines`.
    pub vines: bool,
    /// `replace_with_blackstone` (nether portals only).
    pub replace_with_blackstone: bool,
}

/// The generator of a structure of type `kind` (ruined portal), configured by `setups`.
pub(crate) fn generator(
    kind: StructureType,
    config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    if kind != StructureType::RuinedPortal {
        return Ok(None);
    }
    let setups = config
        .get("setups")
        .and_then(Value::as_array)
        .ok_or_else(|| structure_error("ruined portal without setups"))?
        .iter()
        .map(Setup::decode)
        .collect::<Result<Vec<_>, _>>()?;
    if setups.is_empty() {
        return Err(structure_error("ruined portal without setups"));
    }
    Ok(Some(Arc::new(RuinedPortalGenerator { setups })))
}

/// `RuinedPortalStructure`.
#[derive(Debug)]
struct RuinedPortalGenerator {
    setups: Vec<Setup>,
}

/// `sample(random, limit)`: no draw for 0 or 1.
fn sample(random: &mut Random, limit: f32) -> bool {
    if limit == 0.0 {
        false
    } else if (limit - 1.0).abs() < f32::EPSILON {
        true
    } else {
        random.next_float() < limit
    }
}

/// `Mth.randomBetweenInclusive(random, min, max)`.
fn between_inclusive(random: &mut Random, min: i32, max: i32) -> i32 {
    random.next_int_bounded(max - min + 1) + min
}

/// `getRandomWithinInterval(random, minPreferred, max)`.
fn within_interval(random: &mut Random, min_preferred: i32, max: i32) -> i32 {
    if min_preferred < max {
        between_inclusive(random, min_preferred, max)
    } else {
        max
    }
}

impl RuinedPortalGenerator {
    /// The setup drawn by weight (no draw with a single setup).
    fn choose_setup(&self, random: &mut Random) -> Setup {
        if self.setups.len() == 1 {
            return self.setups[0];
        }
        let total: f32 = self.setups.iter().map(|setup| setup.weight).sum();
        let mut pick = random.next_float();
        for setup in &self.setups {
            pick -= setup.weight / total;
            if pick < 0.0 {
                return *setup;
            }
        }
        // Vanilla throws here; float rounding can leave the pick just above zero.
        self.setups[self.setups.len() - 1]
    }
}

impl StructureGenerator for RuinedPortalGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let env = context.env;
        let random = &mut context.random;
        let setup = self.choose_setup(random);
        let air_pocket = sample(random, setup.air_pocket_probability);
        let name = if random.next_float() < 0.05 {
            GIANT_PORTALS[usize::try_from(random.next_int_bounded(3)).unwrap_or(0)]
        } else {
            PORTALS[usize::try_from(random.next_int_bounded(10)).unwrap_or(0)]
        };
        let template = template(name).ok()?;
        let rotation = Rotation::random(random);
        let mirror = if random.next_float() < 0.5 {
            Mirror::None
        } else {
            Mirror::FrontBack
        };
        let (size_x, _, size_z) = template.raw_size();
        let pivot = BlockPos::new(size_x / 2, 0, size_z / 2);
        let base = BlockPos::new(context.chunk.x * 16, 0, context.chunk.z * 16);
        let bbox = bounding_box_with(template.raw_size(), base, rotation, pivot, mirror);
        let center = bbox.center();
        let surface_y = env.base_height(center.x, center.z, setup.placement.heightmap()) - 1;
        let projected_y =
            find_suitable_y(random, &env, setup.placement, air_pocket, surface_y, &bbox);
        let origin = BlockPos::new(base.x, projected_y, base.z);
        Some(GenerationStub {
            position: origin,
            generator: Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    let env = context.env;
                    let cold = setup.can_be_cold && {
                        let biome = env.noise_biome(origin.x >> 2, origin.y >> 2, origin.z >> 2);
                        !plank_game::environment::climate::warm_enough_to_rain(
                            biome,
                            origin,
                            env.heights.sea_level,
                        )
                    };
                    let properties = Properties {
                        cold,
                        mossiness: setup.mossiness,
                        air_pocket,
                        overgrown: setup.overgrown,
                        vines: setup.vines,
                        replace_with_blackstone: setup.replace_with_blackstone,
                    };
                    builder.add(Box::new(RuinedPortalPiece::new(
                        name,
                        &template,
                        origin,
                        setup.placement,
                        properties,
                        rotation,
                        mirror,
                        pivot,
                    )));
                },
            ),
        })
    }
}

/// `findSuitableY`: the preferred height of the placement, lowered until three bottom
/// corners of the box stand on blocks the placement's heightmap counts.
fn find_suitable_y(
    random: &mut Random,
    env: &crate::structure::StructureEnv<'_>,
    placement: VerticalPlacement,
    air_pocket: bool,
    surface_y: i32,
    bbox: &BoundingBox,
) -> i32 {
    let floor_limit = env.level.min_y + 15;
    let starting = starting_height(
        random,
        placement,
        air_pocket,
        surface_y,
        bbox.y_span(),
        floor_limit,
    );
    // Corner fetch order matters: the four bottom corners, in box order.
    let corner_columns = [
        env.base_column(bbox.min_x, bbox.min_z),
        env.base_column(bbox.max_x, bbox.min_z),
        env.base_column(bbox.min_x, bbox.max_z),
        env.base_column(bbox.max_x, bbox.max_z),
    ];
    let ground_kind = match placement {
        VerticalPlacement::OnOceanFloor => HeightmapKind::OceanFloorWg,
        _ => HeightmapKind::WorldSurfaceWg,
    };
    // The current rule reads the column kinds (a solid entry on the ocean floor, a
    // non-empty entry elsewhere); the older rule tests the placement heightmap's
    // predicate on the concrete state. On noise columns the two count the same
    // corners; a custom flat layer is where they part.
    let use_column_kinds = plank_data::game_data::current() == plank_data::GameVersion::V26_4;
    let mut candidate = starting;
    while candidate > floor_limit {
        if supported_corners(
            &corner_columns,
            candidate,
            placement,
            ground_kind,
            use_column_kinds,
        ) >= 3
        {
            return candidate;
        }
        candidate -= 1;
    }
    candidate
}

/// The height the placement prefers before the corner test lowers it. Draw order matters:
/// a nether portal without an air pocket rolls its coin first, and the intervals draw
/// only when their low end sits below the high end.
fn starting_height(
    random: &mut Random,
    placement: VerticalPlacement,
    air_pocket: bool,
    surface_y: i32,
    box_height: i32,
    floor_limit: i32,
) -> i32 {
    match placement {
        VerticalPlacement::InNether if air_pocket => between_inclusive(random, 32, 100),
        VerticalPlacement::InNether => {
            if random.next_float() < 0.5 {
                between_inclusive(random, 27, 29)
            } else {
                between_inclusive(random, 29, 100)
            }
        }
        VerticalPlacement::InMountain => within_interval(random, 70, surface_y - box_height),
        VerticalPlacement::Underground => {
            within_interval(random, floor_limit, surface_y - box_height)
        }
        VerticalPlacement::PartlyBuried => surface_y - box_height + between_inclusive(random, 2, 8),
        VerticalPlacement::OnLandSurface | VerticalPlacement::OnOceanFloor => surface_y,
    }
}

/// How many of the box's bottom corners stand on supporting ground at `level`.
fn supported_corners(
    columns: &[crate::structure::NoiseColumn],
    level: i32,
    placement: VerticalPlacement,
    ground_kind: HeightmapKind,
    use_column_kinds: bool,
) -> usize {
    columns
        .iter()
        .filter(|column| {
            if use_column_kinds {
                if placement == VerticalPlacement::OnOceanFloor {
                    column.is_solid(level)
                } else {
                    !column.is_empty(level)
                }
            } else {
                ground_kind.matches(column.block(level))
            }
        })
        .count()
}

/// Blocks the portal code compares against, resolved once.
struct Known {
    air: u16,
    obsidian: u32,
    lava: u32,
    netherrack: u32,
    netherrack_state: u16,
    magma: u16,
    vine: u16,
    jungle_leaves: u16,
    cannot_replace: BlockSet,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        let block = |name: &str| block_named(name).unwrap_or(u32::MAX);
        Known {
            air: state("minecraft:air"),
            obsidian: block("minecraft:obsidian"),
            lava: block("minecraft:lava"),
            netherrack: block("minecraft:netherrack"),
            netherrack_state: state("minecraft:netherrack"),
            magma: state("minecraft:magma_block"),
            vine: state("minecraft:vine"),
            jungle_leaves: with_property(state("minecraft:jungle_leaves"), "persistent", "true"),
            cannot_replace: BlockSet::tag("minecraft:features_cannot_replace")
                .unwrap_or_else(|_| BlockSet::of(&[])),
        }
    })
}

/// `getBlockReplaceRule(source, probability, target)`.
fn random_replace(source: &str, probability: f32, target: &str) -> ProcessorRule {
    ProcessorRule::new(
        RuleTest::RandomBlock(block_named(source).unwrap_or(u32::MAX), probability),
        RuleTest::AlwaysTrue,
        plank_data::blocks::default_state(target).unwrap_or(0),
    )
}

/// `getBlockReplaceRule(source, target)`.
fn replace(source: &str, target: &str) -> ProcessorRule {
    ProcessorRule::new(
        RuleTest::Block(block_named(source).unwrap_or(u32::MAX)),
        RuleTest::AlwaysTrue,
        plank_data::blocks::default_state(target).unwrap_or(0),
    )
}

/// `makeSettings`: the template's processors for this portal.
fn settings(
    mirror: Mirror,
    rotation: Rotation,
    placement: VerticalPlacement,
    pivot: BlockPos,
    properties: &Properties,
) -> PlaceSettings {
    let ignore = if properties.air_pocket {
        Processor::ignore_structure_blocks()
    } else {
        Processor::ignore_structure_blocks_and_air()
    };
    let lava = if placement == VerticalPlacement::OnOceanFloor {
        replace("minecraft:lava", "minecraft:magma_block")
    } else if properties.cold {
        replace("minecraft:lava", "minecraft:netherrack")
    } else {
        random_replace("minecraft:lava", 0.2, "minecraft:magma_block")
    };
    let mut rules = vec![
        random_replace("minecraft:gold_block", 0.3, "minecraft:air"),
        lava,
    ];
    if !properties.cold {
        rules.push(random_replace(
            "minecraft:netherrack",
            0.07,
            "minecraft:magma_block",
        ));
    }
    let mut processors = vec![
        ignore,
        Processor::Rule(Arc::from(rules)),
        Processor::BlockAge {
            mossiness: properties.mossiness,
        },
        Processor::Protected(Arc::new(known().cannot_replace.clone())),
        Processor::LavaSubmerged,
    ];
    if properties.replace_with_blackstone {
        processors.push(Processor::BlackstoneReplace);
    }
    PlaceSettings {
        mirror,
        rotation,
        pivot,
        processors,
        ..PlaceSettings::default()
    }
}

/// `RuinedPortalPiece`.
#[derive(Debug, Clone)]
pub struct RuinedPortalPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
    placement: VerticalPlacement,
    properties: Properties,
}

impl RuinedPortalPiece {
    #[allow(
        clippy::too_many_arguments,
        reason = "the vanilla constructor's fields"
    )]
    fn new(
        name: &str,
        template: &Arc<Template>,
        position: BlockPos,
        placement: VerticalPlacement,
        properties: Properties,
        rotation: Rotation,
        mirror: Mirror,
        pivot: BlockPos,
    ) -> Self {
        let template = TemplatePiece {
            template_name: name.to_owned(),
            template: Arc::clone(template),
            settings: settings(mirror, rotation, placement, pivot, &properties),
            position,
        };
        Self {
            header: template.header(RUINED_PORTAL_PIECE, 0),
            template,
            placement,
            properties,
        }
    }

    /// The template id.
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }

    /// The portal's properties.
    pub const fn properties(&self) -> &Properties {
        &self.properties
    }

    /// `canBlockBeReplacedByNetherrackOrMagma`.
    fn can_replace(&self, state: u16) -> bool {
        let known = known();
        let block = block_index(state);
        state != known.air
            && block != known.obsidian
            && !known.cannot_replace.contains(state)
            && (self.placement == VerticalPlacement::InNether || block != known.lava)
    }

    /// `placeNetherrackOrMagma`.
    fn place_netherrack_or_magma(
        &self,
        draws: &mut Random,
        ground: &mut FeatureLevel<'_>,
        cell: BlockPos,
    ) {
        if !self.can_replace(ground.block(cell)) {
            return;
        }
        // The warmth decides first and short-circuits: only a warm portal rolls for
        // magma, and that roll is the only draw here.
        let magma_wins = !self.properties.cold && draws.next_float() < 0.07;
        let infill = if magma_wins {
            known().magma
        } else {
            known().netherrack_state
        };
        ground.set_block(cell, infill, UPDATE_ALL);
    }

    /// `addNetherrackDripColumn`: netherrack at `pos` and up to eight more blocks below.
    fn drip_column(&self, random: &mut Random, level: &mut FeatureLevel<'_>, pos: BlockPos) {
        let mut current = pos;
        self.place_netherrack_or_magma(random, level, current);
        let mut remaining = 8;
        while remaining > 0 && random.next_float() < 0.5 {
            current = offset(current, 0, -1, 0);
            remaining -= 1;
            self.place_netherrack_or_magma(random, level, current);
        }
    }

    /// `spreadNetherrack`: netherrack over the ground around the portal, thinning out with
    /// the distance from its centre.
    fn spread_netherrack(&self, draws: &mut Random, ground: &mut FeatureLevel<'_>) {
        let portal_box = self.header.bbox;
        let tracks_surface = matches!(
            self.placement,
            VerticalPlacement::OnLandSurface | VerticalPlacement::OnOceanFloor
        );
        let portal_centre = portal_box.center();
        let reach = i32::try_from(NETHERRACK_BY_DISTANCE.len()).unwrap_or(14);
        #[allow(clippy::manual_midpoint, reason = "vanilla's integer division")]
        let average_span = (portal_box.x_span() + portal_box.z_span()) / 2;
        // Draw order matters: the edge adjustment is rolled once, before any cell is
        // visited; each visited cell then rolls its own chance in x-outer, z-inner order.
        let edge_adjustment = draws.next_int_bounded((8 - average_span / 2).max(1));
        for offset_x in -reach..=reach {
            for offset_z in -reach..=reach {
                let raw_distance = offset_x.abs() + offset_z.abs();
                let reach_index = (raw_distance + edge_adjustment).max(0);
                let Some(chance) =
                    NETHERRACK_BY_DISTANCE.get(usize::try_from(reach_index).unwrap_or(usize::MAX))
                else {
                    continue;
                };
                if draws.next_double() >= f64::from(*chance) {
                    continue;
                }
                let cell_x = portal_centre.x + offset_x;
                let cell_z = portal_centre.z + offset_z;
                let ground_surface =
                    ground.height_at(self.placement.heightmap(), cell_x, cell_z) - 1;
                let spread_y = if tracks_surface {
                    ground_surface
                } else {
                    portal_box.min_y.min(ground_surface)
                };
                let spread_cell = BlockPos::new(cell_x, spread_y, cell_z);
                if (spread_y - portal_box.min_y).abs() <= 3
                    && self.can_replace(ground.block(spread_cell))
                {
                    self.place_netherrack_or_magma(draws, ground, spread_cell);
                    if self.properties.overgrown {
                        maybe_add_leaves_above(draws, ground, spread_cell);
                    }
                    self.drip_column(draws, ground, offset(spread_cell, 0, -1, 0));
                }
            }
        }
    }

    /// `addNetherrackDripColumnsBelowPortal`: a column below each netherrack block of the
    /// portal's bottom layer (inside its outer ring).
    fn drip_columns_below(&self, random: &mut Random, level: &mut FeatureLevel<'_>) {
        let bbox = self.header.bbox;
        let netherrack = known().netherrack;
        for x in bbox.min_x + 1..bbox.max_x {
            for z in bbox.min_z + 1..bbox.max_z {
                let pos = BlockPos::new(x, bbox.min_y, z);
                if block_index(level.block(pos)) == netherrack {
                    self.drip_column(random, level, offset(pos, 0, -1, 0));
                }
            }
        }
    }
}

/// `maybeAddVines`: a vine on a random side of a solid block, facing back at it.
fn maybe_add_vines(random: &mut Random, level: &mut FeatureLevel<'_>, pos: BlockPos) {
    let known = known();
    let state = level.block(pos);
    if plank_data::blocks::is_air(state) || block_index(state) == block_index(known.vine) {
        return;
    }
    let direction = random_horizontal(random);
    let neighbour = step(pos, direction);
    if !plank_data::blocks::is_air(level.block(neighbour)) {
        return;
    }
    let shape = plank_game::blocks::support::collision_shape(state);
    if plank_game::blocks::support::is_face_full(shape, face(direction)) {
        let side = crate::structure::types::direction_name(direction.opposite());
        level.set_block(
            neighbour,
            with_property(known.vine, side, "true"),
            UPDATE_ALL,
        );
    }
}

/// `maybeAddLeavesAbove`: persistent jungle leaves on half of the netherrack under air.
fn maybe_add_leaves_above(random: &mut Random, level: &mut FeatureLevel<'_>, pos: BlockPos) {
    let known = known();
    if random.next_float() < 0.5
        && block_index(level.block(pos)) == known.netherrack
        && plank_data::blocks::is_air(level.block(offset(pos, 0, 1, 0)))
    {
        level.set_block(offset(pos, 0, 1, 0), known.jungle_leaves, UPDATE_ALL);
    }
}

const fn face(direction: Direction) -> Face {
    match direction {
        Direction::Down => Face::Down,
        Direction::Up => Face::Up,
        Direction::North => Face::North,
        Direction::South => Face::South,
        Direction::West => Face::West,
        Direction::East => Face::East,
    }
}

impl Piece for RuinedPortalPiece {
    fn header(&self) -> &PieceHeader {
        &self.header
    }

    fn header_mut(&mut self) -> &mut PieceHeader {
        &mut self.header
    }

    fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        self.header.bbox.move_by(dx, dy, dz);
        self.template.move_by(dx, dy, dz);
    }

    fn post_process(&mut self, context: &mut PostProcessContext<'_, '_>) {
        let bbox = self.template.bounding_box();
        if !context.chunk_box.is_inside(bbox.center()) {
            return;
        }
        // The chunk holding the centre places the whole portal (vanilla grows the chunk's
        // box; the box is fresh for each start).
        let chunk_box = context.chunk_box;
        context.chunk_box.encapsulate(&bbox);
        // Portal templates hold no entities and no data markers.
        let _entities = self
            .template
            .post_process(&mut self.header, context, |_, _, _| {});
        let random = &mut *context.random;
        let level = &mut *context.level;
        self.spread_netherrack(random, level);
        self.drip_columns_below(random, level);
        if self.properties.vines || self.properties.overgrown {
            let bbox = self.header.bbox;
            for z in bbox.min_z..=bbox.max_z {
                for y in bbox.min_y..=bbox.max_y {
                    for x in bbox.min_x..=bbox.max_x {
                        let pos = BlockPos::new(x, y, z);
                        if self.properties.vines {
                            maybe_add_vines(random, level, pos);
                        }
                        if self.properties.overgrown {
                            maybe_add_leaves_above(random, level, pos);
                        }
                    }
                }
            }
        }
        context.chunk_box = chunk_box;
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rotation", self.template.settings.rotation.nbt_name());
        tag.insert("Mirror", self.template.settings.mirror.nbt_name());
        tag.insert("VerticalPlacement", self.placement.name());
        let properties = &self.properties;
        tag.insert(
            "Properties",
            Compound::new()
                .with("cold", properties.cold)
                .with("mossiness", properties.mossiness)
                .with("air_pocket", properties.air_pocket)
                .with("overgrown", properties.overgrown)
                .with("vines", properties.vines)
                .with(
                    "replace_with_blackstone",
                    properties.replace_with_blackstone,
                ),
        );
    }
}

#[cfg(test)]
mod tests {
    use plank_types::ChunkPos;

    use super::*;
    use crate::pipeline::OverworldGenerator;
    use crate::structure::pieces::scattered::tests::{block_at, place, start, start_line, terrain};

    /// Starts pinned from the official jar's `starts` mode (seed 0), one or more per setup.
    #[test]
    fn starts_match_the_oracle() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for expected in [
            "ST minecraft:ruined_portal -75 -104 1 -1201 11 -1663 -1195 17 -1659 241406268065861614",
            "ST minecraft:ruined_portal -116 -97 1 -1855 63 -1552 -1847 70 -1543 -7148287343524255041",
            "ST minecraft:ruined_portal -116 -79 1 -1855 -6 -1264 -1850 3 -1259 7440903600224330700",
            "ST minecraft:ruined_portal_ocean 55 -119 1 880 48 -1912 888 59 -1904 9129072482356593248",
            "ST minecraft:ruined_portal_mountain -80 60 1 -1279 62 950 -1271 69 959 -1427097170421644055",
            "ST minecraft:ruined_portal_mountain -138 -17 1 -2215 97 -272 -2208 105 -264 -6650458932430022904",
            "ST minecraft:ruined_portal_jungle 0 48 1 3 68 766 11 76 779 3633119782873767583",
            "ST minecraft:ruined_portal_swamp -105 50 1 -1687 64 800 -1680 72 808 -8956882274009744687",
            "ST minecraft:ruined_portal_desert 94 -187 1 1504 66 -2992 1512 72 -2984 -8306603266060973917",
        ] {
            let parts: Vec<&str> = expected.split_whitespace().collect();
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            assert_eq!(start_line(&start(&env, parts[1], chunk)), expected);
        }
    }

    #[test]
    fn the_portal_is_placed_whole_from_its_centre_chunk() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        let mut start = start(&env, "minecraft:ruined_portal", (20, 9));
        let bbox = start.pieces[0].bbox();
        let center = bbox.center().chunk();
        let mut chunks = terrain(&generator, center, 2);
        place(&generator, &mut chunks, &mut start, center);
        let obsidian = known().obsidian;
        let crying = block_named("minecraft:crying_obsidian").unwrap();
        let mut frame = 0;
        for z in bbox.min_z..=bbox.max_z {
            for y in bbox.min_y..=bbox.max_y {
                for x in bbox.min_x..=bbox.max_x {
                    let block = block_index(block_at(&chunks, BlockPos::new(x, y, z)));
                    if block == obsidian || block == crying {
                        frame += 1;
                    }
                }
            }
        }
        assert!(frame > 4, "{frame} obsidian blocks");
        let netherrack = known().netherrack;
        let spread = (bbox.min_x - 3..=bbox.max_x + 3)
            .flat_map(|x| (bbox.min_z - 3..=bbox.max_z + 3).map(move |z| (x, z)))
            .filter(|&(x, z)| {
                (bbox.min_y - 4..=bbox.min_y + 3)
                    .any(|y| block_index(block_at(&chunks, BlockPos::new(x, y, z))) == netherrack)
            })
            .count();
        assert!(spread > 10, "{spread} netherrack columns");
        let _ = ChunkPos::new(0, 0);
    }

    /// The infill roll is drawn only for a warm portal on a replaceable cell: a cold portal
    /// never rolls (its random is untouched), a warm one rolls once, and air is left —
    /// undrawn — alone.
    #[test]
    fn infill_rolls_only_for_warm_replaceable_cells() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let at = ChunkPos::new(0, 0);
        let mut chunks = rustc_hash::FxHashMap::default();
        chunks.insert(
            at,
            crate::feature::level::ProtoChunk::new(plank_world::Chunk::empty(at, dimension, 0)),
        );
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, at, 1, 63, &fallback);
        let cell = BlockPos::new(0, 64, 0);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let piece = |cold: bool| {
            RuinedPortalPiece::new(
                "minecraft:ruined_portal/portal_1",
                &template("minecraft:ruined_portal/portal_1").unwrap(),
                cell,
                VerticalPlacement::OnLandSurface,
                Properties {
                    cold,
                    mossiness: 0.0,
                    air_pocket: false,
                    overgrown: false,
                    vines: false,
                    replace_with_blackstone: false,
                },
                Rotation::None,
                Mirror::None,
                BlockPos::new(0, 0, 0),
            )
        };

        // Cold: netherrack, and the random does not move.
        level.set_block(cell, stone, UPDATE_ALL);
        let mut draws = Random::legacy(42);
        piece(true).place_netherrack_or_magma(&mut draws, &mut level, cell);
        assert_eq!(
            level.block(cell),
            known().netherrack_state,
            "a cold portal fills with netherrack"
        );
        assert_eq!(draws, Random::legacy(42), "a cold portal draws nothing");

        // Warm, on a seed whose first roll lands on magma: magma, one draw spent.
        let seed = (0..10_000)
            .find(|seed| Random::legacy(*seed).next_float() < 0.07)
            .expect("a magma seed");
        let mut expected = Random::legacy(seed);
        expected.next_float();
        level.set_block(cell, stone, UPDATE_ALL);
        let mut draws = Random::legacy(seed);
        piece(false).place_netherrack_or_magma(&mut draws, &mut level, cell);
        assert_eq!(
            level.block(cell),
            known().magma,
            "the warm roll picks magma"
        );
        assert_eq!(draws, expected, "a warm portal spends exactly one roll");

        // Air is not replaceable and spends no draw either.
        level.set_block(cell, known().air, UPDATE_ALL);
        let mut draws = Random::legacy(seed);
        piece(false).place_netherrack_or_magma(&mut draws, &mut level, cell);
        assert_eq!(level.block(cell), known().air, "air is left alone");
        assert_eq!(draws, Random::legacy(seed), "no roll for air");
    }
}

/// Oracle sweeps over every template legacy structure (igloo, shipwrecks, ocean ruins and
/// ruined portals).
#[cfg(test)]
mod oracle {
    use crate::pipeline::OverworldGenerator;
    use crate::structure::pieces::scattered::tests::{canon, fnv, start, start_line};

    const IDS: [&str; 11] = [
        "minecraft:igloo",
        "minecraft:shipwreck",
        "minecraft:shipwreck_beached",
        "minecraft:ocean_ruin_warm",
        "minecraft:ocean_ruin_cold",
        "minecraft:ruined_portal",
        "minecraft:ruined_portal_desert",
        "minecraft:ruined_portal_jungle",
        "minecraft:ruined_portal_mountain",
        "minecraft:ruined_portal_ocean",
        "minecraft:ruined_portal_swamp",
    ];

    /// Every oracle `ST` and `PH` line of these structures (`ORACLE_STARTS`, a
    /// `structure-starts-<seed>.txt`, seed `ORACLE_SEED`) must match Plank's start.
    #[test]
    #[ignore = "needs oracle files"]
    #[allow(clippy::print_stdout, reason = "a report for oracle sweeps")]
    #[allow(clippy::too_many_lines, reason = "one sweep over the oracle file")]
    fn compare_with_oracle_starts() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed: i64 = std::env::var("ORACLE_SEED").map_or(0, |s| s.parse().unwrap());
        let generator = OverworldGenerator::new(seed).unwrap();
        let env = generator.structure_env();
        let text = std::fs::read_to_string(std::env::var("ORACLE_STARTS").unwrap()).unwrap();
        let (mut checked, mut mismatches) = (0, 0);
        for line in text.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 4 || !IDS.contains(&parts[1]) {
                continue;
            }
            let chunk = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
            let ours = match parts[0] {
                "ST" => {
                    let start = start(&env, parts[1], chunk);
                    if start.is_valid() {
                        start_line(&start)
                    } else {
                        "invalid".to_owned()
                    }
                }
                "PH" => {
                    let start = start(&env, parts[1], chunk);
                    let index: usize = parts[4].parse().unwrap();
                    let Some(piece) = start.pieces.get(index) else {
                        mismatches += 1;
                        println!("missing piece: {line}");
                        continue;
                    };
                    let header = piece.header();
                    let mut child = plank_nbt::Compound::new();
                    child.insert("id", header.kind);
                    child.insert(
                        "BB",
                        plank_nbt::Tag::IntArray(header.bbox.to_array().to_vec()),
                    );
                    child.insert("O", header.orientation_data());
                    child.insert("GD", header.gen_depth);
                    piece.save(&mut child);
                    let mut bb = String::new();
                    canon(
                        &plank_nbt::Tag::IntArray(header.bbox.to_array().to_vec()),
                        &mut bb,
                    );
                    let mut text = String::new();
                    canon(&plank_nbt::Tag::Compound(child), &mut text);
                    format!(
                        "PH {} {} {} {} {} {} {}",
                        parts[1],
                        parts[2],
                        parts[3],
                        index,
                        header.kind,
                        bb,
                        fnv(&text)
                    )
                }
                _ => continue,
            };
            checked += 1;
            if ours != line {
                mismatches += 1;
                println!("oracle: {line}");
                println!("plank:  {ours}");
            }
        }
        println!("{checked} oracle lines, {mismatches} mismatches");
        // With `ORACLE_PLACEMENT`, the set walk over every placement hit within 128 chunks
        // must give exactly the oracle's starts of these structures.
        if let Ok(path) = std::env::var("ORACLE_PLACEMENT") {
            let cache = crate::structure::StartCache::new();
            let mut chunks = std::collections::BTreeSet::new();
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.first() != Some(&"P") {
                    continue;
                }
                let (x, z): (i32, i32) = (parts[2].parse().unwrap(), parts[3].parse().unwrap());
                if x.abs() <= 128 && z.abs() <= 128 {
                    chunks.insert((x, z));
                }
            }
            let wanted: std::collections::BTreeSet<&str> = text
                .lines()
                .filter(|line| {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    parts.len() > 3
                        && parts[0] == "ST"
                        && IDS.contains(&parts[1])
                        && parts[2].parse::<i32>().unwrap().abs() <= 128
                        && parts[3].parse::<i32>().unwrap().abs() <= 128
                })
                .collect();
            let mut found = std::collections::BTreeSet::new();
            for (x, z) in chunks {
                let starts = cache.starts(&env, plank_types::ChunkPos::new(x, z));
                for shared in &starts.starts {
                    let start = shared.lock().unwrap();
                    let id = start.structure.as_ref().map_or("", |s| s.id.as_str());
                    if IDS.contains(&id) {
                        found.insert(start_line(&start));
                    }
                }
            }
            for line in &found {
                if !wanted.contains(line.as_str()) {
                    mismatches += 1;
                    println!("only plank: {line}");
                }
            }
            for line in &wanted {
                if !found.contains(*line) {
                    mismatches += 1;
                    println!("only oracle: {line}");
                }
            }
            println!("{} walked starts", found.len());
        }
        assert!(checked > 0);
        assert_eq!(mismatches, 0);
    }

    /// Every oracle `G` line of these structures in `ORACLE_BLOCKS` (a
    /// `structure-blocks-<seed>.txt`, seed `ORACLE_SEED`) must match the writes Plank's
    /// decoration (structures on) records for that structure in that chunk. `ORACLE_CASES`
    /// restricts the run to a comma-separated list of case indices.
    #[test]
    #[ignore = "needs oracle files"]
    #[allow(clippy::print_stdout, reason = "a report for oracle sweeps")]
    #[allow(clippy::too_many_lines, reason = "one sweep over the oracle file")]
    fn compare_with_oracle_blocks() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let seed: i64 = std::env::var("ORACLE_SEED").map_or(0, |s| s.parse().unwrap());
        let only: Option<Vec<String>> = std::env::var("ORACLE_CASES")
            .ok()
            .map(|list| list.split(',').map(str::to_owned).collect());
        let text = std::fs::read_to_string(std::env::var("ORACLE_BLOCKS").unwrap()).unwrap();
        let mut cases: Vec<(String, i32, i32)> = Vec::new();
        let mut expected: Vec<String> = Vec::new();
        let mut loot_expected: Vec<String> = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.first() == Some(&"CASE") {
                cases.push((
                    parts[1].to_owned(),
                    parts[3].parse().unwrap(),
                    parts[4].parse().unwrap(),
                ));
            } else if parts.first() == Some(&"G") && IDS.contains(&parts[4]) {
                expected.push(line.to_owned());
            } else if parts.first() == Some(&"E")
                && let Some(loot) = loot_of(line)
            {
                loot_expected.push(format!(
                    "{} {} {} {} {loot}",
                    parts[1], parts[2], parts[3], parts[4]
                ));
            }
        }
        let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let mut mismatches = 0;
        let mut checked = 0;
        for (case, x, z) in cases {
            let ours_wanted: Vec<&String> = expected
                .iter()
                .filter(|line| line.split_whitespace().nth(1) == Some(case.as_str()))
                .collect();
            if ours_wanted.is_empty() || only.as_ref().is_some_and(|only| !only.contains(&case)) {
                continue;
            }
            let mut trace = crate::feature::level::Trace::default();
            let chunks = generator.decorate_around(
                plank_types::ChunkPos::new(x, z),
                dimension,
                Some(&mut trace),
                &case,
                None,
            );
            trace.finish();
            let ours: Vec<String> = trace
                .entries
                .iter()
                .filter(|(_, feature, writes, _)| IDS.contains(&feature.as_str()) && *writes > 0)
                .map(|(label, feature, writes, hash)| {
                    format!("G {label} {feature} {writes} {hash}")
                })
                .collect();
            // The loot tables and seeds of the centre chunk's containers.
            let center = chunks.get(&plank_types::ChunkPos::new(x, z)).unwrap();
            let mut loot_ours: Vec<String> = center
                .chunk
                .block_entities()
                .live()
                .values()
                .filter_map(|entity| {
                    let mut text = String::new();
                    canon(&plank_nbt::Tag::Compound(entity.nbt.clone()), &mut text);
                    let int = |key: &str| match entity.nbt.get(key) {
                        Some(plank_nbt::Tag::Int(value)) => *value,
                        _ => 0,
                    };
                    loot_of(&text)
                        .map(|loot| format!("{case} {} {} {} {loot}", int("x"), int("y"), int("z")))
                })
                .collect();
            loot_ours.sort();
            let mut loot_wanted: Vec<String> = loot_expected
                .iter()
                .filter(|line| line.split_whitespace().next() == Some(case.as_str()))
                .cloned()
                .collect();
            loot_wanted.sort();
            if loot_ours != loot_wanted {
                mismatches += 1;
                println!("oracle loot: {loot_wanted:?}");
                println!("plank loot:  {loot_ours:?}");
            }
            for line in &ours_wanted {
                checked += 1;
                if !ours.contains(line) {
                    mismatches += 1;
                    let key: Vec<&str> = line.split_whitespace().take(5).collect();
                    let plank = ours
                        .iter()
                        .find(|o| o.split_whitespace().take(5).collect::<Vec<_>>() == key)
                        .map_or("none", String::as_str);
                    println!("oracle: {line}");
                    println!("plank:  {plank}");
                }
            }
            for line in &ours {
                if !ours_wanted.contains(&line) {
                    let key: Vec<&str> = line.split_whitespace().take(5).collect();
                    if !ours_wanted
                        .iter()
                        .any(|w| w.split_whitespace().take(5).collect::<Vec<_>>() == key)
                    {
                        mismatches += 1;
                        println!("only plank: {line}");
                    }
                }
            }
        }
        println!("{checked} oracle lines, {mismatches} mismatches");
        assert_eq!(mismatches, 0);
    }

    /// The loot table and seed of a container this package fills, from the canonical text of
    /// its block entity.
    fn loot_of(text: &str) -> Option<String> {
        let table = text.split("LootTable:\"").nth(1)?.split('"').next()?;
        let ours = ["igloo_chest", "underwater_ruin", "ocean_ruin", "shipwreck"];
        if !ours.iter().any(|name| table.contains(name)) {
            return None;
        }
        let seed = text
            .split("LootTableSeed:")
            .nth(1)
            .and_then(|rest| rest.split('L').next())
            .unwrap_or("0");
        Some(format!("{table} {seed}"))
    }
}
