//! Foliage placers (`FoliagePlacer` and its twelve vanilla kinds).

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::super::level::FeatureLevel;
use super::super::provider::{IntProvider, property, with_property};
use super::{
    FeatureError, HORIZONTAL, Obj, Tree, TreeSets, clockwise, floor_f, invalid, is_water_source,
    manhattan, off, rel, steps, valid_tree_pos,
};
use crate::random::Random;

/// `FoliagePlacer.FoliageAttachment`.
#[derive(Debug, Clone, Copy)]
pub(super) struct Attachment {
    pub(super) pos: BlockPos,
    pub(super) radius_offset: i32,
    pub(super) height_offset: i32,
    pub(super) double_trunk: bool,
}

impl Attachment {
    pub(super) const fn new(pos: BlockPos, radius_offset: i32, double_trunk: bool) -> Self {
        Self {
            pos,
            radius_offset,
            height_offset: 0,
            double_trunk,
        }
    }
}

#[derive(Debug, Clone)]
enum Kind {
    Blob {
        height: i32,
    },
    Bush {
        height: i32,
    },
    Fancy {
        height: i32,
    },
    Spruce {
        trunk_height: IntProvider,
    },
    Pine {
        height: IntProvider,
    },
    Acacia,
    MegaJungle {
        height: i32,
    },
    MegaPine {
        crown_height: IntProvider,
    },
    DarkOak,
    RandomSpread {
        foliage_height: IntProvider,
        attempts: i32,
    },
    Cherry {
        height: IntProvider,
        wide_bottom_layer_hole_chance: f32,
        corner_hole_chance: f32,
        hanging_leaves_chance: f32,
        hanging_leaves_extension_chance: f32,
    },
    Poplar {
        height: IntProvider,
        side_hole_chance: f32,
    },
}

/// `FoliagePlacer`.
#[derive(Debug, Clone)]
pub(super) struct FoliagePlacer {
    radius: IntProvider,
    offset: IntProvider,
    kind: Kind,
}

impl FoliagePlacer {
    pub(super) fn decode(value: Obj<'_>) -> Result<Self, FeatureError> {
        let kind = match value.kind()? {
            "blob_foliage_placer" => Kind::Blob {
                height: value.int("height")?,
            },
            "bush_foliage_placer" => Kind::Bush {
                height: value.int("height")?,
            },
            "fancy_foliage_placer" => Kind::Fancy {
                height: value.int("height")?,
            },
            "spruce_foliage_placer" => Kind::Spruce {
                trunk_height: value.int_provider("trunk_height")?,
            },
            "pine_foliage_placer" => Kind::Pine {
                height: value.int_provider("height")?,
            },
            "acacia_foliage_placer" => Kind::Acacia,
            "jungle_foliage_placer" => Kind::MegaJungle {
                height: value.int("height")?,
            },
            "mega_pine_foliage_placer" => Kind::MegaPine {
                crown_height: value.int_provider("crown_height")?,
            },
            "dark_oak_foliage_placer" => Kind::DarkOak,
            "random_spread_foliage_placer" => Kind::RandomSpread {
                foliage_height: value.int_provider("foliage_height")?,
                attempts: value.int("leaf_placement_attempts")?,
            },
            "cherry_foliage_placer" => Kind::Cherry {
                height: value.int_provider("height")?,
                wide_bottom_layer_hole_chance: value.float("wide_bottom_layer_hole_chance")?,
                corner_hole_chance: value.float("corner_hole_chance")?,
                hanging_leaves_chance: value.float("hanging_leaves_chance")?,
                hanging_leaves_extension_chance: value.float("hanging_leaves_extension_chance")?,
            },
            "poplar_foliage_placer" => Kind::Poplar {
                height: value.int_provider("height")?,
                side_hole_chance: value.float("side_hole_chance")?,
            },
            other => return Err(invalid(format!("unknown foliage placer '{other}'"))),
        };
        Ok(Self {
            radius: value.int_provider("radius")?,
            offset: value.int_provider("offset")?,
            kind,
        })
    }

    /// `foliageHeight`.
    pub(super) fn foliage_height(&self, random: &mut Random, tree_height: i32) -> i32 {
        match &self.kind {
            Kind::Blob { height }
            | Kind::Bush { height }
            | Kind::Fancy { height }
            | Kind::MegaJungle { height } => *height,
            Kind::Spruce { trunk_height } => 4.max(tree_height - trunk_height.sample(random)),
            Kind::Pine { height } | Kind::Cherry { height, .. } | Kind::Poplar { height, .. } => {
                height.sample(random)
            }
            Kind::MegaPine { crown_height } => crown_height.sample(random),
            Kind::RandomSpread { foliage_height, .. } => foliage_height.sample(random),
            Kind::Acacia => 0,
            Kind::DarkOak => 4,
        }
    }

    /// `foliageRadius`.
    pub(super) fn foliage_radius(&self, random: &mut Random, trunk_height: i32) -> i32 {
        let radius = self.radius.sample(random);
        if matches!(self.kind, Kind::Pine { .. }) {
            radius + random.next_int_bounded((trunk_height + 1).max(1))
        } else {
            radius
        }
    }

    /// The public `createFoliage`: samples the offset, then places.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla method")]
    #[allow(clippy::too_many_lines, reason = "one arm per vanilla placer")]
    pub(super) fn create_foliage(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        tree: &Tree,
        _tree_height: i32,
        att: &Attachment,
        foliage_height: i32,
        leaf_radius: i32,
    ) {
        let offset = self.offset.sample(random);
        let mut p = Placement {
            level,
            sets,
            random,
            tree,
            placer: self,
        };
        let double = att.double_trunk;
        match &self.kind {
            Kind::Blob { .. } => {
                let fh = foliage_height + att.height_offset;
                let mut yo = offset;
                while yo >= offset - fh {
                    let radius = (leaf_radius + att.radius_offset - 1 - yo / 2).max(0);
                    p.row(att.pos, radius, yo, double);
                    yo -= 1;
                }
            }
            Kind::Bush { .. } => {
                let fh = foliage_height + att.height_offset;
                let mut yo = offset;
                while yo >= offset - fh {
                    let radius = leaf_radius + att.radius_offset - 1 - yo;
                    p.row(att.pos, radius, yo, double);
                    yo -= 1;
                }
            }
            Kind::Fancy { .. } => {
                let mut yo = offset;
                while yo >= offset - foliage_height {
                    let radius =
                        leaf_radius + i32::from(yo != offset && yo != offset - foliage_height);
                    p.row(att.pos, radius, yo, double);
                    yo -= 1;
                }
            }
            Kind::Spruce { .. } => {
                let mut radius = p.random.next_int_bounded(2);
                let mut max_radius = 1;
                let mut min_radius = 0;
                let fh = foliage_height + att.height_offset;
                let mut yo = offset;
                while yo >= -fh {
                    p.row(att.pos, radius, yo, double);
                    if radius >= max_radius {
                        radius = min_radius;
                        min_radius = 1;
                        max_radius = (max_radius + 1).min(leaf_radius + att.radius_offset);
                    } else {
                        radius += 1;
                    }
                    yo -= 1;
                }
            }
            Kind::Pine { .. } => {
                let mut radius = 0;
                let fh = foliage_height + att.height_offset;
                let mut yo = offset;
                while yo >= offset - fh {
                    p.row(att.pos, radius, yo, double);
                    if radius >= 1 && yo == offset - fh + 1 {
                        radius -= 1;
                    } else if radius < leaf_radius + att.radius_offset {
                        radius += 1;
                    }
                    yo -= 1;
                }
            }
            Kind::Acacia => {
                let pos = off(att.pos, 0, offset, 0);
                let fh = foliage_height + att.height_offset;
                p.row(pos, leaf_radius + att.radius_offset, -1 - fh, double);
                p.row(pos, leaf_radius - 1, -fh, double);
                p.row(pos, leaf_radius + att.radius_offset - 1, 0, double);
            }
            Kind::MegaJungle { .. } => {
                let leaf_height = if double {
                    foliage_height
                } else {
                    1 + p.random.next_int_bounded(2)
                } + att.height_offset;
                let mut yo = offset;
                while yo >= offset - leaf_height {
                    let radius = leaf_radius + att.radius_offset + 1 - yo;
                    p.row(att.pos, radius, yo, double);
                    yo -= 1;
                }
            }
            Kind::MegaPine { .. } => {
                let pos = att.pos;
                let mut prev = 0;
                let fh = foliage_height + att.height_offset;
                let mut yy = pos.y - fh + offset;
                while yy <= pos.y + offset {
                    let yo = pos.y - yy;
                    #[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
                    let smooth =
                        leaf_radius + att.radius_offset + floor_f(yo as f32 / fh as f32 * 3.5f32);
                    let jagged = if yo > 0 && smooth == prev && (yy & 1) == 0 {
                        smooth + 1
                    } else {
                        smooth
                    };
                    p.row(BlockPos::new(pos.x, yy, pos.z), jagged, 0, double);
                    prev = smooth;
                    yy += 1;
                }
            }
            Kind::DarkOak => {
                let pos = off(att.pos, 0, offset, 0);
                if double {
                    p.row(pos, leaf_radius + 2, -1, double);
                    p.row(pos, leaf_radius + 3, 0, double);
                    p.row(pos, leaf_radius + 2, 1, double);
                    if p.random.next_boolean() {
                        p.row(pos, leaf_radius, 2, double);
                    }
                } else {
                    p.row(pos, leaf_radius + 2, -1, double);
                    p.row(pos, leaf_radius + 1, 0, double);
                }
            }
            Kind::RandomSpread { attempts, .. } => {
                for _ in 0..*attempts {
                    let dx = p.random.next_int_bounded(leaf_radius)
                        - p.random.next_int_bounded(leaf_radius);
                    let dy = p.random.next_int_bounded(foliage_height)
                        - p.random.next_int_bounded(foliage_height);
                    let dz = p.random.next_int_bounded(leaf_radius)
                        - p.random.next_int_bounded(leaf_radius);
                    p.leaf(off(att.pos, dx, dy, dz));
                }
            }
            Kind::Cherry {
                hanging_leaves_chance,
                hanging_leaves_extension_chance,
                ..
            } => {
                let pos = off(att.pos, 0, offset, 0);
                let radius = leaf_radius + att.radius_offset - 1;
                let fh = foliage_height + att.height_offset;
                p.row(pos, radius - 2, fh - 3, double);
                p.row(pos, radius - 1, fh - 4, double);
                let mut y = fh - 5;
                while y >= 0 {
                    p.row(pos, radius, y, double);
                    y -= 1;
                }
                p.row_hanging(
                    pos,
                    radius,
                    -1,
                    double,
                    *hanging_leaves_chance,
                    *hanging_leaves_extension_chance,
                );
                p.row_hanging(
                    pos,
                    radius - 1,
                    -2,
                    double,
                    *hanging_leaves_chance,
                    *hanging_leaves_extension_chance,
                );
            }
            Kind::Poplar { .. } => {
                let pos = off(att.pos, 0, offset, 0);
                let radius = leaf_radius + att.radius_offset - 1;
                let flip = p.random.next_boolean();
                let fh = foliage_height + att.height_offset;
                p.poplar_row(pos, radius - 2, fh - 1, double, fh, flip);
                p.poplar_row(pos, radius - 1, fh - 2, double, fh, flip);
                p.poplar_row(pos, radius - 1, fh - 3, double, fh, flip);
                let mut y = fh - 4;
                while y >= 1 {
                    p.poplar_row(pos, radius, y, double, fh, flip);
                    y -= 1;
                }
                p.poplar_logs(pos, radius, fh - 4, double, fh, flip);
                p.poplar_row(pos, radius - 1, 0, double, fh, flip);
                p.poplar_row(pos, (radius - 2).clamp(1, 2), -1, double, fh, flip);
            }
        }
    }

    /// `shouldSkipLocation` (unsigned distances).
    #[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
    fn skip(
        &self,
        random: &mut Random,
        dx: i32,
        y: i32,
        dz: i32,
        radius: i32,
        double: bool,
    ) -> bool {
        match &self.kind {
            Kind::Blob { .. } => {
                dx == radius && dz == radius && (random.next_int_bounded(2) == 0 || y == 0)
            }
            Kind::Bush { .. } => dx == radius && dz == radius && random.next_int_bounded(2) == 0,
            Kind::Fancy { .. } => {
                let a = dx as f32 + 0.5f32;
                let b = dz as f32 + 0.5f32;
                a * a + b * b > (radius * radius) as f32
            }
            Kind::Spruce { .. } | Kind::Pine { .. } => dx == radius && dz == radius && radius > 0,
            Kind::Acacia => {
                if y == 0 {
                    (dx > 1 || dz > 1) && dx != 0 && dz != 0
                } else {
                    dx == radius && dz == radius && radius > 0
                }
            }
            Kind::MegaJungle { .. } | Kind::MegaPine { .. } => {
                if dx + dz >= 7 {
                    true
                } else {
                    dx * dx + dz * dz > radius * radius
                }
            }
            Kind::DarkOak => {
                if y == -1 && !double {
                    dx == radius && dz == radius
                } else if y == 1 {
                    dx + dz > radius * 2 - 2
                } else {
                    false
                }
            }
            Kind::RandomSpread { .. } | Kind::Poplar { .. } => false,
            Kind::Cherry {
                wide_bottom_layer_hole_chance,
                corner_hole_chance,
                ..
            } => {
                if y == -1
                    && (dx == radius || dz == radius)
                    && random.next_float() < *wide_bottom_layer_hole_chance
                {
                    return true;
                }
                let corner = dx == radius && dz == radius;
                if radius > 2 {
                    corner
                        || (dx + dz > radius * 2 - 2 && random.next_float() < *corner_hole_chance)
                } else {
                    corner && random.next_float() < *corner_hole_chance
                }
            }
        }
    }

    /// `shouldSkipLocationSigned`.
    fn skip_signed(
        &self,
        random: &mut Random,
        dx: i32,
        y: i32,
        dz: i32,
        radius: i32,
        double: bool,
    ) -> bool {
        if matches!(self.kind, Kind::DarkOak)
            && y == 0
            && double
            && (dx == -radius || dx >= radius)
            && (dz == -radius || dz >= radius)
        {
            return true;
        }
        let (mdx, mdz) = if double {
            (dx.abs().min((dx - 1).abs()), dz.abs().min((dz - 1).abs()))
        } else {
            (dx.abs(), dz.abs())
        };
        self.skip(random, mdx, y, mdz, radius, double)
    }

    fn poplar_side_hole(&self) -> f32 {
        match self.kind {
            Kind::Poplar {
                side_hole_chance, ..
            } => side_hole_chance,
            _ => 0.0,
        }
    }
}

/// The state shared by the rows of one `createFoliage` call.
struct Placement<'p, 'l, 'a> {
    level: &'p mut FeatureLevel<'l>,
    sets: &'p mut TreeSets,
    random: &'p mut Random,
    tree: &'a Tree,
    placer: &'a FoliagePlacer,
}

impl Placement<'_, '_, '_> {
    /// `tryPlaceLeaf`.
    fn leaf(&mut self, pos: BlockPos) -> bool {
        let persistent = property(self.level.block(pos), "persistent") == Some("true");
        if persistent || !valid_tree_pos(self.level, pos) {
            return false;
        }
        let mut state = self
            .tree
            .foliage_provider
            .state(self.level, self.random, pos);
        if property(state, "waterlogged").is_some() {
            let water = is_water_source(self.level, pos);
            state = with_property(state, "waterlogged", if water { "true" } else { "false" });
        }
        self.sets.set_foliage(self.level, pos, state);
        true
    }

    /// `placeLeavesRow`.
    fn row(&mut self, origin: BlockPos, radius: i32, y: i32, double: bool) {
        let extra = i32::from(double);
        for dx in -radius..=radius + extra {
            for dz in -radius..=radius + extra {
                if !self
                    .placer
                    .skip_signed(self.random, dx, y, dz, radius, double)
                {
                    self.leaf(off(origin, dx, y, dz));
                }
            }
        }
    }

    /// `placeLeavesRowWithHangingLeavesBelow`.
    fn row_hanging(
        &mut self,
        origin: BlockPos,
        radius: i32,
        y: i32,
        double: bool,
        chance: f32,
        extension_chance: f32,
    ) {
        self.row(origin, radius, y, double);
        let extra = i32::from(double);
        let log_pos = off(origin, 0, -1, 0);
        for along in HORIZONTAL {
            let to_edge = clockwise(along);
            let (ex, _, ez) = steps(to_edge);
            let positive = ex > 0 || ez > 0;
            let offset_to_edge = if positive { radius + extra } else { radius };
            let mut pos = rel(
                rel(off(origin, 0, y - 1, 0), to_edge, offset_to_edge),
                along,
                -radius,
            );
            let mut offset_along = -radius;
            while offset_along < radius + extra {
                let above = self.sets.foliage.contains(off(pos, 0, 1, 0));
                if above && self.extension(chance, log_pos, pos) {
                    self.extension(extension_chance, log_pos, off(pos, 0, -1, 0));
                }
                offset_along += 1;
                pos = rel(pos, along, 1);
            }
        }
    }

    /// `tryPlaceExtension`.
    fn extension(&mut self, chance: f32, log_pos: BlockPos, pos: BlockPos) -> bool {
        if manhattan(pos, log_pos) >= 7 {
            return false;
        }
        if self.random.next_float() > chance {
            return false;
        }
        self.leaf(pos)
    }

    /// `PoplarFoliagePlacer.placeLeavesRow`.
    fn poplar_row(
        &mut self,
        origin: BlockPos,
        radius: i32,
        y: i32,
        double: bool,
        fh: i32,
        flip: bool,
    ) {
        let extra = i32::from(double);
        let side_hole = self.placer.poplar_side_hole();
        for dx in -radius..=radius + extra {
            for dz in -radius..=radius + extra {
                let partial = poplar_partial(fh, y);
                let cut = poplar_corner_cut(dx, dz, radius, partial, flip);
                let (adx, adz) = (dx.abs(), dz.abs());
                let edge = adx == radius || adz == radius;
                let skip = if partial && edge {
                    true
                } else {
                    let additional = i32::from(self.random.next_float() <= side_hole);
                    !poplar_rhombus(radius, adx, adz, cut, additional)
                };
                if !skip {
                    self.leaf(off(origin, dx, y, dz));
                }
            }
        }
    }

    /// `PoplarFoliagePlacer.replaceLeavesWithLog`.
    fn poplar_logs(
        &mut self,
        origin: BlockPos,
        radius: i32,
        y: i32,
        double: bool,
        fh: i32,
        flip: bool,
    ) {
        let extra = i32::from(double);
        for dx in -radius..=radius + extra {
            for dz in -radius..=radius + extra {
                let (adx, adz) = (dx.abs(), dz.abs());
                let cut = poplar_corner_cut(dx, dz, radius, poplar_partial(fh, y), flip);
                if poplar_rhombus(radius, adx, adz, cut, 2)
                    && ((adz == 0 && radius - adx >= 4) || (adx == 0 && radius - adz >= 4))
                {
                    let pos = off(origin, dx, y, dz);
                    let foliage = self
                        .tree
                        .foliage_provider
                        .state(self.level, self.random, pos);
                    if self.level.block(pos) == foliage {
                        let axis = if adz == 0 { "x" } else { "z" };
                        let state = self.tree.trunk_provider.state(self.level, self.random, pos);
                        self.sets
                            .set_foliage(self.level, pos, with_property(state, "axis", axis));
                    }
                }
            }
        }
    }
}

fn poplar_partial(fh: i32, y: i32) -> bool {
    fh - 1 == y || fh - 2 == y
}

fn poplar_corner_cut(dx: i32, dz: i32, radius: i32, partial: bool, flip: bool) -> i32 {
    let small = if flip {
        (dx > 0 && dz > 0) || (dz < 0 && dx < 0)
    } else {
        (dx > 0 && dz < 0) || (dz > 0 && dx < 0)
    };
    if small {
        radius - 1
    } else if partial {
        radius + 1
    } else {
        radius
    }
}

fn poplar_rhombus(radius: i32, adx: i32, adz: i32, cut: i32, additional: i32) -> bool {
    adx + adz <= radius * 2 - (cut + additional)
}
