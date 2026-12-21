//! The `set_jigsaw_block` packet against the game loop: the gamemaster gate and the
//! field application (`ServerGamePacketListenerImpl.handleSetJigsawBlock`).

use std::sync::Arc;
use std::time::Instant;

use plank_data::blocks::default_state;
use plank_game::blocks::jigsaw_block::{Fields, Joint, fields as block_fields};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_nbt::Tag;
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{BlockEntityData, JigsawGenerate, Serverbound, SetJigsawBlock};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, Identifier};

use super::{Channel, Recorder, pump, state_with};
use crate::game::{Inbound, ServerState};

fn info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

/// A server with Alex (connection 1) joined and the spawn chunks sent, recorder cleared.
fn ready() -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            address: None,
            latency_ms: 0,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    assert!(state.players[&1].is_chunk_sent(ChunkPos::new(0, 0)));
    recorder.0.lock().unwrap().clear();
    (state, storage, channel, recorder)
}

/// Runs one console (RCON) command and returns its answer.
fn rcon(state: &mut ServerState, command: &str) -> String {
    let (reply, answer) = flume::bounded(1);
    state.handle(
        Inbound::Rcon {
            id: 1,
            command: command.to_owned(),
            reply,
        },
        Instant::now(),
    );
    answer.try_recv().expect("an RCON answer")
}

fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn decode<P: Decode>(body: &[u8]) -> P {
    P::decode(&mut &body[..]).unwrap()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn packet(pos: BlockPos) -> SetJigsawBlock {
    SetJigsawBlock {
        pos,
        name: Identifier::parse("bottom").unwrap(),
        target: Identifier::parse("minecraft:top").unwrap(),
        pool: Identifier::parse("village/plains/houses").unwrap(),
        final_state: "minecraft:stone".to_owned(),
        joint: plank_protocol::packets::play::JigsawJoint::Rollable,
        selection_priority: -2,
        placement_priority: 3,
    }
}

fn send(state: &mut ServerState, packet: SetJigsawBlock) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::SetJigsawBlock(packet),
        },
        Instant::now(),
    );
}

fn place_jigsaw(state: &mut ServerState, pos: BlockPos) {
    let mut world = state.level_blocks();
    assert!(
        world.set_block_default(
            pos,
            default_state("minecraft:jigsaw").unwrap(),
            UpdateFlags::ALL
        ),
        "placing a jigsaw at {pos}"
    );
}

fn fields_at(state: &mut ServerState, pos: BlockPos) -> Fields {
    let world = state.level_blocks();
    block_fields(&world, pos).expect("a jigsaw block entity")
}

/// Without both creative and op level 2 the packet changes nothing; with them every
/// field lands, the block state keeps its orientation, and the resent block entity
/// data carries the whole field set for the screen.
#[test]
fn gamemaster_gate_and_fields() {
    let (mut state, _storage, _channel, recorder) = ready();
    let pos = BlockPos::new(0, -60, 0);
    place_jigsaw(&mut state, pos);
    let fresh = fields_at(&mut state, pos);

    // Survival, no op: ignored.
    send(&mut state, packet(pos));
    assert_eq!(fields_at(&mut state, pos), fresh);

    // Op but survival: still ignored (creative is required too).
    assert_eq!(rcon(&mut state, "op Alex"), "Made Alex a server operator");
    send(&mut state, packet(pos));
    assert_eq!(fields_at(&mut state, pos), fresh);

    // Creative: applied.
    assert!(rcon(&mut state, "gamemode creative Alex").contains("Creative"));
    clear(&recorder);
    send(&mut state, packet(pos));
    let fields = fields_at(&mut state, pos);
    assert_eq!(fields.name, "minecraft:bottom");
    assert_eq!(fields.target, "minecraft:top");
    assert_eq!(fields.pool, "minecraft:village/plains/houses");
    assert_eq!(fields.final_state, "minecraft:stone");
    assert_eq!(fields.joint, Joint::Rollable);
    assert_eq!(fields.placement_priority, 3);
    assert_eq!(fields.selection_priority, -2);
    // The block state is untouched (the orientation is the block's own).
    assert_eq!(
        state.level_blocks().state(pos),
        default_state("minecraft:jigsaw").unwrap()
    );
    // No chat answers a jigsaw edit.
    let chats = packets(&recorder)
        .iter()
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .count();
    assert_eq!(chats, 0);
    state.tick(Instant::now());
    let data = packets(&recorder)
        .iter()
        .filter(|(id, _)| *id == cb::BLOCK_ENTITY_DATA)
        .map(|(_, body)| decode::<BlockEntityData>(body))
        .find(|data| data.pos == pos)
        .expect("the block entity data packet");
    let tag = data.data.0.as_ref().unwrap();
    let Tag::Compound(tag) = tag else {
        panic!("a compound tag");
    };
    assert_eq!(tag.string("name"), Some("minecraft:bottom"));
    assert_eq!(tag.string("pool"), Some("minecraft:village/plains/houses"));
    assert_eq!(tag.string("joint"), Some("rollable"));
    assert_eq!(tag.int("placement_priority"), Some(3));
    assert_eq!(tag.int("selection_priority"), Some(-2));
}

/// The packet at a position without a jigsaw block entity does nothing, even for a
/// gamemaster.
#[test]
fn no_jigsaw_there_no_change() {
    let (mut state, _storage, _channel, _recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let pos = BlockPos::new(1, -60, 0);
    // Air: nothing to set.
    send(&mut state, packet(pos));
    assert_eq!(
        state.level_blocks().state(pos),
        default_state("minecraft:air").unwrap()
    );
    // A chest's block entity is not a jigsaw.
    let mut world = state.level_blocks();
    assert!(world.set_block_default(
        pos,
        default_state("minecraft:chest").unwrap(),
        UpdateFlags::ALL
    ));
    drop(world);
    send(&mut state, packet(pos));
    let world = state.level_blocks();
    let entity = world.block_entity(pos).expect("the chest entity");
    assert_eq!(entity.nbt.string("name"), None);
}

fn generate_packet(pos: BlockPos, levels: i32, keep_jigsaws: bool) -> JigsawGenerate {
    JigsawGenerate {
        pos,
        levels,
        keep_jigsaws,
    }
}

fn send_generate(state: &mut ServerState, packet: JigsawGenerate) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::JigsawGenerate(packet),
        },
        Instant::now(),
    );
}

/// The number of blocks that are not air in the cube around `center`.
fn filled(state: &mut ServerState, center: BlockPos, radius: i32) -> usize {
    let air = default_state("minecraft:air").unwrap();
    let world = state.level_blocks();
    let mut found = 0;
    for x in -radius..=radius {
        for y in -radius..=radius {
            for z in -radius..=radius {
                let pos = BlockPos::new(center.x + x, center.y + y, center.z + z);
                if world.state(pos) != air {
                    found += 1;
                }
            }
        }
    }
    found
}

/// `handleJigsawGenerate`: without the gamemaster right nothing is generated; with it
/// the structure grows from the jigsaw's front block.
#[test]
fn generate_gate_and_growth() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let (mut state, _storage, _channel, _recorder) = ready();
    let pos = BlockPos::new(0, -60, 0);
    place_jigsaw(&mut state, pos);
    // Point the jigsaw at a pool with a bottom anchor.
    {
        let mut world = state.level_blocks();
        plank_game::blocks::jigsaw_block::with_fields(&mut world, pos, |fields| {
            fields.pool = "minecraft:village/plains/town_centers".to_owned();
            fields.target = "minecraft:bottom".to_owned();
        });
    }
    state.block_changes.context.seed_lockstep(7);
    let before = filled(&mut state, pos, 16);

    // Survival: nothing is generated.
    send_generate(&mut state, generate_packet(pos, 3, false));
    state.tick(Instant::now());
    assert_eq!(filled(&mut state, pos, 16), before);

    // Creative gamemaster: the structure grows (the seeded stream makes the centre
    // piece deterministic, and every town centre anchors on its bottom jigsaw).
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    state.block_changes.context.seed_lockstep(7);
    send_generate(&mut state, generate_packet(pos, 1, false));
    state.tick(Instant::now());
    assert!(
        filled(&mut state, pos, 16) > before + 10,
        "generated {} blocks",
        filled(&mut state, pos, 16)
    );
}
