//! `WalkNodeEvaluator` (M11a design §3.5 PF, P3.2, P3.3, P5).
//!
//! The walk evaluator types each cell from its block and its neighbours
//! (`static_path_type`), combines the cells of the mob's box (`box_type`) and expands a node
//! to its four sides and four diagonals, stepping up, jumping and falling as vanilla does
//! (`walk_neighbors`).
//! The amphibious evaluator reuses it with `amphibious` set: water then types as
//! `WATER_BORDER` next to a blocked cell, floats and needs no jump or fall.

use rustc_hash::FxHashMap;

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::{EvalFlags, NodeEvaluator};
use crate::entity::EntityRef;
use crate::entity::ai::path::context::{PathMob, PathfindingContext};
use crate::entity::ai::path::node::{NodeArena, NodeId, Target};
use crate::entity::ai::path::types::{PathMode, PathType, is_pathfindable};
use crate::entity::physics::collide::no_collision;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

/// `DEFAULT_MOB_JUMP_HEIGHT`.
const DEFAULT_JUMP_HEIGHT: f64 = 1.125;

/// The horizontal directions in vanilla's `Direction.Plane.HORIZONTAL` order (north, east,
/// south, west) as x and z steps; each one's clockwise neighbour is the next.
const HORIZONTAL: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];

/// `WalkNodeEvaluator`.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkNodeEvaluator {
    /// The door, float and fence flags.
    pub flags: EvalFlags,
    /// The amphibious evaluator's walk part (`isAmphibious`).
    pub amphibious: bool,
    /// `entityWidth`: `floor(width + 1)`, set by `prepare`.
    pub entity_width: i32,
    /// `entityHeight`: `floor(height + 1)`, set by `prepare`.
    pub entity_height: i32,
    /// `entityDepth`: `floor(width + 1)`, set by `prepare`.
    pub entity_depth: i32,
    /// `pathTypesByPosCacheByMob`: the mob-sized type per position, for one search.
    mob_types: FxHashMap<i64, PathType>,
    /// `collisionCache`: whether a box collides, for one search.
    collisions: FxHashMap<[u64; 6], bool>,
    /// `reusableNeighbors`: the side nodes of the node being expanded, per direction.
    sides: [Option<NodeId>; 4],
}

impl Default for WalkNodeEvaluator {
    fn default() -> Self {
        Self::new(false)
    }
}

impl WalkNodeEvaluator {
    /// A walk evaluator (`amphibious`: the amphibious evaluator's walk part). Doors can be
    /// passed and nothing else is allowed, as a fresh vanilla evaluator.
    pub fn new(amphibious: bool) -> Self {
        Self {
            flags: EvalFlags {
                can_pass_doors: true,
                can_open_doors: false,
                can_float: false,
                can_walk_over_fences: false,
            },
            amphibious,
            entity_width: 1,
            entity_height: 1,
            entity_depth: 1,
            mob_types: FxHashMap::default(),
            collisions: FxHashMap::default(),
            sides: [None; 4],
        }
    }

    /// `getPathTypeStatic(context, x, y, z)` (P3.2): an open cell over a solid one is
    /// walkable unless a neighbour is dangerous; over fire, cactus, honey, powder snow,
    /// dripstone or a trapdoor it takes that danger's type.
    pub(crate) fn static_path_type(
        cx: &mut PathfindingContext<'_>,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let raw = cx.raw(x, y, z);
        if raw != PathType::Open || y < cx.min_y() + 1 {
            return raw;
        }
        match cx.raw(x, y - 1, z) {
            PathType::Open | PathType::Water | PathType::Lava | PathType::Walkable => {
                PathType::Open
            }
            PathType::Fire => PathType::Fire,
            PathType::Damaging => PathType::Damaging,
            PathType::StickyHoney => PathType::StickyHoney,
            PathType::PowderSnow => PathType::OnTopOfPowderSnow,
            PathType::DamageCautious => PathType::DamageCautious,
            PathType::Trapdoor => PathType::OnTopOfTrapdoor,
            _ => Self::check_neighbour_blocks(cx, x, y, z, PathType::Walkable),
        }
    }

    /// `checkNeighbourBlocks(context, x, y, z, fallback)`: the first dangerous raw type among
    /// the 24 cells around the column (x, then y, then z from -1 to 1), else `fallback`.
    pub(crate) fn check_neighbour_blocks(
        cx: &mut PathfindingContext<'_>,
        x: i32,
        y: i32,
        z: i32,
        fallback: PathType,
    ) -> PathType {
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if dx == 0 && dz == 0 {
                        continue;
                    }
                    match cx.raw(x + dx, y + dy, z + dz) {
                        PathType::Damaging => return PathType::DamagingInNeighbor,
                        PathType::Fire | PathType::Lava => return PathType::FireInNeighbor,
                        PathType::Water => return PathType::WaterBorder,
                        PathType::DamageCautious => return PathType::DamageCautious,
                        _ => {}
                    }
                }
            }
        }
        fallback
    }

    /// The amphibious evaluator's `getPathType`: raw water is `WATER_BORDER` next to a raw
    /// blocked cell (in `Direction` order) and `WATER` otherwise; anything else is
    /// [`WalkNodeEvaluator::static_path_type`].
    pub(crate) fn amphibious_path_type(
        cx: &mut PathfindingContext<'_>,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        const SIDES: [(i32, i32, i32); 6] = [
            (0, -1, 0),
            (0, 1, 0),
            (0, 0, -1),
            (0, 0, 1),
            (-1, 0, 0),
            (1, 0, 0),
        ];
        if cx.raw(x, y, z) != PathType::Water {
            return Self::static_path_type(cx, x, y, z);
        }
        for (dx, dy, dz) in SIDES {
            if cx.raw(x + dx, y + dy, z + dz) == PathType::Blocked {
                return PathType::WaterBorder;
            }
        }
        PathType::Water
    }

    /// This evaluator's `getPathType` of one cell.
    fn cell_type(
        cx: &mut PathfindingContext<'_>,
        amphibious: bool,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        if amphibious {
            Self::amphibious_path_type(cx, x, y, z)
        } else {
            Self::static_path_type(cx, x, y, z)
        }
    }

    /// The type over the mob's box, each cell from `cell` (P3.3, `getPathTypeOfMob`): the box
    /// grows toward +x, +y and +z from the node; doors and rails are adjusted per cell, then
    /// the cells combine (a fence or an impassable rail wins, then the first impassable type,
    /// then the highest malus, the later type on ties), and the node cell's own type caps a
    /// big mob at `BIG_MOBS_CLOSE_TO_DANGER` or keeps a small mob's open cell open.
    pub(crate) fn box_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
        cell: &mut dyn FnMut(&mut PathfindingContext<'_>, i32, i32, i32) -> PathType,
    ) -> PathType {
        let flags = self.flags;
        let mut set: u32 = 0;
        for dx in 0..self.entity_width {
            for dy in 0..self.entity_height {
                for dz in 0..self.entity_depth {
                    let mut t = cell(cx, x + dx, y + dy, z + dz);
                    if t == PathType::DoorWoodClosed && flags.can_open_doors && flags.can_pass_doors
                    {
                        t = PathType::WalkableDoor;
                    }
                    if t == PathType::DoorOpen && !flags.can_pass_doors {
                        t = PathType::Blocked;
                    }
                    let at = mob.block_pos;
                    if t == PathType::Rail
                        && cell(cx, at.x, at.y, at.z) != PathType::Rail
                        && cell(cx, at.x, at.y - 1, at.z) != PathType::Rail
                    {
                        t = PathType::UnpassableRail;
                    }
                    set |= 1 << (t as u32);
                }
            }
        }
        let has = |t: PathType| set & (1 << (t as u32)) != 0;
        if set.is_power_of_two() {
            return PathType::ALL
                .into_iter()
                .find(|&t| has(t))
                .unwrap_or(PathType::Blocked);
        }
        if has(PathType::Fence) {
            return PathType::Fence;
        }
        if has(PathType::UnpassableRail) {
            return PathType::UnpassableRail;
        }
        let mut highest = PathType::Blocked;
        let mut highest_malus = mob.malus(highest);
        for t in PathType::ALL.into_iter().filter(|&t| has(t)) {
            let m = mob.malus(t);
            if m < 0.0 {
                return t;
            }
            if m >= highest_malus {
                highest_malus = m;
                highest = t;
            }
        }
        let current = cell(cx, x, y, z);
        if self.entity_width > 1 {
            if mob.malus(current) < highest_malus
                && mob.malus(PathType::BigMobsCloseToDanger) < highest_malus
            {
                PathType::BigMobsCloseToDanger
            } else {
                highest
            }
        } else if current == PathType::Open && highest != PathType::Open && highest_malus == 0.0 {
            PathType::Open
        } else {
            highest
        }
    }

    /// `getFloorLevel(pos)`: the top of the block below's collision shape (`y - 1` plus its
    /// height, 0 when empty), or `y + 0.5` in floatable water for a floating or amphibious
    /// evaluator (`float_or_amph`).
    pub(crate) fn floor_level(
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        pos: BlockPos,
        float_or_amph: bool,
    ) -> f64 {
        let _ = mob;
        if float_or_amph && is_floatable(cx.state(pos)) {
            return f64::from(pos.y) + 0.5;
        }
        static_floor_level(cx.world, pos)
    }

    /// This evaluator's `getFloorLevel` (floating in water when it can float or is
    /// amphibious), read once per position and search through the arena's floor memo.
    pub(crate) fn floor_level_of(
        &self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        x: i32,
        y: i32,
        z: i32,
    ) -> f64 {
        let pos = BlockPos::new(x, y, z);
        let key = pos.pack();
        if let Some(&floor) = arena.floors.get(&key) {
            return floor;
        }
        let float = self.flags.can_float || self.amphibious;
        let floor = Self::floor_level(cx, mob, pos, float);
        arena.floors.insert(key, floor);
        floor
    }

    /// `getCachedPathType(x, y, z)`: the mob-sized type, memoised for the search.
    pub(crate) fn cached_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let key = BlockPos::new(x, y, z).pack();
        if let Some(&t) = self.mob_types.get(&key) {
            return t;
        }
        let amphibious = self.amphibious;
        let t = self.box_type(cx, mob, x, y, z, &mut |cx, x, y, z| {
            Self::cell_type_cached(cx, amphibious, x, y, z)
        });
        self.mob_types.insert(key, t);
        t
    }

    /// [`WalkNodeEvaluator::cell_type`] memoised for one search in
    /// [`PathfindingContext::cells`]: the box of one node overlaps the boxes of its
    /// neighbours, so the same cell is typed several times per search. The level cannot
    /// change inside a search, and the evaluator's `prepare` clears the map, so an answer is
    /// never kept across one.
    fn cell_type_cached(
        cx: &mut PathfindingContext<'_>,
        amphibious: bool,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let key = BlockPos::new(x, y, z).pack();
        if let Some(&t) = cx.cells.get(&key) {
            return t;
        }
        let t = Self::cell_type(cx, amphibious, x, y, z);
        cx.cells.insert(key, t);
        t
    }

    /// `canStartAt(pos)`: the mob-sized type is not open and passable.
    fn can_start_at(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> bool {
        let t = self.cached_type(cx, mob, x, y, z);
        t != PathType::Open && mob.malus(t) >= 0.0
    }

    /// `getStartNode(pos)`: the node with its mob-sized type and that type's malus.
    fn start_node(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        pos: BlockPos,
    ) -> NodeId {
        let id = arena.get(pos.x, pos.y, pos.z);
        let n = *arena.node(id);
        let t = self.cached_type(cx, mob, n.x, n.y, n.z);
        let node = arena.node_mut(id);
        node.ty = t;
        node.cost_malus = mob.malus(t);
        id
    }

    /// The walk evaluator's `getStart` (P5): the mob's column at its feet (climbing to the
    /// water's surface when floating, scanning down when airborne), or the first box corner
    /// it can start at.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    #[allow(
        clippy::unnecessary_wraps,
        reason = "mirrors the evaluator's getStart, which may fail"
    )]
    pub(crate) fn walk_start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
    ) -> Option<NodeId> {
        let bx = mob.pos.x.floor() as i32;
        let bz = mob.pos.z.floor() as i32;
        let mut start_y = mob.block_pos.y;
        if mob.stands_on_lava && is_lava_state(cx.state(BlockPos::new(bx, start_y, bz))) {
            // `canStandOnFluid(lava)`: up the column to its last lava block.
            while is_lava_state(cx.state(BlockPos::new(bx, start_y, bz))) {
                start_y += 1;
            }
            start_y -= 1;
        } else if self.flags.can_float && mob.in_floatable {
            while is_floatable(cx.state(BlockPos::new(bx, start_y, bz))) {
                start_y += 1;
            }
            start_y -= 1;
        } else if mob.on_ground {
            start_y = (mob.pos.y + 0.5).floor() as i32;
        } else {
            let mut y = (mob.pos.y + 1.0).floor() as i32;
            let min_y = cx.min_y();
            while y > min_y {
                start_y = y;
                y -= 1;
                let below = cx.state(BlockPos::new(bx, y, bz));
                if !plank_data::blocks::is_air(below) && !is_pathfindable(below, PathMode::Land) {
                    break;
                }
            }
        }
        let at = mob.block_pos;
        if !self.can_start_at(cx, mob, at.x, start_y, at.z) {
            let b = mob.aabb;
            let corners = [(b[0], b[2]), (b[0], b[5]), (b[3], b[2]), (b[3], b[5])];
            for (x, z) in corners {
                let (x, z) = (x.floor() as i32, z.floor() as i32);
                if self.can_start_at(cx, mob, x, start_y, z) {
                    return Some(self.start_node(cx, mob, arena, BlockPos::new(x, start_y, z)));
                }
            }
        }
        Some(self.start_node(cx, mob, arena, BlockPos::new(at.x, start_y, at.z)))
    }

    /// The walk evaluator's `getNeighbors` (P5): the four sides in north, east, south, west
    /// order, then the diagonals (each side with its clockwise neighbour) that both sides
    /// allow.
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    pub(crate) fn walk_neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        cur: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        let pos = *arena.node(cur);
        let mut count = 0;
        let above = self.cached_type(cx, mob, pos.x, pos.y + 1, pos.z);
        let current = self.cached_type(cx, mob, pos.x, pos.y, pos.z);
        let jump = if mob.malus(above) >= 0.0 && current != PathType::StickyHoney {
            f32::max(1.0, mob.step_height).floor() as i32
        } else {
            0
        };
        let height = self.floor_level_of(cx, mob, arena, pos.x, pos.y, pos.z);
        for (i, &(dx, dz)) in HORIZONTAL.iter().enumerate() {
            let node = self.find_accepted_node(
                cx,
                mob,
                arena,
                (pos.x + dx, pos.y, pos.z + dz),
                jump,
                height,
                (dx, dz),
                current,
            );
            self.sides[i] = node;
            if let Some(id) = node {
                let n = arena.node(id);
                let cur_malus = arena.node(cur).cost_malus;
                if !n.closed && (n.cost_malus >= 0.0 || cur_malus < 0.0) && count < out.len() {
                    out[count] = id;
                    count += 1;
                }
            }
        }
        for i in 0..4 {
            let second = (i + 1) % 4;
            if !self.diagonal_sides_allow(mob, arena, cur, self.sides[i], self.sides[second]) {
                continue;
            }
            let (dx, dz) = HORIZONTAL[i];
            let (dx2, dz2) = HORIZONTAL[second];
            let node = self.find_accepted_node(
                cx,
                mob,
                arena,
                (pos.x + dx + dx2, pos.y, pos.z + dz + dz2),
                jump,
                height,
                (dx, dz),
                current,
            );
            if let Some(id) = node {
                let n = arena.node(id);
                if !n.closed
                    && n.ty != PathType::WalkableDoor
                    && n.cost_malus >= 0.0
                    && count < out.len()
                {
                    out[count] = id;
                    count += 1;
                }
            }
        }
        count
    }

    /// `isDiagonalValid(pos, ew, ns)`: both side nodes exist, neither is above the node nor a
    /// walkable door, a mob wider than a block refuses costly sides, and each side is lower,
    /// passable, or one of two fence posts a thin mob squeezes between.
    #[allow(clippy::unused_self, reason = "an evaluator method like vanilla's")]
    fn diagonal_sides_allow(
        &self,
        mob: &PathMob,
        arena: &NodeArena,
        cur: NodeId,
        ew: Option<NodeId>,
        ns: Option<NodeId>,
    ) -> bool {
        let (Some(ew), Some(ns)) = (ew, ns) else {
            return false;
        };
        let pos = arena.node(cur);
        let (ew, ns) = (arena.node(ew), arena.node(ns));
        if ns.y > pos.y || ew.y > pos.y {
            return false;
        }
        if ew.ty == PathType::WalkableDoor || ns.ty == PathType::WalkableDoor {
            return false;
        }
        if mob.width > 1.0 && (ew.cost_malus > 0.0 || ns.cost_malus > 0.0) {
            return false;
        }
        let between_posts =
            ns.ty == PathType::Fence && ew.ty == PathType::Fence && f64::from(mob.width) < 0.5;
        (ns.y < pos.y || ns.cost_malus >= 0.0 || between_posts)
            && (ew.y < pos.y || ew.cost_malus >= 0.0 || between_posts)
    }

    /// `findAcceptedNode(x, y, z, jumpSize, nodeHeight, travelDirection, currentType)` (P5):
    /// the node a mob standing on a node `node_height` high reaches at `at`, stepping up to
    /// `jump` blocks, falling to the ground, sinking through water, or a closed fence or door
    /// node that only feeds the diagonal check. `step` is the travel direction's x and z.
    #[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
    pub(crate) fn find_accepted_node(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        at: (i32, i32, i32),
        jump: i32,
        node_height: f64,
        step: (i32, i32),
        current: PathType,
    ) -> Option<NodeId> {
        let (x, y, z) = at;
        let max_y_target = self.floor_level_of(cx, mob, arena, x, y, z);
        if max_y_target - node_height > f64::max(DEFAULT_JUMP_HEIGHT, f64::from(mob.step_height)) {
            return None;
        }
        let t = self.cached_type(cx, mob, x, y, z);
        let cost = mob.malus(t);
        let mut best = (cost >= 0.0).then(|| update_cost_to_max(arena, x, y, z, t, cost));
        if has_partial_collision(current)
            && let Some(id) = best
            && arena.node(id).cost_malus >= 0.0
            && !self.can_reach_without_collision(cx, mob, arena, id)
        {
            best = None;
        }
        if t == PathType::Walkable || (self.amphibious && t == PathType::Water) {
            return best;
        }
        let best_impassable = best.is_none_or(|id| arena.node(id).cost_malus < 0.0);
        if best_impassable
            && jump > 0
            && (t != PathType::Fence || self.flags.can_walk_over_fences)
            && t != PathType::UnpassableRail
            && t != PathType::Trapdoor
            && t != PathType::PowderSnow
        {
            self.try_jump_on(cx, mob, arena, at, jump, node_height, step, current)
        } else if !self.amphibious && t == PathType::Water && !self.flags.can_float {
            self.first_non_water_below(cx, mob, arena, x, y, z, best)
        } else if t == PathType::Open {
            Some(self.first_ground_below(cx, mob, arena, x, y, z))
        } else if has_partial_collision(t) && best.is_none() {
            let id = arena.get(x, y, z);
            let node = arena.node_mut(id);
            node.closed = true;
            node.ty = t;
            node.cost_malus = t.default_malus();
            Some(id)
        } else {
            best
        }
    }

    /// `tryJumpOn`: the node one block up; a mob thinner than a block also needs head room
    /// over the column it comes from.
    #[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    fn try_jump_on(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        at: (i32, i32, i32),
        jump: i32,
        node_height: f64,
        step: (i32, i32),
        current: PathType,
    ) -> Option<NodeId> {
        let (x, y, z) = at;
        let above = self.find_accepted_node(
            cx,
            mob,
            arena,
            (x, y + 1, z),
            jump - 1,
            node_height,
            step,
            current,
        )?;
        if mob.width >= 1.0 {
            return Some(above);
        }
        let a = *arena.node(above);
        if a.ty != PathType::Open && a.ty != PathType::Walkable {
            return Some(above);
        }
        let centre_x = f64::from(x - step.0) + 0.5;
        let centre_z = f64::from(z - step.1) + 0.5;
        let half = f64::from(mob.width) / 2.0;
        let floor = self.floor_level_of(
            cx,
            mob,
            arena,
            centre_x.floor() as i32,
            y + 1,
            centre_z.floor() as i32,
        );
        let top =
            f64::from(mob.height) + self.floor_level_of(cx, mob, arena, a.x, a.y, a.z) - 0.002;
        let grow = [
            centre_x - half,
            floor + 0.001,
            centre_z - half,
            centre_x + half,
            top,
            centre_z + half,
        ];
        if self.has_collisions(cx, mob, &grow) {
            None
        } else {
            Some(above)
        }
    }

    /// `tryFindFirstNonWaterBelow`: down through water, each water node at the max cost; the
    /// last one, or `best` when the cell below is not water.
    #[allow(clippy::too_many_arguments, reason = "vanilla's parameter list")]
    fn first_non_water_below(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        x: i32,
        y: i32,
        z: i32,
        mut best: Option<NodeId>,
    ) -> Option<NodeId> {
        let min_y = cx.min_y();
        let mut y = y - 1;
        while y > min_y {
            let t = self.cached_type(cx, mob, x, y, z);
            if t != PathType::Water {
                return best;
            }
            best = Some(update_cost_to_max(arena, x, y, z, t, mob.malus(t)));
            y -= 1;
        }
        best
    }

    /// `tryFindFirstGroundNodeBelow`: the first cell below that is not open (blocked when
    /// impassable), or a blocked node once the fall exceeds `getMaxFallDistance`.
    fn first_ground_below(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        x: i32,
        y: i32,
        z: i32,
    ) -> NodeId {
        let min_y = cx.min_y();
        let max_fall = mob.fall.max_fall_distance();
        let mut cy = y - 1;
        while cy >= min_y {
            if y - cy > max_fall {
                return blocked_node(arena, x, cy, z);
            }
            let t = self.cached_type(cx, mob, x, cy, z);
            let cost = mob.malus(t);
            if t != PathType::Open {
                if cost >= 0.0 {
                    return update_cost_to_max(arena, x, cy, z, t, cost);
                }
                return blocked_node(arena, x, cy, z);
            }
            cy -= 1;
        }
        blocked_node(arena, x, y, z)
    }

    /// `canReachWithoutCollision(node)`: sweeps the mob's live box toward the node in steps
    /// no longer than the box's average size.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "vanilla's ceil to int and int to float"
    )]
    fn can_reach_without_collision(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &NodeArena,
        id: NodeId,
    ) -> bool {
        let node = arena.node(id);
        let mut bb = mob.aabb;
        let size = [bb[3] - bb[0], bb[4] - bb[1], bb[5] - bb[2]];
        let delta = [
            f64::from(node.x) - mob.pos.x + size[0] / 2.0,
            f64::from(node.y) - mob.pos.y + size[1] / 2.0,
            f64::from(node.z) - mob.pos.z + size[2] / 2.0,
        ];
        let length = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
        let average = (size[0] + size[1] + size[2]) / 3.0;
        let steps = (length / average).ceil() as i32;
        if steps <= 0 {
            return true;
        }
        let scale = f64::from(1.0f32 / steps as f32);
        let delta = delta.map(|d| d * scale);
        for _ in 0..steps {
            bb = [
                bb[0] + delta[0],
                bb[1] + delta[1],
                bb[2] + delta[2],
                bb[3] + delta[0],
                bb[4] + delta[1],
                bb[5] + delta[2],
            ];
            if self.has_collisions(cx, mob, &bb) {
                return false;
            }
        }
        true
    }

    /// `hasCollisions(box)`: `!noCollision(mob, box)`, memoised per box for the search. The
    /// navigation region has no entity collisions.
    fn has_collisions(&mut self, cx: &PathfindingContext<'_>, mob: &PathMob, aabb: &Aabb) -> bool {
        let key = aabb.map(f64::to_bits);
        if let Some(&hit) = self.collisions.get(&key) {
            return hit;
        }
        let context = CollisionContext {
            // The mob's own context (`CollisionContext.of(mob)`): only its presence and its
            // feet matter to the block shapes it meets.
            entity: Some(EntityRef::Stored(-1)),
            entity_bottom: mob.pos.y,
            stands_on_lava: mob.stands_on_lava,
            ..CollisionContext::empty()
        };
        let hit = !no_collision(cx.world, aabb, &context);
        self.collisions.insert(key, hit);
        hit
    }
}

/// `getNodeAndUpdateCostToMax`: the node with type `t` and the larger of its malus and `cost`.
fn update_cost_to_max(
    arena: &mut NodeArena,
    x: i32,
    y: i32,
    z: i32,
    t: PathType,
    cost: f32,
) -> NodeId {
    let id = arena.get(x, y, z);
    let node = arena.node_mut(id);
    node.ty = t;
    node.cost_malus = node.cost_malus.max(cost);
    id
}

/// `getBlockedNode`: type `BLOCKED`, malus -1.
fn blocked_node(arena: &mut NodeArena, x: i32, y: i32, z: i32) -> NodeId {
    let id = arena.get(x, y, z);
    let node = arena.node_mut(id);
    node.ty = PathType::Blocked;
    node.cost_malus = -1.0;
    id
}

/// `doesBlockHavePartialCollision`: fences and closed doors.
fn has_partial_collision(t: PathType) -> bool {
    matches!(
        t,
        PathType::Fence | PathType::DoorWoodClosed | PathType::DoorIronClosed
    )
}

/// The state's fluid is lava (`#minecraft:lava`).
fn is_lava_state(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.fluid.is_lava())
}

/// The state's fluid is in `#entity_floatable` (water).
fn is_floatable(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.fluid.is_water())
}

/// The static `getFloorLevel(level, pos)`: the block below's collision top.
pub(crate) fn static_floor_level(world: &dyn BlockWorld, pos: BlockPos) -> f64 {
    let below = BlockPos::new(pos.x, pos.y - 1, pos.z);
    let shape = collision_shape_for(world, world.state(below), below, &CollisionContext::empty());
    let top = shape.iter().map(|b| b[4]).reduce(f64::max).unwrap_or(0.0);
    f64::from(below.y) + top
}

impl NodeEvaluator for WalkNodeEvaluator {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    fn prepare(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &mut PathMob,
        arena: &mut NodeArena,
    ) {
        arena.clear();
        cx.cells.clear();
        self.mob_types.clear();
        self.collisions.clear();
        self.sides = [None; 4];
        self.entity_width = (mob.width + 1.0).floor() as i32;
        self.entity_height = (mob.height + 1.0).floor() as i32;
        self.entity_depth = (mob.width + 1.0).floor() as i32;
    }

    fn done(&mut self, mob: &mut PathMob) {
        let _ = mob;
        self.mob_types.clear();
        self.collisions.clear();
    }

    fn start(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        e: &mut JavaRandom,
    ) -> Option<NodeId> {
        let _ = e;
        self.walk_start(cx, mob, arena)
    }

    #[allow(clippy::cast_possible_truncation, reason = "vanilla's floor to int")]
    fn target(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        arena: &mut NodeArena,
        x: f64,
        y: f64,
        z: f64,
    ) -> Target {
        let _ = cx;
        Target::new(arena.get(x.floor() as i32, y.floor() as i32, z.floor() as i32))
    }

    fn neighbors(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        arena: &mut NodeArena,
        current: NodeId,
        out: &mut [NodeId; 32],
    ) -> usize {
        self.walk_neighbors(cx, mob, arena, current, out)
    }

    fn path_type(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let _ = mob;
        Self::cell_type(cx, self.amphibious, x, y, z)
    }

    fn path_type_of_mob(
        &mut self,
        cx: &mut PathfindingContext<'_>,
        mob: &PathMob,
        x: i32,
        y: i32,
        z: i32,
    ) -> PathType {
        let amphibious = self.amphibious;
        self.box_type(cx, mob, x, y, z, &mut |cx, x, y, z| {
            Self::cell_type(cx, amphibious, x, y, z)
        })
    }

    fn flags(&self) -> EvalFlags {
        self.flags
    }

    fn flags_mut(&mut self) -> &mut EvalFlags {
        &mut self.flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::path::fixture::{
        self, compare, load_digests, oracle_path_cases, oracle_text, run_path_scripts,
        walk_evaluator, write_digest,
    };
    use crate::world::memory::MemoryWorld;

    const DIGEST: &str = include_str!("../../testdata/path_walk.digest");

    /// Every `case path` of `walk.fx`: the path, the open heap in array order and the closed
    /// set, node by node with their costs (`P`, `O` and `Q` lines).
    #[test]
    fn walk_paths_match_the_oracle() {
        let lines = run_path_scripts("walk_", &walk_evaluator);
        let expected = load_digests(DIGEST);
        let oracle = oracle_text("path.txt").map(|t| oracle_path_cases(&t, "walk_"));
        let matched = compare("path walk", &expected, "walk_", &lines, oracle.as_ref());
        assert_eq!(matched, lines.len());
        assert_eq!(matched, 269);
    }

    /// Regenerates `path_walk.digest` from the oracle text.
    #[test]
    #[ignore = "writes testdata/path_walk.digest from PLANK_M11_ORACLE_DIR"]
    fn write_path_walk_digest() {
        let text = oracle_text("path.txt").expect("PLANK_M11_ORACLE_DIR with path.txt");
        let entries: Vec<(String, String)> =
            oracle_path_cases(&text, "walk_").into_iter().collect();
        write_digest("path_walk.digest", &entries);
    }

    fn world_with(blocks: &[((i32, i32, i32), &str)]) -> MemoryWorld {
        let mut world = MemoryWorld::new();
        for x in -4..=8 {
            for z in -4..=8 {
                world.put(BlockPos::new(x, 63, z), fixture::state("stone"));
            }
        }
        for &((x, y, z), s) in blocks {
            world.put(BlockPos::new(x, y, z), fixture::state(s));
        }
        world
    }

    type Probe<'a> = dyn FnOnce(&mut WalkNodeEvaluator, &mut PathfindingContext<'_>, &mut PathMob, &mut NodeArena)
        + 'a;

    fn run(world: &MemoryWorld, mob_name: &str, f: Box<Probe<'_>>) {
        let facts = fixture::mob_facts(mob_name);
        let mut mob = fixture::path_mob(&facts, plank_types::Vec3::new(0.5, 64.0, 0.5));
        let mut eval = WalkNodeEvaluator::new(false);
        eval.flags = fixture::flags_of(&facts.profile);
        let mut cache = crate::entity::ai::path::cache::PathTypeCache::default();
        let mut arena = NodeArena::default();
        let mut cx = PathfindingContext {
            world,
            cache: &mut cache,
            mob_pos: mob.block_pos,
            cells: Default::default(),
        };
        eval.prepare(&mut cx, &mut mob, &mut arena);
        f(&mut eval, &mut cx, &mut mob, &mut arena);
        eval.done(&mut mob);
    }

    #[test]
    fn static_types_read_the_floor_and_the_neighbours() {
        let world = world_with(&[((2, 64, 0), "cactus"), ((0, 64, 4), "water")]);
        run(
            &world,
            "zombie",
            Box::new(|_, cx, _, _| {
                let at = |cx: &mut PathfindingContext<'_>, x, y, z| {
                    WalkNodeEvaluator::static_path_type(cx, x, y, z)
                };
                assert_eq!(at(cx, 0, 64, 0), PathType::Walkable);
                assert_eq!(at(cx, 1, 64, 0), PathType::DamagingInNeighbor);
                assert_eq!(at(cx, 0, 65, 0), PathType::Open);
                assert_eq!(at(cx, 0, 64, 3), PathType::WaterBorder);
                assert_eq!(at(cx, 2, 65, 0), PathType::Damaging);
                assert_eq!(
                    WalkNodeEvaluator::amphibious_path_type(cx, 0, 64, 4),
                    PathType::WaterBorder
                );
            }),
        );
    }

    #[test]
    fn closed_wooden_doors_open_only_for_door_openers() {
        let door = "oak_door[facing=north,half=lower,hinge=left,open=false,powered=false]";
        let top = "oak_door[facing=north,half=upper,hinge=left,open=false,powered=false]";
        let world = world_with(&[((1, 64, 0), door), ((1, 65, 0), top)]);
        run(
            &world,
            "zombie",
            Box::new(|eval, cx, mob, _| {
                let t = eval.path_type_of_mob(cx, mob, 1, 64, 0);
                assert_eq!(t, PathType::DoorWoodClosed);
            }),
        );
        run(
            &world,
            "villager",
            Box::new(|eval, cx, mob, _| {
                let t = eval.path_type_of_mob(cx, mob, 1, 64, 0);
                assert_eq!(t, PathType::WalkableDoor);
            }),
        );
    }

    #[test]
    fn memoised_cell_types_match_the_direct_type() {
        use crate::entity::ai::path::cache::PathTypeCache;

        let mut world = MemoryWorld::new();
        let mut seed = 0x1234_5678_u64;
        let mut next = move || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as u32
        };
        // Rough terrain with hazards, a chunk border and an unloaded chunk.
        for x in -6..=6 {
            for z in -6..=6 {
                let top = 58 + (next() % 6) as i32;
                for y in 54..=top {
                    world.put(BlockPos::new(x, y, z), fixture::state("stone"));
                }
                match next() % 8 {
                    0 => {
                        world.put(BlockPos::new(x, top + 1, z), fixture::state("water"));
                    }
                    1 => {
                        world.put(BlockPos::new(x, top + 1, z), fixture::state("cactus"));
                    }
                    2 => {
                        world.put(
                            BlockPos::new(x, top + 1, z),
                            fixture::state(
                                "oak_fence[east=false,north=false,south=false,waterlogged=false,west=false]",
                            ),
                        );
                    }
                    _ => {}
                }
            }
        }
        world.unload(plank_types::ChunkPos::new(10, 10));
        let min_y = world.min_y();
        let max_y = min_y + world.height() - 1;
        let mut cache = PathTypeCache::default();
        let mut cx = PathfindingContext {
            world: &world,
            cache: &mut cache,
            mob_pos: BlockPos::new(0, 64, 0),
            cells: Default::default(),
        };
        for round in 0..4000 {
            let x = (next() % 13) as i32 - 6;
            let z = (next() % 13) as i32 - 6;
            let y = match next() % 10 {
                0 => min_y,
                1 => min_y + 1,
                2 => max_y,
                3 => 64,
                _ => 54 + (next() % 12) as i32,
            };
            // Also probe the unloaded chunk and the world edges.
            let (x, z) = if round % 97 == 0 {
                (160 + (next() % 16) as i32, 160)
            } else {
                (x, z)
            };
            let amphibious = next() % 2 == 0;
            let expected = WalkNodeEvaluator::cell_type(&mut cx, amphibious, x, y, z);
            // The direct type is the oracle: empty the memo before asking again.
            cx.cells.clear();
            let cached = WalkNodeEvaluator::cell_type_cached(&mut cx, amphibious, x, y, z);
            assert_eq!(cached, expected, "({x}, {y}, {z}) amphibious {amphibious}");
            let hit = WalkNodeEvaluator::cell_type_cached(&mut cx, amphibious, x, y, z);
            assert_eq!(hit, expected, "({x}, {y}, {z}) on the second ask");
        }
    }

    #[test]
    fn neighbours_step_up_and_fall() {
        // A one-block step east, a two-block drop west.
        let world = world_with(&[
            ((1, 64, 0), "stone"),
            ((-1, 63, 0), "air"),
            ((-1, 61, 0), "stone"),
        ]);
        run(
            &world,
            "zombie",
            Box::new(|eval, cx, mob, arena| {
                let start = eval.walk_start(cx, mob, arena).unwrap();
                assert_eq!(arena.node(start).y, 64);
                assert_eq!(arena.node(start).ty, PathType::Walkable);
                let mut out = [0; 32];
                let n = eval.walk_neighbors(cx, mob, arena, start, &mut out);
                let found: Vec<(i32, i32, i32)> = out[..n]
                    .iter()
                    .map(|&id| (arena.node(id).x, arena.node(id).y, arena.node(id).z))
                    .collect();
                assert!(found.contains(&(1, 65, 0)), "{found:?}");
                assert!(found.contains(&(-1, 62, 0)), "{found:?}");
                assert!(found.contains(&(0, 64, -1)), "{found:?}");
            }),
        );
    }
}
