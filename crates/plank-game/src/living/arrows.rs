//! Stuck arrows and bee stingers (living data indices 12 and 13): each count decays by one
//! every `20 × (30 − count)` ticks (`LivingEntity.tick`), each on its own timer, so each of
//! 2 → 1 and 1 → 0 takes within 32 s. Neither is saved. Run by
//! [`super::tick::player_tick`] after the item use and by the mob tick; the application syncs
//! a player's counts from [`super::LivingState`].

use super::LivingState;

/// The decay of the stuck arrows and stingers, once per living tick: a count's timer starts at
/// `20 × (30 − count)` when it is not running, counts down, and at 0 one of them goes. Returns
/// whether a count changed.
pub fn tick(state: &mut LivingState) -> bool {
    let arrows = decay(&mut state.arrow_count, &mut state.remove_arrow_time);
    let stingers = decay(&mut state.stinger_count, &mut state.remove_stinger_time);
    arrows || stingers
}

fn decay(count: &mut i32, time: &mut i32) -> bool {
    if *count <= 0 {
        return false;
    }
    if *time <= 0 {
        *time = 20 * (30 - *count);
    }
    *time -= 1;
    if *time <= 0 {
        *count -= 1;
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

    #[test]
    fn stingers_fall_out_on_their_own_timer() {
        let mut state = LivingState::new_player();
        state.arrow_count = 1;
        state.stinger_count = 2;
        for _ in 1..20 * 28 {
            tick(&mut state);
        }
        assert_eq!((state.arrow_count, state.stinger_count), (1, 2));
        tick(&mut state);
        assert_eq!((state.arrow_count, state.stinger_count), (1, 1));
        for _ in 0..20 {
            tick(&mut state);
        }
        assert_eq!((state.arrow_count, state.stinger_count), (0, 1));
        for _ in 20..20 * 29 {
            tick(&mut state);
        }
        assert_eq!(state.stinger_count, 0);
    }
}
