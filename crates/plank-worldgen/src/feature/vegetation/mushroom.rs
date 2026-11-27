//! `huge_brown_mushroom` and `huge_red_mushroom` (`AbstractHugeMushroomFeature`).

use serde_json::{Map, Value};

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::super::level::{FeatureLevel, UPDATE_ALL, offset};
use super::super::predicate::BlockPredicate;
use super::super::provider::{BlockStateProvider, property, with_property};
use super::super::{FeatureContext, FeatureError, Placer};
use super::{in_tag, int_or, is_air, predicate, state_provider};
use crate::random::Random;

/// A compiled huge mushroom.
#[derive(Debug)]
pub(super) struct HugeMushroom {
    cap_provider: BlockStateProvider,
    stem_provider: BlockStateProvider,
    foliage_radius: i32,
    can_place_on: BlockPredicate,
    red: bool,
}

impl HugeMushroom {
    pub(super) fn decode(object: &Map<String, Value>, red: bool) -> Result<Self, FeatureError> {
        Ok(Self {
            cap_provider: state_provider(object, "cap_provider")?,
            stem_provider: state_provider(object, "stem_provider")?,
            foliage_radius: int_or(object, "foliage_radius", 2)?,
            can_place_on: predicate(object, "can_place_on")?,
            red,
        })
    }

    /// `getTreeRadiusForHeight(-1, treeHeight, foliageRadius, yo)` of each kind. The brown
    /// mushroom's validity check passes `-1` as the tree height too.
    fn radius_for_height(&self, tree_height: i32, yo: i32) -> i32 {
        if self.red {
            if (yo < tree_height && yo >= tree_height - 3) || yo == tree_height {
                self.foliage_radius
            } else {
                0
            }
        } else if yo <= 3 {
            0
        } else {
            self.foliage_radius
        }
    }

    fn is_valid_position(&self, level: &FeatureLevel<'_>, origin: BlockPos, height: i32) -> bool {
        let y = origin.y;
        if y < level.min_y() + 1 || y + height + 1 > level.max_y() {
            return false;
        }
        if !self.can_place_on.test(level, offset(origin, 0, -1, 0)) {
            return false;
        }
        for dy in 0..=height {
            // Vanilla calls the radius function with -1 for the tree height.
            let radius = self.radius_for_height(-1, dy);
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let state = level.block(offset(origin, dx, dy, dz));
                    if !is_air(state) && !in_tag(state, "minecraft:leaves") {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn make_cap(
        &self,
        level: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
        height: i32,
    ) {
        let r = self.foliage_radius;
        if self.red {
            for dy in height - 3..=height {
                let radius = if dy < height { r } else { r - 1 };
                let center = r - 2;
                for dx in -radius..=radius {
                    for dz in -radius..=radius {
                        let x_edge = dx == -radius || dx == radius;
                        let z_edge = dz == -radius || dz == radius;
                        if dy >= height || x_edge != z_edge {
                            let pos = offset(origin, dx, dy, dz);
                            let mut state = self.cap_provider.state(level, random, origin);
                            if ["west", "east", "north", "south", "up"]
                                .iter()
                                .all(|side| property(state, side).is_some())
                            {
                                state = set_bool(state, "up", dy >= height - 1);
                                state = set_bool(state, "west", dx < -center);
                                state = set_bool(state, "east", dx > center);
                                state = set_bool(state, "north", dz < -center);
                                state = set_bool(state, "south", dz > center);
                            }
                            place_mushroom_block(level, pos, state);
                        }
                    }
                }
            }
        } else {
            for dx in -r..=r {
                for dz in -r..=r {
                    let min_x = dx == -r;
                    let max_x = dx == r;
                    let min_z = dz == -r;
                    let max_z = dz == r;
                    let x_edge = min_x || max_x;
                    let z_edge = min_z || max_z;
                    if x_edge && z_edge {
                        continue;
                    }
                    let pos = offset(origin, dx, height, dz);
                    let west = min_x || (z_edge && dx == 1 - r);
                    let east = max_x || (z_edge && dx == r - 1);
                    let north = min_z || (x_edge && dz == 1 - r);
                    let south = max_z || (x_edge && dz == r - 1);
                    let mut state = self.cap_provider.state(level, random, origin);
                    if ["west", "east", "north", "south"]
                        .iter()
                        .all(|side| property(state, side).is_some())
                    {
                        state = set_bool(state, "west", west);
                        state = set_bool(state, "east", east);
                        state = set_bool(state, "north", north);
                        state = set_bool(state, "south", south);
                    }
                    place_mushroom_block(level, pos, state);
                }
            }
        }
    }
}

fn set_bool(state: u16, name: &str, value: bool) -> u16 {
    with_property(state, name, if value { "true" } else { "false" })
}

/// `placeMushroomBlock`: only into air or `#replaceable_by_mushrooms`. The feature's
/// `setBlock` is `Feature.setBlock` (all updates).
fn place_mushroom_block(level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16) {
    let current = level.block(pos);
    if is_air(current) || in_tag(current, "minecraft:replaceable_by_mushrooms") {
        level.set_block(pos, state, UPDATE_ALL);
    }
}

impl Placer for HugeMushroom {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level = &mut *context.level;
        let mut height = random.next_int_bounded(3) + 4;
        if random.next_int_bounded(12) == 0 {
            height *= 2;
        }
        if !self.is_valid_position(level, origin, height) {
            return false;
        }
        self.make_cap(level, random, origin, height);
        for dy in 0..height {
            let pos = offset(origin, 0, dy, 0);
            let state = self.stem_provider.state(level, random, origin);
            place_mushroom_block(level, pos, state);
        }
        true
    }
}
