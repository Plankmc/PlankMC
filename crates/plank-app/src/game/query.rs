//! The tag queries of the F3+I debug screen (`block_entity_tag_query`, `entity_tag_query`)
//! and their answer (`tag_query`).
//!
//! The official server answers a query only for a player with the gamemaster permission
//! (level 2): a block entity query with its saved data without metadata (the custom data
//! plus `components`, or an absent tag when no block entity is there), an entity query with
//! the entity's data without its type id, and only when the entity exists. Every other
//! player gets no answer at all (the official server drops the packet silently).

use plank_game::entity::nbt as entity_nbt;
use plank_nbt::{Compound, Tag};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{self, TagQuery};
use plank_protocol::types::{Nbt, VarInt};
use plank_world::LocalPos;

use super::ServerState;
use super::commands::builtin::data::player_data;

/// `Commands.LEVEL_GAMEMASTERS`: the permission a tag query needs.
const GAMEMASTER: u8 = 2;

/// The keys of a saved block entity that `saveWithoutMetadata` does not write: the metadata
/// (`id`, `x`, `y`, `z`) and the chunk codec's `keepPacked` flag. `components` is written by
/// it (an empty compound when the block entity has none), so it is added separately.
const NOT_METADATA_FREE: [&str; 5] = ["id", "x", "y", "z", "keepPacked"];

impl ServerState {
    /// `ServerGamePacketListenerImpl.handleBlockEntityTagQuery`: a gamemaster's query is
    /// answered with the block entity's saved data (or an absent tag), others get nothing.
    pub(crate) fn block_entity_tag_query(
        &mut self,
        connection: ConnectionId,
        packet: &play::BlockEntityTagQuery,
    ) {
        if !self.is_gamemaster(connection) {
            return;
        }
        let tag = self
            .world
            .chunks
            .get(packet.pos.chunk())
            .and_then(|chunk| {
                chunk.block_entities().get(LocalPos::from_block(
                    packet.pos.x,
                    packet.pos.y,
                    packet.pos.z,
                ))
            })
            .map(|entity| saved_without_metadata(&entity.saved_nbt()));
        self.answer(connection, packet.transaction_id, tag);
    }

    /// `ServerGamePacketListenerImpl.handleEntityTagQuery`: a gamemaster's query is answered
    /// with the entity's data without its id when the entity is in their level, others get
    /// nothing.
    pub(crate) fn entity_tag_query(
        &mut self,
        connection: ConnectionId,
        packet: play::EntityTagQuery,
    ) {
        if !self.is_gamemaster(connection) {
            return;
        }
        if let Some(tag) = self.saved_entity_without_id(packet.entity_id.0) {
            self.answer(connection, packet.transaction_id, Some(tag));
        }
    }

    /// Whether the player on `connection` has the gamemaster permission.
    fn is_gamemaster(&self, connection: ConnectionId) -> bool {
        self.players
            .get(&connection)
            .is_some_and(|player| self.op_level(player.uuid()) >= GAMEMASTER)
    }

    /// Sends the query answer to the player on `connection`.
    fn answer(&mut self, connection: ConnectionId, transaction_id: VarInt, tag: Option<Compound>) {
        let Some(player) = self.players.get_mut(&connection) else {
            return;
        };
        player.send(&TagQuery {
            transaction_id,
            tag: Nbt(tag.map(Tag::Compound)),
        });
    }

    /// The saved data of entity `entity_id` without its id (`Entity.saveWithoutId`): a
    /// player's document or a stored entity's disk form. `None` when no such entity is in
    /// the level.
    fn saved_entity_without_id(&mut self, entity_id: i32) -> Option<Compound> {
        // Players are not in the entity store; the official level's entity manager has them.
        if let Some(connection) = self
            .players
            .iter()
            .find(|(_, player)| player.entity_id() == entity_id)
            .map(|(connection, _)| *connection)
        {
            return Some(player_data(self, connection));
        }
        let entity = self.block_changes.context.entities.get(entity_id)?;
        let mut data = entity_nbt::encode(entity)?;
        data.remove("id");
        Some(data)
    }
}

/// `BlockEntity.saveWithoutMetadata`: the custom data (every saved key but the metadata)
/// and `components` (an empty compound when the block entity has none).
fn saved_without_metadata(saved: &Compound) -> Compound {
    let mut tag = Compound::new();
    for (key, value) in saved.iter() {
        let key: &str = key;
        if !NOT_METADATA_FREE.contains(&key) {
            tag.insert(key, value.clone());
        }
    }
    let components = saved.compound("components").cloned().unwrap_or_default();
    tag.insert("components", components);
    tag
}
