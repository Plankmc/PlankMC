//! Arm swings (M4, M7): `LivingEntity.SwingState` and the swings the viewers see.
//!
//! Split out of `tracking.rs` mechanically in M10 W0 (design D45): no behaviour changed. CI
//! (W4) owns it (swing durations, D36).

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;

/// `LivingEntity.SwingState`, enough to know whether a swing starts.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SwingState {
    /// Duration of the current swing, if any.
    pub(super) current: Option<u32>,
    pub(super) ticks: u32,
}

impl SwingState {
    /// A swing cannot restart during the first half of the current one.
    pub(super) fn start_if_able(&mut self, duration: u32) -> bool {
        if let Some(current) = self.current
            && self.ticks <= current / 2
            && self.ticks > 0
        {
            return false;
        }
        self.current = Some(duration);
        self.ticks = 0;
        true
    }

    pub(super) fn tick(&mut self) {
        if let Some(current) = self.current {
            let ticks = self.ticks;
            self.ticks += 1;
            if ticks > current {
                self.current = None;
            }
        }
    }
}

impl Tracking {
    /// `swing(MAIN_HAND, DEFAULT, sendToSelf = false)` of a player (a drop): the viewers get
    /// `swing_animation` when a swing may start.
    pub(in crate::game) fn swing_main_hand(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_hand(connection, hand::MAIN_HAND, players);
    }

    /// `swing(hand, DEFAULT, sendToSelf = false)` of a player: the viewers get
    /// `swing_animation` for that hand (an `InteractionHand` id, see [`hand`]) when a swing
    /// may start. Both hands share one swing state, like `LivingEntity.swinging`.
    pub(in crate::game) fn swing_hand(
        &mut self,
        connection: ConnectionId,
        hand: i32,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        if !tracked.swing.start_if_able(DEFAULT_SWING_DURATION) {
            return;
        }
        let packet = SwingAnimation {
            entity_id: VarInt(tracked.entity_id),
            hand: VarInt(hand),
            kind: VarInt(swing_type::WHACK),
            duration: VarInt(i32::try_from(DEFAULT_SWING_DURATION).unwrap_or(6)),
        };
        if let Some(bytes) = encode(&packet) {
            let viewers: Vec<ConnectionId> = tracked.seen_by.iter().copied().collect();
            for viewer in viewers {
                send_to(players, viewer, &bytes);
            }
        }
    }
}
