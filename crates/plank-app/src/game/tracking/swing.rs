//! Arm swings (M4, M7, M10 D36): `LivingEntity.SwingState`, the swings the viewers see and
//! the player's attack strength.
//!
//! Split out of `tracking.rs` mechanically in M10 W0 (design D45). CI (W4) owns it:
//!
//! * a swing uses the held item's `attack_animation` (a punch) or `interact_animation` (an
//!   interaction, a drop), WHACK for 6 ticks without one, shortened by haste or conduit power
//!   and lengthened by mining fatigue (`plank_game::combat::strength::swing_of`); a swing
//!   cannot restart in the first half of the current one;
//! * the attack and swap tickers ([`AttackStrength`]) live beside the swing state because both
//!   belong to the tracked player and advance in its entity tick, which runs every server
//!   tick, frozen or not (S17: the strength recharges during `/tick freeze`). The reset table
//!   is `StrengthEvent`'s: a punch resets both whether or not it swings, an interaction swing
//!   only when it starts.

use plank_game::combat::strength::{
    AttackStrength, StrengthEvent, Swing, SwingUse, swing_duration, swing_of,
};
use plank_game::living::effects::effect_id;

#[allow(
    clippy::wildcard_imports,
    reason = "a part of the tracker split out mechanically: it sees the whole module"
)]
use super::*;

/// `LivingEntity.SwingState`, enough to know whether a swing starts, and the attack strength
/// tickers of the same player (D36).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SwingState {
    /// Duration of the current swing, if any.
    pub(super) current: Option<u32>,
    pub(super) ticks: u32,
    /// `attackStrengthTicker` and `itemSwapTicker`.
    pub(super) strength: AttackStrength,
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

    /// One entity tick: the swing advances and the strength tickers count (`Player.tick`).
    pub(super) fn tick(&mut self) {
        if let Some(current) = self.current {
            let ticks = self.ticks;
            self.ticks += 1;
            if ticks > current {
                self.current = None;
            }
        }
        self.strength.tick();
    }
}

/// The swing of `player`'s stack in `hand` for `usage`, with its haste, conduit power and
/// mining fatigue.
fn swing_for(player: &Player, hand: i32, usage: SwingUse) -> Swing {
    let stack = if hand == hand::OFF_HAND {
        player.off_hand_stack()
    } else {
        player.main_hand_stack()
    };
    let effects = &player.living().effects;
    swing_of(
        &stack,
        usage,
        effects.amplifier(effect_id("minecraft:haste")),
        effects.amplifier(effect_id("minecraft:conduit_power")),
        effects.amplifier(effect_id("minecraft:mining_fatigue")),
    )
}

impl Tracking {
    /// `handlePunch` (Paper): an immobile (dead) player is ignored; otherwise the viewers see
    /// the main hand swing with the held item's attack animation when a swing may start, and
    /// both strength tickers reset either way (CB §1.2).
    pub(in crate::game) fn punch(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get(&connection) else {
            return;
        };
        if player.is_dead() {
            return;
        }
        let swing = swing_for(player, hand::MAIN_HAND, SwingUse::Attack);
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        let started = tracked.swing.start_if_able(duration_ticks(swing));
        tracked.swing.strength.on(StrengthEvent::Punch);
        if started {
            send_swing(tracked, connection, hand::MAIN_HAND, swing, false, players);
        }
    }

    /// `LivingEntity.swing(hand, animation, sendToSelf = true)` of `/swing`: the swing
    /// starts when `SwingState.startIfAble` allows (no strength reset), with
    /// the effect-modified duration in the state, and every viewer, the
    /// player included, gets the `swing_animation` packet only then. The
    /// packet itself carries the command's kind and duration unmodified.
    pub(in crate::game) fn command_swing(
        &mut self,
        connection: ConnectionId,
        hand_id: i32,
        kind: i32,
        duration: i32,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let modified = players.get(&connection).map_or(duration, |player| {
            let effects = &player.living().effects;
            swing_duration(
                duration,
                effects.amplifier(effect_id("minecraft:haste")),
                effects.amplifier(effect_id("minecraft:conduit_power")),
                effects.amplifier(effect_id("minecraft:mining_fatigue")),
            )
        });
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        if !tracked
            .swing
            .start_if_able(u32::try_from(modified).unwrap_or(0))
        {
            return;
        }
        let packet = SwingAnimation {
            entity_id: VarInt(tracked.entity_id),
            hand: VarInt(hand_id),
            kind: VarInt(kind),
            duration: VarInt(duration),
        };
        if let Some(bytes) = encode(&packet) {
            for viewer in &tracked.seen_by {
                send_to(players, *viewer, &bytes);
            }
            send_to(players, connection, &bytes);
        }
    }

    /// `swing(MAIN_HAND, sendToSelf)` of a player dropping an item (`LivingEntity.drop`:
    /// to self unless the drop is `PREDICTED`): the viewers (and, when asked, the player)
    /// get `swing_animation` when a swing may start. The strength is not touched here (a
    /// drop from the hand resets it through [`Tracking::strength_event`]).
    pub(in crate::game) fn swing_main_hand(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_with_to(connection, hand::MAIN_HAND, false, false, players);
    }

    /// `LivingEntity.drop`'s swing for a menu drop: to the player too when the drop is not
    /// predicted (`Prediction.SERVER_ONLY`, as a close's overflow drops are).
    pub(in crate::game) fn swing_drop(
        &mut self,
        connection: ConnectionId,
        send_to_self: bool,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_with_to(connection, hand::MAIN_HAND, false, send_to_self, players);
    }

    /// `swingAndResetAttackStrength(hand, interact_animation, sendToSelf = false)` of a
    /// successful interaction: the viewers get `swing_animation` for that hand (an
    /// `InteractionHand` id, see [`hand`]) when a swing may start, and a started swing resets
    /// both strength tickers. Both hands share one swing state, like `LivingEntity.swinging`.
    pub(in crate::game) fn swing_hand(
        &mut self,
        connection: ConnectionId,
        hand: i32,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_with(connection, hand, true, players);
    }

    /// `swingAndResetAttackStrength(MAIN_HAND, attack_animation, sendToSelf = false)` of a
    /// spear's jab (M10b B45): the main hand's attack animation (STAB, the item's duration)
    /// to the viewers when a swing may start; a started swing resets both strength tickers.
    pub(in crate::game) fn swing_attack(
        &mut self,
        connection: ConnectionId,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get(&connection) else {
            return;
        };
        let swing = swing_for(player, hand::MAIN_HAND, SwingUse::Attack);
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        if !tracked.swing.start_if_able(duration_ticks(swing)) {
            return;
        }
        tracked.swing.strength.on(StrengthEvent::InteractionSwing);
        send_swing(tracked, connection, hand::MAIN_HAND, swing, false, players);
    }

    fn swing_with(
        &mut self,
        connection: ConnectionId,
        hand: i32,
        reset: bool,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        self.swing_with_to(connection, hand, reset, false, players);
    }

    fn swing_with_to(
        &mut self,
        connection: ConnectionId,
        hand: i32,
        reset: bool,
        send_to_self: bool,
        players: &mut FxHashMap<ConnectionId, Player>,
    ) {
        let Some(player) = players.get(&connection) else {
            return;
        };
        let swing = swing_for(player, hand, SwingUse::Interact);
        let Some(tracked) = self.tracked.get_mut(&connection) else {
            return;
        };
        if !tracked.swing.start_if_able(duration_ticks(swing)) {
            return;
        }
        if reset {
            tracked.swing.strength.on(StrengthEvent::InteractionSwing);
        }
        send_swing(tracked, connection, hand, swing, send_to_self, players);
    }

    /// The player's attack strength tickers (zero for an untracked player).
    pub(in crate::game) fn attack_strength(&self, connection: ConnectionId) -> AttackStrength {
        self.tracked
            .get(&connection)
            .map_or_else(AttackStrength::default, |tracked| tracked.swing.strength)
    }

    /// Applies one row of the reset table (D36) to the player's tickers.
    pub(in crate::game) fn strength_event(
        &mut self,
        connection: ConnectionId,
        event: StrengthEvent,
    ) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.swing.strength.on(event);
        }
    }

    /// `setShiftKeyDown` (interact's secondary-action flag, D35): shared flag 0x02 goes out
    /// with the next tracker pass, the crouching pose one entity tick later.
    pub(in crate::game) fn set_shift_key(&mut self, connection: ConnectionId, down: bool) {
        if let Some(tracked) = self.tracked.get_mut(&connection) {
            tracked.data.set_flag(FLAG_SHIFT_KEY_DOWN, down);
        }
    }
}

/// The swing state's duration of a swing (a negative duration from a strong haste counts as
/// zero ticks).
fn duration_ticks(swing: Swing) -> u32 {
    u32::try_from(swing.duration).unwrap_or(0)
}

/// `swing_animation` of `tracked`'s `hand` to its viewers.
fn send_swing(
    tracked: &Tracked,
    connection: ConnectionId,
    hand: i32,
    swing: Swing,
    send_to_self: bool,
    players: &mut FxHashMap<ConnectionId, Player>,
) {
    let packet = SwingAnimation {
        entity_id: VarInt(tracked.entity_id),
        hand: VarInt(hand),
        kind: VarInt(swing.kind),
        duration: VarInt(swing.duration),
    };
    if let Some(bytes) = encode(&packet) {
        for viewer in &tracked.seen_by {
            send_to(players, *viewer, &bytes);
        }
        if send_to_self {
            send_to(players, connection, &bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strength_ticks_with_the_swing_state() {
        let mut state = SwingState::default();
        state.tick();
        state.tick();
        assert_eq!(state.strength.ticker, 2);
        assert!(state.start_if_able(6));
        assert_eq!(
            state.strength.ticker, 2,
            "starting a swing alone resets nothing"
        );
        state.strength.on(StrengthEvent::Punch);
        state.tick();
        assert_eq!((state.strength.ticker, state.strength.swap_ticker), (1, 1));
    }
}
