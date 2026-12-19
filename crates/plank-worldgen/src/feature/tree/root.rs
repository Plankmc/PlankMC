//! Root placers (`RootPlacer`; vanilla has the mangrove kind only).

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::BlockSet;
use super::super::level::FeatureLevel;
use super::super::provider::{BlockStateProvider, IntProvider};
use super::{
    FeatureError, HORIZONTAL, Obj, TreeSets, invalid, is_air, is_water, manhattan, off, rel,
    valid_tree_pos, waterlogged,
};
use crate::random::Random;

/// `MangroveRootPlacer` (with the `RootPlacer` base fields).
#[derive(Debug, Clone)]
pub(super) struct RootPlacer {
    trunk_offset_y: IntProvider,
    root_provider: BlockStateProvider,
    above: Option<(BlockStateProvider, f32)>,
    can_grow_through: BlockSet,
    muddy_roots_in: BlockSet,
    muddy_roots_provider: BlockStateProvider,
    max_root_width: i32,
    max_root_length: i32,
    random_skew_chance: f32,
}

impl RootPlacer {
    pub(super) fn decode(value: Obj<'_>) -> Result<Self, FeatureError> {
        if value.kind()? != "mangrove_root_placer" {
            return Err(invalid("unknown root placer"));
        }
        let above = match value.0.get("above_root_placement") {
            Some(above) => {
                let above = Obj::of(above)?;
                Some((
                    above.provider("above_root_provider")?,
                    above.float("above_root_placement_chance")?,
                ))
            }
            None => None,
        };
        let placement = value.obj("mangrove_root_placement")?;
        Ok(Self {
            trunk_offset_y: value.int_provider("trunk_offset_y")?,
            root_provider: value.provider("root_provider")?,
            above,
            can_grow_through: placement.block_set("can_grow_through")?,
            muddy_roots_in: placement.block_set("muddy_roots_in")?,
            muddy_roots_provider: placement.provider("muddy_roots_provider")?,
            max_root_width: placement.int("max_root_width")?,
            max_root_length: placement.int("max_root_length")?,
            random_skew_chance: placement.float("random_skew_chance")?,
        })
    }

    /// `getTrunkOrigin`.
    pub(super) fn trunk_origin(&self, origin: BlockPos, random: &mut Random) -> BlockPos {
        off(origin, 0, self.trunk_offset_y.sample(random), 0)
    }

    fn can_place_root(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        valid_tree_pos(level, pos) || self.can_grow_through.contains(level.block(pos))
    }

    /// `placeRoots`.
    pub(super) fn place_roots(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        trunk_base: BlockPos,
        trunk_centre: BlockPos,
    ) -> bool {
        // The trunk column is checked upward before any root is collected.
        let mut rising_cell = trunk_base;
        while rising_cell.y < trunk_centre.y {
            if !self.can_place_root(level, rising_cell) {
                return false;
            }
            rising_cell = off(rising_cell, 0, 1, 0);
        }
        let mut collected_roots = vec![off(trunk_centre, 0, -1, 0)];
        for growth_direction in HORIZONTAL {
            let neighbour_cell = rel(trunk_centre, growth_direction, 1);
            let mut direction_roots = Vec::new();
            // A failed simulation aborts before any placement and before the
            // later directions are simulated.
            match self.simulate(
                level,
                random,
                neighbour_cell,
                growth_direction,
                trunk_centre,
                &mut direction_roots,
                0,
            ) {
                true => {
                    collected_roots.extend(direction_roots);
                    collected_roots.push(neighbour_cell);
                }
                false => return false,
            }
        }
        // Placements (and their state draws) happen only after every
        // direction has simulated, in collected order.
        for root_cell in collected_roots {
            self.place_root(level, sets, random, root_cell);
        }
        true
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla method")]
    fn simulate(
        &self,
        level: &FeatureLevel<'_>,
        random: &mut Random,
        root_pos: BlockPos,
        direction: Direction,
        origin: BlockPos,
        positions: &mut Vec<BlockPos>,
        layer: i32,
    ) -> bool {
        let max = self.max_root_length;
        if layer == max || positions.len() > usize::try_from(max).unwrap_or(0) {
            return false;
        }
        for pos in self.potential(root_pos, direction, random, origin) {
            if self.can_place_root(level, pos) {
                positions.push(pos);
                if !self.simulate(level, random, pos, direction, origin, positions, layer + 1) {
                    return false;
                }
            }
        }
        true
    }

    /// `potentialRootPositions`: the next root cells from one cell, by width
    /// band around the trunk.
    fn potential(
        &self,
        root_cell: BlockPos,
        growth_direction: Direction,
        random: &mut Random,
        trunk_centre: BlockPos,
    ) -> Vec<BlockPos> {
        let cell_below = off(root_cell, 0, -1, 0);
        let forward_cell = rel(root_cell, growth_direction, 1);
        let distance_from_trunk = manhattan(root_cell, trunk_centre);
        let width_limit = self.max_root_width;
        // Draw consumption per band is pinned: the outer band draws one skew
        // float; beyond the limit nothing is drawn; inside, the skew float
        // comes first and the boolean only when the skew misses.
        let mut candidates = vec![cell_below];
        match (
            distance_from_trunk > width_limit - 3 && distance_from_trunk <= width_limit,
            distance_from_trunk > width_limit,
        ) {
            (true, _) => {
                if random.next_float() < self.random_skew_chance {
                    candidates.push(off(forward_cell, 0, -1, 0));
                }
            }
            (_, true) => {}
            _ => {
                let skew_missed = !(random.next_float() < self.random_skew_chance);
                if skew_missed && random.next_boolean() {
                    candidates.clear();
                    candidates.push(forward_cell);
                }
            }
        }
        candidates
    }

    /// `MangroveRootPlacer.placeRoot`.
    fn place_root(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        pos: BlockPos,
    ) {
        if self.muddy_roots_in.contains(level.block(pos)) {
            let state = self.muddy_roots_provider.state(level, random, pos);
            let state = waterlogged(state, is_water(level, pos));
            sets.set_root(level, pos, state);
            return;
        }
        if !self.can_place_root(level, pos) {
            return;
        }
        let state = self.root_provider.state(level, random, pos);
        let state = waterlogged(state, is_water(level, pos));
        sets.set_root(level, pos, state);
        if let Some((provider, chance)) = &self.above {
            let above = off(pos, 0, 1, 0);
            if random.next_float() < *chance && is_air(level.block(above)) {
                let state = provider.state(level, random, above);
                let state = waterlogged(state, is_water(level, above));
                sets.set_root(level, above, state);
            }
        }
    }
}
