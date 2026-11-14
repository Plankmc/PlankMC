//! Light storage: one nibble (0–15) per block of a section (`DataLayer`).

use std::borrow::Cow;

/// Bytes in a full light layer (4096 nibbles).
pub const LAYER_BYTES: usize = 2048;

/// 4096 light levels; index `y << 8 | z << 4 | x`, even indices in the low nibble.
///
/// Uniform layers (all 0 or all 15 are by far the most common) are stored as a single value
/// and only materialize their 2 KiB array when a level is changed, keeping memory per chunk
/// small.
#[derive(Clone, PartialEq, Eq)]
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

impl LightLayer {
    /// A layer with every level set to `level`.
    pub fn filled(level: u8) -> Self {
        Self {
            uniform: level & 0x0F,
            data: None,
        }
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
}
