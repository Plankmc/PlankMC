//! The `set_structure_block` packet against the game loop: the gamemaster gate, the field
//! application, the save/load/scan messages, and the template an area saves to.
//!
//! The messages are the official chat texts (`structure_block.*`): the translatable key
//! and its argument are asserted, not the rendered sentence (the language table renders
//! those).

use std::sync::Arc;
use std::time::Instant;

use plank_data::blocks::default_state;
use plank_game::blocks::structure_block::{Fields, Mode as BlockMode, fields as block_fields};
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo, WorldStorage as _};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockEntityData, Serverbound, SetStructureBlock, StructureMirror, StructureModeKind,
    StructureRotation, StructureUpdateType, SystemChat,
};
use plank_protocol::types::VarInt;
use plank_types::text::{Content, TranslationArg};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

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

/// The (key, first argument text) of every system chat sent since the recorder was
/// cleared.
fn chats(recorder: &Recorder) -> Vec<(String, String)> {
    packets(recorder)
        .iter()
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .map(|(_, body)| {
            let chat: SystemChat = decode(body);
            match &chat.content.content {
                Content::Translatable { key, args, .. } => {
                    let arg = args.first().map_or_else(String::new, |arg| match arg {
                        TranslationArg::Component(component) => match &component.content {
                            Content::Text(text) => text.clone(),
                            _ => String::new(),
                        },
                        _ => String::new(),
                    });
                    (key.clone(), arg)
                }
                other => (format!("{other:?}"), String::new()),
            }
        })
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn packet(
    pos: BlockPos,
    update_type: StructureUpdateType,
    mode: StructureModeKind,
    name: &str,
) -> SetStructureBlock {
    SetStructureBlock {
        pos,
        update_type,
        mode,
        name: name.to_owned(),
        offset: (0, 1, 0),
        size: (0, 0, 0),
        mirror: StructureMirror::None,
        rotation: StructureRotation::None,
        data: String::new(),
        integrity: 1.0,
        seed: 0,
        ignore_entities: true,
        show_air: false,
        show_bounding_box: true,
        strict: false,
    }
}

fn send(state: &mut ServerState, packet: SetStructureBlock) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::SetStructureBlock(packet),
        },
        Instant::now(),
    );
}

fn place(state: &mut ServerState, pos: BlockPos, state_id: u16) {
    let mut world = state.level_blocks();
    assert!(
        world.set_block_default(pos, state_id, UpdateFlags::ALL),
        "placing state {state_id} at {pos}"
    );
}

fn place_structure_block(state: &mut ServerState, pos: BlockPos, mode: &str) {
    let id = plank_data::blocks::block("minecraft:structure_block")
        .unwrap()
        .state_with(&[("mode", mode)])
        .unwrap();
    place(state, pos, id);
}

fn fields_at(state: &mut ServerState, pos: BlockPos) -> Fields {
    let world = state.level_blocks();
    block_fields(&world, pos).expect("a structure block entity")
}

fn block_at(state: &mut ServerState, pos: BlockPos) -> u16 {
    state.level_blocks().state(pos)
}

fn set_nbt(state: &mut ServerState, pos: BlockPos, key: &str, tag: Tag) {
    let mut world = state.level_blocks();
    world
        .block_entity_mut(pos)
        .unwrap()
        .nbt
        .insert(key.to_owned(), tag);
}

/// Without both creative and op level 2 the packet changes nothing and answers nothing;
/// with them the fields land.
#[test]
fn gamemaster_gate() {
    let (mut state, _storage, _channel, recorder) = ready();
    let pos = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, pos, "load");
    let mut p = packet(
        pos,
        StructureUpdateType::UpdateData,
        StructureModeKind::Save,
        "test:gate",
    );
    p.data = "marked".to_owned();

    // Survival, no op: ignored.
    send(&mut state, p.clone());
    assert_eq!(fields_at(&mut state, pos).name, "");
    assert!(chats(&recorder).is_empty());

    // Op but survival: still ignored (creative is required too).
    assert_eq!(rcon(&mut state, "op Alex"), "Made Alex a server operator");
    clear(&recorder);
    send(&mut state, p.clone());
    assert_eq!(fields_at(&mut state, pos).name, "");

    // Creative: applied, with no chat (UPDATE_DATA never speaks).
    assert!(rcon(&mut state, "gamemode creative Alex").contains("Creative"));
    clear(&recorder);
    send(&mut state, p.clone());
    let fields = fields_at(&mut state, pos);
    assert_eq!(fields.name, "test:gate");
    assert_eq!(fields.metadata, "marked");
    assert_eq!(fields.mode, BlockMode::Save);
    assert!(chats(&recorder).is_empty());
    // The block state carries the mode, and the resent block entity data carries the
    // whole field set for the screen.
    assert_eq!(
        block_at(&mut state, pos),
        plank_data::blocks::block("minecraft:structure_block")
            .unwrap()
            .state_with(&[("mode", "save")])
            .unwrap()
    );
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
    assert_eq!(tag.string("name"), Some("test:gate"));
    assert_eq!(tag.string("mode"), Some("SAVE"));
    assert_eq!(tag.int("posY"), Some(1));
    assert_eq!(tag.get("showboundingbox"), Some(&Tag::Byte(1)));
}

/// An unparsable name is answered with the invalid-name message carrying the raw name and
/// applies as no name.
#[test]
fn invalid_name_message() {
    let (mut state, _storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let pos = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, pos, "load");
    clear(&recorder);
    send(
        &mut state,
        packet(
            pos,
            StructureUpdateType::SaveArea,
            StructureModeKind::Save,
            "BAD NAME",
        ),
    );
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.invalid_structure_name".to_owned(),
            "BAD NAME".to_owned()
        )]
    );
    assert_eq!(fields_at(&mut state, pos).name, "");
}

/// Save a small build, then load it elsewhere: the chat answers, the saved template in
/// storage, and the placed blocks.
#[test]
#[allow(clippy::too_many_lines, reason = "one linear save-then-load scenario")]
fn save_then_load_area() {
    let (mut state, storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");

    // The build at (2..4, -60..-59, 0..1): stone, a structure void (never copied), dirt
    // and a chest.
    let origin = BlockPos::new(2, -60, 0);
    place(
        &mut state,
        origin,
        default_state("minecraft:stone").unwrap(),
    );
    place(
        &mut state,
        BlockPos::new(2, -60, 1),
        default_state("minecraft:structure_void").unwrap(),
    );
    place(
        &mut state,
        BlockPos::new(3, -60, 0),
        default_state("minecraft:dirt").unwrap(),
    );
    place(
        &mut state,
        BlockPos::new(2, -59, 1),
        default_state("minecraft:chest").unwrap(),
    );
    let saver = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, saver, "save");

    let mut save = packet(
        saver,
        StructureUpdateType::SaveArea,
        StructureModeKind::Save,
        "test:build",
    );
    save.offset = (2, 0, 0);
    save.size = (2, 2, 2);
    save.ignore_entities = true;
    clear(&recorder);
    send(&mut state, save);
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.save_success".to_owned(),
            "test:build".to_owned()
        )]
    );
    let saved = storage
        .load_structure_template("test:build")
        .expect("the saved template");
    assert_eq!(saved.int("DataVersion"), Some(5023));
    assert_eq!(saved.list("size").map(<[Tag]>::len), Some(3));
    // 8 cells minus the structure void.
    assert_eq!(saved.list("blocks").map(<[Tag]>::len), Some(7));
    assert!(saved.list("entities").unwrap().is_empty());

    // Clear the build, then load it at a new origin with a size mismatch first.
    {
        let mut world = state.level_blocks();
        for y in -60..=-59 {
            for x in 2..=3 {
                for z in 0..=1 {
                    let _ = world.set_block_default(BlockPos::new(x, y, z), 0, UpdateFlags::ALL);
                }
            }
        }
    }
    let loader = BlockPos::new(6, -60, 0);
    place_structure_block(&mut state, loader, "load");
    let mut load = packet(
        loader,
        StructureUpdateType::LoadArea,
        StructureModeKind::Load,
        "test:build",
    );
    load.offset = (2, 0, 0);
    load.size = (1, 1, 1);
    clear(&recorder);
    send(&mut state, load.clone());
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.load_prepare".to_owned(),
            "test:build".to_owned()
        )]
    );
    // The prepare took the template's size.
    assert_eq!(fields_at(&mut state, loader).size, (2, 2, 2));

    load.size = (2, 2, 2);
    clear(&recorder);
    send(&mut state, load);
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.load_success".to_owned(),
            "test:build".to_owned()
        )]
    );
    let mut at = |dx: i32, dy: i32, dz: i32| {
        block_at(
            &mut state,
            BlockPos::new(loader.x + 2 + dx, loader.y + dy, loader.z + dz),
        )
    };
    assert_eq!(at(0, 0, 0), default_state("minecraft:stone").unwrap());
    assert_eq!(at(1, 0, 0), default_state("minecraft:dirt").unwrap());
    assert_eq!(at(0, 1, 1), default_state("minecraft:chest").unwrap());
    // The void cell was cleared and stays air.
    assert_eq!(at(0, 0, 1), default_state("minecraft:air").unwrap());
}

/// The number of non-player entities in the box around `origin` of `size` (expanded by
/// two blocks), in the test world.
fn entities_near(state: &mut ServerState, origin: BlockPos, size: (i32, i32, i32)) -> usize {
    let world = state.level_blocks();
    let area: plank_data::shapes::Aabb = [
        f64::from(origin.x - 2),
        f64::from(origin.y - 2),
        f64::from(origin.z - 2),
        f64::from(origin.x + size.0 + 2),
        f64::from(origin.y + size.1 + 2),
        f64::from(origin.z + size.2 + 2),
    ];
    let store = &world.context_ref().entities;
    let players: std::collections::HashSet<i32> = store.player_ids().into_iter().collect();
    store
        .entities_in(&area, |_| true)
        .into_iter()
        .filter(|id| !players.contains(id))
        .count()
}

/// A load of one of the game's own templates honours the block's entity switch: with
/// Include entities off the template's villager does not appear; with it on, it does.
#[test]
fn jar_template_load_honours_the_entity_switch() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let (mut state, _storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");

    let load_jar = |state: &mut ServerState, loader: BlockPos, ignore: bool| {
        place_structure_block(state, loader, "load");
        let mut load = packet(
            loader,
            StructureUpdateType::LoadArea,
            StructureModeKind::Load,
            "minecraft:village/plains/villagers/unemployed",
        );
        load.offset = (1, 0, 0);
        load.ignore_entities = ignore;
        send(state, load.clone());
        load.size = fields_at(state, loader).size;
        assert_ne!(load.size, (0, 0, 0), "the jar template has a size");
        send(state, load);
        BlockPos::new(loader.x + 1, loader.y, loader.z)
    };

    let ignored_at = load_jar(&mut state, BlockPos::new(2, -60, 2), true);
    assert_eq!(
        chats(&recorder).last().map(|(key, _)| key.as_str()),
        Some("structure_block.load_success")
    );
    let size = fields_at(&mut state, BlockPos::new(2, -60, 2)).size;
    assert_eq!(
        entities_near(&mut state, ignored_at, size),
        0,
        "the villager appeared with Include entities off"
    );

    let included_at = load_jar(&mut state, BlockPos::new(9, -60, 2), false);
    assert_eq!(
        entities_near(&mut state, included_at, size),
        1,
        "the villager did not appear with Include entities on"
    );
}

/// Saving over an existing template from an empty area (a zero size axis): on 26.3 the
/// existing template survives (found on disk even after the cache was dropped); on 26.4
/// it is replaced by a fresh empty template.
#[test]
fn empty_save_follows_the_version() {
    let (mut state, storage, _channel, _recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let saver = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, saver, "save");

    // A one-block template already on disk, as a previous session saved it.
    let ints = |values: [i32; 3]| Tag::List(values.iter().map(|v| Tag::Int(*v)).collect());
    let file = Compound::new()
        .with("size", ints([1, 1, 1]))
        .with(
            "palette",
            Tag::List(vec![Tag::Compound(
                Compound::new().with("id", "minecraft:stone"),
            )]),
        )
        .with(
            "blocks",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with("pos", ints([0, 0, 0]))
                    .with("state", 0),
            )]),
        )
        .with("entities", Tag::List(Vec::new()))
        .with("DataVersion", 5023);
    assert!(storage.save_structure_template("test:build", &file));

    let empty_save = |state: &mut ServerState| {
        let mut save = packet(
            saver,
            StructureUpdateType::SaveArea,
            StructureModeKind::Save,
            "test:build",
        );
        save.offset = (1, 0, 0);
        save.size = (0, 1, 1);
        send(state, save);
    };

    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        empty_save(&mut state);
    });
    let saved = storage
        .load_structure_template("test:build")
        .expect("the template file");
    assert_eq!(
        saved.list("blocks").map(<[Tag]>::len),
        Some(1),
        "26.3 keeps the on-disk template on an empty save"
    );

    // Drop the cache (a restart), then the same empty save on 26.4.
    crate::game::structure_blocks::unload_structure(&mut state, "test:build");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        empty_save(&mut state);
    });
    let saved = storage
        .load_structure_template("test:build")
        .expect("the template file");
    assert_eq!(
        saved.list("blocks").map(<[Tag]>::len),
        Some(0),
        "26.4 replaces the template with an empty one"
    );
    assert_eq!(
        saved.list("size"),
        Some(&[Tag::Int(0), Tag::Int(0), Tag::Int(0)][..])
    );
}

/// Loading a template nobody has is answered with the not-found message.
#[test]
fn load_not_found_message() {
    let (mut state, _storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let pos = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, pos, "load");
    clear(&recorder);
    send(
        &mut state,
        packet(
            pos,
            StructureUpdateType::LoadArea,
            StructureModeKind::Load,
            "test:missing",
        ),
    );
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.load_not_found".to_owned(),
            "test:missing".to_owned()
        )]
    );
}

/// `SCAN_AREA` finds the size from matching corner blocks; without corners it fails.
#[test]
fn scan_area_detects_size() {
    let (mut state, _storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let pos = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, pos, "save");
    clear(&recorder);
    send(
        &mut state,
        packet(
            pos,
            StructureUpdateType::ScanArea,
            StructureModeKind::Save,
            "test:scan",
        ),
    );
    assert_eq!(
        chats(&recorder),
        [("structure_block.size_failure".to_owned(), String::new())]
    );

    // Two corners and a third with another name (ignored).
    for corner in [BlockPos::new(2, -60, 0), BlockPos::new(5, -58, 3)] {
        place_structure_block(&mut state, corner, "corner");
        set_nbt(&mut state, corner, "name", Tag::String("test:scan".into()));
    }
    let other = BlockPos::new(9, -60, 9);
    place_structure_block(&mut state, other, "corner");
    set_nbt(&mut state, other, "name", Tag::String("test:other".into()));

    clear(&recorder);
    send(
        &mut state,
        packet(
            pos,
            StructureUpdateType::ScanArea,
            StructureModeKind::Save,
            "test:scan",
        ),
    );
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.size_success".to_owned(),
            "test:scan".to_owned()
        )]
    );
    let fields = fields_at(&mut state, pos);
    assert_eq!(fields.pos, (3, 1, 1));
    assert_eq!(fields.size, (2, 1, 2));
}

/// A template in the world's generated folder wins over the game's jar template of the
/// same id: `minecraft:igloo/bottom` exists in the jar (much larger), but the folder's
/// 1x1x1 stone loads.
#[test]
fn world_folder_template_wins_over_jar() {
    let (mut state, storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let file = Compound::new()
        .with(
            "blocks",
            Tag::List(vec![Tag::Compound(
                Compound::new()
                    .with(
                        "pos",
                        Tag::List(vec![Tag::Int(0), Tag::Int(0), Tag::Int(0)]),
                    )
                    .with("state", 0),
            )]),
        )
        .with(
            "palette",
            Tag::List(vec![Tag::Compound(
                Compound::new().with("id", "minecraft:stone"),
            )]),
        )
        .with("entities", Tag::List(Vec::new()))
        .with(
            "size",
            Tag::List(vec![Tag::Int(1), Tag::Int(1), Tag::Int(1)]),
        )
        .with("DataVersion", 5023);
    assert!(storage.save_structure_template("minecraft:igloo/bottom", &file));

    let loader = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, loader, "load");
    let mut load = packet(
        loader,
        StructureUpdateType::LoadArea,
        StructureModeKind::Load,
        "minecraft:igloo/bottom",
    );
    load.offset = (1, 0, 0);
    load.size = (1, 1, 1);
    clear(&recorder);
    send(&mut state, load);
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.load_success".to_owned(),
            "minecraft:igloo/bottom".to_owned()
        )]
    );
    assert_eq!(
        block_at(&mut state, BlockPos::new(1, -60, 0)),
        default_state("minecraft:stone").unwrap()
    );
}

/// The redstone trigger: a SAVE block powered by a redstone block fills the manager's
/// cache (not the disk), a LOAD block places from it, and a powered CORNER block unloads
/// it again so the load that follows is not found.
#[test]
fn redstone_trigger_save_load_and_unload() {
    let (mut state, storage, _channel, recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");

    // A one-block build and a SAVE block aimed at it, configured by packet.
    place(
        &mut state,
        BlockPos::new(1, -60, 0),
        default_state("minecraft:stone").unwrap(),
    );
    let saver = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, saver, "save");
    let mut save = packet(
        saver,
        StructureUpdateType::UpdateData,
        StructureModeKind::Save,
        "test:wire",
    );
    save.offset = (1, 0, 0);
    save.size = (1, 1, 1);
    send(&mut state, save);

    // Power below the saver: the trigger fills the cache only.
    place(
        &mut state,
        BlockPos::new(0, -61, 0),
        default_state("minecraft:redstone_block").unwrap(),
    );
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert_eq!(
        storage.load_structure_template("test:wire"),
        None,
        "a redstone save does not touch the disk"
    );

    // Clear the build; a LOAD block aimed at the same cell loads from the cache when
    // powered.
    place(
        &mut state,
        BlockPos::new(1, -60, 0),
        default_state("minecraft:air").unwrap(),
    );
    let loader = BlockPos::new(3, -60, 0);
    place_structure_block(&mut state, loader, "load");
    let mut load = packet(
        loader,
        StructureUpdateType::UpdateData,
        StructureModeKind::Load,
        "test:wire",
    );
    load.offset = (-2, 0, 0);
    load.size = (1, 1, 1);
    send(&mut state, load);
    place(
        &mut state,
        BlockPos::new(3, -61, 0),
        default_state("minecraft:redstone_block").unwrap(),
    );
    state.tick(Instant::now());
    state.tick(Instant::now());
    assert_eq!(
        block_at(&mut state, BlockPos::new(1, -60, 0)),
        default_state("minecraft:stone").unwrap(),
        "the load placed the cached template"
    );

    // A powered CORNER block with the same name unloads the cache entry.
    let corner = BlockPos::new(5, -60, 0);
    place_structure_block(&mut state, corner, "corner");
    let mut corner_packet = packet(
        corner,
        StructureUpdateType::UpdateData,
        StructureModeKind::Corner,
        "test:wire",
    );
    corner_packet.offset = (0, 0, 0);
    send(&mut state, corner_packet);
    place(
        &mut state,
        BlockPos::new(5, -61, 0),
        default_state("minecraft:redstone_block").unwrap(),
    );
    state.tick(Instant::now());
    state.tick(Instant::now());

    // The load that follows finds nothing (the loader is unpowered again first so the
    // packet, not the trigger, decides).
    place(
        &mut state,
        BlockPos::new(3, -61, 0),
        default_state("minecraft:air").unwrap(),
    );
    clear(&recorder);
    let mut load_packet = packet(
        loader,
        StructureUpdateType::LoadArea,
        StructureModeKind::Load,
        "test:wire",
    );
    load_packet.offset = (-2, 0, 0);
    load_packet.size = (1, 1, 1);
    send(&mut state, load_packet);
    assert_eq!(
        chats(&recorder),
        [(
            "structure_block.load_not_found".to_owned(),
            "test:wire".to_owned()
        )]
    );
}

/// A saved compound is in storage: the template of a save round-trips through the memory
/// storage double (the file it stands for).
#[test]
fn saved_template_compound_shape() {
    let (mut state, storage, _channel, _recorder) = ready();
    rcon(&mut state, "op Alex");
    rcon(&mut state, "gamemode creative Alex");
    let pos = BlockPos::new(0, -60, 0);
    place_structure_block(&mut state, pos, "save");
    place(
        &mut state,
        BlockPos::new(1, -60, 0),
        default_state("minecraft:stone").unwrap(),
    );
    let mut save = packet(
        pos,
        StructureUpdateType::SaveArea,
        StructureModeKind::Save,
        "test:one",
    );
    save.offset = (1, 0, 0);
    save.size = (1, 1, 1);
    send(&mut state, save);
    let saved: Compound = storage.load_structure_template("test:one").unwrap();
    let blocks = saved.list("blocks").unwrap();
    assert_eq!(blocks.len(), 1);
    let Tag::Compound(block) = &blocks[0] else {
        panic!("a block compound");
    };
    assert_eq!(block.list("pos").unwrap()[0], Tag::Int(0));
    assert_eq!(block.int("state"), Some(0));
    let palette = saved.list("palette").unwrap();
    let Tag::Compound(state_tag) = &palette[0] else {
        panic!("a palette compound");
    };
    assert_eq!(state_tag.string("id"), Some("minecraft:stone"));
}
