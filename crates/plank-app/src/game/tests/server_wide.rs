//! Server-wide messages raised while one level is worked on, its players only: they reach
//! the players of every level.

use plank_ports::LevelId;
use plank_protocol::packets::play::{
    PlayerInfoUpdate, PlayerLoaded, Serverbound, SetObjective, SystemChat, TickingState,
    player_info_action,
};
use plank_types::GameMode;
use plank_types::text::Content;

use super::dimension::{all, clear};
use super::levels::{NETHER_UUID, run, saved_in, state_with_levels, three_levels};
use super::*;
use crate::Inbound;
use crate::game::advancements::TriggerEvent;
use crate::game::chat::ChatVisibility;

fn send(state: &mut ServerState, connection: ConnectionId, packet: Serverbound) {
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

/// `Alex` (connection 1) in the overworld and `Bravo` (connection 2) in the nether.
fn two_levels(hardcore: bool) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder, Recorder) {
    let mut world = three_levels();
    world.hardcore = hardcore;
    let (mut state, storage, rx) = state_with_levels(world, &[LevelId::NETHER]);
    storage.script_player(uuid_of("Bravo"), saved_in(NETHER_UUID));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    run(&mut state, &storage, &rx, 4);
    send(&mut state, 1, Serverbound::PlayerLoaded(PlayerLoaded));
    send(&mut state, 2, Serverbound::PlayerLoaded(PlayerLoaded));
    assert_eq!(state.player_level(2), Some(LevelId::NETHER));
    clear(&alex);
    clear(&bravo);
    (state, storage, rx, alex, bravo)
}

fn announcements(recorder: &Recorder) -> usize {
    all::<SystemChat>(recorder)
        .into_iter()
        .filter(|chat| {
            matches!(
                &chat.content.content,
                Content::Translatable { key, .. } if key.starts_with("chat.type.advancement.")
            )
        })
        .count()
}

fn enter_the_nether(state: &mut ServerState, connection: ConnectionId) {
    state.trigger(
        connection,
        TriggerEvent::ChangedDimension {
            from: "minecraft:overworld".to_owned(),
            to: "minecraft:the_nether".to_owned(),
        },
    );
}

#[test]
fn an_advancement_is_announced_in_every_level() {
    let (mut state, storage, rx, alex, bravo) = two_levels(false);
    enter_the_nether(&mut state, 2);
    run(&mut state, &storage, &rx, 1);
    assert_eq!(announcements(&bravo), 1, "the player's own level");
    assert_eq!(announcements(&alex), 1, "the other level");
}

#[test]
fn an_announcement_follows_each_receivers_chat_visibility() {
    let (mut state, storage, rx, alex, bravo) = two_levels(false);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .chat_mut()
        .set_visibility(ChatVisibility::Hidden);
    enter_the_nether(&mut state, 2);
    run(&mut state, &storage, &rx, 1);
    assert_eq!(announcements(&bravo), 1);
    assert_eq!(announcements(&alex), 0);
}

#[test]
fn a_hardcore_respawn_updates_the_tab_list_of_every_level() {
    let (mut state, storage, rx, _alex, bravo) = two_levels(true);
    state.console_command("kill Alex");
    run(&mut state, &storage, &rx, 2);
    assert!(state.players[&1].is_dead());
    clear(&bravo);
    send(
        &mut state,
        1,
        Serverbound::ClientCommand(plank_protocol::packets::play::ClientCommand {
            action: plank_protocol::packets::play::ClientCommandAction::PerformRespawn,
        }),
    );
    run(&mut state, &storage, &rx, 12);
    assert_eq!(state.players[&1].game_mode(), GameMode::Spectator);
    let updates = all::<PlayerInfoUpdate>(&bravo);
    assert!(
        updates.iter().any(|update| {
            update.actions == 1 << player_info_action::UPDATE_GAME_MODE
                && update.entries[0].game_mode == i32::from(GameMode::Spectator.id())
        }),
        "{updates:?}"
    );
}

/// The scoreboard and the tick state are the server's: a change made while a level is worked
/// on (a command block, a criterion) reaches the other levels too.
#[test]
fn scoreboard_and_tick_state_changes_reach_every_level() {
    let (mut state, storage, rx, _alex, bravo) = two_levels(false);
    state
        .in_level(LevelId::OVERWORLD, true, |state| {
            assert!(state.players_parked());
            state.console_command("scoreboard objectives add seen dummy");
            state.console_command("scoreboard objectives setdisplay sidebar seen");
            state.console_command("tick rate 10");
        })
        .unwrap();
    run(&mut state, &storage, &rx, 1);
    assert_eq!(all::<SetObjective>(&bravo).len(), 1);
    assert_eq!(all::<TickingState>(&bravo).len(), 1);
}
