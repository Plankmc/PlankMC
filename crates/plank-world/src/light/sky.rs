// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Sky light (`SkyStarLightEngine`): nibble initialisation, column sources, `checkBlock`,
//! `calculateLightValue`, block changes with delayed writes and the initial lighting of a
//! chunk.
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
use super::queue::{self, ALL_DIRECTIONS, FLAG_SIDED, all_but, only, payload};
use super::storage::LightNibble;
use super::table::{Direction, FaceMask, LightTable, faces_occlude};

impl LightEngine {
    /// `initNibble(nibble, ...)` of the sky engine: a `Null` nibble above the chunk's highest
    /// non-empty section becomes `Init` all 15; below it, it copies the bottom plane of the
    /// first non-null nibble above (`extrude`) or becomes `Uninit`.
    pub(super) fn sky_init_nibble(
        &mut self,
        arena: usize,
        cx: i32,
        cy: i32,
        cz: i32,
        extrude: bool,
    ) {
        if !self.arena[arena].nibble.is_null() {
            return;
        }
        // The chunk's highest non-empty section, from its emptiness map or its blocks.
        let mut highest = self.min_light - 1;
        for y in (self.min_section..=self.max_section).rev() {
            let empty = match self.emptiness_of(cx, cz) {
                Some(map) => map[(y - self.min_section) as usize],
                None => self.section_empty(cx, y, cz),
            };
            if !empty {
                highest = y;
                break;
            }
        }
        if cy > highest {
            self.rewrite(arena, |nibble| {
                nibble.set_non_null();
                nibble.fill(15);
            });
            return;
        }
        if extrude {
            for y in cy + 1..=self.max_light {
                if let Some(above) = self.nibble(cx, y, cz)
                    && !self.arena[above].nibble.is_null()
                {
                    let source = self.arena[above].nibble.clone();
                    self.rewrite(arena, |nibble| {
                        nibble.set_non_null();
                        nibble.extrude_lower(&source);
                    });
                    break;
                }
            }
        } else {
            self.modify(arena, LightNibble::set_non_null);
        }
    }

    /// `rewriteNibbleCacheForSkylight`: `Null` nibbles leave the cache so that nothing
    /// propagates into them; they are published without a change notification.
    pub(super) fn rewrite_nibble_cache_for_skylight(&mut self) {
        for index in 0..self.nibble_cache.len() {
            if let Some(arena) = self.nibble_cache[index]
                && self.arena[arena].nibble.is_null()
            {
                self.nibble_cache[index] = None;
                self.publish_silently(arena);
            }
        }
    }

    /// `getLightLevelExtruded`: the level at a position, or, without a nibble there, the
    /// bottom plane of the first nibble above (15 above the top).
    pub(super) fn level_extruded(&self, x: i32, y: i32, z: i32) -> u8 {
        let (cx, mut cy, cz) = (x >> 4, y >> 4, z >> 4);
        if let Some(arena) = self.nibble(cx, cy, cz) {
            return self.level_in(arena, Self::local(x, y, z));
        }
        loop {
            cy += 1;
            if cy > self.max_light {
                return 15;
            }
            if let Some(arena) = self.nibble(cx, cy, cz) {
                return self.level_in(arena, Self::local(x, 0, z));
            }
        }
    }

    /// `checkBlock` of the sky engine: a position at 15 may be a clobbered source and is
    /// re-queued; anything else is cleared. Then a decrease of the old level.
    pub(super) fn sky_check_block(&mut self, x: i32, y: i32, z: i32) {
        let current = self.level_at(x, y, z);
        let position = self.encode(x, y, z);
        if current == 15 {
            self.increase
                .push(position | payload(15, ALL_DIRECTIONS) | FLAG_SIDED);
        } else {
            self.set_level_at(x, y, z, 0);
        }
        self.decrease
            .push(position | payload(current, ALL_DIRECTIONS));
    }

    /// `calculateLightValue` of the sky engine (column sources are not considered: a level of
    /// 15 is always accepted).
    pub(super) fn sky_calculate_light_value<T: LightTable + ?Sized>(
        &self,
        table: &T,
        x: i32,
        y: i32,
        z: i32,
        expect: u8,
    ) -> u8 {
        if expect == 15 {
            return expect;
        }
        let center = self.state_at(x, y, z);
        let props = table.props(center);
        let opacity = props.dampening.max(1);
        self.neighbour_light_value(
            table,
            center,
            props.conditionally_opaque,
            (x, y, z),
            opacity,
            0,
            expect,
        )
    }

    /// `propagateBlockChanges` of the sky engine.
    pub(super) fn sky_propagate_block_changes<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        positions: &[BlockPos],
    ) {
        self.rewrite_nibble_cache_for_skylight();
        self.null_checked.fill(false);
        let (cx, cz) = (self.center.x, self.center.z);

        // The highest changed y of every column.
        for pos in positions {
            let (lx, lz) = (pos.x - (cx << 4), pos.z - (cz << 4));
            if !(0..16).contains(&lx) || !(0..16).contains(&lz) {
                continue;
            }
            let index = (lx + (lz << 4)) as usize;
            if pos.y > self.height_change[index] {
                self.height_change[index] = pos.y;
            }
        }

        // Writes are delayed while sources are recalculated: initialising a nibble may
        // extrude from the one above, which must not be read half-modified.
        for index in 0..256_i32 {
            let max_y = self.height_change[index as usize];
            if max_y == i32::MIN {
                continue;
            }
            self.height_change[index as usize] = i32::MIN;
            let column_x = (index & 15) | (cx << 4);
            let column_z = (index >> 4) | (cz << 4);

            let max_propagation_y =
                self.try_propagate_skylight(table, column_x, max_y, column_z, true, true);
            // Every 15 below the first position light could not reach is a stale source.
            if self.level_extruded(column_x, max_propagation_y, column_z) != 15 {
                continue;
            }
            self.check_null_section(column_x >> 4, max_propagation_y >> 4, column_z >> 4, true);
            let mut y = max_propagation_y;
            while y >= self.min_light << 4 {
                if y & 15 == 15 {
                    self.check_null_section(column_x >> 4, y >> 4, column_z >> 4, true);
                }
                let Some(arena) = self.nibble(column_x >> 4, y >> 4, column_z >> 4) else {
                    // Skip to the top of the section below.
                    y = (y & !15) - 1;
                    continue;
                };
                if self.level_in(arena, Self::local(column_x, y, column_z)) != 15 {
                    break;
                }
                let entry =
                    self.encode(column_x, y, column_z) | payload(15, all_but(Direction::PosY));
                self.decrease.push(entry);
                y -= 1;
            }
        }

        // processDelayedIncreases / processDelayedDecreases.
        for index in 0..self.increase.len() {
            let entry = self.increase[index];
            let (x, y, z) = self.decode(entry);
            self.set_level_at(x, y, z, queue::level(entry));
        }
        for index in 0..self.decrease.len() {
            let entry = self.decrease[index];
            let (x, y, z) = self.decode(entry);
            self.set_level_at(x, y, z, 0);
        }

        for pos in positions {
            self.sky_check_block(pos.x, pos.y, pos.z);
        }
        self.perform_light_decrease(table);
    }

    /// `lightChunk` of the sky engine.
    pub(super) fn sky_light_chunk<T: LightTable + ?Sized>(&mut self, table: &T, edge_checks: bool) {
        self.rewrite_nibble_cache_for_skylight();
        self.null_checked.fill(false);
        let (cx, cz) = (self.center.x, self.center.z);

        // Empty sections from the top down: push full light into lit neighbours that have
        // data at that height.
        let mut highest = self.max_section;
        while highest == self.min_section - 1 || self.section_empty(cx, highest, cz) {
            self.check_null_section(cx, highest, cz, false);
            for direction in Direction::HORIZONTAL {
                let [dx, _, dz] = direction.offset();
                if self.nibble(cx + dx, highest, cz + dz).is_none() {
                    continue;
                }
                let (step_x, step_z, start_x, start_z) = if dx != 0 {
                    let start_x = if dx < 0 { cx << 4 } else { (cx << 4) | 15 };
                    (0, 1, start_x, cz << 4)
                } else {
                    let start_z = if dz < 0 { cz << 4 } else { (cz << 4) | 15 };
                    (1, 0, cx << 4, start_z)
                };
                let bits = payload(15, only(direction));
                for y in (highest << 4)..=((highest << 4) | 15) {
                    let (mut x, mut z) = (start_x, start_z);
                    for _ in 0..16 {
                        let entry = self.encode(x, y, z) | bits;
                        self.increase.push(entry);
                        x += step_x;
                        z += step_z;
                    }
                }
            }
            let was = highest;
            highest -= 1;
            if was == self.min_section - 1 {
                break;
            }
        }

        if highest >= self.min_section {
            let start_y = (highest << 4) | 15;
            for z in (cz << 4)..=((cz << 4) | 15) {
                for x in (cx << 4)..=((cx << 4) | 15) {
                    self.try_propagate_skylight(table, x, start_y + 1, z, false, false);
                }
            }
        }

        if edge_checks {
            self.perform_light_increase(table);
            for y in (self.min_light..=highest).rev() {
                self.check_null_section(cx, y, cz, false);
            }
            let from = self.min_light;
            self.check_chunk_edges_base(table, &EdgeSections::Range(from, highest));
        } else {
            for y in (self.min_light..=highest).rev() {
                self.check_null_section(cx, y, cz, false);
            }
            let from = self.min_light;
            self.propagate_neighbour_levels(from, highest);
            self.perform_light_increase(table);
        }
    }

    /// `tryPropagateSkylight`: from `start_y` down, while the level just above is 15, faces
    /// allow it and the dampening is 0, every position becomes a 15 source (every direction
    /// but up). `Null` sections are skipped through. Returns the first y light could not
    /// pass (L6).
    pub(super) fn try_propagate_skylight<T: LightTable + ?Sized>(
        &mut self,
        table: &T,
        x: i32,
        mut start_y: i32,
        z: i32,
        extrude: bool,
        delay: bool,
    ) -> i32 {
        let directions = all_but(Direction::PosY);
        if self.level_extruded(x, start_y + 1, z) != 15 {
            return start_y;
        }
        self.check_null_section(x >> 4, start_y >> 4, z >> 4, extrude);
        let mut above = self.state_at(x, start_y + 1, z);
        while start_y >= self.min_light << 4 {
            if start_y & 15 == 15 {
                self.check_null_section(x >> 4, start_y >> 4, z >> 4, extrude);
            }
            let current = self.state_at(x, start_y, z);
            let from_face = if table.props(above).conditionally_opaque {
                let face = table.face(above, Direction::NegY);
                if face.is_full() {
                    break;
                }
                face
            } else {
                FaceMask::EMPTY
            };
            let props = table.props(current);
            let mut flags = 0;
            if props.conditionally_opaque {
                if faces_occlude(from_face, table.face(current, Direction::PosY)) {
                    break;
                }
                flags = FLAG_SIDED;
            }
            if props.dampening > 0 {
                // The queued value of the block above takes it from here.
                break;
            }
            let entry = self.encode(x, start_y, z) | payload(15, directions) | flags;
            self.increase.push(entry);
            above = current;
            if self.nibble(x >> 4, start_y >> 4, z >> 4).is_none() {
                // Nothing propagates in a Null section: withdraw the entry and jump to the
                // top of the section below, treating the block above as air.
                self.increase.pop();
                start_y &= !15;
                above = 0;
            } else if !delay {
                self.set_level_at(x, start_y, z, 15);
            }
            start_y -= 1;
        }
        start_y
    }
}
