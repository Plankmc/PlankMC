//! `block_pile`: a rough heap of blocks around the origin (the hay, melon, pumpkin, snow and
//! ice piles villages place through feature pool elements).

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, offset};
use super::super::provider::BlockStateProvider;
use super::super::{FeatureContext, FeatureError, Placer};
use super::{face_sturdy, name, state_provider};
use crate::random::Random;

/// `UPDATE_INVISIBLE | UPDATE_SKIP_SHAPE_UPDATE_ON_WIRE` (260), as vanilla passes.
const FLAGS: u32 = 260;

/// A compiled `block_pile` feature.
#[derive(Debug)]
pub(super) struct BlockPile {
    state_provider: BlockStateProvider,
}

impl BlockPile {
    pub(super) fn decode(object: &Map<String, Value>) -> Result<Self, FeatureError> {
        Ok(Self {
            state_provider: state_provider(object, "state_provider")?,
        })
    }

    /// `tryPlaceBlock`: an empty position on a dirt path (half the time) or on a block whose
    /// top face is sturdy.
    fn try_place(&self, level: &mut FeatureLevel<'_>, pos: BlockPos, random: &mut Random) {
        if !level.is_empty(pos) {
            return;
        }
        let below = level.block(offset(pos, 0, -1, 0));
        let may_place = if name(below) == "minecraft:dirt_path" {
            random.next_boolean()
        } else {
            face_sturdy(below, Direction::Up)
        };
        if may_place {
            let state = self.state_provider.state(level, random, pos);
            level.set_block(pos, state, FLAGS);
        }
    }
}

impl Placer for BlockPile {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        if origin.y < level.min_y() + 5 {
            return false;
        }
        let xr = 2 + random.next_int_bounded(2);
        let zr = 2 + random.next_int_bounded(2);
        // `BlockPos.betweenClosed`: x fastest, then y, then z.
        for z in origin.z - zr..=origin.z + zr {
            for y in origin.y..=origin.y + 1 {
                for x in origin.x - xr..=origin.x + xr {
                    let (xd, zd) = (origin.x - x, origin.z - z);
                    let pos = BlockPos::new(x, y, z);
                    #[allow(clippy::cast_precision_loss, reason = "small squared distances")]
                    let distance = (xd * xd + zd * zd) as f32;
                    // The second draw happens only when the first test fails.
                    let near = distance <= random.next_float() * 10.0 - random.next_float() * 6.0;
                    if near || f64::from(random.next_float()) < 0.031 {
                        self.try_place(level, pos, random);
                    }
                }
            }
        }
        true
    }
}
