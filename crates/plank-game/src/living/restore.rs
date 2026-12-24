//! What a respawn resets. Paper keeps the player object over a death and over the end
//! credits and resets only a short list after a death, so the living state and the body are
//! kept here too: a value added later is kept unless it is added to these lists.
//!
//! The values the application keeps beside this state are kept the same way: the flags of the
//! player file (with the mark of the team its file named) and the sleep counter, none of which
//! `reset` touches.

use plank_types::Vec3;

use super::effects::behaviour::remove_attribute_modifiers;
use super::state::LivingState;
use super::tick::PlayerBody;
use crate::interaction::shoot::SPIN_FLAG;

/// The reset of a respawn after a death (Paper's `ServerPlayer.reset`, `die` and the effects
/// of the death screen). `keep_level` is what the death decided. The modifiers of items
/// the player no longer has must already be gone, as the health is filled to the maximum
/// left.
pub fn reset_after_death(state: &mut LivingState, keep_level: bool) {
    let effects: Vec<u32> = state.effects.active.keys().copied().collect();
    for effect in effects {
        remove_attribute_modifiers(&mut state.attributes, effect);
    }
    let fresh = LivingState::new_player();
    state.effects = fresh.effects;
    state.absorption = fresh.absorption;
    state.food = fresh.food;
    // Only the item use ends: a Riptide spin keeps its flag with its ticks and trident.
    let spin = state.use_state.flags & SPIN_FLAG;
    state.use_state = fresh.use_state;
    state.use_state.flags |= spin;
    // `resetPlayerState`: the air is the player's own maximum (`max_air` stays).
    state.air = state.max_air;
    state.fire_ticks = fresh.fire_ticks;
    state.ticks_frozen = fresh.ticks_frozen;
    state.fall_distance = fresh.fall_distance;
    state.starting_to_fall_position = None;
    state.levitation_start = None;
    state.fall_flying = false;
    state.fall_fly_ticks = 0;
    state.arrow_count = 0;
    state.remove_arrow_time = 0;
    state.stinger_count = 0;
    state.remove_stinger_time = 0;
    // The combat memory.
    state.combat = fresh.combat;
    state.last_hurt_by_mob = None;
    state.kill_credit = None;
    state.death_time = 0;
    state.dead = false;
    state.skip_drop_experience = false;
    if !keep_level {
        state.experience.level = 0;
        state.experience.progress = 0.0;
        state.experience.total = 0;
    }
    // Paper resets `lastSentExp`: the player tick sends the experience again.
    state.experience.force_sync();
    // Nothing is dirty afterwards: the respawn sends the whole list itself.
    state.attributes.take_dirty();
    state.attributes.take_changed();
    state.health = state.max_health();
}

/// The body's part of the same reset: the motion and what was sensed where the player died.
/// The tick count, the equipment the location effects run for and a pending hurt mark stay.
pub fn reset_body_after_death(body: &mut PlayerBody) {
    let fresh = PlayerBody::new_player();
    // `reset` leaves no velocity (SPIGOT-6948).
    body.motion = Vec3::new(0.0, 0.0, 0.0);
    body.stuck_speed = fresh.stuck_speed;
    body.fluid_heights = fresh.fluid_heights;
    body.was_touching_water = false;
    body.was_in_powder_snow = false;
    body.is_in_powder_snow = false;
    body.sync_motion = false;
    body.marks_before_phase = (false, false);
    body.marks_after_travel = (false, false);
    body.needs_sync = false;
    body.needs_sync_before_phase = false;
    body.extinguish_sound_cooldown = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paper's reset only ends the item use: a Riptide spin keeps its flag with its ticks.
    #[test]
    fn a_reset_keeps_the_spin_flag_with_its_ticks() {
        let mut state = LivingState::new_player();
        state.use_state.flags = SPIN_FLAG | 1;
        state.spin_attack_ticks = 10;
        reset_after_death(&mut state, false);
        assert_eq!(state.use_state.flags, SPIN_FLAG);
        assert_eq!(state.spin_attack_ticks, 10);
    }
}
