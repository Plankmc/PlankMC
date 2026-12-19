//! `minecraft:geode` (vanilla `GeodeFeature`): layered shells around a few distribution
//! points, an optional crack and crystal buds on the inner layer.

use std::sync::{Arc, Mutex};

use plank_data::physics;
use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::super::blockset::BlockSet;
use super::super::level::{FeatureLevel, offset, step};
use super::super::provider::{BlockStateProvider, IntProvider, property, with_property};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{
    DIRECTIONS, Object, block_set_field, bool_field, direction_name, double_field, fluid_id,
    int_field, int_max, is_air, is_block, known, provider_field, required, safe_set_block, wrap,
};
use crate::noise::{Noise, NoiseStack, NormalNoise};
use crate::random::Random;

#[derive(Debug)]
pub(super) struct Geode {
    filling: BlockStateProvider,
    inner_layer: BlockStateProvider,
    alternate_inner_layer: BlockStateProvider,
    middle_layer: BlockStateProvider,
    outer_layer: BlockStateProvider,
    inner_placements: Vec<u16>,
    cannot_replace: BlockSet,
    invalid_blocks: BlockSet,
    filling_layer: f64,
    inner_layer_size: f64,
    middle_layer_size: f64,
    outer_layer_size: f64,
    generate_crack_chance: f64,
    base_crack_size: f64,
    crack_point_offset: i32,
    use_potential_placements_chance: f64,
    use_alternate_layer0_chance: f64,
    placements_require_layer0_alternate: bool,
    outer_wall_distance: IntProvider,
    distribution_points: IntProvider,
    point_offset: IntProvider,
    min_gen_offset: i32,
    max_gen_offset: i32,
    noise_multiplier: f64,
    invalid_blocks_threshold: i32,
    /// The seed-only noise (`NormalNoise.createParity(-4, 1.0)` over a legacy random seeded
    /// with the world seed), cached for the last seed seen.
    noise: Mutex<Option<(i64, Arc<NoiseStack>)>>,
}

impl Geode {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        let sub = |name: &str| -> Result<&Object, FeatureError> {
            required(object, name)?
                .as_object()
                .ok_or_else(|| invalid(format!("geode field '{name}' must be an object")))
        };
        let blocks = sub("blocks")?;
        let layers = sub("layers")?;
        let crack = sub("crack")?;
        let inner_placements = required(blocks, "inner_placements")?
            .as_array()
            .ok_or_else(|| invalid("geode inner_placements must be a list"))?
            .iter()
            .map(|value| {
                super::super::provider::block_state(value)
                    .ok_or_else(|| invalid("invalid geode inner placement"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if inner_placements.is_empty() {
            return Err(invalid("geode inner_placements must not be empty"));
        }
        let uniform = |min, max| IntProvider::Uniform { min, max };
        let optional_int_provider = |name: &str, default: IntProvider| match object.get(name) {
            Some(value) => IntProvider::decode(value).map_err(|error| wrap(&error)),
            None => Ok(default),
        };
        Ok(Self {
            filling: provider_field(blocks, "filling_provider")?,
            inner_layer: provider_field(blocks, "inner_layer_provider")?,
            alternate_inner_layer: provider_field(blocks, "alternate_inner_layer_provider")?,
            middle_layer: provider_field(blocks, "middle_layer_provider")?,
            outer_layer: provider_field(blocks, "outer_layer_provider")?,
            inner_placements,
            cannot_replace: block_set_field(blocks, "cannot_replace")?,
            invalid_blocks: block_set_field(blocks, "invalid_blocks")?,
            filling_layer: double_field(layers, "filling", Some(1.7))?,
            inner_layer_size: double_field(layers, "inner_layer", Some(2.2))?,
            middle_layer_size: double_field(layers, "middle_layer", Some(3.2))?,
            outer_layer_size: double_field(layers, "outer_layer", Some(4.2))?,
            generate_crack_chance: double_field(crack, "generate_crack_chance", Some(1.0))?,
            base_crack_size: double_field(crack, "base_crack_size", Some(2.0))?,
            crack_point_offset: int_field(crack, "crack_point_offset", Some(2))?,
            use_potential_placements_chance: double_field(
                object,
                "use_potential_placements_chance",
                Some(0.35),
            )?,
            use_alternate_layer0_chance: double_field(
                object,
                "use_alternate_layer0_chance",
                Some(0.0),
            )?,
            placements_require_layer0_alternate: bool_field(
                object,
                "placements_require_layer0_alternate",
                true,
            )?,
            outer_wall_distance: optional_int_provider("outer_wall_distance", uniform(4, 5))?,
            distribution_points: optional_int_provider("distribution_points", uniform(3, 4))?,
            point_offset: optional_int_provider("point_offset", uniform(1, 2))?,
            min_gen_offset: int_field(object, "min_gen_offset", Some(-16))?,
            max_gen_offset: int_field(object, "max_gen_offset", Some(16))?,
            noise_multiplier: double_field(object, "noise_multiplier", Some(0.05))?,
            invalid_blocks_threshold: int_field(object, "invalid_blocks_threshold", None)?,
            noise: Mutex::new(None),
        })
    }

    fn noise(&self, seed: i64) -> Arc<NoiseStack> {
        let mut cache = self
            .noise
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached, noise)) = cache.as_ref()
            && *cached == seed
        {
            return Arc::clone(noise);
        }
        let noise =
            Arc::new(NormalNoise::create_parity(-4, &[1.0]).create(&mut Random::legacy(seed)));
        *cache = Some((seed, Arc::clone(&noise)));
        noise
    }
}

/// `distSqr` between two block positions, as a `double`.
fn dist_sqr(a: BlockPos, b: BlockPos) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    let dz = f64::from(a.z) - f64::from(b.z);
    dx * dx + dy * dy + dz * dz
}

/// `Mth.invSqrt(double)`.
fn inv_sqrt(value: f64) -> f64 {
    1.0 / value.sqrt()
}

/// `BuddingAmethystBlock.canClusterGrowAtState`.
fn can_cluster_grow_at(state: u16) -> bool {
    is_air(state)
        || is_block(state, known().water)
            && physics::state(state).is_some_and(|facts| facts.fluid_amount == 8)
}

/// The field-strength edges that separate the geode layers, plus the crack edge.
/// A cell's shell sum decides which layer it belongs to.
struct LayerBands {
    hollow: f64,
    lining: f64,
    crust: f64,
    shell: f64,
    crack: f64,
}

/// What one scanned cell becomes, decided before any provider draw for that cell.
#[derive(Clone, Copy)]
enum CellFate {
    BeyondShell,
    Filling,
    Cracked,
    Lining { alternate: bool },
    Crust,
    OuterShell,
}

/// Sums the field of every target point at a cell, in point order.
fn field_sum(targets: &[(BlockPos, f64)], pos: BlockPos, noise_offset: f64) -> f64 {
    let mut sum = 0.0;
    for (point, point_offset) in targets {
        sum += inv_sqrt(dist_sqr(pos, *point) + *point_offset) + noise_offset;
    }
    sum
}

impl Geode {
    /// Computes the layer edges. Draw order matters: the crack-size roll comes
    /// first, then the whether-to-crack roll.
    fn bands(&self, num_points: i32, random: &mut Random) -> (LayerBands, bool) {
        let crack_adjustment =
            f64::from(num_points) / f64::from(int_max(&self.outer_wall_distance));
        let bands = LayerBands {
            hollow: 1.0 / self.filling_layer.sqrt(),
            lining: 1.0 / (self.inner_layer_size + crack_adjustment).sqrt(),
            crust: 1.0 / (self.middle_layer_size + crack_adjustment).sqrt(),
            shell: 1.0 / (self.outer_layer_size + crack_adjustment).sqrt(),
            crack: 1.0
                / (self.base_crack_size
                    + random.next_double() / 2.0
                    + if num_points > 3 {
                        crack_adjustment
                    } else {
                        0.0
                    })
                .sqrt(),
        };
        let generate_crack = f64::from(random.next_float()) < self.generate_crack_chance;
        (bands, generate_crack)
    }

    /// Samples the distribution points around the origin: three wall-distance
    /// samples per point, the validity check, then the point-offset sample.
    /// Returns `None` when too many sampled points sit in air or invalid blocks
    /// (in that case the offset sample for the offending point never happens).
    fn sample_points(
        &self,
        level: &FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        num_points: i32,
    ) -> Option<Vec<(BlockPos, i32)>> {
        let mut invalid_points = 0;
        let mut points = Vec::new();
        for _ in 0..num_points {
            let x = self.outer_wall_distance.sample(random);
            let y = self.outer_wall_distance.sample(random);
            let z = self.outer_wall_distance.sample(random);
            let pos = offset(origin, x, y, z);
            let state = level.block(pos);
            if is_air(state) || self.invalid_blocks.contains(state) {
                invalid_points += 1;
                if invalid_points > self.invalid_blocks_threshold {
                    return None;
                }
            }
            points.push((pos, self.point_offset.sample(random)));
        }
        Some(points)
    }

    /// The three crack seed points on one side of the geode, chosen by one draw.
    fn crack_sites(
        random: &mut Random,
        origin: BlockPos,
        num_points: i32,
        generate_crack: bool,
    ) -> Vec<BlockPos> {
        if !generate_crack {
            return Vec::new();
        }
        let corner = random.next_int_bounded(4);
        let distance = num_points * 2 + 1;
        let (cx, cz) = match corner {
            0 => (distance, 0),
            1 => (0, distance),
            2 => (distance, distance),
            _ => (0, 0),
        };
        [7, 5, 1]
            .into_iter()
            .map(|dy| offset(origin, cx, dy, cz))
            .collect()
    }

    /// Classifies one cell from its shell sum (and its crack sum when the cell is
    /// inside the hollow edge). The lining roll is drawn here, only for lining
    /// cells; the provider states themselves are drawn when the cell is filled.
    fn fate(
        &self,
        random: &mut Random,
        shell: f64,
        crack_sum: Option<f64>,
        bands: &LayerBands,
        generate_crack: bool,
    ) -> CellFate {
        if shell < bands.shell {
            CellFate::BeyondShell
        } else if shell >= bands.hollow {
            CellFate::Filling
        } else if generate_crack && crack_sum.unwrap_or(0.0) >= bands.crack {
            CellFate::Cracked
        } else if shell >= bands.lining {
            CellFate::Lining {
                alternate: f64::from(random.next_float()) < self.use_alternate_layer0_chance,
            }
        } else if shell >= bands.crust {
            CellFate::Crust
        } else {
            CellFate::OuterShell
        }
    }

    /// Writes one classified cell with its layer provider. Lining cells may also
    /// be remembered as crystal sites: the potential roll happens after the
    /// lining block is placed, and only when the alternate-layer condition lets
    /// it through.
    fn fill_cell(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
        fate: CellFate,
        can_replace: &impl Fn(u16) -> bool,
        crystal_sites: &mut Vec<BlockPos>,
    ) {
        match fate {
            CellFate::BeyondShell => {}
            CellFate::Filling => {
                let state = self.filling.state(level, random, pos);
                safe_set_block(level, pos, state, can_replace);
            }
            CellFate::Cracked => {
                safe_set_block(level, pos, known().air, can_replace);
                for direction in DIRECTIONS {
                    let adjacent = step(pos, direction);
                    let fluid = level.fluid(adjacent);
                    if !fluid.is_empty() {
                        level.schedule_fluid_tick(adjacent, fluid_id(fluid), 0);
                    }
                }
            }
            CellFate::Lining { alternate } => {
                let state = if alternate {
                    self.alternate_inner_layer.state(level, random, pos)
                } else {
                    self.inner_layer.state(level, random, pos)
                };
                safe_set_block(level, pos, state, can_replace);
                if (!self.placements_require_layer0_alternate || alternate)
                    && f64::from(random.next_float()) < self.use_potential_placements_chance
                {
                    crystal_sites.push(pos);
                }
            }
            CellFate::Crust => {
                let state = self.middle_layer.state(level, random, pos);
                safe_set_block(level, pos, state, can_replace);
            }
            CellFate::OuterShell => {
                let state = self.outer_layer.state(level, random, pos);
                safe_set_block(level, pos, state, can_replace);
            }
        }
    }

    /// Grows one crystal cluster at each remembered lining cell. Draw order
    /// matters: the cluster choice is drawn before the direction scan, and the
    /// scan sets facing and waterlogged from each neighbour it tries until the
    /// first neighbour that can hold a cluster.
    fn sprout_crystals(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        sites: &[BlockPos],
        can_replace: &impl Fn(u16) -> bool,
    ) {
        let choices = i32::try_from(self.inner_placements.len()).unwrap_or(1);
        for crystal in sites.iter().copied() {
            let mut state = self.inner_placements
                [usize::try_from(random.next_int_bounded(choices)).unwrap_or(0)];
            for direction in DIRECTIONS {
                if property(state, "facing").is_some() {
                    state = with_property(state, "facing", direction_name(direction));
                }
                let place = step(crystal, direction);
                let place_state = level.block(place);
                if property(state, "waterlogged").is_some() {
                    let source =
                        physics::state(place_state).is_some_and(|facts| facts.fluid_source);
                    state =
                        with_property(state, "waterlogged", if source { "true" } else { "false" });
                }
                if can_cluster_grow_at(place_state) {
                    safe_set_block(level, place, state, can_replace);
                    break;
                }
            }
        }
    }
}

impl Placer for Geode {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let num_points = self.distribution_points.sample(random);
        let noise = self.noise(level.seed());
        let (bands, generate_crack) = self.bands(num_points, random);
        let Some(points) = self.sample_points(level, random, origin, num_points) else {
            return false;
        };
        let crack_sites = Self::crack_sites(random, origin, num_points, generate_crack);
        let point_targets: Vec<(BlockPos, f64)> = points
            .iter()
            .map(|(point, point_offset)| (*point, f64::from(*point_offset)))
            .collect();
        let crack_targets: Vec<(BlockPos, f64)> = crack_sites
            .iter()
            .map(|point| (*point, f64::from(self.crack_point_offset)))
            .collect();

        let cannot_replace = &self.cannot_replace;
        let can_replace = |state: u16| !cannot_replace.contains(state);
        let mut crystal_sites = Vec::new();
        let (min, max) = (self.min_gen_offset, self.max_gen_offset);
        for z in origin.z + min..=origin.z + max {
            for y in origin.y + min..=origin.y + max {
                for x in origin.x + min..=origin.x + max {
                    let pos = BlockPos::new(x, y, z);
                    let noise_offset =
                        f64::from(noise.get(f64::from(x), f64::from(y), f64::from(z)))
                            * self.noise_multiplier;
                    let shell = field_sum(&point_targets, pos, noise_offset);
                    let crack_sum = (shell >= bands.shell && shell < bands.hollow)
                        .then(|| field_sum(&crack_targets, pos, noise_offset));
                    let fate = self.fate(random, shell, crack_sum, &bands, generate_crack);
                    self.fill_cell(level, random, pos, fate, &can_replace, &mut crystal_sites);
                }
            }
        }

        self.sprout_crystals(level, random, &crystal_sites, &can_replace);
        true
    }
}
