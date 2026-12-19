// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Section emptiness changes (`handleEmptySectionChanges`) and nibble (de-)initialisation:
//! the 3×3×3 rule (L7).
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use super::engine::LightEngine;
use super::storage::{LightKind, LightNibble};

impl LightEngine {
    /// `handleEmptySectionChanges` for the centre chunk. `changes[i]` is the new emptiness of
    /// world section `i` (`None` = unchanged); when the chunk has no emptiness map yet (or
    /// `unlit`), a new map is built and missing values are read from the blocks and written
    /// back into `changes` (the caller passes the same buffer to the next kind, like
    /// Starlight's shared `Boolean[]`).
    ///
    /// Sections that became non-empty initialise the 3×3×3 nibbles around them; then every
    /// light section of the 3×3 chunks is initialised when one of its 27 surrounding world
    /// sections is non-empty, or de-initialised when all are empty and the emptiness maps of
    /// the 3×3 chunks around it are all known.
    pub(super) fn handle_empty_section_changes(
        &mut self,
        changes: &mut [Option<bool>],
        unlit: bool,
    ) {
        let (cx, cz) = (self.center.x, self.center.z);
        let Some(center) = self.chunk_index(cx, cz) else {
            return;
        };
        let needs_init = unlit || self.emptiness[center].is_none();
        if needs_init {
            self.emptiness[center] = Some(vec![false; self.section_count].into_boxed_slice());
        }

        // Update the emptiness map.
        for index in (0..changes.len().min(self.section_count)).rev() {
            let value = if let Some(value) = changes[index] {
                value
            } else {
                if !needs_init {
                    continue;
                }
                let value = self.section_empty(cx, index as i32 + self.min_section, cz);
                changes[index] = Some(value);
                value
            };
            if let Some(map) = self.emptiness[center].as_deref_mut() {
                map[index] = value;
            }
        }

        // Initialise the nibbles around sections that became non-empty.
        for index in (0..changes.len().min(self.section_count)).rev() {
            if changes[index] != Some(false) {
                continue;
            }
            let section_y = index as i32 + self.min_section;
            for dz in -1..=1 {
                for dx in -1..=1 {
                    // An unlit chunk must not extrude: its light is not set up yet.
                    let extrude = (dx | dz) != 0 || !unlit;
                    for dy in [1, 0, -1] {
                        self.init_nibble(cx + dx, section_y + dy, cz + dz, extrude, false);
                    }
                }
            }
        }

        // De-initialise and lazily initialise.
        for dz in -1..=1 {
            for dx in -1..=1 {
                let (nx, nz) = (cx + dx, cz + dz);
                let neighbours_loaded = (-1..=1)
                    .all(|dz2| (-1..=1).all(|dx2| self.emptiness_of(nx + dx2, nz + dz2).is_some()));
                for section_y in (self.min_light..=self.max_light).rev() {
                    let all_empty = self.all_empty_around(nx, section_y, nz);
                    if all_empty && neighbours_loaded {
                        // De-initialisation is only an optimisation; it can wait until the
                        // neighbours are known.
                        self.set_nibble_null(nx, section_y, nz);
                    } else if !all_empty {
                        let extrude = (dx | dz) != 0 || !unlit;
                        self.init_nibble(nx, section_y, nz, extrude, false);
                    }
                }
            }
        }
    }

    /// Whether the 27 world sections around light section `(cx, section_y, cz)` are all empty
    /// (from emptiness maps, or from the blocks where a chunk has no map).
    fn all_empty_around(&self, cx: i32, section_y: i32, cz: i32) -> bool {
        for dy in -1..=1 {
            let y = section_y + dy;
            if y < self.min_section || y > self.max_section {
                continue;
            }
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let empty = match self.emptiness_of(cx + dx, cz + dz) {
                        Some(map) => map[(y - self.min_section) as usize],
                        None => self.section_empty(cx + dx, y, cz + dz),
                    };
                    if !empty {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// `initNibble(x, y, z, extrude, initRemovedNibbles)`. Ignored outside the light sections
    /// and for chunks outside the working set. With `init_removed`, a section whose nibble
    /// left the cache gets a temporary one (sky `checkNullSection`).
    pub(super) fn init_nibble(
        &mut self,
        cx: i32,
        cy: i32,
        cz: i32,
        extrude: bool,
        init_removed: bool,
    ) {
        if cy < self.min_light || cy > self.max_light || !self.present_at(cx, cz) {
            return;
        }
        let Some(cache) = self.section_index(cx, cy, cz) else {
            return;
        };
        match self.kind {
            LightKind::Block => match self.nibble_cache[cache] {
                Some(arena) => self.modify(arena, LightNibble::set_non_null),
                None => {
                    // Starlight throws without `init_removed`; that cannot happen here.
                    if init_removed {
                        self.add_temporary(cache, LightNibble::Uninit);
                    }
                }
            },
            LightKind::Sky => {
                let arena = match self.nibble_cache[cache] {
                    Some(arena) => arena,
                    None if init_removed => self.add_temporary(cache, LightNibble::Null),
                    None => return,
                };
                self.sky_init_nibble(arena, cx, cy, cz, extrude);
            }
        }
    }

    /// `setNibbleNull`: sky nibbles become `Null`; block nibbles are hidden instead, so that a
    /// later decrease can still clear the light they hold.
    pub(super) fn set_nibble_null(&mut self, cx: i32, cy: i32, cz: i32) {
        let Some(arena) = self.nibble(cx, cy, cz) else {
            return;
        };
        match self.kind {
            LightKind::Sky => self.modify(arena, LightNibble::set_null),
            LightKind::Block => self.modify(arena, LightNibble::set_hidden),
        }
    }
}
