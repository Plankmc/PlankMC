//! Jigsaw blocks on the application side: the `set_jigsaw_block` packet
//! (`ServerGamePacketListenerImpl.handleSetJigsawBlock`).

use plank_game::blocks::jigsaw_block::{Joint, fields, front_facing, is_jigsaw_block, with_fields};
use plank_game::loot::random::LegacyRandom;
use plank_game::world::BlockWorld;
use plank_ports::LevelRandomState;
use plank_protocol::packets::play::{JigsawGenerate, JigsawJoint, SetJigsawBlock};
use plank_types::BlockPos;

use super::ServerState;
use super::commands::builtin::place::{CommandLevel, spawn_entities};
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

/// `handleJigsawGenerate`: a gamemaster (creative, op level 2) grows a structure from
/// the jigsaw at the packet's position: the pool and target of its fields, anchored on
/// the block in front of it, `levels` expansions deep, drawing from the live level
/// random exactly as vanilla's `JigsawBlockEntity.generate` does (an unregistered pool
/// generates nothing). Without the rights, or without a jigsaw block entity there,
/// nothing happens.
pub(crate) fn jigsaw_generate(
    state: &mut ServerState,
    connection: ConnectionId,
    packet: &JigsawGenerate,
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
    let (pool, target, front) = {
        let world = state.level_blocks();
        if !is_jigsaw_block(world.state(pos)) {
            return;
        }
        let Some(fields) = fields(&world, pos) else {
            return;
        };
        (fields.pool, fields.target, front_facing(world.state(pos)))
    };
    let step = plank_game::blocks::families::state::step(front);
    let origin = BlockPos::new(pos.x + step[0], pos.y + step[1], pos.z + step[2]);
    let generator = std::sync::Arc::clone(&state.world.generator);
    let mut level = CommandLevel::new(state);
    let mut random = LevelRandomState {
        state: level.random.state(),
        float_double: level.random.float_double(),
    };
    let _ = generator.generate_jigsaw_block(
        &pool,
        &target,
        packet.levels,
        origin,
        packet.keep_jigsaws,
        &mut random,
        &mut level,
    );
    let entities = std::mem::take(&mut level.entities);
    let live = LegacyRandom::from_state(random.state);
    let live = if random.float_double {
        live.with_float_double()
    } else {
        live
    };
    drop(level);
    state.block_changes.context.random = live;
    spawn_entities(state, entities);
}
