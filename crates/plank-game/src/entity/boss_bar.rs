//! Boss bars (M11c2 BB): the state of a boss's bar and the packet operations its changes
//! produce.
//!
//! A [`ServerBossEvent`] is the domain half of vanilla's `ServerBossEvent`: the boss owner
//! keeps it, changes it (`set_progress`, `set_name`, ...), reconciles its viewers
//! (`add_player`, `remove_player`) and drains the queued [`BossBarUpdate`]s once per tick; the
//! application turns them into `boss_event` packets ([`crate::entity::events::EntityEvent`]
//! carries them out of the entity phase). The queue keeps vanilla's order: a setter queues one
//! operation per tracked player at the time it is called, exactly like vanilla's immediate
//! broadcast.
//!
//! The bar is never saved (vanilla re-derives it): `CustomName` and `Invulnerable` stay in the
//! entity record. Only the owner's state (health, phase) is persisted, and the bar is rebuilt
//! from it.
//!
//! A player is named by its entity id ([`PlayerId`], `EntityRef::Player`): the application
//! resolves it to the player's connection.

// The seam exists for the M11c2 boss owners (WS, DE, DF); until they land only the tests use it.
#![allow(dead_code, reason = "the boss owners (M11c2 WS, DE, DF) use it")]

use plank_types::TextComponent;
use std::collections::BTreeSet;

/// A player a boss bar is shown to: the player's entity id (the application owns players).
pub type PlayerId = i32;

/// `BossEvent.BossBarColor`, in wire order (the packet writes the ordinal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BossBarColor {
    /// Pink (the ender dragon).
    #[default]
    Pink,
    /// Blue.
    Blue,
    /// Red.
    Red,
    /// Green.
    Green,
    /// Yellow.
    Yellow,
    /// Purple (the wither).
    Purple,
    /// White (custom bars).
    White,
}

impl BossBarColor {
    /// Every color, in wire order.
    pub const ALL: [Self; 7] = [
        Self::Pink,
        Self::Blue,
        Self::Red,
        Self::Green,
        Self::Yellow,
        Self::Purple,
        Self::White,
    ];

    /// The wire value (the enum ordinal).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Pink => 0,
            Self::Blue => 1,
            Self::Red => 2,
            Self::Green => 3,
            Self::Yellow => 4,
            Self::Purple => 5,
            Self::White => 6,
        }
    }
}

/// `BossEvent.BossBarOverlay`, in wire order (the packet writes the ordinal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BossBarOverlay {
    /// One continuous bar.
    #[default]
    Progress,
    /// Six notches.
    Notched6,
    /// Ten notches.
    Notched10,
    /// Twelve notches.
    Notched12,
    /// Twenty notches.
    Notched20,
}

impl BossBarOverlay {
    /// Every overlay, in wire order.
    pub const ALL: [Self; 5] = [
        Self::Progress,
        Self::Notched6,
        Self::Notched10,
        Self::Notched12,
        Self::Notched20,
    ];

    /// The wire value (the enum ordinal).
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Progress => 0,
            Self::Notched6 => 1,
            Self::Notched10 => 2,
            Self::Notched12 => 3,
            Self::Notched20 => 4,
        }
    }
}

/// One operation of a boss bar packet (`ClientboundBossEventPacket.Operation`), without its
/// target player.
#[derive(Debug, Clone, PartialEq)]
pub enum BossBarOperation {
    /// Create the bar on the client with the whole current state (`AddOperation`).
    Add {
        /// The bar's name.
        name: TextComponent,
        /// Progress, 0 to 1.
        progress: f32,
        /// The bar's color.
        color: BossBarColor,
        /// The bar's overlay.
        overlay: BossBarOverlay,
        /// Darken the sky while the bar shows.
        darken_screen: bool,
        /// Play the boss music while the bar shows.
        play_boss_music: bool,
        /// Draw the fog while the bar shows.
        create_world_fog: bool,
    },
    /// Remove the bar (`REMOVE_OPERATION`).
    Remove,
    /// Change the progress (`UpdateProgressOperation`).
    UpdateProgress(f32),
    /// Change the name (`UpdateNameOperation`).
    UpdateName(TextComponent),
    /// Change the color and overlay (`UpdateStyleOperation`).
    UpdateStyle {
        /// The new color.
        color: BossBarColor,
        /// The new overlay.
        overlay: BossBarOverlay,
    },
    /// Change the three flags (`UpdatePropertiesOperation`).
    UpdateProperties {
        /// Darken the sky.
        darken_screen: bool,
        /// Play the boss music.
        play_boss_music: bool,
        /// Draw the fog.
        create_world_fog: bool,
    },
}

/// One queued operation and the player it is for.
#[derive(Debug, Clone, PartialEq)]
pub struct BossBarUpdate {
    /// The bar's id (the packet's UUID).
    pub id: u128,
    /// The player to send it to.
    pub player: PlayerId,
    /// The operation.
    pub operation: BossBarOperation,
}

/// The domain half of vanilla's `ServerBossEvent`: a boss's bar, its viewers and the packet
/// operations its changes queued (see the module documentation).
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "vanilla's independent bar flags"
)]
pub struct ServerBossEvent {
    id: u128,
    name: TextComponent,
    progress: f32,
    color: BossBarColor,
    overlay: BossBarOverlay,
    darken_screen: bool,
    play_boss_music: bool,
    create_world_fog: bool,
    /// The viewers, in the order they were added (vanilla uses a set; the order only makes
    /// the packets deterministic).
    players: Vec<PlayerId>,
    /// Whether the bar is shown (`visible`): when it is not, no operation is queued and the
    /// setters only change the state.
    visible: bool,
    /// The queued operations, in call order.
    updates: Vec<BossBarUpdate>,
}

impl ServerBossEvent {
    /// A bar, visible, at progress 1.0, with no viewers (`new ServerBossEvent(id, name,
    /// color, overlay)`).
    pub fn new(
        id: u128,
        name: TextComponent,
        color: BossBarColor,
        overlay: BossBarOverlay,
    ) -> Self {
        Self {
            id,
            name,
            progress: 1.0,
            color,
            overlay,
            darken_screen: false,
            play_boss_music: false,
            create_world_fog: false,
            players: Vec::new(),
            visible: true,
            updates: Vec::new(),
        }
    }

    /// The bar's id.
    pub const fn id(&self) -> u128 {
        self.id
    }

    /// The name.
    pub fn name(&self) -> &TextComponent {
        &self.name
    }

    /// The progress, 0 to 1.
    pub const fn progress(&self) -> f32 {
        self.progress
    }

    /// The color.
    pub const fn color(&self) -> BossBarColor {
        self.color
    }

    /// The overlay.
    pub const fn overlay(&self) -> BossBarOverlay {
        self.overlay
    }

    /// Whether the bar darkens the sky.
    pub const fn darken_screen(&self) -> bool {
        self.darken_screen
    }

    /// Whether the bar plays the boss music.
    pub const fn play_boss_music(&self) -> bool {
        self.play_boss_music
    }

    /// Whether the bar draws the fog.
    pub const fn create_world_fog(&self) -> bool {
        self.create_world_fog
    }

    /// Whether the bar is visible (a hidden bar sends nothing).
    pub const fn visible(&self) -> bool {
        self.visible
    }

    /// The viewers, in the order they were added.
    pub fn players(&self) -> &[PlayerId] {
        &self.players
    }

    /// Whether `player` is a viewer.
    pub fn has_player(&self, player: PlayerId) -> bool {
        self.players.contains(&player)
    }

    /// The add operation with the whole current state.
    fn add_operation(&self) -> BossBarOperation {
        BossBarOperation::Add {
            name: self.name.clone(),
            progress: self.progress,
            color: self.color,
            overlay: self.overlay,
            darken_screen: self.darken_screen,
            play_boss_music: self.play_boss_music,
            create_world_fog: self.create_world_fog,
        }
    }

    /// Queues `operation` for every viewer, when the bar is visible (`ServerBossEvent
    /// .broadcast`).
    fn broadcast(&mut self, operation: &BossBarOperation) {
        if self.visible {
            self.send_to_viewers(operation);
        }
    }

    /// Queues `operation` for every viewer in join order, whether or not the bar is shown.
    fn send_to_viewers(&mut self, operation: &BossBarOperation) {
        let id = self.id;
        self.updates
            .extend(self.players.iter().map(|&player| BossBarUpdate {
                id,
                player,
                operation: operation.clone(),
            }));
    }

    /// Queues `operation` for one player.
    fn send(&mut self, player: PlayerId, operation: BossBarOperation) {
        let id = self.id;
        self.updates.push(BossBarUpdate {
            id,
            player,
            operation,
        });
    }

    /// `setProgress`: changes the progress and broadcasts it when it changed.
    #[allow(clippy::float_cmp, reason = "vanilla compares the floats exactly")]
    pub fn set_progress(&mut self, progress: f32) {
        if progress != self.progress {
            self.progress = progress;
            self.broadcast(&BossBarOperation::UpdateProgress(progress));
        }
    }

    /// `setName`: changes the name and broadcasts it when it changed.
    pub fn set_name(&mut self, name: TextComponent) {
        if name != self.name {
            let operation = BossBarOperation::UpdateName(name.clone());
            self.name = name;
            self.broadcast(&operation);
        }
    }

    /// `setColor`: changes the color and broadcasts the style when it changed.
    pub fn set_color(&mut self, color: BossBarColor) {
        if color != self.color {
            self.color = color;
            let overlay = self.overlay;
            self.broadcast(&BossBarOperation::UpdateStyle { color, overlay });
        }
    }

    /// `setOverlay`: changes the overlay and broadcasts the style when it changed.
    pub fn set_overlay(&mut self, overlay: BossBarOverlay) {
        if overlay != self.overlay {
            self.overlay = overlay;
            let color = self.color;
            self.broadcast(&BossBarOperation::UpdateStyle { color, overlay });
        }
    }

    /// `setDarkenScreen`: changes the flag and broadcasts the properties when it changed.
    pub fn set_darken_screen(&mut self, darken_screen: bool) {
        if darken_screen != self.darken_screen {
            self.darken_screen = darken_screen;
            self.broadcast_properties();
        }
    }

    /// `setPlayBossMusic`: changes the flag and broadcasts the properties when it changed.
    pub fn set_play_boss_music(&mut self, play_boss_music: bool) {
        if play_boss_music != self.play_boss_music {
            self.play_boss_music = play_boss_music;
            self.broadcast_properties();
        }
    }

    /// `setCreateWorldFog`: changes the flag and broadcasts the properties when it changed.
    pub fn set_create_world_fog(&mut self, create_world_fog: bool) {
        if create_world_fog != self.create_world_fog {
            self.create_world_fog = create_world_fog;
            self.broadcast_properties();
        }
    }

    fn broadcast_properties(&mut self) {
        let operation = BossBarOperation::UpdateProperties {
            darken_screen: self.darken_screen,
            play_boss_music: self.play_boss_music,
            create_world_fog: self.create_world_fog,
        };
        self.broadcast(&operation);
    }

    /// `setVisible`: hides the bar (a remove to every viewer) or shows it again (an add with
    /// the current state). The viewers stay tracked while it is hidden.
    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        // The flag is stored first: the add operation is built from the shown bar.
        let operation = if visible {
            self.add_operation()
        } else {
            BossBarOperation::Remove
        };
        self.send_to_viewers(&operation);
    }

    /// `ServerBossEvent.addPlayer`: tracks the player and sends it the bar when visible; a
    /// player already tracked is ignored.
    pub fn add_player(&mut self, player: PlayerId) {
        if self.players.contains(&player) {
            return;
        }
        self.players.push(player);
        if self.visible {
            let operation = self.add_operation();
            self.send(player, operation);
        }
    }

    /// `ServerBossEvent.removePlayer`: untracks the player and removes the bar from it when
    /// visible (a hidden bar's player just leaves).
    pub fn remove_player(&mut self, player: PlayerId) {
        let Some(index) = self.players.iter().position(|p| *p == player) else {
            return;
        };
        self.players.remove(index);
        if self.visible {
            self.send(player, BossBarOperation::Remove);
        }
    }

    /// `ServerBossEvent.removeAllPlayers`.
    pub fn remove_all_players(&mut self) {
        for player in std::mem::take(&mut self.players) {
            if self.visible {
                self.send(player, BossBarOperation::Remove);
            }
        }
    }

    /// Untracks a player without queueing any operation (its connection is gone: nothing can
    /// be sent to it).
    pub fn forget_player(&mut self, player: PlayerId) {
        self.players.retain(|p| *p != player);
    }

    /// Untracks every player for which `keep` returns false, without queueing operations.
    pub fn retain_players(&mut self, mut keep: impl FnMut(PlayerId) -> bool) {
        self.players.retain(|p| keep(*p));
    }

    /// Takes the queued operations, in call order (`ServerBossEvent`'s broadcasts are
    /// immediate; the application sends them once per tick).
    pub fn drain(&mut self) -> Vec<BossBarUpdate> {
        std::mem::take(&mut self.updates)
    }
}

/// A custom boss bar (`CustomBossEvents` entry): the packet-facing event plus its maximum and
/// value, from which the event's progress is derived.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomBossBar {
    /// The event sent to viewers.
    pub event: ServerBossEvent,
    /// The maximum value.
    pub max: i32,
    /// The current value.
    pub value: i32,
    /// The UUIDs (as `u128`) of the players the bar belongs to: the saved audience, kept
    /// apart from the event's online viewers like the official `CustomBossEvent.players`.
    pub players: BTreeSet<u128>,
}

impl CustomBossBar {
    /// A bar with a name, a color and an overlay, at maximum value 100, value 0 and empty
    /// progress (`CustomBossEvent`'s constructor sets progress 0 after the base event's full
    /// one).
    pub fn new(
        id: u128,
        name: TextComponent,
        color: BossBarColor,
        overlay: BossBarOverlay,
    ) -> Self {
        let mut event = ServerBossEvent::new(id, name, color, overlay);
        event.set_progress(0.0);
        Self {
            event,
            max: 100,
            value: 0,
            players: BTreeSet::new(),
        }
    }

    /// The progress the event broadcasts: the official setters store the raw value and
    /// maximum and only clamp this quotient (`Math.clamp(value / max, 0, 1)` in float
    /// division, so a zero maximum gives an infinity or NaN that the clamp's comparisons
    /// pass or bound as Java's do).
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla computes the progress as a float"
    )]
    pub fn progress(&self) -> f32 {
        (self.value as f32 / self.max as f32).clamp(0.0, 1.0)
    }

    /// Sets the value as given and broadcasts the new progress.
    pub fn set_value(&mut self, value: i32) {
        self.value = value;
        self.event.set_progress(self.progress());
    }

    /// Sets the maximum as given and broadcasts the new progress.
    pub fn set_max(&mut self, max: i32) {
        self.max = max;
        self.event.set_progress(self.progress());
    }
}

/// The bar id vanilla derives for a custom boss bar name: a UUID-like value that only needs to
/// be unique per name (the client keys bars by it). Two hashes of the name, stable across
/// restarts of one process and independent of the map order.
pub fn custom_boss_bar_id(name: &str) -> u128 {
    use std::hash::{Hash, Hasher};
    let hash = |salt: u8| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        salt.hash(&mut hasher);
        name.hash(&mut hasher);
        hasher.finish()
    };
    (u128::from(hash(0)) << 64) | u128::from(hash(1))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test data; the progress values are exact"
)]
mod tests {
    use super::*;

    const BAR: u128 = 0x1234;

    fn event() -> ServerBossEvent {
        ServerBossEvent::new(
            BAR,
            TextComponent::text("Boss"),
            BossBarColor::Purple,
            BossBarOverlay::Progress,
        )
    }

    fn operations(updates: &[BossBarUpdate]) -> Vec<(PlayerId, &BossBarOperation)> {
        updates.iter().map(|u| (u.player, &u.operation)).collect()
    }

    #[test]
    fn a_new_bar_is_visible_at_full_progress() {
        let event = event();
        assert_eq!(event.progress(), 1.0);
        assert!(event.visible());
        assert!(event.players().is_empty());
        assert_eq!(event.id(), BAR);
        assert_eq!(event.color(), BossBarColor::Purple);
        assert_eq!(event.overlay(), BossBarOverlay::Progress);
    }

    #[test]
    fn a_new_custom_bar_starts_empty() {
        let mut bar = CustomBossBar::new(
            BAR,
            TextComponent::text("Boss"),
            BossBarColor::White,
            BossBarOverlay::Progress,
        );
        // The official constructor sets progress 0 on the fresh event: a viewer assigned
        // before the first value change gets an empty bar, not a full one.
        assert_eq!(bar.event.progress(), 0.0);
        bar.event.add_player(1);
        let updates = bar.event.drain();
        assert_eq!(updates.len(), 1);
        assert!(matches!(
            updates[0].operation,
            BossBarOperation::Add { progress, .. } if progress == 0.0
        ));
        // The saved audience starts empty.
        assert!(bar.players.is_empty());
    }

    #[test]
    fn adding_a_player_sends_the_current_state_once() {
        let mut event = event();
        event.set_progress(0.5);
        event.set_darken_screen(true);
        assert!(event.drain().is_empty(), "no viewers, no packets");
        event.add_player(7);
        event.add_player(7);
        let updates = event.drain();
        assert_eq!(
            operations(&updates),
            [(
                7,
                &BossBarOperation::Add {
                    name: TextComponent::text("Boss"),
                    progress: 0.5,
                    color: BossBarColor::Purple,
                    overlay: BossBarOverlay::Progress,
                    darken_screen: true,
                    play_boss_music: false,
                    create_world_fog: false,
                }
            )]
        );
        assert_eq!(updates[0].id, BAR);
        assert_eq!(event.players(), [7]);
    }

    #[test]
    fn setters_broadcast_only_changes_to_every_viewer() {
        let mut event = event();
        event.add_player(1);
        event.add_player(2);
        event.drain();

        event.set_progress(0.25);
        event.set_progress(0.25);
        assert_eq!(
            operations(&event.drain()),
            [
                (1, &BossBarOperation::UpdateProgress(0.25)),
                (2, &BossBarOperation::UpdateProgress(0.25)),
            ]
        );

        event.set_name(TextComponent::text("Renamed"));
        event.set_name(TextComponent::text("Renamed"));
        assert_eq!(event.drain().len(), 2);

        event.set_color(BossBarColor::Red);
        event.set_overlay(BossBarOverlay::Notched10);
        assert_eq!(
            operations(&event.drain()),
            [
                (
                    1,
                    &BossBarOperation::UpdateStyle {
                        color: BossBarColor::Red,
                        overlay: BossBarOverlay::Progress,
                    }
                ),
                (
                    2,
                    &BossBarOperation::UpdateStyle {
                        color: BossBarColor::Red,
                        overlay: BossBarOverlay::Progress,
                    }
                ),
                (
                    1,
                    &BossBarOperation::UpdateStyle {
                        color: BossBarColor::Red,
                        overlay: BossBarOverlay::Notched10,
                    }
                ),
                (
                    2,
                    &BossBarOperation::UpdateStyle {
                        color: BossBarColor::Red,
                        overlay: BossBarOverlay::Notched10,
                    }
                ),
            ]
        );

        event.set_play_boss_music(true);
        event.set_create_world_fog(true);
        event.set_darken_screen(true);
        let flags: Vec<BossBarOperation> = event
            .drain()
            .into_iter()
            .step_by(2)
            .map(|u| u.operation)
            .collect();
        assert_eq!(
            flags,
            [
                BossBarOperation::UpdateProperties {
                    darken_screen: false,
                    play_boss_music: true,
                    create_world_fog: false,
                },
                BossBarOperation::UpdateProperties {
                    darken_screen: false,
                    play_boss_music: true,
                    create_world_fog: true,
                },
                BossBarOperation::UpdateProperties {
                    darken_screen: true,
                    play_boss_music: true,
                    create_world_fog: true,
                },
            ]
        );
    }

    #[test]
    fn removing_a_player_sends_a_remove_only_when_visible() {
        let mut event = event();
        event.add_player(1);
        event.add_player(2);
        event.drain();
        event.remove_player(1);
        assert_eq!(operations(&event.drain()), [(1, &BossBarOperation::Remove)]);
        assert_eq!(event.players(), [2]);
        // Unknown players are ignored.
        event.remove_player(9);
        assert!(event.drain().is_empty());
        event.set_visible(false);
        event.drain();
        event.remove_player(2);
        assert!(event.drain().is_empty(), "a hidden bar sends no remove");
        assert!(event.players().is_empty());
    }

    #[test]
    fn visibility_changes_notify_the_viewers_in_join_order() {
        let mut event = event();
        event.add_player(3);
        event.add_player(1);
        event.add_player(2);
        event.drain();
        event.set_visible(false);
        let hidden: Vec<PlayerId> = event.drain().iter().map(|u| u.player).collect();
        assert_eq!(hidden, [3, 1, 2]);
        event.set_visible(true);
        let shown: Vec<PlayerId> = event.drain().iter().map(|u| u.player).collect();
        assert_eq!(shown, [3, 1, 2]);
    }

    #[test]
    fn hiding_sends_removes_and_showing_sends_the_state_again() {
        let mut event = event();
        event.add_player(1);
        event.set_progress(0.5);
        event.drain();
        event.set_visible(false);
        assert_eq!(operations(&event.drain()), [(1, &BossBarOperation::Remove)]);
        // Hidden: setters change the state silently.
        event.set_progress(0.1);
        event.set_color(BossBarColor::Blue);
        event.add_player(2);
        assert!(event.drain().is_empty());
        assert_eq!(event.players(), [1, 2]);
        event.set_visible(true);
        let updates = event.drain();
        assert_eq!(updates.len(), 2);
        for (player, operation) in operations(&updates) {
            assert!(matches!(player, 1 | 2));
            assert_eq!(
                operation,
                &BossBarOperation::Add {
                    name: TextComponent::text("Boss"),
                    progress: 0.1,
                    color: BossBarColor::Blue,
                    overlay: BossBarOverlay::Progress,
                    darken_screen: false,
                    play_boss_music: false,
                    create_world_fog: false,
                }
            );
        }
        // No change, no packets.
        event.set_visible(true);
        assert!(event.drain().is_empty());
    }

    #[test]
    fn remove_all_players_sends_one_remove_each() {
        let mut event = event();
        for player in [3, 1, 2] {
            event.add_player(player);
        }
        event.drain();
        event.remove_all_players();
        // The viewers' insertion order, not a sorted one.
        assert_eq!(
            operations(&event.drain()),
            [
                (3, &BossBarOperation::Remove),
                (1, &BossBarOperation::Remove),
                (2, &BossBarOperation::Remove),
            ]
        );
        assert!(event.players().is_empty());
    }

    #[test]
    fn forgetting_a_player_is_silent() {
        let mut event = event();
        event.add_player(1);
        event.add_player(2);
        event.drain();
        event.forget_player(1);
        assert_eq!(event.players(), [2]);
        assert!(event.drain().is_empty());
        event.retain_players(|player| player != 2);
        assert!(event.players().is_empty());
        assert!(event.drain().is_empty());
    }

    #[test]
    fn the_queue_keeps_call_order() {
        let mut event = event();
        event.add_player(1);
        event.set_progress(0.5);
        event.set_name(TextComponent::text("Later"));
        event.remove_player(1);
        let kinds: Vec<u8> = event
            .drain()
            .iter()
            .map(|u| match u.operation {
                BossBarOperation::Add { .. } => 0,
                BossBarOperation::UpdateProgress(_) => 1,
                BossBarOperation::UpdateName(_) => 2,
                BossBarOperation::Remove => 3,
                _ => 4,
            })
            .collect();
        assert_eq!(kinds, [0, 1, 2, 3]);
        assert!(event.drain().is_empty());
    }

    #[test]
    fn value_and_max_are_stored_without_clamps() {
        let mut bar = CustomBossBar::new(
            BAR,
            TextComponent::text("Boss"),
            BossBarColor::Purple,
            BossBarOverlay::Progress,
        );
        bar.event.add_player(1);
        bar.event.drain();
        bar.set_value(50);
        assert_eq!(
            operations(&bar.event.drain()),
            [(1, &BossBarOperation::UpdateProgress(0.5))]
        );
        // The official setters store the raw numbers; only the broadcast progress is clamped.
        bar.set_value(250);
        assert_eq!(bar.value, 250);
        assert_eq!(bar.progress(), 1.0);
        assert_eq!(
            operations(&bar.event.drain()),
            [(1, &BossBarOperation::UpdateProgress(1.0))]
        );
        bar.set_value(-30);
        assert_eq!(bar.value, -30);
        assert_eq!(bar.progress(), 0.0);
        bar.set_max(0);
        assert_eq!(bar.max, 0);
        assert_eq!(
            bar.value, -30,
            "lowering the max does not pull the value back"
        );
        // -30 / 0 is -inf in float division, clamped to 0.
        assert_eq!(bar.progress(), 0.0);
        bar.set_value(5);
        assert_eq!(bar.progress(), 1.0, "5 / 0 is +inf, clamped to 1");
        bar.set_max(-10);
        assert_eq!(bar.max, -10);
        assert_eq!(bar.progress(), 0.0, "5 / -10 is -0.5, clamped to 0");
        bar.set_value(-20);
        assert_eq!(bar.progress(), 1.0, "-20 / -10 is 2, clamped to 1");
    }

    #[test]
    fn colors_and_overlays_are_in_wire_order() {
        for (index, color) in BossBarColor::ALL.into_iter().enumerate() {
            assert_eq!(color.ordinal(), i32::try_from(index).unwrap());
        }
        for (index, overlay) in BossBarOverlay::ALL.into_iter().enumerate() {
            assert_eq!(overlay.ordinal(), i32::try_from(index).unwrap());
        }
    }
}
