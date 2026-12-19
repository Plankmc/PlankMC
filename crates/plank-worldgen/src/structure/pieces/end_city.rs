//! End cities (`EndCityStructure`, `EndCityPieces`).
//!
//! The start sits at block (7, 7) of the chunk, at the lowest first occupied
//! `WORLD_SURFACE_WG` height of the corners of a 5×5 box that extends from there in the
//! direction of a random rotation; there is no start when that height is below 60.
//!
//! The city grows from a fixed house tower (a base floor, two floors and a roof) through four
//! mutually recursive section generators, all drawing from the start's random:
//!
//! * a **tower** (a base, two to four pieces and a top) may grow bridges from one of its pieces
//!   on each side; without bridges it continues as a fat tower (except at depth 7);
//! * a **bridge** is one to four flat, steep or gentle pieces, then either the city's one ship
//!   (at most once per city, more likely deeper in) or a house tower at its end;
//! * a **house tower** is a base floor with zero to two more floors and a roof, and a tower
//!   on top when it has floors;
//! * a **fat tower** is a base and one to three middle pieces, each with bridges on random
//!   sides, and a top.
//!
//! Each section is built into its own list and kept only when none of its pieces hits a piece
//! of the list it joins with a different generation depth than its parent; kept pieces all get
//! one random generation depth (a tag). Recursion stops past depth 8.
//!
//! Every piece is an `end_city/` template placed with its rotation (pivot at zero); pieces
//! that overwrite ignore only structure blocks, the others also ignore air. Data markers become
//! the treasure loot of the chest below them (`Chest`), a shulker (`Sentry`) or the ship's
//! elytra item frame (`Elytra`). The structure has no terrain adaptation.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use crate::feature::level::{FeatureLevel, offset};
use crate::random::Random;
use crate::structure::template::piece::TemplatePiece;
use crate::structure::template::{PlaceSettings, Processor, template};
use crate::structure::types::{
    GenerationContext, GenerationStub, Mirror, PiecesBuilder, Rotation, data_2d, transform_pos,
};
use crate::structure::{
    Piece, PieceHeader, PostProcessContext, StructureError, StructureGenerator, StructureType,
};

use super::shipwreck::set_container_loot_table;

/// The piece id (`ECP`).
pub const END_CITY_PIECE: &str = "minecraft:ecp";

/// The loot table of every end city chest.
const TREASURE: &str = "minecraft:chests/end_city_treasure";

/// The deepest section the recursion builds.
const MAX_GEN_DEPTH: i32 = 8;

/// No start below this height.
const MIN_START_Y: i32 = 60;

/// The bridges a tower may grow: their extra rotation and their offset from the tower piece.
const TOWER_BRIDGES: [(Rotation, BlockPos); 4] = [
    (Rotation::None, BlockPos::new(1, -1, 0)),
    (Rotation::Clockwise90, BlockPos::new(6, -1, 1)),
    (Rotation::Counterclockwise90, BlockPos::new(0, -1, 5)),
    (Rotation::Clockwise180, BlockPos::new(5, -1, 6)),
];

/// The bridges a fat tower may grow from each middle piece.
const FAT_TOWER_BRIDGES: [(Rotation, BlockPos); 4] = [
    (Rotation::None, BlockPos::new(4, -1, 0)),
    (Rotation::Clockwise90, BlockPos::new(12, -1, 4)),
    (Rotation::Counterclockwise90, BlockPos::new(0, -1, 8)),
    (Rotation::Clockwise180, BlockPos::new(8, -1, 12)),
];

/// The generator of a structure of type `kind` (end city). The type has no fields beyond the
/// common structure settings.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the family dispatch returns a result for every type"
)]
pub(crate) fn generator(
    kind: StructureType,
    _config: &Value,
) -> Result<Option<Arc<dyn StructureGenerator>>, StructureError> {
    Ok((kind == StructureType::EndCity)
        .then(|| Arc::new(EndCityGenerator) as Arc<dyn StructureGenerator>))
}

/// `EndCityStructure`.
#[derive(Debug)]
struct EndCityGenerator;

impl StructureGenerator for EndCityGenerator {
    fn find_generation_point<'s>(
        &'s self,
        context: &mut GenerationContext<'_>,
    ) -> Option<GenerationStub<'s>> {
        let x = context.chunk.x * 16 + 7;
        let z = context.chunk.z * 16 + 7;
        if !context.could_valid_biome_exist_in_terrain_column(x, z) {
            return None;
        }
        let rotation = Rotation::random(&mut context.random);
        let start = lowest_in_5_by_5(context, x, z, rotation);
        if start.y < MIN_START_Y {
            return None;
        }
        Some(GenerationStub {
            position: start,
            generator: Box::new(
                move |builder: &mut PiecesBuilder, context: &mut GenerationContext<'_>| {
                    for piece in start_house_tower(start, rotation, &mut context.random) {
                        builder.add(Box::new(piece));
                    }
                },
            ),
        })
    }
}

/// `getLowestYIn5by5Box`: the lowest corner height of the 5×5 box from `(x, z)` towards the
/// rotation (south-east unrotated).
fn lowest_in_5_by_5(
    context: &GenerationContext<'_>,
    x: i32,
    z: i32,
    rotation: Rotation,
) -> BlockPos {
    let (size_x, size_z) = match rotation {
        Rotation::None => (5, 5),
        Rotation::Clockwise90 => (-5, 5),
        Rotation::Clockwise180 => (-5, -5),
        Rotation::Counterclockwise90 => (5, -5),
    };
    BlockPos::new(x, context.env.lowest_y(x, z, size_x, size_z), z)
}

/// `startHouseTower`: the first house tower at `origin` and everything that grows from it.
pub fn start_house_tower(
    origin: BlockPos,
    rotation: Rotation,
    random: &mut Random,
) -> Vec<EndCityPiece> {
    let mut city = City {
        random,
        ship_created: false,
    };
    let mut pieces = Vec::new();
    let mut last = push(
        &mut pieces,
        EndCityPiece::new("base_floor", origin, rotation, true),
    );
    for (offset, name, overwrite) in [
        (BlockPos::new(-1, 0, -1), "second_floor_1", false),
        (BlockPos::new(-1, 4, -1), "third_floor_1", false),
        (BlockPos::new(-1, 8, -1), "third_roof", true),
    ] {
        let piece = pieces[last].child(offset, name, rotation, overwrite);
        last = push(&mut pieces, piece);
    }
    let parent = pieces[last].clone();
    city.recursive_children(Section::Tower, 1, &parent, None, &mut pieces);
    pieces
}

/// Adds `piece` to `pieces` (`addHelper`) and returns its index.
fn push(pieces: &mut Vec<EndCityPiece>, piece: EndCityPiece) -> usize {
    pieces.push(piece);
    pieces.len() - 1
}

/// The four section generators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    HouseTower,
    Tower,
    TowerBridge,
    FatTower,
}

/// The state of one city's generation: the start's random and whether the ship is built
/// (vanilla keeps the flag in the bridge generator, reset for each city).
struct City<'r> {
    random: &'r mut Random,
    ship_created: bool,
}

impl City<'_> {
    /// `recursiveChildren`: builds `section` from `parent` into a fresh list, tags every new
    /// piece with one random generation depth, and adds them to `pieces` unless one of them
    /// hits a piece there whose depth differs from the parent's.
    fn recursive_children(
        &mut self,
        kind: Section,
        generation_depth: i32,
        parent_piece: &EndCityPiece,
        anchor_offset: Option<BlockPos>,
        city_pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        if generation_depth > MAX_GEN_DEPTH {
            return false;
        }
        // Draw order matters: the section's own generation draws come before the tag
        // draw below, and every fresh piece carries the tag before the collision scan.
        let Some(mut fresh_pieces) =
            self.build_section(kind, generation_depth, parent_piece, anchor_offset)
        else {
            return false;
        };
        let shared_tag = self.random.next_int();
        for fresh in &mut fresh_pieces {
            fresh.header.gen_depth = shared_tag;
        }
        if hits_earlier_section(parent_piece.header.gen_depth, city_pieces, &fresh_pieces) {
            return false;
        }
        city_pieces.append(&mut fresh_pieces);
        true
    }

    /// Builds one section into its own list, or `None` when the section refuses.
    fn build_section(
        &mut self,
        kind: Section,
        generation_depth: i32,
        parent_piece: &EndCityPiece,
        anchor_offset: Option<BlockPos>,
    ) -> Option<Vec<EndCityPiece>> {
        let mut built = Vec::new();
        self.generate(
            kind,
            generation_depth,
            parent_piece,
            anchor_offset,
            &mut built,
        )
        .then_some(built)
    }

    fn generate(
        &mut self,
        section: Section,
        depth: i32,
        parent: &EndCityPiece,
        offset: Option<BlockPos>,
        pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        match section {
            Section::HouseTower => self.house_tower(depth, parent, offset, pieces),
            Section::Tower => self.tower(depth, parent, pieces),
            Section::TowerBridge => self.tower_bridge(depth, parent, pieces),
            Section::FatTower => self.fat_tower(depth, parent, pieces),
        }
    }

    /// `HOUSE_TOWER_GENERATOR`: a base floor at `offset` from the parent, then a roof, or one
    /// or two floors with a roof and a tower on top.
    fn house_tower(
        &mut self,
        depth: i32,
        parent: &EndCityPiece,
        offset: Option<BlockPos>,
        pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        if depth > MAX_GEN_DEPTH {
            return false;
        }
        let rotation = parent.rotation();
        // Vanilla always passes an offset to this generator.
        let offset = offset.unwrap_or(BlockPos::new(0, 0, 0));
        let mut last = push(pieces, parent.child(offset, "base_floor", rotation, true));
        let floors: &[(BlockPos, &str, bool)] = match self.random.next_int_bounded(3) {
            0 => &[(BlockPos::new(-1, 4, -1), "base_roof", true)],
            1 => &[
                (BlockPos::new(-1, 0, -1), "second_floor_2", false),
                (BlockPos::new(-1, 8, -1), "second_roof", false),
            ],
            _ => &[
                (BlockPos::new(-1, 0, -1), "second_floor_2", false),
                (BlockPos::new(-1, 4, -1), "third_floor_2", false),
                (BlockPos::new(-1, 8, -1), "third_roof", true),
            ],
        };
        for &(offset, name, overwrite) in floors {
            let piece = pieces[last].child(offset, name, rotation, overwrite);
            last = push(pieces, piece);
        }
        if floors.len() > 1 {
            let parent = pieces[last].clone();
            self.recursive_children(Section::Tower, depth + 1, &parent, None, pieces);
        }
        true
    }

    /// `TOWER_GENERATOR`: a base, a piece and one to three more pieces; bridges from one of
    /// those pieces and a top, or else a fat tower (a top at depth 7).
    fn tower(&mut self, depth: i32, parent: &EndCityPiece, pieces: &mut Vec<EndCityPiece>) -> bool {
        let rotation = parent.rotation();
        let base_x = 3 + self.random.next_int_bounded(2);
        let base_z = 3 + self.random.next_int_bounded(2);
        let mut last = push(
            pieces,
            parent.child(
                BlockPos::new(base_x, -3, base_z),
                "tower_base",
                rotation,
                true,
            ),
        );
        let piece = pieces[last].child(BlockPos::new(0, 7, 0), "tower_piece", rotation, true);
        last = push(pieces, piece);
        let mut bridge_piece = (self.random.next_int_bounded(3) == 0).then_some(last);
        let height = 1 + self.random.next_int_bounded(3);
        for i in 0..height {
            let piece = pieces[last].child(BlockPos::new(0, 4, 0), "tower_piece", rotation, true);
            last = push(pieces, piece);
            if i < height - 1 && self.random.next_boolean() {
                bridge_piece = Some(last);
            }
        }
        if let Some(bridge_piece) = bridge_piece {
            for (turn, offset) in TOWER_BRIDGES {
                if self.random.next_boolean() {
                    let piece =
                        pieces[bridge_piece].child(offset, "bridge_end", rotation.then(turn), true);
                    let start = push(pieces, piece);
                    let parent = pieces[start].clone();
                    self.recursive_children(Section::TowerBridge, depth + 1, &parent, None, pieces);
                }
            }
        } else if depth != 7 {
            let parent = pieces[last].clone();
            return self.recursive_children(Section::FatTower, depth + 1, &parent, None, pieces);
        }
        let piece = pieces[last].child(BlockPos::new(-1, 4, -1), "tower_top", rotation, true);
        push(pieces, piece);
        true
    }

    /// `TOWER_BRIDGE_GENERATOR`: one to four more bridge pieces after the first, then the ship
    /// or a house tower, and a closing bridge end.
    fn tower_bridge(
        &mut self,
        depth: i32,
        parent: &EndCityPiece,
        pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        let heading = parent.rotation();
        let run_length = self.random.next_int_bounded(4) + 1;
        let mut tip = push(
            pieces,
            parent.child(BlockPos::new(0, 0, -4), "bridge_piece", heading, true),
        );
        pieces[tip].header.gen_depth = -1;
        let mut next_rise = 0;
        for _ in 0..run_length {
            let (step, piece_name) = self.next_bridge_step(&mut next_rise);
            let piece = pieces[tip].child(step, piece_name, heading, true);
            tip = push(pieces, piece);
        }
        if !self.close_bridge_run(depth, tip, next_rise, pieces) {
            return false;
        }
        let closing = pieces[tip].child(
            BlockPos::new(4, next_rise, 0),
            "bridge_end",
            heading.then(Rotation::Clockwise180),
            true,
        );
        tip = push(pieces, closing);
        pieces[tip].header.gen_depth = -1;
        true
    }

    /// The next piece of a bridge run: flat pieces keep the run level, while a steep or
    /// gentle stair piece drops the following pieces by the stair's rise. Draw order
    /// matters: the flat-or-stairs draw first, then the steep-or-gentle draw on stairs.
    fn next_bridge_step(&mut self, next_rise: &mut i32) -> (BlockPos, &'static str) {
        if self.random.next_boolean() {
            let step = (BlockPos::new(0, *next_rise, -4), "bridge_piece");
            *next_rise = 0;
            step
        } else {
            let step = if self.random.next_boolean() {
                (BlockPos::new(0, *next_rise, -4), "bridge_steep_stairs")
            } else {
                (BlockPos::new(0, *next_rise, -8), "bridge_gentle_stairs")
            };
            *next_rise = 4;
            step
        }
    }

    /// Ends a bridge run at its tip: the city's one ship when the depth-weighted draw
    /// allows it (its sideways and length draws follow, in that order), otherwise a house
    /// tower anchored ahead of the tip. False only when that house tower is refused.
    fn close_bridge_run(
        &mut self,
        depth: i32,
        tip: usize,
        next_rise: i32,
        pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        if !self.ship_created && self.random.next_int_bounded(10 - depth) == 0 {
            let ship_sideways = -8 + self.random.next_int_bounded(8);
            let ship_ahead = -70 + self.random.next_int_bounded(10);
            let heading = pieces[tip].rotation();
            let ship = pieces[tip].child(
                BlockPos::new(ship_sideways, next_rise, ship_ahead),
                "ship",
                heading,
                true,
            );
            push(pieces, ship);
            self.ship_created = true;
            true
        } else {
            let parent = pieces[tip].clone();
            let anchor = BlockPos::new(-3, next_rise + 1, -11);
            self.recursive_children(
                Section::HouseTower,
                depth + 1,
                &parent,
                Some(anchor),
                pieces,
            )
        }
    }

    /// `FAT_TOWER_GENERATOR`: a base, a middle piece, up to two more middle pieces each with
    /// bridges on random sides, and a top.
    fn fat_tower(
        &mut self,
        depth: i32,
        parent: &EndCityPiece,
        pieces: &mut Vec<EndCityPiece>,
    ) -> bool {
        let heading = parent.rotation();
        let mut tip = push(
            pieces,
            parent.child(BlockPos::new(-3, 4, -3), "fat_tower_base", heading, true),
        );
        let first_middle =
            pieces[tip].child(BlockPos::new(0, 4, 0), "fat_tower_middle", heading, true);
        tip = push(pieces, first_middle);
        let mut added_middles = 0;
        while added_middles < 2 && self.random.next_int_bounded(3) != 0 {
            tip = self.stack_fat_middle_and_grow_bridges(depth, tip, heading, pieces);
            added_middles += 1;
        }
        let top = pieces[tip].child(BlockPos::new(-2, 8, -2), "fat_tower_top", heading, true);
        push(pieces, top);
        true
    }

    /// Stacks one more middle piece on the tip, then grows a bridge from it on each side
    /// the per-side draw allows, in side order. Returns the new tip index.
    fn stack_fat_middle_and_grow_bridges(
        &mut self,
        depth: i32,
        tip: usize,
        heading: Rotation,
        pieces: &mut Vec<EndCityPiece>,
    ) -> usize {
        let middle = pieces[tip].child(BlockPos::new(0, 8, 0), "fat_tower_middle", heading, true);
        let tip = push(pieces, middle);
        for (turn, offset) in FAT_TOWER_BRIDGES {
            if self.random.next_boolean() {
                let bridge_end = pieces[tip].child(offset, "bridge_end", heading.then(turn), true);
                let start = push(pieces, bridge_end);
                let parent = pieces[start].clone();
                self.recursive_children(Section::TowerBridge, depth + 1, &parent, None, pieces);
            }
        }
        tip
    }
}

/// Whether a fresh piece collides with the earlier city: for each fresh piece, the
/// first earlier piece it box-hits counts, and the section is refused when that piece's
/// tag differs from the parent's.
fn hits_earlier_section(parent_tag: i32, earlier: &[EndCityPiece], fresh: &[EndCityPiece]) -> bool {
    fresh.iter().any(|candidate| {
        earlier
            .iter()
            .find(|existing| existing.header.bbox.intersects(&candidate.header.bbox))
            .is_some_and(|first_hit| first_hit.header.gen_depth != parent_tag)
    })
}

/// `makeSettings(overwrite, rotation)`: entities ignored, structure blocks (and air unless
/// the piece overwrites) ignored, rotated around zero.
fn settings(overwrite: bool, rotation: Rotation) -> PlaceSettings {
    PlaceSettings {
        ignore_entities: true,
        rotation,
        processors: vec![if overwrite {
            Processor::ignore_structure_blocks()
        } else {
            Processor::ignore_structure_blocks_and_air()
        }],
        ..PlaceSettings::default()
    }
}

/// `EndCityPiece`: one `end_city/` template.
#[derive(Debug, Clone)]
pub struct EndCityPiece {
    /// The common piece fields.
    pub header: PieceHeader,
    template: TemplatePiece,
    overwrite: bool,
}

impl EndCityPiece {
    /// The template `end_city/<name>` at `position`.
    ///
    /// # Panics
    ///
    /// When the built-in end city templates are missing from the data.
    #[allow(
        clippy::expect_used,
        reason = "the end city templates are built-in data"
    )]
    fn new(name: &str, position: BlockPos, rotation: Rotation, overwrite: bool) -> Self {
        let template = TemplatePiece {
            template_name: name.to_owned(),
            template: template(&format!("minecraft:end_city/{name}"))
                .expect("the end city templates are built in"),
            settings: settings(overwrite, rotation),
            position,
        };
        Self {
            header: template.header(END_CITY_PIECE, 0),
            template,
            overwrite,
        }
    }

    /// `addPiece(parent, offset, name, rotation, overwrite)`: the template `name` placed so
    /// that its origin is at `offset` from this piece's origin, in this piece's rotation.
    fn child(&self, offset: BlockPos, name: &str, rotation: Rotation, overwrite: bool) -> Self {
        let mut child = Self::new(name, self.template.position, rotation, overwrite);
        // `calculateConnectedPosition(parent, offset, child, ZERO)`: the child's own zero
        // stays at zero under its rotation around a zero pivot.
        let (dx, dy, dz) = transform_pos(
            (offset.x, offset.y, offset.z),
            Mirror::None,
            self.rotation(),
            (0, 0, 0),
        );
        child.move_by(dx, dy, dz);
        child
    }

    /// The template name after `end_city/` (`base_floor`).
    pub fn template_name(&self) -> &str {
        &self.template.template_name
    }

    /// `templatePosition`.
    pub const fn template_position(&self) -> BlockPos {
        self.template.position
    }

    /// The rotation the template is placed with.
    pub const fn rotation(&self) -> Rotation {
        self.template.settings.rotation
    }

    /// Whether the piece overwrites (places its air), the `OW` field.
    pub const fn overwrites(&self) -> bool {
        self.overwrite
    }
}

impl Piece for EndCityPiece {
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
        let rotation = self.rotation();
        // The templates hold no entities; the shulkers and the item frame come from markers.
        let _entities =
            self.template
                .post_process(&mut self.header, context, |marker, pos, context| {
                    handle_data_marker(marker, pos, rotation, context);
                });
    }

    fn save(&self, tag: &mut Compound) {
        self.template.save(tag);
        tag.insert("Rot", self.rotation().nbt_name());
        tag.insert("OW", self.overwrite);
    }
}

/// `handleDataMarker`: `Chest*` gives the chest below the marker the treasure loot table;
/// `Sentry*` spawns a shulker and `Elytra*` the ship's item frame, when the marker is in the
/// chunk being decorated.
fn handle_data_marker(
    label: &str,
    marker_pos: BlockPos,
    rotation: Rotation,
    post: &mut PostProcessContext<'_, '_>,
) {
    match marker_kind(label) {
        MarkerKind::ChestBelow => give_below_chest_its_loot(marker_pos, post),
        MarkerKind::Sentry if marker_reaches_actors(marker_pos, post) => {
            post.level.add_entity(sentry(marker_pos));
        }
        MarkerKind::ElytraFrame if marker_reaches_actors(marker_pos, post) => {
            add_elytra_frame(
                post.level,
                marker_pos,
                rotation.rotate_direction(Direction::South),
            );
        }
        _ => {}
    }
}

/// What an end city data marker asks for, from its label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerKind {
    /// A treasure chest in the cell below the marker.
    ChestBelow,
    /// A sentry shulker at the marker.
    Sentry,
    /// The ship's elytra item frame at the marker.
    ElytraFrame,
    /// Anything else, which places nothing.
    Unmarked,
}

fn marker_kind(label: &str) -> MarkerKind {
    if label.starts_with("Chest") {
        MarkerKind::ChestBelow
    } else if label.starts_with("Sentry") {
        MarkerKind::Sentry
    } else if label.starts_with("Elytra") {
        MarkerKind::ElytraFrame
    } else {
        MarkerKind::Unmarked
    }
}

/// Whether an actor marker fires here: inside the chunk being decorated and inside the
/// spawnable bounds.
fn marker_reaches_actors(marker_pos: BlockPos, post: &PostProcessContext<'_, '_>) -> bool {
    post.chunk_box.is_inside(marker_pos) && is_in_spawnable_bounds(marker_pos)
}

/// Gives the chest below a `Chest*` marker the treasure loot table, when that chest is
/// in the chunk being decorated.
fn give_below_chest_its_loot(marker_pos: BlockPos, post: &mut PostProcessContext<'_, '_>) {
    let chest_cell = offset(marker_pos, 0, -1, 0);
    if post.chunk_box.is_inside(chest_cell) {
        set_container_loot_table(post.level, post.random, chest_cell, TREASURE);
    }
}

/// `Level.isInSpawnableBounds`.
const fn is_in_spawnable_bounds(pos: BlockPos) -> bool {
    pos.y >= -20_000_000
        && pos.y < 20_000_000
        && pos.x >= -30_000_000
        && pos.z >= -30_000_000
        && pos.x < 30_000_000
        && pos.z < 30_000_000
}

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.into_iter().map(Tag::Double).collect())
}

/// The keys every entity save writes, at a fresh entity's values.
fn entity_base(id: &str, pos: (f64, f64, f64), yaw: f32) -> Compound {
    Compound::new()
        .with("id", id)
        .with("Pos", doubles([pos.0, pos.1, pos.2]))
        .with("Motion", doubles([0.0; 3]))
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(yaw), Tag::Float(0.0)]),
        )
        .with("Air", 300i16)
        .with("Fire", 0i16)
        .with("Invulnerable", false)
        .with("OnGround", false)
        .with("PortalCooldown", 0i32)
        .with("fall_distance", 0.0f64)
}

/// A sentry: a fresh shulker (`EntityType.create` without `finalizeSpawn`, so neither
/// persistent nor finalized) at the bottom centre of `pos`, attached to the floor, closed and
/// without colour.
///
/// Placed with `setPos` (not `snapTo`), the shulker keeps the yaw a living entity draws from
/// its own unseeded random when it is created (a turn in `[0, 2π)`, in radians as vanilla
/// stores it); Plank draws it from a random seeded by the position, so generation stays
/// deterministic.
fn sentry(pos: BlockPos) -> Compound {
    let centre = (
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let seed = [centre.0, centre.1, centre.2]
        .iter()
        .fold(0x0005_DEEC_E66Di64, |seed, value| {
            seed.wrapping_mul(31)
                .wrapping_add(value.to_bits().cast_signed())
        });
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's (float) Math.PI * 2"
    )]
    let yaw = Random::legacy(seed).next_float() * (std::f64::consts::TAU as f32);
    entity_base("minecraft:shulker", centre, yaw)
        .with("AbsorptionAmount", 0.0f32)
        .with("Brain", Compound::new().with("memories", Compound::new()))
        .with("DeathTime", 0i16)
        .with("FallFlying", false)
        .with("Health", 30.0f32)
        .with("HurtTime", 0i16)
        .with("attributes", Tag::List(Vec::new()))
        .with("current_impulse_context_reset_grace_time", 0i32)
        .with("CanPickUpLoot", false)
        .with("LeftHanded", false)
        .with("PersistenceRequired", false)
        .with("AttachFace", 0i8)
        .with("Peek", 0i8)
        .with("Color", 16i8)
}

/// The ship's item frame: hung on the block at `pos` facing `facing`, holding an elytra.
fn add_elytra_frame(level: &mut FeatureLevel<'_>, pos: BlockPos, facing: Direction) {
    level.add_entity(elytra_frame(pos, facing));
}

/// `new ItemFrame(level, pos, facing)` with an elytra (`setItem(elytra, false)`), as saved.
fn elytra_frame(pos: BlockPos, facing: Direction) -> Compound {
    // A hanging entity's position is the face of its block (a frame is 1/16 thick).
    let (step_x, step_z) = match facing {
        Direction::North => (0, -1),
        Direction::South => (0, 1),
        Direction::West => (-1, 0),
        Direction::East => (1, 0),
        _ => (0, 0),
    };
    let depth = 0.5 - 1.0 / 32.0;
    let centre = (
        f64::from(pos.x) + 0.5 - f64::from(step_x) * depth,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5 - f64::from(step_z) * depth,
    );
    // `getYRot` of a horizontal hanging entity: the direction's 2D value times 90.
    #[allow(clippy::cast_precision_loss, reason = "0 to 270")]
    let yaw = (data_2d(facing).max(0) * 90) as f32;
    let facing_id: i8 = match facing {
        Direction::Down => 0,
        Direction::Up => 1,
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
    };
    entity_base("minecraft:item_frame", centre, yaw)
        .with("block_pos", Tag::IntArray(vec![pos.x, pos.y, pos.z]))
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:elytra")
                .with("count", 1i32),
        )
        .with("ItemRotation", 0i8)
        .with("ItemDropChance", 1.0f32)
        .with("Facing", facing_id)
        .with("Invisible", false)
        .with("Fixed", false)
}
