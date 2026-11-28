//! `minecraft:lake` (vanilla `LakeFeature`): a blob of fluid with an air cap and a barrier
//! shell, carved out of a 16×8×16 box.

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, offset};
use super::super::predicate::BlockPredicate;
use super::super::provider::BlockStateProvider;
use super::super::underground::mark_above_for_post_processing;
use super::super::{FeatureContext, FeatureError, Placer};
use super::{Object, fluid_of, is_air, is_liquid, is_solid, known, provider_field, required, wrap};
use crate::random::Random;

#[derive(Debug)]
pub(super) struct Lake {
    fluid: BlockStateProvider,
    barrier: BlockStateProvider,
    can_place_feature: BlockPredicate,
    can_replace_with_air_or_fluid: BlockPredicate,
    can_replace_with_barrier: BlockPredicate,
}

impl Lake {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        let predicate = |name: &str| {
            BlockPredicate::decode(required(object, name)?).map_err(|error| wrap(&error))
        };
        Ok(Self {
            fluid: provider_field(object, "fluid")?,
            barrier: provider_field(object, "barrier")?,
            can_place_feature: predicate("can_place_feature")?,
            can_replace_with_air_or_fluid: predicate("can_replace_with_air_or_fluid")?,
            can_replace_with_barrier: predicate("can_replace_with_barrier")?,
        })
    }
}

/// The index of `(x, y, z)` in the 16×8×16 grid.
const fn cell(x: usize, y: usize, z: usize) -> usize {
    (x * 16 + z) * 8 + y
}

/// Whether the cell is outside the blob but touches it on a face.
fn is_edge(grid: &[bool; 2048], x: usize, y: usize, z: usize) -> bool {
    !grid[cell(x, y, z)]
        && (x < 15 && grid[cell(x + 1, y, z)]
            || x > 0 && grid[cell(x - 1, y, z)]
            || z < 15 && grid[cell(x, y, z + 1)]
            || z > 0 && grid[cell(x, y, z - 1)]
            || y < 7 && grid[cell(x, y + 1, z)]
            || y > 0 && grid[cell(x, y - 1, z)])
}

#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    reason = "grid coordinates are below 16"
)]
fn at(origin: BlockPos, x: usize, y: usize, z: usize) -> BlockPos {
    offset(origin, x as i32, y as i32, z as i32)
}

impl Placer for Lake {
    #[allow(
        clippy::too_many_lines,
        reason = "one vanilla method, kept in its order"
    )]
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        if origin.y <= level.min_y() + 4 {
            return false;
        }
        let origin = offset(origin, -8, -4, -8);
        let mut grid = [false; 2048];
        let spots = random.next_int_bounded(4) + 4;
        for _ in 0..spots {
            let xr = random.next_double() * 6.0 + 3.0;
            let yr = random.next_double() * 4.0 + 2.0;
            let zr = random.next_double() * 6.0 + 3.0;
            let xp = random.next_double() * (16.0 - xr - 2.0) + 1.0 + xr / 2.0;
            let yp = random.next_double() * (8.0 - yr - 4.0) + 2.0 + yr / 2.0;
            let zp = random.next_double() * (16.0 - zr - 2.0) + 1.0 + zr / 2.0;
            for xx in 1..15usize {
                for zz in 1..15usize {
                    for yy in 1..7usize {
                        #[allow(clippy::cast_precision_loss, reason = "small grid indices")]
                        let (fx, fy, fz) = (xx as f64, yy as f64, zz as f64);
                        let xd = (fx - xp) / (xr / 2.0);
                        let yd = (fy - yp) / (yr / 2.0);
                        let zd = (fz - zp) / (zr / 2.0);
                        let d = xd * xd + yd * yd + zd * zd;
                        if d < 1.0 {
                            grid[cell(xx, yy, zz)] = true;
                        }
                    }
                }
            }
        }

        let fluid = self.fluid.state(level, random, origin);
        for xx in 0..16 {
            for zz in 0..16 {
                for yy in 0..8 {
                    if !is_edge(&grid, xx, yy, zz) {
                        continue;
                    }
                    let pos = at(origin, xx, yy, zz);
                    let state = level.block(pos);
                    if yy >= 4 && is_liquid(state) {
                        return false;
                    }
                    if yy < 4 && !is_solid(state) && state != fluid {
                        return false;
                    }
                    if !self.can_place_feature.test(level, pos) {
                        return false;
                    }
                }
            }
        }

        let known = known();
        for xx in 0..16 {
            for zz in 0..16 {
                for yy in 0..8 {
                    if !grid[cell(xx, yy, zz)] {
                        continue;
                    }
                    let pos = at(origin, xx, yy, zz);
                    if self.can_replace_with_air_or_fluid.test(level, pos) {
                        let place_air = yy >= 4;
                        level.set_block(pos, if place_air { known.cave_air } else { fluid }, 2);
                        if place_air {
                            level.schedule_block_tick(pos, known.cave_air_block, 0);
                            mark_above_for_post_processing(level, pos);
                        }
                    }
                }
            }
        }

        let barrier = self.barrier.state(level, random, origin);
        if !is_air(barrier) {
            for xx in 0..16 {
                for zz in 0..16 {
                    for yy in 0..8 {
                        if is_edge(&grid, xx, yy, zz) && (yy < 4 || random.next_int_bounded(2) != 0)
                        {
                            let pos = at(origin, xx, yy, zz);
                            if is_solid(level.block(pos))
                                && self.can_replace_with_barrier.test(level, pos)
                            {
                                level.set_block(pos, barrier, 2);
                                mark_above_for_post_processing(level, pos);
                            }
                        }
                    }
                }
            }
        }

        if fluid_of(fluid).is_water() {
            for xx in 0..16 {
                for zz in 0..16 {
                    let pos = at(origin, xx, 4, zz);
                    let biome = level.biome(pos);
                    if plank_game::world::weather::should_freeze(level, biome, pos, false)
                        && self.can_replace_with_air_or_fluid.test(level, pos)
                    {
                        level.set_block(pos, known.ice, 2);
                    }
                }
            }
        }
        true
    }
}
