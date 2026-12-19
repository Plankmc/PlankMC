//! Columns: `block_column` (stacked layers of providers, cut short by an obstacle) and
//! `bamboo` (a stalk with leaves, sometimes on a disc of podzol).

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::super::level::{UPDATE_CLIENTS, offset, step};
use super::super::predicate::BlockPredicate;
use super::super::provider::{BlockStateProvider, IntProvider, with_property};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{bool_or, default_state, direction_named, field, float_field, in_tag, predicate};
use crate::random::Random;

/// A compiled `block_column` feature.
#[derive(Debug)]
pub(super) struct BlockColumn {
    layers: Vec<(IntProvider, BlockStateProvider)>,
    direction: Direction,
    allowed_placement: BlockPredicate,
    prioritize_tip: bool,
}

impl BlockColumn {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        let layers = field(object, "layers")?
            .as_array()
            .ok_or_else(|| invalid("block_column layers must be an array"))?
            .iter()
            .map(|layer| {
                let layer = layer
                    .as_object()
                    .ok_or_else(|| invalid("block_column layer must be an object"))?;
                Ok((
                    super::int_provider(layer, "height")?,
                    super::state_provider(layer, "provider")?,
                ))
            })
            .collect::<Result<Vec<_>, FeatureError>>()?;
        let direction = field(object, "direction")?
            .as_str()
            .ok_or_else(|| invalid("block_column direction must be a string"))?;
        Ok(Self {
            layers,
            direction: direction_named(direction)?,
            allowed_placement: predicate(object, "allowed_placement")?,
            prioritize_tip: bool_or(object, "prioritize_tip", false)?,
        })
    }
}

impl Placer for BlockColumn {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        column_base: BlockPos,
    ) -> bool {
        let feature_level = &mut *context.level;
        // Every layer height is sampled first, before any placement draw.
        let mut layer_heights: Vec<i32> = self
            .layers
            .iter()
            .map(|(height_provider, _)| height_provider.sample(random))
            .collect();
        let stack_total: i32 = layer_heights.iter().fold(0, |accumulator, layer_height| {
            accumulator.wrapping_add(*layer_height)
        });
        if stack_total == 0 {
            return false;
        }
        let mut scan_pos = step(column_base, self.direction);
        for scanned_depth in 0..stack_total {
            match self.allowed_placement.test(feature_level, scan_pos) {
                true => scan_pos = step(scan_pos, self.direction),
                false => {
                    truncate(
                        &mut layer_heights,
                        stack_total,
                        scanned_depth,
                        self.prioritize_tip,
                    );
                    break;
                }
            }
        }
        let mut build_pos = column_base;
        for (layer_height, (_, layer_provider)) in
            layer_heights.iter().copied().zip(self.layers.iter())
        {
            for _ in 0..layer_height {
                let state = layer_provider.state(feature_level, random, build_pos);
                feature_level.set_block(build_pos, state, UPDATE_CLIENTS);
                build_pos = step(build_pos, self.direction);
            }
        }
        true
    }
}

/// `BlockColumnFeature.truncate`: removes `total - new_height` blocks from the tip-most (or,
/// prioritising the tip, the base-most) layers.
fn truncate(heights: &mut [i32], total: i32, new_height: i32, prioritize_tip: bool) {
    let mut to_remove = total - new_height;
    let order: Box<dyn Iterator<Item = usize>> = if prioritize_tip {
        Box::new(0..heights.len())
    } else {
        Box::new((0..heights.len()).rev())
    };
    for index in order {
        if to_remove <= 0 {
            break;
        }
        let removed = heights[index].min(to_remove);
        to_remove -= removed;
        heights[index] -= removed;
    }
}

/// A compiled `bamboo` feature.
#[derive(Debug)]
pub(super) struct Bamboo {
    probability: f32,
}

impl Bamboo {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            probability: float_field(object, "probability")?,
        })
    }
}

impl Placer for Bamboo {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if !level.is_empty(origin) {
            return false;
        }
        let bamboo = default_state("minecraft:bamboo");
        if level.can_survive(bamboo, origin) {
            let trunk = with_property(
                with_property(with_property(bamboo, "age", "1"), "leaves", "none"),
                "stage",
                "0",
            );
            let final_large = with_property(with_property(trunk, "leaves", "large"), "stage", "1");
            let top_large = with_property(trunk, "leaves", "large");
            let top_small = with_property(trunk, "leaves", "small");
            let height = random.next_int_bounded(12) + 5;
            if random.next_float() < self.probability {
                let radius = random.next_int_bounded(4) + 1;
                let podzol = default_state("minecraft:podzol");
                for x in origin.x - radius..=origin.x + radius {
                    for z in origin.z - radius..=origin.z + radius {
                        let (dx, dz) = (x - origin.x, z - origin.z);
                        if dx * dx + dz * dz <= radius * radius {
                            let y = level.height_at(HeightmapKind::WorldSurface, x, z) - 1;
                            let pos = BlockPos::new(x, y, z);
                            if in_tag(
                                level.block(pos),
                                "minecraft:beneath_bamboo_podzol_replaceable",
                            ) {
                                level.set_block(pos, podzol, UPDATE_CLIENTS);
                            }
                        }
                    }
                }
            }
            let mut pos = origin;
            let mut i = 0;
            while i < height && level.is_empty(pos) {
                level.set_block(pos, trunk, UPDATE_CLIENTS);
                pos = offset(pos, 0, 1, 0);
                i += 1;
            }
            if pos.y - origin.y >= 3 {
                level.set_block(pos, final_large, UPDATE_CLIENTS);
                pos = offset(pos, 0, -1, 0);
                level.set_block(pos, top_large, UPDATE_CLIENTS);
                pos = offset(pos, 0, -1, 0);
                level.set_block(pos, top_small, UPDATE_CLIENTS);
            }
        }
        true
    }
}
