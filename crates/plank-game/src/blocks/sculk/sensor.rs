//! The sculk sensor and calibrated sculk sensor (M11c2 SC): vanilla's `SculkSensorBlock`
//! and `CalibratedSculkSensorBlock`.
//!
//! A sensor hears vibrations through its listener (the block entity in
//! [`crate::block_entity::sculk`]) and, when one arrives, [`activate`]s: the `active` phase
//! with the redstone `power` the distance gives, a 30-tick tick (10 for the calibrated one),
//! neighbour updates around it and below it, resonance of the amethyst around it, the
//! tendrils game event and the clicking sound. [`deactivate`] goes to `cooldown` with power 0
//! and a 10-tick tick, which [`tick`] turns back into `inactive`.
//!
//! The calibrated sensor filters vibrations by the redstone signal at its back (the block
//! its `facing` points away from): a non-zero signal only lets its own frequency through.

use plank_types::BlockPos;

use crate::blocks::families::state;
use crate::blocks::sculk::{CALIBRATED_SCULK_SENSOR, relative};
use crate::loot::random::RandomSource;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext};
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, updater};

/// `SculkSensorBlock.ACTIVE_TICKS`.
pub const ACTIVE_TICKS: i32 = 30;
/// `SculkSensorBlock.COOLDOWN_TICKS`.
pub const COOLDOWN_TICKS: i32 = 10;

/// The `sculk_sensor_phase` of a state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Can activate.
    Inactive,
    /// Active, powering.
    Active,
    /// Just deactivated.
    Cooldown,
}

/// `getPhase(state)`.
pub fn phase(state: u16) -> Phase {
    match state::get(state, "sculk_sensor_phase") {
        Some("active") => Phase::Active,
        Some("cooldown") => Phase::Cooldown,
        _ => Phase::Inactive,
    }
}

/// `canActivate(state)`: the inactive phase.
pub fn can_activate(state: u16) -> bool {
    phase(state) == Phase::Inactive
}

fn with_phase(state: u16, phase: &str) -> u16 {
    state::with(state, "sculk_sensor_phase", phase)
}

/// `SculkSensorBlock.tick`: the cooldown returns to inactive; an active one deactivates.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    match phase(state) {
        Phase::Active => deactivate(world, pos, state),
        Phase::Cooldown => {
            world.set_block_default(pos, with_phase(state, "inactive"), UpdateFlags::ALL);
            if !state::get_bool(state, "waterlogged") {
                let pitch = world.context().random.next_float() * 0.2 + 0.8;
                play_sound(
                    world,
                    pos,
                    "minecraft:block.sculk_sensor.clicking_stop",
                    1.0,
                    pitch,
                );
            }
        }
        Phase::Inactive => {}
    }
}

/// `SculkSensorBlock.deactivate`: cooldown, power 0, a 10-tick tick, neighbour updates.
pub fn deactivate(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let new_state = state::with_int(with_phase(state, "cooldown"), "power", 0);
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    schedule_block_tick(world, pos, new_state, COOLDOWN_TICKS);
    update_neighbours(world, pos, new_state);
}

/// `getActiveTicks`: 30, or 10 for the calibrated sensor.
pub fn active_ticks(state: u16) -> i32 {
    if state::name(state) == CALIBRATED_SCULK_SENSOR {
        10
    } else {
        ACTIVE_TICKS
    }
}

/// Builds the live state (active phase first, then the counted power), writes it,
/// schedules the active tick for it and updates the neighbours around and below.
fn switch_activation_on(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, output_power: i32) {
    let live_state = state::with_int(with_phase(state, "active"), "power", output_power);
    world.set_block_default(pos, live_state, UpdateFlags::ALL);
    schedule_block_tick(world, pos, live_state, active_ticks(state));
    update_neighbours(world, pos, live_state);
}

/// `SculkSensorBlock.activate`: the active phase, the power, the tick, the neighbours, the
/// resonance, the tendrils event and the click.
pub fn activate(
    world: &mut dyn BlockWorld,
    source: Option<crate::entity::EntityRef>,
    pos: BlockPos,
    state: u16,
    output_power: i32,
    heard_frequency: i32,
) {
    switch_activation_on(world, pos, state, output_power);
    try_resonate_vibration(world, source, pos, heard_frequency);
    let source_context = source.map_or_else(GameEventContext::default, GameEventContext::of);
    world.post_game_event(
        GameEvent::SCULK_SENSOR_TENDRILS_CLICKING,
        crate::world::game_event::block_center(pos),
        &source_context,
    );
    if !state::get_bool(state, "waterlogged") {
        let click_pitch = world.context().random.next_float() * 0.2 + 0.8;
        play_sound(
            world,
            pos,
            "minecraft:block.sculk_sensor.clicking",
            1.0,
            click_pitch,
        );
    }
}

/// `SculkSensorBlock.updateNeighbours`: around the block, then around the block below.
pub fn update_neighbours(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let block = crate::world::block_id(state);
    updater::update_neighbors_at(world, pos, block, None);
    updater::update_neighbors_at(world, relative(pos, Direction::Down), block, None);
}

/// `NoteBlock.getPitchFromNote`: `2^((note - 12) / 12)`.
fn pitch_from_note(note: i32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a note is 0..=24")]
    let exponent = (note as f32 - 12.0) / 12.0;
    exponent.exp2()
}

/// `SculkSensorBlock.RESONANCE_PITCH_BEND`: the pitch per vibration frequency.
pub fn resonance_pitch(frequency: i32) -> f32 {
    const TONE_MAP: [i32; 16] = [0, 0, 2, 4, 6, 7, 9, 10, 12, 14, 15, 18, 19, 21, 22, 24];
    let index = usize::try_from(frequency.clamp(0, 15)).unwrap_or(0);
    pitch_from_note(TONE_MAP[index])
}

/// `SculkSensorBlock.tryResonateVibration`: the resonating amethyst around the sensor.
pub fn try_resonate_vibration(
    world: &mut dyn BlockWorld,
    source: Option<crate::entity::EntityRef>,
    pos: BlockPos,
    vibration_frequency: i32,
) {
    for direction in Direction::ALL {
        let relative_pos = relative(pos, direction);
        let block_state = world.state(relative_pos);
        if !state::in_tag(block_state, "minecraft:vibration_resonators") {
            continue;
        }
        if let Some(event) =
            GameEvent::resonance_for_frequency(u8::try_from(vibration_frequency).unwrap_or(0))
        {
            let context = match source {
                Some(source) => GameEventContext::of_entity_and_state(source, block_state),
                None => GameEventContext::of_state(block_state),
            };
            world.post_game_event(
                event,
                crate::world::game_event::block_center(relative_pos),
                &context,
            );
        }
        play_sound(
            world,
            relative_pos,
            "minecraft:block.amethyst_block.resonate",
            1.0,
            resonance_pitch(vibration_frequency),
        );
    }
}

/// A sound at a block: `level.playSound(null, pos, sound, BLOCKS, volume, pitch)`.
pub fn play_sound(world: &mut dyn BlockWorld, pos: BlockPos, name: &str, volume: f32, pitch: f32) {
    let Some(sound) = crate::blocks::sign::sound_id(name) else {
        return;
    };
    world
        .context()
        .events
        .push(crate::world::events::WorldEvent::Sound {
            sound,
            source: crate::world::events::SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume,
            pitch,
            except: None,
        });
}

/// `SculkSensorBlock.onPlace`: a placed powered sensor resets its power.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    if state::same_block(state, old_state) {
        return;
    }
    if state::get_int(state, "power").unwrap_or(0) > 0
        && !crate::world::ticks::has_scheduled_tick(
            world,
            crate::world::ticks::TickKind::Block,
            pos,
            crate::world::block_id(state),
        )
    {
        world.set_block_default(pos, state::with_int(state, "power", 0), UpdateFlags(18));
    }
}

/// `SculkSensorBlock.getSignal`: the power, except towards the calibrated sensor's facing.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    if state::name(state) == CALIBRATED_SCULK_SENSOR
        && state::get_dir(state, "facing") == Some(direction)
    {
        return 0;
    }
    let _ = (world, pos);
    state::get_int(state, "power").unwrap_or(0)
}

/// `SculkSensorBlock.getDirectSignal`: strong power only upwards.
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if direction == Direction::Up {
        signal(world, state, pos, direction)
    } else {
        0
    }
}

/// `SculkSensorBlock.stepOn`'s guard: a warden does not trigger a sensor.
pub fn step_on(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    entity: crate::entity::EntityRef,
) {
    if !can_activate(state) {
        return;
    }
    if entity_type_name(world.as_dyn(), entity) == Some("minecraft:warden") {
        return;
    }
    let context = GameEventContext::of_state(state);
    let calibrated = state::name(state) == CALIBRATED_SCULK_SENSOR;
    if !can_receive(
        world.as_dyn(),
        pos,
        pos,
        calibrated,
        GameEvent::STEP,
        &context,
    ) {
        return;
    }
    // `forceScheduleVibration(level, STEP, Context.of(entity), entity.position())`.
    let Some(origin) = crate::world::game_event::vibration::entity_position(world.as_dyn(), entity)
    else {
        return;
    };
    let context = GameEventContext::of(entity);
    crate::block_entity::sculk::force_schedule_vibration(
        world,
        pos,
        GameEvent::STEP,
        &context,
        origin,
    );
}

/// The sensor user's `canReceiveVibration` (shared with `step_on`): not for a block placed or
/// destroyed at the sensor itself, frequency 0 never, the calibrated back signal filters, and
/// only while the sensor can activate.
pub fn can_receive(
    world: &dyn BlockWorld,
    sensor_pos: BlockPos,
    source_pos: BlockPos,
    calibrated: bool,
    event: GameEvent,
    _context: &GameEventContext,
) -> bool {
    let state = world.state(sensor_pos);
    let block_change_at_sensor = source_pos == sensor_pos
        && (event == GameEvent::BLOCK_DESTROY || event == GameEvent::BLOCK_PLACE);
    if block_change_at_sensor {
        return false;
    }
    if event.frequency() == 0 {
        return false;
    }
    if calibrated {
        let back_signal = back_signal(world, sensor_pos, state);
        if back_signal != 0 && i32::from(event.frequency()) != back_signal {
            return false;
        }
    }
    can_activate(state)
}

/// `CalibratedSculkSensorBlockEntity.getBackSignal`: the signal of the block behind the
/// sensor (opposite its facing), queried from that block towards the sensor.
pub fn back_signal(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> i32 {
    let Some(facing) = state::get_dir(state, "facing") else {
        return 0;
    };
    let direction = facing.opposite();
    let back = relative(pos, direction);
    crate::redstone::signal::get_signal(world, back, direction)
}

/// The `minecraft:entity_type` name of `entity`, when the world knows it.
pub fn entity_type_name(
    world: &dyn BlockWorld,
    entity: crate::entity::EntityRef,
) -> Option<&'static str> {
    match entity {
        crate::entity::EntityRef::Stored(id) => {
            crate::entity::types::type_name(world.context_ref().entities.get(id)?.base.type_id)
        }
        crate::entity::EntityRef::Player(_) => Some("minecraft:player"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::random::LegacyRandom;
    use crate::world::memory::MemoryWorld;

    fn sensor_state(waterlogged: bool) -> u16 {
        let state = plank_data::blocks::default_state("minecraft:sculk_sensor").unwrap();
        state::with_bool(state, "waterlogged", waterlogged)
    }

    fn click_pitches(world: &MemoryWorld) -> Vec<f32> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match event {
                crate::world::events::WorldEvent::Sound { pitch, .. } => Some(*pitch),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn activation_writes_the_powered_state_schedules_and_clicks_once() {
        let pos = BlockPos::new(0, 0, 0);
        let mut world = MemoryWorld::new();
        let state = sensor_state(false);
        world.put(pos, state);
        let mut reference = LegacyRandom::new(42);
        let expected_pitch = reference.next_float() * 0.2 + 0.8;
        world.context().random = LegacyRandom::new(42);
        activate(&mut world, None, pos, state, 7, 5);
        let written = world.state(pos);
        assert_eq!(state::get(written, "sculk_sensor_phase"), Some("active"));
        assert_eq!(state::get_int(written, "power"), Some(7));
        assert!(crate::world::ticks::has_scheduled_tick(
            &world,
            crate::world::ticks::TickKind::Block,
            pos,
            crate::world::block_id(written),
        ));
        // One click, pitched by the first float draw, in float order.
        assert_eq!(click_pitches(&world), [expected_pitch]);
        assert_eq!(world.context_ref().random, reference);
    }

    #[test]
    fn a_waterlogged_sensor_clicks_nothing_and_draws_nothing() {
        let pos = BlockPos::new(0, 0, 0);
        let mut world = MemoryWorld::new();
        let state = sensor_state(true);
        world.put(pos, state);
        world.context().random = LegacyRandom::new(42);
        activate(&mut world, None, pos, state, 7, 5);
        assert!(click_pitches(&world).is_empty());
        assert_eq!(
            world.context_ref().random,
            LegacyRandom::new(42),
            "no click draw when waterlogged"
        );
        assert_eq!(state::get_int(world.state(pos), "power"), Some(7));
    }
}
