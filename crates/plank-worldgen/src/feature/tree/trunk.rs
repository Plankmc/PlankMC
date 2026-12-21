//! Trunk placers (`TrunkPlacer` and its ten vanilla kinds).

use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::BlockSet;
use super::super::level::FeatureLevel;
use super::super::provider::{IntProvider, with_property};
use super::foliage::Attachment;
use super::{
    ALL, FeatureError, Obj, Tree, TreeSets, axis_name, floor_d, floor_f, invalid, is_air_or_leaves,
    is_logs, manhattan, off, random_horizontal, rel, valid_tree_pos,
};
use crate::feature::underground::{mth_cos, mth_sin};
use crate::random::Random;

/// The kind-specific part of a trunk placer.
#[derive(Debug, Clone)]
enum Kind {
    Straight,
    Forking,
    Giant,
    MegaJungle,
    DarkOak,
    Fancy,
    Bending {
        min_height_for_leaves: i32,
        bend_length: IntProvider,
    },
    UpwardsBranching {
        extra_branch_steps: IntProvider,
        place_branch_per_log_probability: f32,
        extra_branch_length: IntProvider,
        can_grow_through: BlockSet,
    },
    Cherry {
        branch_count: IntProvider,
        branch_horizontal_length: IntProvider,
        branch_start: (i32, i32),
        second_branch_start: (i32, i32),
        branch_end_offset_from_top: IntProvider,
    },
    Poplar {
        trunk_height_above_branches: IntProvider,
        branch_amount: IntProvider,
    },
}

/// `TrunkPlacer`.
#[derive(Debug, Clone)]
pub(super) struct TrunkPlacer {
    base_height: i32,
    height_rand_a: i32,
    height_rand_b: i32,
    kind: Kind,
}

/// A `UniformInt` written either as a typed provider or as its bare map.
fn uniform(value: Obj<'_>) -> Result<(i32, i32), FeatureError> {
    Ok((value.int("min_inclusive")?, value.int("max_inclusive")?))
}

impl TrunkPlacer {
    pub(super) fn decode(value: Obj<'_>) -> Result<Self, FeatureError> {
        let kind = match value.kind()? {
            "straight_trunk_placer" => Kind::Straight,
            "forking_trunk_placer" => Kind::Forking,
            "giant_trunk_placer" => Kind::Giant,
            "mega_jungle_trunk_placer" => Kind::MegaJungle,
            "dark_oak_trunk_placer" => Kind::DarkOak,
            "fancy_trunk_placer" => Kind::Fancy,
            "bending_trunk_placer" => Kind::Bending {
                min_height_for_leaves: value.int_or("min_height_for_leaves", 1)?,
                bend_length: value.int_provider("bend_length")?,
            },
            "upwards_branching_trunk_placer" => Kind::UpwardsBranching {
                extra_branch_steps: value.int_provider("extra_branch_steps")?,
                place_branch_per_log_probability: value
                    .float("place_branch_per_log_probability")?,
                extra_branch_length: value.int_provider("extra_branch_length")?,
                can_grow_through: value.block_set("can_grow_through")?,
            },
            "cherry_trunk_placer" => {
                let start = uniform(value.obj("branch_start_offset_from_top")?)?;
                Kind::Cherry {
                    branch_count: value.int_provider("branch_count")?,
                    branch_horizontal_length: value.int_provider("branch_horizontal_length")?,
                    branch_start: start,
                    second_branch_start: (start.0, start.1 - 1),
                    branch_end_offset_from_top: value.int_provider("branch_end_offset_from_top")?,
                }
            }
            "poplar_trunk_placer" => Kind::Poplar {
                trunk_height_above_branches: value.int_provider("trunk_height_above_branches")?,
                branch_amount: value.int_provider("branch_amount")?,
            },
            other => return Err(invalid(format!("unknown trunk placer '{other}'"))),
        };
        Ok(Self {
            base_height: value.int("base_height")?,
            height_rand_a: value.int("height_rand_a")?,
            height_rand_b: value.int("height_rand_b")?,
            kind,
        })
    }

    /// `getTreeHeight`.
    pub(super) fn tree_height(&self, random: &mut Random) -> i32 {
        let a = random.next_int_bounded(self.height_rand_a + 1);
        let b = random.next_int_bounded(self.height_rand_b + 1);
        self.base_height + a + b
    }

    /// `validTreePos` (the upwards-branching placer also grows through its block set).
    fn valid_tree_pos(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        valid_tree_pos(level, pos)
            || matches!(&self.kind, Kind::UpwardsBranching { can_grow_through, .. }
                if can_grow_through.contains(level.block(pos)))
    }

    /// `isFree`.
    pub(super) fn is_free(&self, level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
        self.valid_tree_pos(level, pos) || is_logs(level.block(pos))
    }

    /// `placeLog` with an optional `axis` override (`trySetValue(AXIS, ...)`).
    fn place_log(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        pos: BlockPos,
        tree: &Tree,
        axis: Option<&str>,
    ) -> bool {
        if !self.valid_tree_pos(level, pos) {
            return false;
        }
        let mut state = tree.trunk_provider.state(level, random, pos);
        if let Some(axis) = axis {
            state = with_property(state, "axis", axis);
        }
        sets.set_trunk(level, pos, state);
        true
    }

    fn place_log_if_free(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        pos: BlockPos,
        tree: &Tree,
    ) {
        if self.is_free(level, pos) {
            self.place_log(level, sets, random, pos, tree, None);
        }
    }

    /// `placeBelowTrunkBlock`.
    fn place_below_trunk(
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        pos: BlockPos,
        tree: &Tree,
    ) {
        if let Some(state) = tree.below_trunk_provider.optional_state(level, random, pos) {
            sets.set_trunk(level, pos, state);
        }
    }

    /// `placeTrunk`: the foliage attachments.
    #[allow(clippy::too_many_lines, reason = "one arm per vanilla placer")]
    pub(super) fn place_trunk(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        match &self.kind {
            Kind::Straight => {
                Self::place_below_trunk(level, sets, random, off(origin, 0, -1, 0), tree);
                for y in 0..height {
                    self.place_log(level, sets, random, off(origin, 0, y, 0), tree, None);
                }
                vec![Attachment::new(off(origin, 0, height, 0), 0, false)]
            }
            Kind::Forking => self.leaning_fork_trunk(level, sets, random, height, origin, tree),
            Kind::Giant => self.giant(level, sets, random, height, origin, tree),
            Kind::MegaJungle => {
                let mut attachments = self.giant(level, sets, random, height, origin, tree);
                let mut branch_height = height - 2 - random.next_int_bounded(4);
                while branch_height > height / 2 {
                    let angle = random.next_float() * std::f32::consts::TAU;
                    let (mut bx, mut bz) = (0, 0);
                    for b in 0..5 {
                        #[allow(clippy::cast_precision_loss, reason = "small ints")]
                        let bf = b as f32;
                        bx = java_int(1.5f32 + mth_cos(f64::from(angle)) * bf);
                        bz = java_int(1.5f32 + mth_sin(f64::from(angle)) * bf);
                        let pos = off(origin, bx, branch_height - 3 + b / 2, bz);
                        self.place_log(level, sets, random, pos, tree, None);
                    }
                    attachments.push(Attachment::new(
                        off(origin, bx, branch_height, bz),
                        -2,
                        false,
                    ));
                    branch_height -= 2 + random.next_int_bounded(4);
                }
                attachments
            }
            Kind::DarkOak => self.fourfold_trunk(level, sets, random, height, origin, tree),
            Kind::Fancy => self.splayed_limb_trunk(level, sets, random, height, origin, tree),
            Kind::Bending {
                min_height_for_leaves,
                bend_length,
            } => {
                let direction = random_horizontal(random);
                let log_height = height - 1;
                let mut pos = origin;
                Self::place_below_trunk(level, sets, random, off(pos, 0, -1, 0), tree);
                let mut points = Vec::new();
                for i in 0..=log_height {
                    if i + 1 >= log_height + random.next_int_bounded(2) {
                        pos = rel(pos, direction, 1);
                    }
                    if valid_tree_pos(level, pos) {
                        self.place_log(level, sets, random, pos, tree, None);
                    }
                    if i >= *min_height_for_leaves {
                        points.push(Attachment::new(pos, 0, false));
                    }
                    pos = off(pos, 0, 1, 0);
                }
                let length = bend_length.sample(random);
                for _ in 0..=length {
                    if valid_tree_pos(level, pos) {
                        self.place_log(level, sets, random, pos, tree, None);
                    }
                    points.push(Attachment::new(pos, 0, false));
                    pos = rel(pos, direction, 1);
                }
                points
            }
            Kind::UpwardsBranching {
                extra_branch_steps,
                place_branch_per_log_probability,
                extra_branch_length,
                ..
            } => {
                let mut attachments = Vec::new();
                for height_pos in 0..height {
                    let current = origin.y + height_pos;
                    let log_pos = BlockPos::new(origin.x, current, origin.z);
                    if self.place_log(level, sets, random, log_pos, tree, None)
                        && height_pos < height - 1
                        && random.next_float() < *place_branch_per_log_probability
                    {
                        let direction = random_horizontal(random);
                        let length = extra_branch_length.sample(random);
                        let branch_pos = 0.max(length - extra_branch_length.sample(random) - 1);
                        let branch_steps = extra_branch_steps.sample(random);
                        self.upwards_branch(
                            level,
                            sets,
                            random,
                            height,
                            tree,
                            &mut attachments,
                            log_pos,
                            direction,
                            branch_pos,
                            branch_steps,
                        );
                    }
                    if height_pos == height - 1 {
                        attachments.push(Attachment::new(
                            BlockPos::new(origin.x, current + 1, origin.z),
                            0,
                            false,
                        ));
                    }
                }
                attachments
            }
            Kind::Cherry { .. } => self.cherry(level, sets, random, height, origin, tree),
            Kind::Poplar {
                trunk_height_above_branches,
                branch_amount,
            } => {
                Self::place_below_trunk(level, sets, random, off(origin, 0, -1, 0), tree);
                let up_to_branches = height - trunk_height_above_branches.sample(random);
                for y in 0..height {
                    self.place_log(level, sets, random, off(origin, 0, y, 0), tree, None);
                    let mut directions = ALL;
                    super::shuffle(&mut directions, random);
                    let directions: Vec<Direction> = directions
                        .into_iter()
                        .filter(|direction| !matches!(direction, Direction::Up | Direction::Down))
                        .collect();
                    if up_to_branches - 1 == y {
                        let branches = branch_amount.sample(random);
                        for x in 0..branches {
                            let direction = directions[usize::try_from(x).unwrap_or(0).min(3)];
                            self.place_log(
                                level,
                                sets,
                                random,
                                rel(off(origin, 0, y, 0), direction, 1),
                                tree,
                                Some(axis_name(direction)),
                            );
                        }
                    }
                }
                vec![Attachment::new(off(origin, 0, up_to_branches, 0), 0, false)]
            }
        }
    }

    fn leaning_fork_trunk(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        column_height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        Self::place_below_trunk(level, sets, random, off(origin, 0, -1, 0), tree);
        let mut gathered = Vec::new();
        let (lean_direction, lean_from_level, main_end_x, main_end_z, main_top_level) =
            self.climb_leaning_column(level, sets, random, origin, column_height, tree);
        Self::record_foliage_point(&mut gathered, main_end_x, main_top_level, main_end_z, 1);
        if let Some((fork_end_x, fork_end_z, fork_top_level)) = self.climb_side_fork(
            level,
            sets,
            random,
            origin,
            column_height,
            tree,
            lean_direction,
            lean_from_level,
        ) {
            Self::record_foliage_point(&mut gathered, fork_end_x, fork_top_level, fork_end_z, 0);
        }
        gathered
    }

    fn climb_leaning_column(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        base: BlockPos,
        column_height: i32,
        tree: &Tree,
    ) -> (Direction, i32, i32, i32, Option<i32>) {
        // Draw order matters: lean direction first, then its height bound, then its step bound.
        let lean_direction = random_horizontal(random);
        let lean_from_level = column_height - random.next_int_bounded(4) - 1;
        let mut lean_steps_left = 3 - random.next_int_bounded(3);
        let (step_x, _step_y, step_z) = super::steps(lean_direction);
        let (mut drift_x, mut drift_z) = (base.x, base.z);
        let mut foliage_level = None;
        for level_offset in 0..column_height {
            let absolute_level = base.y + level_offset;
            if level_offset >= lean_from_level && lean_steps_left > 0 {
                (drift_x, drift_z, lean_steps_left) =
                    (drift_x + step_x, drift_z + step_z, lean_steps_left - 1);
            }
            let cell_pos = BlockPos::new(drift_x, absolute_level, drift_z);
            if self.place_log(level, sets, random, cell_pos, tree, None) {
                foliage_level = Some(absolute_level + 1);
            }
        }
        (
            lean_direction,
            lean_from_level,
            drift_x,
            drift_z,
            foliage_level,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the fork walk needs the whole placement context"
    )]
    fn climb_side_fork(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        base: BlockPos,
        column_height: i32,
        tree: &Tree,
        lean_direction: Direction,
        lean_from_level: i32,
    ) -> Option<(i32, i32, Option<i32>)> {
        // Draw order matters: the fork direction is drawn even when it matches the lean;
        // only a different direction goes on to draw its start bound and step bound.
        let fork_direction = random_horizontal(random);
        if fork_direction == lean_direction {
            return None;
        }
        let fork_from_level = lean_from_level - random.next_int_bounded(2) - 1;
        let mut fork_steps_left = 1 + random.next_int_bounded(3);
        let (step_x, _step_y, step_z) = super::steps(fork_direction);
        let (mut drift_x, mut drift_z) = (base.x, base.z);
        let mut foliage_level = None;
        let mut level_offset = fork_from_level;
        while level_offset < column_height && fork_steps_left > 0 {
            if level_offset >= 1 {
                let absolute_level = base.y + level_offset;
                (drift_x, drift_z) = (drift_x + step_x, drift_z + step_z);
                let cell_pos = BlockPos::new(drift_x, absolute_level, drift_z);
                if self.place_log(level, sets, random, cell_pos, tree, None) {
                    foliage_level = Some(absolute_level + 1);
                }
            }
            level_offset += 1;
            fork_steps_left -= 1;
        }
        Some((drift_x, drift_z, foliage_level))
    }

    fn record_foliage_point(
        gathered: &mut Vec<Attachment>,
        end_x: i32,
        top_level: Option<i32>,
        end_z: i32,
        crown_offset: i32,
    ) {
        if let Some(foliage_level) = top_level {
            gathered.push(Attachment::new(
                BlockPos::new(end_x, foliage_level, end_z),
                crown_offset,
                false,
            ));
        }
    }

    fn giant(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        let below = off(origin, 0, -1, 0);
        Self::place_below_trunk(level, sets, random, below, tree);
        Self::place_below_trunk(level, sets, random, off(below, 1, 0, 0), tree);
        Self::place_below_trunk(level, sets, random, off(below, 0, 0, 1), tree);
        Self::place_below_trunk(level, sets, random, off(below, 1, 0, 1), tree);
        for hh in 0..height {
            self.place_log_if_free(level, sets, random, off(origin, 0, hh, 0), tree);
            if hh < height - 1 {
                self.place_log_if_free(level, sets, random, off(origin, 1, hh, 0), tree);
                self.place_log_if_free(level, sets, random, off(origin, 1, hh, 1), tree);
                self.place_log_if_free(level, sets, random, off(origin, 0, hh, 1), tree);
            }
        }
        vec![Attachment::new(off(origin, 0, height, 0), 0, true)]
    }

    fn fourfold_trunk(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        column_height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        Self::quadruple_footing(level, sets, random, off(origin, 0, -1, 0), tree);
        let (leaning_x, leaning_z) =
            self.raise_quadruple_column(level, sets, random, column_height, origin, tree);
        let crown_level = origin.y + column_height - 1;
        let mut gathered = vec![Attachment::new(
            BlockPos::new(leaning_x, crown_level, leaning_z),
            0,
            true,
        )];
        self.grow_quadruple_branches(
            level,
            sets,
            random,
            origin,
            crown_level,
            tree,
            &mut gathered,
        );
        gathered
    }

    fn quadruple_footing(
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        anchor: BlockPos,
        tree: &Tree,
    ) {
        // Footing order matters: the provider under a column may draw.
        for (footing_x, footing_z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            Self::place_below_trunk(
                level,
                sets,
                random,
                off(anchor, footing_x, 0, footing_z),
                tree,
            );
        }
    }

    fn raise_quadruple_column(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        column_height: i32,
        base: BlockPos,
        tree: &Tree,
    ) -> (i32, i32) {
        // Draw order matters: drift direction first, then its height bound, then its step bound.
        let drift_direction = random_horizontal(random);
        let drift_start_level = column_height - random.next_int_bounded(4);
        let mut drift_steps_left = 2 - random.next_int_bounded(3);
        let (step_x, _step_y, step_z) = super::steps(drift_direction);
        let (mut column_x, mut column_z) = (base.x, base.z);
        for level_offset in 0..column_height {
            if level_offset >= drift_start_level && drift_steps_left > 0 {
                (column_x, column_z, drift_steps_left) =
                    (column_x + step_x, column_z + step_z, drift_steps_left - 1);
            }
            let column_base = BlockPos::new(column_x, base.y + level_offset, column_z);
            if is_air_or_leaves(level, column_base) {
                for (col_dx, col_dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    self.place_log(
                        level,
                        sets,
                        random,
                        off(column_base, col_dx, 0, col_dz),
                        tree,
                        None,
                    );
                }
            }
        }
        (column_x, column_z)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the branch walk needs the whole placement context"
    )]
    fn grow_quadruple_branches(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        base: BlockPos,
        crown_level: i32,
        tree: &Tree,
        gathered: &mut Vec<Attachment>,
    ) {
        // Draw order matters: cells inside the column footprint draw nothing; each
        // outside cell draws once, and only a winning cell draws its length.
        for side_x in -1..=2 {
            for side_z in -1..=2 {
                let inside_footprint = (0..=1).contains(&side_x) && (0..=1).contains(&side_z);
                if inside_footprint || random.next_int_bounded(3) > 0 {
                    continue;
                }
                let branch_length = random.next_int_bounded(3) + 2;
                for drop in 0..branch_length {
                    self.place_log(
                        level,
                        sets,
                        random,
                        BlockPos::new(base.x + side_x, crown_level - drop - 1, base.z + side_z),
                        tree,
                        None,
                    );
                }
                gathered.push(Attachment::new(
                    BlockPos::new(base.x + side_x, crown_level, base.z + side_z),
                    0,
                    false,
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla method")]
    fn upwards_branch(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        height: i32,
        tree: &Tree,
        attachments: &mut Vec<Attachment>,
        log_pos: BlockPos,
        direction: Direction,
        branch_pos: i32,
        mut branch_steps: i32,
    ) {
        let current = log_pos.y;
        let mut height_along = current + branch_pos;
        let (mut log_x, mut log_z) = (log_pos.x, log_pos.z);
        let (dx, _, dz) = super::steps(direction);
        let mut index = branch_pos;
        while index < height && branch_steps > 0 {
            if index >= 1 {
                let placement = current + index;
                log_x += dx;
                log_z += dz;
                height_along = placement;
                let pos = BlockPos::new(log_x, placement, log_z);
                if self.place_log(level, sets, random, pos, tree, None) {
                    height_along += 1;
                }
                attachments.push(Attachment::new(pos, 0, false));
            }
            index += 1;
            branch_steps -= 1;
        }
        if height_along - current > 1 {
            let foliage = BlockPos::new(log_x, height_along, log_z);
            attachments.push(Attachment::new(foliage, 0, false));
            attachments.push(Attachment::new(off(foliage, 0, -2, 0), 0, false));
        }
    }

    fn cherry(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        let Kind::Cherry {
            branch_count,
            branch_start,
            second_branch_start,
            ..
        } = &self.kind
        else {
            return Vec::new();
        };
        Self::place_below_trunk(level, sets, random, off(origin, 0, -1, 0), tree);
        let first =
            0.max(height - 1 + random.next_int_between_inclusive(branch_start.0, branch_start.1));
        let mut second = 0.max(
            height - 1
                + random.next_int_between_inclusive(second_branch_start.0, second_branch_start.1),
        );
        if second >= first {
            second += 1;
        }
        let count = branch_count.sample(random);
        let middle = count == 3;
        let both = count >= 2;
        let trunk_height = if middle {
            height
        } else if both {
            first.max(second) + 1
        } else {
            first + 1
        };
        for y in 0..trunk_height {
            self.place_log(level, sets, random, off(origin, 0, y, 0), tree, None);
        }
        let mut attachments = Vec::new();
        if middle {
            attachments.push(Attachment::new(off(origin, 0, trunk_height, 0), 0, false));
        }
        let direction = random_horizontal(random);
        attachments.push(self.cherry_branch(
            level,
            sets,
            random,
            height,
            origin,
            tree,
            direction,
            first,
            first < trunk_height - 1,
        ));
        if both {
            attachments.push(self.cherry_branch(
                level,
                sets,
                random,
                height,
                origin,
                tree,
                direction.opposite(),
                second,
                second < trunk_height - 1,
            ));
        }
        attachments
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla method")]
    fn cherry_branch(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        height: i32,
        origin: BlockPos,
        tree: &Tree,
        direction: Direction,
        offset: i32,
        middle_continues: bool,
    ) -> Attachment {
        let Kind::Cherry {
            branch_horizontal_length,
            branch_end_offset_from_top,
            ..
        } = &self.kind
        else {
            return Attachment::new(origin, 0, false);
        };
        // The sideways logs take the axis of the tree's first branch direction.
        let sideways = axis_name(direction);
        let mut log_pos = off(origin, 0, offset, 0);
        let end_offset = height - 1 + branch_end_offset_from_top.sample(random);
        let extend = middle_continues || end_offset < offset;
        let distance = branch_horizontal_length.sample(random) + i32::from(extend);
        let end = off(rel(origin, direction, distance), 0, end_offset, 0);
        let steps = if extend { 2 } else { 1 };
        for _ in 0..steps {
            log_pos = rel(log_pos, direction, 1);
            self.place_log(level, sets, random, log_pos, tree, Some(sideways));
        }
        let vertical = if end.y > log_pos.y {
            Direction::Up
        } else {
            Direction::Down
        };
        loop {
            let distance = manhattan(log_pos, end);
            if distance == 0 {
                return Attachment::new(off(end, 0, 1, 0), 0, false);
            }
            #[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
            let chance = (end.y - log_pos.y).abs() as f32 / distance as f32;
            let grow_vertically = random.next_float() < chance;
            log_pos = rel(
                log_pos,
                if grow_vertically { vertical } else { direction },
                1,
            );
            self.place_log(
                level,
                sets,
                random,
                log_pos,
                tree,
                if grow_vertically {
                    None
                } else {
                    Some(sideways)
                },
            );
        }
    }

    fn splayed_limb_trunk(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        given_height: i32,
        origin: BlockPos,
        tree: &Tree,
    ) -> Vec<Attachment> {
        // The trunk share and the cluster count are worked out in f64 from the full height.
        let full_height = given_height + 2;
        let trunk_height = floor_d(f64::from(full_height) * 0.618);
        Self::place_below_trunk(level, sets, random, off(origin, 0, -1, 0), tree);
        let clusters_per_level = 1.min(floor_d(1.382 + (f64::from(full_height) / 13.0).powf(2.0)));
        let trunk_top_level = origin.y + trunk_height;
        let canopy_points = self.gather_canopy_points(
            level,
            sets,
            random,
            (origin, full_height, trunk_top_level),
            clusters_per_level,
            tree,
        );
        self.finish_canopy_limbs(
            level,
            sets,
            random,
            (origin, full_height, trunk_height),
            &canopy_points,
            tree,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "needs the whole placement context"
    )]
    fn gather_canopy_points(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        frame: (BlockPos, i32, i32),
        clusters_per_level: i32,
        tree: &Tree,
    ) -> Vec<(BlockPos, i32)> {
        let (origin, full_height, trunk_top_level) = frame;
        let mut canopy_points = vec![(off(origin, 0, full_height - 5, 0), trunk_top_level)];
        let mut level_offset = full_height - 5;
        while level_offset >= 0 {
            let shape_value = fancy_tree_shape(full_height, level_offset);
            if shape_value >= 0.0 {
                for _ in 0..clusters_per_level {
                    let attempt_frame = (origin, trunk_top_level, level_offset, shape_value);
                    if let Some(canopy_point) =
                        self.attempt_splayed_limb(level, sets, random, attempt_frame, tree)
                    {
                        canopy_points.push(canopy_point);
                    }
                }
            }
            level_offset -= 1;
        }
        canopy_points
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "needs the whole placement context"
    )]
    fn attempt_splayed_limb(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        frame: (BlockPos, i32, i32, f32),
        tree: &Tree,
    ) -> Option<(BlockPos, i32)> {
        let (origin, trunk_top_level, level_offset, shape_value) = frame;
        // Draw order matters: reach first, then heading, for every attempt.
        let reach = f64::from(shape_value) * (f64::from(random.next_float()) + 0.328);
        let heading = f64::from(random.next_float() * 2.0f32) * std::f64::consts::PI;
        let ox = reach * heading.sin() + 0.5;
        let oz = reach * heading.cos() + 0.5;
        let limb_tip = off(origin, floor_d(ox), level_offset - 1, floor_d(oz));
        let limb_top = off(limb_tip, 0, 5, 0);
        if !self.make_limb(level, sets, random, limb_tip, limb_top, false, tree) {
            return None;
        }
        let (dx, dz) = (origin.x - limb_tip.x, origin.z - limb_tip.z);
        let joining_height = f64::from(limb_tip.y) - f64::from(dx * dx + dz * dz).sqrt() * 0.381;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "truncating cast of the joining height"
        )]
        let joining_level = if joining_height > f64::from(trunk_top_level) {
            trunk_top_level
        } else {
            joining_height as i32
        };
        let joining_base = BlockPos::new(origin.x, joining_level, origin.z);
        self.make_limb(level, sets, random, joining_base, limb_tip, false, tree)
            .then_some((limb_tip, joining_base.y))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "needs the whole placement context"
    )]
    fn finish_canopy_limbs(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        frame: (BlockPos, i32, i32),
        canopy_points: &[(BlockPos, i32)],
        tree: &Tree,
    ) -> Vec<Attachment> {
        let (origin, full_height, trunk_height) = frame;
        self.make_limb(
            level,
            sets,
            random,
            origin,
            off(origin, 0, trunk_height, 0),
            true,
            tree,
        );
        // Finishing order matters: canopy points in the order they were gathered.
        for &(canopy_pos, joining_level) in canopy_points {
            let joining_base = BlockPos::new(origin.x, joining_level, origin.z);
            if joining_base != canopy_pos && trim_branches(full_height, joining_level - origin.y) {
                self.make_limb(level, sets, random, joining_base, canopy_pos, true, tree);
            }
        }
        canopy_points
            .iter()
            .filter(|(_, joining_level)| trim_branches(full_height, joining_level - origin.y))
            .map(|&(canopy_pos, _)| Attachment::new(canopy_pos, 0, false))
            .collect()
    }
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla method")]
    fn make_limb(
        &self,
        level: &mut FeatureLevel<'_>,
        sets: &mut TreeSets,
        random: &mut Random,
        limb_base: BlockPos,
        limb_tip: BlockPos,
        laying: bool,
        tree: &Tree,
    ) -> bool {
        if !laying && limb_base == limb_tip {
            return true;
        }
        // Step order matters: in laying mode the log draws happen in path
        // order; in checking mode the first blocked node stops the walk.
        for node in limb_path(limb_base, limb_tip) {
            if laying {
                let log_direction = log_axis(limb_base, node);
                self.place_log(level, sets, random, node, tree, Some(log_direction));
            } else if !self.is_free(level, node) {
                return false;
            }
        }
        true
    }
}

/// The positions along a limb, both ends included: the step count is the
/// largest axis span, and each position is the interpolation at that step,
/// offset by a half step and floored per axis.
fn limb_path(limb_base: BlockPos, limb_tip: BlockPos) -> impl Iterator<Item = BlockPos> {
    let span = (
        limb_tip.x - limb_base.x,
        limb_tip.y - limb_base.y,
        limb_tip.z - limb_base.z,
    );
    let step_count = span.0.abs().max(span.1.abs().max(span.2.abs()));
    // Per-axis float division, x then y then z.
    #[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
    let slope = (
        span.0 as f32 / step_count as f32,
        span.1 as f32 / step_count as f32,
        span.2 as f32 / step_count as f32,
    );
    (0..=step_count).map(move |step_index| {
        #[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
        let along = step_index as f32;
        off(
            limb_base,
            floor_f(0.5f32 + along * slope.0),
            floor_f(0.5f32 + along * slope.1),
            floor_f(0.5f32 + along * slope.2),
        )
    })
}

/// `FancyTrunkPlacer.getLogAxis`.
fn log_axis(start: BlockPos, pos: BlockPos) -> &'static str {
    let xdiff = (pos.x - start.x).abs();
    let zdiff = (pos.z - start.z).abs();
    let maxdiff = xdiff.max(zdiff);
    if maxdiff > 0 {
        if xdiff == maxdiff { "x" } else { "z" }
    } else {
        "y"
    }
}

/// `FancyTrunkPlacer.trimBranches`.
fn trim_branches(height: i32, local_y: i32) -> bool {
    f64::from(local_y) >= f64::from(height) * 0.2
}

/// `FancyTrunkPlacer.treeShape`: the canopy reach at one trunk level, negative
/// below the branching cut-off and zero outside the dome.
#[allow(clippy::cast_precision_loss, reason = "Java float arithmetic")]
fn fancy_tree_shape(full_height: i32, level_from_base: i32) -> f32 {
    // Draw-free, but the float sequence is pinned: cut-off test, half height,
    // gap from the centre, then the chord under the root. The low band wins
    // over the far band when both apply.
    let below_cutoff = (level_from_base as f32) < full_height as f32 * 0.3f32;
    let half_height = full_height as f32 / 2.0f32;
    let centre_gap = half_height - level_from_base as f32;
    let chord = (half_height * half_height - centre_gap * centre_gap).sqrt();
    match (
        below_cutoff,
        centre_gap == 0.0,
        centre_gap >= half_height || centre_gap <= -half_height,
    ) {
        (true, _, _) => -1.0,
        (_, true, _) => half_height * 0.5f32,
        (_, _, true) => 0.0,
        _ => chord * 0.5f32,
    }
}

/// Java's `(int)` cast of a float.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) cast saturates the same way"
)]
fn java_int(value: f32) -> i32 {
    value as i32
}

#[cfg(test)]
mod tests {
    use super::fancy_tree_shape;

    /// The canopy width curve: the low-level cut-off wins over the far-level
    /// cut-off (both apply to a level below the trunk), the centre level takes
    /// the full half height, far levels take nothing, and the rest is the
    /// halved chord. Bit patterns pin the float arithmetic exactly.
    #[test]
    fn fancy_shape_bands_and_their_precedence() {
        let cases = [
            // (height, level, expected bits)
            (10, 2, (-1.0_f32).to_bits()),
            (10, -10, (-1.0_f32).to_bits()),
            (7, 2, (-1.0_f32).to_bits()),
            (10, 3, 1_074_963_574),
            (10, 5, 2.5_f32.to_bits()),
            (10, 9, 1.5_f32.to_bits()),
            (10, 10, 0.0_f32.to_bits()),
            (10, 11, 0.0_f32.to_bits()),
            (20, 6, 1_083_352_182),
            (7, 3, 1_071_494_103),
        ];
        for (height, level, expected) in cases {
            assert_eq!(
                fancy_tree_shape(height, level).to_bits(),
                expected,
                "height {height}, level {level}"
            );
        }
    }
}
