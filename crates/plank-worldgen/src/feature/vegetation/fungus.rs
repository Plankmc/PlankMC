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

    fn place_stem(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        height: i32,
        huge: bool,
    ) {
        let radius = i32::from(huge);
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let corner = huge && dx.abs() == radius && dz.abs() == radius;
                for dy in 0..height {
                    let pos = offset(origin, dx, dy, dz);
                    if !self.is_replaceable(level, pos, true) {
                        continue;
                    }
                    if self.planted {
                        Self::break_in_the_way(level, pos);
                        level.set_block(pos, self.stem, UPDATE_ALL);
                    } else if corner {
                        if random.next_float() < 0.1 {
                            level.set_block(pos, self.stem, UPDATE_ALL);
                        }
                    } else {
                        level.set_block(pos, self.stem, UPDATE_ALL);
                    }
                }
            }
        }
    }

    fn place_hat(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        height: i32,
        huge: bool,
    ) {
        let vines = name(self.hat) == "minecraft:nether_wart_block";
        let hat_height = (random.next_int_bounded(1 + height / 3) + 5).min(height);
        let start = height - hat_height;
        for dy in start..=height {
            let mut radius = if dy < height - random.next_int_bounded(3) {
                2
            } else {
                1
            };
            if hat_height > 8 && dy < start + 4 {
                radius = 3;
            }
            if huge {
                radius += 1;
            }
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let edge_x = dx == -radius || dx == radius;
                    let edge_z = dz == -radius || dz == radius;
                    let inside = !edge_x && !edge_z && dy != height;
                    let corner = edge_x && edge_z;
                    let bottom = dy < start + 3;
                    let pos = offset(origin, dx, dy, dz);
                    if !self.is_replaceable(level, pos, false) {
                        continue;
                    }
                    if self.planted {
                        Self::break_in_the_way(level, pos);
                    }
                    if bottom {
                        if !inside {
                            self.place_drop_block(level, random, pos, vines);
                        }
                    } else if inside {
                        let vine = if vines { 0.1 } else { 0.0 };
                        self.place_hat_block(level, random, pos, 0.1, 0.2, vine);
                    } else if corner {
                        let vine = if vines { 0.083 } else { 0.0 };
                        self.place_hat_block(level, random, pos, 0.01, 0.7, vine);
                    } else {
                        let vine = if vines { 0.07 } else { 0.0 };
                        self.place_hat_block(level, random, pos, 5.0e-4, 0.98, vine);
                    }
                }
            }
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
    let mut goal = random.next_int_between(1, 5);
    if random.next_int_bounded(7) == 0 {
        goal *= 2;
    }
    for height in 0..=goal {
        if is_air(level.block(pos)) {
            if height == goal || !is_air(level.block(offset(pos, 0, -1, 0))) {
                let age = random.next_int_between(23, 25).to_string();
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
        let mut height = random.next_int_between(4, 13);
        if random.next_int_bounded(12) == 0 {
            height *= 2;
        }
        if !self.planted && origin.y + height + 1 >= context.heights.height {
            return false;
        }
        let huge = !self.planted && random.next_float() < 0.06;
        level.set_block(origin, 0, UPDATE_NONE);
        self.place_stem(level, random, origin, height, huge);
        self.place_hat(level, random, origin, height, huge);
        true
    }
}
