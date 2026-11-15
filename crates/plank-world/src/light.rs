//! Light storage: one nibble (0–15) per block of a section (`DataLayer`), the per-section
//! states Paper's Starlight engine keeps (`SWMRNibbleArray`), and a chunk's light as a whole.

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
        let Some(data) = &self.data else {
            return self.uniform;
        };
        let index = (y << 8) | (z << 4) | x;
        (data[index >> 1] >> (4 * (index & 1))) & 0x0F
    }

    /// Sets the light level at local coordinates (each 0–15).
    pub fn set(&mut self, x: usize, y: usize, z: usize, level: u8) {
        let level = level & 0x0F;
        if self.data.is_none() {
            if level == self.uniform {
                return;
            }
            self.data = Some(Box::new([self.uniform | (self.uniform << 4); LAYER_BYTES]));
        }
        let index = (y << 8) | (z << 4) | x;
        let shift = 4 * (index & 1);
        if let Some(data) = &mut self.data {
            let byte = &mut data[index >> 1];
            *byte = (*byte & !(0x0F << shift)) | (level << shift);
        }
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
}

/// Where a chunk's light came from, which decides how it is saved (R36).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LightOrigin {
    /// Loaded from disk under Paper's trust rule (R30) and never changed since: written back
    /// in Starlight form, unchanged.
    Trusted,
    /// Computed or changed by Plank.
    Computed,
}

/// A chunk's sky and block light: one [`LightNibble`] per light section (the world's sections
/// plus one below and one above), and the [`LightOrigin`].
///
/// The vectors are shared (`Arc`), so cloning a chunk for a save does not copy light arrays.
/// Both always have the same length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkLight {
    origin: LightOrigin,
    sky: Arc<Vec<LightNibble>>,
    block: Arc<Vec<LightNibble>>,
}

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

    /// The same light with another origin (the arrays stay shared).
    #[must_use]
    pub fn with_origin(&self, origin: LightOrigin) -> Self {
        Self {
            origin,
            sky: Arc::clone(&self.sky),
            block: Arc::clone(&self.block),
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
