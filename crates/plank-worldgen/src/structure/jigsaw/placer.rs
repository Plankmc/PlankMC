//! `JigsawPlacement.Placer`: grows a jigsaw structure from its centre piece.
//!
//! Pieces wait in a queue ordered by the placement priority of the jigsaw that attached
//! them (highest first, first in first out within a priority, like
//! `SequencedPriorityIterator`). For each piece, every jigsaw (shuffled, then sorted by
//! selection priority) tries the elements of its target pool and then of the pool's
//! fallback (each list shuffled; the target pool is skipped at the maximum depth), each in
//! the four rotations (shuffled), each target jigsaw that can attach. The first candidate
//! whose box fits the free space is placed, and both pieces record a junction.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use plank_types::BlockPos;
use plank_world::HeightmapKind;

use crate::feature::level::step;
use crate::random::Random;
use crate::structure::StructureEnv;
use crate::structure::template::LiquidSettings;
use crate::structure::types::{JigsawJunction, Piece, Projection, Rotation};

use super::alias::AliasLookup;
use super::element::{PoolElement, can_attach, step_y};
use super::piece::JigsawPiece;
use super::pool::{EMPTY_POOL, pool};
use super::shape::{FreeSpace, SharedSpace};

/// A queued piece (`PieceState`): its index in the piece list, the free space it was placed
/// in and its depth.
struct PieceState {
    piece: usize,
    free: SharedSpace,
    depth: i32,
}

/// `SequencedPriorityIterator`: the highest priority first, in insertion order within one.
#[derive(Default)]
struct PriorityQueue {
    queues: BTreeMap<i32, VecDeque<PieceState>>,
}

impl PriorityQueue {
    fn add(&mut self, state: PieceState, priority: i32) {
        self.queues.entry(priority).or_default().push_back(state);
    }

    fn next(&mut self) -> Option<PieceState> {
        loop {
            let mut entry = self.queues.last_entry()?;
            if let Some(state) = entry.get_mut().pop_front() {
                if entry.get().is_empty() {
                    entry.remove();
                }
                return Some(state);
            }
            entry.remove();
        }
    }
}

/// The placer of one start.
pub(crate) struct Placer<'p, 'g> {
    env: &'p StructureEnv<'g>,
    max_depth: i32,
    expansion_hack: bool,
    lookup: &'p AliasLookup,
    liquid: LiquidSettings,
    /// The pieces so far, the centre first.
    pub(crate) pieces: Vec<JigsawPiece>,
    placing: PriorityQueue,
}

impl<'p, 'g> Placer<'p, 'g> {
    /// A placer whose first piece is `center`.
    pub(crate) fn new(
        env: &'p StructureEnv<'g>,
        max_depth: i32,
        expansion_hack: bool,
        lookup: &'p AliasLookup,
        liquid: LiquidSettings,
        center: JigsawPiece,
    ) -> Self {
        Self {
            env,
            max_depth,
            expansion_hack,
            lookup,
            liquid,
            pieces: vec![center],
            placing: PriorityQueue::default(),
        }
    }

    /// `addPieces`: places the children of the centre piece in `free`, then of every queued
    /// piece.
    pub(crate) fn run(&mut self, free: &SharedSpace, random: &mut Random) {
        self.try_placing_children(0, free, 0, random);
        while let Some(state) = self.placing.next() {
            self.try_placing_children(state.piece, &state.free, state.depth, random);
        }
    }

    /// `getFirstFreeHeight(x, z, WORLD_SURFACE_WG)`.
    fn surface(&self, pos: BlockPos) -> i32 {
        self.env
            .first_free_height(pos.x, pos.z, HeightmapKind::WorldSurfaceWg)
    }

    /// The largest `getMaxSize` of the pool `name` (after aliases) and its fallback, 0 for
    /// pools that do not exist.
    fn child_max_size(&self, name: &str) -> i32 {
        let Some(child) = pool(self.lookup.lookup(name)) else {
            return 0;
        };
        let fallback = pool(&child.fallback).map_or(0, |fallback| fallback.max_size());
        child.max_size().max(fallback)
    }

    /// `expandTo` of the village expansion hack for a target element in one rotation.
    fn expansion(
        &self,
        target: &PoolElement,
        rotation: Rotation,
        jigsaws: &[crate::structure::template::JigsawBlockInfo],
    ) -> i32 {
        if !self.expansion_hack {
            return 0;
        }
        let hack_box = target.bounding_box(BlockPos::new(0, 0, 0), rotation);
        if hack_box.y_span() > 16 {
            return 0;
        }
        jigsaws
            .iter()
            .map(|jigsaw| {
                if hack_box.is_inside(step(jigsaw.pos, jigsaw.front())) {
                    self.child_max_size(&jigsaw.pool)
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0)
    }

    /// `tryPlacingChildren(sourcePiece, contextFree, depth, ...)`.
    #[allow(
        clippy::too_many_lines,
        reason = "mirrors the vanilla method step by step"
    )]
    fn try_placing_children(
        &mut self,
        source_index: usize,
        context_free: &SharedSpace,
        depth: i32,
        random: &mut Random,
    ) {
        let source = &self.pieces[source_index];
        let source_element = Arc::clone(&source.element);
        let source_position = source.position;
        let source_rotation = source.rotation;
        let source_projection = source_element.projection;
        let source_rigid = source_projection == Projection::Rigid;
        let source_bb = source.header().bbox;
        let source_box_y = source_bb.min_y;
        let mut source_free: Option<SharedSpace> = None;

        'jigsaws: for source_jigsaw in
            source_element.shuffled_jigsaws(source_position, source_rotation, random)
        {
            let source_direction = source_jigsaw.front();
            let source_jigsaw_pos = source_jigsaw.pos;
            let target_jigsaw_pos = step(source_jigsaw_pos, source_direction);
            let source_jigsaw_local_y = source_jigsaw_pos.y - source_box_y;
            let mut source_base_height: Option<i32> = None;
            let pool_name = self.lookup.lookup(&source_jigsaw.pool);
            let Some(target_pool) = pool(pool_name) else {
                continue;
            };
            if target_pool.size() == 0 && target_pool.id != EMPTY_POOL {
                continue;
            }
            let Some(fallback) = pool(&target_pool.fallback) else {
                continue;
            };
            if fallback.size() == 0 && fallback.id != EMPTY_POOL {
                continue;
            }
            let children_free = if source_bb.is_inside(target_jigsaw_pos) {
                source_free
                    .get_or_insert_with(|| FreeSpace::of_box(&source_bb).shared())
                    .clone()
            } else {
                context_free.clone()
            };
            let mut targets = Vec::new();
            if depth != self.max_depth {
                targets.extend(target_pool.shuffled_templates(random));
            }
            targets.extend(fallback.shuffled_templates(random));
            let placement_priority = source_jigsaw.placement_priority;

            for target_element in targets {
                if target_element.is_empty() {
                    break;
                }
                for target_rotation in Rotation::shuffled(random) {
                    let target_jigsaws = target_element.shuffled_jigsaws(
                        BlockPos::new(0, 0, 0),
                        target_rotation,
                        random,
                    );
                    let expand_to =
                        self.expansion(&target_element, target_rotation, &target_jigsaws);
                    for target_jigsaw in &target_jigsaws {
                        if !can_attach(&source_jigsaw, target_jigsaw) {
                            continue;
                        }
                        let local = target_jigsaw.pos;
                        let raw_box_pos = BlockPos::new(
                            target_jigsaw_pos.x - local.x,
                            target_jigsaw_pos.y - local.y,
                            target_jigsaw_pos.z - local.z,
                        );
                        let raw_bb = target_element.bounding_box(raw_box_pos, target_rotation);
                        let target_projection = target_element.projection;
                        let target_rigid = target_projection == Projection::Rigid;
                        let target_local_y = local.y;
                        let delta_y =
                            source_jigsaw_local_y - target_local_y + step_y(source_direction);
                        let target_box_y = if source_rigid && target_rigid {
                            source_box_y + delta_y
                        } else {
                            let base = *source_base_height
                                .get_or_insert_with(|| self.surface(source_jigsaw_pos));
                            base - target_local_y
                        };
                        let y_offset = target_box_y - raw_bb.min_y;
                        let mut target_bb = raw_bb.moved(0, y_offset, 0);
                        let target_box_pos =
                            BlockPos::new(raw_box_pos.x, raw_box_pos.y + y_offset, raw_box_pos.z);
                        if expand_to > 0 {
                            let new_size = (expand_to + 1).max(target_bb.max_y - target_bb.min_y);
                            target_bb.encapsulate_pos(BlockPos::new(
                                target_bb.min_x,
                                target_bb.min_y + new_size,
                                target_bb.min_z,
                            ));
                        }
                        if !children_free.borrow().fits(&target_bb) {
                            continue;
                        }
                        children_free.borrow_mut().remove(target_bb);
                        let source_ground_level_delta =
                            self.pieces[source_index].ground_level_delta;
                        let target_ground_level_delta = if target_rigid {
                            source_ground_level_delta - delta_y
                        } else {
                            target_element.ground_level_delta()
                        };
                        let mut target_piece = JigsawPiece::new(
                            Arc::clone(&target_element),
                            target_box_pos,
                            target_ground_level_delta,
                            target_rotation,
                            target_bb,
                            self.liquid,
                        );
                        let junction_y = if source_rigid {
                            source_box_y + source_jigsaw_local_y
                        } else if target_rigid {
                            target_box_y + target_local_y
                        } else {
                            let base = *source_base_height
                                .get_or_insert_with(|| self.surface(source_jigsaw_pos));
                            base + delta_y / 2
                        };
                        self.pieces[source_index].junctions.push(JigsawJunction {
                            source_x: target_jigsaw_pos.x,
                            source_ground_y: junction_y - source_jigsaw_local_y
                                + source_ground_level_delta,
                            source_z: target_jigsaw_pos.z,
                            delta_y,
                            dest_projection: target_projection,
                        });
                        target_piece.junctions.push(JigsawJunction {
                            source_x: source_jigsaw_pos.x,
                            source_ground_y: junction_y - target_local_y
                                + target_ground_level_delta,
                            source_z: source_jigsaw_pos.z,
                            delta_y: -delta_y,
                            dest_projection: source_projection,
                        });
                        self.pieces.push(target_piece);
                        if depth < self.max_depth {
                            self.placing.add(
                                PieceState {
                                    piece: self.pieces.len() - 1,
                                    free: children_free.clone(),
                                    depth: depth + 1,
                                },
                                placement_priority,
                            );
                        }
                        continue 'jigsaws;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(piece: usize) -> PieceState {
        PieceState {
            piece,
            free: FreeSpace::new((0, 0, 0), (1, 1, 1)).shared(),
            depth: 0,
        }
    }

    #[test]
    fn queue_takes_the_highest_priority_first_in_order() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut queue = PriorityQueue::default();
        queue.add(state(0), 0);
        queue.add(state(1), 5);
        queue.add(state(2), 0);
        queue.add(state(3), 5);
        let first = queue.next().unwrap().piece;
        queue.add(state(4), 7);
        let order: Vec<usize> = std::iter::from_fn(|| queue.next().map(|s| s.piece)).collect();
        assert_eq!(first, 1);
        assert_eq!(order, vec![4, 3, 0, 2]);
    }
}
