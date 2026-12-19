// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Block light (`BlockStarLightEngine`): sources, `checkBlock`, `calculateLightValue` and the
//! initial lighting of a chunk.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use plank_types::BlockPos;

use super::engine::{EdgeSections, LightEngine};
use super::queue::{ALL_DIRECTIONS, FLAG_SIDED, payload};
use super::table::{Direction, FaceMask, LightTable, faces_occlude};
use crate::Palette;

impl LightEngine {
    /// `checkBlock`: always writes the new state's emission (flipping an `Uninit` nibble to
    /// `Init` even for 0), queues an increase if it emits, and a decrease of the old level in
    /// every direction, without the sided flag (re-propagation fixes any over-removal).
    pub(super) fn block_check_block<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
    ) {
        let current = self.level_at(x, y, z);
        let props = table.props(self.state_at(x, y, z));
        let emitted = props.emission & 0xF;
        self.set_level_at(x, y, z, emitted);
        let position = self.encode(x, y, z);
        if emitted != 0 {
            let sided = if props.conditionally_opaque {
                FLAG_SIDED
            } else {
                0
            };
            self.increase
                .push(position | payload(emitted, ALL_DIRECTIONS) | sided);
        }
        self.decrease
            .push(position | payload(current, ALL_DIRECTIONS));
    }

    /// `calculateLightValue`: the level `(x, y, z)` should have from its emission and its six
    /// neighbours, returning early once it exceeds `expect`.
    pub(super) fn block_calculate_light_value<T: LightTable + ?Sized>(
        &self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
        expect: u8,
    ) -> u8 {
        let center = self.state_at(x, y, z);
        let props = table.props(center);
        let level = props.emission & 0xF;
        if level >= 15 - 1 || level > expect {
            return level;
        }
        let opacity = props.dampening.max(1);
        if opacity >= 15 {
            return level;
        }
        self.neighbour_light_value(
            table,
            center,
            props.conditionally_opaque,
            (x, y, z),
            opacity,
            level,
            expect,
        )
    }

    /// The shared neighbour loop of both `calculateLightValue`s.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn neighbour_light_value<T: LightTable + ?Sized>(
        &self,
        table: &T,
        center: u16,
        center_conditional: bool,
        (x, y, z): (i32, i32, i32),
        opacity: u8,
        mut level: u8,
        expect: u8,
    ) -> u8 {
        for direction in Direction::ALL {
            let [dx, dy, dz] = direction.offset();
            let (ox, oy, oz) = (x + dx, y + dy, z + dz);
            let neighbour_level = self.level_at(ox, oy, oz);
            if i32::from(neighbour_level) - 1 <= i32::from(level) {
                continue;
            }
            let neighbour = self.state_at(ox, oy, oz);
            if table.props(neighbour).conditionally_opaque {
                let neighbour_face = table.face(neighbour, direction.opposite());
                let this_face = if center_conditional {
                    table.face(center, direction)
                } else {
                    FaceMask::EMPTY
                };
                if faces_occlude(this_face, neighbour_face) {
                    continue;
                }
            }
            let calculated = i32::from(neighbour_level) - i32::from(opacity);
            level = level.max(calculated.max(0) as u8);
            if level > expect {
                return level;
            }
        }
        level
    }

    /// `propagateBlockChanges`: `checkBlock` every position, then decrease and increase.
    pub(super) fn block_propagate_block_changes<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        positions: &[BlockPos],
    ) {
        for pos in positions {
            self.block_check_block(table, pos.x, pos.y, pos.z);
        }
        self.perform_light_decrease(table);
    }

    /// `lightChunk`: queues every source of the centre chunk that is brighter than what is
    /// stored, then propagates and checks the edges (or, in a batch relight, pulls the
    /// neighbours' edge levels first).
    pub(super) fn block_light_chunk<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        edge_checks: bool,
    ) {
        let (cx, cz) = (self.center.x, self.center.z);
        // getSources: every emitting position of every non-empty section, in index order.
        let mut sources = Vec::new();
        for cy in self.min_section..=self.max_section {
            let Some(section) = self.section(cx, cy, cz) else {
                continue;
            };
            // `maybeHas`: skip sections whose palette has no emitting state.
            let emits = |state: u32| table.props(state as u16).emission != 0;
            let may_emit = match section.blocks().palette() {
                Palette::Single(state) => emits(*state),
                Palette::Indirect(states) => states.iter().any(|&state| emits(state)),
                Palette::Global => true,
            };
            if section.is_empty() || !may_emit {
                continue;
            }
            for index in 0..4096_i32 {
                let state = section.blocks().get(index as usize) as u16;
                if table.props(state).emission == 0 {
                    continue;
                }
                sources.push((
                    (cx << 4) | (index & 15),
                    (cy << 4) | (index >> 8),
                    (cz << 4) | ((index >> 4) & 15),
                ));
            }
        }
        for (x, y, z) in sources {
            let props = table.props(self.state_at(x, y, z));
            let emitted = props.emission & 0xF;
            if emitted <= self.level_at(x, y, z) {
                // Some other source is brighter.
                continue;
            }
            let sided = if props.conditionally_opaque {
                FLAG_SIDED
            } else {
                0
            };
            self.increase
                .push(self.encode(x, y, z) | payload(emitted, ALL_DIRECTIONS) | sided);
            self.set_level_at(x, y, z, emitted);
        }

        if edge_checks {
            self.perform_light_increase(table);
            let (from, to) = (self.min_light, self.max_light);
            self.check_chunk_edges_base(table, &EdgeSections::Range(from, to));
        } else {
            let (from, to) = (self.min_light, self.max_light);
            self.propagate_neighbour_levels(from, to);
            self.perform_light_increase(table);
        }
    }
}
