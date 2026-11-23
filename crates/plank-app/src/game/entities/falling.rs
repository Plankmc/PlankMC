//! Falling blocks in the game loop (M10 design D17, D8): their tracker view and the landing's
//! packets.
//!
//! * The view is the record's generic one: the `add_entity` data is the block state id
//!   (`spawn_data`), and the synched start position (index 8) rides in the pairing when the
//!   block fell from a cell (a summoned falling block has none, S1).
//! * A landing (the outbox's `AddTransientBlock`) sends `block_update` then
//!   `add_transient_block` of the placed state to the entity's viewers at once
//!   ([`ServerState::send_falling_landing`]); the removal's `remove_entities` follows from the
//!   next event, and the chunk broadcast repeats the `block_update` with the next tick's
//!   broadcast (S1, S7).

use bytes::Bytes;
use plank_game::entity::Entity;
use plank_protocol::packets::play::{AddTransientBlock, BlockUpdate};
use plank_protocol::types::VarInt;
use plank_types::BlockPos;

use super::super::ServerState;
use super::super::tracking::EntityView;
use super::{encode, generic_view, tracking_range, type_info};

/// The tracker view of a falling block: the generic view at its type's tracking range.
pub(super) fn view(entity: &Entity) -> Option<EntityView> {
    let range = tracking_range(type_info(entity.base.type_id)?.tracking)?;
    Some(generic_view(entity, range))
}

/// The packets of a landing at `pos` as `state`: `block_update`, then `add_transient_block`.
pub(super) fn landing_packets(pos: BlockPos, state: u16) -> Vec<Bytes> {
    let state = VarInt(i32::from(state));
    [
        encode(&BlockUpdate { pos, state }),
        encode(&AddTransientBlock {
            pos,
            block_state: state,
        }),
    ]
    .into_iter()
    .flatten()
    .collect()
}

impl ServerState {
    /// A falling block's landing (the outbox's `AddTransientBlock`): `block_update` and
    /// `add_transient_block` to the entity's viewers, at once (D17).
    #[allow(
        dead_code,
        reason = "wired into the outbox's AddTransientBlock arm of entities/mod.rs (FB hand-off)"
    )]
    pub(super) fn send_falling_landing(&mut self, id: i32, pos: BlockPos, state: u16) {
        for packet in landing_packets(pos, state) {
            self.tracking
                .send_to_entity_viewers(id, &packet, &mut self.players);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use plank_data::blocks::default_state;
    use plank_data::entities::entity_type_id;
    use plank_game::world::BlockWorld;
    use plank_game::world::flags::UpdateFlags;
    use plank_protocol::ids::play::clientbound as cb;
    use plank_protocol::packets::play::{
        AddEntity, AddTransientBlock, BlockUpdate, EntityDataValue, SetEntityData,
    };
    use plank_types::BlockPos;

    use super::super::tests::{decode, packets, ready};
    use super::landing_packets;

    fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
        sent.iter().map(|(k, _)| *k).collect()
    }

    /// D17 (S1): a landing's packets are `block_update` then `add_transient_block`, both of the
    /// placed state.
    #[test]
    fn landing_packets_block_update_then_transient() {
        let sand = default_state("minecraft:sand").unwrap();
        let pos = BlockPos::new(3, -60, 4);
        let sent: Vec<(i32, Vec<u8>)> = landing_packets(pos, sand)
            .into_iter()
            .map(|bytes| {
                let mut body: &[u8] = &bytes;
                let id =
                    <plank_protocol::types::VarInt as plank_protocol::Decode>::decode(&mut body)
                        .unwrap()
                        .0;
                (id, body.to_vec())
            })
            .collect();
        assert_eq!(kinds(&sent), [cb::BLOCK_UPDATE, cb::ADD_TRANSIENT_BLOCK]);
        let update: BlockUpdate = decode(&sent[0].1);
        assert_eq!((update.pos, update.state.0), (pos, i32::from(sand)));
        let transient: AddTransientBlock = decode(&sent[1].1);
        assert_eq!(
            (transient.pos, transient.block_state.0),
            (pos, i32::from(sand))
        );
    }

    /// D17, D8 (S1): sand over air falls at its tick: the spawn bundle (the state id as data,
    /// the start position as index 8) precedes the hole's `block_update`; the landing sends
    /// `block_update`, `add_transient_block` and `remove_entities` in a row.
    #[test]
    fn falling_sand_pairs_then_lands() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        let sand = default_state("minecraft:sand").unwrap();
        let stone = default_state("minecraft:stone").unwrap();
        let (floor, top, landed) = (
            BlockPos::new(2, -61, 2),
            BlockPos::new(2, -57, 2),
            BlockPos::new(2, -60, 2),
        );
        {
            let mut world = state.level_blocks();
            world.set_block_default(floor, stone, UpdateFlags::ALL);
            world.set_block_default(top, sand, UpdateFlags::ALL);
        }
        let mut sent = Vec::new();
        for _ in 0..40 {
            state.tick(Instant::now());
            sent.extend(packets(&recorder));
            recorder.0.lock().unwrap().clear();
            if kinds(&sent).contains(&cb::REMOVE_ENTITIES) {
                break;
            }
        }
        let falling = i32::from(entity_type_id("minecraft:falling_block").unwrap());
        let add = sent
            .iter()
            .position(|(k, b)| {
                *k == cb::ADD_ENTITY && decode::<AddEntity>(b).entity_type.0 == falling
            })
            .expect("add_entity");
        let add_entity: AddEntity = decode(&sent[add].1);
        assert_eq!(add_entity.data.0, i32::from(sand));
        let data: SetEntityData = decode(&sent[add + 1].1);
        assert_eq!(data.entity_id, add_entity.entity_id);
        assert!(
            data.items
                .iter()
                .any(|i| i.index == 8 && i.value == EntityDataValue::BlockPos(top)),
            "{data:?}"
        );
        let hole = sent
            .iter()
            .position(|(k, b)| {
                *k == cb::BLOCK_UPDATE && {
                    let u: BlockUpdate = decode(b);
                    u.pos == top && u.state.0 == 0
                }
            })
            .expect("the hole's block_update");
        assert!(add < hole, "{:?}", kinds(&sent));
        let transient = sent
            .iter()
            .position(|(k, _)| *k == cb::ADD_TRANSIENT_BLOCK)
            .expect("add_transient_block");
        let update: BlockUpdate = decode(&sent[transient - 1].1);
        assert_eq!((update.pos, update.state.0), (landed, i32::from(sand)));
        assert_eq!(sent[transient + 1].0, cb::REMOVE_ENTITIES);
        assert_eq!(state.level_blocks().state(landed), sand);
    }
}
