// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Edge checks between a chunk and its horizontal neighbours (`checkChunkEdge(s)`), neighbour
//! pulls for batch relighting (`propagateNeighbourLevels`) and the sky engine's
//! `checkNullSection`.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.
//!
//! One deviation: an edge check does not lower a boundary position whose expected level was
//! computed with a chunk that is not in the working set (`LightEngine::needs_check`). Paper
//! always has that chunk: its LIGHT step waits for the 8 neighbours to be loaded (to
//! `INITIALIZE_LIGHT`), and a chunk loaded from disk with trusted light can be read whatever
//! its load status, so the neighbours are there with their saved light. Plank lights the
//! outermost loaded ring without the ring beyond it, which Starlight would read as dark,
//! lowering light that came from there for good. The missing chunk checks the same positions
//! when it is lit (its edge checks cover its neighbours' faces too), so nothing stays
//! unchecked once it is there; with every neighbour present nothing is skipped. Positions
//! whose expected level is higher are still raised: a missing chunk could only raise it more.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use super::engine::{EdgeSections, LightEngine};
use super::queue::{FLAG_SIDED, only, payload};
use super::storage::LightKind;
use super::table::{Direction, LightTable};

/// The first boundary position and the step along a chunk's face toward `direction`:
/// `(start_x, start_z, step_x, step_z)`. `inside` picks the chunk's own boundary column,
/// otherwise the neighbour's.
fn boundary(direction: Direction, cx: i32, cz: i32, inside: bool) -> (i32, i32, i32, i32) {
    let [dx, _, dz] = direction.offset();
    if dx != 0 {
        let x = match (dx < 0, inside) {
            (true, true) => cx << 4,
            (false, true) => (cx << 4) | 15,
            (true, false) => (cx << 4) - 1,
            (false, false) => (cx << 4) + 16,
        };
        (x, cz << 4, 0, 1)
    } else {
        let z = match (dz < 0, inside) {
            (true, true) => cz << 4,
            (false, true) => (cz << 4) | 15,
            (true, false) => (cz << 4) - 1,
            (false, false) => (cz << 4) + 16,
        };
        (cx << 4, z, 1, 0)
    }
}

impl LightEngine {
    /// `checkChunkEdges` of the engine kind: the sky variant first gives temporary nibbles to
    /// `Null` sections next to data (`checkNullSection`).
    pub(super) fn check_chunk_edges_kind<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        sections: &EdgeSections<'_>,
    ) {
        if self.kind == LightKind::Sky {
            self.null_checked.fill(false);
            self.rewrite_nibble_cache_for_skylight();
            let (cx, cz) = (self.center.x, self.center.z);
            match *sections {
                EdgeSections::Range(from, to) => {
                    for y in (from..=to).rev() {
                        self.check_null_section(cx, y, cz, true);
                    }
                }
                EdgeSections::List(list) => {
                    for &y in list {
                        self.check_null_section(cx, y, cz, true);
                    }
                }
            }
        }
        self.check_chunk_edges_base(table, sections);
    }

    /// `StarLightEngine.checkChunkEdges`: compares every boundary position of the centre chunk
    /// and of each horizontal neighbour with the level it should have, re-checks the
    /// mismatches (interleaving both sides), then decreases and increases.
    pub(super) fn check_chunk_edges_base<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        sections: &EdgeSections<'_>,
    ) {
        let (cx, cz) = (self.center.x, self.center.z);
        match *sections {
            EdgeSections::Range(from, to) => {
                for y in (from..=to).rev() {
                    self.check_chunk_edge(table, cx, y, cz);
                }
            }
            EdgeSections::List(list) => {
                for &y in list {
                    self.check_chunk_edge(table, cx, y, cz);
                }
            }
        }
        self.perform_light_decrease(table);
    }

    /// Whether an edge check must re-check a boundary position holding `level`: its expected
    /// level differs, except that a lower expected level does not count when it was computed
    /// with a chunk missing from the working set (Plank only, see the module documentation).
    /// A missing chunk reads as dark, so it can only lower the expected level: a higher one
    /// stands (Starlight relies on those checks to pull in a lit neighbour's light), a lower
    /// one is unknown.
    fn needs_check<T: LightTable + ?Sized>(
        &self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
        level: u8,
    ) -> bool {
        let expected = self.calculate_light_value(table, x, y, z, level);
        expected > level || (expected < level && !self.reads_absent_chunk(x, z))
    }

    /// Whether a horizontal neighbour of block column `(x, z)` lies in a chunk that is not in
    /// the working set (not loaded, or not lit yet). Only the corner columns of a chunk face
    /// can read a chunk other than the two the face separates.
    pub(super) fn reads_absent_chunk(&self, x: i32, z: i32) -> bool {
        Direction::HORIZONTAL.iter().any(|direction| {
            let [dx, _, dz] = direction.offset();
            !self.present_at((x + dx) >> 4, (z + dz) >> 4)
        })
    }

    /// `checkChunkEdge` for one light section of the centre chunk. A position whose expected
    /// level is lower only because of a chunk absent from the working set is not checked
    /// (Plank only).
    fn check_chunk_edge<T: LightTable + ?Sized>(&mut self, table: &T, cx: i32, cy: i32, cz: i32) {
        let Some(current) = self.nibble(cx, cy, cz) else {
            return;
        };
        for direction in Direction::HORIZONTAL {
            let [dx, _, dz] = direction.offset();
            let Some(neighbour) = self.nibble(cx + dx, cy, cz + dz) else {
                continue;
            };
            if !self.arena[current].nibble.is_init() && !self.arena[neighbour].nibble.is_init() {
                // Both are zero: nothing to check.
                continue;
            }
            let (start_x, start_z, step_x, step_z) = boundary(direction, cx, cz, true);
            let mut center_checks = std::mem::take(&mut self.delayed_center);
            let mut neighbour_checks = std::mem::take(&mut self.delayed_neighbour);
            center_checks.clear();
            neighbour_checks.clear();
            for y in (cy << 4)..=((cy << 4) | 15) {
                let (mut x, mut z) = (start_x, start_z);
                for _ in 0..16 {
                    let (nx, nz) = (x + dx, z + dz);
                    let current_index = Self::local(x, y, z);
                    let current_level = self.level_in(current, current_index);
                    let neighbour_index = Self::local(nx, y, nz);
                    let neighbour_level = self.level_in(neighbour, neighbour_index);
                    // Delayed: checkBlock clobbers levels that later calculations would read.
                    if self.needs_check(table, x, y, z, current_level) {
                        center_checks.push(current_index as u16);
                    }
                    if self.needs_check(table, nx, y, nz, neighbour_level) {
                        neighbour_checks.push(neighbour_index as u16);
                    }
                    x += step_x;
                    z += step_z;
                }
            }

            let (neighbour_x, neighbour_z) = ((cx + dx) << 4, (cz + dz) << 4);
            let base_y = cy << 4;
            let at = |base_x: i32, base_z: i32, value: u16| {
                let value = i32::from(value);
                (
                    base_x | (value & 15),
                    base_y | (value >> 8),
                    base_z | ((value >> 4) & 15),
                )
            };
            for i in 0..center_checks.len().max(neighbour_checks.len()) {
                // Queue neighbouring data together.
                if let Some(&value) = center_checks.get(i) {
                    let (x, y, z) = at(cx << 4, cz << 4, value);
                    self.check_block(table, x, y, z);
                }
                if let Some(&value) = neighbour_checks.get(i) {
                    let (x, y, z) = at(neighbour_x, neighbour_z, value);
                    self.check_block(table, x, y, z);
                }
            }
            self.delayed_center = center_checks;
            self.delayed_neighbour = neighbour_checks;
        }
    }

    /// `propagateNeighbourLevels`: queues every boundary level above 1 of each lit horizontal
    /// neighbour with an `Init` nibble as an increase toward the centre chunk (sided flag
    /// set). Does not propagate.
    pub(super) fn propagate_neighbour_levels(&mut self, from: i32, to: i32) {
        let (cx, cz) = (self.center.x, self.center.z);
        for cy in (from..=to).rev() {
            if self.nibble(cx, cy, cz).is_none() {
                continue;
            }
            for direction in Direction::HORIZONTAL {
                let [dx, _, dz] = direction.offset();
                let Some(neighbour) = self.nibble(cx + dx, cy, cz + dz) else {
                    continue;
                };
                if !self.arena[neighbour].nibble.is_init() {
                    // Cannot pull from zero.
                    continue;
                }
                let (start_x, start_z, step_x, step_z) = boundary(direction, cx, cz, false);
                let bits = only(direction.opposite());
                for y in (cy << 4)..=((cy << 4) | 15) {
                    let (mut x, mut z) = (start_x, start_z);
                    for _ in 0..16 {
                        let level = self.level_in(neighbour, Self::local(x, y, z));
                        if level > 1 {
                            let entry = self.encode(x, y, z) | payload(level, bits) | FLAG_SIDED;
                            self.increase.push(entry);
                        }
                        x += step_x;
                        z += step_z;
                    }
                }
            }
        }
    }

    /// Sky `checkNullSection`: a `Null` section next to horizontal neighbours with data gets
    /// (temporary) nibbles in the 3×3 chunks at that height, so light can spread sideways into
    /// air without stored data. Each section is checked once per operation. Returns whether
    /// nibbles were initialised.
    pub(super) fn check_null_section(
        &mut self,
        cx: i32,
        cy: i32,
        cz: i32,
        extrude_initialised: bool,
    ) -> bool {
        if cy < self.min_light || cy > self.max_light {
            return false;
        }
        let checked = (cy - self.min_light) as usize;
        if self.null_checked[checked] {
            return false;
        }
        self.null_checked[checked] = true;
        let needs_init = (-1..=1).any(|dz| {
            (-1..=1).any(|dx| {
                self.nibble(cx + dx, cy, cz + dz)
                    .is_some_and(|arena| !self.arena[arena].nibble.is_null())
            })
        });
        if needs_init {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let extrude = if (dx | dz) == 0 {
                        extrude_initialised
                    } else {
                        true
                    };
                    self.init_nibble(cx + dx, cy, cz + dz, extrude, true);
                }
            }
        }
        needs_init
    }
}
