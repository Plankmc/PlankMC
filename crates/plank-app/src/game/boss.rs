//! The app side of the boss bars (M11c2 BB): the boss bar of a boss is the game's
//! [`ServerBossEvent`]; this module reconciles its viewers with the players its owner reaches
//! and turns its queued operations into `boss_event` packets.
//!
//! A boss owner (the end's dragon fight, a wither) keeps its event and calls
//! [`BossTracker::update`] with the player entity ids it reaches: the wither uses a 192-block
//! range, the dragon its whole level (vanilla's `EnderDragonFight` counts the players of the
//! end within 192 blocks of the arena; the owner decides). Players that left the range,
//! changed level, died or disconnected are removed, newcomers get the bar, and everything the
//! event queued is sent. Mobs whose record owns the bar queue
//! [`plank_game::entity::events::EntityEvent::BossBar`] updates instead;
//! [`ServerState::send_boss_bar_update`] sends them from the entity drain.
//!
//! `EntityEvent::BossBar` is [`plank_game::entity::events::EntityEvent::BossBar`].

use std::collections::BTreeSet;

use plank_game::entity::boss_bar::{
    BossBarColor as GameColor, BossBarOperation, BossBarOverlay as GameOverlay, BossBarUpdate,
    PlayerId, ServerBossEvent,
};
use plank_ports::ConnectionId;
use plank_protocol::packets::play::{BossBarColor, BossBarOverlay, BossEvent, BossEventOperation};
use rustc_hash::FxHashMap;
use uuid::Uuid;

use super::ServerState;
use super::player::Player;

/// The boss bars of the running game (M11c2 BB), the app half of the game's
/// [`ServerBossEvent`] (see the module documentation).
#[derive(Debug, Default)]
#[allow(dead_code, reason = "the boss owners (M11c2 WS, DE, DF) use it")]
pub(crate) struct BossTracker;

#[allow(
    dead_code,
    clippy::unused_self,
    reason = "the boss owners (M11c2 WS, DE, DF) use it; the tracker is their handle"
)]
impl BossTracker {
    /// Reconciles a bar with the players its owner reaches this tick and sends what changed:
    /// the players no longer reached get a remove, the newcomers an add with the bar's
    /// current state, then every queued progress, name, style or properties update, in call
    /// order. Players whose connection is gone are forgotten silently.
    pub(crate) fn update(
        &self,
        event: &mut ServerBossEvent,
        players_in_range: &[PlayerId],
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        // A disconnected player has no connection to send anything to.
        event.retain_players(|player| connection_of(players, player).is_some());
        let in_range: BTreeSet<PlayerId> = players_in_range
            .iter()
            .copied()
            .filter(|player| connection_of(players, *player).is_some())
            .collect();
        for player in event.players().to_vec() {
            if !in_range.contains(&player) {
                event.remove_player(player);
            }
        }
        for player in in_range {
            event.add_player(player);
        }
        self.send(event, players);
    }

    /// Sends every queued operation of `event` (`add`, `remove` and the updates) in order.
    pub(crate) fn send(
        &self,
        event: &mut ServerBossEvent,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        for update in event.drain() {
            let Some(connection) = connection_of(players, update.player) else {
                continue;
            };
            if let Some(player) = players.get_mut(&connection) {
                player.send(&boss_event(&update));
            }
        }
    }
}

/// The connection of the player with entity id `id`.
fn connection_of(players: &FxHashMap<ConnectionId, Player>, id: PlayerId) -> Option<ConnectionId> {
    players
        .iter()
        .find(|(_, player)| player.entity_id() == id)
        .map(|(connection, _)| *connection)
}

/// The game's color in wire order: both enums list vanilla's values in the packet's ordinal
/// order, so the index is the wire value.
fn color(color: GameColor) -> BossBarColor {
    BossBarColor::ALL[usize::try_from(color.ordinal()).unwrap_or(0)]
}

/// The game's overlay in wire order (see [`color`]).
fn overlay(overlay: GameOverlay) -> BossBarOverlay {
    BossBarOverlay::ALL[usize::try_from(overlay.ordinal()).unwrap_or(0)]
}

/// One game operation as the `boss_event` packet vanilla would send.
fn boss_event(update: &BossBarUpdate) -> BossEvent {
    let operation = match &update.operation {
        BossBarOperation::Add {
            name,
            progress,
            color: bar_color,
            overlay: bar_overlay,
            darken_screen,
            play_boss_music,
            create_world_fog,
        } => BossEventOperation::Add {
            name: name.clone(),
            progress: *progress,
            color: color(*bar_color),
            overlay: overlay(*bar_overlay),
            darken_screen: *darken_screen,
            play_boss_music: *play_boss_music,
            create_world_fog: *create_world_fog,
        },
        BossBarOperation::Remove => BossEventOperation::Remove,
        BossBarOperation::UpdateProgress(progress) => BossEventOperation::UpdateProgress(*progress),
        BossBarOperation::UpdateName(name) => BossEventOperation::UpdateName(name.clone()),
        BossBarOperation::UpdateStyle {
            color: bar_color,
            overlay: bar_overlay,
        } => BossEventOperation::UpdateStyle {
            color: color(*bar_color),
            overlay: overlay(*bar_overlay),
        },
        BossBarOperation::UpdateProperties {
            darken_screen,
            play_boss_music,
            create_world_fog,
        } => BossEventOperation::UpdateProperties {
            darken_screen: *darken_screen,
            play_boss_music: *play_boss_music,
            create_world_fog: *create_world_fog,
        },
    };
    BossEvent {
        id: Uuid::from_u128(update.id),
        operation,
    }
}

impl ServerState {
    /// Sends one boss bar operation to its player (the entity outbox's `BossBar` events).
    pub(in crate::game) fn send_boss_bar_update(&mut self, update: &BossBarUpdate) {
        let Some(connection) = self.connection_of(update.player) else {
            return;
        };
        if let Some(player) = self.players.get_mut(&connection) {
            player.send(&boss_event(update));
        }
    }
}
