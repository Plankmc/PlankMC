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

    /// Checks every rim cell against the terrain it would touch: liquid in the upper
    /// half, anything but solid rock or the lake fluid itself in the lower half, and
    /// the placement predicate last. The first failure decides.
    fn rim_fits(
        &self,
        volume: &BlobVolume,
        level: &FeatureLevel<'_>,
        base: BlockPos,
        fluid: u16,
    ) -> bool {
        for (x, y, z) in visit_order() {
            if !volume.bordering(x, y, z) {
                continue;
            }
            let pos = at(base, x, y, z);
            let state = level.block(pos);
            if y >= 4 && is_liquid(state) {
                return false;
            }
            if y < 4 && !is_solid(state) && state != fluid {
                return false;
            }
            if !self.can_place_feature.test(level, pos) {
                return false;
            }
        }
        true
    }

    /// Fills the blob: fluid below the middle, cave air at and above it. Each air cell
    /// is scheduled and marked for post-processing right after it is placed.
    fn carve(&self, volume: &BlobVolume, level: &mut FeatureLevel<'_>, base: BlockPos, fluid: u16) {
        let known = known();
        for (x, y, z) in visit_order() {
            if !volume.contains(x, y, z) {
                continue;
            }
            let pos = at(base, x, y, z);
            if self.can_replace_with_air_or_fluid.test(level, pos) {
                let air_cap = y >= 4;
                level.set_block(pos, if air_cap { known.cave_air } else { fluid }, 2);
                if air_cap {
                    level.schedule_block_tick(pos, known.cave_air_block, 0);
                    mark_above_for_post_processing(level, pos);
                }
            }
        }
    }

    /// Lines the rim with the barrier block where the terrain is solid and replaceable.
    /// Draw order matters: the coin roll for an upper rim cell happens only on rim
    /// cells, so lower cells never draw.
    fn lay_barrier(
        &self,
        volume: &BlobVolume,
        level: &mut FeatureLevel<'_>,
        base: BlockPos,
        random: &mut Random,
    ) {
        let barrier = self.barrier.state(level, random, base);
        if is_air(barrier) {
            return;
        }
        for (x, y, z) in visit_order() {
            if volume.bordering(x, y, z) && (y < 4 || random.next_int_bounded(2) != 0) {
                let pos = at(base, x, y, z);
                if is_solid(level.block(pos)) && self.can_replace_with_barrier.test(level, pos) {
                    level.set_block(pos, barrier, 2);
                    mark_above_for_post_processing(level, pos);
                }
            }
        }
    }

    /// Freezes the surface row of a water lake where the biome is cold enough.
    fn freeze_surface(&self, level: &mut FeatureLevel<'_>, base: BlockPos, fluid: u16) {
        if !fluid_of(fluid).is_water() {
            return;
        }
        let known = known();
        for x in 0..16usize {
            for z in 0..16usize {
                let pos = at(base, x, 4, z);
                let biome = level.biome(pos);
                if plank_game::world::weather::should_freeze(level, biome, pos, false)
                    && self.can_replace_with_air_or_fluid.test(level, pos)
                {
                    level.set_block(pos, known.ice, 2);
                }
            }
        }
    }
}

/// One ellipsoidal spot of the lake blob: a reach and a centre per axis.
struct FluidSpot {
    reach: [f64; 3],
    centre: [f64; 3],
}

impl FluidSpot {
    /// Draws a spot. Draw order matters: the three reaches first, then the three centres.
    fn draw(random: &mut Random) -> Self {
        let reach_x = random.next_double() * 6.0 + 3.0;
        let reach_y = random.next_double() * 4.0 + 2.0;
        let reach_z = random.next_double() * 6.0 + 3.0;
        let centre_x = random.next_double() * (16.0 - reach_x - 2.0) + 1.0 + reach_x / 2.0;
        let centre_y = random.next_double() * (8.0 - reach_y - 4.0) + 2.0 + reach_y / 2.0;
        let centre_z = random.next_double() * (16.0 - reach_z - 2.0) + 1.0 + reach_z / 2.0;
        Self {
            reach: [reach_x, reach_y, reach_z],
            centre: [centre_x, centre_y, centre_z],
        }
    }
}

/// The union of all spots inside the 16×8×16 box, kept as a flat grid.
struct BlobVolume {
    filled: [bool; 2048],
}

impl BlobVolume {
    const fn new() -> Self {
        Self {
            filled: [false; 2048],
        }
    }

    const fn contains(&self, x: usize, y: usize, z: usize) -> bool {
        self.filled[(x * 16 + z) * 8 + y]
    }

    /// Whether the cell sits outside the blob but touches it on a face.
    fn bordering(&self, x: usize, y: usize, z: usize) -> bool {
        !self.contains(x, y, z)
            && (x < 15 && self.contains(x + 1, y, z)
                || x > 0 && self.contains(x - 1, y, z)
                || z < 15 && self.contains(x, y, z + 1)
                || z > 0 && self.contains(x, y, z - 1)
                || y < 7 && self.contains(x, y + 1, z)
                || y > 0 && self.contains(x, y - 1, z))
    }

    /// Adds one spot to the blob and scatters the spot count first.
    fn scatter(&mut self, random: &mut Random) {
        let spot_count = random.next_int_bounded(4) + 4;
        for _ in 0..spot_count {
            let spot = FluidSpot::draw(random);
            for xx in 1..15usize {
                for zz in 1..15usize {
                    for yy in 1..7usize {
                        #[allow(clippy::cast_precision_loss, reason = "small grid indices")]
                        let (fx, fy, fz) = (xx as f64, yy as f64, zz as f64);
                        let nx = (fx - spot.centre[0]) / (spot.reach[0] / 2.0);
                        let ny = (fy - spot.centre[1]) / (spot.reach[1] / 2.0);
                        let nz = (fz - spot.centre[2]) / (spot.reach[2] / 2.0);
                        if nx * nx + ny * ny + nz * nz < 1.0 {
                            self.filled[(xx * 16 + zz) * 8 + yy] = true;
                        }
                    }
                }
            }
        }
    }
}

/// Every cell of the box in the order the phases visit it: x outermost, then z, then y.
fn visit_order() -> impl Iterator<Item = (usize, usize, usize)> {
    (0..16usize).flat_map(|x| (0..16usize).flat_map(move |z| (0..8usize).map(move |y| (x, y, z))))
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
        let base = offset(origin, -8, -4, -8);
        let mut volume = BlobVolume::new();
        volume.scatter(random);
        // Placement happens in phase order: the blob is carved before the barrier
        // provider is drawn, and the surface freezes last.
        let fluid = self.fluid.state(level, random, base);
        if !self.rim_fits(&volume, level, base, fluid) {
            return false;
        }
        self.carve(&volume, level, base, fluid);
        self.lay_barrier(&volume, level, base, random);
        self.freeze_surface(level, base, fluid);
        true
    }
}
