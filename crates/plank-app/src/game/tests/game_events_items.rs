//! Game events posted for item use, placing and commands.

use plank_game::entity::EntityRef;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_game::world::game_event::{GameEvent, block_center};
use plank_game::world::memory::GameEventPost;
use plank_items::{ItemId, ItemStack};
use plank_ports::NameAndId;
use plank_protocol::packets::play;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::types::BlockHitResult;
use plank_types::Vec3;

use super::game_events_helpers::ready;
use super::*;

fn block(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).expect("block")
}

/// The block two south of the player's feet.
#[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
fn in_front(state: &ServerState) -> BlockPos {
    let feet = state.players[&1].pos();
    BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32 + 2,
    )
}

fn above(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y + 1, pos.z)
}

fn put(state: &mut ServerState, pos: BlockPos, name: &str) {
    assert!(
        state
            .level_blocks()
            .set_block_default(pos, block(name), UpdateFlags::ALL)
    );
}

fn hold(state: &mut ServerState, item: &str) {
    let item = ItemId::from_name(&format!("minecraft:{item}")).expect("item");
    let player = state.players.get_mut(&1).expect("player");
    assert!(
        player
            .inventory_mut()
            .items
            .set_main_hand(ItemStack::of(item, 1))
    );
}

/// Clicks the centre of the top face of `pos` with the main hand.
fn click_top(state: &mut ServerState, pos: BlockPos) {
    state.handle_packet(
        1,
        play::Serverbound::UseItemOn(play::UseItemOn {
            hand: InteractionHand::MainHand,
            hit: BlockHitResult {
                pos,
                face: 1,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border_hit: false,
            },
            sequence: VarInt(1),
        }),
    );
}

/// The captured posts of `event` since the last capture read.
fn posted(state: &mut ServerState, event: GameEvent) -> Vec<GameEventPost> {
    let mut posts = state.take_captured_game_events();
    posts.retain(|post| post.event == event);
    posts
}

/// The one post of `event`: at `origin`, by `source`, with `affected` as its state.
fn assert_one(
    state: &mut ServerState,
    event: GameEvent,
    origin: Vec3,
    source: Option<EntityRef>,
    affected: Option<u16>,
) {
    let posts = posted(state, event);
    assert_eq!(posts.len(), 1, "{event:?}: {posts:?}");
    assert_eq!(posts[0].origin, origin);
    assert_eq!(posts[0].context.source, source);
    assert_eq!(posts[0].context.affected_state, affected);
}

/// A server with the capture around player 1, and that player as a source.
fn captured() -> (ServerState, Option<EntityRef>) {
    let (mut state, _storage, _channel, _recorder) = ready();
    let feet = state.players[&1].pos();
    state.capture_game_events(feet);
    let player = Some(EntityRef::Player(state.players[&1].entity_id()));
    (state, player)
}

#[test]
fn a_spawn_egg_posts_entity_place_at_the_spawn_block() {
    let (mut state, player) = captured();
    let target = in_front(&state);
    put(&mut state, target, "stone");
    hold(&mut state, "pig_spawn_egg");
    state
        .players
        .get_mut(&1)
        .expect("player")
        .set_movement_pose(true, false);
    click_top(&mut state, target);
    let posts = posted(&mut state, GameEvent::ENTITY_PLACE);
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].origin, block_center(above(target)));
    assert_eq!(posts[0].context.source, player);
    assert_eq!(posts[0].context.affected_state, None);
    assert!(posts[0].context.source_flags.stepping_carefully);
}

#[test]
fn a_spawn_egg_used_on_water_posts_entity_place() {
    let (mut state, player) = captured();
    let two_ahead = in_front(&state);
    let pool = BlockPos::new(two_ahead.x, two_ahead.y, two_ahead.z - 2);
    put(&mut state, pool, "water");
    hold(&mut state, "cod_spawn_egg");
    state.handle_packet(
        1,
        play::Serverbound::UseItem(play::UseItem {
            hand: play::InteractionHand::MainHand,
            sequence: VarInt(1),
            yaw: 0.0,
            pitch: 90.0,
        }),
    );
    assert_one(
        &mut state,
        GameEvent::ENTITY_PLACE,
        block_center(pool),
        player,
        None,
    );
}

#[test]
fn a_spawn_egg_on_a_spawner_posts_block_change() {
    let (mut state, player) = captured();
    let target = in_front(&state);
    put(&mut state, target, "spawner");
    hold(&mut state, "pig_spawn_egg");
    state.take_captured_game_events();
    click_top(&mut state, target);
    assert_one(
        &mut state,
        GameEvent::BLOCK_CHANGE,
        block_center(target),
        player,
        None,
    );
}

#[test]
fn an_end_crystal_posts_entity_place_above_the_clicked_block() {
    let (mut state, player) = captured();
    let target = in_front(&state);
    put(&mut state, target, "obsidian");
    hold(&mut state, "end_crystal");
    click_top(&mut state, target);
    assert_one(
        &mut state,
        GameEvent::ENTITY_PLACE,
        block_center(above(target)),
        player,
        None,
    );
}

#[test]
fn commands_that_write_a_shelf_post_block_activate() {
    let (mut state, _player) = captured();
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
    let at = in_front(&state);
    let copy = BlockPos::new(at.x + 2, at.y, at.z);
    let filled = BlockPos::new(at.x - 2, at.y, at.z);
    let BlockPos { x, y, z } = at;
    let event = GameEvent::BLOCK_ACTIVATE;
    let shelf = |state: &mut ServerState, pos: BlockPos| Some(state.level_blocks().state(pos));
    let stick = "{Items:[{Slot:0b,id:\"minecraft:stick\",count:1}]}";

    state.player_command(1, &format!("setblock {x} {y} {z} oak_shelf"));
    assert!(posted(&mut state, event).is_empty(), "no data");

    state.player_command(1, &format!("setblock {x} {y} {z} oak_shelf{stick}"));
    let placed = shelf(&mut state, at);
    assert_one(&mut state, event, block_center(at), None, placed);
    state.player_command(1, &format!("setblock {x} {y} {z} oak_shelf{stick}"));
    assert!(posted(&mut state, event).is_empty(), "unchanged data");

    state.player_command(
        1,
        &format!(
            "data merge block {x} {y} {z} {{Items:[{{Slot:1b,id:\"minecraft:stone\",count:1}}]}}"
        ),
    );
    assert_one(&mut state, event, block_center(at), None, placed);

    let (cx, cy, cz) = (copy.x, copy.y, copy.z);
    state.player_command(1, &format!("clone {x} {y} {z} {x} {y} {z} {cx} {cy} {cz}"));
    let cloned = shelf(&mut state, copy);
    assert_one(&mut state, event, block_center(copy), None, cloned);

    let (fx, fy, fz) = (filled.x, filled.y, filled.z);
    state.player_command(
        1,
        &format!("fill {fx} {fy} {fz} {fx} {fy} {fz} oak_shelf{stick}"),
    );
    let new = shelf(&mut state, filled);
    assert_one(&mut state, event, block_center(filled), None, new);
}
