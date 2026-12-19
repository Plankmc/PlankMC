// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! Light storage: one nibble (0–15) per block of a section (`DataLayer`), the per-section
//! states Paper's Starlight engine keeps (`SWMRNibbleArray`), and a chunk's light as a whole.
//!
//! The state transitions of [`LightNibble`] are ported from Starlight (Moonrise) by
//! Spottedleaf, as shipped in Paper 26.3 (`0003-Moonrise-optimisation-patches.patch`), GPLv3
//! (`SWMRNibbleArray`), with a single copy per nibble: Plank lights on the game thread, so the
//! "updating" and "visible" copies are the same.

use std::borrow::Cow;
use std::sync::Arc;

/// Bytes in a full light layer (4096 nibbles).
pub const LAYER_BYTES: usize = 2048;

/// 4096 light levels; index `y << 8 | z << 4 | x`, even indices in the low nibble.
///
/// Uniform layers (all 0 or all 15 are by far the most common) are stored as a single value
/// and only materialize their 2 KiB array when a level is changed, keeping memory per chunk
/// small. Equality compares the levels, not the representation.
#[derive(Clone, Eq)]
pub struct LightLayer {
    uniform: u8,
    data: Option<Box<[u8; LAYER_BYTES]>>,
}

impl std::fmt::Debug for LightLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LightLayer")
            .field("uniform", &self.uniform())
            .finish()
    }
}

impl PartialEq for LightLayer {
    fn eq(&self, other: &Self) -> bool {
        match (&self.data, &other.data) {
            (None, None) => self.uniform == other.uniform,
            _ => self.bytes() == other.bytes(),
        }
    }
}

impl LightLayer {
    /// A layer with every level set to `level`.
    pub fn filled(level: u8) -> Self {
        Self {
            uniform: level & 0x0F,
            data: None,
        }
    }

    /// A layer from its 2048 raw bytes (disk and wire form). `None` for any other length,
    /// which the chunk codec treats as invalid light data (R31). Uniform layers are compacted.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let data: [u8; LAYER_BYTES] = bytes.try_into().ok()?;
        let mut layer = Self {
            uniform: 0,
            data: Some(Box::new(data)),
        };
        layer.compact();
        Some(layer)
    }

    /// Light level at local coordinates (each 0–15).
    pub fn get(&self, x: usize, y: usize, z: usize) -> u8 {
        self.get_index((y << 8) | (z << 4) | x)
    }

    /// Sets the light level at local coordinates (each 0–15).
    pub fn set(&mut self, x: usize, y: usize, z: usize, level: u8) {
        self.set_index((y << 8) | (z << 4) | x, level);
    }

    /// Light level at index `x | z << 4 | y << 8` (0–4095; higher bits are ignored).
    pub fn get_index(&self, index: usize) -> u8 {
        let Some(data) = &self.data else {
            return self.uniform;
        };
        let index = index & 0x0FFF;
        (data[index >> 1] >> (4 * (index & 1))) & 0x0F
    }

    /// Sets the light level at index `x | z << 4 | y << 8` (0–4095; higher bits are ignored).
    pub fn set_index(&mut self, index: usize, level: u8) {
        let level = level & 0x0F;
        if self.data.is_none() {
            if level == self.uniform {
                return;
            }
            self.data = Some(Box::new([self.uniform | (self.uniform << 4); LAYER_BYTES]));
        }
        let index = index & 0x0FFF;
        let shift = 4 * (index & 1);
        if let Some(data) = &mut self.data {
            let byte = &mut data[index >> 1];
            *byte = (*byte & !(0x0F << shift)) | (level << shift);
        }
    }

    /// A layer whose 16 horizontal planes all repeat the bottom plane (y = 0) of `self`
    /// (Starlight's `extrudeLower`).
    #[must_use]
    pub fn extruded_bottom(&self) -> Self {
        let Some(data) = &self.data else {
            return Self::filled(self.uniform);
        };
        let mut out = Box::new([0u8; LAYER_BYTES]);
        // One plane is 256 nibbles = 128 bytes.
        for plane in out.as_chunks_mut::<128>().0 {
            plane.copy_from_slice(&data[..128]);
        }
        let mut layer = Self {
            uniform: 0,
            data: Some(out),
        };
        layer.compact();
        layer
    }

    /// The raw 2048 bytes, as sent on the wire.
    pub fn bytes(&self) -> Cow<'_, [u8]> {
        match &self.data {
            Some(data) => Cow::Borrowed(&data[..]),
            None => Cow::Owned(vec![self.uniform | (self.uniform << 4); LAYER_BYTES]),
        }
    }

    /// `Some(level)` if every entry has the same level.
    pub fn uniform(&self) -> Option<u8> {
        let Some(data) = &self.data else {
            return Some(self.uniform);
        };
        let first = data[0];
        (first >> 4 == first & 0x0F && data.iter().all(|&b| b == first)).then_some(first & 0x0F)
    }

    /// Whether every level is zero.
    pub fn is_zero(&self) -> bool {
        self.uniform() == Some(0)
    }

    /// Drops the array if the layer became uniform (call after bulk edits).
    pub fn compact(&mut self) {
        if let (Some(level), Some(_)) = (self.uniform(), &self.data) {
            self.uniform = level;
            self.data = None;
        }
    }
}

/// The light of one section and one kind (sky or block), in the four states Paper's Starlight
/// engine distinguishes (`SWMRNibbleArray`, M:21678-21692). The state decides what the chunk
/// packet sends (R32) and what is saved (R33), so it is kept exactly as loaded.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LightNibble {
    /// No light data: no packet bit, nothing saved.
    #[default]
    Null,
    /// Known to be empty but not computed: the packet sets the "empty" bit; saved as state 1.
    Uninit,
    /// Computed light: the packet sends all 2048 bytes, even when they are all zero.
    Init(LightLayer),
    /// Light kept for a section the engine currently hides: nothing is sent; saved as state 3
    /// unless it is all zero.
    Hidden(LightLayer),
}

impl LightNibble {
    /// The levels, for `Init` and `Hidden`.
    pub fn layer(&self) -> Option<&LightLayer> {
        match self {
            Self::Init(layer) | Self::Hidden(layer) => Some(layer),
            Self::Null | Self::Uninit => None,
        }
    }

    /// Starlight's state number (0 Null, 1 Uninit, 2 Init, 3 Hidden), as saved in
    /// `starlight.*_state`.
    pub fn state_id(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Uninit => 1,
            Self::Init(_) => 2,
            Self::Hidden(_) => 3,
        }
    }

    /// Whether the state is [`LightNibble::Null`].
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// Whether the state is [`LightNibble::Init`] (not `Hidden`).
    pub fn is_init(&self) -> bool {
        matches!(self, Self::Init(_))
    }

    /// Whether `self` and `other` are saved alike (`SWMRNibbleArray.getSaveState`): an
    /// all-zero `Init` is saved like `Uninit` and an all-zero `Hidden` like `Null`; otherwise
    /// the state and every level must match. Light that saves alike reloads alike.
    pub fn saves_like(&self, other: &Self) -> bool {
        self.saved_form() == other.saved_form()
    }

    /// The saved state number and the saved levels.
    fn saved_form(&self) -> (u8, Option<&LightLayer>) {
        match self {
            Self::Null => (0, None),
            Self::Uninit => (1, None),
            Self::Init(layer) if layer.is_zero() => (1, None),
            Self::Init(layer) => (2, Some(layer)),
            Self::Hidden(layer) if layer.is_zero() => (0, None),
            Self::Hidden(layer) => (3, Some(layer)),
        }
    }

    /// The level at index `x | z << 4 | y << 8`; 0 without data (`Null`, `Uninit`).
    pub fn level(&self, index: usize) -> u8 {
        self.layer().map_or(0, |layer| layer.get_index(index))
    }

    /// Writes a level (Starlight's `set`). A nibble without data (`Null` or `Uninit`) first
    /// becomes `Init` with all levels 0, **even when the level written is 0** (L3); `Hidden`
    /// stays `Hidden`.
    pub fn set_level(&mut self, index: usize, level: u8) {
        match self {
            Self::Init(layer) | Self::Hidden(layer) => layer.set_index(index, level),
            Self::Null | Self::Uninit => {
                let mut layer = LightLayer::filled(0);
                layer.set_index(index, level);
                *self = Self::Init(layer);
            }
        }
    }

    /// `Null` becomes `Uninit` and `Hidden` becomes `Init`; other states are unchanged
    /// (`setNonNull`).
    pub fn set_non_null(&mut self) {
        match std::mem::take(self) {
            Self::Null => *self = Self::Uninit,
            Self::Hidden(layer) => *self = Self::Init(layer),
            other => *self = other,
        }
    }

    /// Every level becomes `level`; the state becomes `Init`, except that `Hidden` stays
    /// `Hidden` (`setFull` for 15, `setZero` for 0).
    pub fn fill(&mut self, level: u8) {
        let layer = LightLayer::filled(level);
        *self = match self {
            Self::Hidden(_) => Self::Hidden(layer),
            _ => Self::Init(layer),
        };
    }

    /// Drops the data: the state becomes `Null` (`setNull`).
    pub fn set_null(&mut self) {
        *self = Self::Null;
    }

    /// Drops the data: the state becomes `Uninit` (`setUninitialised`).
    pub fn set_uninit(&mut self) {
        *self = Self::Uninit;
    }

    /// `Init` becomes `Hidden` (keeping its data), `Null` and `Uninit` become `Null`, `Hidden`
    /// is unchanged (`setHidden`).
    pub fn set_hidden(&mut self) {
        match std::mem::take(self) {
            Self::Init(layer) | Self::Hidden(layer) => *self = Self::Hidden(layer),
            Self::Null | Self::Uninit => *self = Self::Null,
        }
    }

    /// Copies the bottom plane of `above` into all 16 planes (`extrudeLower`). Without data
    /// in `above` the nibble becomes `Uninit`. A nibble without data becomes `Init`; `Init`
    /// and `Hidden` keep their state.
    pub fn extrude_lower(&mut self, above: &LightNibble) {
        let Some(source) = above.layer() else {
            self.set_uninit();
            return;
        };
        let layer = source.extruded_bottom();
        *self = match self {
            Self::Hidden(_) => Self::Hidden(layer),
            _ => Self::Init(layer),
        };
    }
}

/// The two kinds of light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightKind {
    /// Sky light.
    Sky,
    /// Block light.
    Block,
}

/// Where a chunk's light came from, which decides how it is saved (R36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightOrigin {
    /// Written in Starlight form and trusted on reload: light loaded under Paper's trust rule
    /// (R30) that no block change has made stale since, or light the server's engine computed
    /// under `[light] write-trusted` (M8 D36).
    Trusted,
    /// Light that may not match the blocks (a block change waiting for its light work), or
    /// light Plank computed without `write-trusted`: written so that Paper and vanilla relight
    /// it.
    Computed,
}

/// A chunk's sky and block light: one [`LightNibble`] per light section (the world's sections
/// plus one below and one above), and the [`LightOrigin`].
///
/// The vectors are shared (`Arc`), so cloning a chunk for a save does not copy light arrays.
/// Both always have the same length.
///
/// It also carries the light engine's per-kind **emptiness maps** (Starlight's
/// `starlight$get{Sky,Block}EmptinessMap`): one flag per world section, `true` when the
/// engine last saw the section with only air. They are `None` until the engine has
/// processed the chunk, are never saved and are not part of equality.
#[derive(Debug, Clone)]
pub struct ChunkLight {
    origin: LightOrigin,
    sky: Arc<Vec<LightNibble>>,
    block: Arc<Vec<LightNibble>>,
    sky_emptiness: Option<Box<[bool]>>,
    block_emptiness: Option<Box<[bool]>>,
}

impl PartialEq for ChunkLight {
    fn eq(&self, other: &Self) -> bool {
        self.origin == other.origin && self.sky == other.sky && self.block == other.block
    }
}

impl Eq for ChunkLight {}

impl ChunkLight {
    /// Light from per-section nibbles, bottom first. The vectors should have equal lengths; if
    /// they do not, the shorter one is padded with [`LightNibble::Null`] (no light data) so
    /// the invariant always holds.
    pub fn new(
        origin: LightOrigin,
        mut sky: Vec<LightNibble>,
        mut block: Vec<LightNibble>,
    ) -> Self {
        let len = sky.len().max(block.len());
        sky.resize(len, LightNibble::Null);
        block.resize(len, LightNibble::Null);
        Self {
            origin,
            sky: Arc::new(sky),
            block: Arc::new(block),
            sky_emptiness: None,
            block_emptiness: None,
        }
    }

    /// `n` light sections without data, computed by Plank (nothing is known yet).
    pub fn null(n: usize) -> Self {
        Self::new(
            LightOrigin::Computed,
            vec![LightNibble::Null; n],
            vec![LightNibble::Null; n],
        )
    }

    /// Where the light came from.
    pub fn origin(&self) -> LightOrigin {
        self.origin
    }

    /// Sky light per light section, bottom first.
    pub fn sky(&self) -> &[LightNibble] {
        &self.sky
    }

    /// Block light per light section, bottom first.
    pub fn block(&self) -> &[LightNibble] {
        &self.block
    }

    /// Number of light sections.
    pub fn len(&self) -> usize {
        self.sky.len()
    }

    /// Whether there are no light sections.
    pub fn is_empty(&self) -> bool {
        self.sky.is_empty()
    }

    /// Light per light section of one kind, bottom first.
    pub fn nibbles(&self, kind: LightKind) -> &[LightNibble] {
        match kind {
            LightKind::Sky => &self.sky,
            LightKind::Block => &self.block,
        }
    }

    /// The light engine's emptiness map of one kind (see the type documentation).
    pub fn emptiness(&self, kind: LightKind) -> Option<&[bool]> {
        match kind {
            LightKind::Sky => self.sky_emptiness.as_deref(),
            LightKind::Block => self.block_emptiness.as_deref(),
        }
    }

    /// The same light with another origin (the arrays stay shared, the emptiness maps are
    /// kept).
    #[must_use]
    pub fn with_origin(&self, origin: LightOrigin) -> Self {
        Self {
            origin,
            sky: Arc::clone(&self.sky),
            block: Arc::clone(&self.block),
            sky_emptiness: self.sky_emptiness.clone(),
            block_emptiness: self.block_emptiness.clone(),
        }
    }

    /// Moves the nibbles of one kind out (copying them first if a snapshot shares them),
    /// leaving an empty vector until [`ChunkLight::put_nibbles`] puts them back.
    pub(crate) fn take_nibbles(&mut self, kind: LightKind) -> Vec<LightNibble> {
        let arc = match kind {
            LightKind::Sky => &mut self.sky,
            LightKind::Block => &mut self.block,
        };
        std::mem::take(Arc::make_mut(arc))
    }

    /// Puts back nibbles taken by [`ChunkLight::take_nibbles`].
    pub(crate) fn put_nibbles(&mut self, kind: LightKind, nibbles: Vec<LightNibble>) {
        let arc = match kind {
            LightKind::Sky => &mut self.sky,
            LightKind::Block => &mut self.block,
        };
        *Arc::make_mut(arc) = nibbles;
    }

    /// Moves the emptiness map of one kind out.
    pub(crate) fn take_emptiness(&mut self, kind: LightKind) -> Option<Box<[bool]>> {
        match kind {
            LightKind::Sky => self.sky_emptiness.take(),
            LightKind::Block => self.block_emptiness.take(),
        }
    }

    /// Replaces the emptiness map of one kind.
    pub(crate) fn put_emptiness(&mut self, kind: LightKind, map: Option<Box<[bool]>>) {
        match kind {
            LightKind::Sky => self.sky_emptiness = map,
            LightKind::Block => self.block_emptiness = map,
        }
    }

    /// The same light with exactly `n` sections: extra sections are dropped, missing ones are
    /// [`LightNibble::Null`].
    #[must_use]
    pub(crate) fn resized(self, n: usize) -> Self {
        if self.len() == n {
            return self;
        }
        let mut sky = Arc::unwrap_or_clone(self.sky);
        let mut block = Arc::unwrap_or_clone(self.block);
        sky.resize(n, LightNibble::Null);
        block.resize(n, LightNibble::Null);
        Self::new(self.origin, sky, block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nibble_layout_matches_vanilla() {
        let mut layer = LightLayer::filled(0);
        layer.set(0, 0, 0, 15); // index 0 → low nibble of byte 0
        layer.set(1, 0, 0, 7); // index 1 → high nibble of byte 0
        assert_eq!(layer.bytes()[0], 0x7F);
        layer.set(0, 1, 0, 3); // index 256 → byte 128, low nibble
        assert_eq!(layer.bytes()[128], 0x03);
        assert_eq!(layer.get(1, 0, 0), 7);
        assert_eq!(layer.uniform(), None);
    }

    #[test]
    fn uniform_layers_do_not_allocate() {
        let mut layer = LightLayer::filled(15);
        layer.set(3, 3, 3, 15); // same value: stays compact
        assert!(layer.data.is_none());
        assert_eq!(layer.bytes().len(), LAYER_BYTES);
        assert!(layer.bytes().iter().all(|&b| b == 0xFF));
        layer.set(0, 0, 0, 0);
        assert!(layer.data.is_some());
        layer.set(0, 0, 0, 15);
        layer.compact();
        assert!(layer.data.is_none());
        assert_eq!(layer.uniform(), Some(15));
    }

    #[test]
    fn from_bytes_checks_the_length_and_compacts() {
        assert!(LightLayer::from_bytes(&[0; 2047]).is_none());
        assert!(LightLayer::from_bytes(&[0; 2049]).is_none());
        assert!(LightLayer::from_bytes(&[]).is_none());

        let bright = LightLayer::from_bytes(&[0xFF; LAYER_BYTES]).unwrap();
        assert!(bright.data.is_none());
        assert_eq!(bright, LightLayer::filled(15));

        let mut bytes = vec![0u8; LAYER_BYTES];
        bytes[5] = 0x3A;
        let mixed = LightLayer::from_bytes(&bytes).unwrap();
        assert_eq!(mixed.get(10, 0, 0), 0x0A);
        assert_eq!(mixed.get(11, 0, 0), 0x03);
        assert_eq!(mixed.bytes().as_ref(), bytes.as_slice());
    }

    #[test]
    fn equality_ignores_the_representation() {
        let mut expanded = LightLayer::filled(0);
        expanded.set(0, 0, 0, 1);
        expanded.set(0, 0, 0, 0); // uniform again, but materialized
        assert!(expanded.data.is_some());
        assert_eq!(expanded, LightLayer::filled(0));
        assert_ne!(expanded, LightLayer::filled(1));
    }

    #[test]
    fn nibble_states() {
        assert_eq!(LightNibble::default(), LightNibble::Null);
        assert_eq!(LightNibble::Null.layer(), None);
        assert_eq!(LightNibble::Uninit.layer(), None);
        let layer = LightLayer::filled(4);
        assert_eq!(LightNibble::Init(layer.clone()).layer(), Some(&layer));
        assert_eq!(LightNibble::Hidden(layer.clone()).layer(), Some(&layer));
    }

    #[test]
    fn nibble_transitions_follow_starlight() {
        // A write to Uninit (or Null) makes it Init even when writing 0 (L3).
        let mut nibble = LightNibble::Uninit;
        nibble.set_level(5, 0);
        assert_eq!(nibble, LightNibble::Init(LightLayer::filled(0)));
        let mut nibble = LightNibble::Null;
        nibble.set_level(1, 9);
        assert_eq!(nibble.level(1), 9);
        assert!(nibble.is_init());

        // Hidden stays Hidden on writes and fills; setNonNull reveals it.
        let mut hidden = LightNibble::Hidden(LightLayer::filled(3));
        hidden.set_level(0, 0);
        assert_eq!(hidden.state_id(), 3);
        hidden.fill(15);
        assert_eq!(hidden, LightNibble::Hidden(LightLayer::filled(15)));
        hidden.set_non_null();
        assert_eq!(hidden, LightNibble::Init(LightLayer::filled(15)));

        let mut null = LightNibble::Null;
        null.set_non_null();
        assert_eq!(null, LightNibble::Uninit);
        null.set_non_null();
        assert_eq!(null, LightNibble::Uninit);
        null.fill(0);
        assert_eq!(null, LightNibble::Init(LightLayer::filled(0)));

        // setHidden: Init -> Hidden, Uninit/Null -> Null.
        let mut init = LightNibble::Init(LightLayer::filled(2));
        init.set_hidden();
        assert_eq!(init, LightNibble::Hidden(LightLayer::filled(2)));
        let mut uninit = LightNibble::Uninit;
        uninit.set_hidden();
        assert_eq!(uninit, LightNibble::Null);
        init.set_null();
        assert!(init.is_null());
        init.set_uninit();
        assert_eq!(init.state_id(), 1);
    }

    #[test]
    fn extrude_lower_copies_the_bottom_plane() {
        let mut above = LightLayer::filled(0);
        above.set(3, 0, 4, 12);
        above.set(3, 1, 4, 7); // not in the bottom plane
        let mut nibble = LightNibble::Null;
        nibble.extrude_lower(&LightNibble::Init(above));
        assert!(nibble.is_init());
        for y in 0..16 {
            assert_eq!(nibble.level((y << 8) | (4 << 4) | 3), 12);
            assert_eq!(nibble.level(y << 8), 0);
        }
        let mut hidden = LightNibble::Hidden(LightLayer::filled(1));
        hidden.extrude_lower(&LightNibble::Init(LightLayer::filled(15)));
        assert_eq!(hidden, LightNibble::Hidden(LightLayer::filled(15)));
        hidden.extrude_lower(&LightNibble::Uninit);
        assert_eq!(hidden, LightNibble::Uninit);
    }

    #[test]
    fn saves_like_follows_the_saved_form() {
        let zero = LightLayer::filled(0);
        let mut lit = LightLayer::filled(0);
        lit.set(1, 2, 3, 9);
        let init = LightNibble::Init(lit.clone());
        // All-zero data saves like no data.
        assert!(LightNibble::Init(zero.clone()).saves_like(&LightNibble::Uninit));
        assert!(LightNibble::Hidden(zero.clone()).saves_like(&LightNibble::Null));
        assert!(!LightNibble::Uninit.saves_like(&LightNibble::Null));
        assert!(!LightNibble::Init(zero).saves_like(&LightNibble::Null));
        // Otherwise the state and the levels count, not the representation.
        assert!(init.saves_like(&LightNibble::Init(lit.clone())));
        assert!(!init.saves_like(&LightNibble::Hidden(lit.clone())));
        let mut other = lit.clone();
        other.set(1, 2, 3, 8);
        assert!(!init.saves_like(&LightNibble::Init(other)));
        let mut restored = lit;
        restored.set(0, 0, 0, 4);
        restored.set(0, 0, 0, 0);
        assert!(init.saves_like(&LightNibble::Init(restored)));
        assert!(
            LightNibble::Init(LightLayer::filled(15)).saves_like(&LightNibble::Init(
                LightLayer::from_bytes(&[0xFF; LAYER_BYTES]).unwrap()
            ))
        );
    }

    #[test]
    fn emptiness_maps_are_not_part_of_equality() {
        let mut light = ChunkLight::null(4);
        let plain = light.clone();
        light.put_emptiness(LightKind::Sky, Some(vec![true, false].into_boxed_slice()));
        assert_eq!(light, plain);
        assert_eq!(light.emptiness(LightKind::Sky), Some(&[true, false][..]));
        assert_eq!(light.emptiness(LightKind::Block), None);
        let copy = light.with_origin(LightOrigin::Trusted);
        assert_eq!(copy.emptiness(LightKind::Sky), Some(&[true, false][..]));
        let mut nibbles = light.take_nibbles(LightKind::Block);
        assert_eq!(nibbles.len(), 4);
        nibbles[1] = LightNibble::Uninit;
        light.put_nibbles(LightKind::Block, nibbles);
        assert_eq!(light.nibbles(LightKind::Block)[1], LightNibble::Uninit);
        assert_eq!(
            light.take_emptiness(LightKind::Sky).map(|m| m.len()),
            Some(2)
        );
    }

    #[test]
    fn chunk_light_keeps_equal_lengths() {
        let light = ChunkLight::new(
            LightOrigin::Trusted,
            vec![LightNibble::Uninit; 3],
            vec![LightNibble::Uninit],
        );
        assert_eq!(light.len(), 3);
        assert_eq!(
            light.block(),
            &[LightNibble::Uninit, LightNibble::Null, LightNibble::Null]
        );
        assert_eq!(light.origin(), LightOrigin::Trusted);

        let null = ChunkLight::null(26);
        assert_eq!(null.len(), 26);
        assert!(!null.is_empty());
        assert_eq!(null.origin(), LightOrigin::Computed);
        assert!(null.sky().iter().all(|n| *n == LightNibble::Null));

        let computed = light.with_origin(LightOrigin::Computed);
        assert_eq!(computed.origin(), LightOrigin::Computed);
        assert!(Arc::ptr_eq(&computed.sky, &light.sky));
        assert_eq!(computed.sky(), light.sky());

        let shorter = light.clone().resized(2);
        assert_eq!(shorter.len(), 2);
        assert_eq!(shorter.block().len(), 2);
        let longer = light.resized(5);
        assert_eq!(longer.sky()[4], LightNibble::Null);
        assert!(ChunkLight::null(0).is_empty());
    }
}
