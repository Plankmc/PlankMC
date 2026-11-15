//! Block entities of a chunk, kept as their saved NBT.
//!
//! Plank simulates no block entity yet. It only needs to send them (the app derives each
//! update tag from the saved compound, R43) and to write them back unchanged (D5), so a block
//! entity is its type id plus the full compound as loaded.

use std::collections::BTreeMap;

use plank_nbt::Compound;

/// A position inside a chunk: absolute `y`, local `x` and `z` (0–15).
///
/// The derived order is `(y, z, x)`, the order vanilla iterates a chunk in; block entities are
/// written to disk and to the chunk packet in that order (R24, R42).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocalPos {
    /// Absolute block Y.
    pub y: i32,
    /// Local Z (0–15).
    pub z: u8,
    /// Local X (0–15).
    pub x: u8,
}

impl LocalPos {
    /// The local position of absolute block coordinates (`x` and `z` are reduced to 0–15).
    // `& 15` keeps 0..=15, so the casts cannot truncate or change sign.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub const fn from_block(x: i32, y: i32, z: i32) -> Self {
        Self {
            y,
            z: (z & 15) as u8,
            x: (x & 15) as u8,
        }
    }

    /// `(x & 15) << 4 | (z & 15)`, the chunk packet's packed column (R42).
    pub const fn packed_xz(self) -> u8 {
        ((self.x & 15) << 4) | (self.z & 15)
    }
}

/// A block entity: its `minecraft:block_entity_type` registry id and its saved compound,
/// complete as loaded (including `id`, `x`, `y`, `z` and any unknown keys).
#[derive(Debug, Clone, PartialEq)]
pub struct BlockEntity {
    /// `minecraft:block_entity_type` registry id.
    pub kind: u32,
    /// The full saved compound.
    pub nbt: Compound,
}

/// The block entities of a chunk.
///
/// *Live* entities have a known type and are sent to clients; *pending* ones are compounds
/// kept verbatim and never sent: `keepPacked` entries and unknown types (R17). Plank keeps
/// unknown types where vanilla drops them, so a world never loses data a plugin or newer
/// version wrote.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BlockEntities {
    live: BTreeMap<LocalPos, BlockEntity>,
    pending: Vec<Compound>,
}

impl BlockEntities {
    /// No block entities.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a live block entity, replacing (and returning) one at the same position: the last
    /// duplicate wins, as in vanilla.
    pub fn insert(&mut self, pos: LocalPos, entity: BlockEntity) -> Option<BlockEntity> {
        self.live.insert(pos, entity)
    }

    /// The live block entity at `pos`.
    pub fn get(&self, pos: LocalPos) -> Option<&BlockEntity> {
        self.live.get(&pos)
    }

    /// Removes and returns the live block entity at `pos`.
    pub fn remove(&mut self, pos: LocalPos) -> Option<BlockEntity> {
        self.live.remove(&pos)
    }

    /// Live block entities in `(y, z, x)` order.
    pub fn live(&self) -> &BTreeMap<LocalPos, BlockEntity> {
        &self.live
    }

    /// Keeps a compound verbatim, after the ones already pending.
    pub fn push_pending(&mut self, nbt: Compound) {
        self.pending.push(nbt);
    }

    /// Pending compounds, in the order they were added (disk order).
    pub fn pending(&self) -> &[Compound] {
        &self.pending
    }

    /// Whether there are neither live nor pending block entities.
    pub fn is_empty(&self) -> bool {
        self.live.is_empty() && self.pending.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_positions_order_by_y_then_z_then_x() {
        let mut positions = vec![
            LocalPos { y: 5, z: 0, x: 3 },
            LocalPos { y: -60, z: 9, x: 1 },
            LocalPos { y: 5, z: 0, x: 1 },
            LocalPos {
                y: -60,
                z: 2,
                x: 15,
            },
        ];
        positions.sort();
        assert_eq!(
            positions,
            [
                LocalPos {
                    y: -60,
                    z: 2,
                    x: 15
                },
                LocalPos { y: -60, z: 9, x: 1 },
                LocalPos { y: 5, z: 0, x: 1 },
                LocalPos { y: 5, z: 0, x: 3 },
            ]
        );
    }

    #[test]
    fn packed_xz_and_block_coordinates() {
        let pos = LocalPos::from_block(-1, 70, 18);
        assert_eq!(pos, LocalPos { y: 70, z: 2, x: 15 });
        assert_eq!(pos.packed_xz(), 0xF2);
        assert_eq!(LocalPos::from_block(16, -64, -16).packed_xz(), 0);
    }

    #[test]
    fn live_and_pending_entities() {
        let mut entities = BlockEntities::new();
        assert!(entities.is_empty());
        let chest = |name: &str| BlockEntity {
            kind: 1,
            nbt: Compound::new().with("CustomName", name),
        };
        let pos = LocalPos { y: 0, z: 1, x: 2 };
        assert!(entities.insert(pos, chest("first")).is_none());
        // The last duplicate wins.
        assert_eq!(entities.insert(pos, chest("second")), Some(chest("first")));
        assert_eq!(entities.get(pos), Some(&chest("second")));
        entities.insert(LocalPos { y: -5, z: 0, x: 0 }, chest("low"));
        let order: Vec<i32> = entities.live().keys().map(|p| p.y).collect();
        assert_eq!(order, [-5, 0]);

        entities.push_pending(Compound::new().with("id", "plugin:thing"));
        entities.push_pending(Compound::new().with("keepPacked", true));
        assert_eq!(entities.pending().len(), 2);
        assert_eq!(
            entities.pending()[0]
                .get("id")
                .and_then(plank_nbt::Tag::as_str),
            Some("plugin:thing")
        );
        assert_eq!(entities.remove(pos), Some(chest("second")));
        assert!(entities.get(pos).is_none());
        assert!(!entities.is_empty());
    }
}
