//! `huge_fungus` (`HugeFungusFeature`): crimson and warped fungi, generated in the nether or
//! planted (grown by bone meal).
//!
//! On its base block (else nothing): a height of 4..=13, doubled one time in twelve; unless
//! planted, nothing when the origin's Y plus the height plus one reaches the generator depth,
//! and one time in about seventeen (`nextFloat() < 0.06`) a huge fungus with a 3×3 stem. The
//! origin becomes air (flags 260), then the stem, then the hat.
//!
//! A planted fungus breaks what is in its way where the block below is not air
//! (`destroyBlock`); here that only empties the block (its fluid's block, flags 3): no item
//! drops and no break event.

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, UPDATE_ALL, UPDATE_CLIENTS, offset};
use super::super::predicate::BlockPredicate;
use super::super::provider::{block_state, with_property};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{bool_or, default_state, field, is_air, name, predicate};
use crate::random::Random;

/// `Block.UPDATE_NONE` (260): the origin cleared before the stem.
const UPDATE_NONE: u32 = 260;

/// One cap cell: where it is, where it sits in the cap, and the cap's measures.
#[derive(Debug, Clone, Copy)]
struct CapCell {
    at: BlockPos,
    dx: i32,
    dz: i32,
    half: i32,
    level: i32,
    base: i32,
    height: i32,
    vines: bool,
}

/// A compiled huge fungus.
#[derive(Debug)]
pub(super) struct HugeFungus {
    base: u16,
    stem: u16,
    hat: u16,
    decor: u16,
    replaceable: BlockPredicate,
    planted: bool,
}

fn state_field(object: &Map<String, Value>, key: &str) -> Result<u16, FeatureError> {
    block_state(field(object, key)?).ok_or_else(|| invalid(format!("bad block state in {key}")))
}

impl HugeFungus {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            base: state_field(object, "valid_base_block")?,
            stem: state_field(object, "stem_state")?,
            hat: state_field(object, "hat_state")?,
            decor: state_field(object, "decor_state")?,
            replaceable: predicate(object, "replaceable_blocks")?,
            planted: bool_or(object, "planted", false)?,
        })
    }

    /// `isReplaceable`: a replaceable block, or (for the stem) one the predicate accepts.
    fn is_replaceable(&self, level: &FeatureLevel<'_>, pos: BlockPos, plants: bool) -> bool {
        let replaceable = plank_data::physics::block_of_state(level.block(pos))
            .is_some_and(|block| block.replaceable);
        replaceable || (plants && self.replaceable.test(level, pos))
    }

    /// `destroyBlock(pos, true)` where the block below is not air (planted only).
    fn break_in_the_way(level: &mut FeatureLevel<'_>, pos: BlockPos) {
        if is_air(level.block(offset(pos, 0, -1, 0))) {
            return;
        }
        let state = level.block(pos);
        if !is_air(state) {
            level.set_block(pos, plank_game::world::fluid_block(state), UPDATE_ALL);
        }
    }

    /// The stem height and whether the stem is wide, or `None` when a wild fungus would reach
    /// the build ceiling. Draw order matters: height, doubling, then width.
    fn draw_shape(&self, random: &mut Random, root_y: i32, ceiling: i32) -> Option<(i32, bool)> {
        let stem_height = sometimes_doubled(random, (4, 13), 12);
        // A planted fungus ignores the ceiling and never grows wide.
        if self.planted {
            return Some((stem_height, false));
        }
        if root_y + stem_height + 1 >= ceiling {
            return None;
        }
        Some((stem_height, random.next_float() < 0.06))
    }

    fn place_stem(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        stem_base: BlockPos,
        stem_height: i32,
        wide_stem: bool,
    ) {
        let stem_half_width = i32::from(wide_stem);
        for side_x in -stem_half_width..=stem_half_width {
            for side_z in -stem_half_width..=stem_half_width {
                let outer_corner =
                    wide_stem && side_x.abs() == stem_half_width && side_z.abs() == stem_half_width;
                let column_base = offset(stem_base, side_x, 0, side_z);
                self.fill_stem_column(level, random, (column_base, stem_height, outer_corner));
            }
        }
    }

    /// One stem column: climb from its base, skipping cells the stem cannot
    /// replace; a planted stem clears the obstruction below first, an
    /// unplanted wide stem grows its outer corners only sometimes.
    fn fill_stem_column(
        &self,
        feature_level: &mut FeatureLevel<'_>,
        draw_source: &mut Random,
        frame: (BlockPos, i32, bool),
    ) {
        let (column_base, stem_height, outer_corner) = frame;
        let mut cell = column_base;
        let mut remaining = stem_height;
        while remaining > 0 {
            if self.is_replaceable(feature_level, cell, true) {
                match (self.planted, outer_corner) {
                    (true, _) => {
                        Self::break_in_the_way(feature_level, cell);
                        feature_level.set_block(cell, self.stem, UPDATE_ALL);
                    }
                    (false, true) => {
                        if draw_source.next_float() < 0.1 {
                            feature_level.set_block(cell, self.stem, UPDATE_ALL);
                        }
                    }
                    (false, false) => {
                        feature_level.set_block(cell, self.stem, UPDATE_ALL);
                    }
                }
            }
            remaining -= 1;
            cell = offset(cell, 0, 1, 0);
        }
    }

    fn build_cap(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        stem_height: i32,
        wide_stem: bool,
    ) {
        let vines_grow = name(self.hat) == "minecraft:nether_wart_block";
        let cap_thickness = (random.next_int_bounded(1 + stem_height / 3) + 5).min(stem_height);
        let cap_base = stem_height - cap_thickness;
        let mut level_offset = cap_base;
        while level_offset <= stem_height {
            let frame = (
                origin,
                level_offset,
                cap_base,
                cap_thickness,
                stem_height,
                wide_stem,
                vines_grow,
            );
            self.dress_cap_level(level, random, frame);
            level_offset += 1;
        }
    }

    fn dress_cap_level(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        frame: (BlockPos, i32, i32, i32, i32, bool, bool),
    ) {
        let (origin, level_offset, cap_base, cap_thickness, stem_height, wide_stem, vines_grow) =
            frame;
        // Draw order matters: one bounded draw per cap level, before the width adjustments.
        let mut half_width =
            2 - i32::from(level_offset >= stem_height - random.next_int_bounded(3));
        if cap_thickness > 8 && level_offset < cap_base + 4 {
            half_width = 3;
        }
        if wide_stem {
            half_width += 1;
        }
        for dx in -half_width..=half_width {
            for dz in -half_width..=half_width {
                let cell = CapCell {
                    at: offset(origin, dx, level_offset, dz),
                    dx,
                    dz,
                    half: half_width,
                    level: level_offset,
                    base: cap_base,
                    height: stem_height,
                    vines: vines_grow,
                };
                self.dress_cap_cell(level, random, cell);
            }
        }
    }

    fn dress_cap_cell(&self, level: &mut FeatureLevel<'_>, random: &mut Random, cell: CapCell) {
        let pos = cell.at;
        let touches_x = cell.dx == -cell.half || cell.dx == cell.half;
        let touches_z = cell.dz == -cell.half || cell.dz == cell.half;
        let sheltered = !touches_x && !touches_z && cell.level != cell.height;
        let at_corner = touches_x && touches_z;
        let near_base = cell.level < cell.base + 3;
        if !self.is_replaceable(level, pos, false) {
            return;
        }
        if self.planted {
            Self::break_in_the_way(level, pos);
        }
        if near_base {
            if !sheltered {
                self.place_drop_block(level, random, pos, cell.vines);
            }
        } else if sheltered {
            let vine = if cell.vines { 0.1 } else { 0.0 };
            self.place_hat_block(level, random, pos, 0.1, 0.2, vine);
        } else if at_corner {
            let vine = if cell.vines { 0.083 } else { 0.0 };
            self.place_hat_block(level, random, pos, 0.01, 0.7, vine);
        } else {
            let vine = if cell.vines { 0.07 } else { 0.0 };
            self.place_hat_block(level, random, pos, 5.0e-4, 0.98, vine);
        }
    }

    fn place_hat_block(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        decor: f32,
        hat: f32,
        vines: f32,
    ) {
        if random.next_float() < decor {
            level.set_block(pos, self.decor, UPDATE_ALL);
        } else if random.next_float() < hat {
            level.set_block(pos, self.hat, UPDATE_ALL);
            if random.next_float() < vines {
                place_vines(level, random, pos);
            }
        }
    }

    fn place_drop_block(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        vines: bool,
    ) {
        let below = level.block(offset(pos, 0, -1, 0));
        if name(below) == name(self.hat) {
            level.set_block(pos, self.hat, UPDATE_ALL);
        } else if f64::from(random.next_float()) < 0.15 {
            level.set_block(pos, self.hat, UPDATE_ALL);
            if vines && random.next_int_bounded(11) == 0 {
                place_vines(level, random, pos);
            }
        }
    }
}

/// `tryPlaceWeepingVines` below a hat block: a column of 1..=5 (doubled one time in seven)
/// weeping vines ending in a head of age 23..=25.
fn place_vines(level: &mut FeatureLevel<'_>, random: &mut Random, hat: BlockPos) {
    let mut pos = offset(hat, 0, -1, 0);
    if !is_air(level.block(pos)) {
        return;
    }
    let goal = sometimes_doubled(random, (1, 5), 7);
    for height in 0..=goal {
        if is_air(level.block(pos)) {
            if height == goal || !is_air(level.block(offset(pos, 0, -1, 0))) {
                let age = random.next_int_in_range(23, 25).to_string();
                let head = with_property(default_state("minecraft:weeping_vines"), "age", &age);
                level.set_block(pos, head, UPDATE_CLIENTS);
                break;
            }
            level.set_block(
                pos,
                default_state("minecraft:weeping_vines_plant"),
                UPDATE_CLIENTS,
            );
        }
        pos = offset(pos, 0, -1, 0);
    }
}

/// A length drawn in `low..=high`, then doubled on a one in `rarity` draw.
fn sometimes_doubled(random: &mut Random, (low, high): (i32, i32), rarity: i32) -> i32 {
    let length = random.next_int_in_range(low, high);
    if random.next_int_bounded(rarity) == 0 {
        length * 2
    } else {
        length
    }
}

impl Placer for HugeFungus {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if name(level.block(offset(origin, 0, -1, 0))) != name(self.base) {
            return false;
        }
        let ceiling = context.heights.height;
        let Some((stem_height, wide_stem)) = self.draw_shape(random, origin.y, ceiling) else {
            return false;
        };
        level.set_block(origin, 0, UPDATE_NONE);
        self.place_stem(level, random, origin, stem_height, wide_stem);
        self.build_cap(level, random, origin, stem_height, wide_stem);
        true
    }
}
