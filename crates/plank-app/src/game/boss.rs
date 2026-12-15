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
    PlayerId, ServerBossEvent, custom_boss_bar_id,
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

// =============================================================================================
// Custom boss bars (/bossbar) and their level.dat persistence
// =============================================================================================

use std::collections::BTreeMap;

use plank_game::entity::boss_bar::CustomBossBar;
use plank_nbt::{Compound, Tag};

/// The registry name of a color (`BossEvent.BossBarColor.getName()`).
fn color_name(color: GameColor) -> &'static str {
    match color {
        GameColor::Pink => "pink",
        GameColor::Blue => "blue",
        GameColor::Red => "red",
        GameColor::Green => "green",
        GameColor::Yellow => "yellow",
        GameColor::Purple => "purple",
        GameColor::White => "white",
    }
}

/// The color of a registry name.
fn parse_color(name: &str) -> Option<GameColor> {
    [
        GameColor::Pink,
        GameColor::Blue,
        GameColor::Red,
        GameColor::Green,
        GameColor::Yellow,
        GameColor::Purple,
        GameColor::White,
    ]
    .into_iter()
    .find(|color| color_name(*color) == name)
}

/// The registry name of an overlay.
fn overlay_name(overlay: GameOverlay) -> &'static str {
    match overlay {
        GameOverlay::Progress => "progress",
        GameOverlay::Notched6 => "notched_6",
        GameOverlay::Notched10 => "notched_10",
        GameOverlay::Notched12 => "notched_12",
        GameOverlay::Notched20 => "notched_20",
    }
}

/// The overlay of a registry name.
fn parse_overlay(name: &str) -> Option<GameOverlay> {
    [
        GameOverlay::Progress,
        GameOverlay::Notched6,
        GameOverlay::Notched10,
        GameOverlay::Notched12,
        GameOverlay::Notched20,
    ]
    .into_iter()
    .find(|overlay| overlay_name(*overlay) == name)
}

/// The `custom_boss_events` saved-data compound vanilla writes, from the custom bars.
pub(crate) fn write_custom_boss_bars(bars: &BTreeMap<String, CustomBossBar>) -> Compound {
    let mut root = Compound::new();
    for (id, bar) in bars {
        let entry = Compound::new()
            .with("Name", plank_protocol::text::to_nbt(bar.event.name()))
            .with("Color", color_name(bar.event.color()))
            .with("Overlay", overlay_name(bar.event.overlay()))
            .with("Visible", bar.event.visible())
            .with("Value", bar.value)
            .with("Max", bar.max)
            .with(
                "Players",
                Tag::List(
                    bar.players
                        .iter()
                        .map(|player| Tag::String(player.clone()))
                        .collect(),
                ),
            );
        root.insert(id.clone(), entry);
    }
    root
}

/// The custom bars of a stored `CustomBossEvents` compound. Entries that do not decode are
/// skipped, as vanilla's codec leaves an invalid document empty.
pub(crate) fn read_custom_boss_bars(data: Option<&Compound>) -> BTreeMap<String, CustomBossBar> {
    let mut bars = BTreeMap::new();
    let Some(data) = data else {
        return bars;
    };
    for (id, tag) in data.iter() {
        let Tag::Compound(entry) = tag else {
            continue;
        };
        let name = entry
            .get("Name")
            .and_then(|tag| plank_protocol::text::from_nbt(tag).ok())
            .unwrap_or_default();
        let color = entry
            .string("Color")
            .and_then(parse_color)
            .unwrap_or_default();
        let overlay = entry
            .string("Overlay")
            .and_then(parse_overlay)
            .unwrap_or_default();
        let mut bar = CustomBossBar::new(custom_boss_bar_id(id), name, color, overlay);
        bar.max = entry.int("Max").unwrap_or(100).max(1);
        bar.value = entry.int("Value").unwrap_or(0).clamp(0, bar.max);
        bar.event.set_progress(bar.progress());
        if !entry.boolean("Visible").unwrap_or(true) {
            bar.event.set_visible(false);
        }
        if let Some(players) = entry.list("Players") {
            bar.players = players
                .iter()
                .filter_map(|tag| tag.as_str().map(str::to_owned))
                .collect();
        }
        bars.insert(id.to_owned(), bar);
    }
    bars
}

impl ServerState {
    /// Adds a joining player to the custom bars that name them and sends what each bar queued.
    pub(in crate::game) fn show_custom_bossbars(&mut self, connection: ConnectionId) {
        let Some(entity_id) = self.players.get(&connection).map(Player::entity_id) else {
            return;
        };
        let Some(name) = self.players.get(&connection).map(|p| p.name().to_owned()) else {
            return;
        };
        let players = &mut self.players;
        for bar in self.custom_bossbars.values_mut() {
            if bar.players.contains(&name) {
                bar.event.add_player(entity_id);
            }
            BossTracker.send(&mut bar.event, players);
        }
    }

    /// Forgets a leaving player's entity id from every custom bar (nothing can be sent to it).
    pub(in crate::game) fn hide_custom_bossbars(&mut self, entity_id: PlayerId) {
        for bar in self.custom_bossbars.values_mut() {
            bar.event.forget_player(entity_id);
        }
    }
}

#[cfg(test)]
mod custom_bar_tests {
    use super::*;
    use plank_game::entity::boss_bar::{BossBarColor, BossBarOverlay};
    use plank_types::TextComponent;

    #[test]
    fn custom_bars_round_trip_through_level_data() {
        let mut bars = BTreeMap::new();
        let mut bar = CustomBossBar::new(
            custom_boss_bar_id("demo:bar"),
            TextComponent::text("Bar"),
            BossBarColor::Red,
            BossBarOverlay::Notched10,
        );
        bar.set_max(50);
        bar.set_value(20);
        bar.players.insert("Alex".to_owned());
        bars.insert("demo:bar".to_owned(), bar);

        let saved = write_custom_boss_bars(&bars);
        assert_eq!(read_custom_boss_bars(Some(&saved)), bars);
        assert!(read_custom_boss_bars(None).is_empty());
        // An entry that is not a compound is skipped.
        let mut broken = Compound::new();
        broken.insert("demo:x", 1_i32);
        assert!(read_custom_boss_bars(Some(&broken)).is_empty());
    }
}
