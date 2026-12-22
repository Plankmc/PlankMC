//! The tag queries of the F3+I debug screen through the game loop: a gamemaster is
//! answered, other players get nothing.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::nbt as entity_nbt;
use plank_game::world::BlockWorld;
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, TagQuery};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Difficulty, GameProfile};

use crate::game::Inbound;
use crate::game::ServerState;
use crate::game::tests::{Channel, Recorder, pump, state_with};

const ALEX: plank_ports::ConnectionId = 1;

fn info() -> WorldInfo {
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

/// A server with one loaded player (connection 1) who received the chunks around spawn;
/// `op` gives the player the default operator level (4).
fn ready(op: bool) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    if op {
        state
            .admin
            .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    }
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: ALEX,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    state.handle_packet(ALEX, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    recorder.0.lock().unwrap().clear();
    (state, storage, channel, recorder)
}

/// The packets sent since the last clear, as (id, body).
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn tag_queries(recorder: &Recorder) -> Vec<TagQuery> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == cb::TAG_QUERY)
        .map(|(_, body)| {
            let mut input: &[u8] = &body;
            TagQuery::decode(&mut input).unwrap()
        })
        .collect()
}

#[test]
fn a_gamemasters_block_entity_query_is_answered_without_metadata() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready(true);
    let pos = BlockPos::new(1, -60, 2);
    let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
    assert!(state.level_blocks().set_block_default(
        pos,
        chest,
        plank_game::world::flags::UpdateFlags::ALL
    ));
    {
        let mut world = state.level_blocks();
        world
            .block_entity_mut(pos)
            .unwrap()
            .nbt
            .insert("CustomName", "the chest")
            .insert(
                "components",
                Compound::new().with("minecraft:custom_name", "kept"),
            );
    }

    state.handle_packet(
        ALEX,
        play::Serverbound::BlockEntityTagQuery(play::BlockEntityTagQuery {
            transaction_id: VarInt(7),
            pos,
        }),
    );
    let answers = tag_queries(&recorder);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].transaction_id.0, 7);
    let Some(Tag::Compound(tag)) = answers[0].tag.0.clone() else {
        panic!("a compound answer");
    };
    assert_eq!(tag.string("CustomName"), Some("the chest"));
    assert_eq!(
        tag.compound("components"),
        Some(&Compound::new().with("minecraft:custom_name", "kept"))
    );
    for key in ["id", "x", "y", "z"] {
        assert!(!tag.contains_key(key), "{key} is metadata");
    }
}

#[test]
fn a_block_entity_query_without_a_block_entity_answers_an_absent_tag() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready(true);
    state.handle_packet(
        ALEX,
        play::Serverbound::BlockEntityTagQuery(play::BlockEntityTagQuery {
            transaction_id: VarInt(9),
            pos: BlockPos::new(0, 100, 0),
        }),
    );
    let answers = tag_queries(&recorder);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].transaction_id.0, 9);
    assert_eq!(answers[0].tag.0, None);
}

#[test]
fn a_non_gamemasters_tag_queries_get_no_answer() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready(false);
    state.handle_packet(
        ALEX,
        play::Serverbound::BlockEntityTagQuery(play::BlockEntityTagQuery {
            transaction_id: VarInt(1),
            pos: BlockPos::new(0, -60, 0),
        }),
    );
    state.handle_packet(
        ALEX,
        play::Serverbound::EntityTagQuery(play::EntityTagQuery {
            transaction_id: VarInt(2),
            entity_id: VarInt(1),
        }),
    );
    assert!(tag_queries(&recorder).is_empty());
}

#[test]
fn a_gamemasters_entity_query_is_answered_without_the_id() {
    use plank_game::entity::item::{SpawnSpec, new_entity};
    plank_mojang::testing::install_registries().expect("official server jar");

    let (mut state, _storage, _channel, recorder) = ready(true);
    let stone = plank_items::ItemId::from_name("minecraft:stone").unwrap();
    let spec = SpawnSpec {
        pos: [1.5, -60.0, 2.5],
        motion: [0.0; 3],
        pickup_delay: 0,
        thrower: None,
    };
    let entity = new_entity(41, 0xabc, plank_items::ItemStack::of(stone, 3), &spec, 0.0);
    let mut expected = entity_nbt::encode(&entity).unwrap();
    expected.remove("id");
    state.block_changes.context.entities.add(entity);

    state.handle_packet(
        ALEX,
        play::Serverbound::EntityTagQuery(play::EntityTagQuery {
            transaction_id: VarInt(3),
            entity_id: VarInt(41),
        }),
    );
    let answers = tag_queries(&recorder);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].transaction_id.0, 3);
    assert_eq!(answers[0].tag.0, Some(Tag::Compound(expected)));
}

#[test]
fn an_entity_query_for_a_missing_entity_gets_no_answer() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready(true);
    state.handle_packet(
        ALEX,
        play::Serverbound::EntityTagQuery(play::EntityTagQuery {
            transaction_id: VarInt(4),
            entity_id: VarInt(999),
        }),
    );
    assert!(tag_queries(&recorder).is_empty());
}

#[test]
fn a_gamemasters_own_entity_query_is_answered() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready(true);
    let entity_id = state.players[&ALEX].entity_id();
    state.handle_packet(
        ALEX,
        play::Serverbound::EntityTagQuery(play::EntityTagQuery {
            transaction_id: VarInt(5),
            entity_id: VarInt(entity_id),
        }),
    );
    let answers = tag_queries(&recorder);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].transaction_id.0, 5);
    let Some(Tag::Compound(tag)) = answers[0].tag.0.clone() else {
        panic!("a compound answer");
    };
    assert!(!tag.contains_key("id"), "saveWithoutId writes no id");
}
