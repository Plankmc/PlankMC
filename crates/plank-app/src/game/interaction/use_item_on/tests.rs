//! `use_item_on`, `use_item` and `sign_update` through the game loop: the packet orders of
//! Paper's captures S1 (stone, door, sign), S2 (the double build-limit overlay) and S8 (one
//! section update for both door halves).

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::{ItemId, ItemStack};
use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, JoinRequest, NameAndId, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::ids::play::clientbound as ids;
use plank_protocol::packets::play::{
    self, AcceptTeleportation, BlockChangedAck, BlockEntityData, BlockUpdate, InteractionHand,
    PlayerPosition, SectionBlocksUpdate, SetCommandBlock, SignSide, SignUpdate, Sound, SystemChat,
    UseItemOn,
};
use plank_protocol::types::{BlockHitResult, BoundedString, VarInt};
use plank_protocol::{Decode, Packet};
use plank_types::{BlockPos, Difficulty, GameMode, GameProfile, Vec3};

use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::super::{Inbound, ServerState};

fn world_info() -> WorldInfo {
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

fn join(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.handle(
        Inbound::Packet {
            connection,
            packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    recorder
}

struct Setup {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    recorder: Recorder,
    /// A stone block two blocks south of the player's feet.
    target: BlockPos,
}

/// One creative player holding two of `item`, a stone block two blocks south of their feet.
fn setup(item: &str) -> Setup {
    let (mut state, storage, channel) = state_full(2, |_| {}, world_info(), |_| {}, test_ports());
    let recorder = join(&mut state, &storage, &channel, 1, "Placer");
    let feet = state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let target = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32 + 2,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, stone, UpdateFlags::ALL)
    );
    hold(&mut state, 1, item, 2);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    clear(&recorder);
    Setup {
        state,
        storage,
        channel,
        recorder,
        target,
    }
}

fn hold(state: &mut ServerState, connection: ConnectionId, item: &str, count: i32) {
    let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
    let player = state.players.get_mut(&connection).unwrap();
    assert!(player.inventory_mut().items.set_main_hand(stack));
}

fn use_on(state: &mut ServerState, pos: BlockPos, face: u8, cursor: [f32; 3], sequence: i32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItemOn(UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos,
                    face,
                    cursor,
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(sequence),
            }),
        },
        Instant::now(),
    );
}

/// Clicks the centre of the top face of `pos`.
fn place_on_top(state: &mut ServerState, pos: BlockPos, sequence: i32) {
    use_on(state, pos, 1, [0.5, 1.0, 0.5], sequence);
}

fn sign_update(state: &mut ServerState, pos: BlockPos, lines: [&str; 4]) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::SignUpdate(SignUpdate {
                pos,
                lines: lines.map(str::to_owned),
                side: SignSide::Front,
            }),
        },
        Instant::now(),
    );
}

fn packets(recorder: &Recorder) -> Vec<(i32, Bytes)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, Bytes::copy_from_slice(body)))
            }
            _ => None,
        })
        .collect()
}

/// The ids of the block-interaction packets sent so far (other traffic filtered out).
fn block_ids(recorder: &Recorder) -> Vec<i32> {
    let interesting = [
        ids::BLOCK_UPDATE,
        ids::SECTION_BLOCKS_UPDATE,
        ids::BLOCK_ENTITY_DATA,
        ids::BLOCK_CHANGED_ACK,
        ids::OPEN_SIGN_EDITOR,
        ids::SYSTEM_CHAT,
        ids::SOUND,
        ids::SWING_ANIMATION,
    ];
    packets(recorder)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| interesting.contains(id))
        .collect()
}

fn sent<P: Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .map(|(_, body)| plank_protocol::decode_exact::<P>(&body).unwrap())
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn up(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y + 1, pos.z)
}

fn state_name(state: &mut ServerState, pos: BlockPos) -> &'static str {
    let s = state.level_blocks().state(pos);
    plank_data::blocks::block_of_state(s).unwrap().name
}

/// One statistic counter of the joined player.
fn stat(state: &ServerState, kind: plank_game::stat::StatKind, value: &str) -> i32 {
    state.players[&1]
        .stats()
        .get(&plank_game::stat::StatKey::new(kind, value))
}

#[test]
fn stone_resyncs_in_the_handler_then_broadcasts_and_acks() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:stone");
    // The handler: the clicked block, then the placed one; the place sound is not for the
    // placer and the client swung on its own.
    assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(updates[0].pos, target);
    assert_eq!(updates[1].pos, up(target));
    clear(&recorder);
    // Next tick: the broadcast of the placed block, then the acknowledgement.
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::BLOCK_CHANGED_ACK]
    );
    assert_eq!(sent::<BlockUpdate>(&recorder)[0].pos, up(target));
    // Creative keeps the stack.
    assert_eq!(state.players[&1].main_hand_stack().count(), 2);
}

/// `EndCrystalItem.useOn`: `level.getEntities(null, box)` refuses while the placer stands
/// in the two blocks above the obsidian (a player proxy counts, as any entity does); the
/// same click on an empty obsidian places the crystal and consumes it.
#[test]
fn end_crystal_refuses_a_player_in_the_box() {
    let Setup {
        mut state, target, ..
    } = setup("end_crystal");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let feet = state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let under_feet = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32 - 1,
        feet.z.floor() as i32,
    );
    let obsidian = plank_data::blocks::default_state("minecraft:obsidian").unwrap();
    for pos in [under_feet, target] {
        assert!(
            state
                .level_blocks()
                .set_block_default(pos, obsidian, UpdateFlags::ALL)
        );
    }
    place_on_top(&mut state, under_feet, 1);
    assert_eq!(
        state.players[&1].main_hand_stack().count(),
        2,
        "the occupied box refuses the crystal"
    );
    place_on_top(&mut state, target, 2);
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
    // `ItemStack.useOn` counts the crystal's use on the successful placement.
    state.flush_awards();
    assert_eq!(
        stat(
            &state,
            plank_game::stat::StatKind::Used,
            "minecraft:end_crystal"
        ),
        1
    );
    let crystals = state
        .level_blocks()
        .context_ref()
        .entities
        .iter()
        .filter(|entity| plank_game::entity::static_entity::end_crystal::is_end_crystal(entity))
        .count();
    assert_eq!(crystals, 1, "only the empty obsidian took a crystal");
}

#[test]
fn survival_placement_consumes_one_item() {
    let Setup {
        mut state, target, ..
    } = setup("stone");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    place_on_top(&mut state, target, 1);
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
}

#[test]
fn door_halves_go_out_in_one_section_update() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("oak_door");
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:oak_door");
    assert_eq!(state_name(&mut state, up(up(target))), "minecraft:oak_door");
    assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::SECTION_BLOCKS_UPDATE, ids::BLOCK_CHANGED_ACK]
    );
    let section = &sent::<SectionBlocksUpdate>(&recorder)[0];
    assert_eq!(section.changes.len(), 2);
}

#[test]
fn sign_editor_comes_first_then_text_is_broadcast() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("oak_sign");
    let sign = up(target);
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, sign), "minecraft:oak_sign");
    // The editor first (the sign's block update and the editor), then the two resyncs.
    assert_eq!(
        block_ids(&recorder),
        [
            ids::BLOCK_UPDATE,
            ids::OPEN_SIGN_EDITOR,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(
        [updates[0].pos, updates[1].pos, updates[2].pos],
        [sign, target, sign]
    );
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [
            ids::BLOCK_UPDATE,
            ids::BLOCK_ENTITY_DATA,
            ids::BLOCK_CHANGED_ACK
        ]
    );
    clear(&recorder);

    // The text: the application limit keeps 80 code points of the raw line, then formatting
    // codes are stripped; broadcast with the next tick (no ack: the packet has no sequence).
    let long = format!("{}§cX", "a".repeat(80));
    sign_update(&mut state, sign, [long.as_str(), "Plank", "", "M7"]);
    assert!(block_ids(&recorder).is_empty());
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::BLOCK_ENTITY_DATA]
    );
    let data = &sent::<BlockEntityData>(&recorder)[0];
    let Some(plank_nbt::Tag::Compound(tag)) = data.data.0.as_ref() else {
        panic!("sign data is a compound")
    };
    let front = tag.compound("front_text").unwrap();
    let lines: Vec<&str> = front
        .list("messages")
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    // The 80th code point cut off the `§cX`, so the stripped line is 80 `a`s (were the
    // strip first, the `X` would survive the limit).
    assert_eq!(lines[0].chars().count(), 80);
    assert!(lines[0].chars().all(|c| c == 'a'), "{:?}", lines[0]);
    assert_eq!(&lines[1..], ["Plank", "", "M7"]);
    clear(&recorder);

    // The right is used up: another update is refused and the sign is resent at once.
    sign_update(&mut state, sign, ["x", "", "", ""]);
    assert_eq!(block_ids(&recorder), [ids::BLOCK_ENTITY_DATA]);
}

fn set_command_block(
    state: &mut ServerState,
    pos: BlockPos,
    command: &str,
    mode: play::CommandBlockMode,
    track_output: bool,
    conditional: bool,
    automatic: bool,
) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::SetCommandBlock(SetCommandBlock {
                pos,
                command: BoundedString(command.to_owned()),
                mode,
                track_output,
                conditional,
                automatic,
            }),
        },
        Instant::now(),
    );
}

/// The translatable key and rendered first argument of the system chats recorded.
fn chat_keys(recorder: &Recorder) -> Vec<(String, String)> {
    use plank_types::text::{Content, TranslationArg};
    sent::<SystemChat>(recorder)
        .iter()
        .filter_map(|chat| match &chat.content.content {
            Content::Translatable { key, args, .. } => {
                let arg = args.first().map_or_else(String::new, |arg| match arg {
                    TranslationArg::Component(component) => match &component.content {
                        Content::Text(text) => text.clone(),
                        other => format!("{other:?}"),
                    },
                    other => format!("{other:?}"),
                });
                Some((key.clone(), arg))
            }
            _ => None,
        })
        .collect()
}

/// `handleSetCommandBlock`: a creative operator edits mode, conditional and automatic
/// through the packet; the block state follows, the fields are set, the block is sent to
/// the viewers and the success is answered. With the rule off the answer is the disabled
/// text, and an empty command is answered with nothing.
/// Puts an east-facing impulse command block with command `old` at `target`.
fn place_impulse(state: &mut ServerState, target: BlockPos) -> u16 {
    use plank_game::blocks::command_block;
    use plank_game::world::BlockWorld as _;

    let impulse = plank_data::blocks::block("minecraft:command_block")
        .unwrap()
        .state_with(&[("facing", "east"), ("conditional", "false")])
        .unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, impulse, UpdateFlags::ALL)
    );
    let mut world = state.level_blocks();
    command_block::with_fields(&mut world, target, |fields| {
        fields.command = "old".to_owned();
        fields.success_count = 4;
    });
    impulse
}

#[test]
fn set_command_block_packet_edits_the_block() {
    use crate::game::world_state::game_rules::RuleValue;
    use plank_game::blocks::command_block;
    use plank_game::world::BlockWorld as _;

    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    place_impulse(&mut state, target);
    assert!(
        state
            .admin
            .op(NameAndId::of(&GameProfile::offline("Placer")))
    );
    clear(&recorder);

    set_command_block(
        &mut state,
        target,
        "say new",
        play::CommandBlockMode::Auto,
        true,
        true,
        false,
    );
    state.tick(Instant::now());
    let now = state.level_blocks().state(target);
    assert_eq!(
        plank_data::blocks::block_of_state(now).unwrap().name,
        "minecraft:repeating_command_block"
    );
    assert_eq!(
        plank_data::blocks::property_of(now, "conditional"),
        Some("true")
    );
    assert_eq!(
        plank_data::blocks::property_of(now, "facing"),
        Some("east"),
        "the facing stays"
    );
    let got = command_block::fields(&state.level_blocks(), target).unwrap();
    assert_eq!(got.command, "say new");
    assert_eq!(got.success_count, 0);
    assert!(!got.auto);
    assert_eq!(
        chat_keys(&recorder),
        [(
            "advMode.setCommand.success".to_owned(),
            "say new".to_owned()
        )]
    );
    assert!(
        block_ids(&recorder).contains(&ids::BLOCK_UPDATE),
        "the updated block goes to the viewers"
    );

    // With command blocks disabled the edit still lands, answered with the disabled text.
    state
        .set_game_rule("command_blocks_work", RuleValue::Bool(false))
        .unwrap();
    clear(&recorder);
    set_command_block(
        &mut state,
        target,
        "say off",
        play::CommandBlockMode::Redstone,
        true,
        false,
        false,
    );
    let got = command_block::fields(&state.level_blocks(), target).unwrap();
    assert_eq!(got.command, "say off");
    assert_eq!(
        chat_keys(&recorder),
        [(
            "advMode.setCommand.disabled".to_owned(),
            "say off".to_owned()
        )]
    );

    // An empty command is stored without an answer.
    clear(&recorder);
    set_command_block(
        &mut state,
        target,
        "",
        play::CommandBlockMode::Sequence,
        true,
        false,
        false,
    );
    assert!(chat_keys(&recorder).is_empty());
    assert_eq!(
        command_block::fields(&state.level_blocks(), target)
            .unwrap()
            .command,
        ""
    );
}

/// The refusal of `handleSetCommandBlock`: a non-operator in creative, and an operator
/// outside creative, get `advMode.notAllowed` and nothing changes.
#[test]
fn set_command_block_packet_refuses_without_the_rights() {
    use plank_game::blocks::command_block;
    use plank_game::world::BlockWorld as _;

    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    let impulse = place_impulse(&mut state, target);
    clear(&recorder);
    // Creative but no operator level.
    set_command_block(
        &mut state,
        target,
        "say new",
        play::CommandBlockMode::Auto,
        true,
        true,
        false,
    );
    assert_eq!(
        chat_keys(&recorder),
        [("advMode.notAllowed".to_owned(), String::new())]
    );
    assert_eq!(state.level_blocks().state(target), impulse);
    assert_eq!(
        command_block::fields(&state.level_blocks(), target)
            .unwrap()
            .command,
        "old"
    );

    // An operator outside creative is refused the same way.
    assert!(
        state
            .admin
            .op(NameAndId::of(&GameProfile::offline("Placer")))
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    clear(&recorder);
    set_command_block(
        &mut state,
        target,
        "say new",
        play::CommandBlockMode::Auto,
        true,
        true,
        false,
    );
    assert_eq!(
        chat_keys(&recorder),
        [("advMode.notAllowed".to_owned(), String::new())]
    );
    assert_eq!(
        command_block::fields(&state.level_blocks(), target)
            .unwrap()
            .command,
        "old"
    );
}

/// Opening a command block (`CommandBlock.useWithoutItem`): a creative operator gets
/// the block entity's `saveCustomOnly` tag in a `block_entity_data` packet (the client
/// opens its editor from it); without the rights nothing is sent.
#[test]
fn opening_a_command_block_sends_its_data() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    place_impulse(&mut state, target);
    // Empty main hand: the block's own use runs.
    assert!(
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(ItemStack::default())
    );
    clear(&recorder);

    // Creative but no operator level: no packet.
    place_on_top(&mut state, target, 1);
    assert!(
        sent::<BlockEntityData>(&recorder).is_empty(),
        "a non-operator opens nothing"
    );

    // A creative operator gets the saved fields.
    assert!(
        state
            .admin
            .op(NameAndId::of(&GameProfile::offline("Placer")))
    );
    clear(&recorder);
    place_on_top(&mut state, target, 2);
    let data = sent::<BlockEntityData>(&recorder);
    assert_eq!(data.len(), 1, "one block entity packet opens the editor");
    assert_eq!(data[0].pos, target);
    let kind = plank_data::registry::static_registry("minecraft:block_entity_type")
        .unwrap()
        .id_of("minecraft:command_block")
        .unwrap();
    assert_eq!(data[0].kind.0, i32::try_from(kind).unwrap());
    let Some(plank_nbt::Tag::Compound(tag)) = data[0].data.0.as_ref() else {
        panic!("command block data is a compound");
    };
    assert_eq!(tag.string("Command"), Some("old"));
    assert_eq!(tag.int("SuccessCount"), Some(4));
    assert_eq!(tag.byte("TrackOutput"), Some(1));
    assert_eq!(tag.byte("auto"), Some(0));
    assert_eq!(tag.byte("powered"), Some(0));
    assert_eq!(tag.byte("conditionMet"), Some(0));
    assert!(!tag.contains_key("LastOutput"));
    assert!(!tag.contains_key("CustomName"));
    assert!(!tag.contains_key("id"), "saveCustomOnly has no metadata");
}

#[test]
fn build_limit_sends_two_overlays() {
    let Setup {
        mut state,
        storage,
        channel,
        recorder,
        target,
    } = setup("stone");
    // Move the player under the build limit and confirm the teleport.
    state.handle(
        Inbound::Console {
            line: format!("tp Placer {} 318 {}", target.x, target.z - 2),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    let teleport = sent::<PlayerPosition>(&recorder).pop().unwrap();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::AcceptTeleportation(AcceptTeleportation {
                teleport_id: teleport.teleport_id,
                x: teleport.x,
                y: teleport.y,
                z: teleport.z,
                yaw: teleport.yaw,
                pitch: teleport.pitch,
            }),
        },
        Instant::now(),
    );
    let top = BlockPos::new(target.x, 319, target.z);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(top, stone, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    clear(&recorder);

    place_on_top(&mut state, top, 4);
    assert_eq!(
        block_ids(&recorder),
        [
            ids::SYSTEM_CHAT,
            ids::SYSTEM_CHAT,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let chats = sent::<SystemChat>(&recorder);
    assert_eq!(chats[0], chats[1]);
    assert!(chats[0].overlay);
    assert_eq!(chats[0].content, super::too_high_message(319));
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(updates[0].pos, top);
    assert_eq!(updates[1].pos, up(top));
    assert_eq!(
        updates[1].state.0,
        i32::from(plank_data::blocks::default_state("minecraft:void_air").unwrap()),
        "void air above the world"
    );
    // 26.3's literal state id.
    assert_eq!(
        plank_data::translation::BLOCK_STATES.to_26_3(u32::try_from(updates[1].state.0).unwrap()),
        Some(18_649),
        "void air above the world in 26.3"
    );
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(block_ids(&recorder), [ids::BLOCK_CHANGED_ACK]);

    // A side click at the limit is allowed: no overlay.
    clear(&recorder);
    use_on(&mut state, top, 5, [1.0, 0.5, 0.5], 5);
    assert!(!block_ids(&recorder).contains(&ids::SYSTEM_CHAT));
    assert_eq!(
        state_name(&mut state, BlockPos::new(top.x + 1, 319, top.z)),
        "minecraft:stone"
    );

    // A block above the build height (y 320): the overlay alone, no resync.
    clear(&recorder);
    use_on(&mut state, up(top), 0, [0.5, 0.0, 0.5], 6);
    assert_eq!(block_ids(&recorder), [ids::SYSTEM_CHAT]);
    let chats = sent::<SystemChat>(&recorder);
    assert!(chats[0].overlay);
    assert_eq!(chats[0].content, super::too_high_message(319));
}

#[test]
fn a_bottom_face_click_at_the_bottom_limit_sends_too_low_before_the_resyncs() {
    let Setup {
        mut state,
        storage: _storage,
        channel: _channel,
        recorder,
        ..
    } = setup("stone");
    let feet = state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let bottom = BlockPos::new(feet.x.floor() as i32, -64, feet.z.floor() as i32);
    let bedrock = plank_data::blocks::default_state("minecraft:bedrock").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(bottom, bedrock, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    clear(&recorder);
    use_on(&mut state, bottom, 0, [0.5, 0.0, 0.5], 3);
    // Vanilla's second build-limit block: `build.tooLow` with the bottom limit.
    assert_eq!(
        block_ids(&recorder),
        [ids::SYSTEM_CHAT, ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]
    );
    let chats = sent::<SystemChat>(&recorder);
    assert!(chats[0].overlay);
    assert_eq!(chats[0].content, super::too_low_message(-64));
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(updates[0].pos, bottom);
    assert_eq!(updates[1].pos, BlockPos::new(bottom.x, -65, bottom.z));
    assert_eq!(
        updates[1].state.0,
        i32::from(plank_data::blocks::default_state("minecraft:void_air").unwrap()),
        "void air below the world"
    );
    // 26.3's literal state id.
    assert_eq!(
        plank_data::translation::BLOCK_STATES.to_26_3(u32::try_from(updates[1].state.0).unwrap()),
        Some(18_649),
        "void air below the world in 26.3"
    );
}

#[test]
fn a_spectator_click_without_a_menu_resends_the_held_slot() {
    let Setup {
        mut state,
        storage: _storage,
        channel: _channel,
        recorder,
        target,
    } = setup("stone");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Spectator);
    clear(&recorder);
    place_on_top(&mut state, target, 3);
    // Paper's `forceHeldSlot`: window 0's slot of the selected hotbar stack.
    let slots = sent::<play::ContainerSetSlot>(&recorder);
    assert_eq!(slots.len(), 1);
    assert_eq!((slots[0].container_id.0, slots[0].slot), (0, 36));
    assert_eq!(state_name(&mut state, up(target)), "minecraft:air");
    // Nothing else changes: the two resyncs only.
    assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
}

#[test]
fn the_tenth_packet_in_300_ms_is_dropped_before_the_ack() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    for sequence in 1..=10 {
        use_on(&mut state, target, 2, [0.5, 0.5, 0.0], sequence);
    }
    clear(&recorder);
    state.tick(Instant::now());
    let acks = sent::<BlockChangedAck>(&recorder);
    assert_eq!(acks.len(), 1);
    assert_eq!(acks[0].sequence.0, 9);
}

#[test]
fn negative_sequence_kicks() {
    let Setup {
        mut state, target, ..
    } = setup("stone");
    place_on_top(&mut state, target, -1);
    assert!(state.players[&1].is_disconnected());
}

#[test]
fn others_hear_the_sound_at_the_clicked_block_before_two_swings() {
    let Setup {
        mut state,
        storage,
        channel,
        target,
        ..
    } = setup("stone");
    let observer = join(&mut state, &storage, &channel, 2, "Observer");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    clear(&observer);
    place_on_top(&mut state, target, 1);
    assert_eq!(
        block_ids(&observer),
        [ids::SOUND, ids::SWING_ANIMATION, ids::SWING_ANIMATION]
    );
    let sound = &sent::<Sound>(&observer)[0];
    // Eight units per block: the clicked block's centre.
    assert_eq!(sound.x, target.x * 8 + 4);
    assert_eq!(sound.y, target.y * 8 + 4);
    assert_eq!(sound.z, target.z * 8 + 4);
    assert!((sound.pitch - 0.8).abs() < 1e-6);
    clear(&observer);
    state.tick(Instant::now());
    assert_eq!(block_ids(&observer), [ids::BLOCK_UPDATE]);
}

// ---------------------------------------------------------------------------------------------
// Menus opened by block use (containers, crafting tables) and off-hand swings
// ---------------------------------------------------------------------------------------------

/// The menu and block-interaction packets sent so far (other traffic filtered out).
fn menu_ids(recorder: &Recorder) -> Vec<i32> {
    let interesting = [
        ids::BLOCK_UPDATE,
        ids::BLOCK_EVENT,
        ids::BLOCK_CHANGED_ACK,
        ids::SOUND,
        ids::SWING_ANIMATION,
        ids::OPEN_SCREEN,
        ids::CONTAINER_CLOSE,
        ids::CONTAINER_SET_CONTENT,
        ids::CONTAINER_SET_SLOT,
        ids::SET_CURSOR_ITEM,
        ids::SET_PLAYER_INVENTORY,
    ];
    packets(recorder)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| interesting.contains(id))
        .collect()
}

/// Replaces the block at `pos` (with its block entity) and forgets the packets it caused.
fn put_block(setup: &mut Setup, pos: BlockPos, name: &str) {
    let state = plank_data::blocks::default_state(name).unwrap();
    assert!(
        setup
            .state
            .level_blocks()
            .set_block_default(pos, state, UpdateFlags::ALL)
    );
    setup.state.tick(Instant::now());
    pump(&mut setup.state, &setup.storage, &setup.channel);
    clear(&setup.recorder);
}

fn east(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x + 1, pos.y, pos.z)
}

fn open_menu(state: &ServerState) -> Option<&plank_game::menu::Menu> {
    state.players[&1].inventory().menus.open_menu()
}

/// A click with no predicted changes (the server applies it and corrects the client).
fn click(state: &mut ServerState, slot: i16, button: i8) {
    let menu = state.players[&1].inventory().menus.container_menu();
    let packet = play::ContainerClick {
        container_id: VarInt(menu.container_id()),
        state_id: VarInt(menu.core.state_id()),
        slot,
        button,
        input: plank_protocol::packets::play::inventory::ClickType::Pickup,
        changed_slots: Vec::new(),
        carried: plank_protocol::types::HashedStack::EMPTY,
    };
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::ContainerClick(packet),
        },
        Instant::now(),
    );
}

fn stack(name: &str, count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

/// Opens the crafting table at `table` and puts one of the two held logs into the first grid
/// cell with clicks (menu slot 37 is the first hotbar slot).
fn log_in_table_grid(setup: &mut Setup, table: BlockPos) {
    use_on(&mut setup.state, table, 1, [0.5, 1.0, 0.5], 1);
    assert!(open_menu(&setup.state).is_some());
    click(&mut setup.state, 37, 0);
    click(&mut setup.state, 1, 1);
    click(&mut setup.state, 37, 0);
    let menu = open_menu(&setup.state).unwrap();
    assert!(menu.core.carried.is_empty());
    assert_eq!(menu.local[0].stack(), Some(&stack("minecraft:oak_log", 1)));
}

#[test]
fn right_clicking_a_chest_opens_it_in_paper_order() {
    let mut setup = setup("stone");
    let chest = setup.target;
    put_block(&mut setup, chest, "minecraft:chest");
    let observer = join(
        &mut setup.state,
        &setup.storage,
        &setup.channel,
        2,
        "Observer",
    );
    for _ in 0..3 {
        setup.state.tick(Instant::now());
        pump(&mut setup.state, &setup.storage, &setup.channel);
    }
    clear(&setup.recorder);
    clear(&observer);
    place_on_top(&mut setup.state, chest, 1);
    // The block's use wins over the held stone: nothing is placed.
    assert_eq!(state_name(&mut setup.state, up(chest)), "minecraft:air");
    // Spike S4: the open sound, the screen, the content and Paper's off-hand slot, then the
    // handler's two resyncs; the client swung on its own.
    assert_eq!(
        menu_ids(&setup.recorder),
        [
            ids::SOUND,
            ids::OPEN_SCREEN,
            ids::CONTAINER_SET_CONTENT,
            ids::CONTAINER_SET_SLOT,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let screen = &sent::<play::OpenScreen>(&setup.recorder)[0];
    assert_eq!(screen.container_id, VarInt(1));
    assert_eq!(
        screen.title,
        plank_types::TextComponent::translatable("container.chest", Vec::new())
    );
    assert_eq!(open_menu(&setup.state).unwrap().container_id(), 1);
    // The others hear the chest, then see the two swings; the lid moves with the broadcast.
    assert_eq!(
        menu_ids(&observer),
        [ids::SOUND, ids::SWING_ANIMATION, ids::SWING_ANIMATION]
    );
    clear(&setup.recorder);
    clear(&observer);
    setup.state.tick(Instant::now());
    let lid_and_ack: Vec<i32> = menu_ids(&setup.recorder)
        .into_iter()
        .filter(|id| [ids::BLOCK_EVENT, ids::BLOCK_CHANGED_ACK].contains(id))
        .collect();
    assert_eq!(lid_and_ack, [ids::BLOCK_EVENT, ids::BLOCK_CHANGED_ACK]);
    assert!(menu_ids(&observer).contains(&ids::BLOCK_EVENT));
}

#[test]
fn sneaking_with_an_item_places_instead_of_opening() {
    let mut setup = setup("stone");
    let chest = setup.target;
    put_block(&mut setup, chest, "minecraft:chest");
    setup.state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerInput(play::PlayerInput {
                flags: play::input_flags::SHIFT,
            }),
        },
        Instant::now(),
    );
    setup.state.tick(Instant::now());
    clear(&setup.recorder);
    // The north face, towards the player: the stone goes in front of the chest.
    use_on(&mut setup.state, chest, 2, [0.5, 0.5, 0.0], 1);
    let front = BlockPos::new(chest.x, chest.y, chest.z - 1);
    assert_eq!(state_name(&mut setup.state, front), "minecraft:stone");
    assert!(open_menu(&setup.state).is_none());
    assert!(!menu_ids(&setup.recorder).contains(&ids::OPEN_SCREEN));
    // With empty hands, sneaking does not stop the chest from opening.
    assert!(
        setup
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(ItemStack::default())
    );
    place_on_top(&mut setup.state, chest, 2);
    assert!(open_menu(&setup.state).is_some());
}

#[test]
fn right_clicking_a_crafting_table_opens_it_and_crafts() {
    let mut setup = setup("oak_log");
    let table = setup.target;
    put_block(&mut setup, table, "minecraft:crafting_table");
    use_on(&mut setup.state, table, 1, [0.5, 1.0, 0.5], 1);
    assert_eq!(state_name(&mut setup.state, up(table)), "minecraft:air");
    // No sound for a crafting table: the screen, the content and the off-hand slot.
    assert_eq!(
        menu_ids(&setup.recorder),
        [
            ids::OPEN_SCREEN,
            ids::CONTAINER_SET_CONTENT,
            ids::CONTAINER_SET_SLOT,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let screen = &sent::<play::OpenScreen>(&setup.recorder)[0];
    assert_eq!(
        Some(screen.menu_type.0),
        plank_game::menu::crafting::crafting_menu_type()
    );
    assert_eq!(
        screen.title,
        plank_types::TextComponent::translatable("container.crafting", Vec::new())
    );
    // A log in the grid, then the result taken.
    click(&mut setup.state, 37, 0);
    click(&mut setup.state, 1, 1);
    click(&mut setup.state, 37, 0);
    click(&mut setup.state, 0, 0);
    let menu = open_menu(&setup.state).unwrap();
    assert_eq!(menu.core.carried, stack("minecraft:oak_planks", 4));
    assert!(menu.local[0].stack().is_none(), "the log was used");
}

#[test]
fn a_click_in_a_crafting_table_that_is_gone_is_refused() {
    let mut setup = setup("oak_log");
    let table = setup.target;
    put_block(&mut setup, table, "minecraft:crafting_table");
    log_in_table_grid(&mut setup, table);
    let air = plank_data::blocks::default_state("minecraft:air").unwrap();
    assert!(
        setup
            .state
            .level_blocks()
            .set_block_default(table, air, UpdateFlags::ALL)
    );
    clear(&setup.recorder);
    // `stillValid` fails: the click is not processed at all (Paper), nothing is sent.
    click(&mut setup.state, 0, 0);
    let menu = open_menu(&setup.state).unwrap();
    assert!(menu.core.carried.is_empty());
    assert_eq!(menu.local[0].stack(), Some(&stack("minecraft:oak_log", 1)));
    assert!(menu_ids(&setup.recorder).is_empty());
    // The tick closes the menu and gives the log back.
    setup.state.tick(Instant::now());
    assert!(menu_ids(&setup.recorder).contains(&ids::CONTAINER_CLOSE));
    assert!(open_menu(&setup.state).is_none());
    assert_eq!(
        setup.state.players[&1].main_hand_stack(),
        stack("minecraft:oak_log", 2)
    );
}

#[test]
fn opening_a_chest_over_a_crafting_table_returns_the_grid_after_the_chest_sound() {
    let mut setup = setup("oak_log");
    let table = setup.target;
    let chest = east(table);
    put_block(&mut setup, table, "minecraft:crafting_table");
    put_block(&mut setup, chest, "minecraft:chest");
    log_in_table_grid(&mut setup, table);
    clear(&setup.recorder);
    use_on(&mut setup.state, chest, 1, [0.5, 1.0, 0.5], 2);
    // Paper: the chest's `startOpen` (its sound), the table's `removed` (the grid goes back
    // with `set_player_inventory`), then the new screen; never `container_close`.
    let order = menu_ids(&setup.recorder);
    assert!(!order.contains(&ids::CONTAINER_CLOSE), "{order:?}");
    let sound = order.iter().position(|&i| i == ids::SOUND).unwrap();
    let returned = order
        .iter()
        .position(|&i| i == ids::SET_PLAYER_INVENTORY)
        .unwrap();
    let screen = order.iter().position(|&i| i == ids::OPEN_SCREEN).unwrap();
    assert!(sound < returned && returned < screen, "{order:?}");
    assert_eq!(open_menu(&setup.state).unwrap().container_id(), 2);
    assert_eq!(
        setup.state.players[&1].main_hand_stack(),
        stack("minecraft:oak_log", 2)
    );
}

#[test]
fn place_recipe_in_a_crafting_table_sends_the_result_then_the_grid_next_tick() {
    let mut setup = setup("oak_planks");
    hold(&mut setup.state, 1, "oak_planks", 4);
    let table = setup.target;
    put_block(&mut setup, table, "minecraft:crafting_table");
    use_on(&mut setup.state, table, 1, [0.5, 1.0, 0.5], 1);
    let manager = plank_game::recipe::manager();
    let stick = manager.by_id("minecraft:stick").unwrap();
    let display = manager.displays_of(stick)[0].id;
    crate::game::recipes::award(setup.state.players.get_mut(&1).unwrap(), &[stick], true);
    setup.state.tick(Instant::now());
    clear(&setup.recorder);
    let window = open_menu(&setup.state).unwrap().container_id();
    setup.state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlaceRecipe(play::PlaceRecipe {
                container_id: VarInt(window),
                recipe: VarInt(i32::try_from(display).unwrap()),
                use_max_items: false,
            }),
        },
        Instant::now(),
    );
    // Spike S7: the result slot at once (`slotChangedCraftingGrid`) ...
    let slots = sent::<play::ContainerSetSlot>(&setup.recorder);
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_eq!((slots[0].container_id.0, slots[0].slot), (window, 0));
    clear(&setup.recorder);
    // ... the grid and the inventory slot with the next broadcast, like vanilla's tick.
    setup.state.tick(Instant::now());
    let slots: Vec<i16> = sent::<play::ContainerSetSlot>(&setup.recorder)
        .iter()
        .filter(|s| s.container_id.0 == window)
        .map(|s| s.slot)
        .collect();
    assert_eq!(slots, [2, 5, 37]);
}

#[test]
fn off_hand_placement_swings_the_off_hand_for_viewers() {
    let Setup {
        mut state,
        storage,
        channel,
        target,
        ..
    } = setup("stone");
    let observer = join(&mut state, &storage, &channel, 2, "Observer");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(40, stack("minecraft:stone", 2));
    clear(&observer);
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItemOn(UseItemOn {
                hand: InteractionHand::OffHand,
                hit: BlockHitResult {
                    pos: target,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(1),
            }),
        },
        Instant::now(),
    );
    assert_eq!(state_name(&mut state, up(target)), "minecraft:stone");
    let swings = sent::<play::SwingAnimation>(&observer);
    assert_eq!(swings.len(), 2);
    for swing in swings {
        assert_eq!(
            swing.hand,
            VarInt(plank_protocol::packets::play::entity::hand::OFF_HAND)
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Menu blocks outside M7: the click is consumed, nothing opens
// ---------------------------------------------------------------------------------------------

/// A second player watching the first, with the setup's recordings cleared.
fn observe(setup: &mut Setup) -> Recorder {
    let observer = join(
        &mut setup.state,
        &setup.storage,
        &setup.channel,
        2,
        "Observer",
    );
    for _ in 0..3 {
        setup.state.tick(Instant::now());
        pump(&mut setup.state, &setup.storage, &setup.channel);
    }
    clear(&setup.recorder);
    clear(&observer);
    observer
}

fn sneak(state: &mut ServerState) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerInput(play::PlayerInput {
                flags: play::input_flags::SHIFT,
            }),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
}

#[test]
fn workstation_blocks_open_their_menu_and_the_held_block_is_not_placed() {
    use plank_game::award::stat;
    use plank_game::stat::StatKey;

    let cases: [(&str, Option<&str>); 8] = [
        (
            "minecraft:stonecutter",
            Some(stat::INTERACT_WITH_STONECUTTER),
        ),
        ("minecraft:anvil", Some(stat::INTERACT_WITH_ANVIL)),
        ("minecraft:grindstone", Some(stat::INTERACT_WITH_GRINDSTONE)),
        ("minecraft:loom", Some(stat::INTERACT_WITH_LOOM)),
        (
            "minecraft:smithing_table",
            Some(stat::INTERACT_WITH_SMITHING_TABLE),
        ),
        (
            "minecraft:cartography_table",
            Some(stat::INTERACT_WITH_CARTOGRAPHY_TABLE),
        ),
        ("minecraft:enchanting_table", None),
        ("minecraft:beacon", Some(stat::INTERACT_WITH_BEACON)),
    ];
    for (block, expected) in cases {
        let mut setup = setup("stone");
        let target = setup.target;
        // The target floats: an anvil would fall (M10 D17), so it gets a floor.
        let below = BlockPos::new(target.x, target.y - 1, target.z);
        put_block(&mut setup, below, "minecraft:stone");
        put_block(&mut setup, target, block);
        place_on_top(&mut setup.state, target, 1);
        // Vanilla's `SUCCESS`: the held stone is not placed and the menu opens.
        assert_eq!(
            state_name(&mut setup.state, up(target)),
            "minecraft:air",
            "{block}"
        );
        assert!(open_menu(&setup.state).is_some(), "{block}");
        // The `interact_with_*` statistic of the block's use (the enchanting table has none).
        if let Some(expected) = expected {
            assert_eq!(
                setup.state.players[&1]
                    .stats()
                    .get(&StatKey::custom(expected)),
                1,
                "{block}: its interact statistic"
            );
        }
    }
}

#[test]
fn sneaking_with_a_block_places_it_against_a_furnace() {
    let mut setup = setup("stone");
    let furnace = setup.target;
    put_block(&mut setup, furnace, "minecraft:furnace");
    sneak(&mut setup.state);
    clear(&setup.recorder);
    use_on(&mut setup.state, furnace, 2, [0.5, 0.5, 0.0], 1);
    let front = BlockPos::new(furnace.x, furnace.y, furnace.z - 1);
    assert_eq!(state_name(&mut setup.state, front), "minecraft:stone");
    setup.state.flush_awards();
    // `ItemStack.useOn`: the placed block counts the item's use.
    assert_eq!(
        setup.state.players[&1]
            .stats()
            .get(&plank_game::stat::StatKey::new(
                plank_game::stat::StatKind::Used,
                "minecraft:stone"
            )),
        1
    );
}

#[test]
fn lecterns_consume_held_blocks_and_open_the_book_menu() {
    let mut setup = setup("stone");
    let lectern = setup.target;
    put_block(&mut setup, lectern, "minecraft:lectern");
    let observer = observe(&mut setup);
    // Without a book: the held block asks for the empty-hand use, which consumes the click
    // (`CONSUME`: no swing at all).
    place_on_top(&mut setup.state, lectern, 1);
    assert_eq!(state_name(&mut setup.state, up(lectern)), "minecraft:air");
    assert!(menu_ids(&observer).is_empty());
    // With `has_book`: `SUCCESS`, the book's menu (M9b D35); a lectern whose block entity has
    // no book closes it at the next tick (`stillValid`).
    let with_book = plank_game::blocks::families::state::with_bool(
        plank_data::blocks::default_state("minecraft:lectern").unwrap(),
        "has_book",
        true,
    );
    assert!(
        setup
            .state
            .level_blocks()
            .set_block_default(lectern, with_book, UpdateFlags::ALL)
    );
    setup.state.tick(Instant::now());
    clear(&observer);
    place_on_top(&mut setup.state, lectern, 2);
    assert_eq!(state_name(&mut setup.state, up(lectern)), "minecraft:air");
    assert!(open_menu(&setup.state).is_some());
    // The book's menu counts the lectern interaction once; the book-less click counted none.
    assert_eq!(
        setup.state.players[&1]
            .stats()
            .get(&plank_game::stat::StatKey::custom(
                plank_game::award::stat::INTERACT_WITH_LECTERN
            )),
        1
    );
    assert_eq!(
        menu_ids(&observer),
        [ids::SWING_ANIMATION, ids::SWING_ANIMATION]
    );
    clear(&setup.recorder);
    setup.state.tick(Instant::now());
    assert!(open_menu(&setup.state).is_none());
    assert!(menu_ids(&setup.recorder).contains(&ids::CONTAINER_CLOSE));
}

/// A powered shelf swaps with the player's real hotbar (M9b D35): the lone shelf's slots
/// with hotbar slots 6–8; the inventory follows, the held stack stays.
#[test]
fn a_powered_shelf_swaps_with_the_hotbar() {
    let mut setup = setup("stone");
    let shelf = setup.target;
    let south = BlockPos::new(shelf.x, shelf.y, shelf.z + 1);
    put_block(&mut setup, south, "minecraft:redstone_block");
    let powered = plank_data::blocks::block("minecraft:oak_shelf")
        .unwrap()
        .state_with(&[("facing", "north"), ("powered", "true")])
        .unwrap();
    assert!(
        setup
            .state
            .level_blocks()
            .set_block_default(shelf, powered, UpdateFlags::ALL)
    );
    setup
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(6, stack("minecraft:apple", 3));
    setup.state.tick(Instant::now());
    clear(&setup.recorder);
    // The middle of the north face (the shelf's front).
    use_on(&mut setup.state, shelf, 2, [0.5, 0.5, 0.0], 1);
    let items = &setup.state.players[&1].inventory().items;
    assert_eq!(items.stack(6), Some(ItemStack::EMPTY));
    assert_eq!(items.stack(0), Some(stack("minecraft:stone", 2)));
    let world = setup.state.level_blocks();
    let shelf_items = plank_game::blocks::shelf::slots(&world, shelf).unwrap();
    assert_eq!(shelf_items[0].stack(), Some(&stack("minecraft:apple", 3)));
}

fn writable_book(pages: usize) -> ItemStack {
    use plank_items::components::book::{Filterable, WritableBookContent};
    use plank_items::components::{ComponentType, ComponentValue};
    let mut book = stack("minecraft:writable_book", 1);
    book.set(
        ComponentType::WRITABLE_BOOK_CONTENT,
        ComponentValue::WritableBook(Arc::new(WritableBookContent {
            pages: vec![Filterable::pass_through("page".to_owned()); pages],
        })),
    );
    book
}

fn button(setup: &mut Setup, container_id: i32, button_id: i32) {
    super::super::super::containers::button_click(&mut setup.state, 1, container_id, button_id);
}

fn set_data(recorder: &Recorder) -> Vec<(i16, i16)> {
    sent::<play::ContainerSetData>(recorder)
        .into_iter()
        .map(|packet| (packet.id, packet.value))
        .collect()
}

fn lectern_powered(setup: &mut Setup, pos: BlockPos) -> bool {
    let state = setup.state.level_blocks().state(pos);
    plank_game::blocks::families::state::get_bool(state, "powered")
}

/// D35: a book goes on the lectern by use, the next use opens the `lectern` menu (its book
/// and the page data slot); the page buttons (previous, next, jump) change the page (the page
/// turn's level event, then `container_set_data`; the 2-tick pulse), clamped to the book; a
/// spectator's or a stale window's click is ignored; the take button gives the book back and
/// the menu closes at the next tick.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one lectern menu through its buttons"
)]
fn lectern_buttons() {
    let mut setup = setup("stone");
    let lectern = setup.target;
    put_block(&mut setup, lectern, "minecraft:lectern");
    assert!(
        setup
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(writable_book(3))
    );
    place_on_top(&mut setup.state, lectern, 1);
    let lectern_state = setup.state.level_blocks().state(lectern);
    assert!(plank_game::blocks::families::state::get_bool(
        lectern_state,
        "has_book"
    ));
    assert!(open_menu(&setup.state).is_none());
    setup.state.tick(Instant::now());
    pump(&mut setup.state, &setup.storage, &setup.channel);
    clear(&setup.recorder);

    // The book's menu: the screen, its one slot and the page.
    place_on_top(&mut setup.state, lectern, 2);
    let ids_sent = menu_ids(&setup.recorder);
    let screen_at = ids_sent
        .iter()
        .position(|id| *id == ids::OPEN_SCREEN)
        .unwrap();
    assert_eq!(ids_sent[screen_at + 1], ids::CONTAINER_SET_CONTENT);
    let screen = &sent::<play::OpenScreen>(&setup.recorder)[0];
    let lectern_menu = plank_data::registry::static_registry("minecraft:menu")
        .and_then(|registry| registry.id_of("minecraft:lectern"))
        .unwrap();
    assert_eq!(
        screen.menu_type,
        VarInt(i32::try_from(lectern_menu).unwrap())
    );
    assert_eq!(
        screen.title,
        plank_types::TextComponent::translatable("container.lectern", Vec::new())
    );
    // The content (one slot: the book) is not decoded here (it needs the component reader).
    let menu = open_menu(&setup.state).unwrap();
    assert_eq!(menu.core.slots.len(), 1);
    assert_eq!(set_data(&setup.recorder), [(0, 0)]);
    let id = menu.container_id();
    assert_eq!(screen.container_id, VarInt(id));
    clear(&setup.recorder);

    // Next page: the page turn (1043), then the data slot; the lectern pulses for 2 ticks.
    button(&mut setup, id, 2);
    let order: Vec<i32> = packets(&setup.recorder)
        .into_iter()
        .map(|(packet, _)| packet)
        .filter(|packet| [ids::LEVEL_EVENT, ids::CONTAINER_SET_DATA].contains(packet))
        .collect();
    assert_eq!(order, [ids::LEVEL_EVENT, ids::CONTAINER_SET_DATA]);
    assert_eq!(sent::<play::LevelEvent>(&setup.recorder)[0].event, 1043);
    assert_eq!(set_data(&setup.recorder), [(0, 1)]);
    assert!(lectern_powered(&mut setup, lectern));
    setup.state.tick(Instant::now());
    setup.state.tick(Instant::now());
    assert!(!lectern_powered(&mut setup, lectern));
    clear(&setup.recorder);
    // Jump to page 2 (the last), then next and a jump beyond: clamped, nothing changes.
    button(&mut setup, id, 102);
    assert_eq!(set_data(&setup.recorder), [(0, 2)]);
    clear(&setup.recorder);
    button(&mut setup, id, 2);
    button(&mut setup, id, 109);
    assert!(set_data(&setup.recorder).is_empty());
    // Previous; an unknown button and a stale window do nothing.
    button(&mut setup, id, 1);
    assert_eq!(set_data(&setup.recorder), [(0, 1)]);
    clear(&setup.recorder);
    button(&mut setup, id, 4);
    button(&mut setup, id + 1, 1);
    assert!(set_data(&setup.recorder).is_empty());
    // A spectator's click is ignored.
    setup
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Spectator);
    button(&mut setup, id, 100);
    assert!(set_data(&setup.recorder).is_empty());
    setup
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);

    // Take: the book goes to the inventory, the lectern has none, the menu closes next tick.
    button(&mut setup, id, 3);
    let lectern_state = setup.state.level_blocks().state(lectern);
    assert!(!plank_game::blocks::families::state::get_bool(
        lectern_state,
        "has_book"
    ));
    let books = (0..36)
        .filter(|&slot| {
            setup.state.players[&1]
                .inventory()
                .items
                .stack(slot)
                .is_some_and(|stack| stack.item().name() == "minecraft:writable_book")
        })
        .count();
    assert_eq!(books, 2, "the held book and the one taken");
    clear(&setup.recorder);
    setup.state.tick(Instant::now());
    assert!(open_menu(&setup.state).is_none());
    assert!(menu_ids(&setup.recorder).contains(&ids::CONTAINER_CLOSE));
}

#[test]
fn menu_outside_m7_follows_the_probe_classes_and_game_master_rights() {
    use plank_game::interaction::place_context::Placer;
    use plank_game::interaction::use_on::{InteractionResult, SwingSource};
    use plank_game::world::memory::MemoryWorld;
    use plank_types::Vec3;

    use super::{MENU_CLASSES_OUTSIDE_M7, menu_outside_m7};
    plank_mojang::testing::install_registries().expect("official server jar");

    // Every listed class is a probe class (none is left: every menu block has its menu).
    for class in MENU_CLASSES_OUTSIDE_M7 {
        assert!(
            (0..plank_data::blocks::BLOCKS.len())
                .any(|i| plank_data::physics::block(i).is_some_and(|b| b.class == *class)),
            "{class}"
        );
    }
    let placer = |mode, op_level| Placer {
        entity_id: 1,
        uuid: 1,
        mode,
        yaw: 0.0,
        pitch: 0.0,
        eyes: Vec3::new(0.5, 1.62, 0.5),
        feet: Vec3::new(0.5, 0.0, 0.5),
        secondary_use: false,
        op_level,
    };
    let success = Some(InteractionResult::Success(SwingSource::Client));
    let state = |name: &str| plank_data::blocks::default_state(name).unwrap();
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 0, 0);
    let survival = placer(GameMode::Survival, 0);
    // Every menu block has its menu now: the workstations open before this check.
    for name in [
        "minecraft:grindstone",
        "minecraft:cartography_table",
        "minecraft:loom",
        "minecraft:damaged_anvil",
        "minecraft:enchanting_table",
        "minecraft:beacon",
    ] {
        assert_eq!(
            menu_outside_m7(&world, &survival, pos, state(name)),
            None,
            "{name}"
        );
    }
    // Crafters (M9 R8), furnaces and brewing stands (M9b D30) have their menus: the
    // containers open them; lecterns are decided before (M9b D35).
    for name in [
        "minecraft:lectern",
        "minecraft:stone",
        "minecraft:bell",
        "minecraft:chiseled_bookshelf",
        "minecraft:crafter",
        "minecraft:furnace",
        "minecraft:blast_furnace",
        "minecraft:smoker",
        "minecraft:brewing_stand",
    ] {
        assert_eq!(
            menu_outside_m7(&world, &survival, pos, state(name)),
            None,
            "{name}"
        );
    }
    // Game-master screens: only for a creative op (level 2) with the block entity there.
    // Command blocks leave this list: their screen data goes through BlockMenu::CommandBlock.
    let structure_block = state("minecraft:structure_block");
    let game_master = placer(GameMode::Creative, 2);
    assert_eq!(
        menu_outside_m7(&world, &game_master, pos, structure_block),
        None
    );
    assert!(world.set_block_default(pos, structure_block, UpdateFlags::ALL));
    assert_eq!(
        menu_outside_m7(&world, &game_master, pos, structure_block),
        success
    );
    assert_eq!(
        menu_outside_m7(&world, &placer(GameMode::Creative, 1), pos, structure_block),
        None
    );
    assert_eq!(
        menu_outside_m7(&world, &placer(GameMode::Survival, 4), pos, structure_block),
        None
    );
    let command_block = state("minecraft:command_block");
    assert!(world.set_block_default(pos, command_block, UpdateFlags::ALL));
    assert_eq!(
        menu_outside_m7(&world, &game_master, pos, command_block),
        None,
        "command blocks open through their own menu"
    );
}

/// M10 D17, D8 (S1): sand placed against the side of a floating block falls at its tick; the
/// falling block's spawn bundle reaches the placer before the hole's `block_update`, as in
/// Paper, also when its chunk held no entity yet while another chunk did (the store has no
/// level for that chunk until the application pushes one).
#[test]
fn placed_sand_beside_a_floating_block_pairs_before_the_hole() {
    let mut setup = setup("sand");
    // An entity in another chunk: the application pushes chunk levels from now on.
    let far = plank_types::Vec3::new(-20.5, -60.0, -20.5);
    setup
        .state
        .summon_entity(
            "minecraft:experience_orb",
            far,
            Some(&plank_nbt::Compound::new().with("Value", 1_i32)),
        )
        .unwrap();
    let floating = up(setup.target);
    put_block(&mut setup, floating, "minecraft:stone");
    let Setup {
        mut state,
        recorder,
        ..
    } = setup;
    let sand_at = east(floating);
    use_on(&mut state, floating, 5, [1.0, 0.5, 0.5], 1);
    assert_eq!(state_name(&mut state, sand_at), "minecraft:sand");
    clear(&recorder);
    let mut seen = Vec::new();
    for _ in 0..10 {
        state.tick(Instant::now());
        seen.extend(packets(&recorder));
        clear(&recorder);
    }
    let add = seen
        .iter()
        .position(|(id, _)| *id == ids::ADD_ENTITY)
        .expect("the falling block's add_entity");
    let hole = seen
        .iter()
        .position(|(id, body)| {
            *id == ids::BLOCK_UPDATE && {
                let update = plank_protocol::decode_exact::<BlockUpdate>(body).unwrap();
                update.pos == sand_at && update.state.0 == 0
            }
        })
        .expect("the hole's block_update");
    let kinds: Vec<i32> = seen.iter().map(|(id, _)| *id).collect();
    assert!(add < hole, "{kinds:?}");
}

/// M10 TN: flint and steel on TNT primes it in the handler: the primed TNT's spawn bundle and
/// `entity.tnt.primed` reach the clicker before the two resync `block_update`s (Paper sends
/// them as they happen), and the TNT block's removal follows with the next broadcast.
#[test]
fn flint_and_steel_on_tnt_sends_the_spawn_and_sound_before_the_resyncs() {
    let mut setup = setup("flint_and_steel");
    let tnt = setup.target;
    put_block(&mut setup, tnt, "minecraft:tnt");
    let Setup {
        mut state,
        recorder,
        ..
    } = setup;
    place_on_top(&mut state, tnt, 1);
    assert_eq!(state_name(&mut state, tnt), "minecraft:air");
    // `TntBlock.useItemOn` counts the igniter's use once the TNT primed.
    state.flush_awards();
    assert_eq!(
        stat(
            &state,
            plank_game::stat::StatKind::Used,
            "minecraft:flint_and_steel"
        ),
        1
    );
    let kinds: Vec<i32> = packets(&recorder).iter().map(|(id, _)| *id).collect();
    let add = kinds.iter().position(|id| *id == ids::ADD_ENTITY);
    let sound = kinds.iter().position(|id| *id == ids::SOUND);
    let updates: Vec<usize> = kinds
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == ids::BLOCK_UPDATE)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(updates.len(), 2, "{kinds:?}");
    assert!(add.is_some() && sound.is_some(), "{kinds:?}");
    assert!(add < sound && sound < Some(updates[0]), "{kinds:?}");
    clear(&recorder);
    state.tick(Instant::now());
    let removal = sent::<BlockUpdate>(&recorder);
    assert!(
        removal.iter().any(|u| u.pos == tnt && u.state.0 == 0),
        "{removal:?}"
    );
}

/// Replaces the block at `pos` with `name`'s state carrying `properties`, then ticks.
fn put_state(setup: &mut Setup, pos: BlockPos, name: &str, properties: &[(&str, &str)]) {
    let state = plank_data::blocks::block(name)
        .unwrap()
        .state_with(properties)
        .unwrap();
    // The same state written again is no change; the level below is replaced either way.
    let _ = setup
        .state
        .level_blocks()
        .set_block_default(pos, state, UpdateFlags::ALL);
    setup.state.tick(Instant::now());
    pump(&mut setup.state, &setup.storage, &setup.channel);
    clear(&setup.recorder);
}

/// `ComposterBlock.useItemOn` counts the item's use below level 7 (also for a creative
/// player and when the layer roll adds nothing), and level 7 takes the click without a use
/// or a consumed item.
#[test]
fn composter_feeding_counts_the_item_use() {
    let mut setup = setup("wheat_seeds");
    let pos = setup.target;
    put_state(&mut setup, pos, "minecraft:composter", &[("level", "0")]);
    place_on_top(&mut setup.state, pos, 1);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:wheat_seeds"
        ),
        1,
        "level 0, creative"
    );
    setup
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    hold(&mut setup.state, 1, "wheat_seeds", 10);
    // From level 1 a low item may add no layer: the use counts anyway.
    put_state(&mut setup, pos, "minecraft:composter", &[("level", "1")]);
    place_on_top(&mut setup.state, pos, 2);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:wheat_seeds"
        ),
        2,
        "level 1"
    );
    assert_eq!(setup.state.players[&1].main_hand_stack().count(), 9);
    // Level 7: success, but no use and nothing consumed.
    put_state(&mut setup, pos, "minecraft:composter", &[("level", "7")]);
    place_on_top(&mut setup.state, pos, 3);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:wheat_seeds"
        ),
        2,
        "level 7"
    );
    assert_eq!(setup.state.players[&1].main_hand_stack().count(), 9);
}

/// `BeehiveBlock.useItemOn` counts the held item's use when a full hive is harvested with a
/// bottle or shears; a hive below level 5 is not its click.
#[test]
fn harvesting_a_beehive_counts_the_item_use() {
    let mut setup = setup("glass_bottle");
    let pos = setup.target;
    put_state(
        &mut setup,
        pos,
        "minecraft:beehive",
        &[("honey_level", "5")],
    );
    place_on_top(&mut setup.state, pos, 1);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:glass_bottle"
        ),
        1,
        "a bottled hive"
    );
    hold(&mut setup.state, 1, "minecraft:shears", 1);
    put_state(
        &mut setup,
        pos,
        "minecraft:beehive",
        &[("honey_level", "5")],
    );
    place_on_top(&mut setup.state, pos, 2);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:shears"
        ),
        1,
        "a sheared hive"
    );
    put_state(
        &mut setup,
        pos,
        "minecraft:beehive",
        &[("honey_level", "4")],
    );
    place_on_top(&mut setup.state, pos, 3);
    setup.state.flush_awards();
    assert_eq!(
        stat(
            &setup.state,
            plank_game::stat::StatKind::Used,
            "minecraft:shears"
        ),
        1,
        "a hive that is not full"
    );
}

/// ADR 0022: `player.interact` and `block.place` through the game loop, with Paper's
/// client-visible answer to a cancel.
mod hooks {
    use plank_game::hooks::recording::{Answer, Call, RecordingHooks};
    use plank_game::hooks::{HookId, Interact, InteractAction, ItemRef};
    use plank_protocol::packets::play::UseItem;

    use super::super::super::super::tests::install_hooks;
    use super::*;

    fn hooked(item: &str) -> (Setup, Arc<RecordingHooks>) {
        let mut setup = setup(item);
        let hooks = Arc::new(RecordingHooks::new());
        install_hooks(&mut setup.state, hooks.clone());
        (setup, hooks)
    }

    fn all_ids(recorder: &Recorder) -> Vec<i32> {
        packets(recorder).into_iter().map(|(id, _)| id).collect()
    }

    /// Paper's cancelled `BlockPlaceEvent`: the captured block is reverted, the stack kept,
    /// the held slot resent, and the handler's block updates show the old blocks.
    #[test]
    fn cancelled_placement_is_reverted_and_resynced() {
        let (
            Setup {
                mut state,
                recorder,
                target,
                ..
            },
            hooks,
        ) = hooked("stone");
        state
            .players
            .get_mut(&1)
            .unwrap()
            .change_game_mode(GameMode::Survival);
        hooks.answer(HookId::BlockPlace, Answer::Cancel);
        place_on_top(&mut state, target, 1);
        assert_eq!(state_name(&mut state, up(target)), "minecraft:air");
        assert_eq!(state.players[&1].main_hand_stack().count(), 2);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let calls = hooks.calls_of(HookId::BlockPlace);
        let [Call::BlockPlace(_, event)] = calls.as_slice() else {
            panic!("one block.place call: {calls:?}");
        };
        assert_eq!(event.placed, [(up(target), stone)]);
        assert_eq!(event.against, target);
        assert!(all_ids(&recorder).contains(&ids::CONTAINER_SET_SLOT));
        assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
        let updates = sent::<BlockUpdate>(&recorder);
        assert_eq!((updates[1].pos, updates[1].state), (up(target), VarInt(0)));
        assert!(hooks.observed().is_empty());
    }

    /// Paper's cancelled `PlayerInteractEvent` on a block: no use at all, the whole inventory
    /// resent (`updateInventory`), then the handler's two block updates.
    #[test]
    fn cancelled_block_use_runs_nothing() {
        let (
            Setup {
                mut state,
                recorder,
                target,
                ..
            },
            hooks,
        ) = hooked("stone");
        hooks.answer(HookId::Interact, Answer::Cancel);
        place_on_top(&mut state, target, 1);
        assert_eq!(state_name(&mut state, up(target)), "minecraft:air");
        let uuid = state.players[&1].uuid().as_u128();
        let entity_id = state.players[&1].entity_id();
        assert_eq!(
            hooks.calls_of(HookId::Interact),
            [Call::Interact(
                plank_game::hooks::Scope::level("minecraft:overworld"),
                Interact {
                    player: plank_game::hooks::PlayerRef { entity_id, uuid },
                    action: InteractAction::RightClickBlock {
                        pos: target,
                        face: 1
                    },
                    main_hand: true,
                    item: Some(ItemRef {
                        item: "minecraft:stone",
                        count: 2
                    }),
                }
            )]
        );
        assert!(hooks.calls_of(HookId::BlockPlace).is_empty());
        assert!(all_ids(&recorder).contains(&ids::CONTAINER_SET_CONTENT));
        assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
    }

    /// `RIGHT_CLICK_AIR`: a cancelled snowball throw spawns nothing and keeps the stack.
    #[test]
    fn cancelled_use_in_the_air_throws_nothing() {
        let (
            Setup {
                mut state,
                recorder,
                ..
            },
            hooks,
        ) = hooked("snowball");
        state
            .players
            .get_mut(&1)
            .unwrap()
            .change_game_mode(GameMode::Survival);
        let throw = |state: &mut ServerState, sequence: i32| {
            state.handle(
                Inbound::Packet {
                    connection: 1,
                    packet: play::Serverbound::UseItem(UseItem {
                        hand: InteractionHand::MainHand,
                        sequence: VarInt(sequence),
                        yaw: 0.0,
                        pitch: 0.0,
                    }),
                },
                Instant::now(),
            );
        };
        let entities = |state: &ServerState| state.block_changes.context.entities.iter().count();
        hooks.answer(HookId::Interact, Answer::Cancel);
        throw(&mut state, 1);
        assert_eq!(entities(&state), 0);
        assert_eq!(state.players[&1].main_hand_stack().count(), 2);
        assert!(all_ids(&recorder).contains(&ids::CONTAINER_SET_CONTENT));
        assert!(matches!(
            hooks.calls_of(HookId::Interact).as_slice(),
            [Call::Interact(
                _,
                Interact {
                    action: InteractAction::RightClickAir,
                    ..
                }
            )]
        ));
        hooks.allow(HookId::Interact);
        throw(&mut state, 2);
        assert_eq!(entities(&state), 1);
        assert_eq!(state.players[&1].main_hand_stack().count(), 1);
    }
}

/// 26.4 counts flint and steel and fire charges as block placements, so a click at the build
/// limit shows the `build.tooHigh` message for them too; 26.3 does not.
#[test]
fn fire_lighters_are_placements_only_in_26_4() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (version, expected) in [
        (plank_data::GameVersion::V26_3, false),
        (plank_data::GameVersion::V26_4, true),
    ] {
        plank_data::game_data::with_version(version, || {
            for name in ["minecraft:flint_and_steel", "minecraft:fire_charge"] {
                let stack = ItemStack::of(ItemId::from_name(name).unwrap(), 1);
                assert_eq!(
                    super::was_block_placement_attempt(&stack),
                    expected,
                    "{version} {name}"
                );
            }
        });
    }
}

/// `ItemStack.useOn`: a successful block use applies the pre-use stack's `use_remainder`
/// (the last stone becomes a bowl) and starts its `use_cooldown`.
#[test]
fn block_use_applies_the_remainder_and_starts_the_cooldown() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let bowl = ItemStack::of(ItemId::from_name("minecraft:bowl").unwrap(), 1);
    let pearl = ItemStack::of(ItemId::from_name("minecraft:ender_pearl").unwrap(), 1);
    let cooldown = pearl
        .get(plank_items::components::ComponentType::USE_COOLDOWN)
        .unwrap()
        .clone();
    let mut stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
    stone.set(
        plank_items::components::ComponentType::USE_REMAINDER,
        plank_items::components::ComponentValue::UseRemainder(std::sync::Arc::new(
            plank_items::ItemStackTemplate::from_stack(&bowl).unwrap(),
        )),
    );
    stone.set(
        plank_items::components::ComponentType::USE_COOLDOWN,
        cooldown,
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_main_hand(stone);
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:stone");
    assert_eq!(state.players[&1].main_hand_stack(), bowl);
    // The cooldown group is the item's own (the component names none).
    assert!(
        sent::<play::Cooldown>(&recorder)
            .iter()
            .any(|cooldown| cooldown.group.to_string() == "minecraft:stone"
                && cooldown.duration.0 == 20)
    );
}

/// `ServerPlayerGameMode.useItemOn`: an item on cooldown is not used on a block.
#[test]
fn block_use_on_cooldown_is_skipped() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    let pearl = ItemStack::of(ItemId::from_name("minecraft:ender_pearl").unwrap(), 1);
    let cooldown = pearl
        .get(plank_items::components::ComponentType::USE_COOLDOWN)
        .unwrap()
        .clone();
    let mut stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 2);
    stone.set(
        plank_items::components::ComponentType::USE_COOLDOWN,
        cooldown,
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_main_hand(stone);
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:stone");
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
    clear(&recorder);
    place_on_top(&mut state, up(target), 2);
    assert_eq!(state_name(&mut state, up(up(target))), "minecraft:air");
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
    assert!(sent::<play::Cooldown>(&recorder).is_empty());
}

/// Runs `f` under each game version.
fn in_both_versions(f: impl Fn()) {
    plank_mojang::testing::install_registries().expect("official server jar");
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, &f);
    }
}

fn set_survival(state: &mut ServerState) {
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
}

fn empty_the_hand(state: &mut ServerState) {
    let player = state.players.get_mut(&1).unwrap();
    assert!(player.inventory_mut().items.set_main_hand(ItemStack::EMPTY));
}

fn block_state(name: &str) -> u16 {
    plank_data::blocks::default_state(name).unwrap()
}

fn set(state: &mut ServerState, pos: BlockPos, block: u16) {
    assert!(
        state
            .level_blocks()
            .set_block_default(pos, block, UpdateFlags::ALL)
    );
}

/// `HoneycombItem.useOn` through the packet: the copper block is waxed, the honeycomb and
/// its use counted, and the effects go to the others only.
#[test]
fn a_honeycomb_click_waxes_copper() {
    in_both_versions(|| {
        let Setup {
            mut state,
            storage,
            channel,
            recorder,
            target,
        } = setup("honeycomb");
        set_survival(&mut state);
        let other = join(&mut state, &storage, &channel, 2, "Other");
        set(&mut state, target, block_state("minecraft:copper_block"));
        state.tick(Instant::now());
        clear(&recorder);
        clear(&other);
        place_on_top(&mut state, target, 1);
        assert_eq!(
            state_name(&mut state, target),
            "minecraft:waxed_copper_block"
        );
        assert_eq!(state.players[&1].main_hand_stack().count(), 1);
        state.flush_awards();
        assert_eq!(
            stat(
                &state,
                plank_game::stat::StatKind::Used,
                "minecraft:honeycomb"
            ),
            1
        );
        state.tick(Instant::now());
        let wax = |recorder: &Recorder| {
            let events = sent::<play::LevelEvent>(recorder)
                .iter()
                .filter(|event| event.event == 3003 && event.pos == target)
                .count();
            (events, sent::<Sound>(recorder).len())
        };
        assert_eq!(wax(&other), (1, 1));
        assert_eq!(wax(&recorder), (0, 0));
    });
}

/// `FenceBlock.useWithoutItem` through the packet: an empty hand ties the led cow to a
/// knot, with a server swing that reaches the player too.
#[test]
fn an_empty_hand_fence_click_ties_a_led_cow() {
    use plank_game::entity::EntityRef;
    use plank_game::entity::leash::Holder;
    use plank_game::entity::mob::leash;

    in_both_versions(|| {
        let Setup {
            mut state,
            recorder,
            target,
            ..
        } = setup("stone");
        set_survival(&mut state);
        empty_the_hand(&mut state);
        set(&mut state, target, block_state("minecraft:oak_fence"));
        let feet = state.players[&1].pos();
        let cow = state
            .summon_entity(
                "minecraft:cow",
                Vec3::new(feet.x + 1.5, feet.y, feet.z),
                None,
            )
            .expect("a cow");
        let player = state.players[&1].entity_id();
        assert!(leash::set_leashed_to(
            &mut state.level_blocks(),
            cow,
            EntityRef::Player(player)
        ));
        clear(&recorder);
        place_on_top(&mut state, target, 1);
        let world = state.level_blocks();
        assert!(leash::find_knot(&world, target).is_some(), "a knot");
        assert_eq!(
            leash::leashables_held_by(&world, Holder::Knot(target)),
            [cow]
        );
        drop(world);
        // The handler repeats its swing block, so a server swing is sent twice.
        assert_eq!(sent::<play::SwingAnimation>(&recorder).len(), 2);
    });
}

/// A sign two blocks south of the player, its front towards them, with one line per click
/// event.
fn command_sign(
    setup: &mut Setup,
    lines: [Option<(&str, &str, &str)>; 4],
    allow_op_features: bool,
) {
    use plank_nbt::{Compound, Tag};

    let sign = plank_data::blocks::block("minecraft:oak_sign")
        .unwrap()
        .state_with(&[("rotation", "8")])
        .unwrap();
    let target = setup.target;
    set(&mut setup.state, target, sign);
    let messages = lines
        .iter()
        .map(|line| {
            let mut c = Compound::new().with("text", "x");
            if let Some((action, key, value)) = line {
                c.insert(
                    "click_event",
                    Tag::Compound(Compound::new().with("action", *action).with(*key, *value)),
                );
            }
            Tag::Compound(c)
        })
        .collect();
    let mut world = setup.state.level_blocks();
    let entity = world.block_entity_mut(target).expect("the sign's entity");
    let mut front = plank_game::blocks::sign::text(&entity.nbt, true);
    front.insert("messages", Tag::List(messages));
    entity.nbt.insert("front_text", Tag::Compound(front));
    entity
        .nbt
        .insert("allow_op_features", Tag::Byte(i8::from(allow_op_features)));
    drop(world);
    empty_the_hand(&mut setup.state);
    set_survival(&mut setup.state);
    setup.state.tick(Instant::now());
    clear(&setup.recorder);
}

/// The items of `name` the player holds anywhere.
fn held_count(state: &ServerState, name: &str) -> i32 {
    let items = &state.players[&1].inventory().items;
    (0..36)
        .filter_map(|slot| items.stack(slot))
        .filter(|stack| !stack.is_empty() && stack.item().name() == name)
        .map(|stack| stack.count())
        .sum()
}

/// `SignBlockEntity.executeClickCommandsIfPresent`: each line's command runs in order with
/// the gamemaster level, from the block's centre, as the player and without feedback; the
/// editor stays closed.
#[test]
fn sign_click_commands_run_as_the_player_at_level_two() {
    let mut setup = setup("stone");
    command_sign(
        &mut setup,
        [
            Some(("run_command", "command", "/setblock ~ ~1 ~ gold_block")),
            None,
            Some(("run_command", "command", "give @s diamond 2")),
            Some(("run_command", "command", "op @s")),
        ],
        true,
    );
    let target = setup.target;
    place_on_top(&mut setup.state, target, 1);
    assert_eq!(
        state_name(&mut setup.state, up(target)),
        "minecraft:gold_block"
    );
    assert_eq!(held_count(&setup.state, "minecraft:diamond"), 2);
    assert!(!setup.state.is_op(GameProfile::offline("Placer").id));
    assert!(sent::<SystemChat>(&setup.recorder).is_empty());
    assert!(sent::<play::OpenSignEditor>(&setup.recorder).is_empty());
}

/// Without `allow_op_features` nothing runs and the player is told so above the hotbar.
#[test]
fn sign_click_commands_are_refused_without_op_features() {
    let mut setup = setup("stone");
    command_sign(
        &mut setup,
        [
            Some(("run_command", "command", "setblock ~ ~1 ~ gold_block")),
            None,
            None,
            None,
        ],
        false,
    );
    let target = setup.target;
    place_on_top(&mut setup.state, target, 1);
    assert_eq!(state_name(&mut setup.state, up(target)), "minecraft:air");
    let chats = sent::<SystemChat>(&setup.recorder);
    assert_eq!(chats.len(), 1);
    assert!(chats[0].overlay);
    assert_eq!(
        chats[0].content,
        plank_types::TextComponent::translatable("sign.click_actions_disabled", vec![]).color(
            plank_types::text::TextColor::Named(plank_types::text::NamedColor::Red)
        )
    );
    assert!(sent::<play::OpenSignEditor>(&setup.recorder).is_empty());
}

/// A `show_dialog` line shows its dialog to the player.
#[test]
fn a_sign_shows_its_dialog() {
    let mut setup = setup("stone");
    command_sign(
        &mut setup,
        [
            Some(("show_dialog", "dialog", "minecraft:server_links")),
            None,
            None,
            None,
        ],
        true,
    );
    let target = setup.target;
    place_on_top(&mut setup.state, target, 1);
    assert_eq!(sent::<play::ShowDialog>(&setup.recorder).len(), 1);
}

/// A plugin that cancels the command (Paper's `PlayerSignCommandPreprocessEvent`) stops
/// the sign's actions, and the click goes on to the editor.
#[test]
fn a_cancelled_sign_command_runs_nothing() {
    use plank_game::hooks::HookId;
    use plank_game::hooks::recording::{Answer, RecordingHooks};

    let mut setup = setup("stone");
    command_sign(
        &mut setup,
        [
            Some(("run_command", "command", "setblock ~ ~1 ~ gold_block")),
            None,
            None,
            None,
        ],
        true,
    );
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(HookId::Command, Answer::Cancel);
    super::super::super::tests::install_hooks(&mut setup.state, hooks);
    let target = setup.target;
    place_on_top(&mut setup.state, target, 1);
    assert_eq!(state_name(&mut setup.state, up(target)), "minecraft:air");
    assert_eq!(sent::<play::OpenSignEditor>(&setup.recorder).len(), 1);
}

/// A named zombie egg.
fn named_egg(setup: &mut Setup) {
    use plank_items::ops::NbtOps;
    use plank_items::{ComponentType, ComponentValue};

    let mut egg = ItemStack::of(ItemId::from_name("minecraft:cod_spawn_egg").unwrap(), 2);
    let name = ComponentValue::decode(
        ComponentType::CUSTOM_NAME,
        &NbtOps,
        &plank_nbt::Tag::String("Egbert".into()),
    )
    .unwrap();
    egg.set(ComponentType::CUSTOM_NAME, name);
    let player = setup.state.players.get_mut(&1).unwrap();
    assert!(player.inventory_mut().items.set_main_hand(egg));
}

fn cod_names(state: &ServerState) -> Vec<Option<plank_nbt::Tag>> {
    let cod = plank_data::entities::entity_type_id("minecraft:cod").unwrap();
    state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| entity.base.type_id == i32::from(cod))
        .map(|entity| entity.base.custom_name.clone())
        .collect()
}

/// A spawn egg used on a block or in water passes its stack to the spawned mob.
#[test]
fn spawn_eggs_on_blocks_and_in_water_keep_the_stack_name() {
    let named = vec![Some(plank_nbt::Tag::String("Egbert".into()))];

    let mut on_block = setup("stone");
    named_egg(&mut on_block);
    let target = on_block.target;
    place_on_top(&mut on_block.state, target, 1);
    assert_eq!(cod_names(&on_block.state), named);

    let mut in_water = setup("stone");
    named_egg(&mut in_water);
    let feet = in_water.state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let below = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32 - 1,
        feet.z.floor() as i32,
    );
    set(&mut in_water.state, below, block_state("minecraft:water"));
    in_water.state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 0.0,
                pitch: 90.0,
            }),
        },
        Instant::now(),
    );
    assert_eq!(cod_names(&in_water.state), named);
}

/// Uses the held item without a clicked block, looking south and `pitch` degrees down.
fn use_item_looking_down(state: &mut ServerState, pitch: f32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: InteractionHand::MainHand,
                sequence: VarInt(1),
                yaw: 0.0,
                pitch,
            }),
        },
        Instant::now(),
    );
}

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

/// `BlockEntityType.onlyOpCanSetNbt` holds signs: a creative player without op places the
/// item without its `block_entity_data`, so a click on the sign runs nothing.
#[test]
fn a_sign_item_placed_without_op_brings_no_click_commands() {
    use plank_items::ops::NbtOps;
    use plank_items::{ComponentType, ComponentValue};
    use plank_nbt::{Compound, Tag};

    for (item, kind) in [
        ("minecraft:oak_sign", "minecraft:sign"),
        ("minecraft:oak_hanging_sign", "minecraft:hanging_sign"),
    ] {
        let mut setup = setup("stone");
        let line = |text: &str| Compound::new().with("text", text);
        let mut first = line("x");
        first.insert(
            "click_event",
            Tag::Compound(
                Compound::new()
                    .with("action", "run_command")
                    .with("command", "setblock ~ ~1 ~ gold_block"),
            ),
        );
        let messages = [first, line(""), line(""), line("")]
            .into_iter()
            .map(Tag::Compound)
            .collect();
        let data = Compound::new()
            .with("id", kind)
            .with("allow_op_features", Tag::Byte(1))
            .with(
                "front_text",
                Tag::Compound(Compound::new().with("messages", Tag::List(messages))),
            );
        let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
        stack.set(
            ComponentType::BLOCK_ENTITY_DATA,
            ComponentValue::decode(
                ComponentType::BLOCK_ENTITY_DATA,
                &NbtOps,
                &Tag::Compound(data),
            )
            .unwrap(),
        );
        let target = setup.target;
        // A hanging sign hangs from the side of the block; a standing sign stands on it.
        let (sign, face) = if kind == "minecraft:sign" {
            (up(target), 1)
        } else {
            (east(target), 5)
        };
        assert!(
            setup
                .state
                .players
                .get_mut(&1)
                .unwrap()
                .inventory_mut()
                .items
                .set_main_hand(stack)
        );
        use_on(&mut setup.state, target, face, [0.5, 1.0, 0.5], 1);
        {
            let world = setup.state.level_blocks();
            let entity = world.block_entity(sign).expect("a sign");
            assert!(!plank_game::blocks::sign::allows_op_features(&entity.nbt));
        }
        empty_the_hand(&mut setup.state);
        use_on(&mut setup.state, sign, 2, [0.5, 0.5, 0.5], 2);
        assert_eq!(
            state_name(&mut setup.state, up(sign)),
            "minecraft:air",
            "{kind}"
        );
    }
}

/// The chat types of the player and disguised chats recorded.
fn chat_types(recorder: &Recorder) -> Vec<i32> {
    sent::<play::PlayerChat>(recorder)
        .into_iter()
        .map(|chat| chat.chat_type.chat_type)
        .chain(
            sent::<play::DisguisedChat>(recorder)
                .into_iter()
                .map(|chat| chat.chat_type.chat_type),
        )
        .collect()
}

/// `CommandSourceStack.sendChatMessage` and `sendSystemMessage` reach the source's player
/// whatever receives the source's feedback: a sign's `/msg` shows the clicker the outgoing
/// line and its `/version` shows the version.
#[test]
fn a_sign_command_still_talks_to_the_player_who_clicked() {
    let mut setup = setup("stone");
    let other = join(&mut setup.state, &setup.storage, &setup.channel, 2, "Bob");
    command_sign(
        &mut setup,
        [
            Some(("run_command", "command", "msg Bob hello")),
            Some(("run_command", "command", "version")),
            None,
            None,
        ],
        true,
    );
    clear(&other);
    let target = setup.target;
    place_on_top(&mut setup.state, target, 1);
    let kind = crate::game::chat::chat_type_id;
    assert_eq!(chat_types(&other), [kind("minecraft:msg_command_incoming")]);
    assert_eq!(
        chat_types(&setup.recorder),
        [kind("minecraft:msg_command_outgoing")]
    );
    assert!(
        chat_keys(&setup.recorder)
            .iter()
            .any(|(key, _)| key == "commands.version.header")
    );
}

/// An inline dialog the dialog codec refuses is no click action: the client could not read
/// it.
#[test]
fn a_sign_sends_only_a_dialog_the_client_can_read() {
    use plank_nbt::{Compound, Tag};

    let notice = || Compound::new().with("type", "minecraft:notice");
    let cases = [
        (Tag::Compound(Compound::new().with("type", "nope")), 0),
        (Tag::Compound(notice()), 0),
        (Tag::Int(7), 0),
        (Tag::Compound(notice().with("title", "T")), 1),
    ];
    for (dialog, shown) in cases {
        let mut setup = setup("stone");
        command_sign(
            &mut setup,
            [Some(("show_dialog", "dialog", "x")), None, None, None],
            true,
        );
        let target = setup.target;
        {
            let mut world = setup.state.level_blocks();
            let entity = world.block_entity_mut(target).expect("the sign's entity");
            let click = Compound::new()
                .with("action", "show_dialog")
                .with("dialog", dialog.clone());
            let line = Compound::new()
                .with("text", "x")
                .with("click_event", Tag::Compound(click));
            let blank = || Tag::Compound(Compound::new().with("text", ""));
            let messages = vec![Tag::Compound(line), blank(), blank(), blank()];
            let mut front = plank_game::blocks::sign::text(&entity.nbt, true);
            front.insert("messages", Tag::List(messages));
            entity.nbt.insert("front_text", Tag::Compound(front));
        }
        place_on_top(&mut setup.state, target, 1);
        assert_eq!(
            sent::<play::ShowDialog>(&setup.recorder).len(),
            shown,
            "{dialog:?}"
        );
    }
}

/// The keys of the held egg's `entity_data`.
fn egg_data_keys(state: &ServerState) -> Vec<String> {
    use plank_items::{ComponentType, ComponentValue};

    let stack = state.players[&1].main_hand_stack();
    let Some(ComponentValue::EntityData(data)) = stack.get(ComponentType::ENTITY_DATA) else {
        panic!("an egg with entity data: {stack:?}");
    };
    let mut keys: Vec<String> = data.tag.iter().map(|(key, _)| key.to_owned()).collect();
    keys.sort();
    keys
}

/// Paper filters `Pos`, `Motion` and `sleeping_pos` out of the egg's own component when its
/// user lacks `minecraft.nbt.place`: the eggs left in the stack lose them too.
#[test]
fn an_egg_used_without_op_loses_its_protected_entity_data() {
    use std::sync::Arc;

    use plank_items::components::nbt::TypedData;
    use plank_items::registry::{EntityTypes, Ref};
    use plank_items::{ComponentType, ComponentValue};
    use plank_nbt::{Compound, Tag};

    for (op, in_water) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut setup = setup("stone");
        let zero = || Tag::List(vec![Tag::Double(0.0); 3]);
        let data = TypedData::<EntityTypes>::new(
            Ref::from_name("minecraft:cod").unwrap(),
            Compound::new()
                .with("Motion", zero())
                .with("NoAI", true)
                .with("Pos", zero())
                .with("sleeping_pos", Tag::IntArray(vec![0, 0, 0])),
        );
        let mut egg = ItemStack::of(ItemId::from_name("minecraft:cod_spawn_egg").unwrap(), 2);
        egg.set(
            ComponentType::ENTITY_DATA,
            ComponentValue::EntityData(Arc::new(data)),
        );
        assert!(
            setup
                .state
                .players
                .get_mut(&1)
                .unwrap()
                .inventory_mut()
                .items
                .set_main_hand(egg)
        );
        if op {
            console(&mut setup.state, "op Placer");
        }
        let target = setup.target;
        if in_water {
            let feet = setup.state.players[&1].pos();
            #[allow(clippy::cast_possible_truncation)]
            let below = BlockPos::new(
                feet.x.floor() as i32,
                feet.y.floor() as i32 - 1,
                feet.z.floor() as i32,
            );
            set(&mut setup.state, below, block_state("minecraft:water"));
            use_item_looking_down(&mut setup.state, 90.0);
        } else {
            place_on_top(&mut setup.state, target, 1);
        }
        let kept: &[&str] = if op {
            &["Motion", "NoAI", "Pos", "sleeping_pos"]
        } else {
            &["NoAI"]
        };
        assert_eq!(
            egg_data_keys(&setup.state),
            kept,
            "op {op}, water {in_water}"
        );
    }
}

/// `BoatItem.use` through the packet: a boat and a chest boat are placed on the water and on
/// the ground the player looks at.
#[test]
fn boats_are_placed_by_use_on_water_and_ground() {
    in_both_versions(|| {
        for item in ["oak_boat", "oak_chest_boat"] {
            for water in [false, true] {
                let mut setup = setup(item);
                set_survival(&mut setup.state);
                let target = setup.target;
                set(&mut setup.state, target, block_state("minecraft:air"));
                let feet = setup.state.players[&1].pos();
                let below = BlockPos::new(target.x, target.y - 1, target.z);
                if water {
                    let bed = BlockPos::new(target.x, target.y - 2, target.z);
                    set(&mut setup.state, bed, block_state("minecraft:stone"));
                    set(&mut setup.state, below, block_state("minecraft:water"));
                } else {
                    set(&mut setup.state, below, block_state("minecraft:stone"));
                }
                use_item_looking_down(&mut setup.state, 40.0);
                let kind =
                    plank_data::entities::entity_type_id(&format!("minecraft:{item}")).unwrap();
                let boats: Vec<Vec3> = setup
                    .state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .filter(|entity| entity.base.type_id == i32::from(kind))
                    .map(|entity| entity.base.pos)
                    .collect();
                let [boat] = boats.as_slice() else {
                    panic!("{item}, water {water}: {boats:?}");
                };
                assert!(boat.z > feet.z + 1.5, "{boat:?}");
                if water {
                    assert!(boat.y < feet.y && boat.y > feet.y - 0.5, "{boat:?}");
                } else {
                    assert!((boat.y - feet.y).abs() < 1e-6, "{boat:?}");
                }
                assert_eq!(state_name(&mut setup.state, target), "minecraft:air");
                assert_eq!(setup.state.players[&1].main_hand_stack().count(), 1);
            }
        }
    });
}
