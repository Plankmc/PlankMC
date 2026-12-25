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

/// The int stream of a UUID (`UUIDUtil.uuidToIntArray`): its four 32-bit halves, most
/// significant first.
fn uuid_to_ints(uuid: u128) -> Vec<i32> {
    uuid.to_be_bytes()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| i32::from_be_bytes(*bytes))
        .collect()
}

/// The UUID of a four-int stream (`UUIDUtil.uuidFromIntArray`), `None` for any other length
/// (the official codec refuses a stream that is not exactly four ints).
fn uuid_from_ints(values: &[i32]) -> Option<u128> {
    let [_, _, _, _] = values else {
        return None;
    };
    let mut bytes = [0_u8; 16];
    for (chunk, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(values) {
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    Some(u128::from_be_bytes(bytes))
}

/// The UUIDs of a saved `Players` tag: the official list of int streams (one int array
/// per UUID), or the names an old Plank save wrote. A name maps through the offline
/// profile, the only mapping a server can make without a profile lookup; a joining player
/// of an offline-mode server then matches it exactly.
fn saved_players(tag: &Tag) -> Vec<u128> {
    match tag {
        // `UUIDUtil.CODEC_SET` is a list of UUID int streams.
        Tag::List(entries) => entries
            .iter()
            .filter_map(|entry| match entry {
                Tag::IntArray(values) => uuid_from_ints(values),
                Tag::String(name) => Some(plank_types::offline_uuid(name).as_u128()),
                _ => None,
            })
            .collect(),
        // Tolerated: one int array holding every UUID's four ints.
        Tag::IntArray(values) => values
            .as_chunks::<4>()
            .0
            .iter()
            .filter_map(|values| uuid_from_ints(values))
            .collect(),
        _ => Vec::new(),
    }
}

/// The `custom_boss_events` saved-data compound vanilla writes, from the custom bars
/// (`CustomBossEvent.Packed.CODEC`: the name, every other field unless it is at its default,
/// the viewers as the official list of int streams).
pub(crate) fn write_custom_boss_bars(bars: &BTreeMap<String, CustomBossBar>) -> Compound {
    let mut root = Compound::new();
    for (id, bar) in bars {
        let mut entry =
            Compound::new().with("Name", plank_protocol::text::to_nbt(bar.event.name()));
        for (key, set) in [
            ("Visible", bar.event.visible()),
            ("DarkenScreen", bar.event.darken_screen()),
            ("PlayBossMusic", bar.event.play_boss_music()),
            ("CreateWorldFog", bar.event.create_world_fog()),
        ] {
            if set {
                entry.insert(key, true);
            }
        }
        if bar.value != 0 {
            entry.insert("Value", bar.value);
        }
        if bar.max != 100 {
            entry.insert("Max", bar.max);
        }
        let color = color_name(bar.event.color());
        if color != "white" {
            entry.insert("Color", color);
        }
        let overlay = overlay_name(bar.event.overlay());
        if overlay != "progress" {
            entry.insert("Overlay", overlay);
        }
        if !bar.players.is_empty() {
            let players = bar
                .players
                .iter()
                .map(|uuid| Tag::IntArray(uuid_to_ints(*uuid)))
                .collect();
            entry.insert("Players", Tag::List(players));
        }
        root.insert(id.clone(), entry);
    }
    root
}

/// The custom bars of a stored `CustomBossEvents` compound. Entries that do not decode are
/// skipped, as vanilla's codec leaves an invalid document empty. The defaults are the
/// official ones (`Visible` false, `Value` 0, `Max` 100, white, progress, the flags false),
/// and neither value nor maximum is clamped: the setters store them raw and only the
/// broadcast progress is clamped.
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
            .unwrap_or(GameColor::White);
        let overlay = entry
            .string("Overlay")
            .and_then(parse_overlay)
            .unwrap_or_default();
        let mut bar = CustomBossBar::new(custom_boss_bar_id(id), name, color, overlay);
        bar.max = entry.int("Max").unwrap_or(100);
        bar.value = entry.int("Value").unwrap_or(0);
        bar.event.set_progress(bar.progress());
        // Official load order: visibility first, then value, maximum, style, flags, players.
        if !entry.boolean("Visible").unwrap_or(false) {
            bar.event.set_visible(false);
        }
        bar.event
            .set_darken_screen(entry.boolean("DarkenScreen").unwrap_or(false));
        bar.event
            .set_play_boss_music(entry.boolean("PlayBossMusic").unwrap_or(false));
        bar.event
            .set_create_world_fog(entry.boolean("CreateWorldFog").unwrap_or(false));
        if let Some(tag) = entry.get("Players") {
            bar.players = saved_players(tag).into_iter().collect();
        }
        bars.insert(id.to_owned(), bar);
    }
    bars
}

impl ServerState {
    /// Adds a joining player to the custom bars whose saved audience names their UUID and
    /// sends what each bar queued (`CustomBossEvent.onPlayerConnect`).
    pub(in crate::game) fn show_custom_bossbars(&mut self, connection: ConnectionId) {
        let Some((entity_id, uuid)) = self
            .players
            .get(&connection)
            .map(|player| (player.entity_id(), player.uuid().as_u128()))
        else {
            return;
        };
        let players = &mut self.players;
        for bar in self.custom_bossbars.values_mut() {
            if bar.players.contains(&uuid) {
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
        bar.players.insert(uuid_of("Alex"));
        bar.event.set_darken_screen(true);
        bars.insert("demo:bar".to_owned(), bar);

        let saved = write_custom_boss_bars(&bars);
        assert_eq!(read_custom_boss_bars(Some(&saved)), bars);
        assert!(read_custom_boss_bars(None).is_empty());
        // An entry that is not a compound is skipped.
        let mut broken = Compound::new();
        broken.insert("demo:x", 1_i32);
        assert!(read_custom_boss_bars(Some(&broken)).is_empty());
    }

    fn uuid_of(name: &str) -> u128 {
        plank_types::offline_uuid(name).as_u128()
    }

    fn entry(fields: Compound) -> Compound {
        let mut root = Compound::new();
        root.insert("demo:bar", fields);
        root
    }

    #[test]
    fn an_official_save_keeps_its_values_and_uuid_viewers() {
        // What the official server writes: a list of int streams, four ints per viewer,
        // no clamps (value 150 over max 100), visible omitted (false by default).
        let alex = uuid_of("Alex");
        let bravo = uuid_of("Bravo");
        let ints: Vec<Tag> = [alex, bravo]
            .into_iter()
            .map(|uuid| Tag::IntArray(uuid_to_ints(uuid)))
            .collect();
        let saved = entry(
            Compound::new()
                .with(
                    "Name",
                    plank_protocol::text::to_nbt(&TextComponent::text("Paper")),
                )
                .with("Value", 150_i32)
                .with("Max", 100_i32)
                .with("Players", Tag::List(ints)),
        );
        let bars = read_custom_boss_bars(Some(&saved));
        let bar = &bars["demo:bar"];
        assert_eq!(bar.value, 150);
        assert_eq!(bar.max, 100);
        assert_eq!(bar.progress(), 1.0);
        assert_eq!(bar.players, [alex, bravo].into_iter().collect());
        assert!(!bar.event.visible(), "an omitted Visible is false");
        // An element that is not an int stream is skipped, as the codec drops it.
        let listed = entry(Compound::new().with(
            "Players",
            Tag::List(vec![
                Tag::IntArray(vec![1, 2, 3, 4]),
                Tag::Int(5),
                Tag::String("Alex".to_owned()),
            ]),
        ));
        assert_eq!(
            read_custom_boss_bars(Some(&listed))["demo:bar"].players,
            [uuid_from_ints(&[1, 2, 3, 4]).unwrap(), alex]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn an_old_plank_save_names_map_once_and_save_as_uuids() {
        let saved =
            entry(Compound::new().with("Players", Tag::List(vec![Tag::String("Alex".to_owned())])));
        let bars = read_custom_boss_bars(Some(&saved));
        assert_eq!(
            bars["demo:bar"].players,
            [uuid_of("Alex")].into_iter().collect()
        );
        // The rewritten document holds the official int stream.
        let rewritten = write_custom_boss_bars(&bars);
        let players = rewritten
            .compound("demo:bar")
            .unwrap()
            .list("Players")
            .unwrap();
        assert_eq!(players, [Tag::IntArray(uuid_to_ints(uuid_of("Alex")))]);
        // Each int stream is the UUID's four big-endian halves.
        let literal = entry(Compound::new().with(
            "Players",
            Tag::List(vec![Tag::IntArray(vec![0x1234_5678, 0x1234_5678, -1, -2])]),
        ));
        let uuid = read_custom_boss_bars(Some(&literal))["demo:bar"]
            .players
            .iter()
            .copied()
            .next()
            .unwrap();
        assert_eq!(uuid_to_ints(uuid), [0x1234_5678, 0x1234_5678, -1, -2]);
    }

    #[test]
    fn a_bar_at_its_defaults_saves_only_its_name() {
        let mut bar = CustomBossBar::new(
            custom_boss_bar_id("demo:bar"),
            TextComponent::text("Bar"),
            BossBarColor::White,
            BossBarOverlay::Progress,
        );
        bar.event.set_visible(false);
        bar.set_max(100);
        bar.set_value(0);
        let bars = BTreeMap::from([("demo:bar".to_owned(), bar)]);
        let saved = write_custom_boss_bars(&bars);
        let name = plank_protocol::text::to_nbt(&TextComponent::text("Bar"));
        assert_eq!(saved, entry(Compound::new().with("Name", name)));
        assert_eq!(read_custom_boss_bars(Some(&saved)), bars);
    }

    #[test]
    fn a_stored_bar_without_a_color_is_white() {
        let name = plank_protocol::text::to_nbt(&TextComponent::text("Bar"));
        let bars = read_custom_boss_bars(Some(&entry(Compound::new().with("Name", name))));
        assert_eq!(bars["demo:bar"].event.color(), BossBarColor::White);
    }

    #[test]
    fn every_saved_flag_round_trips() {
        let mut bars = BTreeMap::new();
        let mut bar = CustomBossBar::new(
            custom_boss_bar_id("demo:bar"),
            TextComponent::text("Bar"),
            BossBarColor::Blue,
            BossBarOverlay::Notched20,
        );
        bar.event.set_visible(false);
        bar.event.set_play_boss_music(true);
        bar.event.set_create_world_fog(true);
        bar.set_max(7);
        bar.set_value(9);
        bars.insert("demo:bar".to_owned(), bar);
        let saved = write_custom_boss_bars(&bars);
        assert_eq!(read_custom_boss_bars(Some(&saved)), bars);
    }
}
