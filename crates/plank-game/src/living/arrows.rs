//! Stuck arrows (M10b design B16; X1 S4, X2 S15): the arrow count (living data index 12) decays
//! by one every `20 × (30 − count)` ticks (`LivingEntity.tick`): each of 2 → 1 and 1 → 0
//! within 32 s. Run by [`super::tick::player_tick`] after the item use; the application syncs index 12
//! from [`super::LivingState::arrow_count`].

use super::LivingState;

/// The decay of the stuck arrows, once per living tick: the timer starts at
/// `20 × (30 − count)` when it is not running, counts down, and at 0 one arrow goes. Returns
/// whether the count changed.
pub fn tick(state: &mut LivingState) -> bool {
    let count = state.arrow_count;
    if count <= 0 {
        return false;
    }
    if state.remove_arrow_time <= 0 {
        state.remove_arrow_time = 20 * (30 - count);
    }
    state.remove_arrow_time -= 1;
    if state.remove_arrow_time <= 0 {
        state.arrow_count = count - 1;
        return true;
    }
    false
}

/// The decay of the stuck stingers, the arrows' rule with their own timer. Returns whether
/// the count changed.
pub fn tick_stingers(state: &mut LivingState) -> bool {
    let count = state.stinger_count;
    if count <= 0 {
        return false;
    }
    if state.remove_stinger_time <= 0 {
        state.remove_stinger_time = 20 * (30 - count);
    }
    state.remove_stinger_time -= 1;
    if state.remove_stinger_time <= 0 {
        state.stinger_count = count - 1;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// B16 (X1 S4): two arrows go 1 after 560 ticks, the last 580 ticks later.
    #[test]
    fn arrow_count_decay_timer() {
        let mut state = LivingState::new_player();
        assert!(!tick(&mut state));
        state.arrow_count = 2;
        let mut ticks = 0;
        while state.arrow_count == 2 {
            tick(&mut state);
            ticks += 1;
        }
        assert_eq!(ticks, 20 * 28);
        ticks = 0;
        while state.arrow_count == 1 {
            tick(&mut state);
            ticks += 1;
        }
        assert_eq!(ticks, 20 * 29);
        assert_eq!(state.arrow_count, 0);
    }

    /// The stingers go by the same rule, one every `20 × (30 − count)` ticks.
    #[test]
    fn stinger_count_decay_timer() {
        let mut state = LivingState::new_player();
        assert!(!tick_stingers(&mut state));
        state.stinger_count = 2;
        let mut ticks = 1;
        while !tick_stingers(&mut state) {
            ticks += 1;
        }
        assert_eq!((ticks, state.stinger_count), (20 * 28, 1));
    }
}
