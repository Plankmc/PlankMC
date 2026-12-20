//! Jigsaw blocks on the application side: the `set_jigsaw_block` packet
//! (`ServerGamePacketListenerImpl.handleSetJigsawBlock`).

use plank_game::blocks::jigsaw_block::{Joint, fields, is_jigsaw_block, with_fields};
use plank_game::world::BlockWorld;
use plank_protocol::packets::play::{JigsawJoint, SetJigsawBlock};

use super::ServerState;
use crate::game::ConnectionId;

/// `JigsawJoint` (the packet's) as the block entity's joint.
fn packet_joint(joint: JigsawJoint) -> Joint {
    match joint {
        JigsawJoint::Rollable => Joint::Rollable,
        JigsawJoint::Aligned => Joint::Aligned,
    }
}

/// `handleSetJigsawBlock`: a gamemaster (creative, op level 2) applies the screen's
/// fields to the block entity at the packet's position and the block is then resent
/// (`sendBlockUpdated` with flags 3). Without the rights, or without a jigsaw block
/// entity there, nothing happens.
pub(crate) fn set_jigsaw_block(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &SetJigsawBlock,
) {
    let Some(player) = state.players.get(&connection) else {
        return;
    };
    if !plank_game::interaction::rules::can_use_game_master_blocks(
        player.game_mode(),
        state.op_level(player.uuid()),
    ) {
        return;
    }
    let pos = packet.pos;
    let mut world = state.level_blocks();
    if fields(&world, pos).is_none() || !is_jigsaw_block(world.state(pos)) {
        return;
    }
    // Every field is set, in vanilla's order.
    with_fields(&mut world, pos, |this| {
        this.name = packet.name.to_string();
        this.target = packet.target.to_string();
        this.pool = packet.pool.to_string();
        this.final_state.clone_from(&packet.final_state);
        this.joint = packet_joint(packet.joint);
        this.placement_priority = packet.placement_priority;
        this.selection_priority = packet.selection_priority;
    });
    // `sendBlockUpdated(pos, state, state, 3)`.
    world.block_changed(pos);
}
