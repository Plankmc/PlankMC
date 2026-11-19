//! `light_update` packets: built per chunk from its changed sky and block light sections and
//! sent to the players for whom the chunk is a border chunk (L11, spike S6).

use bytes::Bytes;
use plank_ports::ConnectionId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::LightUpdate;
use plank_protocol::types::VarInt;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_world::light::SectionBits;
use rustc_hash::FxHashMap;
use tracing::warn;

use super::super::chunk_packet::light_data_filtered;
use super::super::chunks::ChunkManager;
use super::super::player::Player;

/// The `light_update` of `chunk` with the sections flagged in `sky` and `block`
/// (`ClientboundLightUpdatePacket` with vanilla's changed-section filters): each flagged
/// section carries its current light (an array, the empty bit, or nothing when it has no
/// data); unflagged sections have no bit at all.
pub fn light_update(chunk: &Chunk, sky: &SectionBits, block: &SectionBits) -> LightUpdate {
    LightUpdate {
        x: VarInt(chunk.pos().x),
        z: VarInt(chunk.pos().z),
        light: light_data_filtered(chunk, Some(sky), Some(block)),
    }
}

/// Paper's `isChunkSentBorderOnly` for a chunk the player was sent: whether one of its 8
/// neighbours was not sent (the client cannot relight it from block updates alone). `sent`
/// says which chunks the player was sent.
pub fn is_border_chunk(pos: ChunkPos, sent: impl Fn(ChunkPos) -> bool) -> bool {
    sent(pos) && (-1..=1).any(|dz| (-1..=1).any(|dx| !sent(ChunkPos::new(pos.x + dx, pos.z + dz))))
}

/// D7 step 6a, before the block updates: one `light_update` per holder whose light changed
/// since the last broadcast, first changed first, to its border players in connection order;
/// the changed-section sets are cleared whether or not anyone receives the packet.
pub(crate) fn broadcast(chunks: &mut ChunkManager, players: &mut FxHashMap<ConnectionId, Player>) {
    if chunks.lighting.changed.is_empty() {
        return;
    }
    let changed = std::mem::take(&mut chunks.lighting.changed);
    let mut connections: Vec<ConnectionId> = players.keys().copied().collect();
    connections.sort_unstable();
    for pos in changed {
        let Some(holder) = chunks.holders.get_mut(&pos) else {
            continue;
        };
        let sky = std::mem::take(&mut holder.light.sky);
        let block = std::mem::take(&mut holder.light.block);
        let Some(chunk) = holder.chunk() else {
            continue;
        };
        let viewers: Vec<ConnectionId> = connections
            .iter()
            .copied()
            .filter(|id| {
                players
                    .get(id)
                    .is_some_and(|p| is_border_chunk(pos, |c| p.is_chunk_sent(c)))
            })
            .collect();
        if viewers.is_empty() {
            continue;
        }
        let packet = match encode_packet(&light_update(chunk, &sky, &block)) {
            Ok(bytes) => Bytes::from(bytes),
            Err(e) => {
                warn!("failed to encode the light update of chunk {pos}: {e}");
                continue;
            }
        };
        for id in viewers {
            if let Some(player) = players.get_mut(&id) {
                player.send_bytes(&packet);
            }
        }
    }
}
