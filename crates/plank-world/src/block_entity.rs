//! Block entities of a chunk, kept as their saved NBT.
//!
//! Plank simulates no block entity yet. It only needs to send them (the app derives each
//! update tag from the saved compound, R43) and to write them back unchanged (D5), so a block
//! entity is its type id plus the full compound as loaded.
//!
//! The helpers at the end answer which block entity type a block state needs
//! ([`expected_block_entity`]), whether a block entity fits its block ([`is_valid_for`]),
//! whether its type has an update packet ([`sends_update_packet`]) and build a new one
//! ([`BlockEntity::new_at`]); placement, breaking and the codec's validation (design D15) use
//! them.

use std::borrow::Cow;
use std::collections::BTreeMap;

use plank_data::registry::static_registry;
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

impl BlockEntity {
    /// A new block entity of type `kind` at absolute block coordinates `(x, y, z)`: the
    /// metadata keys vanilla writes after the custom fields (`id`, `x`, `y`, `z`), nothing
    /// else. Types whose saved form always carries fields (signs, ...) get them from their
    /// placement code. `None` when `kind` is not a block entity type.
    pub fn new_at(kind: u32, x: i32, y: i32, z: i32) -> Option<Self> {
        let id = static_registry("minecraft:block_entity_type")?.entry(kind)?;
        let nbt = Compound::new()
            .with("id", id)
            .with("x", x)
            .with("y", y)
            .with("z", z);
        Some(Self { kind, nbt })
    }

    /// The compound without what `saveAdditional` never writes, for everything that saves or
    /// copies a block entity. A brushable block keeps its `hit_direction` in memory, where its
    /// update tag reads it (`getUpdateTag`), and loads it from an old save; neither the disk
    /// nor a copy gets it.
    pub fn saved_nbt(&self) -> Cow<'_, Compound> {
        if !self.nbt.contains_key("hit_direction")
            || static_registry("minecraft:block_entity_type")
                .and_then(|registry| registry.entry(self.kind))
                != Some("minecraft:brushable_block")
        {
            return Cow::Borrowed(&self.nbt);
        }
        let mut nbt = self.nbt.clone();
        nbt.remove("hit_direction");
        Cow::Owned(nbt)
    }
}

/// The `minecraft:block_entity_type` id a block state needs (`EntityBlock.newBlockEntity`),
/// from the data probe; `None` for blocks without a block entity.
pub fn expected_block_entity(state: u16) -> Option<u32> {
    plank_data::physics::block_of_state(state)?
        .block_entity
        .map(u32::from)
}

/// Whether a block entity of type `kind` is valid for `state` (`BlockEntityType.isValid`):
/// the state's block has a block entity of exactly that type.
pub fn is_valid_for(kind: u32, state: u16) -> bool {
    expected_block_entity(state) == Some(kind)
}

/// Block entity types whose class overrides `getUpdatePacket`: only these send a
/// `block_entity_data` packet when their block changes (chunk broadcast) or past the 750th
/// block entity of a chunk packet. Containers and the rest are created by the client from the
/// block state alone.
const UPDATE_PACKET_TYPES: [&str; 20] = [
    "minecraft:banner",
    "minecraft:beacon",
    "minecraft:brushable_block",
    "minecraft:campfire",
    "minecraft:conduit",
    "minecraft:copper_golem_statue",
    "minecraft:creaking_heart",
    "minecraft:decorated_pot",
    "minecraft:end_gateway",
    "minecraft:hanging_sign",
    "minecraft:jigsaw",
    "minecraft:mob_spawner",
    "minecraft:shelf",
    "minecraft:sign",
    "minecraft:skull",
    "minecraft:structure_block",
    "minecraft:test_block",
    "minecraft:test_instance_block",
    "minecraft:trial_spawner",
    "minecraft:vault",
];

/// Whether block entities of type `kind` have an update packet (`getUpdatePacket` is not
/// null); unknown ids have none.
pub fn sends_update_packet(kind: u32) -> bool {
    static_registry("minecraft:block_entity_type")
        .and_then(|registry| registry.entry(kind))
        .is_some_and(|name| UPDATE_PACKET_TYPES.contains(&name))
}

/// The block entities of a chunk.
///
/// *Live* entities have a known type and are sent to clients; *pending* ones are compounds
/// kept verbatim and never sent: `keepPacked` entries and `DUMMY` ones until the chunk is
/// loaded, and unknown types (R17). Plank keeps an unknown pending type where vanilla drops
/// it, so a world never loses data a plugin or newer version wrote.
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

    /// The live block entity at `pos`, mutable.
    pub fn get_mut(&mut self, pos: LocalPos) -> Option<&mut BlockEntity> {
        self.live.get_mut(&pos)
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

    /// Takes the pending compounds, in order, leaving none.
    pub fn take_pending(&mut self) -> Vec<Compound> {
        std::mem::take(&mut self.pending)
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
    use plank_data::blocks::default_state;

    fn type_id(name: &str) -> u32 {
        static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of(name)
            .unwrap()
    }

    #[test]
    fn expected_types_and_validity() {
        let chest = default_state("minecraft:chest").unwrap();
        let sign = default_state("minecraft:oak_sign").unwrap();
        let wall_sign = default_state("minecraft:oak_wall_sign").unwrap();
        let stone = default_state("minecraft:stone").unwrap();
        assert_eq!(
            expected_block_entity(chest),
            Some(type_id("minecraft:chest"))
        );
        assert_eq!(expected_block_entity(sign), Some(type_id("minecraft:sign")));
        assert_eq!(
            expected_block_entity(wall_sign),
            Some(type_id("minecraft:sign"))
        );
        assert_eq!(expected_block_entity(stone), None);
        assert!(is_valid_for(type_id("minecraft:sign"), wall_sign));
        assert!(!is_valid_for(type_id("minecraft:chest"), wall_sign));
        assert!(!is_valid_for(type_id("minecraft:chest"), stone));
    }

    #[test]
    fn update_packet_types() {
        assert!(sends_update_packet(type_id("minecraft:sign")));
        assert!(sends_update_packet(type_id("minecraft:skull")));
        assert!(!sends_update_packet(type_id("minecraft:chest")));
        assert!(!sends_update_packet(type_id("minecraft:furnace")));
        assert!(!sends_update_packet(u32::MAX));
        for name in UPDATE_PACKET_TYPES {
            let _ = type_id(name); // every listed type exists
        }
    }

    #[test]
    fn new_block_entities_carry_metadata_only() {
        let sign = BlockEntity::new_at(type_id("minecraft:sign"), -3, 70, 18).unwrap();
        assert_eq!(sign.kind, type_id("minecraft:sign"));
        let keys: Vec<&str> = sign.nbt.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["id", "x", "y", "z"]);
        assert_eq!(
            sign.nbt.get("id").and_then(plank_nbt::Tag::as_str),
            Some("minecraft:sign")
        );
        assert_eq!(sign.nbt.int("x"), Some(-3));
        assert!(BlockEntity::new_at(u32::MAX, 0, 0, 0).is_none());
    }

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
